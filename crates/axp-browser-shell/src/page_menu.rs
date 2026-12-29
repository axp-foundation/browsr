//! Rows of the menu for a place in a page, and what each row does.

use axp_browser_present::ViewerInputEvent;
use axp_browser_proto::{PageEditCommand, PageMenu, SearchEngine, ShellControlCommand};

use crate::app_input::push_pasted_text;
use crate::context_menu::{ContextMenuAction, is_safe_link_url};
use crate::model::ShellState;
use crate::text_input::ClipboardBackend;

/// Most characters of the selected text in the search row.
const SEARCH_LABEL_CHARS: usize = 14;

/// Return `url` without the spaces around it when the browser can open it.
pub(crate) fn safe_link(url: &str) -> Option<String> {
    is_safe_link_url(url).then(|| url.trim().to_owned())
}

/// Return whether only the page has the bytes of `url`.
fn is_page_file(url: &str) -> bool {
    let has_scheme = |scheme: &str| {
        url.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    };
    has_scheme("blob:") || has_scheme("data:")
}

/// Return the row that searches for `text`, or `None` without a search engine.
fn search_row(text: &str, engine: SearchEngine) -> Option<ContextMenuAction> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let text = words.join(" ");
    if text.is_empty() {
        return None;
    }
    let mut shown: String = text.chars().take(SEARCH_LABEL_CHARS).collect();
    if shown.len() < text.len() {
        shown.truncate(shown.trim_end().len());
        shown.push('…');
    }
    Some(ContextMenuAction::Search {
        url: engine.search_url(&text)?,
        label: format!("Search {} for “{shown}”", engine.label()),
    })
}

/// Return the rows of the menu for `menu`.
pub(crate) fn page_items(menu: &PageMenu, engine: SearchEngine) -> Vec<ContextMenuAction> {
    let mut items = Vec::new();
    if let Some(url) = menu.link_url.as_deref().and_then(safe_link) {
        items.push(ContextMenuAction::OpenLinkInNewTab(url.clone()));
        items.push(ContextMenuAction::SaveLink(url.clone()));
        items.push(ContextMenuAction::CopyLink(url));
    }
    if let Some(url) = menu.image_url.as_deref().and_then(safe_link) {
        items.push(ContextMenuAction::OpenImageInNewTab(url.clone()));
        items.push(ContextMenuAction::SaveImage(url.clone()));
        items.push(ContextMenuAction::CopyImageAddress(url));
    } else if let Some(url) = menu.image_url.as_deref().filter(|url| is_page_file(url)) {
        // Another tab cannot show an address that only this page knows.
        items.push(ContextMenuAction::SaveImage(url.to_owned()));
    }
    let search = search_row(&menu.selected_text, engine);
    if menu.field.is_some() {
        items.extend([
            ContextMenuAction::Edit(PageEditCommand::Undo),
            ContextMenuAction::Edit(PageEditCommand::Redo),
            ContextMenuAction::Edit(PageEditCommand::Cut),
            ContextMenuAction::Edit(PageEditCommand::Copy),
            ContextMenuAction::Paste,
            ContextMenuAction::Edit(PageEditCommand::Delete),
            ContextMenuAction::Edit(PageEditCommand::SelectAll),
        ]);
        items.extend(search);
    } else if !menu.selected_text.is_empty() {
        items.push(ContextMenuAction::Edit(PageEditCommand::Copy));
        items.extend(search);
    }
    if !items.is_empty() {
        items.push(ContextMenuAction::InspectElement);
        return items;
    }
    vec![
        ContextMenuAction::Back,
        ContextMenuAction::Forward,
        ContextMenuAction::Reload,
        ContextMenuAction::InspectElement,
        ContextMenuAction::ViewSource,
        ContextMenuAction::SavePage,
    ]
}

/// Return the browser command of a row that opens an address in a new tab.
pub(crate) fn open_command(action: &ContextMenuAction, tab_id: u64) -> Option<ShellControlCommand> {
    match action {
        ContextMenuAction::OpenLinkInNewTab(url) | ContextMenuAction::OpenImageInNewTab(url) => {
            safe_link(url).map(|url| ShellControlCommand::CreateBackgroundTab { url })
        }
        ContextMenuAction::SaveLink(url) | ContextMenuAction::SaveImage(url) => {
            Some(ShellControlCommand::SaveAddress {
                tab_id,
                url: url.clone(),
            })
        }
        ContextMenuAction::Search { url, .. } => Some(ShellControlCommand::CreateTab {
            url: Some(url.clone()),
        }),
        _ => None,
    }
}

/// Return the page input of a row that edits the page, or `None` for another row.
pub(crate) fn page_input(
    action: &ContextMenuAction,
    clipboard: &mut dyn ClipboardBackend,
) -> Option<Vec<ViewerInputEvent>> {
    match action {
        ContextMenuAction::Edit(command) => {
            Some(vec![ViewerInputEvent::Edit { command: *command }])
        }
        ContextMenuAction::Paste => {
            let mut events = Vec::new();
            if let Some(text) = clipboard.get_text() {
                push_pasted_text(&text, &mut events);
            }
            Some(events)
        }
        _ => None,
    }
}

