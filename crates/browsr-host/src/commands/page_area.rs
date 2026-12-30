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
    async fn rollback_page_area_resize(
        &self,
        prev_size: (u32, u32),
        applied: Vec<(u64, u64, u32, u32)>,
        primary_err: HostError,
    ) -> HostError {
        let mut rollback_errs = Vec::new();
        for (win_id, frame_id, pw, ph) in applied.into_iter().rev() {
            if let Err(rb_err) = self
                .state
                .adapter()
                .set_frame_viewport(frame_id, pw, ph)
                .await
            {
                self.state.mark_window_viewport_reconcile_needed(win_id);
                rollback_errs.push(format!("frame {frame_id}: {rb_err}"));
            }
        }
        if let Err(rb_err) = self
            .state
            .adapter()
            .set_page_size(prev_size.0, prev_size.1)
            .await
        {
            for win_id in self.state.active_split_window_ids() {
                self.state.mark_window_viewport_reconcile_needed(win_id);
            }
            rollback_errs.push(format!("page_size: {rb_err}"));
        }
        if !rollback_errs.is_empty() {
            HostError::Ipc(format!(
                "{primary_err}; rollback failed: {}",
                rollback_errs.join(", ")
            ))
        } else {
            primary_err
        }
    }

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
        let (prev_w, prev_h) = self.state.with_ui_state(|ui| ui.page_size())?;
        if (prev_w, prev_h) == (width, height) {
            return Ok(false);
        }
        self.state.adapter().set_page_size(width, height).await?;
        let mut applied: Vec<(u64, u64, u32, u32)> = Vec::new();
        for win_id in self.state.active_split_window_ids() {
            let prev_targets = self
                .state
                .split_leaf_targets_for_size(win_id, prev_w, prev_h)
                .await;
            let next_targets = self
                .state
                .split_leaf_targets_for_size(win_id, width, height)
                .await;
            for (tab_id, frame_id, nw, nh) in next_targets {
                let (pw, ph) = prev_targets
                    .iter()
                    .find(|&&(id, _, _, _)| id == tab_id)
                    .map_or((prev_w, prev_h), |&(_, _, w, h)| (w, h));
                if let Err(err) = self
                    .state
                    .adapter()
                    .set_frame_viewport(frame_id, nw, nh)
                    .await
                {
                    return Err(self
                        .rollback_page_area_resize((prev_w, prev_h), applied, err)
                        .await);
                }
                applied.push((win_id, frame_id, pw, ph));
            }
        }
        self.state
            .with_ui_state(|ui| ui.set_page_size((width, height)))?;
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
