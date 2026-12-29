//! Turn that the renderer runs by itself when the first `fetch()` of a page gets its answer.

use axp_browser_ipc::RendererToHost;

use super::frame_state::{FrameState, diff_local_storage};
use super::renderer::CoreRenderer;

impl CoreRenderer {
    /// Run the turn and return its changes of the local storage.
    pub(super) fn settle_initial_fetch_turn(
        &mut self,
        frame_id: u64,
        top_site: &str,
        origin: &str,
    ) -> Vec<(String, Option<String>)> {
        if let Some(frame) = self.frames.get_mut(&frame_id) {
            frame.initial_html = None;
        }
        let ls_key = (top_site.to_owned(), origin.to_owned());
        let before_ls = self
            .local_storage_by_origin
            .get(&ls_key)
            .cloned()
            .unwrap_or_default();
        if let Ok(reply) = self.tick_frame_with_raf(frame_id, 0, false)
            && let Some(frame) = self.frames.get_mut(&frame_id)
        {
            keep_for_next_turn(frame, reply, origin);
        }
        let after_ls = self
            .local_storage_by_origin
            .get(&ls_key)
            .cloned()
            .unwrap_or_default();
        diff_local_storage(&before_ls, &after_ls)
    }
}

/// Give back what a turn wanted to tell the host, because this turn has no way to it.
///
/// The host learns it with the next turn, before the work of that turn. The caller reports the
/// local storage of `origin` itself.
fn keep_for_next_turn(frame: &mut FrameState, reply: RendererToHost, origin: &str) {
    // Every field has a name here, so a new one cannot get lost unseen.
    let RendererToHost::TickFrameResult {
        frame_id: _,
        pending_subresources,
        pending_timers: _,
        pending_raf: _,
        mutation_seq: _,
        next_due_ms: _,
        needs_paint: _,
        last_script_error: _,
        navigation,
        cancelled_fetch_ids,
        cookie_writes,
        child_storage_writes,
        outbound_cross_process_messages,
        realtime_commands,
        idb_ops,
    } = reply
    else {
        return;
    };
    frame
        .pending_tick_subresources
        .splice(..0, pending_subresources);
    if navigation.is_some() {
        frame.pending_navigation = navigation;
    }
    frame
        .pending_cancelled_fetch_ids
        .splice(..0, cancelled_fetch_ids);
    frame.pending_cookie_writes.splice(..0, cookie_writes);
    frame.pending_child_storage_writes.splice(
        ..0,
        child_storage_writes
            .into_iter()
            .filter(|(owner, ..)| owner != origin),
    );
    frame
        .pending_cross_process_messages
        .splice(..0, outbound_cross_process_messages);
    frame
        .pending_realtime_commands
        .splice(..0, realtime_commands);
    frame.pending_idb_ops.splice(..0, idb_ops);
}

#[cfg(test)]
mod tests {
    use axp_browser_ipc::{WireRealtimeCommand, WireSubresourceKind};

    use super::*;
    use crate::subresource::CompletedSubresource;

    #[test]
    fn a_turn_after_the_first_fetch_loses_nothing() {
        let mut renderer = CoreRenderer::new();
        let html = r#"<!doctype html><video src="/a.mp4"></video><script>
            fetch('/data').then(function() {
                document.cookie = 'seen=1';
                new WebSocket('wss://example.com/live');
            });
        </script>"#;
        let opened = renderer
            .open_url(1, "https://example.com/", Some(html), Vec::new())
            .expect("open");
        let RendererToHost::Navigated {
            frame_id,
            subresources,
            ..
        } = opened
        else {
            panic!("the page did not open");
        };
        let fetch = subresources
            .iter()
            .find(|hint| hint.kind == WireSubresourceKind::Fetch)
            .expect("fetch hint");
        let request_id = fetch.request_id.expect("request number");
        let headers = [
            ("x-axp-frame-id", frame_id.to_string()),
            ("x-axp-kind", "fetch".to_owned()),
            ("x-axp-url", "https://example.com/data".to_owned()),
            ("x-axp-request-id", request_id.to_string()),
        ];
        let answer = renderer.ingest_completed_subresource(CompletedSubresource {
            stream_id: 1,
            status: 200,
            headers: headers.map(|(name, value)| (name.to_owned(), value)).into(),
            body: b"ok".to_vec(),
        });
        let mut commands = Vec::new();
        let mut cookies = Vec::new();
        for _ in 0..3 {
            let RendererToHost::TickFrameResult {
                realtime_commands,
                cookie_writes,
                ..
            } = renderer.tick_frame(frame_id, 1).expect("tick")
            else {
                panic!("no turn result");
            };
            commands.extend(realtime_commands);
            cookies.extend(cookie_writes);
        }
        let opens = |found: fn(&WireRealtimeCommand) -> bool| {
            commands.iter().filter(|command| found(command)).count()
        };
        assert_eq!(
            opens(|command| matches!(command, WireRealtimeCommand::MediaOpen { .. })),
            1,
            "{commands:?}"
        );
        assert_eq!(
            opens(|command| matches!(command, WireRealtimeCommand::WsOpen { .. })),
            1,
            "{commands:?}"
        );
        // The answer to the fetch already reports the cookie.
        let in_answer = format!("{answer:?}").matches("seen=1").count();
        assert_eq!(in_answer + cookies.len(), 1, "{answer:?} {cookies:?}");
        assert_eq!(renderer.last_script_error(frame_id), None);
    }
}
