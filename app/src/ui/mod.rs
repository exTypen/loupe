//! Shared look: the kit's primitives (gpui_ui::ui) and the few that are Loupe's own.
pub mod files;
pub mod tabs;

use gpui_kit::{App, Div, Hsla};

use crate::theme;

pub use gpui_ui::ui::*;
pub use gpui_ui::switcher::palette;

/// Applies Settings › General › Appearance: "light", "dark", or the system's look (anything else). Called at launch,
/// when the setting changes and when the system's look does.
pub fn apply_appearance(cx: &mut App) {
    let choice = match loupe_forge::settings::shared().string("appearance").as_deref() { Some("light") => Some(false), Some("dark") => Some(true), _ => None };
    theme::follow_appearance(choice, theme::Theme::new, cx);
    crate::state::adapt::apply_code_theme();
}

/// A file's status: one letter on its tint. Read the same in Changes, pull requests and commits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStatus { Added, Modified, Deleted, Renamed, Conflict }

impl FileStatus {
    pub fn letter(self) -> &'static str { match self { Self::Added => "A", Self::Modified => "M", Self::Deleted => "D", Self::Renamed => "R", Self::Conflict => "!" } }
    pub fn color(self) -> Hsla {
        match self { Self::Added => theme::green(), Self::Modified => theme::blue(), Self::Deleted => theme::red(), Self::Renamed => theme::purple(), Self::Conflict => theme::orange() }
    }
    fn bg(self) -> Hsla {
        match self { Self::Added => theme::green_bg(), Self::Modified => theme::blue_bg(), Self::Deleted => theme::red_bg(), Self::Renamed => theme::purple_bg(), Self::Conflict => theme::orange_bg() }
    }
    pub fn mark(self) -> Div {
        letter_mark(self.letter(), self.color(), self.bg())
    }
}

/// A file's type icon (loupe_code::icons): the SVGs are multicoloured, so they're drawn as images.
pub fn file_icon(path: &str) -> gpui_kit::Img {
    let name = loupe_code::icons::icon_name(path);
    let path = path.to_string();
    svg_image(name, move || loupe_code::icons::svg(name).map(str::to_string).unwrap_or_else(|| loupe_code::icons::svg_for(&path).to_string()))
}

/// A worktree's branch icon: its pull request's state, or a plain branch without one.
pub fn branch_icon(pull: Option<loupe_forge::merged::PullState>) -> (&'static str, Hsla) {
    use loupe_forge::merged::PullState as S;
    match pull {
        Some(S::Open) => ("git-pull-request", theme::green()),
        Some(S::Draft) => ("git-pull-request-draft", theme::text_muted()),
        Some(S::Closed) => ("git-pull-request-closed", theme::red()),
        None => ("git-branch", theme::text_muted()),
    }
}
