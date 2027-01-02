//! The Pull Requests tab (PullRequestsView.swift, PullModel.swift, Conversation.swift). Owner: the Pulls view agent
//! (docs/gpui/VIEWS.md): PR list, PR detail (files, viewed, Full mode), conversation, review, checkout, merge.
//!
//! Entry point: `PullsView::new` (shown while `AppModel::tab == Tab::Pulls`). Serves `AppEvent::OpenPull` and
//! `AppEvent::Refresh`; emits `ShowChecks` (the PR header's checks badge), `ShowBranch` after a merge and `CreatePull`.
//!
//! Loading rules (the Swift app's, see loupe_forge::pull): the list loads on showing when its state changed or it's
//! older than 30 s; the open list then polls every 60 s, on activation and on ⌘R. A selected PR replaces the list
//! and stops its poll; going back reloads it at once. Nothing polls while the tab isn't showing it. The lists are the
//! repository's: every worktree shows the same ones, and a load goes on when the worktree or the tab changes (the
//! server does the work anyway); only asking for another list cancels it. A cancelled request is never an error.
pub mod avatar;
mod conversation;
mod detail;
mod ext;
pub(crate) mod markdown;
mod overview;
pub mod time;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, px, uniform_list,
    component::{input::{Input, InputEvent, InputState}, tooltip::Tooltip},
};
use loupe_forge::pull::{self, DetailCache, LocalCheckout, PullList};
use loupe_forge::{Cancel, Client, PullRequest, RemoteRepo};

use crate::shell::keys::OpenSettings;
use crate::state::{AppEvent, AppModel, DiffControls, Tab, WorktreeModel};
use crate::{theme, ui};
use detail::{DetailEvent, PullDetail};

/// What the list needs about the selected worktree, once its remote and account are known.
#[derive(Clone)]
struct Ctx { path: String, remote: RemoteRepo, client: Client, local: LocalCheckout, me: Option<String>, branch: Option<String> }

impl Ctx {
    /// The repository as this account sees it: what its worktrees share.
    fn repo_key(&self) -> String { format!("{} {}", self.me.as_deref().unwrap_or(""), self.remote.key()) }
}

/// Which list: the repository ([`Ctx::repo_key`]), "open" | "closed" | "all", and the author the server filters by.
#[derive(Clone, PartialEq, Eq, Hash)]
struct ListKey { repo: String, state: String, poster: Option<String> }

struct Load { key: ListKey, cancel: Cancel, _task: Task<()> }

pub struct PullsView {
    app: Entity<AppModel>,
    focus: FocusHandle,
    model: Option<(Entity<WorktreeModel>, Subscription)>,
    /// Shared by a repository's worktrees; Open / Closed / All each keep theirs.
    lists: HashMap<ListKey, PullList>,
    /// Repository → the picked state ("open" unless set).
    states: HashMap<String, String>,
    /// Worktree → the PR open in it.
    selected: HashMap<String, i64>,
    /// The opened PRs of the shown worktree; a worktree switch lets go of them (Model.swift's releaseHeavyState).
    details: DetailCache<(Entity<PullDetail>, Subscription)>,
    details_of: Option<String>,
    mine: bool,
    filter: Entity<InputState>,
    load: Option<Load>,
    again: bool,
    more: Option<(Cancel, Task<()>)>,
    poll: Option<Task<()>>,
    clock: Option<Task<()>>,
    shown: Option<String>,
    _subs: Vec<Subscription>,
}

impl PullsView {
    pub fn new(app: Entity<AppModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter pull requests"));
        let subs = vec![
            cx.observe_in(&app, window, |v, _, w, cx| v.sync(w, cx)),
            cx.subscribe(&filter, |_, _, e: &InputEvent, cx| if matches!(e, InputEvent::Change) { cx.notify() }),
            cx.subscribe_in(&app, window, |v, _, e: &AppEvent, w, cx| match e {
                AppEvent::OpenPull { worktree, number } => v.open_pull(worktree, *number as i64, w, cx),
                AppEvent::Refresh => v.refresh(cx),
                _ => {}
            }),
            cx.observe_window_activation(window, |v, w, cx| if w.is_window_active() { v.refresh(cx) }),
        ];
        let mine = loupe_forge::settings::shared().bool("pullsMine");
        let mut v = Self {
            app, focus: cx.focus_handle(), model: None, lists: HashMap::new(), states: HashMap::new(), selected: HashMap::new(), details: DetailCache::default(), details_of: None,
            mine, filter, load: None, again: false, more: None, poll: None, clock: None, shown: None, _subs: subs,
        };
        v.sync(window, cx);
        v
    }

