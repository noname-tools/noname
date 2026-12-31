use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::*;
use crate::scratch::Scratch;

/// A working folder with its own home and snapshot folder.
struct Folder {
    scratch: Scratch,
    work: PathBuf,
}

impl Folder {
    fn new(tag: &str) -> Folder {
        let scratch = Scratch::new(tag);
        for d in ["work", "home", "cache"] {
            std::fs::create_dir_all(scratch.join(d)).expect("the temp folder is writable");
        }
        let work = real(&scratch.join("work"));
        Folder { scratch, work }
    }

    fn place(&self) -> Place {
        let mut p = Place::new(self.work.clone());
        p.base = self.scratch.join("cache").join("snapshots");
        p.home = self.scratch.join("home");
        p.config = None;
        p.limit = Duration::from_secs(60);
        p.max_files = 100;
        p.max_bytes = 1000;
        p
    }

    fn path(&self, f: &str) -> PathBuf {
        self.work.join(f)
    }

    fn write(&self, f: &str, text: &str) {
        let p = self.path(f);
        std::fs::create_dir_all(p.parent().expect("a file is in a folder")).expect("folder");
        std::fs::write(p, text).expect("file");
    }

    fn read(&self, f: &str) -> Option<String> {
        std::fs::read_to_string(self.path(f)).ok()
    }

    fn remove(&self, f: &str) {
        std::fs::remove_file(self.path(f)).expect("the file is there");
    }

    /// Runs the user's git in the folder, without the config of whoever runs the tests.
    fn git(&self, args: &[&str]) -> String {
        let mut c = clean(Path::new("git"));
        c.current_dir(&self.work)
            .env("HOME", self.scratch.join("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        for who in ["AUTHOR", "COMMITTER"] {
            c.env(format!("GIT_{who}_NAME"), "t")
                .env(format!("GIT_{who}_EMAIL"), "t@example.com");
        }
        let o = c.args(args).output().expect("git is installed");
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    fn open(&self) -> Shadow {
        self.open_with(&self.place())
    }

    fn open_with(&self, p: &Place) -> Shadow {
        Shadow::open(p, &budget()).expect("the folder takes snapshots")
    }

    fn take(&self) -> String {
        self.open().snapshot(&budget()).expect("a snapshot")
    }

    fn back(&self, id: &str) -> Restored {
        self.open().restore(id, &budget()).expect("restored")
    }
}

fn budget() -> Budget {
    Budget::new(Duration::from_secs(60))
}

/// Every file below `d` with its content.
fn everything(d: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut v = vec![];
    for e in std::fs::read_dir(d).expect("folder").flatten() {
        let p = e.path();
        if e.file_type().expect("kind").is_dir() {
            v.extend(everything(&p));
        } else {
            let data = std::fs::read(&p).unwrap_or_default();
            v.push((p, data));
        }
    }
    v.sort();
    v
}

#[test]
fn a_restore_brings_back_changed_and_deleted_files_and_removes_new_ones() {
    let f = Folder::new("snap-restore");
    f.write("changed.txt", "one");
    f.write("deleted/deep/file.txt", "two");
    f.write("same.txt", "three");
    f.write("spaced name ü.txt", "four");
    let id = f.take();
    let before = std::fs::metadata(f.path("same.txt"))
        .and_then(|m| m.modified())
        .expect("time");
    f.write("changed.txt", "other");
    f.remove("deleted/deep/file.txt");
    std::fs::remove_dir_all(f.path("deleted")).expect("folders");
    f.write("new/deeper/made.txt", "since");
    f.write("spaced name ü.txt", "other");
    assert_eq!(f.open().count(&id, &budget()), Ok(4));
    let r = f.back(&id);
    assert_eq!((r.changed, r.left), (4, 0));
    assert_eq!(f.read("changed.txt").as_deref(), Some("one"));
    assert_eq!(f.read("deleted/deep/file.txt").as_deref(), Some("two"));
    assert_eq!(f.read("spaced name ü.txt").as_deref(), Some("four"));
    assert!(!f.path("new").exists(), "folders made since go too");
    let after = std::fs::metadata(f.path("same.txt"))
        .and_then(|m| m.modified())
        .expect("time");
    assert_eq!(before, after, "a file that does not differ is not written");
    let r = f.back(&r.undo);
    assert_eq!(r.changed, 4);
    assert_eq!(f.read("changed.txt").as_deref(), Some("other"));
    assert_eq!(f.read("new/deeper/made.txt").as_deref(), Some("since"));
    assert_eq!(f.read("deleted/deep/file.txt"), None);
    let r = f.back(&id);
    assert_eq!(r.changed, 4, "the same snapshot works a second time");
    assert_eq!(f.back(&id).changed, 0);
}

#[test]
fn the_users_repository_is_left_alone() {
    let f = Folder::new("snap-repo");
    f.git(&["init", "-q"]);
    f.write("a.txt", "one");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "first"]);
    f.write("a.txt", "staged");
    f.git(&["add", "a.txt"]);
    f.write("a.txt", "unstaged");
    let dot_git = everything(&f.path(".git"));
    let id = f.take();
    f.write("a.txt", "the agent");
    f.write("b.txt", "the agent");
    f.back(&id);
    assert_eq!(f.read("a.txt").as_deref(), Some("unstaged"));
    assert_eq!(f.read("b.txt"), None);
    assert_eq!(everything(&f.path(".git")), dot_git);
}

