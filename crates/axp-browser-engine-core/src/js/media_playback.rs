//! Loading and playback of media elements: picks the source, runs players in the host, and
//! dispatches the media events.

use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};

use axp_browser_ipc::{WireMediaInfo, WireMediaSource, WireRealtimeCommand, WireRealtimeEvent};
use ecmar::{EcmaResult, Vm};

use crate::dom::SlabDom;
use crate::js::autoplay::{AutoplayDecision, check_and_record_autoplay};
use crate::js::dom_bridge::{DomBridgeState, with_bridge};
use crate::js::ecmar_rt::{get_vm_data, get_vm_data_mut, type_error};
use crate::js::element::ElementHandle;
use crate::js::events::dispatch_event_with_options;
use crate::js::focus_forms::resolve_url_attr;
use crate::js::iframe::read_doc_dom;
use crate::js::iframe_store::ChildFrameDoc;
use crate::js::media_clock::PlayFlags;
use crate::js::media_frame_callbacks::{drop_frame_callbacks, run_frame_callbacks};
use crate::js::media_plays::{keep_alive, release_idle_elements, settle_plays, take_plays};
use crate::js::media_ranges::is_http_media_url;
use crate::js::media_source::{
    attach_element, detach_element, dispatch_source_events, element_failed, has_source_events,
    is_source_url, receive_stream_state,
};
use crate::js::media_state::{
    HAVE_CURRENT_DATA, HAVE_FUTURE_DATA, HAVE_METADATA, MediaElementState, MediaFeed, MediaKey,
    MediaPlayer, MediaShowRequest, MediaStore, MediaTurnOutput, NETWORK_EMPTY, NETWORK_IDLE,
    NETWORK_LOADING, NETWORK_NO_SOURCE, VideoBoxUpdate,
};
use crate::js::media_types::can_play_mime;

/// Largest `blob:` or `data:` file, below the size limit of one message to the host.
const MAX_INLINE_FILE_BYTES: usize = 12 * 1024 * 1024;
/// Paused players that keep their decoder. Others open again on `play()` or a seek.
const MAX_IDLE_PLAYERS: usize = 6;

/// Player number, unique among all documents of this process.
static NEXT_PLAYER_ID: AtomicU64 = AtomicU64::new(1);

const ERR_NETWORK: u32 = 2;
const ERR_DECODE: u32 = 3;
const ERR_SRC_NOT_SUPPORTED: u32 = 4;

/// What the document says about a media element.
#[derive(Debug, Clone)]
pub(crate) struct MediaFacts {
    pub(super) key: MediaKey,
    is_video: bool,
    connected: bool,
    /// Raw `src` attribute.
    src: Option<String>,
    /// Absolute `src`, or the playable `<source>` children in order.
    candidates: Vec<(ElementHandle, String)>,
    autoplay: bool,
    looped: bool,
    muted: bool,
    has_poster: bool,
    preload_none: bool,
}

fn is_media_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("video") || tag.eq_ignore_ascii_case("audio")
}

/// Return `true` when `dom` holds a media element. Such a page needs a script realm to play it.
pub(crate) fn has_media_element(dom: &SlabDom) -> bool {
    dom.iter_slots()
        .any(|slot| slot.tag().is_some_and(is_media_tag))
}

/// Return `true` when a same-process child document that can run scripts holds a media element.
pub(crate) fn child_needs_media_realm(children: &HashMap<u32, ChildFrameDoc>) -> bool {
    children
        .values()
        .any(|child| child.allow_scripts && has_media_element(&child.dom))
}

