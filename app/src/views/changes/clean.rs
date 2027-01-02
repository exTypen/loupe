//! What Changes shows when there's nothing to commit: what to do next with the branch (push, pull, its pull request,
//! its stashes) and the commits that aren't on the server yet.
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Stateful, Styled as _, Task, TestSupportExt as _, Div, div, prelude::FluentBuilder as _, px,
};
use loupe_core::history::{self, Commit};
use loupe_core::model;
use loupe_forge::merged::PullState;

use super::ChangesView;
use super::inspector::{initials, now, relative};
use crate::state::{AppEvent, WorktreeModel};
use crate::{theme, ui};

/// How many unpushed commits are listed.
const LISTED: usize = 50;

#[derive(Default)]
pub(crate) struct Clean { key: String, commits: Vec<Commit>, stash: Option<Commit>, last: Option<String>, _task: Option<Task<()>> }

impl ChangesView {
    /// Nothing to commit, and nothing else of the Compact layout in use: no operation under way, no amend, no Overview.
    pub(crate) fn is_clean(&self, cx: &gpui_kit::App) -> bool {
        let Some(m) = self.selected() else { return false };
        let s = &m.read(cx).state;
        s.files().is_empty() && s.status_version > 0 && !s.amend && s.operation.is_none() && !self.app.read(cx).full_mode
    }

    /// Read once per HEAD, refs, upstream distance and stash count, and only while the page shows.
    pub(crate) fn update_clean(&mut self, m: &Entity<WorktreeModel>, cx: &mut Context<Self>) {
        if !self.is_clean(cx) { return }
        let (key, dir, ahead, stashes) = { let s = &m.read(cx).state; (format!("{} {} {} {} {}", s.path.display(), s.head_oid, s.refs_version, s.ahead, s.stash_count), s.path.clone(), s.ahead, s.stash_count) };
        if key == self.clean.key { return }
        let k = key.clone();
        let task = cx.spawn(async move |this, cx| {
            let got = cx.background_executor().spawn(async move {
                let commits = if ahead > 0 { model::unpushed(&dir, LISTED) } else { vec![] };
                let stash = if stashes > 0 { history::stashes(&dir).ok().and_then(|s| s.into_iter().next()) } else { None };
                let last = model::last_commit_message(&dir).and_then(|m| m.lines().next().map(str::to_string));
                (commits, stash, last)
            }).await;
            this.update(cx, |v, cx| if v.clean.key == k { (v.clean.commits, v.clean.stash, v.clean.last) = got; cx.notify() }).ok();
        });
        self.clean = Clean { key, _task: Some(task), ..std::mem::take(&mut self.clean) };
    }

