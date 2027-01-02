//! Window, sidebar, tabs, toolbar, quick switcher, toasts (App.swift, WorktreeView in ChangesView.swift).
pub mod branches;
pub mod keys;
pub mod model;
pub mod sidebar;
pub mod switcher;
pub mod worktrees;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    AnyElement, AnyView, App, AppContext as _, Context, DismissEvent, Div, Entity, ExternalPaths, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, Modifiers, MouseButton, ParentElement as _, PathPromptOptions, Render, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
    component::{TitleBar, tooltip::Tooltip},
};
use gpui_ui::overlay::{self, Dialog, OverlayEvent, Overlays};
use gpui_ui::sidebar::Sidebar;

use crate::state::{AppEvent, AppModel, WorktreeModel};
use crate::{theme, ui, views};
use keys::*;
use model::{Status, Worktree, branch_label, row_title, tilde};

pub use crate::state::{DiffControls, Tab, ViewMode};

pub struct Shell {
    /// The app's model; named `workspace` since the shell's first version.
    pub workspace: Entity<AppModel>,
    /// The Changes / History / Pull Requests views (views::changes, views::history, views::pulls).
    pub views: [AnyView; 3],
    sidebar: Entity<Sidebar<sidebar::Repos>>,
    /// Dialogs and the toast.
    overlays: Entity<Overlays>,
    /// ⌥⌘ is held: the sidebar's rows show their numbers.
    hints: Rc<Cell<bool>>,
    /// Where the title bar's content starts, right of the window's own buttons.
    bar_left: Rc<Cell<f32>>,
    /// The error the alert on screen shows.
    alert: Option<String>,
    focus: FocusHandle,
    switcher: Option<Entity<switcher::Switcher>>,
    branches: Option<Entity<branches::BranchPicker>>,
    /// The selected worktree's model, observed so the toolbar and alert follow its busy / error / ahead / behind.
    watched: Option<(Entity<WorktreeModel>, Subscription)>,
    /// The tab last shown, to move focus into the next one (DV-32).
    shown_tab: Tab,
    /// Whether an overlay was up, so its dismissal can hand focus back to the shown view.
    had_overlay: bool,
    _subs: Vec<Subscription>,
}

impl Shell {
    pub fn new(app: Entity<AppModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let overlays = cx.new(|_| Overlays::new());
        let hints = Rc::new(Cell::new(false));
        let repos = sidebar::Repos { app: app.clone(), overlays: overlays.clone(), hints: hints.clone() };
        let sidebar = cx.new(|cx| Sidebar::new(repos, overlays.clone(), sidebar::options(), window, cx));
        let subs = vec![
            cx.observe(&app, |s, _, cx| {
                s.watch_selected(cx); s.update_undo_title(cx); s.sync_alert(cx);
                s.sidebar.update(cx, |_, cx| cx.notify());
                cx.notify()
            }),
            cx.subscribe(&sidebar, |s, _, e, cx| s.sidebar_event(e, cx)),
            cx.observe(&sidebar, |_, _, cx| cx.notify()),
            cx.observe(&overlays, |_, _, cx| cx.notify()),
            cx.subscribe_in(&overlays, window, |s, _, _: &OverlayEvent, w, cx| s.focus_shown(w, cx)),
            cx.subscribe_in(&app, window, |s, _, e: &AppEvent, w, cx| match e {
                AppEvent::Toast { text, undoable } => s.show_toast(text.clone(), *undoable, cx),
                AppEvent::NewWorktree { repo, base } => worktrees::open_add_worktree(&s.workspace, repo.clone(), base.clone(), w, cx),
                _ => {}
            }),
            // Back from the browser, where a pull request may have been merged.
            cx.observe_window_activation(window, |s, w, cx| if w.is_window_active() {
                s.workspace.update(cx, |a, cx| a.check_merged_pulls(None, Some(crate::state::merged::STALE), cx))
            } else { s.set_hints(false, cx) }),
            // macOS switched between light and dark (or Auto did).
            cx.observe_window_appearance(window, |_, _, cx| ui::apply_appearance(cx)),
            cx.observe_in(&app, window, |s, a, w, cx| {
                let t = a.read(cx).tab;
                if t != s.shown_tab { s.shown_tab = t; s.focus_shown(w, cx) }
                // A sheet that closed (Reword, the planner, a dialog) leaves focus on its dropped editor, which isn't
                // drawn any more, so ⌘Z, ⌘R and ⌥⌘↓ reached nothing until a click.
                let up = a.read(cx).overlay.is_some();
                if s.had_overlay && !up { s.focus_shown(w, cx) }
                s.had_overlay = up;
            }),
        ];
        let views = [
            cx.new(|cx| views::changes::ChangesView::new(app.clone(), window, cx)).into(),
            cx.new(|cx| views::history::HistoryView::new(app.clone(), window, cx)).into(),
            cx.new(|cx| views::pulls::PullsView::new(app.clone(), window, cx)).into(),
        ];
        let mut subs = subs;
        subs.extend(views::install(&app, window, cx));
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut s = Self { workspace: app, views, sidebar, overlays, hints, bar_left: Default::default(), alert: None, focus, switcher: None,
                           branches: None, watched: None, shown_tab: Tab::Changes, had_overlay: false, _subs: subs };
        s.shown_tab = s.workspace.read(cx).tab;
        s.watch_selected(cx);
        s
    }