impl ShellState {
    /// Open the menu for `menu` at `at` in the window.
    pub(crate) fn open_page_menu(&mut self, menu: &PageMenu, at: (f32, f32)) {
        let has_command = (self.back_command(), self.forward_command());
        // The address bar searches there too without a choice of the person.
        let engine = match self.settings.search_engine {
            SearchEngine::None => SearchEngine::DuckDuckGo,
            engine => engine,
        };
        self.popovers.dismiss_all();
        self.context_menu.open_page(menu, engine, at);
        self.context_menu.can_go_back = has_command.0.is_some();
        self.context_menu.can_go_forward = has_command.1.is_some();
    }
}

#[cfg(test)]
mod tests {
    use axp_browser_proto::PageMenuField;

    use super::*;
    use crate::text_input::MemoryClipboard;

    fn labels(menu: &PageMenu) -> Vec<String> {
        page_items(menu, SearchEngine::Google)
            .iter()
            .map(|item| item.label().to_owned())
            .collect()
    }

    #[test]
    fn the_menu_fits_what_is_under_the_pointer() {
        let page = PageMenu::default();
        assert_eq!(labels(&page)[..3], ["Back", "Forward", "Reload"]);
        let link = PageMenu {
            link_url: Some("https://a.example/x".to_owned()),
            image_url: Some("https://a.example/x.png".to_owned()),
            ..PageMenu::default()
        };
        assert_eq!(
            labels(&link),
            [
                "Open link in new tab",
                "Save link as...",
                "Copy link address",
                "Open image in new tab",
                "Save image as...",
                "Copy image address",
                "Inspect element",
            ]
        );
        let selection = PageMenu {
            selected_text: "a long\n text that is selected".to_owned(),
            ..PageMenu::default()
        };
        assert_eq!(
            labels(&selection),
            [
                "Copy",
                "Search Google for “a long text th…”",
                "Inspect element"
            ]
        );
        assert_eq!(page_items(&selection, SearchEngine::None).len(), 2);
    }

    #[test]
    fn the_menu_is_as_wide_as_a_long_search_row() {
        let mut state = ShellState::new("default", Some("https://example.com/"));
        let width = |state: &ShellState| state.context_menu.menu_rect().map(|rect| rect.width);
        state.open_page_menu(&PageMenu::default(), (5.0, 5.0));
        let usual = width(&state);
        let menu = PageMenu {
            selected_text: "WWWWWWWWWWWWWWW".to_owned(),
            ..PageMenu::default()
        };
        state.open_page_menu(&menu, (5.0, 5.0));
        assert!(width(&state) > usual);
    }

    #[test]
    fn addresses_that_run_scripts_get_no_row() {
        let menu = PageMenu {
            link_url: Some("javascript:alert(1)".to_owned()),
            ..PageMenu::default()
        };
        assert_eq!(labels(&menu)[0], "Back");
    }

    #[test]
    fn an_image_that_only_the_page_has_can_be_saved() {
        for url in ["data:image/png;base64,AA", "blob:https://a.example/1"] {
            let menu = PageMenu {
                image_url: Some(url.to_owned()),
                ..PageMenu::default()
            };
            assert_eq!(labels(&menu), ["Save image as...", "Inspect element"]);
        }
    }

    #[test]
    fn a_field_offers_only_what_it_can_do() {
        let mut state = ShellState::new("default", Some("https://example.com/"));
        let menu = PageMenu {
            field: Some(PageMenuField {
                can_undo: true,
                ..PageMenuField::default()
            }),
            ..PageMenu::default()
        };
        state.open_page_menu(&menu, (10.0, 10.0));
        let menu = &state.context_menu;
        let enabled: Vec<&str> = (0..menu.items.len())
            .filter(|&index| menu.is_enabled(index))
            .map(|index| menu.items[index].label())
            .collect();
        assert_eq!(enabled, ["Undo", "Paste", "Select all", "Inspect element"]);
        assert!(menu.has_divider_before(2), "a line follows Redo");
    }

    #[test]
    fn rows_reach_the_page_and_the_browser() {
        let mut clipboard = MemoryClipboard::new();
        clipboard.set_text("pasted");
        let paste = page_input(&ContextMenuAction::Paste, &mut clipboard);
        assert_eq!(
            paste,
            Some(vec![ViewerInputEvent::Paste {
                text: "pasted".to_owned(),
                is_last: true
            }])
        );
        let link = ContextMenuAction::OpenLinkInNewTab("https://a.example/".to_owned());
        assert_eq!(page_input(&link, &mut clipboard), None);
        assert_eq!(
            open_command(&link, 7),
            Some(ShellControlCommand::CreateBackgroundTab {
                url: "https://a.example/".to_owned()
            })
        );
        let image = ContextMenuAction::SaveImage("data:image/png;base64,AA".to_owned());
        assert_eq!(
            open_command(&image, 7),
            Some(ShellControlCommand::SaveAddress {
                tab_id: 7,
                url: "data:image/png;base64,AA".to_owned()
            })
        );
    }
}
