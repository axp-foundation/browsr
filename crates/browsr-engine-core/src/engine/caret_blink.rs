//! Blinking of the text caret in the element with the focus.

use super::frame_navigation::document_of;
use super::frame_state::FrameState;
use super::input_helpers::is_text_field;
use crate::dom::TextSelection;
use crate::js::rich_edit::editing_host;
use crate::selection::{SlabDomSelectionExt, TextPoint};

/// Time that the caret stays on, and then off.
const HALF_PERIOD_MS: u64 = 500;

/// Place of the caret in the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaretPlace {
    /// Text field `(frame, slot, generation)` and the caret in its value.
    Field(u64, u32, u32, Option<TextSelection>),
    /// Point in the rich text of a frame.
    Text(u64, TextPoint),
}

/// Phase of the caret of one page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct CaretBlink {
    /// Caret that blinks. After an input there is none until the next turn.
    place: Option<CaretPlace>,
    /// Time since the caret came to `place`.
    age_ms: u64,
    is_off: bool,
}

/// What the caret needs after a turn of the page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct CaretTurn {
    /// The caret came on or went off, and nothing else tells that to the window.
    pub(super) needs_paint: bool,
    /// Time until the next change. `None` when the page shows no caret.
    pub(super) next_due_ms: Option<u64>,
}

/// Return the caret that the page shows. Selected text and read-only fields have none.
fn caret_place(frame: &FrameState) -> Option<CaretPlace> {
    frame.frame_tree.focused_window()?;
    let (frame_id, slot, generation) = match (&frame.child_input.focused, frame.focused_slot) {
        (Some(child), _) => (child.frame_id, child.slot, child.generation),
        (None, Some((slot, generation))) => {
            (frame.frame_tree.current_doc_frame_id(), slot, generation)
        }
        (None, None) => return None,
    };
    let dom = document_of(frame, frame_id)?;
    let node = dom.get_checked(slot, generation)?;
    if is_text_field(node) {
        let is_shown = node.attr("readonly").is_none()
            && node.selection.is_none_or(|range| range.start == range.end);
        return is_shown.then_some(CaretPlace::Field(
            frame_id,
            slot,
            generation,
            node.selection,
        ));
    }
    let selection = dom.page_selection()?;
    let is_shown = selection.anchor == selection.focus
        && editing_host(dom, selection.focus.slot)? == editing_host(dom, slot)?;
    is_shown.then_some(CaretPlace::Text(frame_id, selection.focus))
}

impl FrameState {
    /// Show the caret for a full phase, because the user types or presses.
    pub(super) fn restart_caret(&mut self) {
        self.keys.caret.place = None;
    }

    /// Return whether the caret is off now. A caret that moved is on at once.
    pub(super) fn is_caret_off(&self) -> bool {
        self.keys.caret.is_off && caret_place(self) == self.keys.caret.place
    }

    /// Let `advance_ms` pass for the caret.
    pub(super) fn blink_caret(&mut self, advance_ms: u64) -> CaretTurn {
        let place = caret_place(self);
        let blink = &mut self.keys.caret;
        blink.age_ms = if place == blink.place {
            blink.age_ms.saturating_add(advance_ms)
        } else {
            0
        };
        blink.place = place;
        let is_off = place.is_some() && (blink.age_ms / HALF_PERIOD_MS) % 2 == 1;
        let was_off = std::mem::replace(&mut blink.is_off, is_off);
        CaretTurn {
            needs_paint: is_off != was_off && place.is_some(),
            next_due_ms: place.map(|_| HALF_PERIOD_MS - blink.age_ms % HALF_PERIOD_MS),
        }
    }
}

#[cfg(test)]
mod tests {
    use browsr_ipc::{HostToRenderer, RendererToHost, WireInputEvent, WirePageAttention};

    use crate::engine::CoreRenderer;

    const PAGE: &str = "<!doctype html><style>body{margin:0}*{outline:0}</style>
        <input id=a value=text><input id=b readonly value=text>
        <div id=c contenteditable>text</div><p id=d>text</p>";