    /// A tab switch leaves focus on the hidden view's element: it isn't drawn, so keys reached nothing (not even
    /// ⌘1–⌘3) until a click, and the render fallback below doesn't see it because something is still focused.
    /// The shown view takes it instead, unless focus is already inside it.
    fn focus_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::Focusable as _;
        let v = self.views[self.shown_tab.index()].clone();
        let h = match self.shown_tab {
            Tab::Changes => v.downcast::<views::changes::ChangesView>().ok().map(|v| v.focus_handle(cx)),
            Tab::History => v.downcast::<views::history::HistoryView>().ok().map(|v| v.focus_handle(cx)),
            Tab::Pulls => v.downcast::<views::pulls::PullsView>().ok().map(|v| v.focus_handle(cx)),
        };
        if let Some(h) = h && !h.contains_focused(window, cx) { h.focus(window, cx) }
    }

    fn watch_selected(&mut self, cx: &mut Context<Self>) {
        let m = self.workspace.read(cx).selected_model();
        if m.as_ref().map(|m| m.entity_id()) == self.watched.as_ref().map(|w| w.0.entity_id()) { return }
        self.watched = m.map(|m| { let sub = cx.observe(&m, |s, _, cx| { s.update_undo_title(cx); s.sync_alert(cx); cx.notify() }); (m, sub) });
        self.sync_alert(cx);
    }

    /// Edit › "Undo <label>" follows the selected worktree's stack.
    fn update_undo_title(&mut self, cx: &mut Context<Self>) {
        let t = self.selected().and_then(|m| m.read(cx).undo_title()).unwrap_or_else(|| "Undo".into());
        keys::set_undo_title(t, cx);
    }

    /// ⌘Z (UndoCommands): a text field undoes its own typing (its binding wins); with nothing to undo, a beep;
    /// a refused undo explains why and offers a revert when the commit is already pushed.
    fn undo(&mut self, cx: &mut Context<Self>) {
        let Some(m) = self.selected().filter(|m| m.read(cx).undo_title().is_some()) else { return beep() };
        let t = m.update(cx, |m, cx| m.undo_or_refusal(cx));
        cx.spawn(async move |this, cx| {
            let Some(r) = t.await else { return };
            this.update(cx, |s, cx| {
                let d = sidebar::cant_undo_dialog(&cx.entity(), r.message, r.revert);
                s.overlays.update(cx, |o, cx| o.open(d, cx));
            }).ok();
        }).detach();
    }

    fn selected(&self) -> Option<Entity<WorktreeModel>> { self.watched.as_ref().map(|w| w.0.clone()) }

    /// Runs `f` on the selected worktree's model (toolbar and menu actions).
    fn on_selected(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut WorktreeModel, &mut Context<WorktreeModel>)) {
        if let Some(m) = self.selected() { m.update(cx, f) }
    }

    fn open_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(m) = self.selected() else { return };
        if self.branches.take().is_some() { cx.notify(); return }
        let p = cx.new(|cx| branches::BranchPicker::new(m, window, cx));
        self._subs.push(cx.subscribe_in(&p, window, |this, _, _: &DismissEvent, window, cx| {
            this.branches = None;
            this.focus.focus(window, cx);
            cx.notify();
        }));
        self.branches = Some(p);
        cx.notify();
    }

    /// "Discarded a.txt  Undo" after a destructive action (`undoable`), "Undone: …" after an undo.
    pub fn show_toast(&mut self, text: impl Into<SharedString>, undoable: bool, cx: &mut Context<Self>) {
        let undo = undoable.then(|| overlay::callback(|w, cx| w.dispatch_action(Box::new(Undo), cx)));
        self.overlays.update(cx, |o, cx| o.show_toast(if undoable { "circle-check" } else { "undo-2" }, text, undo, cx));
    }

    /// The git error alert (SH-06, SH-25) follows the selected worktree's error, else the app's. OK clears it.
    fn sync_alert(&mut self, cx: &mut Context<Self>) {
        const KEY: &str = "error";
        let model = self.selected().filter(|m| m.read(cx).state.error.is_some());
        let text = match &model { Some(m) => m.read(cx).state.error.clone(), None => self.workspace.read(cx).error.clone() };
        if text == self.alert { return }
        self.alert = text.clone();
        let (me, app) = (cx.entity().downgrade(), self.workspace.clone());
        // App-level failures are titled "Error", a worktree's git failures "Git".
        let title = if model.is_some() { "Git" } else { "Error" };
        self.overlays.update(cx, |o, cx| {
            o.close_key(KEY, cx);
            let Some(text) = text else { return };
            o.open(Dialog::alert(title, text, move |_, cx| {
                me.update(cx, |s, _| s.alert = None).ok();
                match &model {
                    Some(m) => m.update(cx, |m, cx| m.clear_error(cx)),
                    None => app.update(cx, |a, cx| { a.error = None; cx.notify() }),
                }
            }).key(KEY), cx);
        });
    }

    fn set_hints(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.hints.replace(on) != on { self.sidebar.update(cx, |_, cx| cx.notify()) }
    }

    fn set_tab(&mut self, t: Tab, cx: &mut Context<Self>) { self.workspace.update(cx, |a, cx| a.set_tab(t, cx)) }

    /// The `n`th worktree the sidebar lists: what ⌥⌘1…9 pick.
    fn select_nth(&mut self, n: usize, cx: &mut Context<Self>) {
        let Some(path) = self.sidebar.read(cx).visible_leaves(cx).into_iter().nth(n) else { return };
        self.workspace.update(cx, |ws, cx| ws.select(Some(path.to_string()), cx))
    }

    fn open_repository(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: true, prompt: Some("Open".into()) });
        let ws = self.workspace.clone();
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                ws.update(cx, |ws, cx| for p in paths { ws.add_repo(p.to_string_lossy().into_owned(), cx) });
            }
        }).detach();
    }

    fn open_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.switcher.is_some() { return }
        let s = cx.new(|cx| switcher::Switcher::new(switcher::Worktrees::new(self.workspace.clone()), window, cx));
        self._subs.push(cx.subscribe_in(&s, window, |this, _, _: &DismissEvent, window, cx| {
            this.switcher = None;
            this.focus.focus(window, cx);
            cx.notify();
        }));
        self.switcher = Some(s);
        cx.notify();
    }

    fn title_bar(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let ws = self.workspace.read(cx);
        let wt = ws.selected_worktree().cloned();
        let tab_ix = ws.tab.index();
        let (full, full_mode) = (ws.controls().full, ws.full_mode);
        // The model's own numbers: fresher than the sidebar's copy, and busy shows which operation runs.
        let (behind, ahead, busy, branch) = self.selected().map(|m| { let s = &m.read(cx).state; (s.behind, s.ahead, s.busy.clone(), (s.branch.clone(), s.head_oid.clone())) })
            .unwrap_or_default();
        let (open, side) = { let s = self.sidebar.read(cx); (s.is_open(), match s.width() { w if w > 1. => w, _ => s.options.width }) };
        // The labels go before the branch's name does.
        let roomy = f32::from(window.viewport_size().width) - if open { side } else { 0. } > 900.;
        let me = cx.entity();
        // ↓ Pull 2: the count is what would come; the running one says so instead.
        let remote = |id: &'static str, icon: &str, label: &'static str, count: u32, doing: &str, action: Box<dyn gpui_kit::Action>| {
            let running = busy.as_deref() == Some(doing);
            let text = if running { format!("{doing}…") } else {
                match (roomy, count) { (true, 0) => label.into(), (true, n) => format!("{label} {n}"), (false, 0) => String::new(), (false, n) => n.to_string() }
            };
            div().id(id).flex().flex_none().items_center().gap_1().h(px(28.)).px_2().rounded(theme::radius_button()).text_size(px(12.5)).font_weight(FontWeight::MEDIUM)
                .text_color(if busy.is_some() && !running { theme::text_faint() } else { theme::text() })
                .child(ui::icon(icon)).when(!text.is_empty(), |d| d.child(text))
                .tooltip(move |w, cx| Tooltip::new(label).build(w, cx))
                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                .when(busy.is_none(), |d| d.cursor_pointer().hover(|s| s.bg(theme::hover())).on_click(move |_, w, cx| w.dispatch_action(action.boxed_clone(), cx)))
        };
        let left = self.bar_left.clone();
        let at = left.get();
        // What runs without a button of its own ("Undoing").
        let other = busy.clone().filter(|b| !["Fetching", "Pulling", "Pushing"].contains(&b.as_str()));
        TitleBar::new().h(theme::STRIP_HEIGHT).bg(theme::sidebar()).border_b_0()
            .child(div().relative().flex().items_center().size_full()
                .child(gpui_kit::canvas(move |b, _, _| left.set(b.left().as_f32()), |_, _, _, _| {}).absolute().size_full())
                // Over the sidebar: its own switch, so the branch starts where the content does.
                .child(div().flex().flex_none().items_center().pl_1().h_full().when(open, |d| d.w(px((side - at).max(36.))))
                    .child(title_button("toggle-sidebar", "panel-left").on_click(cx.listener(|s, _, _, cx| s.sidebar.update(cx, |b, cx| b.toggle(cx)))).test_support()))
                .child(div().flex().flex_1().min_w_0().items_center().h_full().px_2().gap_2().when(open, |d| d.border_l_1().border_color(theme::border()))
                    .child(div().flex().flex_1().items_center().gap_0p5().min_w_0()
                        // Nothing selected: the window's own title (SH-04).
                        .when(wt.is_none() && !open, |d| d.child(div().pl_2().font_weight(FontWeight::SEMIBOLD).child("Loupe")))
                        .when_some(wt.clone(), |d, wt| d
                            .child(branch_button(&wt, branch))
                            .child(remote("pull", "arrow-down", "Pull", behind as u32, "Pulling", Box::new(Pull)))
                            .child(remote("push", "arrow-up", "Push", ahead as u32, "Pushing", Box::new(Push)))
                            .child(title_button("fetch", "refresh-cw").tooltip(|w, cx| Tooltip::new("Fetch").build(w, cx))
                                .when(busy.as_deref() == Some("Fetching"), |d| d.bg(theme::selected()))
                                .when(busy.is_none(), |d| d.on_click(|_, w, cx| w.dispatch_action(Box::new(Fetch), cx))))
                            .when_some(other, |d, b| d.child(div().pl_1().truncate().text_size(px(12.)).text_color(theme::text_muted()).child(format!("{b}…"))))))
                    .when(wt.is_some(), |d| d.child(ui::segmented("tabs", &["Changes", "History", "Pull Requests"], tab_ix,
                        move |i, _, cx| me.update(cx, |s, cx| s.set_tab(Tab::ALL[i], cx)))))
                    // Compact/Full while a diff shows, then search and settings.
                    .child(div().flex().flex_1().items_center().justify_end().gap_1()
                        .when(full, |d| {
                            let app = self.workspace.clone();
                            d.child(ui::segmented("mode", &["Compact", "Full"], full_mode as usize,
                                move |i, _, cx| app.update(cx, |a, cx| a.set_full_mode(i == 1, cx))).mr_1())
                        })
                        .child(title_button("go-to", "search").on_click(|_, w, cx| w.dispatch_action(Box::new(GoToWorktree), cx)))
                        .child(title_button("settings", "settings").on_click(|_, w, cx| w.dispatch_action(Box::new(OpenSettings), cx))))))
            .into_any_element()
    }

    fn content(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let ws = self.workspace.read(cx);
        let panel = div().size_full().bg(theme::canvas()).border_t_1().border_color(theme::border()).overflow_hidden()
            .when(self.sidebar.read(cx).is_open(), |d| d.border_l_1());
        if ws.selected_worktree().is_none() { return panel.child(self.welcome(cx)).into_any_element() }
        panel.child(self.views[ws.tab.index()].clone()).into_any_element()
    }

    /// Nothing selected: the two things to start with (one, once an account is there).
    fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let app = self.workspace.clone();
        let step = |icon: &str, title: &'static str, text: &'static str, button: Stateful<Div>| div().flex().items_center().gap_3p5().py_3().border_t_1().border_color(theme::border())
            .child(ui::icon(icon).size(px(17.)))
            .child(div().flex().flex_col().flex_1().min_w_0().gap_0p5().child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(div().text_size(px(12.5)).text_color(theme::text_muted()).child(text)))
            .child(button);
        div().size_full().flex().items_center().justify_center().p_8().child(div().w_full().max_w(px(560.)).flex().flex_col()
            .child(div().text_size(px(24.)).line_height(px(30.)).font_weight(FontWeight::SEMIBOLD).child("Open a repository"))
            .child(div().pt_2().pb_6().text_size(px(13.5)).line_height(px(21.)).text_color(theme::text_muted())
                .child("Its worktrees, changes and pull requests show up in the sidebar. Loupe reads the folder where it is and moves nothing."))
            .child(step("folder-open", "Choose a folder", "Any folder with a git repository in it",
                ui::button_primary("open-repo-empty", "Open repository…").child(div().text_size(px(11.)).child("⌘O")).on_click(|_, w, cx| w.dispatch_action(Box::new(OpenRepository), cx))))
            .when(self.workspace.read(cx).accounts.is_empty(), |d| d.child(step("git-pull-request", "Add an account", "Needed for pull requests, checks and HTTPS push",
                ui::button("add-account-empty", "Add account…").on_click(move |_, _, cx| views::settings::open(app.clone(), cx)))))
            .child(ui::divider()))
    }
}