fn read_facts(state: &DomBridgeState, handle: &ElementHandle) -> Option<MediaFacts> {
    let node = state.dom.get_checked(handle.slot, handle.generation)?;
    let tag = node.tag().filter(|tag| is_media_tag(tag))?;
    let src = node.attr("src").map(str::to_owned);
    let candidates = if src.is_some() {
        let url = resolve_url_attr(state, handle, "src", false);
        vec![(handle.clone(), url)]
    } else {
        node.children
            .iter()
            .filter_map(|&slot| state.dom.get(slot))
            .filter(|child| {
                child
                    .tag()
                    .is_some_and(|tag| tag.eq_ignore_ascii_case("source"))
                    && child.attr("type").is_none_or(|mime| {
                        mime.trim().is_empty() || !can_play_mime(mime).is_empty()
                    })
            })
            .map(|child| {
                let source = ElementHandle {
                    slot: child.slot_index,
                    generation: child.generation,
                    doc_id: handle.doc_id,
                };
                let url = resolve_url_attr(state, &source, "src", false);
                (source, url)
            })
            .collect()
    };
    Some(MediaFacts {
        key: MediaKey::of(handle),
        is_video: tag.eq_ignore_ascii_case("video"),
        connected: state.dom.is_connected(handle.slot),
        src,
        candidates,
        autoplay: node.attr("autoplay").is_some(),
        looped: node.attr("loop").is_some(),
        muted: node.attr("muted").is_some(),
        has_poster: node
            .attr("poster")
            .is_some_and(|url| !url.trim().is_empty()),
        preload_none: node
            .attr("preload")
            .is_some_and(|mode| mode.trim().eq_ignore_ascii_case("none")),
    })
}

/// Read the attributes of `handle`, or fail when it is not a media element any more.
pub(crate) fn facts_of(vm: &Vm, handle: &ElementHandle) -> EcmaResult<MediaFacts> {
    read_doc_dom(vm, handle.doc_id, |state| read_facts(state, handle))?
        .ok_or_else(|| type_error("not a live media element"))
}

fn facts_of_all(vm: &Vm) -> EcmaResult<Vec<MediaFacts>> {
    let mut docs: Vec<Option<u32>> = vec![None];
    docs.extend(with_bridge(vm, |state| {
        state
            .child_frames
            .iter()
            // The sandbox of an iframe that blocks scripts also blocks playback on its own.
            .filter(|(_, child)| child.allow_scripts)
            .map(|(&doc_id, _)| Some(doc_id))
            .collect::<Vec<_>>()
    })?);
    let mut all = Vec::new();
    for doc_id in docs {
        read_doc_dom(vm, doc_id, |state| {
            for node in state.dom.iter_slots() {
                if node.tag().is_some_and(is_media_tag) {
                    let handle = ElementHandle {
                        slot: node.slot_index,
                        generation: node.generation,
                        doc_id,
                    };
                    all.extend(read_facts(state, &handle));
                }
            }
        })?;
    }
    Ok(all)
}

fn store_mut(vm: &mut Vm) -> EcmaResult<&mut MediaStore> {
    get_vm_data_mut::<MediaStore>(vm).ok_or_else(|| type_error("media store not initialized"))
}

impl MediaStore {
    /// State of the element that `facts` describes, created on first use.
    pub(crate) fn state_of(&mut self, facts: &MediaFacts) -> &mut MediaElementState {
        self.elements
            .entry(facts.key)
            .or_insert_with(|| MediaElementState {
                muted: facts.muted,
                ..MediaElementState::default()
            })
    }

    fn close_player(&mut self, key: MediaKey) {
        if let Some(player) = self.elements.get_mut(&key).and_then(|st| st.player.take()) {
            self.commands.push_back(WireRealtimeCommand::MediaClose {
                player_id: player.id,
            });
        }
    }

    fn clear_box(&mut self, key: MediaKey) {
        self.output.boxes.push(VideoBoxUpdate {
            doc_id: key.doc_id,
            slot: key.slot,
            picture: None,
        });
    }

    fn key_of_player(&self, player_id: u64) -> Option<MediaKey> {
        self.elements
            .iter()
            .find(|(_, st)| st.player.as_ref().is_some_and(|p| p.id == player_id))
            .map(|(key, _)| *key)
    }
}

