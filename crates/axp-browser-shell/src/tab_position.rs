//! Place of a tab in its history, and the page that it shows.

use axp_browser_proto::ShellControlCommand;

use crate::model::{ShellState, TabItem};

impl TabItem {
    /// Return the address of the page in the content area.
    ///
    /// It is a page of the browser when the address of the tab did not load.
    #[must_use]
    pub fn shown_url(&self) -> &str {
        self.load_error
            .map_or(self.url.as_str(), |kind| kind.page())
    }

    /// Follow what the host says in `row` about the history and the load of the tab.
    pub(crate) fn apply_position(&mut self, row: &serde_json::Value) {
        let flag = |name| row.get(name).and_then(serde_json::Value::as_bool);
        self.can_go_back = flag("can_go_back").unwrap_or(false);
        self.can_go_forward = flag("can_go_forward").unwrap_or(false);
        self.load_error = row
            .pointer("/load_error/kind")
            .and_then(|kind| serde_json::from_value(kind.clone()).ok());
    }
}

impl ShellState {
    /// Return the command to go back in the active tab, or `None` without an earlier page.
    #[must_use]
    pub fn back_command(&self) -> Option<ShellControlCommand> {
        let tab = self.active_tab().filter(|tab| tab.can_go_back)?;
        Some(ShellControlCommand::Back { tab_id: tab.tab_id })
    }

    /// Return the command to go forward in the active tab, or `None` without a later page.
    #[must_use]
    pub fn forward_command(&self) -> Option<ShellControlCommand> {
        let tab = self.active_tab().filter(|tab| tab.can_go_forward)?;
        Some(ShellControlCommand::Forward { tab_id: tab.tab_id })
    }

    #[cfg(test)]
    pub(crate) fn set_active_tab_history(&mut self, back: bool, forward: bool) {
        if let Some(ws) = self.active_workspace_mut()
            && let Some(id) = ws.active_tab_id
            && let Some(tab) = ws.tabs.iter_mut().find(|t| t.tab_id == id)
        {
            (tab.can_go_back, tab.can_go_forward) = (back, forward);
        }
    }
}