/// Focus is in a text input (gpui-component's "Input" key context).
fn in_text(w: &Window) -> bool { w.context_stack().iter().any(|c| c.contains("Input")) }

/// NSBeep: ⌘Z with nothing to undo.
fn beep() {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "AppKit", kind = "framework")]
        unsafe extern "C" { fn NSBeep(); }
        unsafe { NSBeep() }
    }
}

/// A worktree's one line, shared by the sidebar and the quick switcher: its pull request's state as the icon, the
/// folder, the branch when it says more, then ahead/behind, the change count and a lock. Work merged into another
/// branch than the default one names that branch: it isn't on main yet.
/// `repo_name`: the quick switcher's, last. `hint`: "⌥⌘1" while those keys are held.
pub(crate) fn worktree_row_body(id: SharedString, repo: &str, wt: &Worktree, st: Status, selected: bool, repo_name: Option<String>, hint: Option<String>, query: &str) -> Stateful<Div> {
    // The word of the query this text has.
    let mark = |t: &str| ui::highlighted(t, query.split(' ').filter(|q| !q.is_empty()).find(|q| t.to_lowercase().contains(&q.to_lowercase())).unwrap_or(""));
    let main = wt.path == repo;
    // Not on the main worktree: the repo's own folder often sits on a long-lived branch main contains.
    let took = st.merged_pull.as_ref().filter(|_| !main);
    let merged = (st.merged && !main) || took.is_some();
    // What's on the default branch too, by local git's account, is simply merged.
    let into = took.filter(|p| !p.is_default && !st.merged).map(|p| p.base.clone());
    let (icon, color) = if main { ("folder", theme::text_muted()) } else if merged { ("git-merge", theme::purple()) } else {
        ui::branch_icon(st.pull.as_ref().map(|p| p.state))
    };
    let title = row_title(wt, repo);
    let branch = branch_label(wt);
    ui::list_row(id, selected).when(wt.is_prunable, |d| d.text_color(theme::text_muted()))
        .child(ui::icon(icon).text_color(color))
        .child(div().flex().flex_1().min_w_0().items_center().gap_2()
            .child(div().max_w(gpui_kit::relative(0.7)).flex_none().truncate().font_weight(FontWeight::MEDIUM).child(mark(&title)))
            .map(|d| match into {
                Some(b) => d.child(div().min_w_0().truncate().text_size(px(12.)).text_color(theme::purple()).child(format!("Merged → {b}"))),
                None => d.when(branch != title, |d| d.child(div().min_w_0().truncate().text_size(px(12.)).text_color(theme::text_muted()).child(mark(&branch)))),
            }))
        .child(div().flex().flex_none().items_center().gap_1p5().text_size(px(12.)).text_color(theme::text_muted())
            .map(|d| match hint {
                Some(h) => d.child(h),
                None => d.when(wt.is_prunable, |d| d.child("missing"))
                    .when(st.ahead > 0, |d| d.child(format!("↑{}", st.ahead)))
                    .when(st.behind > 0, |d| d.child(format!("↓{}", st.behind)))
                    .when(st.changes > 0, |d| d.child(div().text_color(if selected { theme::text() } else { theme::text_soft() }).child(st.changes.to_string())))
                    .when(wt.is_locked, |d| d.child(ui::icon("lock").size(px(12.))))
                    .children(repo_name.map(|r| div().pl_2().child(r))),
            }))
}

