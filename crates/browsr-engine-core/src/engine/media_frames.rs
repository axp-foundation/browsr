//! Live decoded RGBA video frame attachment for [`CoreRenderer::capture`].

use std::collections::{BTreeSet, HashMap};

use browsr_ipc::{WireMediaSource, WireRealtimeCommand, WireRealtimeEvent, WireStreamWork};

use crate::error::CoreEngineError;
use crate::js::{JsRunOutcome, MediaShowRequest, MediaTurnOutput, VideoBoxUpdate};
use crate::layout::Rect;

use super::CoreRenderer;
use super::agent_pool::AgentKey;
use super::child_frames::{ChildRef, ChildStore};
use super::frame_state::FrameState;

/// Payload of the commands in one message, below the size limit of a message.
const MAX_COMMAND_BYTES_PER_MESSAGE: usize = 13 * 1024 * 1024;
const MAX_VIDEO_FRAME_SLOTS: usize = 16;
const MAX_VIDEO_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_VIDEO_FRAMES_TOTAL_BYTES: usize = 64 * 1024 * 1024;

impl CoreRenderer {
    /// Push a decoded RGBA8 video frame for DOM element `slot` inside `frame_id`.
    ///
    /// Replaces any previously pushed frame for the same slot and advances the frame cursor.
    pub fn push_video_frame(
        &mut self,
        frame_id: u64,
        slot: u32,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Result<(), CoreEngineError> {
        if width == 0 || height == 0 {
            return Err(CoreEngineError::Paint(format!(
                "video frame dimensions must be non-zero, got {width}x{height}"
            )));
        }
        let expected_len = usize::try_from(width)
            .ok()
            .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| {
                CoreEngineError::Paint(format!("video frame dimensions overflow: {width}x{height}"))
            })?;
        if expected_len > MAX_VIDEO_FRAME_BYTES {
            return Err(CoreEngineError::Paint(format!(
                "video frame size {expected_len} exceeds limit {MAX_VIDEO_FRAME_BYTES}"
            )));
        }
        if rgba.len() != expected_len {
            return Err(CoreEngineError::Paint(format!(
                "video frame RGBA length mismatch: expected {expected_len}, got {}",
                rgba.len()
            )));
        }
        let frame = self
            .frames
            .get_mut(&frame_id)
            .ok_or(CoreEngineError::UnknownFrame(frame_id))?;
        store_picture(&mut frame.media.pictures, slot, (width, height, rgba))?;
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
        Ok(())
    }
}

/// Decoded pictures `(width, height, rgba)` by element slot.
pub(crate) type PictureMap = HashMap<u32, (u32, u32, Vec<u8>)>;

/// Media state of a page and its iframes.
#[derive(Debug, Default)]
pub(super) struct FrameMedia {
    /// Video pictures of the page.
    pub(super) pictures: PictureMap,
    /// Video pictures of same-process child documents, by document.
    child_pictures: HashMap<u32, PictureMap>,
    /// Slots of the page's videos that asked for pictures.
    videos: BTreeSet<u32>,
    /// Those of `videos` that nobody sees now, as last told to the script realm.
    out_of_view: BTreeSet<u32>,
    /// Agent that owns each media player of an iframe of another origin.
    agent_players: HashMap<u64, AgentKey>,
}

/// Put `picture` into the box of `slot`, within the picture limits of one document.
fn store_picture(
    pictures: &mut PictureMap,
    slot: u32,
    picture: (u32, u32, Vec<u8>),
) -> Result<(), CoreEngineError> {
    if !pictures.contains_key(&slot) && pictures.len() >= MAX_VIDEO_FRAME_SLOTS {
        return Err(CoreEngineError::Paint(format!(
            "video frame slot limit exceeded: max {MAX_VIDEO_FRAME_SLOTS}"
        )));
    }
    let others: usize = pictures
        .iter()
        .filter(|(key, _)| **key != slot)
        .map(|(_, (_, _, rgba))| rgba.len())
        .sum();
    let total = others.saturating_add(picture.2.len());
    if total > MAX_VIDEO_FRAMES_TOTAL_BYTES {
        return Err(CoreEngineError::Paint(format!(
            "video frame total byte budget exceeded: {total} > {MAX_VIDEO_FRAMES_TOTAL_BYTES}"
        )));
    }
    pictures.insert(slot, picture);
    Ok(())
}

