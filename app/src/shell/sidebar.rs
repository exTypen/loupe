//! What the kit's spaces sidebar shows: each space's repositories and their worktrees, one line each, and their context
//! menus. Repository headers drag to reorder or onto a space dot. The dialogs the shell asks with are here too.
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, Div, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
    component::{menu::{PopupMenu, PopupMenuItem}, tooltip::Tooltip},
};
use gpui_ui::overlay::{Button, Dialog, Overlays};
use gpui_ui::sidebar::{DropMode, Node, Row, SidebarDelegate, SidebarEvent, SidebarOptions, SpaceInfo, Target};

use super::keys::*;
use super::model::{Worktree, last_component, row_title};
use super::{Shell, open_in, worktree_row_body, worktrees};
use crate::state::{AppEvent, AppModel};
use crate::{theme, ui};

pub struct Repos {
    pub app: Entity<AppModel>,
    pub overlays: Entity<Overlays>,
    /// ⌥⌘ is held: the rows say which number picks them.
    pub hints: Rc<Cell<bool>>,
}

pub fn options() -> SidebarOptions {
    SidebarOptions {
        filter_placeholder: "Filter worktrees".into(), empty_text: "No repositories".into(), no_match_text: "No matches".into(),
        delete_space_message: "Its repositories move to the neighbouring space. Its accounts are signed out and their tokens removed from the Keychain.".into(),
        keyboard: false, name_in_footer: true, width: 248., ..Default::default()
    }
}

impl Repos {
    fn worktree<'a>(&self, path: &str, cx: &'a App) -> Option<(&'a str, &'a Worktree)> {
        let ws = self.app.read(cx);
        ws.spaces.iter().flat_map(|s| &s.repos).find_map(|r| Some((r.as_str(), ws.worktrees_of(r).iter().find(|w| w.path == path)?)))
    }

    fn repo_header(&self, row: Row, cx: &mut App) -> Stateful<Div> {
        let (app, repo) = (self.app.clone(), row.node.id.to_string());
        let changes = self.app.read(cx).change_count(&repo);
        let tip = row.node.label.clone();
        div().id(SharedString::from(format!("repo-{repo}"))).flex().items_center().gap_1p5().h(px(28.)).px_2()
            .rounded(theme::radius_row()).cursor_pointer().text_color(theme::text()).hover(|s| s.bg(theme::hover()))
            .child(ui::icon(if row.expanded { "chevron-down" } else { "chevron-right" }).size(px(12.)))
            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(row.node.label.clone()))
            // Collapsed: still show whether anything in this repo has uncommitted work.
            .when(!row.expanded && changes > 0, |d| d.child(ui::count(changes)))
            .child(div().id("add-wt").flex().items_center().justify_center().size(px(20.)).mr(px(-4.)).rounded(px(5.))
                .hover(|s| s.bg(theme::hover()))
                .tooltip(move |w, cx| Tooltip::new(format!("New Worktree in {tip}…")).build(w, cx))
                .on_click(move |_, w, cx| { cx.stop_propagation(); worktrees::open_add_worktree(&app, repo.clone(), String::new(), w, cx) })
                .child(ui::icon("plus").size(px(13.))))
    }
}

impl SidebarDelegate for Repos {
    fn spaces(&self, cx: &App) -> Vec<SpaceInfo> {
        self.app.read(cx).spaces.iter().map(|s| SpaceInfo { id: s.id.clone().into(), name: s.name.clone().into() }).collect()
    }

    fn current_space(&self, cx: &App) -> usize {
        let ws = self.app.read(cx);
        ws.spaces.iter().position(|s| s.id == ws.current_space).unwrap_or(0)
    }

    fn tree(&self, space: &str, cx: &App) -> Vec<Node> {
        let ws = self.app.read(cx);
        let Some(space) = ws.spaces.iter().find(|s| s.id == space) else { return vec![] };
        space.repos.iter().map(|r| {
            let rows = ws.worktrees_of(r).iter().map(|w| Node::leaf(w.path.clone(), row_title(w, r))
                .search(format!("{} {}", w.branch.as_deref().unwrap_or(""), w.name()))).collect();
            Node::group(r.clone(), last_component(r).to_string(), rows).collapsed(ws.collapsed.contains(r)).draggable(true).drop(DropMode::Before)
        }).collect()
    }

    fn selected(&self, cx: &App) -> Option<SharedString> { self.app.read(cx).selection().map(|s| s.to_string().into()) }

