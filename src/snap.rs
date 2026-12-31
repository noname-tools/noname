//! Snapshots of the working folder for every engine but Claude, which keeps its own.

mod git;
mod shadow;

use std::path::Path;

use sha2::{Digest, Sha256};

pub(crate) use git::{Budget, clean, run};
pub(crate) use shadow::{
    Place, Restored, Shadow, copy_keeping_time, fields, os_path, real, too_high,
};

/// Why the files cannot be kept or brought back.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Fail {
    /// git is not installed.
    NoGit,
    /// The working folder is the home folder, above it, or the root.
    Folder,
    /// The folder holds more files than this.
    TooMany(usize),
    /// The snapshot did not finish in time.
    Slow,
    /// The snapshot was removed.
    Gone,
    /// Anything else, in words.
    Other(String),
}

impl Fail {
    /// A failure with the file `p`: `what` could not be done with it.
    pub(crate) fn io(what: &str, p: &Path, e: &std::io::Error) -> Fail {
        Fail::Other(format!(
            "cannot {what} {}: {}",
            crate::shown_path(&p.to_string_lossy()),
            crate::sys::why(e)
        ))
    }

    /// What went wrong.
    pub(crate) fn why(&self) -> String {
        match self {
            Fail::NoGit => "git is not installed".into(),
            Fail::Folder => "this is your home folder or above it".into(),
            Fail::TooMany(n) => format!("this folder holds more than {n} files"),
            Fail::Slow => "the snapshot took too long".into(),
            Fail::Gone => "the snapshot is gone, they are kept for 7 days".into(),
            Fail::Other(m) => m.clone(),
        }
    }

    /// What the user can do about it.
    fn todo(&self) -> &'static str {
        match self {
            Fail::NoGit => "install git and restart noname",
            Fail::Folder => "start noname in a project folder",
            Fail::TooMany(_) | Fail::Slow => "add big folders to .gitignore and restart noname",
            Fail::Gone | Fail::Other(_) => "use git to get the files back",
        }
    }
}

/// The first bytes of the SHA-256 of `b` in hex.
pub(crate) fn hash(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .take(12)
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests;