fn title_button(id: &'static str, icon: &str) -> gpui_kit::Stateful<gpui_kit::Div> {
    // Keep the press: without this a click with a little drift would start a window drag.
    ui::icon_button(id, icon).on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
}

/// The branch; a click opens the branch picker. `live`: the worktree model's branch and HEAD (fresher than the
/// worktree list's).
fn branch_button(wt: &Worktree, live: (Option<String>, String)) -> impl IntoElement {
    let (branch, head) = if live.1.is_empty() { (wt.branch.clone(), wt.head.clone()) } else { live };
    let title = if head.is_empty() { String::new() } else { branch.unwrap_or_else(|| "detached HEAD".into()) };
    let tip: SharedString = tilde(&wt.path).into();
    div().id("branch").flex().items_center().gap_1p5().min_w(px(64.)).h(px(28.)).px_2().max_w(px(300.)).rounded(theme::radius_button()).cursor_pointer()
        .hover(|s| s.bg(theme::hover()))
        .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
        .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
        .on_click(|_, w, cx| w.dispatch_action(Box::new(ShowBranches), cx))
        .child(ui::icon("git-branch"))
        .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(ui::icon("chevron-down").size(px(12.)))
        .test_support()
}

pub(crate) fn open_in(bundle: &str, path: &str) {
    let _ = std::process::Command::new("/usr/bin/open").args(["-b", bundle, path]).spawn();
}