    fn render_row(&self, row: Row, _: &mut Window, cx: &mut App) -> Stateful<Div> {
        if row.node.is_group() { return self.repo_header(row, cx) }
        let Some((repo, wt)) = self.worktree(&row.node.id, cx).map(|(r, w)| (r.to_string(), w.clone())) else { return div().id(row.node.id.clone()) };
        let st = self.app.read(cx).status(&wt.path);
        let main = wt.path == repo;
        // git lists a worktree whose folder was deleted as prunable; selecting it would run git in a missing folder.
        let tip: SharedString = if wt.is_prunable { format!("{}\nThe folder is gone. Prune Stale Worktrees removes this row.", wt.path) }
            else {
                let mut t = match &wt.branch { Some(b) => format!("{}\n{b}", wt.path), None => wt.path.clone() };
                if let Some(p) = st.merged_pull.as_ref().filter(|_| !main) { t += &format!("\nMerged into {} in #{}", p.base, p.number) }
                else if let Some(p) = st.pull.as_ref().filter(|_| !main) {
                    use loupe_forge::merged::PullState as S;
                    t += &format!("\n#{} is {}", p.number, match p.state { S::Open => "open", S::Draft => "a draft", S::Closed => "closed" });
                }
                t
            }.into();
        // ⌥⌘1…9 pick from the shown space only.
        let hint = (self.hints.get() && row.current && row.index < 9).then(|| format!("⌥⌘{}", row.index + 1));
        worktree_row_body(SharedString::from(format!("wt-{}", wt.path)), &repo, &wt, st, row.selected, None, hint, "")
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
    }

    fn context_menu(&self, node: &Node, space: &SpaceInfo, menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        if node.is_group() { self.repo_menu(&node.id, &space.id, menu, window, cx) } else { self.worktree_menu(&node.id, menu, cx) }
    }

    fn footer_leading(&self, _: &mut Window, _: &mut App) -> Option<AnyElement> {
        Some(ui::icon_button("open-repo", "folder-plus").tooltip(|w, cx| Tooltip::new("Open Repository…").build(w, cx))
            .on_click(|_, w, cx| w.dispatch_action(Box::new(OpenRepository), cx)).into_any_element())
    }
}

impl Repos {
    fn repo_menu(&self, repo: &str, space_id: &str, mut menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        let app = self.app.clone();
        let others: Vec<(String, String)> = app.read(cx).spaces.iter().filter(|s| s.id != space_id).map(|s| (s.id.clone(), s.name.clone())).collect();
        let r = repo.to_string();
        let (ra, rb, rc, rd) = (r.clone(), r.clone(), r.clone(), r.clone());
        let (wa, wb, wc) = (app.clone(), app.clone(), app.clone());
        menu = menu.item(PopupMenuItem::new("New Worktree…").on_click(move |_, w, cx| worktrees::open_add_worktree(&wc, rd.clone(), String::new(), w, cx)))
            .item(PopupMenuItem::new("Reveal in Finder").on_click(move |_, _, cx| cx.reveal_path(Path::new(&ra))))
            .item(PopupMenuItem::new("Prune Stale Worktrees").on_click(move |_, _, cx| wb.update(cx, |w, cx| w.prune_worktrees(rc.clone(), cx))));
        if !others.is_empty() {
            menu = menu.submenu("Move to Space", window, cx, move |mut m, _, _| {
                for (id, name) in &others {
                    let (id, r, w) = (id.clone(), r.clone(), app.clone());
                    m = m.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| w.update(cx, |w, cx| w.move_repos(&[r.clone()], &id, cx))));
                }
                m
            });
        }
        menu.separator().item(PopupMenuItem::new("Remove from Loupe").on_click(move |_, _, cx| wa.update(cx, |w, cx| w.remove_repo(&rb, cx))))
    }

    fn worktree_menu(&self, path: &str, mut menu: PopupMenu, cx: &mut Context<PopupMenu>) -> PopupMenu {
        let Some((repo, prunable, name)) = self.worktree(path, cx).map(|(r, w)| (r.to_string(), w.is_prunable, w.name().to_string())) else { return menu };
        let (app, path) = (self.app.clone(), path.to_string());
        // Asked when the menu opens, not per row render: the check may ask the forge (PC-06).
        let can_pr = app.read(cx).model(&path).is_some_and(|m| crate::views::pr_create::show_menu_item(&m, cx));
        let (a, b, c, d, e) = (path.clone(), path.clone(), path.clone(), path.clone(), path.clone());
        menu = menu.item(PopupMenuItem::new("Reveal in Finder").on_click(move |_, _, cx| cx.reveal_path(Path::new(&a))))
            .item(PopupMenuItem::new("Open in Terminal").on_click(move |_, _, _| open_in("com.apple.Terminal", &b)))
            .item(PopupMenuItem::new("Open in Zed").on_click(move |_, _, _| open_in("dev.zed.Zed", &c)))
            .item(PopupMenuItem::new("Open in VS Code").on_click(move |_, _, _| open_in("com.microsoft.VSCode", &d)))
            .item(PopupMenuItem::new("Copy Path").on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(e.clone()))));
        if can_pr {
            let (ws, p) = (app.clone(), path.clone());
            menu = menu.separator().item(PopupMenuItem::new("New Pull Request…")
                .on_click(move |_, _, cx| ws.update(cx, |a, cx| a.emit(AppEvent::CreatePull { worktree: p.clone() }, cx))));
        }
        if prunable {
            menu = menu.separator().item(PopupMenuItem::new("Prune Stale Worktrees").on_click(move |_, _, cx| app.update(cx, |w, cx| w.prune_worktrees(repo.clone(), cx))));
        } else if path != repo {
            let overlays = self.overlays.clone();
            menu = menu.separator().item(PopupMenuItem::new("Remove Worktree…").on_click(move |_, _, cx| {
                let d = remove_worktree_dialog(&app, &repo, &path, &name);
                overlays.update(cx, |o, cx| o.open(d, cx))
            }));
        }
        menu
    }
}