/// Drop the present file of an element and select a source again.
pub(crate) fn load_element(vm: &mut Vm, facts: &MediaFacts) -> EcmaResult<()> {
    keep_alive(vm, facts.key)?;
    detach_element(vm, facts.key)?;
    let store = store_mut(vm)?;
    store.state_of(facts);
    store.close_player(facts.key);
    store.clear_box(facts.key);
    let st = store.state_of(facts);
    let was_playing = !st.paused;
    let mut fresh = MediaElementState {
        muted: st.muted,
        volume: st.volume,
        default_playback_rate: st.default_playback_rate,
        playback_rate: st.default_playback_rate,
        keep_pitch: st.keep_pitch,
        was_connected: st.was_connected,
        selected_src: facts.src.clone(),
        events: std::mem::take(&mut st.events),
        ..MediaElementState::default()
    };
    if st.network_state != NETWORK_EMPTY {
        if st.network_state == NETWORK_LOADING {
            fresh.queue("abort");
        }
        fresh.queue("emptied");
    }
    *st = fresh;
    if was_playing {
        settle_plays(vm, facts.key, Err(("AbortError", "The media loads again.")))?;
    }
    select_source(vm, facts)
}

/// Take the next candidate that was not tried yet.
fn select_source(vm: &mut Vm, facts: &MediaFacts) -> EcmaResult<()> {
    let store = store_mut(vm)?;
    let tried = store.state_of(facts).tried_sources;
    let Some((source, url)) = facts.candidates.get(tried).cloned() else {
        if facts.candidates.is_empty() {
            return Ok(());
        }
        let st = store.state_of(facts);
        st.network_state = NETWORK_NO_SOURCE;
        st.feed = MediaFeed::None;
        if facts.src.is_some() {
            st.queue("error");
        }
        return settle_plays(
            vm,
            facts.key,
            Err(("NotSupportedError", "The element has no supported source.")),
        );
    };
    let st = store.state_of(facts);
    st.tried_sources += 1;
    st.current_src.clone_from(&url);
    st.queue("loadstart");
    if is_source_url(vm, &url) {
        return open_stream(vm, facts, &source, &url);
    }
    if url.is_empty() {
        let message = "the src attribute is empty or not a valid address";
        return fail_source(vm, facts, &source, ERR_SRC_NOT_SUPPORTED, message);
    }
    let st = store_mut(vm)?.state_of(facts);
    st.feed = MediaFeed::File;
    st.network_state = NETWORK_IDLE;
    open_if_wanted(vm, facts)
}

/// Start a player that waits for the data of a `MediaSource`.
fn open_stream(
    vm: &mut Vm,
    facts: &MediaFacts,
    source: &ElementHandle,
    url: &str,
) -> EcmaResult<()> {
    let player_id = NEXT_PLAYER_ID.fetch_add(1, Ordering::Relaxed);
    if !attach_element(vm, url, facts.key, player_id)? {
        let message = "another element plays the MediaSource already";
        return fail_source(vm, facts, source, ERR_SRC_NOT_SUPPORTED, message);
    }
    let store = store_mut(vm)?;
    let st = store.state_of(facts);
    st.feed = MediaFeed::Stream;
    st.network_state = NETWORK_LOADING;
    st.player = Some(MediaPlayer {
        id: player_id,
        ..MediaPlayer::default()
    });
    store.commands.push_back(WireRealtimeCommand::MediaOpen {
        player_id,
        source: WireMediaSource::Stream,
    });
    Ok(())
}

/// The stream of the element at `key` ended with an error.
pub(crate) fn fail_element(vm: &mut Vm, key: MediaKey, code: u32, message: &str) -> EcmaResult<()> {
    let Ok(facts) = facts_of(vm, &key.handle()) else {
        return Ok(());
    };
    let known = store_mut(vm)?.state_of(&facts).metadata_loaded;
    let code = if known { code } else { ERR_SRC_NOT_SUPPORTED };
    fail_current(vm, &facts, code, message)
}

/// The stream of the element at `key` has track data for `info`.
pub(crate) fn element_has_metadata(
    vm: &mut Vm,
    key: MediaKey,
    info: WireMediaInfo,
) -> EcmaResult<()> {
    let Ok(facts) = facts_of(vm, &key.handle()) else {
        return Ok(());
    };
    let st = store_mut(vm)?.state_of(&facts);
    let Some(player) = &mut st.player else {
        return Ok(());
    };
    let had_pictures = player.pictures;
    player.pictures = facts.is_video && info.width > 0;
    // A later size belongs to pictures that are not on screen yet.
    let size = player.info.filter(|_| had_pictures);
    player.info = Some(WireMediaInfo {
        width: size.map_or(info.width, |size| size.width),
        height: size.map_or(info.height, |size| size.height),
        ..info
    });
    st.has_audio = info.has_audio;
    if st.metadata_loaded {
        return Ok(());
    }
    take_metadata(vm, &facts, info)
}