/// Editors Loupe knows how to open a file in: (name, bundle id).
const EDITORS: &[(&str, &str)] = &[
    ("Zed", "dev.zed.Zed"), ("VS Code", "com.microsoft.VSCode"), ("Cursor", "com.todesktop.230313mzl4w4u92"),
    ("Windsurf", "com.exafunction.windsurf"), ("Xcode", "com.apple.dt.Xcode"), ("Sublime Text", "com.sublimetext.4"),
    ("RustRover", "com.jetbrains.rustrover"), ("WebStorm", "com.jetbrains.WebStorm"), ("GoLand", "com.jetbrains.goland"),
    ("IntelliJ IDEA", "com.jetbrains.intellij"), ("PyCharm", "com.jetbrains.pycharm"), ("Android Studio", "com.google.android.studio"),
    ("Nova", "com.panic.Nova"), ("TextMate", "com.macromates.TextMate"),
];

/// The installed ones. Launch Services answers from its database, no process: this runs while a PR's header renders.
pub(crate) fn installed_editors() -> &'static [(&'static str, &'static str)] {
    static FOUND: std::sync::OnceLock<Vec<(&'static str, &'static str)>> = std::sync::OnceLock::new();
    FOUND.get_or_init(|| EDITORS.iter().copied().filter(|(_, b)| is_installed(b)).collect())
}

