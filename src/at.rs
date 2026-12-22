//! The files the `@` menu offers when the engine has no file search of its own.
//!
//! A walk of the working folder can take minutes when a network drive is mounted in it, so it
//! runs on a thread and the menu shows what was found so far.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Most entries a walk collects.
const MAX: usize = 20_000;

/// How long a walk goes on; a folder that hangs may hold its thread longer.
const LIMIT: Duration = Duration::from_secs(10);

/// The entries under a folder, filled by a walk in the background.
pub(crate) struct Index {
    all: Arc<Mutex<Vec<String>>>,
    done: Arc<AtomicBool>,
}

impl Index {
    /// Starts to walk `root`.
    pub(crate) fn new(root: PathBuf) -> Index {
        let x = Index {
            all: Arc::default(),
            done: Arc::default(),
        };
        let (all, done) = (x.all.clone(), x.done.clone());
        std::thread::spawn(move || {
            walk(&root, &all);
            done.store(true, Ordering::Release);
        });
        x
    }

    /// Whether the walk is over.
    pub(crate) fn done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    /// How many entries were found so far.
    pub(crate) fn len(&self) -> usize {
        self.all
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Up to 12 entries that fuzzy-match `q`, best first.
    pub(crate) fn find(&self, q: &str) -> Vec<String> {
        rank(&self.all.lock().unwrap_or_else(PoisonError::into_inner), q)
    }
}

/// The drive `p` is on, to tell a folder mounted below the root from one of its own.
#[cfg(unix)]
fn drive(p: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    // lint-allow(swallowed-error): a folder whose drive is unknown is only walked later than the others
    std::fs::symlink_metadata(p).ok().map(|m| m.dev())
}

#[cfg(not(unix))]
fn drive(_p: &Path) -> Option<u64> {
    None
}

/// Collects the files and folders under `root` as relative paths, folders with a `/` at the
/// end: near ones first, and other drives mounted below `root` last, as they may be slow.
/// Hidden entries and build folders are skipped.
fn walk(root: &Path, all: &Mutex<Vec<String>>) {
    let end = Instant::now() + LIMIT;
    let home = drive(root);
    let mut near = VecDeque::from([root.to_path_buf()]);
    let mut far = VecDeque::new();
    let mut n = 0;
    while let Some(d) = near.pop_front().or_else(|| far.pop_front()) {
        if n >= MAX || Instant::now() >= end {
            return;
        }
        // lint-allow(swallowed-error): folders that cannot be read are skipped in the file picker
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        let mut found = vec![];
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "target" | "node_modules" | "dist" | "build" | "__pycache__"
                )
            {
                continue;
            }
            let p = e.path();
            let mut rel = p
                .strip_prefix(root)
                .map(|x| x.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                rel.push('/');
                if drive(&p) == home {
                    near.push_back(p);
                } else {
                    far.push_back(p);
                }
            }
            found.push(rel);
        }
        n += found.len();
        all.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .append(&mut found);
    }
}

fn rank(all: &[String], q: &str) -> Vec<String> {
    let ql = q.to_lowercase();
    let mut hits: Vec<(i64, &String)> = all
        .iter()
        .filter_map(|p| {
            let pl = p.to_lowercase();
            let mut it = pl.chars();
            if !ql.chars().all(|c| it.any(|x| x == c)) {
                return None;
            }
            let base = pl.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            let sc = if base.starts_with(&ql) {
                0
            } else if pl.contains(&ql) {
                1000
            } else {
                3000
            } + p.len() as i64;
            Some((sc, p))
        })
        .collect();
    hits.sort();
    hits.into_iter().take(12).map(|x| x.1.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_walk_skips_hidden_and_build_folders() {
        let d = crate::scratch::Scratch::new("at");
        for x in ["src/deep", "target", ".git"] {
            std::fs::create_dir_all(d.join(x)).unwrap();
        }
        for x in ["src/deep/feed.rs", "feed.md", "target/feed.o", ".git/feed"] {
            std::fs::write(d.join(x), "").unwrap();
        }
        let all = Mutex::default();
        walk(d.path(), &all);
        let all = all.into_inner().unwrap();
        assert_eq!(rank(&all, "feed"), ["feed.md", "src/deep/feed.rs"]);
        assert_eq!(rank(&all, "deep")[0], "src/deep/");
        assert!(rank(&all, "xyz").is_empty());
    }

    #[test]
    fn an_index_fills_in_the_background() {
        let d = crate::scratch::Scratch::new("at-bg");
        std::fs::write(d.join("a.txt"), "").unwrap();
        let x = Index::new(d.path().to_path_buf());
        let end = Instant::now() + Duration::from_secs(60);
        while !x.done() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(x.done());
        assert_eq!((x.len(), x.find("a")), (1, vec!["a.txt".to_string()]));
    }
}