#[test]
fn ignored_files_are_never_touched() {
    let f = Folder::new("snap-ignored");
    f.git(&["init", "-q"]);
    f.write(".gitignore", "*.log\nbuild/\n");
    f.write(".git/info/exclude", "local.txt\n");
    std::fs::create_dir_all(f.scratch.join("home/.config/git")).expect("folder");
    std::fs::write(f.scratch.join("home/.config/git/ignore"), "*.swp\n").expect("excludes");
    for x in ["a.log", "build/out", "local.txt", "x.swp", "logs/b.log"] {
        f.write(x, "old");
    }
    f.write("kept.txt", "old");
    let id = f.take();
    for x in ["a.log", "build/out", "local.txt", "x.swp"] {
        f.write(x, "new");
    }
    f.write("build/new", "new");
    f.write("kept.txt", "new");
    f.write("logs/made.txt", "a new file beside ignored ones");
    let r = f.back(&id);
    assert_eq!(r.changed, 2, "kept.txt and logs/made.txt");
    for x in ["a.log", "build/out", "local.txt", "x.swp", "build/new"] {
        assert_eq!(f.read(x).as_deref(), Some("new"), "{x}");
    }
    assert_eq!(f.read("logs/b.log").as_deref(), Some("old"));
    assert_eq!(f.read("logs/made.txt"), None);
}

#[test]
fn the_global_excludes_of_the_users_config_count() {
    let f = Folder::new("snap-excludes");
    let list = f.scratch.join("home/my-excludes");
    std::fs::write(&list, "secret\n").expect("excludes");
    let config = format!(
        "[core]\n\texcludesFile = {}\n\tautocrlf = true\n\thooksPath = /nowhere\n",
        list.to_string_lossy().replace('\\', "/")
    );
    std::fs::write(f.scratch.join("home/.gitconfig"), config).expect("config");
    f.write("secret", "old");
    f.write("dos.txt", "a\r\nb\r\n");
    f.write("unix.txt", "a\nb\n");
    f.write(".gitattributes", "* text=auto eol=crlf\n");
    let id = f.take();
    f.write("secret", "new");
    f.write("dos.txt", "x");
    f.write("unix.txt", "x");
    f.back(&id);
    assert_eq!(f.read("secret").as_deref(), Some("new"));
    assert_eq!(f.read("dos.txt").as_deref(), Some("a\r\nb\r\n"));
    assert_eq!(f.read("unix.txt").as_deref(), Some("a\nb\n"));
}

#[test]
fn a_file_that_was_ignored_is_not_removed_when_it_no_longer_is() {
    let f = Folder::new("snap-unignored");
    f.write(".gitignore", ".env\n");
    f.write(".env", "secret");
    let id = f.take();
    f.write(".gitignore", "");
    let r = f.back(&id);
    assert_eq!(f.read(".env").as_deref(), Some("secret"));
    assert_eq!(f.read(".gitignore").as_deref(), Some(".env\n"));
    assert_eq!((r.changed, r.left), (1, 1));
}

#[test]
fn files_over_the_size_limit_are_left_alone() {
    let f = Folder::new("snap-big");
    let big = "x".repeat(2000);
    f.write("big", &big);
    f.write("shrinks", &big);
    f.write("grows", "small");
    let id = f.take();
    f.write("big", &"y".repeat(2000));
    f.write("shrinks", "tiny");
    f.write("grows", &big);
    f.write("made-big", &big);
    let r = f.back(&id);
    assert_eq!(r.changed, 0);
    assert_eq!(f.read("big"), Some("y".repeat(2000)));
    assert_eq!(f.read("shrinks").as_deref(), Some("tiny"));
    assert_eq!(f.read("grows"), Some(big.clone()));
    assert_eq!(f.read("made-big"), Some(big));
}