fn is_installed(bundle: &str) -> bool {
    use objc2::{class, msg_send, runtime::AnyObject};
    let Ok(id) = std::ffi::CString::new(bundle) else { return false };
    objc2::rc::autoreleasepool(|_| unsafe {
        let id: *mut AnyObject = msg_send![class!(NSString), stringWithUTF8String: id.as_ptr()];
        let ws: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        let url: *mut AnyObject = msg_send![ws, URLForApplicationWithBundleIdentifier: id];
        !url.is_null()
    })
}

/// The editor to open files in: the last one picked if it's still installed, else the first installed.
pub(crate) fn default_editor() -> Option<(&'static str, &'static str)> {
    let all = installed_editors();
    let last = loupe_forge::settings::shared().string("openWithEditor");
    all.iter().copied().find(|(_, b)| Some(*b) == last.as_deref()).or_else(|| all.first().copied())
}

/// Opens `path` in the editor and remembers it as the default.
pub(crate) fn open_in_editor(bundle: &str, path: &str) {
    loupe_forge::settings::shared().set_string("openWithEditor", bundle);
    open_in(bundle, path);
}

impl Shell {
    pub fn sidebar_open(&self, cx: &App) -> bool { self.sidebar.read(cx).is_open() }
    /// Whether the sidebar is sliding open or shut right now.
    pub fn sidebar_sliding(&self, cx: &App) -> bool { self.sidebar.read(cx).is_sliding() }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title_bar = self.title_bar(window, cx);
        let content = self.content(cx);
        let body = Sidebar::layout(&self.sidebar, content, cx);
        // An overlay that closed took the focus with it: with nothing focused, the toolbar's dispatched actions
        // (settings, fetch, pull, push) reach no listener. Give it back to the window.
        if window.focused(cx).is_none() { self.focus.focus(window, cx) }
        div().id("shell").track_focus(&self.focus).key_context("Loupe").relative().flex().flex_col().size_full()
            .bg(theme::sidebar()).text_color(theme::text()).font_family(theme::ui_font()).text_size(theme::ui_size())
            .capture_key_down(overlay::key_handler(&self.overlays))
            .on_modifiers_changed(cx.listener(|s, e: &gpui_kit::ModifiersChangedEvent, _, cx| {
                s.set_hints(e.modifiers == Modifiers { alt: true, platform: true, ..Default::default() }, cx)
            }))
            .on_action(cx.listener(|s, _: &OpenRepository, _, cx| s.open_repository(cx)))
            .on_action(cx.listener(|s, _: &GoToWorktree, w, cx| s.open_switcher(w, cx)))
            .on_action(cx.listener(|s, _: &ToggleSidebar, _, cx| s.sidebar.update(cx, |b, cx| b.toggle(cx))))
            .on_action(cx.listener(|s, _: &ChangesTab, _, cx| s.set_tab(Tab::Changes, cx)))
            .on_action(cx.listener(|s, _: &HistoryTab, _, cx| s.set_tab(Tab::History, cx)))
            .on_action(cx.listener(|s, _: &PullsTab, _, cx| s.set_tab(Tab::Pulls, cx)))
            .on_action(cx.listener(|s, _: &FullMode, _, cx| s.workspace.update(cx, |a, cx| { let on = !a.full_mode; a.set_full_mode(on, cx) })))
            .on_action(cx.listener(|s, _: &Fetch, _, cx| s.on_selected(cx, |m, cx| m.fetch(cx).detach())))
            .on_action(cx.listener(|s, _: &Pull, _, cx| s.on_selected(cx, |m, cx| m.pull(cx).detach())))
            .on_action(cx.listener(|s, _: &Push, _, cx| s.on_selected(cx, |m, cx| m.push(cx).detach())))
            .on_action(cx.listener(|s, _: &ShowBranches, w, cx| s.open_branches(w, cx)))
            // ⌘R: status here; History and the PR views reload on the event. Worktrees aren't re-listed (SH-38).
            .on_action(cx.listener(|s, _: &Refresh, _, cx| {
                s.on_selected(cx, |m, cx| m.refresh(cx));
                s.workspace.update(cx, |a, cx| {
                    a.check_merged_pulls(None, Some(Duration::ZERO), cx);
                    a.emit(AppEvent::Refresh, cx)
                });
            }))
            // ⌘Z in a text field never gets here (keys::NOT_IN_TEXT); Edit › Undo clicked while one has focus does,
            // and goes to the field, as Swift's undo: went to the first responder.
            .on_action(cx.listener(|s, _: &Undo, w, cx| if in_text(w) { w.dispatch_action(Box::new(gpui_kit::component::input::Undo), cx) } else { s.undo(cx) }))
            // No git redo (as in the Swift app); text fields take ⇧⌘Z themselves.
            .on_action(|_: &Redo, w, cx| if in_text(w) { w.dispatch_action(Box::new(gpui_kit::component::input::Redo), cx) } else { beep() })
            .on_action(cx.listener(|s, _: &NewWorktree, w, cx| {
                let repo = s.workspace.read(cx).selected_model().map(|m| m.read(cx).repo.clone());
                if let Some(r) = repo { worktrees::open_add_worktree(&s.workspace, r, String::new(), w, cx) }
            }))
            .on_action(|_: &ToggleFullScreen, w, _| w.toggle_fullscreen())
            .on_action(cx.listener(|s, _: &SelectWorktree1, _, cx| s.select_nth(0, cx)))
            .on_action(cx.listener(|s, _: &SelectWorktree2, _, cx| s.select_nth(1, cx)))
            .on_action(cx.listener(|s, _: &SelectWorktree3, _, cx| s.select_nth(2, cx)))
            .on_action(cx.listener(|s, _: &SelectWorktree4, _, cx| s.select_nth(3, cx)))
            .on_action(cx.listener(|s, _: &SelectWorktree5, _, cx| s.select_nth(4, cx)))
            .on_action(cx.listener(|s, _: &SelectWorktree6, _, cx| s.select_nth(5, cx)))
            .on_action(cx.listener(|s, _: &SelectWorktree7, _, cx| s.select_nth(6, cx)))
            .on_action(cx.listener(|s, _: &SelectWorktree8, _, cx| s.select_nth(7, cx)))
            .on_action(cx.listener(|s, _: &SelectWorktree9, _, cx| s.select_nth(8, cx)))
            .on_action(cx.listener(|s, _: &OpenSettings, _, cx| views::settings::open(s.workspace.clone(), cx)))
            .on_action(|_: &CloseWindow, w, _| w.remove_window())
            .on_action(|_: &Minimize, w, _| w.minimize_window())
            .on_action(|_: &Zoom, w, _| w.zoom_window())
            // A folder dropped anywhere on the window opens as a repository.
            .on_drop(cx.listener(|s, paths: &ExternalPaths, _, cx| s.workspace.update(cx, |w, cx| {
                for p in paths.paths() { w.add_repo(p.to_string_lossy().into_owned(), cx) }
            })))
            .child(title_bar)
            .child(div().flex_1().min_h_0().child(body))
            .children(Overlays::toast_layer(&self.overlays, cx))
            .children(self.workspace.read(cx).overlay.clone())
            .children(self.branches.clone())
            .children(self.switcher.clone())
            .children(Overlays::dialog_layer(&self.overlays, cx))
    }
}