    fn ctx(&self, cx: &gpui_kit::App) -> Option<Ctx> {
        let m = self.model.as_ref()?.0.read(cx);
        let remote = m.remote.clone()?;
        let path = m.path_str();
        let a = self.app.read(cx);
        let client = a.client_for(&remote, &path)?;
        let me = a.account_for(&remote, &path).map(|a| a.username.clone()).filter(|u| !u.is_empty());
        let local = LocalCheckout { dir: path.clone(), remote: m.state.remote_name.clone(), git_auth: a.git_auth(Some(&remote), &path) };
        Some(Ctx { path, remote, client, local, me, branch: m.state.branch.clone() })
    }

    /// The list to show. "Opened by me" asks the server for closed / all, which run to thousands: filtering pages of
    /// everyone's here would walk them all for one screen. The open list is loaded whole and filtered here.
    fn key(&self, c: &Ctx) -> ListKey {
        let repo = c.repo_key();
        let state = self.states.get(&repo).cloned().unwrap_or_else(|| "open".into());
        let poster = c.me.clone().filter(|_| self.mine && state != "open" && !c.client.github);
        ListKey { repo, state, poster }
    }

    fn list(&mut self, k: &ListKey) -> &mut PullList { self.lists.entry(k.clone()).or_default() }

    /// A PR any of the repository's lists has.
    fn find(&self, c: &Ctx, n: i64) -> Option<PullRequest> {
        let repo = c.repo_key();
        self.lists.iter().filter(|(k, _)| k.repo == repo).find_map(|(_, l)| l.pulls.iter().find(|p| p.number == n)).cloned()
    }

    /// The shown list's length (the stress driver waits for the whole open list).
    pub fn list_count(&self, cx: &gpui_kit::App) -> usize {
        self.shown.as_ref().and_then(|_| self.lists.get(&self.key(&self.ctx(cx)?))).map_or(0, |l| l.pulls.len())
    }

    fn selected_detail(&self) -> Option<Entity<PullDetail>> {
        let n = self.selected.get(self.shown.as_ref()?)?;
        self.details.details.get(n).map(|(d, _)| d.clone())
    }

