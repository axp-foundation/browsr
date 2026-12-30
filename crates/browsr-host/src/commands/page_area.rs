//! Size of the page area: the rectangle of the window that shows web pages.

use browsr_ui::compute_chrome_layout;

use crate::adapter::EngineAdapter;
use crate::commands::envelope::BrowserCommandService;
use crate::error::HostError;
use crate::server::ActiveTab;
use crate::server::ui_state::PageWindow;

/// Largest page area width or height in CSS pixels.
const MAX_PAGE_AREA_DIM: u32 = 16_384;

impl<A: EngineAdapter + 'static> BrowserCommandService<'_, A> {
    /// Lay every page out for a page area of `width` x `height` CSS pixels.
    ///
    /// Pages that open later start at this size. Returns `false` when the size stays the same.
    pub async fn resize_page_area(&self, width: u32, height: u32) -> Result<bool, HostError> {
        let dims = 1..=MAX_PAGE_AREA_DIM;
        if !dims.contains(&width) || !dims.contains(&height) {
            return Err(HostError::InvalidParams(format!(
                "page area {width}x{height} out of range 1..={MAX_PAGE_AREA_DIM}"
            )));
        }
        let changed = self
            .state
            .with_ui_state(|ui| ui.set_page_size((width, height)))?;
        if !changed {
            return Ok(false);
        }
        self.state.adapter().set_page_size(width, height).await?;
        for win_id in self.state.active_split_window_ids() {
            self.state.sync_window_split_leaf_viewports(win_id).await?;
        }
        for tab in self.state.list_snapshots() {
            self.state.touch_tab(tab.tab_id);
        }
        Ok(true)
    }

    /// Record whether a part of the window is on the screen, and whether keys go to its page.
    ///
    /// The page in front learns it in its next turn.
    pub fn set_page_focus(&self, visible: bool, focused: bool) -> Result<(), HostError> {
        self.state.with_ui_state(|ui| {
            ui.set_page_window(PageWindow {
                visible,
                focused,
                ..ui.page_window()
            });
        })
    }

    /// Return the size of the page area in CSS pixels.
    pub fn page_area(&self) -> Result<(u32, u32), HostError> {
        self.state.with_ui_state(|ui| ui.page_size())
    }

    /// Size the page area to the space that the browser controls leave free in the window.
    pub async fn fit_page_area_to_window(&self) -> Result<bool, HostError> {
        let tabs = self.state.list_snapshots();
        let content = self.state.with_ui_state(|ui| {
            let (width, height) = ui.viewport();
            compute_chrome_layout(
                &ui.layout_input_with_tabs(&tabs, ActiveTab::default()),
                width,
                height,
            )
            .content
        })?;
        if !content.is_non_empty() {
            return Ok(false);
        }
        self.resize_page_area(content.width, content.height).await
    }

    /// Follow a new window size when no window on screen decides the page area.
    pub(super) async fn fit_page_area_without_viewer(&self) -> Result<(), HostError> {
        let attached = self.state.with_ui_state(|ui| ui.is_attached())?;
        if !attached {
            self.fit_page_area_to_window().await?;
        }
        Ok(())
    }
}
