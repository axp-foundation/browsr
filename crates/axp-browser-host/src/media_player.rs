//! Media players of open pages: one locked-down process per playing file.
//!
//! A page asks for pictures with media commands. The host starts a process for each player,
//! loads the bytes that the process asks for, and sends the pictures to the page's renderer.
//! It plays the sound itself. A page can also append the bytes of a stream.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axp_browser_ipc::{
    FramedTransport, HostToMedia, MediaToHost, WireMediaInfo, WireMediaPicture, WireMediaSound,
    WireMediaSource, WireRealtimeCommand, WireRealtimeEvent, WireSoundBlock, WireSoundStart,
    WireStreamOrder, WireStreamState,
};
use tokio::sync::{Semaphore, mpsc, watch};

use crate::media_file::{MediaFile, MediaNetwork};
use crate::media_sound::{BLOCK_FRAMES, PlayerSound, SoundWork, merge_orders};
use crate::socket_adapter::SocketPairAdapter;
use crate::sound_out::SoundOutput;
use crate::spawn::{ChildRendererConfig, ChildRendererHandle, spawn_media_child};

/// Most media processes of one tab. Further players wait for a free place.
const MAX_PLAYERS_PER_TAB: usize = 16;
/// Most players that one tab tracks, with the waiting ones.
const MAX_TRACKED_PLAYERS_PER_TAB: usize = 64;
/// Pictures a page can ask for before the player takes the first one.
const MAX_QUEUED_SHOWS: usize = 8;
/// Stream orders of one player that wait. A page waits for each answer before it appends more,
/// so only a broken renderer reaches the limit.
const MAX_QUEUED_STREAM_ORDERS: usize = 256;
/// Longest time that a media process has for one answer.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);
/// Time between checks that the page of an idle player still exists.
const IDLE_CHECK: Duration = Duration::from_secs(10);
/// The same time for a player with sound, which must not outlive its page.
const SOUND_CHECK: Duration = Duration::from_millis(250);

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
    stream: mpsc::Sender<WireStreamOrder>,
    sound: watch::Sender<Option<WireMediaSound>>,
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

/// Players of all tabs. Dropping a player ends its process and its sound.
pub(crate) struct MediaPlayers {
    /// `None` for sessions that play no sound.
    output: Option<SoundOutput>,
    tabs: HashMap<u64, TabPlayers>,
}

impl MediaPlayers {
    pub(crate) fn new(output: Option<SoundOutput>) -> Self {
        Self {
            output,
            tabs: HashMap::new(),
        }
    }

    pub(crate) fn handle(&mut self, tab_id: u64, wake: &WakePage, requests: Vec<MediaRequest>) {
        let tab = self.tabs.entry(tab_id).or_insert_with(|| TabPlayers {
            slots: Arc::new(Semaphore::new(MAX_PLAYERS_PER_TAB)),
            players: HashMap::new(),
        });
        for MediaRequest { page, commands } in requests {
            for command in commands {
                tab.handle_command(&page, wake, self.output.as_ref(), command);
            }
        }
    }

    pub(crate) fn close_tab(&mut self, tab_id: u64) {
        self.tabs.remove(&tab_id);
    }
}

