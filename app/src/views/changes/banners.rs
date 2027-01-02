//! The bars above the split (CH-08): an operation in progress (`merge::banner`) or else the pull request offer
//! (`pr_create::banner`), git-lfs missing (LF-02), uninitialized submodules (SM-06).
use gpui_kit::{
    AnyElement, ClipboardItem, Context, Entity, IntoElement, ParentElement as _, StatefulInteractiveElement as _,
    prelude::FluentBuilder as _,
};
use loupe_core::{lfs, submodules};
use loupe_forge::settings;

use super::ChangesView;
use crate::state::WorktreeModel;
use crate::{theme, ui};

impl ChangesView {
    pub(crate) fn render_banners(&mut self, m: &Entity<WorktreeModel>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = vec![];
        // CH-08: the operation banner (merge's, MG-01..03) wins; otherwise the pull request offer (PC-01..04).
        match crate::views::merge::banner(m, cx) {
            Some(b) => out.push(b),
            // The clean page lists the offer among what's next.
            None => if !self.is_clean(cx) { out.extend(crate::views::pr_create::banner(m, cx)) },
        }
        let s = &m.read(cx).state;
        if s.lfs.used && !lfs::installed() && !settings::shared().bool("lfsMissingBannerDismissed") {
            out.push(ui::banner("hard-drive", theme::orange(), "This repository uses Git LFS, but git-lfs isn't installed",
                    format!("Large files stay as pointers until it is. In Terminal: {}", lfs::INSTALL_HINT))
                .child(ui::button_quiet("lfs-dismiss", "Dismiss").on_click(cx.listener(|_, _, _, cx| { settings::shared().set_bool("lfsMissingBannerDismissed", true); cx.notify() })))
                .child(ui::button("lfs-copy", "Copy command").on_click(|_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(lfs::INSTALL_HINT.into()))))
                .into_any_element());
        }
        let u = &s.uninitialized_submodules;
        if !u.is_empty() && !s.submodule_banner_hidden {
            let k = u.len();
            let (title, caption) = if k == 1 { (format!("{} isn't checked out", u[0]), "Submodule".to_string()) } else {
                (format!("{k} submodules aren't checked out"), u.iter().take(3).cloned().collect::<Vec<_>>().join(", ") + &if k > 3 { format!(" and {} more", k - 3) } else { String::new() })
            };
            let idle = s.busy.is_none();
            out.push(ui::banner("package", theme::text_muted(), title, caption)
                .child(ui::button_quiet("sub-later", "Not now").on_click(cx.listener(|v, _, _, cx| if let Some(m) = v.selected() { m.update(cx, |m, cx| { m.state.submodule_banner_hidden = true; cx.notify() }) })))
                .child(ui::button_if("sub-init", "Initialize", idle)
                    .when(idle, |d| d.on_click(cx.listener(|v, _, _, cx| {
                        let Some(m) = v.selected() else { return };
                        let env = { let w = m.read(cx); v.app.read(cx).git_auth(w.remote.as_ref(), &w.path_str()) };
                        m.update(cx, |m, cx| m.perform("Initializing submodules", move |p| submodules::init(p, &env), cx).detach())
                    }))))
                .into_any_element());
        }
        out
    }
}
