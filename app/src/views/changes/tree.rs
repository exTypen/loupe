//! The rows of Changes' file tree: folders first, natural name order, single-child folder chains in one row, a fold
//! set per section (`ui::files` draws them).
use std::collections::HashSet;

use loupe_core::file_tree::{self, TreeRow};

/// The rows to draw. `paths` in any order; `filter` (a case-insensitive substring, PR files) shows every folder open.
pub fn rows(paths: &[String], collapsed: &HashSet<String>, filter: &str) -> Vec<TreeRow> {
    let q = filter.trim().to_lowercase();
    let mut p: Vec<String> = if q.is_empty() { paths.to_vec() } else { paths.iter().filter(|p| p.to_lowercase().contains(&q)).cloned().collect() };
    file_tree::sort_paths(&mut p);
    let none = HashSet::new();
    file_tree::rows(&p, if q.is_empty() { collapsed } else { &none })
}

/// The name, cut in the middle when it doesn't fit.
pub fn name(path: &str) -> String { path.rsplit('/').next().unwrap_or(path).to_string() }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_and_folds() {
        let paths: Vec<String> = ["src/a/b/c.swift", "src/x.ts", "README.md", "f10", "f2"].iter().map(|s| s.to_string()).collect();
        let r = rows(&paths, &HashSet::new(), "");
        assert_eq!(r.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["src", "a/b", "c.swift", "x.ts", "f2", "f10", "README.md"]);
        let f = rows(&paths, &HashSet::from(["src".to_string()]), "X.T");
        assert_eq!(f.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["src", "x.ts"]); // filtering shows folders open
    }
}