    struct Page(CoreRenderer, u64);

    impl Page {
        fn open() -> Self {
            let mut renderer = CoreRenderer::new();
            let id = renderer
                .open_url(1, "https://a.example/", Some(PAGE), Vec::new())
                .expect("open");
            let RendererToHost::Navigated { frame_id: id, .. } = id else {
                panic!("unexpected reply: {id:?}");
            };
            let mut page = Self(renderer, id);
            page.tick(0);
            page
        }

        /// Let `ms` pass. Return whether the page asks for a new picture, and the next time.
        fn tick(&mut self, ms: u64) -> (bool, Option<u64>) {
            let reply = self.0.handle_command_sync(HostToRenderer::TickFrame {
                frame_id: self.1,
                advance_ms: ms,
                run_raf: true,
                document_epoch: None,
                attention: Some(WirePageAttention::Focused),
            });
            match reply {
                RendererToHost::TickFrameResult {
                    needs_paint,
                    next_due_ms,
                    ..
                } => (needs_paint, next_due_ms),
                other => panic!("unexpected reply: {other:?}"),
            }
        }

        fn run(&mut self, script: &str) {
            self.0.eval_script(self.1, script).expect("script");
        }

        fn picture(&mut self) -> RendererToHost {
            self.0
                .capture_page(self.1, 400, 200, false, true)
                .expect("capture")
        }

        fn seq(&self) -> u64 {
            self.0.frames[&self.1].mutation_seq
        }
    }

    #[test]
    fn the_caret_of_a_field_and_of_rich_text_blinks_without_a_page_change() {
        for script in [
            "a.focus()",
            "c.focus(); getSelection().collapse(c.firstChild, 2)",
        ] {
            let mut page = Page::open();
            assert_eq!(page.tick(16), (false, None), "no caret, no work");
            page.run(script);
            assert_eq!(page.tick(16), (false, Some(500)), "{script}");
            let (on, seq) = (page.picture(), page.seq());
            assert_eq!(page.tick(499), (false, Some(1)));
            assert_eq!(page.tick(1), (true, Some(500)));
            let off = page.picture();
            assert_ne!(on, off, "{script}");
            assert_eq!(page.tick(500), (true, Some(500)));
            assert_eq!(page.picture(), on, "{script}");
            assert_eq!(page.seq(), seq, "a blink is no change of the page");
        }
    }

    #[test]
    fn a_key_and_a_caret_that_moves_show_the_caret_at_once() {
        let mut page = Page::open();
        page.run("a.focus(); a.setSelectionRange(4, 4)");
        page.tick(16);
        let end = page.picture();
        page.tick(500);
        assert_ne!(page.picture(), end);
        let key = |key: &str| WireInputEvent::KeyDown {
            key: key.to_owned(),
        };
        page.0.handle_input_event(page.1, key("End")).expect("key");
        assert_eq!(
            page.picture(),
            end,
            "the caret did not move, but a key shows it"
        );
        assert_eq!(page.tick(400), (true, Some(500)), "the phase starts again");

        page.tick(500);
        page.run("a.setSelectionRange(0, 0)");
        let start = page.picture();
        page.tick(16);
        assert_eq!(page.picture(), start, "it shows before the next turn");
        page.tick(500);
        assert_ne!(page.picture(), start);
    }

    #[test]
    fn selected_text_and_a_read_only_field_have_no_caret() {
        for script in [
            "a.focus(); a.select()",
            "b.focus()",
            "c.focus(); getSelection().selectAllChildren(c)",
            "getSelection().collapse(d.firstChild, 1)",
        ] {
            let mut page = Page::open();
            page.run(script);
            assert_eq!(page.tick(16), (false, None), "{script}");
            let first = page.picture();
            page.tick(500);
            assert_eq!(page.picture(), first, "{script}");
        }
        let mut page = Page::open();
        page.run("b.focus()");
        let focused = page.picture();
        page.run("b.blur()");
        assert_eq!(page.picture(), focused, "a read-only field paints no caret");
    }
}