/// Show the new pictures of one script turn of the page and pass its picture requests to the host.
pub(super) fn apply_media_output(frame: &mut FrameState, media: &MediaTurnOutput) {
    for show in &media.shows {
        if show.doc_id.is_none() {
            frame.media.videos.insert(show.slot);
        }
        let bounds = match show.doc_id {
            None => frame.layout.box_for_slot(show.slot).map(|b| b.bounds),
            Some(_) => Some(viewport_rect(frame)),
        };
        request_picture(frame, show, bounds);
    }
    let mut changed = false;
    for update in &media.boxes {
        let pictures = match update.doc_id {
            None => &mut frame.media.pictures,
            Some(doc) => frame.media.child_pictures.entry(doc).or_default(),
        };
        changed |= update_box(pictures, update);
    }
    mark_repaint(frame, changed);
}

/// Take the commands of `waiting` that fit into one message to the host.
pub(super) fn take_commands_for_message(
    waiting: &mut Vec<WireRealtimeCommand>,
) -> Vec<WireRealtimeCommand> {
    let mut bytes = 0usize;
    let count = waiting
        .iter()
        .take(browsr_ipc::MAX_REALTIME_COMMANDS_PER_TICK)
        .take_while(|command| {
            let first = bytes == 0;
            bytes = bytes.saturating_add(payload_bytes(command)).max(1);
            first || bytes <= MAX_COMMAND_BYTES_PER_MESSAGE
        })
        .count();
    waiting.drain(..count).collect()
}

fn payload_bytes(command: &WireRealtimeCommand) -> usize {
    match command {
        WireRealtimeCommand::MediaOpen {
            source: WireMediaSource::Bytes(bytes),
            ..
        } => bytes.len(),
        WireRealtimeCommand::MediaStream { order, .. } => match &order.work {
            WireStreamWork::Append { bytes, .. } => bytes.len(),
            _ => 0,
        },
        WireRealtimeCommand::WsSendText { text, .. } => text.len(),
        WireRealtimeCommand::WsSendBinary { data, .. } => data.len(),
        _ => 0,
    }
}

/// Do the same for a turn of an iframe that runs in the agent of another origin.
pub(super) fn apply_agent_media(frame: &mut FrameState, outcome: &JsRunOutcome) {
    let Some(key) = frame
        .agent_pool
        .key_for_frame(outcome.document_frame_id)
        .cloned()
    else {
        return;
    };
    for command in &outcome.realtime_commands {
        match command {
            browsr_proto::WireRealtimeCommand::MediaOpen { player_id, .. } => {
                frame.media.agent_players.insert(*player_id, key.clone());
            }
            browsr_proto::WireRealtimeCommand::MediaClose { player_id } => {
                frame.media.agent_players.remove(player_id);
            }
            browsr_proto::WireRealtimeCommand::MediaSound { .. }
            | browsr_proto::WireRealtimeCommand::MediaStream { .. } => {}
            _ => continue,
        }
        frame.pending_realtime_commands.push(command.clone().into());
    }
    for show in &outcome.media.shows {
        let bounds = viewport_rect(frame);
        request_picture(frame, show, Some(bounds));
    }
    let mut changed = false;
    if let Some(agent) = frame.agent_pool.get_agent_mut(&key) {
        for update in &outcome.media.boxes {
            let owner = agent
                .docs
                .iter()
                .find(|(_, doc)| agent.realm_doc_id(doc) == update.doc_id)
                .map(|(&frame_id, _)| frame_id);
            if let Some(doc) = owner.and_then(|id| agent.docs.get_mut(&id)) {
                changed |= update_box(&mut doc.video_frames, update);
            }
        }
    }
    mark_repaint(frame, changed);
}

/// Take the host events of the page and hand those for iframe players to their agents.
///
/// Players of removed agents get closed.
pub(super) fn take_page_events(frame: &mut FrameState) -> Vec<WireRealtimeEvent> {
    let events = std::mem::take(&mut frame.pending_realtime_events);
    if frame.media.agent_players.is_empty() {
        return events;
    }
    let FrameState {
        media: FrameMedia { agent_players, .. },
        agent_pool,
        pending_realtime_commands,
        ..
    } = frame;
    agent_players.retain(|&player_id, key| {
        let alive = agent_pool.get_agent(key).is_some();
        if !alive {
            pending_realtime_commands.push(WireRealtimeCommand::MediaClose { player_id });
        }
        alive
    });
    let mut page_events = Vec::new();
    for event in events {
        let agent = media_player_of(&event)
            .and_then(|player_id| agent_players.get(&player_id))
            .and_then(|key| agent_pool.get_agent_mut(key));
        match agent {
            Some(agent) => agent.actor.queue_realtime_events(vec![event.into()]),
            None => page_events.push(event),
        }
    }
    page_events
}