/// Take the size of the media, and tell the page that it is known.
fn take_metadata(vm: &mut Vm, facts: &MediaFacts, info: WireMediaInfo) -> EcmaResult<()> {
    let st = store_mut(vm)?.state_of(facts);
    st.metadata_loaded = true;
    st.ready_state = HAVE_METADATA;
    if facts.is_video {
        (st.video_width, st.video_height) = (info.width, info.height);
        st.queue("resize");
    }
    st.queue("loadedmetadata");
    if facts.is_video && info.width > 0 {
        set_natural_size(vm, facts.key, (info.width, info.height))?;
    }
    Ok(())
}

/// Start a player when the element has a file, no player, and a reason to load.
pub(crate) fn open_if_wanted(vm: &mut Vm, facts: &MediaFacts) -> EcmaResult<()> {
    let store = store_mut(vm)?;
    let st = store.state_of(facts);
    let loads_itself = !facts.preload_none || (facts.autoplay && st.can_autoplay);
    let wanted = st.wants_data || (!st.metadata_loaded && loads_itself);
    if st.feed != MediaFeed::File || st.player.is_some() || st.error.is_some() || !wanted {
        return Ok(());
    }
    let url = st.current_src.clone();
    let source = if is_http_media_url(&url) {
        Ok(WireMediaSource::Url(url))
    } else {
        inline_file(vm, &url).map(WireMediaSource::Bytes)
    };
    match source {
        Ok(source) => {
            let store = store_mut(vm)?;
            let player_id = NEXT_PLAYER_ID.fetch_add(1, Ordering::Relaxed);
            let st = store.state_of(facts);
            st.network_state = NETWORK_LOADING;
            st.player = Some(MediaPlayer {
                id: player_id,
                ..MediaPlayer::default()
            });
            store
                .commands
                .push_back(WireRealtimeCommand::MediaOpen { player_id, source });
            Ok(())
        }
        Err(message) => fail_current(vm, facts, ERR_SRC_NOT_SUPPORTED, message),
    }
}

fn inline_file(vm: &Vm, url: &str) -> Result<Vec<u8>, &'static str> {
    let bytes = if let Some((bytes, _)) = crate::js::blob::lookup_blob(vm, url) {
        bytes
    } else if let Some(data) = crate::js::data_url::decode_data_url(url, MAX_INLINE_FILE_BYTES) {
        data.body_bytes.to_vec()
    } else {
        return Err("the address is not http, https, blob, or data");
    };
    if bytes.len() > MAX_INLINE_FILE_BYTES {
        return Err("the blob is larger than 12 MiB");
    }
    Ok(bytes)
}

fn fail_current(vm: &mut Vm, facts: &MediaFacts, code: u32, message: &str) -> EcmaResult<()> {
    let tried = store_mut(vm)?.state_of(facts).tried_sources;
    let source = tried
        .checked_sub(1)
        .and_then(|index| facts.candidates.get(index))
        .map_or_else(|| facts.key.handle(), |(source, _)| source.clone());
    fail_source(vm, facts, &source, code, message)
}

/// Give up on `source`: try the next `<source>`, or report the error on the element.
fn fail_source(
    vm: &mut Vm,
    facts: &MediaFacts,
    source: &ElementHandle,
    code: u32,
    message: &str,
) -> EcmaResult<()> {
    let store = store_mut(vm)?;
    store.close_player(facts.key);
    let st = store.state_of(facts);
    if facts.src.is_none() && !st.metadata_loaded {
        store.failed_sources.push(source.clone());
        return select_source(vm, facts);
    }
    st.error = Some((code, message.to_owned()));
    st.network_state = if st.metadata_loaded {
        NETWORK_IDLE
    } else {
        NETWORK_NO_SOURCE
    };
    st.seeking = false;
    st.queue("error");
    settle_plays(vm, facts.key, Err(("NotSupportedError", message)))
}

