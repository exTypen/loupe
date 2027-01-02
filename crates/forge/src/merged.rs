//! Whether the work a branch holds was merged by a pull request, into whatever branch that one targeted. Local git
//! only sees what reached the default branch; the server also knows the rest.
//!
//! How each server finds a branch's pull requests without listing them all (a repository can have thousands):
//! - GitHub and Forgejo filter the list by head branch;
//! - Gitea (and a Forgejo too old for the filter, which ignores it) can't, so the pull request is found by commit:
//!   the server keeps every pull request's head as refs/pull/N/head, and lists those refs in one request.

use crate::{Client, Error, RemoteRepo, Result, git};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The merged pull request that took a branch's work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPull {
    pub number: i64,
    /// The branch it was merged into.
    pub base: String,
    /// `base` is the default branch.
    pub is_default: bool,
}

/// A branch's pull request that hasn't taken its work (yet).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchPull {
    pub number: i64,
    pub state: PullState,
    pub title: String,
    /// As the server wrote it (RFC 3339).
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullState { Open, Draft, Closed }

/// What the server knows about a branch: one or the other, or neither.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub merged: Option<MergedPull>,
    pub current: Option<BranchPull>,
}

#[derive(Debug, Clone, Deserialize)]
struct Side {
    /// Forgejo and Gitea: the branch, or refs/pull/N/head once the branch is deleted. GitHub: always the branch.
    #[serde(rename = "ref")]
    ref_: String,
    #[serde(default)]
    sha: String,
    /// Forgejo and Gitea: the branch, deleted or not ("" for a push to refs/for/…). GitHub: "owner:branch".
    label: Option<String>,
    repo_id: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
struct Listed {
    number: i64,
    state: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    updated_at: String,
    draft: Option<bool>,
    merged: Option<bool>,
    merged_at: Option<String>,
    head: Side,
    base: Side,
}

impl Listed {
    fn is_merged(&self) -> bool { self.merged.unwrap_or(self.merged_at.is_some()) }
    /// Forgejo and Gitea: its head is `branch` of the same repository, not a fork's branch of that name.
    fn is_from(&self, branch: &str) -> bool {
        (self.head.label.as_deref() == Some(branch) || self.head.ref_ == branch) && self.head.repo_id == self.base.repo_id
    }
    /// The server was asked for `branch` and sent another one: it doesn't know the filter.
    fn is_unfiltered(&self, branch: &str) -> bool {
        self.head.ref_ != branch && self.head.label.as_deref().is_some_and(|l| !l.is_empty() && l != branch)
    }
}

/// A branch name is reused now and then; its newest pull requests are enough.
const LISTED: usize = 5;

/// Blocking: the pull request of `branch`, checked out in `dir` at `head`. An open one (a draft too) wins; else the
/// merged one that contains `head`; else the newest, if it was closed without merging. Nothing for the default branch,
/// and when the branch has commits the merged one hadn't.
pub fn find(client: &Client, repo: &RemoteRepo, dir: &str, remote: &str, branch: &str, head: &str) -> Result<Found> {
    let default = git::integration_target(remote, dir).map(|(n, _)| n.strip_prefix(&format!("{remote}/")).unwrap_or(&n).to_string());
    if default.as_deref() == Some(branch) || head.is_empty() { return Ok(Found::default()); }
    // Behind the pull request (updated on the server since): only the fetched tip is its head.
    let pushed = git::string(&["rev-parse", "--verify", "--quiet", &format!("refs/remotes/{remote}/{branch}")], dir, client.cancel()).unwrap_or_default();
    find_pull(client, repo, branch, head, &[head, pushed.trim()], default.as_deref())
}

fn find_pull(client: &Client, repo: &RemoteRepo, branch: &str, head: &str, tips: &[&str], default: Option<&str>) -> Result<Found> {
    let pulls = match branch.strip_prefix("pr/").and_then(|n| n.parse::<i64>().ok()) {
        // Check Out on a pull request makes pr/N, which may come from a fork.
        Some(n) => match client.get(&format!("{}/{n}", pulls_path(repo)), &[]) {
            Ok(p) => vec![p],
            Err(Error::Http { status: 404, .. }) => vec![], // someone's own branch of that name
            Err(e) => return Err(e),
        },
        None => of_branch(client, repo, branch, tips)?,
    };
    let current = |p: &Listed, state| Ok(Found { merged: None, current: Some(BranchPull { number: p.number, state, title: p.title.clone(), updated_at: p.updated_at.clone() }) });
    if let Some(p) = pulls.iter().filter(|p| p.state == "open").max_by_key(|p| p.number) {
        return current(p, if p.draft == Some(true) { PullState::Draft } else { PullState::Open });
    }
    let mut merged: Vec<&Listed> = pulls.iter().filter(|p| p.is_merged()).collect();
    merged.sort_by_key(|p| (Some(p.base.ref_.as_str()) != default, std::cmp::Reverse(p.number)));
    for p in merged {
        if contains(client, repo, p, head)? {
            let m = MergedPull { number: p.number, base: p.base.ref_.clone(), is_default: Some(p.base.ref_.as_str()) == default };
            return Ok(Found { merged: Some(m), current: None });
        }
    }
    match pulls.iter().max_by_key(|p| p.number) {
        Some(p) if !p.is_merged() => current(p, PullState::Closed),
        _ => Ok(Found::default()),
    }
}

/// Whether `head` is one of the commits `p` merged. On Forgejo and Gitea `p.head.sha` can't tell: while the branch
/// exists it is the branch's tip now, with whatever was pushed after the merge.
fn contains(client: &Client, repo: &RemoteRepo, p: &Listed, head: &str) -> Result<bool> {
    if client.github && p.head.sha == head { return Ok(true); }
    match client.pull_commits(repo, p.number) {
        Ok(cs) => Ok(cs.iter().any(|c| c.sha == head)),
        Err(Error::Http { .. }) => Ok(false), // this one's commits are gone; another may still have it
        Err(e) => Err(e),
    }
}

fn pulls_path(r: &RemoteRepo) -> String { format!("/repos/{}/{}/pulls", r.owner, r.name) }

fn of_branch(client: &Client, repo: &RemoteRepo, branch: &str, tips: &[&str]) -> Result<Vec<Listed>> {
    let state = ("state", "all".to_string());
    if client.github {
        return client.get(&pulls_path(repo), &[state, ("head", format!("{}:{branch}", repo.owner)), ("per_page", LISTED.to_string())]);
    }
    let server = client.base_url.trim_matches('/').to_string();
    if !client.is_gitea() && !unfiltered().lock().unwrap().contains(&server) {
        let list: Vec<Listed> = client.get(&pulls_path(repo), &[state, ("head", branch.into()), ("limit", LISTED.to_string())])?;
        if !list.iter().any(|p| p.is_unfiltered(branch)) { return Ok(list.into_iter().filter(|p| p.is_from(branch)).collect()); }
        unfiltered().lock().unwrap().insert(server);
    }
    let heads = pull_heads(client, repo)?;
    let mut ns: Vec<i64> = tips.iter().filter_map(|t| heads.get(*t)).flatten().copied().collect();
    ns.sort_unstable_by(|a, b| b.cmp(a));
    ns.dedup();
    let mut out = vec![];
    for n in ns.into_iter().take(LISTED) {
        let p: Listed = client.get(&format!("{}/{n}", pulls_path(repo)), &[])?;
        if p.is_from(branch) { out.push(p) }
    }
    Ok(out)
}

/// Servers (base URLs) that ignored the list's `head` filter.
fn unfiltered() -> &'static Mutex<HashSet<String>> {
    static S: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

type Heads = Arc<HashMap<String, Vec<i64>>>;

/// Head commit → pull requests, from the repository's refs/pull/N/head. A repository's worktrees ask one after
/// another, so the last answer serves them all; it's let go of with the next repository's.
fn pull_heads(client: &Client, repo: &RemoteRepo) -> Result<Heads> {
    static LAST: Mutex<Option<(String, Instant, Heads)>> = Mutex::new(None);
    const FRESH: Duration = Duration::from_secs(10);
    let key = format!("{}\n{}/{}", client.base_url, repo.owner, repo.name);
    // Held during the request: worktrees that ask meanwhile wait for its answer instead of asking too.
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((k, at, h)) = &*last && *k == key && at.elapsed() < FRESH { return Ok(h.clone()); }
    #[derive(Deserialize)]
    struct Object { sha: String }
    #[derive(Deserialize)]
    struct Ref {
        #[serde(rename = "ref")]
        name: String,
        object: Object,
    }
    let refs: Vec<Ref> = match client.get(&format!("/repos/{}/{}/git/refs/pull", repo.owner, repo.name), &[]) {
        Ok(r) => r,
        Err(Error::Http { status: 404, .. }) => vec![], // no pull request yet
        Err(e) => return Err(e),
    };
    let mut heads: HashMap<String, Vec<i64>> = HashMap::new();
    for r in refs {
        let n = r.name.strip_prefix("refs/pull/").and_then(|s| s.strip_suffix("/head")).and_then(|n| n.parse().ok());
        if let Some(n) = n { heads.entry(r.object.sha).or_default().push(n) }
    }
    let heads = Arc::new(heads);
    *last = Some((key, Instant::now(), heads.clone()));
    Ok(heads)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    type Log = Arc<Mutex<Vec<String>>>;

    /// An HTTP server answering GETs from `route` (path with its query → body; None: 404), and what it was asked.
    fn serve(route: impl Fn(&str) -> Option<String> + Send + 'static) -> (String, Log) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let log = Log::default();
        let seen = log.clone();
        std::thread::spawn(move || for mut c in l.incoming().flatten() {
            let mut b = [0u8; 4096];
            let n = c.read(&mut b).unwrap_or(0);
            let req = String::from_utf8_lossy(&b[..n]).into_owned();
            let target = req.split(' ').nth(1).unwrap_or("").to_string();
            let (status, body) = route(&target).map_or((404, r#"{"message":"not found"}"#.to_string()), |b| (200, b));
            seen.lock().unwrap().push(target);
            let _ = write!(c, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        });
        (url, log)
    }

    fn repo() -> RemoteRepo { RemoteRepo { host: "x".into(), owner: "o".into(), name: "n".into() } }

    /// Forgejo's and Gitea's shape; `deleted`: the head branch is gone, so `ref` is the pull request's own ref.
    fn pr(n: i64, state: &str, merged: bool, head: (&str, &str, i64), base: &str, deleted: bool) -> String {
        let r = if deleted { format!("refs/pull/{n}/head") } else { head.0.into() };
        format!(r#"{{"number":{n},"state":"{state}","merged":{merged},"merged_at":null,"head":{{"label":"{}","ref":"{r}","sha":"{}","repo_id":{}}},"base":{{"label":"{base}","ref":"{base}","sha":"b","repo_id":8}}}}"#, head.0, head.1, head.2)
    }
    fn commits(shas: &[&str]) -> String {
        format!("[{}]", shas.iter().map(|s| format!(r#"{{"sha":"{s}","commit":{{"message":"m"}}}}"#)).collect::<Vec<_>>().join(","))
    }
    fn look(c: &Client, branch: &str, head: &str) -> Option<MergedPull> { find_pull(c, &repo(), branch, head, &[head], Some("main")).unwrap().merged }
    fn now(c: &Client, branch: &str, head: &str) -> Option<(i64, PullState)> {
        find_pull(c, &repo(), branch, head, &[head], Some("main")).unwrap().current.map(|p| (p.number, p.state))
    }
    fn into(number: i64, base: &str) -> Option<MergedPull> { Some(MergedPull { number, base: base.into(), is_default: base == "main" }) }

    #[test]
    fn forgejo_asks_for_the_branch_and_checks_the_merged_commits() {
        let (url, log) = serve(|t| Some(match t {
            "/api/v1/version" => r#"{"version":"17.0.0+gitea-1.22.0"}"#.into(),
            t if t.contains("head=feat%2Fa&") => format!("[{}]", pr(3, "closed", true, ("feat/a", "late", 8), "feat/org", false)),
            t if t.contains("head=gone&") => format!("[{}]", pr(4, "closed", true, ("gone", "g1", 8), "main", true)),
            t if t.contains("head=patch-1&") => format!("[{}]", pr(5, "closed", true, ("patch-1", "p1", 9), "main", false)),
            t if t.contains("head=closed&") => format!("[{}]", pr(6, "closed", false, ("closed", "c1", 8), "main", false)),
            t if t.contains("head=again&") => format!("[{},{}]", pr(9, "open", false, ("again", "a1", 8), "main", false), pr(7, "closed", true, ("again", "a1", 8), "dev", false)),
            t if t.contains("head=both&") => format!("[{},{}]", pr(11, "closed", true, ("both", "x1", 8), "dev", false), pr(10, "closed", true, ("both", "x1", 8), "main", false)),
            t if t.contains("/pulls/3/commits") => commits(&["a2", "a1"]),
            t if t.contains("/pulls/4/commits") => commits(&["g1"]),
            t if t.contains("/pulls/10/commits") || t.contains("/pulls/11/commits") => commits(&["x1"]),
            t if t.contains("/pulls?") => "[]".into(),
            _ => return None,
        }));
        let c = Client::new(&url, "t", false);
        assert_eq!(look(&c, "feat/a", "a2"), into(3, "feat/org"));
        assert_eq!(look(&c, "feat/a", "a1"), into(3, "feat/org"), "behind the merged head");
        assert_eq!(look(&c, "feat/a", "late"), None, "pushed after the merge: the server calls it the head");
        assert_eq!(look(&c, "gone", "g1"), into(4, "main"), "the branch was deleted");
        assert_eq!(look(&c, "patch-1", "p1"), None, "a fork's branch");
        assert_eq!(look(&c, "closed", "c1"), None, "closed, not merged");
        assert_eq!(look(&c, "again", "a1"), None, "another one is open");
        assert_eq!(look(&c, "both", "x1"), into(10, "main"), "the default branch says more");
        assert_eq!(look(&c, "none", "n1"), None);
        assert_eq!(now(&c, "again", "a1"), Some((9, PullState::Open)));
        assert_eq!(now(&c, "closed", "c1"), Some((6, PullState::Closed)));
        assert_eq!((now(&c, "feat/a", "late"), now(&c, "patch-1", "p1"), now(&c, "none", "n1")), (None, None, None));
        assert!(!log.lock().unwrap().iter().any(|t| t.contains("git/refs")));
    }

    #[test]
    fn gitea_finds_the_pull_by_its_head_commit() {
        let (url, log) = serve(|t| Some(match t {
            "/api/v1/version" => r#"{"version":"1.27.3"}"#.into(),
            "/api/v1/repos/o/n/git/refs/pull" => r#"[{"ref":"refs/pull/3/head","object":{"sha":"a1"}},{"ref":"refs/pull/3/merge","object":{"sha":"zz"}},{"ref":"refs/pull/4/head","object":{"sha":"a1"}}]"#.into(),
            "/api/v1/repos/o/n/pulls/3" => pr(3, "closed", true, ("feat", "a1", 8), "dev", true),
            "/api/v1/repos/o/n/pulls/4" => pr(4, "closed", true, ("other", "a1", 8), "main", true),
            t if t.contains("/pulls/3/commits") => commits(&["a1", "a0"]),
            _ => return None,
        }));
        let c = Client::new(&url, "t", false);
        assert_eq!(look(&c, "feat", "a1"), into(3, "dev"), "#4 has the same commit but another branch");
        assert_eq!(look(&c, "feat", "zz"), None);
        assert_eq!(find_pull(&c, &repo(), "feat", "a0", &["a0", "a1"], Some("main")).unwrap().merged, into(3, "dev"), "behind the pushed tip");
        let log = log.lock().unwrap();
        assert!(!log.iter().any(|t| t.contains("/pulls?")), "never lists pull requests: {log:?}");
        assert_eq!(log.iter().filter(|t| t.contains("git/refs")).count(), 1, "one list serves the repository's worktrees");
    }

    #[test]
    fn a_forgejo_without_the_filter_is_asked_by_commit_from_then_on() {
        let (url, log) = serve(|t| Some(match t {
            "/api/v1/version" => r#"{"version":"7.0.0+gitea-1.21.0"}"#.into(),
            t if t.contains("/pulls?") => format!("[{}]", pr(99, "open", false, ("unrelated", "u", 8), "main", false)),
            "/api/v1/repos/o/n/git/refs/pull" => r#"[{"ref":"refs/pull/3/head","object":{"sha":"a1"}}]"#.into(),
            "/api/v1/repos/o/n/pulls/3" => pr(3, "closed", true, ("feat", "a1", 8), "dev", false),
            t if t.contains("/pulls/3/commits") => commits(&["a1"]),
            _ => return None,
        }));
        let c = Client::new(&url, "t", false);
        assert_eq!(look(&c, "feat", "a1"), into(3, "dev"));
        assert_eq!(look(&c, "feat", "a1"), into(3, "dev"));
        assert_eq!(log.lock().unwrap().iter().filter(|t| t.contains("/pulls?")).count(), 1);
    }

    #[test]
    fn github_asks_for_the_owners_branch() {
        let (url, log) = serve(|t| Some(match t {
            t if t.contains("head=o%3Afeat&") => r#"[{"number":3,"state":"closed","merged_at":"2026-01-01T00:00:00Z","head":{"label":"o:feat","ref":"feat","sha":"a2"},"base":{"label":"o:dev","ref":"dev","sha":"b"}}]"#.into(),
            t if t.contains("head=o%3Awip&") => r#"[{"number":8,"state":"open","draft":true,"merged_at":null,"head":{"label":"o:wip","ref":"wip","sha":"w1"},"base":{"label":"o:main","ref":"main","sha":"b"}}]"#.into(),
            t if t.contains("/pulls/3/commits") => commits(&["a1", "a2"]),
            "/api/v3/repos/o/n/pulls/7" => r#"{"number":7,"state":"closed","merged":true,"merged_at":"2026-01-01T00:00:00Z","head":{"label":"fork:x","ref":"x","sha":"f1"},"base":{"label":"o:main","ref":"main","sha":"b"}}"#.into(),
            _ => return None,
        }));
        let c = Client::new(&url, "t", true);
        assert_eq!(look(&c, "feat", "a2"), into(3, "dev"));
        assert!(!log.lock().unwrap().iter().any(|t| t.contains("commits")), "the head says it");
        assert_eq!(look(&c, "feat", "a1"), into(3, "dev"));
        assert_eq!(look(&c, "feat", "new"), None);
        assert_eq!(look(&c, "pr/7", "f1"), into(7, "main"), "a checked out pull request, from a fork");
        assert_eq!(look(&c, "pr/8", "f1"), None);
        assert_eq!(now(&c, "wip", "w1"), Some((8, PullState::Draft)));
    }

    #[test]
    fn a_failing_server_is_an_error_not_a_no() {
        let c = Client::new("http://127.0.0.1:1", "t", true);
        assert!(find_pull(&c, &repo(), "feat", "a", &["a"], None).is_err());
    }
}