/// Tell the script realm of the page which videos nobody sees now.
///
/// Such a video keeps its clock and events. It needs no decoder time and no repaint.
pub(super) fn follow_video_visibility(frame: &mut FrameState) {
    // An old layout says nothing about the present positions.
    if frame.media.videos.is_empty() || frame.layout_dirty {
        return;
    }
    let FrameState {
        media,
        dom,
        layout,
        js_actor: Some(actor),
        ..
    } = frame
    else {
        return;
    };
    media.videos.retain(|&slot| dom.get(slot).is_some());
    let viewport = layout.viewport();
    let out_of_view: BTreeSet<u32> = media
        .videos
        .iter()
        .copied()
        .filter(|&slot| {
            !layout
                .box_for_slot(slot)
                .is_some_and(|b| crate::raster::is_on_screen(b, viewport))
        })
        .collect();
    if out_of_view != media.out_of_view {
        media.out_of_view.clone_from(&out_of_view);
        actor.set_videos_out_of_view(out_of_view);
    }
}

fn media_player_of(event: &WireRealtimeEvent) -> Option<u64> {
    match event {
        WireRealtimeEvent::MediaOpened { player_id, .. }
        | WireRealtimeEvent::MediaPicture { player_id, .. }
        | WireRealtimeEvent::MediaNoPicture { player_id }
        | WireRealtimeEvent::MediaStream { player_id, .. }
        | WireRealtimeEvent::MediaSound { player_id, .. }
        | WireRealtimeEvent::MediaFailed { player_id, .. } => Some(*player_id),
        _ => None,
    }
}

/// Pictures of the videos in the document of `child`.
pub(super) fn child_pictures<'f>(
    frame: &'f FrameState,
    child: &ChildRef,
) -> Option<&'f PictureMap> {
    match &child.store {
        ChildStore::Local(doc_id) => frame.media.child_pictures.get(doc_id),
        ChildStore::Agent(key) => frame
            .agent_pool
            .get_agent(key)?
            .docs
            .get(&child.frame_id)
            .map(|doc| &doc.video_frames),
    }
}

/// Apply `update` and return whether the box looks different now.
fn update_box(pictures: &mut PictureMap, update: &VideoBoxUpdate) -> bool {
    match &update.picture {
        // A box over the limit keeps its last picture.
        Some(picture) => store_picture(pictures, update.slot, picture.clone()).is_ok(),
        None => pictures.remove(&update.slot).is_some(),
    }
}

fn mark_repaint(frame: &mut FrameState, changed: bool) {
    if changed {
        frame.mutation_seq = frame.mutation_seq.saturating_add(1);
        frame.cursor = frame.cursor.saturating_add(1);
    }
}

/// Limit for a video in an iframe, which has no cached layout.
fn viewport_rect(frame: &FrameState) -> Rect {
    let viewport = frame.layout.viewport();
    Rect {
        width: viewport.width,
        height: viewport.height,
        ..Rect::default()
    }
}

fn request_picture(frame: &mut FrameState, show: &MediaShowRequest, bounds: Option<Rect>) {
    let (max_width, max_height) = useful_size(show.natural, bounds);
    frame
        .pending_realtime_commands
        .push(WireRealtimeCommand::MediaShow {
            player_id: show.player_id,
            time_us: show.time_us,
            max_width,
            max_height,
        });
}

/// Largest picture that a box of `bounds` can show without enlarging it.
fn useful_size((width, height): (u32, u32), bounds: Option<Rect>) -> (u32, u32) {
    let Some(bounds) = bounds.filter(|b| b.width >= 1.0 && b.height >= 1.0) else {
        return (width, height);
    };
    // `object-fit: cover` crops, so the picture must fill the box in both directions.
    let scale = (bounds.width / width.max(1) as f32)
        .max(bounds.height / height.max(1) as f32)
        .min(1.0);
    let side = |natural: u32| ((natural as f32 * scale).ceil() as u32).max(1);
    (side(width), side(height))
}
