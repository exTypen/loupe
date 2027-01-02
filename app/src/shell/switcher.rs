//! ⌘K: go to any worktree (in any space) by typing parts of its repo, branch or folder.
use gpui_kit::{App, Div, Entity, ParentElement as _, SharedString, Stateful, Styled as _, prelude::FluentBuilder as _};
use gpui_ui::switcher::{COMPACT_ROW, SwitcherDelegate};

use super::model::{SwitcherItem, last_component, switcher_items, switcher_matches};
use crate::state::AppModel;
use crate::ui;

pub struct Worktrees { app: Entity<AppModel> }

impl Worktrees { pub fn new(app: Entity<AppModel>) -> Self { Self { app } } }

pub type Switcher = gpui_ui::switcher::Switcher<Worktrees>;

impl SwitcherDelegate for Worktrees {
    /// The worktree, and what was typed, to mark in its row.
    type Item = (SwitcherItem, SharedString);

    fn compact(&self) -> bool { true }

    fn placeholder(&self) -> SharedString { "Go to worktree…".into() }

    fn items(&self, query: &str, cx: &App) -> Vec<Self::Item> {
        let ws = self.app.read(cx);
        let q: SharedString = query.to_string().into();
        switcher_matches(&switcher_items(ws), query, &ws.recent).into_iter().map(|i| (i, q.clone())).collect()
    }

    /// An empty query lists the current worktree first; the previous one is preselected so ⌘K ↩ toggles back.
    fn initial_index(&self, items: &[Self::Item], cx: &App) -> usize {
        (items.len() > 1 && self.app.read(cx).selection() == Some(items[0].0.wt.path.as_str())) as usize
    }

    fn render_item(&self, (item, query): &Self::Item, index: usize, selected: bool, cx: &App) -> Stateful<Div> {
        let st = self.app.read(cx).status(&item.wt.path);
        super::worktree_row_body(SharedString::from(format!("sw-{index}")), &item.repo, &item.wt, st, selected, Some(last_component(&item.repo).to_string()), None, query)
            .h(COMPACT_ROW).when(selected, |d| d.child(ui::look_stripe()))
    }

    fn confirm(&mut self, (item, _): Self::Item, cx: &mut App) {
        self.app.update(cx, |w, cx| {
            w.collapsed.remove(&item.repo);
            // Same rule as a sidebar click (RW-07): a folder deleted with rm -rf is re-listed, never selected.
            if item.wt.is_prunable || !std::path::Path::new(&item.wt.path).exists() { w.refresh_worktrees(item.repo.clone(), cx).detach() }
            else { w.select(Some(item.wt.path), cx) }
        });
    }
}
