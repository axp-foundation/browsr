//! Media players of open pages: one locked-down process per playing file.
//!
//! A page asks for pictures with media commands. The host starts a process for each player,
//! loads the bytes that the process asks for, and sends the pictures to the page's renderer.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use axp_browser_ipc::{
    FramedTransport, HostToMedia, MediaToHost, WireMediaInfo, WireMediaPicture, WireMediaSource,
    WireRealtimeCommand, WireRealtimeEvent,
};
use tokio::sync::{Semaphore, mpsc};

use crate::media_file::{MediaFile, MediaNetwork};
use crate::socket_adapter::SocketPairAdapter;
use crate::spawn::{ChildRendererConfig, ChildRendererHandle, spawn_media_child};

/// Most media processes of one tab. Further players wait for a free place.
const MAX_PLAYERS_PER_TAB: usize = 16;
/// Most players that one tab tracks, with the waiting ones.
const MAX_TRACKED_PLAYERS_PER_TAB: usize = 64;
/// Pictures a page can ask for before the player takes the first one.
const MAX_QUEUED_SHOWS: usize = 8;
/// Longest time that a media process has for one answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);
/// Time between checks that the page of an idle player still exists.
const IDLE_CHECK: Duration = Duration::from_secs(10);

/// Media commands of one document, with the way back to its renderer.
#[derive(Clone)]
pub struct MediaRequest {
    page: MediaPage,
    commands: Vec<WireRealtimeCommand>,
}

impl MediaRequest {
    pub(crate) fn new(page: MediaPage, commands: Vec<WireRealtimeCommand>) -> Self {
        Self { page, commands }
    }
}

impl fmt::Debug for MediaRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaRequest")
            .field("frame_id", &self.page.frame_id)
            .field("commands", &self.commands.len())
            .finish_non_exhaustive()
    }
}

impl PartialEq for MediaRequest {
    fn eq(&self, other: &Self) -> bool {
        self.page.key(0) == other.page.key(0) && self.commands == other.commands
    }
}

impl Eq for MediaRequest {}

/// The document that owns a player.
#[derive(Clone)]
pub(crate) struct MediaPage {
    pub(crate) adapter: SocketPairAdapter,
    pub(crate) frame_id: u64,
    pub(crate) document_epoch: u64,
    /// `None` when the page has no network access.
    pub(crate) network: Option<MediaNetwork>,
    /// `None` when the renderer runs without child processes.
    pub(crate) child: Option<ChildRendererConfig>,
}

/// Renderer, frame, and player number. Two renderers can use the same frame number.
type PlayerKey = (usize, u64, u64);

impl MediaPage {
    fn key(&self, player_id: u64) -> PlayerKey {
        (self.adapter.renderer_key(), self.frame_id, player_id)
    }
}

/// Wakes the page after an event for it.
pub(crate) type WakePage = Arc<dyn Fn() + Send + Sync>;

struct Show {
    time_us: u64,
    max_width: u32,
    max_height: u32,
}

struct Player {
    shows: mpsc::Sender<Show>,
    task: tokio::task::AbortHandle,
}

impl Drop for Player {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct TabPlayers {
    slots: Arc<Semaphore>,
    players: HashMap<PlayerKey, Player>,
}

/// Players of all tabs. Dropping a player ends its process.
#[derive(Default)]
pub(crate) struct MediaPlayers {
    tabs: HashMap<u64, TabPlayers>,
}

impl MediaPlayers {
    pub(crate) fn handle(&mut self, tab_id: u64, wake: &WakePage, requests: Vec<MediaRequest>) {
        let tab = self.tabs.entry(tab_id).or_insert_with(|| TabPlayers {
            slots: Arc::new(Semaphore::new(MAX_PLAYERS_PER_TAB)),
            players: HashMap::new(),
        });
        for MediaRequest { page, commands } in requests {
            for command in commands {
                tab.handle_command(&page, wake, command);
            }
        }
    }

    pub(crate) fn close_tab(&mut self, tab_id: u64) {
        self.tabs.remove(&tab_id);
    }
}

impl TabPlayers {
    fn handle_command(&mut self, page: &MediaPage, wake: &WakePage, command: WireRealtimeCommand) {
        match command {
            WireRealtimeCommand::MediaOpen { player_id, source } => {
                self.players.retain(|_, player| !player.shows.is_closed());
                let key = page.key(player_id);
                self.players.remove(&key);
                let (shows, queue) = mpsc::channel(MAX_QUEUED_SHOWS);
                let slots = (self.players.len() < MAX_TRACKED_PLAYERS_PER_TAB)
                    .then(|| Arc::clone(&self.slots));
                let sink = Sink {
                    page: page.clone(),
                    player_id,
                    wake: Arc::clone(wake),
                };
                let task = tokio::spawn(run_player(sink, slots, source, queue)).abort_handle();
                self.players.insert(key, Player { shows, task });
            }
            WireRealtimeCommand::MediaShow {
                player_id,
                time_us,
                max_width,
                max_height,
            } => {
                if let Some(player) = self.players.get(&page.key(player_id)) {
                    // A full queue already holds newer work than the player can do.
                    let _ = player.shows.try_send(Show {
                        time_us,
                        max_width,
                        max_height,
                    });
                }
            }
            WireRealtimeCommand::MediaClose { player_id } => {
                self.players.remove(&page.key(player_id));
            }
            WireRealtimeCommand::WsOpen { .. }
            | WireRealtimeCommand::WsSendText { .. }
            | WireRealtimeCommand::WsSendBinary { .. }
            | WireRealtimeCommand::WsClose { .. } => {}
        }
    }
}

/// `true` for commands that [`MediaPlayers`] handles.
pub(crate) fn is_media_command(command: &WireRealtimeCommand) -> bool {
    matches!(
        command,
        WireRealtimeCommand::MediaOpen { .. }
            | WireRealtimeCommand::MediaShow { .. }
            | WireRealtimeCommand::MediaClose { .. }
    )
}

struct Sink {
    page: MediaPage,
    player_id: u64,
    wake: WakePage,
}

impl Sink {
    async fn send(&self, event: WireRealtimeEvent) -> Result<(), Ended> {
        self.page
            .adapter
            .send_realtime_event(self.page.frame_id, event)
            .await
            .map_err(|_| Ended::PageGone)?;
        (self.wake)();
        Ok(())
    }