/// The main window, 1440×900 by default, at least 860×560, with Loupe's own title bar.
pub fn open_main_window(app: Entity<AppModel>, cx: &mut App) {
    use gpui_kit::{Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, size};
    // A LOUPE_STRESS run fills the visible frame (Swift's StressDriver: setFrame(visibleFrame)). It has to start
    // there: gpui can't move a window later, and a centered window resized to the screen ran under the Dock.
    let bounds = match app.read(cx).scenario.is_some().then(|| cx.primary_display()).flatten() {
        Some(d) => d.visible_bounds(),
        None => Bounds::centered(None, size(px(1440.), px(900.)), cx),
    };
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions { title: Some("Loupe".into()), appears_transparent: true, traffic_light_position: Some(point(px(16.), px(15.))) }),
        app_owns_titlebar_drag: true,
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(860.), px(560.))),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| Shell::new(app, window, cx))).expect("main window");
}

impl WorktreeModel {
    /// ⌘Z: like `undo`, but a refusal comes back to the caller (the "Can't Undo" dialog) instead of the Git alert.
    pub fn undo_or_refusal(&mut self, cx: &mut Context<Self>) -> Task<Option<loupe_core::undo::UndoRefusal>> {
        let t = self.perform("Undoing", |p| Ok::<_, String>(loupe_core::model::undo_last(p)), cx);
        cx.spawn(async move |this, cx| {
            match t.await? {
                Ok(Some(undone)) => {
                    this.update(cx, |m, cx| if let Some((msg, amend)) = undone.message && m.state.commit_message.is_empty() {
                        m.state.commit_message = msg;
                        m.state.amend = amend;
                        cx.notify();
                    }).ok();
                    None
                }
                Ok(None) => None,
                Err(loupe_core::Error::Refused(r)) => Some(r),
                Err(e) => { this.update(cx, |m, cx| m.set_error(e, cx)).ok(); None }
            }
        })
    }

    /// The refused undo's "Revert Commit". Recorded for ⌘Z like a revert from History (the Swift app's wasn't:
    /// FLOWS.md §14 History #6).
    pub fn revert_refused(&mut self, sha: String, cx: &mut Context<Self>) -> Task<Option<()>> {
        use loupe_core::undo::{Recipe, Reset, UndoStack};
        let label = format!("Revert of {}", &sha[..sha.len().min(7)]);
        self.perform("Reverting", move |p| UndoStack::for_path(p).run(
            Some(Recipe::Reset(Reset { offer_revert: true, ..Reset::new(label) })),
            || loupe_core::history::revert_sha(p, &sha)), cx)
    }
}

#[cfg(test)]
mod editor_tests {
    #[test]
    fn launch_services_knows_what_is_installed() {
        assert!(super::is_installed("com.apple.finder"));
        assert!(!super::is_installed("dev.extypen.no-such-app"));
    }
}