#[test]
fn nested_repositories_stay_untouched() {
    let f = Folder::new("snap-nested");
    f.write("sub/inner.txt", "old");
    std::fs::create_dir_all(f.path("sub/.git")).expect("folder");
    f.git(&["init", "-q", "sub"]);
    f.write("top.txt", "old");
    let id = f.take();
    f.write("sub/inner.txt", "new");
    f.write("sub/made.txt", "new");
    f.write("top.txt", "new");
    std::fs::remove_dir_all(f.path("sub/.git")).expect("the repository goes");
    let r = f.back(&id);
    assert_eq!(r.changed, 1);
    assert_eq!(f.read("sub/inner.txt").as_deref(), Some("new"));
    assert_eq!(f.read("sub/made.txt").as_deref(), Some("new"));
    assert_eq!(f.read("top.txt").as_deref(), Some("old"));
}

#[test]
fn a_subfolder_of_a_repository_is_all_that_a_restore_touches() {
    let f = Folder::new("snap-sub");
    f.git(&["init", "-q"]);
    f.write(".gitignore", "*.tmp\n");
    f.write("part/a.txt", "old");
    f.write("part/x.tmp", "old");
    f.write("outside.txt", "old");
    let mut p = f.place();
    p.cwd = f.path("part");
    let id = f.open_with(&p).snapshot(&budget()).expect("a snapshot");
    f.write("part/a.txt", "new");
    f.write("part/x.tmp", "new");
    f.write("outside.txt", "new");
    let r = f.open_with(&p).restore(&id, &budget()).expect("restored");
    assert_eq!(r.changed, 1);
    assert_eq!(f.read("part/a.txt").as_deref(), Some("old"));
    assert_eq!(f.read("part/x.tmp").as_deref(), Some("new"));
    assert_eq!(f.read("outside.txt").as_deref(), Some("new"));
}

#[cfg(unix)]
#[test]
fn modes_and_links_come_back_and_nothing_outside_is_written() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let mode = |p: PathBuf| {
        std::fs::symlink_metadata(p)
            .expect("there")
            .permissions()
            .mode()
            & 0o777
    };
    let chmod = |p: PathBuf, m| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).expect("chmod");
    };
    let f = Folder::new("snap-links");
    let outside = f.scratch.join("outside");
    std::fs::create_dir_all(&outside).expect("folder");
    std::fs::write(outside.join("a.txt"), "outside").expect("file");
    f.write("run.sh", "old");
    chmod(f.path("run.sh"), 0o750);
    f.write("key", "old");
    chmod(f.path("key"), 0o600);
    f.write("gone-key", "old");
    chmod(f.path("gone-key"), 0o600);
    f.write("dir/a.txt", "inside");
    symlink("run.sh", f.path("link")).expect("link");
    symlink(&outside, f.path("away")).expect("link");
    let id = f.take();
    f.write("run.sh", "new");
    chmod(f.path("run.sh"), 0o640);
    f.write("key", "new");
    f.remove("gone-key");
    f.remove("link");
    f.write("link", "a file now");
    f.remove("dir/a.txt");
    std::fs::remove_dir(f.path("dir")).expect("empty");
    symlink(&outside, f.path("dir")).expect("link");
    let r = f.back(&id);
    assert_eq!(r.left, 0);
    assert_eq!(f.read("run.sh").as_deref(), Some("old"));
    assert_eq!(mode(f.path("run.sh")), 0o750);
    assert_eq!(f.read("key").as_deref(), Some("old"));
    assert_eq!(mode(f.path("key")), 0o600);
    assert_eq!(mode(f.path("gone-key")), 0o600);
    assert_eq!(
        std::fs::read_link(f.path("link")).expect("a link again"),
        Path::new("run.sh")
    );
    assert!(
        std::fs::symlink_metadata(f.path("dir"))
            .expect("there")
            .is_dir()
    );
    assert_eq!(f.read("dir/a.txt").as_deref(), Some("inside"));
    assert_eq!(
        everything(&outside),
        [(outside.join("a.txt"), b"outside".to_vec())]
    );
}

#[cfg(unix)]
#[test]
fn a_restore_that_cannot_finish_changes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let f = Folder::new("snap-rollback");
    f.write("a.txt", "old a");
    f.write("locked/b.txt", "old b");
    let id = f.take();
    f.write("a.txt", "new a");
    f.write("locked/b.txt", "new b");
    f.write("made.txt", "new");
    let shut = |m| {
        std::fs::set_permissions(f.path("locked"), std::fs::Permissions::from_mode(m))
            .expect("chmod");
    };
    shut(0o500);
    // whoever may write anyway, such as root, cannot make this fail
    let writable = std::fs::write(f.path("locked/probe"), "").is_ok();
    let r = f.open().restore(&id, &budget());
    shut(0o700);
    let (a, b, made) = (f.read("a.txt"), f.read("locked/b.txt"), f.read("made.txt"));
    if writable {
        assert!(r.is_ok() && made.is_none(), "{r:?}");
    } else {
        let why = r.expect_err("a folder that cannot be written to").why();
        assert!(why.contains("no permission"), "{why}");
        assert_eq!(a.as_deref(), Some("new a"));
        assert_eq!(b.as_deref(), Some("new b"));
        assert_eq!(made.as_deref(), Some("new"));
    }
}