    pub(crate) fn render_clean(&mut self, m: &Entity<WorktreeModel>, cx: &mut Context<Self>) -> AnyElement {
        let offer = crate::views::pr_create::shown_offer(m, cx);
        let wm = m.read(cx);
        let s = &wm.state;
        let path = wm.path_str();
        let (ahead, behind) = (s.ahead as usize, s.behind as usize);
        let pull = self.app.read(cx).pull_of(&path);
        let branch = s.branch.clone();
        let name = branch.clone().unwrap_or_else(|| "HEAD".into());
        let distance = match (ahead, behind) {
            (0, 0) => String::new(),
            (a, 0) => format!("{name} is {} ahead of {}. ", commits(a), s.remote_name),
            (0, b) => format!("{name} is {} behind {}. ", commits(b), s.remote_name),
            (a, b) => format!("{name} is {a} ahead of {} and {b} behind it. ", s.remote_name),
        };
        let upstream = format!("{}/{name}", s.remote_name);
        let idle = s.busy.is_none();
        let stash_count = s.stash_count;
        let can_amend = self.clean.last.clone().filter(|_| idle);
        let n = now();

        // The first of these is the one primary button.
        let mut rows: Vec<AnyElement> = vec![];
        let action = |id: &'static str, label: &'static str, first: bool| if !idle && matches!(id, "next-push" | "next-pull") { ui::button_if(id, label, false) } else if first { ui::button_primary(id, label) } else { ui::button(id, label) };
        if behind > 0 {
            let m = m.clone();
            rows.push(row("arrow-down", theme::text_muted(), format!("Pull {}", commits(behind)), format!("from {upstream}"),
                action("next-pull", "Pull", rows.is_empty()).when(idle, |b| b.on_click(move |_, _, cx| m.update(cx, |m, cx| m.pull(cx).detach())))));
        }
        if ahead > 0 {
            let m = m.clone();
            rows.push(row("arrow-up", theme::text_muted(), format!("Push {}", commits(ahead)), format!("to {upstream}"),
                action("next-push", "Push", rows.is_empty()).when(idle, |b| b.on_click(move |_, _, cx| m.update(cx, |m, cx| m.push(cx).detach())))));
        }
        if let Some(p) = pull {
            let (icon, color) = ui::branch_icon(Some(p.state));
            let state = match p.state { PullState::Open => "Open", PullState::Draft => "Draft", PullState::Closed => "Closed" };
            let when = crate::views::pulls::time::parse(&p.updated_at).map(|t| format!(", updated {}", relative(t, n))).unwrap_or_default();
            let (app, path) = (self.app.clone(), path.clone());
            rows.push(row(icon, color, format!("#{} {}", p.number, p.title), format!("{state}{when}"),
                action("next-pr", "Open", rows.is_empty()).on_click(move |_, _, cx| app.update(cx, |a, cx| a.emit(AppEvent::OpenPull { worktree: path.clone(), number: p.number as u64 }, cx)))));
        } else if let Some(o) = offer {
            let (app, path) = (self.app.clone(), path.clone());
            rows.push(row("git-pull-request-create", theme::text_muted(), "Open a pull request".into(), format!("{} on {} that {}'t on {}", commits(o.ahead), o.branch, if o.ahead == 1 { "isn" } else { "aren" }, o.target),
                action("next-create", "Create…", rows.is_empty()).on_click(move |_, _, cx| app.update(cx, |a, cx| a.emit(AppEvent::CreatePull { worktree: path.clone() }, cx)))));
        }
        if stash_count > 0 {
            let (app, path) = (self.app.clone(), path.clone());
            let latest = self.clean.stash.as_ref().map(|c| format!("Latest: {}, {}", stash_title(&c.subject), relative(c.date, n))).unwrap_or_default();
            rows.push(row("archive", theme::text_muted(), super::list::stash_count(stash_count), latest,
                ui::button("next-stashes", "Show").on_click(move |_, _, cx| app.update(cx, |a, cx| a.emit(AppEvent::ShowStashes { worktree: path.clone() }, cx)))));
        }
        if let Some(subject) = can_amend {
            let m = m.clone();
            rows.push(row("pencil", theme::text_muted(), "Amend the last commit".into(), subject,
                ui::button("next-amend", "Amend").on_click(move |_, _, cx| m.update(cx, |m, cx| m.set_amend(true, cx)))));
        }

        let more = ahead.saturating_sub(self.clean.commits.len());
        div().id("clean").size_full().overflow_y_scroll().child(div().w_full().max_w(px(708.)).pl(px(88.)).pr_6().pt(px(72.)).pb_8().flex().flex_col()
            .child(div().flex().items_center().gap_2p5().text_size(px(20.)).font_weight(FontWeight::SEMIBOLD)
                .child(ui::icon("circle-check").size(px(20.)).text_color(theme::green())).child("Nothing to commit"))
            .child(div().pt_2().text_color(theme::text_muted()).child(format!("{distance}Edits show up here as you save them.")))
            .when(!rows.is_empty(), |d| d.child(title("Next")).children(rows))
            .when(ahead > 0 && !self.clean.commits.is_empty(), |d| d.child(title("Not pushed yet"))
                .children(self.clean.commits.iter().enumerate().map(|(i, c)| {
                    let (app, path, sha) = (self.app.clone(), path.clone(), c.sha.clone());
                    div().id(("unpushed", i)).h(px(32.)).px_2().mx(px(-8.)).flex().items_center().gap_2p5().rounded(theme::radius_row()).cursor_pointer().hover(|s| s.bg(theme::hover()))
                        .child(initials(&c.author, 18.))
                        .child(div().flex_1().min_w_0().truncate().child(c.subject.clone()))
                        .child(div().flex_none().font_family(theme::code_font()).text_size(px(11.5)).text_color(theme::text_muted()).child(c.sha[..c.sha.len().min(7)].to_string()))
                        .on_click(move |_, _, cx| app.update(cx, |a, cx| a.emit(AppEvent::ShowCommit { worktree: path.clone(), sha: sha.clone() }, cx)))
                        .test_support()
                }))
                .when(more > 0, |d| d.child(div().pt_1().text_size(px(12.)).text_color(theme::text_muted()).child(format!("and {more} more"))))))
            .into_any_element()
    }
}

fn commits(n: usize) -> String { if n == 1 { "1 commit".into() } else { format!("{n} commits") } }

/// "On main: tune limits" says where it was made first; the message is what names it.
fn stash_title(subject: &str) -> &str { subject.strip_prefix("On ").and_then(|s| s.split_once(": ")).map_or(subject, |s| s.1) }

fn title(t: &'static str) -> Div { div().pt(px(30.)).pb_2().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).text_color(theme::text_muted()).child(t) }

fn row(icon: &str, color: gpui_kit::Hsla, title: String, caption: String, button: Stateful<Div>) -> AnyElement {
    div().h(px(54.)).flex_none().flex().items_center().gap_3().border_t_1().border_color(theme::border())
        .child(ui::icon(icon).size(px(16.)).text_color(color))
        .child(div().flex_1().min_w_0().flex().flex_col().gap(px(1.))
            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(SharedString::from(title)))
            .when(!caption.is_empty(), |d| d.child(div().truncate().text_size(px(12.)).text_color(theme::text_muted()).child(caption))))
        .child(button.test_support())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    #[test]
    fn stashes_read_by_their_message() {
        assert_eq!(super::stash_title("On main: tune limits"), "tune limits");
        assert_eq!(super::stash_title("WIP on main: 1234567 Fix"), "WIP on main: 1234567 Fix");
    }
}