impl TabPlayers {
    fn handle_command(
        &mut self,
        page: &MediaPage,
        wake: &WakePage,
        output: Option<&SoundOutput>,
        command: WireRealtimeCommand,
    ) {
        match command {
            WireRealtimeCommand::MediaOpen { player_id, source } => {
                self.players.retain(|_, player| !player.shows.is_closed());
                let key = page.key(player_id);
                self.players.remove(&key);
                let (shows, queue) = mpsc::channel(MAX_QUEUED_SHOWS);
                let (stream, pieces) = mpsc::channel(MAX_QUEUED_STREAM_ORDERS);
                let (sound, orders) = watch::channel(None);
                let orders = Orders {
                    shows: queue,
                    stream: pieces,
                    sound: orders,
                    output: output.cloned(),
                };
                let slots = (self.players.len() < MAX_TRACKED_PLAYERS_PER_TAB)
                    .then(|| Arc::clone(&self.slots));
                let sink = Sink {
                    page: page.clone(),
                    player_id,
                    wake: Arc::clone(wake),
                };
                let task = tokio::spawn(run_player(sink, slots, source, orders)).abort_handle();
                let player = Player {
                    shows,
                    stream,
                    sound,
                    task,
                };
                self.players.insert(key, player);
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
            WireRealtimeCommand::MediaStream { player_id, order } => {
                let key = page.key(player_id);
                let full = self.players.get(&key).is_some_and(|player| {
                    matches!(
                        player.stream.try_send(order),
                        Err(mpsc::error::TrySendError::Full(_))
                    )
                });
                if full {
                    // A stream with a hole must not play on as if nothing was lost.
                    self.players.remove(&key);
                    let sink = Sink {
                        page: page.clone(),
                        player_id,
                        wake: Arc::clone(wake),
                    };
                    let message =
                        format!("more than {MAX_QUEUED_STREAM_ORDERS} changes of the stream wait");
                    tokio::spawn(async move { sink.fail(false, message).await });
                }
            }
            WireRealtimeCommand::MediaSound { player_id, sound } => {
                if let Some(player) = self.players.get(&page.key(player_id)) {
                    player
                        .sound
                        .send_modify(|waiting| merge_orders(waiting, sound));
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
            | WireRealtimeCommand::MediaStream { .. }
            | WireRealtimeCommand::MediaSound { .. }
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

    async fn fail(&self, network: bool, message: String) {
        let failed = WireRealtimeEvent::MediaFailed {
            player_id: self.player_id,
            network,
            message,
        };
        let _ = self.send(failed).await;
    }

    async fn page_exists(&self) -> bool {
        self.page
            .adapter
            .has_document(self.page.frame_id, self.page.document_epoch)
            .await
    }
}

/// What the page asks of a player.
struct Orders {
    shows: mpsc::Receiver<Show>,
    /// Changes of a stream that the page appends.
    stream: mpsc::Receiver<WireStreamOrder>,
    /// The present wish for sound.
    sound: watch::Receiver<Option<WireMediaSound>>,
    output: Option<SoundOutput>,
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
    mut orders: Orders,
) {
    let result = match slots {
        Some(slots) => match slots.acquire_owned().await {
            Ok(_place) => play(&sink, source, &mut orders).await,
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
    sink.fail(network, message).await;
}

/// Open the file of a player. `None` for a stream, which the page appends.
async fn open_file(page: &MediaPage, source: WireMediaSource) -> Result<Option<MediaFile>, Ended> {
    Ok(match (source, &page.network) {
        (WireMediaSource::Bytes(bytes), _) => Some(MediaFile::from_bytes(bytes)),
        (WireMediaSource::Stream, _) => None,
        (WireMediaSource::Url(url), Some(network)) => Some(
            MediaFile::open(network.clone(), url)
                .await
                .map_err(Ended::Network)?,
        ),
        (WireMediaSource::Url(_), None) => {
            return Err(Ended::Network("the page has no network access".to_owned()));
        }
    })
}

async fn play(sink: &Sink, source: WireMediaSource, orders: &mut Orders) -> Result<(), Ended> {
    let file = open_file(&sink.page, source).await?;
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
    let player_id = sink.player_id;
    // The page learns the facts of a stream from the answers to its orders.
    if let Some(info) = process.open().await? {
        sink.send(WireRealtimeEvent::MediaOpened { player_id, info })
            .await?;
    }
    let mut sound = PlayerSound::new(orders.output.take());
    let mut page_seen_at = Instant::now();
    loop {
        // One piece of sound per round, so pictures and sound share the process.
        let busy = match sound.next_work() {
            Some(SoundWork::Decode { start }) => {
                sound.decoded(process.sound(start).await?);
                true
            }
            Some(SoundWork::Report { run, time_us }) => {
                sink.send(WireRealtimeEvent::MediaSound {
                    player_id,
                    run,
                    time_us,
                })
                .await?;
                true
            }
            None => false,
        };
        let check_after = if sound.look_after().is_some() {
            SOUND_CHECK
        } else {
            IDLE_CHECK
        };
        if page_seen_at.elapsed() >= check_after {
            if !sink.page_exists().await {
                return Ok(());
            }
            page_seen_at = Instant::now();
        }
        let pause = if busy {
            Duration::ZERO
        } else {
            sound.look_after().unwrap_or(check_after)
        };
        tokio::select! {
            biased;
            changed = orders.sound.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
                let order = *orders.sound.borrow_and_update();
                sound.follow(order);
            }
            order = orders.stream.recv() => {
                let Some(order) = order else {
                    return Ok(());
                };
                let state = process.stream(order).await?;
                sound.more_can_follow();
                sink.send(WireRealtimeEvent::MediaStream { player_id, state })
                    .await?;
            }
            show = orders.shows.recv() => {
                let Some(mut show) = show else {
                    return Ok(());
                };
                while let Ok(newer) = orders.shows.try_recv() {
                    show = newer;
                }
                let event = match process.show(show).await? {
                    Some(picture) => WireRealtimeEvent::MediaPicture { player_id, picture },
                    None => WireRealtimeEvent::MediaNoPicture { player_id },
                };
                sink.send(event).await?;
            }
            () = tokio::time::sleep(pause) => {}
        }
    }
}

struct MediaProcess {
    transport: FramedTransport,
    /// `None` for a stream that the page appends.
    file: Option<MediaFile>,
    _handle: ChildRendererHandle,
}

impl MediaProcess {
    async fn open(&mut self) -> Result<Option<WireMediaInfo>, Ended> {
        let Some(total_len) = self.file.as_ref().map(MediaFile::len) else {
            return Ok(None);
        };
        match self.ask(HostToMedia::Open { total_len }).await? {
            MediaToHost::Opened(info) => Ok(Some(info)),
            _ => Err(wrong_answer()),
        }
    }

    async fn stream(&mut self, order: WireStreamOrder) -> Result<WireStreamState, Ended> {
        match self.ask(HostToMedia::Stream(order)).await? {
            MediaToHost::Stream(state) => Ok(state),
            _ => Err(wrong_answer()),
        }
    }

    /// Decode a picture. `None` when the page did not append it yet.
    async fn show(&mut self, show: Show) -> Result<Option<WireMediaPicture>, Ended> {
        let request = HostToMedia::Show {
            time_us: show.time_us,
            max_width: show.max_width,
            max_height: show.max_height,
        };
        match self.ask(request).await? {
            MediaToHost::Picture(picture) => Ok(Some(picture)),
            MediaToHost::NoPicture => Ok(None),
            _ => Err(wrong_answer()),
        }
    }

    /// Decode the next sound. `None` when the sound of the file does not play.
    async fn sound(
        &mut self,
        start: Option<WireSoundStart>,
    ) -> Result<Option<WireSoundBlock>, Ended> {
        let request = HostToMedia::Sound {
            start,
            frames: BLOCK_FRAMES,
        };
        match self.ask(request).await? {
            MediaToHost::Sound(block) => Ok(Some(block)),
            MediaToHost::NoSound { .. } => Ok(None),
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
                    let read = match &mut self.file {
                        Some(file) => file.read(offset, len).await,
                        None => Err("a stream has no file".to_owned()),
                    };
                    match read {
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