/// Take an answer of the host for one of the players.
pub(crate) fn deliver_media_event(vm: &mut Vm, event: WireRealtimeEvent) -> EcmaResult<()> {
    let player_id = match &event {
        WireRealtimeEvent::MediaOpened { player_id, .. }
        | WireRealtimeEvent::MediaPicture { player_id, .. }
        | WireRealtimeEvent::MediaNoPicture { player_id }
        | WireRealtimeEvent::MediaStream { player_id, .. }
        | WireRealtimeEvent::MediaSound { player_id, .. }
        | WireRealtimeEvent::MediaFailed { player_id, .. } => *player_id,
        _ => return Ok(()),
    };
    let store = store_mut(vm)?;
    let Some(key) = store.key_of_player(player_id) else {
        return Ok(());
    };
    let Ok(facts) = facts_of(vm, &key.handle()) else {
        return Ok(());
    };
    let st = store_mut(vm)?.state_of(&facts);
    match event {
        WireRealtimeEvent::MediaOpened { info, .. } => {
            if let Some(player) = &mut st.player {
                player.info = Some(info);
                player.pictures = facts.is_video && info.width > 0;
            }
            st.network_state = NETWORK_IDLE;
            st.has_audio = info.has_audio;
            st.duration = info.duration_us as f64 / 1e6;
            st.current_time = st.current_time.min(st.duration);
            if st.metadata_loaded {
                return Ok(());
            }
            st.queue("durationchange");
            take_metadata(vm, &facts, info)
        }
        WireRealtimeEvent::MediaPicture { picture, .. } => {
            if st.receive(picture) {
                settle_plays(vm, key, Ok(()))?;
            }
            Ok(())
        }
        WireRealtimeEvent::MediaNoPicture { .. } => {
            st.receive_nothing();
            Ok(())
        }
        WireRealtimeEvent::MediaStream { state, .. } => receive_stream_state(vm, key, state),
        WireRealtimeEvent::MediaSound { run, time_us, .. } => {
            if let Some(player) = &mut st.player {
                player.sound.hear(run, time_us);
            }
            Ok(())
        }
        WireRealtimeEvent::MediaFailed {
            network, message, ..
        } => {
            // The host already ended this player.
            st.player = None;
            element_failed(vm, key)?;
            let st = store_mut(vm)?.state_of(&facts);
            let code = match (st.metadata_loaded, network) {
                (false, _) => ERR_SRC_NOT_SUPPORTED,
                (true, true) => ERR_NETWORK,
                (true, false) => ERR_DECODE,
            };
            fail_current(vm, &facts, code, &message)
        }
        _ => Ok(()),
    }
}

/// Tell the layout the size that the box takes without CSS.
fn set_natural_size(vm: &Vm, key: MediaKey, size: (u32, u32)) -> EcmaResult<()> {
    read_doc_dom(vm, key.doc_id, |state| {
        let changed = state.dom.get_mut(key.slot).is_some_and(|node| {
            node.generation == key.generation && node.natural_size.replace(size) != Some(size)
        });
        state.dom_mutated |= changed;
    })
}

/// Load new media elements, move the clocks, and dispatch what happened.
pub(crate) fn run_media_turn(vm: &mut Vm) -> EcmaResult<()> {
    let all = facts_of_all(vm)?;
    let now_ms = with_bridge(vm, |state| state.elapsed_ms())?;
    drop_dead_elements(vm, &all)?;
    let mut due: Option<u64> = None;
    for facts in &all {
        follow_document(vm, facts)?;
        start_autoplay(vm, facts)?;
        let step = step_element(vm, facts, now_ms)?;
        due = due.into_iter().chain(step).min();
    }
    let store = store_mut(vm)?;
    store.next_due_ms = due;
    park_idle_players(store);
    dispatch_queued_events(vm)?;
    dispatch_source_events(vm)?;
    run_frame_callbacks(vm, now_ms)?;
    release_idle_elements(vm);
    Ok(())
}

/// Set the videos of the page that nobody sees now, by slot.
pub(crate) fn set_videos_out_of_view(vm: &mut Vm, slots: BTreeSet<u32>) {
    if let Some(store) = get_vm_data_mut::<MediaStore>(vm) {
        store.out_of_view = slots;
    }
}