    async fn page_exists(&self) -> bool {
        self.page
            .adapter
            .has_document(self.page.frame_id, self.page.document_epoch)
            .await
    }
}

/// Reason a player stopped.
enum Ended {
    PageGone,
    Network(String),
    Decode(String),
}

async fn run_player(
    sink: Sink,
    slots: Option<Arc<Semaphore>>,
    source: WireMediaSource,
    mut shows: mpsc::Receiver<Show>,
) {
    let result = match slots {
        Some(slots) => match slots.acquire_owned().await {
            Ok(_place) => play(&sink, source, &mut shows).await,
            Err(_) => return,
        },
        None => Err(Ended::Decode(format!(
            "the tab already has {MAX_TRACKED_PLAYERS_PER_TAB} media players"
        ))),
    };
    let (network, message) = match result {
        Ok(()) | Err(Ended::PageGone) => return,
        Err(Ended::Network(message)) => (true, message),
        Err(Ended::Decode(message)) => (false, message),
    };
    let _ = sink
        .send(WireRealtimeEvent::MediaFailed {
            player_id: sink.player_id,
            network,
            message,
        })
        .await;
}

async fn play(
    sink: &Sink,
    source: WireMediaSource,
    shows: &mut mpsc::Receiver<Show>,
) -> Result<(), Ended> {
    let file = match (source, &sink.page.network) {
        (WireMediaSource::Bytes(bytes), _) => MediaFile::from_bytes(bytes),
        (WireMediaSource::Url(url), Some(network)) => MediaFile::open(network.clone(), url)
            .await
            .map_err(Ended::Network)?,
        (WireMediaSource::Url(_), None) => {
            return Err(Ended::Network("the page has no network access".to_owned()));
        }
    };
    let child = sink
        .page
        .child
        .as_ref()
        .ok_or_else(|| Ended::Decode("this session starts no media processes".to_owned()))?;
    let (transport, handle) = spawn_media_child(child)
        .await
        .map_err(|err| Ended::Decode(err.to_string()))?;
    let mut process = MediaProcess {
        transport,
        file,
        _handle: handle,
    };
    let info = process.open().await?;
    let player_id = sink.player_id;
    sink.send(WireRealtimeEvent::MediaOpened { player_id, info })
        .await?;
    loop {
        let mut show = match tokio::time::timeout(IDLE_CHECK, shows.recv()).await {
            Ok(Some(show)) => show,
            Ok(None) => return Ok(()),
            Err(_) if sink.page_exists().await => continue,
            Err(_) => return Ok(()),
        };
        while let Ok(newer) = shows.try_recv() {
            show = newer;
        }
        let picture = process.show(show).await?;
        sink.send(WireRealtimeEvent::MediaPicture { player_id, picture })
            .await?;
    }
}

struct MediaProcess {
    transport: FramedTransport,
    file: MediaFile,
    _handle: ChildRendererHandle,
}

impl MediaProcess {
    async fn open(&mut self) -> Result<WireMediaInfo, Ended> {
        let total_len = self.file.len();
        match self.ask(HostToMedia::Open { total_len }).await? {
            MediaToHost::Opened(info) => Ok(info),
            _ => Err(wrong_answer()),
        }
    }

    async fn show(&mut self, show: Show) -> Result<WireMediaPicture, Ended> {
        let request = HostToMedia::Show {
            time_us: show.time_us,
            max_width: show.max_width,
            max_height: show.max_height,
        };
        match self.ask(request).await? {
            MediaToHost::Picture(picture) => Ok(picture),
            _ => Err(wrong_answer()),
        }
    }

    /// Send `request` and serve bytes of the file until the answer arrives.
    async fn ask(&mut self, request: HostToMedia) -> Result<MediaToHost, Ended> {
        tokio::time::timeout(ANSWER_TIMEOUT, self.exchange(request))
            .await
            .map_err(|_| {
                Ended::Decode(format!(
                    "the media process gave no answer in {ANSWER_TIMEOUT:?}"
                ))
            })?
    }

    async fn exchange(&mut self, mut message: HostToMedia) -> Result<MediaToHost, Ended> {
        let mut load_error = None;
        loop {
            self.transport
                .send_to_media(&message)
                .await
                .map_err(process_ended)?;
            message = match self.transport.recv_from_media().await {
                Ok(MediaToHost::ReadBytes { offset, len }) => {
                    match self.file.read(offset, len).await {
                        Ok(bytes) => HostToMedia::Bytes { bytes },
                        Err(err) => {
                            load_error = Some(err);
                            HostToMedia::ReadFailed
                        }
                    }
                }
                Ok(MediaToHost::Failed { message }) => {
                    return Err(load_error.map_or(Ended::Decode(message), Ended::Network));
                }
                Ok(answer) => return Ok(answer),
                Err(err) => return Err(process_ended(err)),
            };
        }
    }
}

fn process_ended(err: axp_browser_ipc::IpcError) -> Ended {
    Ended::Decode(format!("the media process stopped: {err}"))
}

fn wrong_answer() -> Ended {
    Ended::Decode("the media process gave a wrong answer".to_owned())
}
