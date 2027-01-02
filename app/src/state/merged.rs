//! Each worktree's pull request (`loupe_forge::merged`), for the sidebar's icon and "Merged → branch".
//!
//! Nothing polls. A worktree is asked about once per branch and HEAD, in the shown space only; a yes is final until
//! one of them moves. A no is asked again on a fetch, pull, push or ⌘R (the merge button fetches too), and when the
//! window comes back after [`STALE`]: the pull request was probably merged in the browser. A failed request shows
//! nothing and is asked again the same way.
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use gpui_kit::{Context, Task};
use loupe_forge::merged::{self, BranchPull, Found, MergedPull};

use super::AppModel;

/// How old a "no" may get before the window's activation asks again.
pub const STALE: Duration = Duration::from_secs(5 * 60);
/// Requests in flight: a space can have dozens of worktrees.
const PARALLEL: usize = 4;

#[derive(Clone, Debug, PartialEq)]
struct Key { branch: String, head: String, repo: String }

struct Entry {
    key: Key,
    found: Found,
    /// None while queued or running.
    asked: Option<Instant>,
}

#[derive(Default)]
pub struct MergedPulls {
    entries: HashMap<String, Entry>,
    queue: VecDeque<(String, Key)>,
    running: usize,
}

impl MergedPulls {
    pub fn get(&self, path: &str) -> Option<&MergedPull> { self.entries.get(path)?.found.merged.as_ref() }
    fn current(&self, path: &str) -> Option<&BranchPull> { self.entries.get(path)?.found.current.as_ref() }

    pub(super) fn remove(&mut self, path: &str) { self.entries.remove(path); }

    /// Queues `path` when its key moved, or when it has no pull request and was asked at least `older` ago.
    fn want(&mut self, path: &str, key: Option<Key>, older: Option<Duration>) {
        let Some(key) = key else { return self.remove(path) };
        if let Some(e) = self.entries.get(path).filter(|e| e.key == key) {
            let again = e.found.merged.is_none() && e.asked.is_some_and(|t| older.is_some_and(|o| t.elapsed() >= o));
            if !again { return }
        }
        self.entries.insert(path.into(), Entry { key: key.clone(), found: Found::default(), asked: None });
        self.queue.push_back((path.into(), key));
    }

    /// The next one worth asking; what moved on since it was queued is skipped.
    fn next(&mut self) -> Option<(String, Key)> {
        while self.running < PARALLEL {
            let (path, key) = self.queue.pop_front()?;
            if !self.entries.get(&path).is_some_and(|e| e.key == key && e.asked.is_none()) { continue }
            self.running += 1;
            return Some((path, key));
        }
        None
    }

    /// True when the answer is for what the worktree still has checked out.
    fn answer(&mut self, path: &str, key: &Key, found: Found) -> bool {
        self.running -= 1;
        let Some(e) = self.entries.get_mut(path).filter(|e| e.key == *key) else { return false };
        e.asked = Some(Instant::now());
        e.found = found;
        true
    }
}

impl AppModel {
    /// Whether a pull request already took `path`'s work to the default branch.
    pub fn is_pull_merged(&self, path: &str) -> bool { self.merged_pulls.get(path).is_some_and(|p| p.is_default) }
    /// The open, draft or closed pull request of `path`'s branch.
    pub fn pull_of(&self, path: &str) -> Option<BranchPull> { self.merged_pulls.current(path).cloned() }
    /// The merged pull request that took `path`'s work, whatever its target.
    pub fn merged_pull(&self, path: &str) -> Option<&MergedPull> { self.merged_pulls.get(path) }

    /// [`Self::check_merged_pull`] for every worktree of the shown space (or of `repo`).
    pub fn check_merged_pulls(&mut self, repo: Option<&str>, older: Option<Duration>, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.state.space().repos.iter().filter(|r| repo.is_none_or(|x| x == *r))
            .flat_map(|r| self.worktrees_of(r)).map(|w| w.path.clone()).collect();
        for p in paths { self.check_merged_pull(&p, older, cx) }
    }

    /// Asks the forge about `path`'s branch unless it's known: see the module's rules. `older`: ask a "no" again
    /// when it's at least this old.
    pub(crate) fn check_merged_pull(&mut self, path: &str, older: Option<Duration>, cx: &mut Context<Self>) {
        if !self.is_shown(path) { return }
        let key = self.merged_key(path, cx);
        let had = self.merged_pulls.get(path).is_some() || self.merged_pulls.current(path).is_some();
        self.merged_pulls.want(path, key, older);
        if had { self.show_merged_pull(path, cx) }
        self.ask_merged_pulls(cx);
    }

    fn is_shown(&self, path: &str) -> bool {
        self.state.space().repos.iter().any(|r| self.worktrees_of(r).iter().any(|w| w.path == path))
    }

