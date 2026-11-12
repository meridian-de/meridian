//! The Mobile display's row of apps, which is its app switcher's, goes in
//! the order they were used, the one used last at its right end, so that a
//! swipe along the bottom edge goes back to the one used before. Gone to
//! that way, an app does not move to the end at once: the row holds still
//! until it is touched or has been in front a while, so that swipes in a
//! row go further back rather than between the same two.

use std::{collections::HashMap, time::Duration};

use calloop::timer::{TimeoutAction, Timer};

use crate::{state::State, workspaces::WorkspaceId};

const HELD: Duration = Duration::from_secs(5);

impl State {
    pub(crate) fn order_by_use(&mut self) {
        if self.shell.order_held.is_some() || self.shell.overview.is_some() {
            return;
        }
        let Some(mobile) = self.mobile_output() else {
            return;
        };
        let mut last_used: HashMap<WorkspaceId, usize> = HashMap::new();
        for (ago, window) in self
            .shell
            .focus_order
            .iter()
            .filter_map(|&id| self.shell.window(id))
            .enumerate()
        {
            last_used.entry(window.workspace).or_insert(ago);
        }
        if let Some(row) = self.shell.workspaces.row_mut(&mobile.name()) {
            row.order_by_use(|id| last_used.get(&id).copied());
        }
    }

    pub(crate) fn hold_order(&mut self) {
        if let Some(held) = self.shell.order_held.take() {
            self.loop_handle.remove(held);
        }
        let timer = self.loop_handle.insert_source(
            Timer::from_duration(HELD),
            |_, (), state: &mut State| {
                state.shell.order_held = None;
                state.order_by_use();
                TimeoutAction::Drop
            },
        );
        match timer {
            Ok(held) => self.shell.order_held = Some(held),
            Err(error) => tracing::warn!("the row of apps is not held: {error}"),
        }
    }

    pub(crate) fn let_order_go(&mut self) {
        if let Some(held) = self.shell.order_held.take() {
            self.loop_handle.remove(held);
        }
        self.order_by_use();
    }
}