/// Milliseconds until media needs a turn, or `None` when nothing plays.
pub(crate) fn next_media_due_ms(vm: &Vm) -> Option<u64> {
    let store = get_vm_data::<MediaStore>(vm)?;
    let has_work = !store.commands.is_empty()
        || !store.failed_sources.is_empty()
        || store.elements.values().any(|st| !st.events.is_empty());
    if has_work || has_source_events(vm) {
        Some(0)
    } else {
        store.next_due_ms
    }
}

/// Take what the turn produced, with at most `max_commands` commands for the host.
pub(crate) fn take_media_output(
    vm: &mut Vm,
    max_commands: usize,
) -> (MediaTurnOutput, Vec<WireRealtimeCommand>) {
    let Some(store) = get_vm_data_mut::<MediaStore>(vm) else {
        return Default::default();
    };
    let count = store.commands.len().min(max_commands);
    (
        std::mem::take(&mut store.output),
        store.commands.drain(..count).collect(),
    )
}

fn drop_dead_elements(vm: &mut Vm, all: &[MediaFacts]) -> EcmaResult<()> {
    let store = store_mut(vm)?;
    if store.elements.is_empty() {
        return Ok(());
    }
    let live: std::collections::HashSet<MediaKey> = all.iter().map(|facts| facts.key).collect();
    let dead: Vec<MediaKey> = store
        .elements
        .keys()
        .copied()
        .filter(|key| !live.contains(key))
        .collect();
    for key in &dead {
        store.close_player(*key);
        store.clear_box(*key);
        store.elements.remove(key);
    }
    for key in dead {
        detach_element(vm, key)?;
        let _ = take_plays(vm, key);
        drop_frame_callbacks(vm, key);
    }
    Ok(())
}

/// React to a new source, a changed `src`, and a removed element.
fn follow_document(vm: &mut Vm, facts: &MediaFacts) -> EcmaResult<()> {
    let store = store_mut(vm)?;
    if !facts.connected && !store.elements.contains_key(&facts.key) {
        return Ok(());
    }
    let st = store.state_of(facts);
    let was_connected = std::mem::replace(&mut st.was_connected, facts.connected);
    let removed = was_connected && !facts.connected && !st.paused;
    let new_src = facts.src.is_some() && facts.src != st.selected_src;
    let first = facts.connected
        && st.feed == MediaFeed::None
        && st.network_state == NETWORK_EMPTY
        && !facts.candidates.is_empty();
    if removed {
        pause_element(vm, facts)?;
    }
    if new_src || first {
        return load_element(vm, facts);
    }
    open_if_wanted(vm, facts)
}

/// Ask the autoplay policy whether `facts` can start to play now.
pub(crate) fn playback_allowed(vm: &mut Vm, facts: &MediaFacts) -> EcmaResult<bool> {
    let st = store_mut(vm)?.state_of(facts);
    let silent = st.muted || st.volume <= 0.0 || (st.metadata_loaded && !st.has_audio);
    let src = st.current_src.clone();
    let origin = with_bridge(vm, |state| {
        state
            .base_url
            .as_deref()
            .and_then(|url| url::Url::parse(url).ok())
            .map(|url| url.origin().ascii_serialization())
            .unwrap_or_default()
    })
    .unwrap_or_default();
    Ok(check_and_record_autoplay(vm, origin, silent, src) == AutoplayDecision::Allow)
}

fn start_autoplay(vm: &mut Vm, facts: &MediaFacts) -> EcmaResult<()> {
    let ready = facts.autoplay
        && facts.connected
        && get_vm_data::<MediaStore>(vm)
            .and_then(|store| store.elements.get(&facts.key))
            .is_some_and(|st| {
                st.paused && st.can_autoplay && !st.ended && st.ready_state >= HAVE_FUTURE_DATA
            });
    if !ready {
        return Ok(());
    }
    let allowed = playback_allowed(vm, facts)?;
    let st = store_mut(vm)?.state_of(facts);
    st.can_autoplay = false;
    if allowed {
        st.paused = false;
        st.queue("play");
        st.queue("playing");
    }
    Ok(())
}