    /// None: nothing to ask. The repository's own folder never shows as merged; without a branch or an account
    /// there is no pull request to find; what local git already found on the default branch needs no request.
    fn merged_key(&self, path: &str, cx: &gpui_kit::App) -> Option<Key> {
        let m = self.models.get(path)?.read(cx);
        let branch = m.state.branch.clone()?;
        let remote = m.remote.as_ref()?;
        if m.repo == path || m.state.is_merged || m.state.head_oid.is_empty() { return None }
        self.client_for(remote, path)?;
        Some(Key { branch, head: m.state.head_oid.clone(), repo: format!("{}/{}/{}", remote.host, remote.owner, remote.name) })
    }

    fn ask_merged_pulls(&mut self, cx: &mut Context<Self>) {
        while let Some((path, key)) = self.merged_pulls.next() {
            self.ask_merged_pull(path, key, cx).detach();
        }
    }

    fn ask_merged_pull(&mut self, path: String, key: Key, cx: &mut Context<Self>) -> Task<()> {
        let ask = self.models.get(&path).and_then(|m| {
            let m = m.read(cx);
            let remote = m.remote.clone()?;
            Some((self.client_for(&remote, &path)?, remote, m.state.remote_name.clone()))
        });
        cx.spawn(async move |this, cx| {
            let found = match ask {
                Some((client, remote, name)) => {
                    let (p, k) = (path.clone(), key.clone());
                    cx.background_executor().spawn(async move { merged::find(&client, &remote, &p, &name, &k.branch, &k.head).unwrap_or_default() }).await
                }
                None => Found::default(), // the account or the worktree went away
            };
            this.update(cx, |a, cx| {
                if a.merged_pulls.answer(&path, &key, found) { a.show_merged_pull(&path, cx) }
                a.ask_merged_pulls(cx);
            }).ok();
        })
    }

    /// Puts the answer in the row, and redraws the worktree's "Create Pull Request" offer, which depends on it.
    fn show_merged_pull(&mut self, path: &str, cx: &mut Context<Self>) {
        let (merged, pull) = (self.merged_pulls.get(path).cloned(), self.merged_pulls.current(path).cloned());
        let Some(s) = self.status.get_mut(path).filter(|s| s.merged_pull != merged || s.pull != pull) else { return };
        (s.merged_pull, s.pull) = (merged, pull);
        cx.notify();
        if let Some(m) = self.models.get(path).cloned() { cx.defer(move |cx| m.update(cx, |_, cx| cx.notify())) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(head: &str) -> Key { Key { branch: "feat".into(), head: head.into(), repo: "h/o/n".into() } }
    fn pull() -> Found { Found { merged: Some(MergedPull { number: 3, base: "dev".into(), is_default: false }), current: None } }

    #[test]
    fn asks_once_per_head_and_keeps_a_yes() {
        let mut m = MergedPulls::default();
        m.want("/w", Some(key("a")), None);
        m.want("/w", Some(key("a")), Some(Duration::ZERO)); // already queued
        let (p, k) = m.next().unwrap();
        assert!(m.next().is_none());
        m.want("/w", Some(key("a")), Some(Duration::ZERO)); // running
        assert!(m.next().is_none());
        assert!(m.answer(&p, &k, Found::default()));
        m.want("/w", Some(key("a")), None);
        m.want("/w", Some(key("a")), Some(STALE));
        assert!(m.next().is_none(), "a fresh no");
        m.want("/w", Some(key("a")), Some(Duration::ZERO));
        let (p, k) = m.next().expect("⌘R asks again");
        assert!(m.answer(&p, &k, pull()));
        m.want("/w", Some(key("a")), Some(Duration::ZERO));
        assert!(m.next().is_none() && m.get("/w") == pull().merged.as_ref(), "a yes is final");
        m.want("/w", Some(key("b")), None);
        assert!(m.get("/w").is_none(), "a new commit");
        assert_eq!(m.next().unwrap().1, key("b"));
    }

    #[test]
    fn a_late_answer_for_an_older_head_is_dropped() {
        let mut m = MergedPulls::default();
        m.want("/w", Some(key("a")), None);
        let (p, k) = m.next().unwrap();
        m.want("/w", Some(key("b")), None);
        assert!(!m.answer(&p, &k, pull()) && m.get("/w").is_none());
        assert_eq!(m.next().unwrap().1, key("b"));
        m.want("/w", None, None); // detached
        assert!(!m.answer("/w", &key("b"), pull()));
        assert_eq!(m.running, 0);
    }

    #[test]
    fn a_few_at_a_time() {
        let mut m = MergedPulls::default();
        for i in 0..10 { m.want(&format!("/{i}"), Some(key("a")), None) }
        let first: Vec<_> = std::iter::from_fn(|| m.next()).collect();
        assert_eq!(first.len(), PARALLEL);
        assert!(m.answer(&first[0].0, &first[0].1, Found::default()));
        assert!(m.next().is_some() && m.next().is_none());
    }
}
