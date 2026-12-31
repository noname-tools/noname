//! A scratch folder for tests: new per call, removed on drop, so two tests (or two runs at
//! once) never meet on one path and a run that died leaves nothing a later run could trip over.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// An empty folder that lives as long as this value and is removed with it.
#[derive(Debug)]
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    /// Makes a new empty folder; `tag` only helps a human tell leftovers apart.
    pub(crate) fn new(tag: &str) -> Self {
        Self::under(&std::env::temp_dir(), tag)
    }

    /// Like [`Scratch::new`], inside the folder `base`.
    pub(crate) fn under(base: &Path, tag: &str) -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let p = base.join(format!("nn-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&p)
            .unwrap_or_else(|e| panic!("cannot create scratch dir {}: {e}", p.display()));
        Self(p)
    }

    /// The folder.
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// A path inside the folder (nothing is created).
    pub(crate) fn join(&self, rest: impl AsRef<Path>) -> PathBuf {
        self.0.join(rest)
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // lint-allow(drop-call-result): cleanup in drop has nowhere to report a failure
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
