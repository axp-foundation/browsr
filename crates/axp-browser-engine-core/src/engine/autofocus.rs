//! Focus that a page asks for with the `autofocus` attribute.

use crate::dom::SlabDom;
use crate::dom_readiness::DocumentReadiness;
use crate::js::activation::{UserEvent, is_focusable};

use super::CoreRenderer;
use super::frame_state::FrameState;
use super::input_context::{ElementRef, InputContext, restyle_for_interaction};

/// Return the first element that asks for the focus and can take it.
fn candidate(dom: &SlabDom) -> Option<ElementRef> {
    let node = dom.iter_slots().find(|node| {
        node.attr("autofocus").is_some()
            && dom.is_connected(node.slot_index)
            && is_focusable(dom, node.slot_index)
    })?;
    Some(ElementRef {
        child: None,
        slot: node.slot_index,
        generation: node.generation,
    })
}

/// Return whether the address names an element of the page. The page then stays at that element.
fn shows_a_named_element(frame: &FrameState) -> bool {
    frame.url.split_once('#').is_some_and(|(_, name)| {
        !name.is_empty()
            && frame
                .dom
                .iter_slots()
                .any(|node| node.attr("id") == Some(name))
    })
}

impl CoreRenderer {
    /// Give the focus to the `autofocus` element while the page loads.
    ///
    /// It happens once, and never after the user or a script moved the focus.
    pub(super) fn apply_autofocus(&mut self, frame_id: u64) {
        let Some(frame) = self.frames.get_mut(&frame_id) else {
            return;
        };
        if frame.autofocus_done {
            return;
        }
        let is_page = frame.remote_top_site.is_none();
        let has_focus = frame.focused_slot.is_some() || frame.child_input.focused.is_some();
        let target = candidate(&frame.dom)
            .filter(|_| is_page && !has_focus && !shows_a_named_element(frame));
        frame.autofocus_done =
            target.is_some() || has_focus || frame.dom.readiness == DocumentReadiness::Complete;
        let Some(target) = target else {
            return;
        };
        let mut input = InputContext {
            frame,
            fetch_cache: &self.fetch_cache,
            storage: &mut self.local_storage_by_origin,
            fetch_meta: &mut self.pending_fetch_meta,
            entry: None,
        };
        if !input.send(&target, UserEvent::Focus).focus_moved {
            input.set_focus(Some(&target));
        }
        restyle_for_interaction(input.frame);
        input.show_focused();
    }
}

#[cfg(test)]
mod tests {
    use axp_browser_ipc::{RendererToHost, WireInputEvent};

    use super::*;

    fn focused_id(html: &str, url: &str, before: Option<WireInputEvent>) -> Option<String> {
        let mut renderer = CoreRenderer::new();
        let reply = renderer
            .open_url(1, url, Some(html), Vec::new())
            .expect("open url");
        let RendererToHost::Navigated { frame_id, .. } = reply else {
            panic!("unexpected reply: {reply:?}");
        };
        if let Some(event) = before {
            renderer.handle_input_event(frame_id, event).expect("input");
        }
        renderer.tick_frame(frame_id, 0).expect("tick");
        let frame = renderer.frames.get(&frame_id).expect("frame");
        let (slot, _) = frame.focused_slot?;
        frame.dom.get(slot)?.attr("id").map(str::to_owned)
    }

    #[test]
    fn a_page_focuses_its_autofocus_field_once() {
        let url = "https://a.example/";
        let fields = "<!doctype html><body><input id=x><input id=no autofocus disabled>\
             <input id=a autofocus><input id=b autofocus>";
        assert_eq!(focused_id(fields, url, None).as_deref(), Some("a"));
        let scripted = format!("{fields}<script>document.getElementById('x').focus()</script>");
        assert_eq!(focused_id(&scripted, url, None).as_deref(), Some("x"));
        let named = format!("{url}#b");
        assert_eq!(focused_id(fields, &named, None), None);
        let click = WireInputEvent::PointerDown {
            x: 700,
            y: 500,
            button: 0,
        };
        assert_eq!(focused_id(fields, url, Some(click)), None);
    }
}