fn step_element(vm: &mut Vm, facts: &MediaFacts, now_ms: f64) -> EcmaResult<Option<u64>> {
    let store = store_mut(vm)?;
    let out_of_view = facts.key.doc_id.is_none() && store.out_of_view.contains(&facts.key.slot);
    let Some(st) = store.elements.get_mut(&facts.key) else {
        return Ok(None);
    };
    let step = st.step(
        now_ms,
        PlayFlags {
            looped: facts.looped,
            has_poster: facts.has_poster,
            out_of_view,
        },
    );
    let (doc_id, slot) = (facts.key.doc_id, facts.key.slot);
    if let Some(player) = &st.player
        && let Some(sound) = step.sound
    {
        store.commands.push_back(WireRealtimeCommand::MediaSound {
            player_id: player.id,
            sound,
        });
    }
    if let Some(player) = &st.player
        && let Some(info) = player.info
        && let Some(time_us) = step.ask_us
    {
        store.output.shows.push(MediaShowRequest {
            player_id: player.id,
            time_us,
            doc_id,
            slot,
            natural: (info.width, info.height),
        });
    }
    let shown = step.show.filter(|_| facts.is_video);
    let size = shown.as_ref().map(|p| (p.natural_width, p.natural_height));
    let resized = size
        .filter(|size| st.feed == MediaFeed::Stream && *size != (st.video_width, st.video_height));
    if let Some((width, height)) = resized {
        (st.video_width, st.video_height) = (width, height);
        if let Some(info) = st.player.as_mut().and_then(|player| player.info.as_mut()) {
            (info.width, info.height) = (width, height);
        }
        st.queue("resize");
    }
    if let Some(picture) = shown {
        store.output.boxes.push(VideoBoxUpdate {
            doc_id,
            slot,
            picture: Some((picture.width, picture.height, picture.rgba)),
        });
    }
    let due_ms = step.due_ms;
    if let Some(size) = resized {
        set_natural_size(vm, facts.key, size)?;
    }
    if step.resumes {
        settle_plays(vm, facts.key, Ok(()))?;
    }
    Ok(due_ms)
}

fn park_idle_players(store: &mut MediaStore) {
    let mut idle: Vec<MediaKey> = store
        .elements
        .iter()
        .filter(|(_, st)| {
            st.paused
                && st.feed == MediaFeed::File
                && !st.seeking
                && st.ready_state >= HAVE_CURRENT_DATA
                && st.player.as_ref().is_some_and(|player| {
                    player.asked_us.is_none() && (player.shown_until.is_some() || !player.pictures)
                })
        })
        .map(|(key, _)| *key)
        .collect();
    if idle.len() <= MAX_IDLE_PLAYERS {
        return;
    }
    idle.sort_unstable();
    for key in idle.split_off(MAX_IDLE_PLAYERS) {
        store.close_player(key);
        if let Some(st) = store.elements.get_mut(&key) {
            st.wants_data = false;
        }
    }
}

fn dispatch_queued_events(vm: &mut Vm) -> EcmaResult<()> {
    let store = store_mut(vm)?;
    let failed = std::mem::take(&mut store.failed_sources);
    let mut queued: Vec<(MediaKey, Vec<&'static str>)> = store
        .elements
        .iter_mut()
        .filter(|(_, st)| !st.events.is_empty())
        .map(|(key, st)| (*key, st.events.drain(..).collect()))
        .collect();
    queued.sort_unstable();
    let events = failed.into_iter().map(|source| (source, "error")).chain(
        queued
            .into_iter()
            .flat_map(|(key, events)| events.into_iter().map(move |ev| (key.handle(), ev))),
    );
    for (handle, event) in events {
        // An error in one listener does not stop the other events.
        let _ = dispatch_event_with_options(handle, event, false, false, vm);
        let _ = vm.drain_microtasks();
    }
    Ok(())
}

/// Stop playback. Without effect on a paused element.
pub(crate) fn pause_element(vm: &mut Vm, facts: &MediaFacts) -> EcmaResult<()> {
    let st = store_mut(vm)?.state_of(facts);
    st.can_autoplay = false;
    if st.paused {
        return Ok(());
    }
    st.paused = true;
    st.queue("timeupdate");
    st.queue("pause");
    settle_plays(
        vm,
        facts.key,
        Err((
            "AbortError",
            "The play() request was interrupted by pause().",
        )),
    )
}