#[test]
fn folders_that_get_no_snapshots_say_why() {
    let f = Folder::new("snap-refused");
    let open = |p: &Place| Shadow::open(p, &budget()).map(|_| ());
    let mut p = f.place();
    p.home = f.work.clone();
    assert_eq!(open(&p), Err(Fail::Folder));
    p.home = f.work.join("me");
    assert_eq!(open(&p), Err(Fail::Folder));
    let mut p = f.place();
    p.cwd = f.work.ancestors().last().expect("a root").to_path_buf();
    assert_eq!(open(&p), Err(Fail::Folder));
    let mut p = f.place();
    p.git = None;
    assert_eq!(open(&p), Err(Fail::NoGit));
    p.git = Some(f.scratch.join("no-git-here"));
    assert_eq!(open(&p), Err(Fail::NoGit));
    let mut p = f.place();
    p.max_files = 2;
    f.write("1", "");
    f.write("2", "");
    let s = f.open_with(&p);
    assert!(s.snapshot(&budget()).is_ok());
    f.write("3", "");
    assert_eq!(s.snapshot(&budget()), Err(Fail::TooMany(2)));
    assert_eq!(
        f.open().snapshot(&Budget::new(Duration::ZERO)),
        Err(Fail::Slow)
    );
}

#[cfg(unix)]
#[test]
fn a_git_that_hangs_is_stopped() {
    let f = Folder::new("snap-hang");
    let fake = f.scratch.join("git");
    let made = std::process::Command::new("sh")
        .args([
            "-c",
            "printf '#!/bin/sh\\nexec sleep 60\\n' >\"$0\" && chmod +x \"$0\"",
        ])
        .arg(&fake)
        .status()
        .expect("a shell");
    assert!(made.success());
    let mut p = f.place();
    p.git = Some(fake);
    let t = Instant::now();
    let r = Shadow::open(&p, &Budget::new(Duration::from_millis(300))).map(|_| ());
    assert_eq!(r, Err(Fail::Slow));
    assert!(t.elapsed() < Duration::from_secs(30));
}

#[test]
fn old_snapshots_and_unused_folders_are_removed() {
    let f = Folder::new("snap-prune");
    f.write("a", "1");
    let id = f.take();
    let s = f.open();
    let tree = f.scratch.join("cache/snapshots");
    let unused = tree.join("unused");
    std::fs::create_dir_all(&unused).expect("folder");
    let old = std::time::SystemTime::now() - Duration::from_secs(8 * 24 * 3600);
    let age = |p: PathBuf| {
        std::fs::File::create(&p)
            .and_then(|f| f.set_modified(old))
            .expect("an old file");
    };
    age(unused.join("noname-snapshots"));
    let dir = f.place().dir();
    let aged = "000000000001-1-0";
    let git = |args: &[&str]| {
        let dir = format!("--git-dir={}", dir.display());
        let mut a = vec![dir.as_str()];
        a.extend_from_slice(args);
        f.git(&a)
    };
    git(&[
        "update-ref",
        &format!("refs/snaps/{aged}"),
        &format!("refs/snaps/{id}"),
    ]);
    std::fs::write(dir.join("snaps").join(aged), "").expect("notes");
    s.prune().expect("cleaned up");
    let refs = git(&["for-each-ref", "--format=%(refname)"]);
    assert_eq!(refs.trim(), format!("refs/snaps/{id}"));
    assert!(!dir.join("snaps").join(aged).exists());
    assert!(!unused.exists() && dir.exists());
    assert!(dir.join("gc-stamp").exists());
    assert_eq!(f.open().restore(aged, &budget()).err(), Some(Fail::Gone));
}

#[cfg(unix)]
#[test]
fn the_shadow_repository_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let f = Folder::new("snap-private");
    f.take();
    for d in [f.place().base, f.place().dir()] {
        let m = std::fs::metadata(&d).expect("there").permissions().mode();
        assert_eq!(m & 0o777, 0o700, "{}", d.display());
    }
}

#[test]
fn a_missing_index_object_does_not_stop_later_snapshots() {
    let f = Folder::new("snap-heal");
    f.write("a", "1");
    f.take();
    std::fs::remove_dir_all(f.place().dir().join("objects")).expect("objects");
    std::fs::create_dir_all(f.place().dir().join("objects")).expect("objects");
    let id = f.take();
    f.write("a", "2");
    assert_eq!(f.back(&id).changed, 1);
}