    /// Follows the selection, the tab and the account: starts what a newly shown list needs, stops what nothing
    /// shows any more.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let m = self.app.read(cx).selected_model();
        if m.as_ref().map(|m| m.entity_id()) != self.model.as_ref().map(|x| x.0.entity_id()) {
            self.model = m.map(|m| (m.clone(), cx.observe_in(&m, window, |v, _, w, cx| v.sync(w, cx))));
        }
        let path = self.model.as_ref().map(|m| m.0.read(cx).path_str());
        // Another worktree: its opened PRs go (they hold big diffs); the lists stay.
        if self.details_of.is_some() && path != self.details_of {
            self.hide(cx);
            self.shown = None;
            for (d, _) in self.details.details.values() { d.update(cx, |d, cx| d.hide(cx)) }
            self.details = DetailCache::default();
            self.details_of = None;
        }
        let ctx = self.ctx(cx).filter(|_| self.app.read(cx).tab == Tab::Pulls);
        let now = ctx.as_ref().map(|c| c.path.clone());
        if now != self.shown {
            self.hide(cx);
            self.shown = now;
            if let Some(c) = &ctx { self.show(c, window, cx) }
        }
        cx.notify();
    }

    fn show(&mut self, c: &Ctx, window: &mut Window, cx: &mut Context<Self>) {
        self.details_of = Some(c.path.clone());
        // Swift's filter is the list view's own @State: another worktree or tab builds a new view with an empty one.
        if !self.filter.read(cx).value().is_empty() { self.filter.update(cx, |s, cx| s.set_value("", window, cx)) }
        let key = self.key(c);
        let list = self.list(&key);
        if key.state == "open" { list.restore_cache(&c.remote) } // instant list from the last session; the fetch replaces it
        let load = list.should_load_on_show() && self.load.as_ref().is_none_or(|l| l.key != key);
        // Back on a worktree whose open PR was dropped (another worktree showed meanwhile): it comes back on that PR,
        // as in Swift, rather than a list whose selection blocks every load.
        if let Some(&n) = self.selected.get(&c.path) && self.selected_detail().is_none() {
            match self.find(c, n) {
                Some(pr) => return self.open(pr, window, cx),
                None => { self.selected.remove(&c.path); }
            }
        }
        if let Some(d) = self.selected_detail() {
            d.update(cx, |d, cx| { d.show(cx); d.focus(window, cx) });
            return;
        }
        // The list, not a PR: no PR controls in the toolbar.
        self.app.update(cx, |a, cx| a.set_controls(Tab::Pulls, DiffControls::default(), cx));
        if load { self.load(cx) }
        self.start_poll(cx);
        self.tick(cx);
        self.focus.focus(window, cx);
    }

    fn hide(&mut self, cx: &mut Context<Self>) {
        self.poll = None;
        self.clock = None;
        if let Some(d) = self.selected_detail() { d.update(cx, |d, cx| d.hide(cx)) }
    }

    /// Only the open list auto-refreshes: closed / all are paged and refreshing would throw away scrolled pages.
    fn start_poll(&mut self, cx: &mut Context<Self>) {
        self.poll = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(loupe_forge::pull::POLL).await;
            let alive = this.update(cx, |v, cx| {
                if v.ctx(cx).is_some_and(|c| v.key(&c).state == "open") { v.load(cx) }
            });
            if alive.is_err() { return }
        }));
    }

    /// ⌘R and app activation: the open PR, else the list.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.shown.is_none() { return }
        match self.selected_detail() {
            Some(d) => d.update(cx, |d, cx| d.load(cx)),
            None => self.load(cx),
        }
    }

    /// One load at a time; asked for the same list meanwhile, it runs once more after. Another list's load is
    /// stopped.
    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(c) = self.ctx(cx) else { return };
        if self.selected.contains_key(&c.path) { return }
        let key = self.key(&c);
        if let Some(l) = &self.load {
            if l.key == key { self.again = true; return }
            l.cancel.cancel();
        }
        self.again = false;
        let cancel = Cancel::new();
        let client = c.client.with_cancel(&cancel);
        let (repo, k) = (c.remote.clone(), key.clone());
        let task = cx.spawn(async move |this, cx| {
            let (r2, k2) = (repo.clone(), k.clone());
            let r = cx.background_executor().spawn(async move { PullList::fetch(&client, &r2, &k2.state, k2.poster.as_deref(), 1) }).await;
            this.update(cx, |v, cx| {
                v.load = None;
                let list = v.list(&k);
                if list.apply(r) && k.state == "open" { pull::save_cache(&repo, list.pulls.clone()) }
                if std::mem::take(&mut v.again) && v.shown.is_some() { v.load(cx) }
                if v.shown.is_some() { v.tick(cx) }
                cx.notify();
            }).ok();
        });
        self.load = Some(Load { key, cancel, _task: task });
        cx.notify();
    }

    /// The next page of closed / all, on scrolling to the end of what's loaded (whichever section the last row is
    /// in: the Swift app only asked from the "All" section, FLOWS.md §14).
    fn load_more(&mut self, cx: &mut Context<Self>) {
        let Some(c) = self.ctx(cx) else { return };
        if self.load.is_some() || self.more.is_some() { return }
        let key = self.key(&c);
        let Some(page) = self.list(&key).next else { return };
        let cancel = Cancel::new();
        let client = c.client.with_cancel(&cancel);
        let repo = c.remote.clone();
        let task = cx.spawn(async move |this, cx| {
            let k = key.clone();
            let r = cx.background_executor().spawn(async move { PullList::fetch(&client, &repo, &k.state, k.poster.as_deref(), page) }).await;
            this.update(cx, |v, cx| { v.more = None; v.list(&key).apply_more(page, r); cx.notify() }).ok();
        });
        self.more = Some((cancel, task));
        cx.notify();
    }

    /// "Updated 2 minutes ago" changes once a minute: re-render only then, not on a 5 s timer.
    fn tick(&mut self, cx: &mut Context<Self>) {
        self.clock = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(60)).await;
            if this.update(cx, |_, cx| cx.notify()).is_err() { return }
        }));
    }

    pub fn set_state(&mut self, s: &str, cx: &mut Context<Self>) {
        let Some(c) = self.ctx(cx) else { return };
        if self.key(&c).state == s { return }
        self.states.insert(c.repo_key(), s.into());
        self.list_changed(cx);
    }

    /// Another list shows: what it had at once, loaded again unless that's fresh.
    fn list_changed(&mut self, cx: &mut Context<Self>) {
        if let Some((c, _)) = self.more.take() { c.cancel() }
        let Some(c) = self.ctx(cx) else { return };
        let key = self.key(&c);
        if self.list(&key).should_load_on_show() { self.load(cx) }
        cx.notify();
    }

    pub fn set_mine(&mut self, on: bool, cx: &mut Context<Self>) {
        self.mine = on;
        loupe_forge::settings::shared().set_bool("pullsMine", on);
        self.list_changed(cx);
    }

    // MARK: Opening a PR

    fn detail(&mut self, c: &Ctx, pr: PullRequest, window: &mut Window, cx: &mut Context<Self>) -> Entity<PullDetail> {
        let n = pr.number;
        let selected = self.selected.get(&c.path).copied();
        if let Some((d, _)) = self.details.details.get(&n) { let d = d.clone(); self.details.get_or_insert_with(n, selected, || unreachable!()); return d }
        let d = cx.new(|cx| PullDetail::new(self.app.clone(), c.path.clone(), pr, c.client.clone(), c.remote.clone(), c.local.clone(), window, cx));
        let sub = cx.subscribe_in(&d, window, |v, d, e: &DetailEvent, w, cx| match e {
            DetailEvent::Back => v.back(w, cx),
            DetailEvent::Merged { base } => {
                // Done: no more polling a merged PR. Then the branch it went into, the merge on top.
                let (wt, base) = (d.read(cx).worktree.clone(), base.clone());
                v.back(w, cx);
                v.app.update(cx, |a, cx| a.show_merged(&wt, &base, cx));
            }
        });
        self.details.get_or_insert_with(n, selected, || (d.clone(), sub));
        d
    }

    fn open(&mut self, pr: PullRequest, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.ctx(cx) else { return };
        let n = pr.number;
        self.poll = None;
        self.selected.insert(c.path.clone(), n);
        let d = self.detail(&c, pr, window, cx);
        // The list's filter field had the keys; the detail takes them (⌘[, ⇧⌘V, ⌥↓).
        d.update(cx, |d, cx| { d.show(cx); d.focus(window, cx) });
        cx.notify();
    }

    /// From PR create (and anything else that emits OpenPull): the PR may not be in the list yet.
    fn open_pull(&mut self, worktree: &str, n: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(window, cx);
        let Some(c) = self.ctx(cx).filter(|c| c.path == worktree) else { return };
        if self.selected.get(&c.path) == Some(&n) { return }
        if let Some(d) = self.selected_detail() { d.update(cx, |d, cx| d.hide(cx)) }
        let pr = self.find(&c, n)
            .or_else(|| self.details.details.get(&n).map(|(d, _)| d.read(cx).pr.clone()))
            .unwrap_or(PullRequest { number: n, state: "open".into(), title: format!("#{n}"), ..Default::default() });
        self.open(pr, window, cx);
    }

    /// Back to the list: it reloads at once (not subject to the 30 s rule) and polls again.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.shown.clone() else { return };
        if let Some(d) = self.selected_detail() { d.update(cx, |d, cx| d.hide(cx)) }
        self.selected.remove(&p);
        self.details.trim(None);
        self.app.update(cx, |a, cx| a.set_controls(Tab::Pulls, DiffControls::default(), cx));
        self.load(cx);
        self.start_poll(cx);
        self.focus.focus(window, cx);
        cx.notify();
    }

    // MARK: Rendering

    fn row(&self, pr: &PullRequest, local: bool, cx: &mut Context<Self>) -> AnyElement {
        let me = cx.entity_id();
        let (icon, color) = if pr.merged == Some(true) { ("git-merge", theme::purple()) } else if pr.state == "closed" { ("circle-x", theme::red()) } else { ("git-pull-request", theme::green()) };
        let refs: SharedString = format!("{} → {}", pr.head.ref_, pr.base.ref_).into();
        let (r1, r2) = (refs.clone(), refs);
        let p = pr.clone();
        div().id(SharedString::from(format!("pr-{}", pr.number))).w_full().flex().items_start().gap_2p5().h(px(52.)).px_2p5().py_1p5()
            .rounded(theme::radius_row()).cursor_pointer().hover(|s| s.bg(theme::hover()))
            .on_click(cx.listener(move |v, _, w, cx| v.open(p.clone(), w, cx)))
            .child(div().pt_0p5().child(avatar::avatar(&pr.user, 28., me, cx)))
            .child(div().flex().flex_col().gap_0p5().flex_1().min_w_0()
                .child(div().flex().items_center().gap_1p5().min_w_0()
                    .child(ui::icon(icon).text_color(color))
                    .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).text_color(theme::text()).child(pr.title.clone())))
                .child(div().flex().w_full().items_center().gap_1p5().min_w_0().text_size(px(11.5)).text_color(theme::text_muted())
                    .child(div().flex_none().child(format!("#{}", pr.number)))
                    .child(div().flex_none().font_weight(FontWeight::MEDIUM).child(pr.user.login.clone()))
                    .when(pr.draft == Some(true), |d| d.child(ui::badge("Draft")))
                    .child(div().id("head").min_w_0().truncate().font_family(theme::code_font()).text_size(px(11.))
                        .text_color(if local { theme::orange() } else { theme::text_muted() }).child(pr.head.ref_.clone())
                        .tooltip(move |w, cx| Tooltip::new(r1.clone()).build(w, cx)))
                    .when(local, |d| d.child(div().id("local").child(ui::icon("git-branch").size(px(12.)).text_color(theme::orange()))
                        .tooltip(|w, cx| Tooltip::new("Checked out in a local worktree").build(w, cx))))
                    .child(div().id("base").flex_none().max_w(px(160.)).truncate().font_family(theme::code_font()).text_size(px(11.)).text_color(theme::text_faint())
                        .child(format!("→ {}", pr.base.ref_)).tooltip(move |w, cx| Tooltip::new(r2.clone()).build(w, cx)))
                    .child(div().flex_1())
                    .when_some(pr.comments.filter(|&c| c > 0), |d, c| d.child(div().flex().flex_none().items_center().gap_0p5()
                        .child(ui::icon("message-square").size(px(12.))).child(c.to_string())))))
            .into_any_element()
    }

    fn browser(&mut self, c: &Ctx, cx: &mut Context<Self>) -> AnyElement {
        let q = self.filter.read(cx).value().to_string();
        let ql = q.to_lowercase();
        let mine = self.mine;
        let key = self.key(c);
        let list = self.list(&key).clone();
        // Opened by me only means something with a username: without one it can't hide everything (FLOWS.md §14).
        let visible: Vec<&PullRequest> = list.pulls.iter()
            .filter(|p| !mine || c.me.as_ref().is_none_or(|me| p.user.login.eq_ignore_ascii_case(me)))
            .filter(|p| q.is_empty() || p.title.to_lowercase().contains(&ql) || format!("#{}", p.number).contains(&q) || p.user.login.to_lowercase().contains(&ql))
            .collect();
        // PRs from this worktree's branch first, then other local worktrees', then the rest.
        let others: HashSet<String> = {
            let a = self.app.read(cx);
            let repo = a.repo_containing(&c.path).unwrap_or(&c.path).to_string();
            a.worktrees_of(&repo).iter().filter_map(|w| w.branch.clone()).collect()
        };
        let here = |p: &PullRequest| Some(&p.head.ref_) == c.branch.as_ref();
        enum Row { Header(&'static str), Pull(PullRequest, bool), More }
        let current: Vec<&PullRequest> = visible.iter().copied().filter(|p| here(p)).collect();
        let local: Vec<&PullRequest> = visible.iter().copied().filter(|p| !here(p) && others.contains(&p.head.ref_)).collect();
        let rest: Vec<&PullRequest> = visible.iter().copied().filter(|p| !here(p) && !others.contains(&p.head.ref_)).collect();
        let mut rows: Vec<Row> = vec![];
        if !current.is_empty() { rows.push(Row::Header("This Branch")); rows.extend(current.iter().map(|p| Row::Pull((*p).clone(), true))) }
        if !local.is_empty() { rows.push(Row::Header("Other Worktrees")); rows.extend(local.iter().map(|p| Row::Pull((*p).clone(), true))) }
        if !rows.is_empty() && !rest.is_empty() { rows.push(Row::Header("All")) }
        rows.extend(rest.iter().map(|p| Row::Pull((*p).clone(), false)));
        if self.more.is_some() { rows.push(Row::More) }
        let loading = self.load.as_ref().is_some_and(|l| l.key == key);
        // Not after a failure: each render would ask again at once. A refresh clears it.
        let wants_more = list.next.is_some() && list.error.is_none() && !loading;
        // PC-05 / PR-19: pr_create's rule (the forge's open PR for the branch, merged excluded), once per HEAD.
        let can_create = self.model.as_ref().map(|m| m.0.clone()).is_some_and(|m| crate::views::pr_create::can_create(&m, cx));
        let state_ix = match key.state.as_str() { "closed" => 1, "all" => 2, _ => 0 };
        let this = cx.entity();
        let me_tip: SharedString = c.me.as_ref().map_or("Add a Forgejo account to filter by author".into(), |m| format!("Only pull requests opened by {m}")).into();
        let (wt, app, branch) = (c.path.clone(), self.app.clone(), c.branch.clone().unwrap_or_default());
        let updated = list.last_updated.map(|t| match t.elapsed().as_secs() / 60 {
            0 => "Updated just now".to_string(),
            1 => "Updated 1 minute ago".into(),
            m if m < 60 => format!("Updated {m} minutes ago"),
            m => format!("Updated {} hours ago", m / 60),
        });
        let stale_error = list.error.clone().filter(|_| !list.pulls.is_empty());
        let header = div().flex().items_center().gap_2().px_2p5().py_2().flex_none().border_b_1().border_color(theme::border())
            .child(ui::segmented("pr-state", &["Open", "Closed", "All"], state_ix, move |i, _, cx| this.update(cx, |v, cx| v.set_state(["open", "closed", "all"][i], cx))))
            .child(ui::button("pr-mine", "Opened by me").when(mine, |d| d.bg(theme::selected()).border_color(theme::blue()))
                .when(c.me.is_none(), |d| d.opacity(0.4))
                .when(c.me.is_some(), |d| d.on_click(cx.listener(move |v, _, _, cx| v.set_mine(!mine, cx))))
                .tooltip(move |w, cx| Tooltip::new(me_tip.clone()).build(w, cx)))
            .child(div().w(px(320.)).h(px(28.)).px_2().flex().items_center().rounded(px(7.)).bg(theme::raised())
                .border_1().border_color(theme::border()).child(Input::new(&self.filter).appearance(false)))
            .when(can_create, |d| d.child({
                let tip: SharedString = format!("Create a pull request for {branch}").into();
                // Swift: a bordered "+ Create Pull Request…" button, not a bare icon (PC-05).
                ui::button("pr-create", "Create Pull Request…").flex_row_reverse().child(ui::icon("plus")).tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                    .on_click(move |_, _, cx| app.update(cx, |a, cx| a.emit(AppEvent::CreatePull { worktree: wt.clone() }, cx)))
            }))
            .child(div().flex_1())
            // A refresh that failed while PRs show: say so (the Swift app hid it, FLOWS.md §14).
            .when_some(stale_error, |d, e| d.child(div().id("pr-list-error").flex().items_center().gap_1().text_size(px(11.5)).text_color(theme::orange())
                .child(ui::icon("triangle-alert").text_color(theme::orange())).child("Couldn't refresh")
                .tooltip(move |w, cx| Tooltip::new(e.clone()).build(w, cx))))
            .map(|d| if loading { d.child(ui::icon("loader").text_color(theme::text_faint())) }
                     else { d.when_some(updated, |d, u| d.child(div().text_size(px(11.5)).text_color(theme::text_faint()).child(u))) })
            .child(ui::icon_button("pr-refresh", "refresh-cw").tooltip(|w, cx| Tooltip::new("Refresh (⌘R)").build(w, cx))
                .on_click(cx.listener(|v, _, _, cx| v.load(cx))))
            .child(div().text_color(theme::text_muted()).child(format!("{}/{}", c.remote.owner, c.remote.name)));
        let body = if loading && list.pulls.is_empty() {
            ui::empty_state("loader", "", "").into_any_element()
        } else if let Some(e) = list.error.clone().filter(|_| list.pulls.is_empty()) {
            ui::empty_state("triangle-alert", "Couldn't Load", e).into_any_element()
        } else if visible.is_empty() {
            ui::empty_state("git-pull-request", if mine && c.me.is_some() { "No Pull Requests by You" } else { "No Pull Requests" }, "").into_any_element()
        } else {
            let n = rows.len();
            let rows = std::rc::Rc::new(rows);
            let this = cx.entity();
            // Keyed by list: another one starts at the top, not at the offset the last one was scrolled to.
            uniform_list(SharedString::from(format!("pr-list-{} {} {}", key.repo, key.state, key.poster.is_some())), n, move |range, _, cx| {
                if wants_more && range.end + 3 >= n {
                    let t = this.downgrade();
                    cx.defer(move |cx| { t.update(cx, |v, cx| v.load_more(cx)).ok(); });
                }
                range.map(|i| match &rows[i] {
                    Row::Header(t) => div().h(px(52.)).flex().items_end().pb_1().child(ui::section_header(*t, None)).into_any_element(),
                    Row::Pull(p, local) => this.update(cx, |v, cx| v.row(p, *local, cx)),
                    Row::More => div().h(px(52.)).flex().items_center().justify_center().child(ui::icon("loader").text_color(theme::text_faint())).into_any_element(),
                }).collect::<Vec<_>>()
            }).flex_1().px_2().into_any_element()
        };
        div().flex().flex_col().size_full().child(header).child(div().flex().flex_col().flex_1().min_h_0().child(body)).into_any_element()
    }
}

/// What the shell focuses when Pull Requests is shown (DV-32): the open PR, else the list.
impl gpui_kit::Focusable for PullsView {
    fn focus_handle(&self, cx: &gpui_kit::App) -> FocusHandle {
        self.selected_detail().map_or_else(|| self.focus.clone(), |d| d.read(cx).focus.clone())
    }
}

impl Render for PullsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.shown.is_some() && self.selected_detail().is_none() && window.focused(cx).is_none() { self.focus.focus(window, cx) }
        let root = div().id("pulls").track_focus(&self.focus).key_context("Pulls").size_full().bg(theme::canvas());
        let Some(m) = self.model.as_ref().map(|m| m.0.clone()) else { return root.into_any_element() };
        if let Some(c) = self.ctx(cx) {
            if let Some(d) = self.selected_detail() { return root.child(d).into_any_element() }
            return root.child(self.browser(&c, cx)).into_any_element();
        }
        let (remote, detected) = { let m = m.read(cx); (m.remote.clone(), m.remote_detected) };
        if !detected || !self.app.read(cx).tokens_loaded {
            return root.child(ui::empty_state("loader", "", "")).into_any_element();
        }
        match remote {
            Some(r) => {
                let kind = if r.host == "github.com" { "GitHub" } else { "Forgejo" };
                root.child(ui::empty_state("user-plus", format!("Connect {}", r.host),
                    format!("Add a {kind} account for {} to review pull requests for {}/{}.", r.host, r.owner, r.name))
                    .child(ui::button_primary("pr-open-settings", "Open Settings…")
                        .on_click(|_, w, cx| w.dispatch_action(Box::new(OpenSettings), cx))))
                    .into_any_element()
            }
            None => root.child(ui::empty_state("unplug", "No Remote", "This repository has no remote that looks like a Forgejo or GitHub repo.")).into_any_element(),
        }
    }
}