fn remove_worktree_dialog(app: &Entity<AppModel>, repo: &str, path: &str, name: &str) -> Dialog {
    let remove = |force: bool| {
        let (app, repo, path) = (app.clone(), repo.to_string(), path.to_string());
        move |_: &mut Window, cx: &mut App| app.update(cx, |a, cx| a.remove_worktree_confirmed(repo.clone(), path.clone(), force, cx))
    };
    Dialog::new(format!("Remove worktree “{name}”?")).message("The directory is deleted. The branch is kept.")
        .button(Button::cancel("Cancel")).cancel_button()
        .button(Button::plain("modal-force", "Discard changes and remove", remove(true)))
        .button(Button::tinted("modal-remove", "Remove", theme::danger(), remove(false)))
}

/// A refused undo: why, and a revert of the pushed commit when there is one.
pub(super) fn cant_undo_dialog(shell: &Entity<Shell>, message: String, revert: Option<String>) -> Dialog {
    match revert {
        None => Dialog::alert("Can't undo", message, |_, _| {}),
        Some(sha) => {
            let shell = shell.downgrade();
            Dialog::new("Can't undo").message(message).button(Button::cancel("Cancel")).cancel_button()
                .button(Button::tinted("modal-revert", "Revert commit", theme::primary(), move |_, cx| {
                    shell.update(cx, |s, cx| s.on_selected(cx, |m, cx| m.revert_refused(sha.clone(), cx).detach())).ok();
                }))
        }
    }
}

impl Shell {
    pub(super) fn sidebar_event(&mut self, e: &SidebarEvent, cx: &mut Context<Self>) {
        self.workspace.clone().update(cx, |w, cx| match e {
            SidebarEvent::Select(path) => {
                let prunable = w.spaces.iter().flat_map(|s| &s.repos)
                    .find_map(|r| w.worktrees_of(r).iter().find(|x| *x.path == **path).map(|x| (r.clone(), x.is_prunable)));
                // Deleted with rm -rf since the last listing: list again (it comes back prunable) instead of selecting.
                match prunable {
                    Some((repo, gone)) if gone || !Path::new(path.as_ref()).exists() => w.refresh_worktrees(repo, cx).detach(),
                    _ => w.select(Some(path.to_string()), cx),
                }
            }
            SidebarEvent::Toggle(repo) => { if !w.collapsed.remove(repo.as_ref()) { w.collapsed.insert(repo.to_string()); } cx.notify() }
            SidebarEvent::Move { id, to: Target::Before(other) } => w.move_repo(id, other, cx),
            SidebarEvent::Move { id, to: Target::Space(space) } => w.move_repos(&[id.to_string()], space, cx),
            SidebarEvent::SwitchSpace(id) => w.switch_space_to(id, cx),
            SidebarEvent::NewSpace => { w.add_space(cx); }
            SidebarEvent::RenameSpace { id, name } => if let Some(s) = w.spaces.iter_mut().find(|s| s.id == id.as_ref()) { s.name = name.clone(); cx.notify() },
            SidebarEvent::DeleteSpace(id) => w.delete_space(id, cx),
            SidebarEvent::Move { .. } | SidebarEvent::Rename { .. } | SidebarEvent::Delete(_) => {}
        })
    }
}
