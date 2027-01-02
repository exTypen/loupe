//! Rows of a file tree, drawn the same in Changes, commits, pull requests and Full mode: a chevron and the name for a
//! folder; the type's icon and the name for a file, then whatever the list knows about it (line counts, the status mark).
use gpui_kit::{
    Div, ElementId, FontWeight, ParentElement as _, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, div, prelude::FluentBuilder as _, px,
    component::tooltip::Tooltip,
};
use loupe_core::git::Kind;
use loupe_core::model::LineCounts;

use crate::{theme, ui};

const STEP: f32 = 13.;

/// A folder. Single-child chains read "a/b/c"; a long one is cut from the front.
pub fn dir_row(id: impl Into<ElementId>, depth: usize, name: &str, open: bool) -> Stateful<Div> {
    ui::list_row(id, false).w_full().h(px(theme::FILE_ROW)).min_h(px(theme::FILE_ROW)).pl(px(8. + STEP * depth as f32)).gap(px(6.))
        .text_size(px(12.5)).text_color(theme::text_soft())
        .child(ui::icon(if open { "chevron-down" } else { "chevron-right" }).size(px(13.)).text_color(theme::text_faint()))
        .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis_start().child(name.to_string()))
}

/// A file; children added after it stand at the row's end. `dim`: seen already, or not part of the change.
pub fn file_row(id: impl Into<ElementId>, depth: usize, path: &str, selected: bool, dim: bool) -> Stateful<Div> {
    let tip: SharedString = path.to_string().into();
    ui::list_row(id, selected).w_full().h(px(theme::FILE_ROW)).min_h(px(theme::FILE_ROW)).pl(px(16. + STEP * depth as f32)).gap(px(7.)).text_size(px(13.))
        .when(dim && !selected, |d| d.text_color(theme::text_muted()))
        .when(selected, |d| d.child(ui::look_stripe()))
        .child(ui::file_icon(path).size(px(14.)).flex_none())
        .child(div().flex_1().min_w_0().truncate().child(path.rsplit('/').next().unwrap_or(path).to_string()))
        .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
}

/// "+10 −1", or "binary".
pub fn counts(c: LineCounts) -> Div {
    match c {
        LineCounts::Text { added, removed } => ui::line_counts(added as usize, removed as usize),
        LineCounts::Binary => div().flex_none().text_size(px(11.5)).text_color(theme::text_muted()).child("binary"),
    }
}

pub fn status(k: Kind) -> ui::FileStatus {
    use ui::FileStatus as S;
    match k {
        Kind::Added | Kind::Untracked => S::Added,
        Kind::Deleted => S::Deleted,
        Kind::Renamed | Kind::Copied => S::Renamed,
        Kind::Conflicted => S::Conflict,
        Kind::Modified | Kind::TypeChanged => S::Modified,
    }
}

/// What the letter stands for, in full.
pub fn status_name(k: Kind) -> &'static str {
    match k {
        Kind::Added => "Added", Kind::Untracked => "Untracked", Kind::Deleted => "Deleted", Kind::Renamed => "Renamed", Kind::Copied => "Copied",
        Kind::Conflicted => "Conflicted", Kind::TypeChanged => "Type changed", Kind::Modified => "Modified",
    }
}

/// A file's strip over its diff: the type, the path with its folders muted, what a renamed one was called. The caller
/// adds the counts and its controls.
pub fn header(path: &str, old: Option<&str>) -> Div {
    let (dir, name) = match path.rsplit_once('/') { Some((d, n)) => (format!("{d}/"), n), None => (String::new(), path) };
    div().h(theme::HEADER_HEIGHT).flex_none().flex().items_center().gap_2().pl(px(14.)).pr_2p5().border_b_1().border_color(theme::border())
        .font_family(theme::ui_font()).text_size(theme::ui_size())
        .child(ui::file_icon(path).size(px(15.)).flex_none())
        .when_some(old, |d, o| d.child(div().min_w_0().truncate().text_color(theme::text_muted()).child(o.to_string())).child(ui::icon("arrow-right").size(px(12.))))
        .child(div().flex().min_w(px(60.)).overflow_hidden().whitespace_nowrap()
            .child(div().min_w_0().overflow_hidden().text_ellipsis_start().text_color(theme::text_muted()).child(dir))
            .child(div().flex_none().text_color(theme::text()).font_weight(FontWeight::SEMIBOLD).child(name.to_string())))
}

pub fn new_file_badge() -> Div { ui::badge_colors("New file", theme::green(), theme::green_bg()) }
