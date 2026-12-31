//! Where a path leads and whether the pattern of a `Read` or `Edit` rule names it, with Claude Code's
//! gitignore style patterns.

use std::path::{Component, Path, PathBuf};

use crate::engine::native::tools::real;

/// How this system compares paths.
#[derive(Clone, Copy, Debug)]
pub(super) struct Os {
    /// Whether it is Windows, with drives and `\`.
    pub(super) windows: bool,
    /// Whether its file names ignore case, as on Windows and macOS.
    pub(super) fold: bool,
}

impl Os {
    pub(super) fn here() -> Os {
        Os {
            windows: cfg!(windows),
            fold: cfg!(windows) || cfg!(target_os = "macos"),
        }
    }
}

/// The folders paths and patterns start from.
#[derive(Clone, Debug)]
pub(super) struct Dirs {
    /// The working folder.
    pub(super) cwd: PathBuf,
    /// The home folder.
    pub(super) home: PathBuf,
    /// noname's config folder.
    pub(super) cfg: PathBuf,
    /// The extra folders the rules add.
    pub(super) extra: Vec<PathBuf>,
}

/// Where a path may lead.
#[derive(Clone, Debug)]
pub(super) struct Spot {
    /// As written, made absolute, with `.` and `..` taken out by their text.
    lexical: PathBuf,
    /// Where the file system says it is, `None` when that cannot be told.
    real: Option<PathBuf>,
    /// Other places the text or a link may lead to, which only deny and ask rules look at.
    others: Vec<PathBuf>,
}

/// `p` with a leading `~` replaced by the home folder `home`.
fn untilde(p: &str, home: &Path) -> PathBuf {
    match p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        Some(r) => home.join(r),
        None if p == "~" => home.to_path_buf(),
        None => PathBuf::from(p),
    }
}

fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// Where `p` leads through its links, also a link to something that is not there yet.
fn follow(p: &Path, hops: usize) -> PathBuf {
    let mut out = PathBuf::new();
    let mut parts = p.components();
    while let Some(c) = parts.next() {
        match c {
            Component::ParentDir => {
                out.pop();
                continue;
            }
            Component::CurDir => continue,
            c => out.push(c),
        }
        if hops > 0
            && let Ok(to) = std::fs::read_link(&out)
        {
            out.pop();
            let at = out.join(to).join(parts.as_path());
            return follow(&at, hops - 1);
        }
    }
    out
}

impl Spot {
    /// The path `p` as a tool or command in the folder `base` means it.
    pub(super) fn new(base: &Path, home: &Path, p: &str) -> Spot {
        let raw = base.join(untilde(p, home));
        Spot {
            lexical: lexical(&raw),
            real: real(&raw).map(crate::sys::unverbatim),
            others: vec![follow(&raw, 40)],
        }
    }

    /// Where it is, for rules that noname writes.
    pub(super) fn place(&self) -> &Path {
        self.real.as_deref().unwrap_or(&self.lexical)
    }

    /// Every place it may be.
    fn all(&self) -> impl Iterator<Item = &Path> {
        self.real
            .iter()
            .chain(std::iter::once(&self.lexical))
            .chain(&self.others)
            .map(PathBuf::as_path)
    }

    pub(super) fn is_dir(&self) -> bool {
        self.real.as_deref().is_some_and(Path::is_dir)
    }

    /// Whether it is in the working folder or one of the extra folders.
    pub(super) fn inside(&self, d: &Dirs) -> bool {
        let Some(f) = &self.real else { return false };
        std::iter::once(&d.cwd)
            .chain(&d.extra)
            .filter_map(|r| real(r))
            .any(|r| f.starts_with(crate::sys::unverbatim(r)))
    }

    /// Whether a change there reaches beyond the files of a project: `.git` and noname's config
    /// folder.
    pub(super) fn guarded(&self, d: &Dirs, os: Os) -> bool {
        self.real.is_none() || self.in_git(os) || self.in_cfg(d, os)
    }

    pub(super) fn in_git(&self, os: Os) -> bool {
        self.all().any(|p| {
            p.components().any(|c| {
                let c = c.as_os_str().to_string_lossy();
                let c = if os.windows {
                    c.trim_end_matches(['.', ' '])
                } else {
                    &c
                };
                c.eq_ignore_ascii_case(".git")
            })
        })
    }

    pub(super) fn in_cfg(&self, d: &Dirs, os: Os) -> bool {
        let roots = [Some(lexical(&d.cfg)), real(&d.cfg)];
        roots.into_iter().flatten().any(|r| {
            let r = posix(&r, os);
            self.all().any(|p| under(&posix(p, os), &r).is_some())
        })
    }

    pub(super) fn secret(&self) -> bool {
        self.all().any(|p| {
            p.file_name().is_some_and(|n| {
                let n = n.to_string_lossy().to_ascii_lowercase();
                (n == ".env" || n.starts_with(".env."))
                    && !matches!(n.as_str(), ".env.example" | ".env.sample" | ".env.template")
            })
        })
    }
}

/// `p` as patterns see it: with `/` between its parts, a Windows drive `C:` as `/c`, and folded to
/// lower case where the system ignores case.
pub(super) fn posix(p: &Path, os: Os) -> String {
    let mut s = p.to_string_lossy().into_owned();
    if os.windows {
        s = s.replace('\\', "/");
        if let Some(r) = s.strip_prefix("//?/") {
            s = match r.strip_prefix("UNC/") {
                Some(share) => format!("//{share}"),
                None => r.to_string(),
            };
        }
        let b = s.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            s = format!(
                "/{}{}",
                char::from(b[0].to_ascii_lowercase()),
                s.get(2..).unwrap_or("")
            );
        }
        s = s
            .split('/')
            .map(|part| {
                let part = part.split_once(':').map_or(part, |(name, _)| name);
                match part.trim_end_matches(['.', ' ']) {
                    "" => part,
                    t => t,
                }
            })
            .collect::<Vec<_>>()
            .join("/");
    }
    if os.fold {
        s = s.to_lowercase();
    }
    s
}

/// What of the path `p` lies below the folder `root`, both as [`posix`] writes them.
fn under<'a>(p: &'a str, root: &str) -> Option<&'a str> {
    let r = p.strip_prefix(root.trim_end_matches('/'))?;
    if r.is_empty() {
        Some(r)
    } else {
        r.strip_prefix('/')
    }
}

/// Whether the path part `s` matches `p`: `*` any text, `?` one character, `[…]` one of these.
fn part(p: &[char], s: &[char]) -> bool {
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < s.len() {
        let step = match p.get(i) {
            Some('*') => {
                star = Some((i + 1, j));
                i += 1;
                continue;
            }
            Some('?') => Some(i + 1),
            Some('[') => match class(&p[i..], s[j]) {
                Some((hit, len)) => hit.then_some(i + len),
                None => (s[j] == '[').then_some(i + 1),
            },
            Some(c) => (*c == s[j]).then_some(i + 1),
            None => None,
        };
        match (step, star) {
            (Some(n), _) => (i, j) = (n, j + 1),
            (None, Some((after, at))) => {
                (i, j) = (after, at + 1);
                star = Some((after, at + 1));
            }
            (None, None) => return false,
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// Whether `c` is in the class `[…]` that `p` starts with, and how long that class is.
fn class(p: &[char], c: char) -> Option<(bool, usize)> {
    let not = matches!(p.get(1), Some('!' | '^'));
    let from = 1 + usize::from(not);
    let end = from + 1 + p.get(from + 1..)?.iter().position(|x| *x == ']')?;
    let set = &p[from..end];
    let mut hit = false;
    let mut i = 0;
    while i < set.len() {
        if set.get(i + 1) == Some(&'-') && i + 2 < set.len() {
            hit |= (set[i]..=set[i + 2]).contains(&c);
            i += 3;
        } else {
            hit |= set[i] == c;
            i += 1;
        }
    }
    Some((hit != not, end + 1))
}

/// A folder a pattern starts in, with the parts that have to follow.
#[derive(Debug)]
struct Anchor {
    base: String,
    parts: Vec<Vec<char>>,
}

/// What a path is matched as.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Entry {
    File,
    Folder,
}

/// The path pattern of one rule, ready to compare.
#[derive(Debug)]
pub(super) struct Pattern {
    anchors: Vec<Anchor>,
    /// Whether it ends with `/` and so names folders only.
    folder: bool,
}

/// How a rule's list reads its pattern.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Reach {
    /// Allow: as narrow as written.
    Narrow,
    /// Deny and ask: `name/**` counts at any depth, and so does the real place of a linked folder.
    Wide,
}

fn entry(spot: &Spot) -> Entry {
    if spot.is_dir() {
        Entry::Folder
    } else {
        Entry::File
    }
}

fn wild(part: &str) -> bool {
    part.contains(['*', '?', '['])
}

/// The folder `p` as written and, when a link leads elsewhere, where it really is.
fn both(p: &Path, os: Os) -> Vec<String> {
    let mut v = vec![posix(p, os)];
    if let Some(r) = real(p).map(|r| posix(&crate::sys::unverbatim(r), os))
        && r != v[0]
    {
        v.push(r);
    }
    v
}

fn anchor(base: &str, parts: &[&str], os: Os) -> Anchor {
    let chars = |p: &&str| {
        if os.fold {
            p.to_lowercase().chars().collect()
        } else {
            p.chars().collect()
        }
    };
    Anchor {
        base: base.to_string(),
        parts: parts.iter().map(chars).collect(),
    }
}

impl Pattern {
    /// The pattern `spec` of a rule from a settings file whose `/` means the folder `root`.
    pub(super) fn new(spec: &str, root: &Path, d: &Dirs, os: Os, reach: Reach) -> Pattern {
        let mut spec = spec.to_string();
        if os.windows {
            spec = spec.replace('\\', "/");
            let drive = spec.strip_prefix("//").unwrap_or(&spec);
            let b = drive.as_bytes();
            if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
                spec = format!("//{}{}", char::from(b[0]), drive.get(2..).unwrap_or(""));
            }
        }
        let mut relative = false;
        let (mut bases, rest) = if let Some(r) = spec.strip_prefix("//") {
            (vec![String::from("/")], r)
        } else if spec == "~" {
            (both(&d.home, os), "**")
        } else if let Some(r) = spec.strip_prefix("~/") {
            (both(&d.home, os), r)
        } else if let Some(r) = spec.strip_prefix('/') {
            (both(root, os), r)
        } else if let Some(r) = spec.strip_prefix("./") {
            (both(&d.cwd, os), r)
        } else {
            relative = true;
            (both(&d.cwd, os), spec.as_str())
        };
        let folder = rest.ends_with('/');
        let mut parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
        let one_dir = matches!(parts.as_slice(), [dir, "**"] if !wild(dir));
        let floating = relative && (parts.len() == 1 || (one_dir && reach == Reach::Wide));
        if floating {
            if parts.first() != Some(&"**") {
                parts.insert(0, "**");
            }
            bases.extend(d.extra.iter().flat_map(|e| both(e, os)));
        }
        let mut anchors: Vec<Anchor> = bases.iter().map(|b| anchor(b, &parts, os)).collect();
        let no_drive = parts.first().is_some_and(|p| p.len() > 1 && !wild(p));
        if reach == Reach::Wide && os.windows && spec.starts_with("//") && no_drive {
            let on_any: Vec<&str> = std::iter::once("?").chain(parts.iter().copied()).collect();
            anchors.push(anchor("/", &on_any, os));
        }
        if reach == Reach::Wide && !relative && !os.windows {
            let named = parts
                .iter()
                .take_while(|p| !wild(p))
                .count()
                .min(parts.len().saturating_sub(1));
            for b in &bases {
                let at = parts[..named]
                    .iter()
                    .fold(PathBuf::from(b), |p, x| p.join(x));
                if let Some(r) = real(&at)
                    && r != at
                {
                    anchors.push(anchor(&posix(&r, os), &parts[named..], os));
                }
            }
        }
        Pattern { anchors, folder }
    }

    /// Whether it names the path `p`, written as [`posix`] does, or a folder `p` is in.
    fn names(&self, p: &str, entry: Entry) -> bool {
        self.anchors.iter().any(|a| {
            let Some(rest) = under(p, &a.base) else {
                return false;
            };
            let s: Vec<Vec<char>> = rest
                .split('/')
                .filter(|x| !x.is_empty())
                .map(|x| x.chars().collect())
                .collect();
            reaches(&a.parts, &s, self.folder && entry == Entry::File)
        })
    }

    /// Whether an allow rule with this pattern covers `spot`: the path as written and the one it
    /// leads to both have to match.
    pub(super) fn covers(&self, spot: &Spot, os: Os) -> bool {
        let Some(real) = &spot.real else {
            return false;
        };
        let entry = entry(spot);
        [&spot.lexical, real].into_iter().all(|p| {
            let p = posix(p, os);
            self.names(&p, entry)
                || (entry == Entry::Folder
                    && self.names(&format!("{p}/\u{1}"), Entry::File)
                    && self.names(&format!("{p}/\u{1}/\u{1}"), Entry::File))
        })
    }

    /// Whether a deny or ask rule with this pattern names `spot`, by any of the places it may be.
    pub(super) fn hits(&self, spot: &Spot, os: Os) -> bool {
        let entry = entry(spot);
        spot.all().any(|p| {
            let p = posix(p, os);
            self.names(&p, entry)
                || (entry == Entry::Folder && self.names(&format!("{p}/\u{1}"), Entry::File))
        })
    }

    /// Whether the text of the pattern itself leads into noname's config folder, so that a rule with it
    /// was written for that folder.
    pub(super) fn aims_at(&self, folder: &Path, os: Os) -> bool {
        let roots = both(folder, os);
        self.anchors.iter().any(|a| {
            let named: Vec<String> = a
                .parts
                .iter()
                .map(|p| p.iter().collect::<String>())
                .take_while(|p| !wild(p))
                .collect();
            let at = format!("{}/{}", a.base.trim_end_matches('/'), named.join("/"));
            roots.iter().any(|r| under(&at, r).is_some())
        })
    }
}

/// Whether the parts `p` match `s` from its start, up to its end or to a folder on the way. With
/// `inner` only a folder on the way counts.
fn reaches(p: &[Vec<char>], s: &[Vec<char>], inner: bool) -> bool {
    let mut at = vec![false; s.len() + 1];
    at[0] = true;
    for (i, x) in p.iter().enumerate() {
        let mut next = vec![false; s.len() + 1];
        if x.as_slice() == ['*', '*'] {
            let least = usize::from(i + 1 == p.len());
            let mut seen = false;
            for j in 0..=s.len() {
                if j >= least {
                    seen |= at[j - least];
                }
                next[j] = seen;
            }
        } else {
            for j in 0..s.len() {
                next[j + 1] = at[j] && part(x, &s[j]);
            }
        }
        at = next;
    }
    let end = if inner { s.len() } else { s.len() + 1 };
    !p.is_empty() && at.iter().take(end).skip(1).any(|x| *x)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::scratch::Scratch;

    /// Paths as this host writes them, telling upper from lower case.
    const LINUX: Os = Os {
        windows: cfg!(windows),
        fold: false,
    };
    /// Paths as this host writes them, ignoring case.
    const MAC: Os = Os {
        windows: cfg!(windows),
        fold: true,
    };
    const WINDOWS: Os = Os {
        windows: true,
        fold: true,
    };

    /// The drive the made up folders are on.
    const DRIVE: &str = if cfg!(windows) { "C:" } else { "" };

    fn at(path: &str) -> PathBuf {
        format!("{DRIVE}{path}").into()
    }

    /// The pattern that starts at the root of the file system and goes on with `rest`.
    fn absolute(rest: &str) -> String {
        if cfg!(windows) {
            format!("//c/{rest}")
        } else {
            format!("//{rest}")
        }
    }

    fn dirs() -> Dirs {
        Dirs {
            cwd: at("/nowhere/project"),
            home: at("/nowhere/home"),
            cfg: at("/nowhere/home/.config/noname"),
            extra: vec![at("/nowhere/extra")],
        }
    }

    fn pattern(spec: &str, reach: Reach, os: Os) -> Pattern {
        Pattern::new(spec, &at("/nowhere/root"), &dirs(), os, reach)
    }

    fn covers(spec: &str, path: &str, os: Os) -> bool {
        let d = dirs();
        pattern(spec, Reach::Narrow, os).covers(&Spot::new(&d.cwd, &d.home, path), os)
    }

    fn hits(spec: &str, path: &str, os: Os) -> bool {
        let d = dirs();
        pattern(spec, Reach::Wide, os).hits(&Spot::new(&d.cwd, &d.home, path), os)
    }

    #[test]
    fn the_start_of_a_pattern_says_where_it_looks() {
        let hosts = absolute("etc/hosts");
        for (spec, path) in [
            (hosts.as_str(), "/etc/hosts"),
            ("~/notes/**", "~/notes/a/b"),
            ("~/notes/**", "/nowhere/home/notes/a"),
            ("/src/**", "/nowhere/root/src/a"),
            ("./.env", ".env"),
            ("src/*.rs", "src/a.rs"),
            ("src/*", "src/deep/a.rs"),
            ("src", "src/deep/a.rs"),
            ("a/**/b", "a/b"),
            ("a/**/b", "a/x/y/b"),
            ("*.pem", "x/y/key.pem"),
            (".env", "deep/down/.env"),
            (".env", "/nowhere/extra/sub/.env"),
            ("**/secret", "x/secret"),
            ("docs/", "docs/a"),
            ("key.?", "key.a"),
            ("key.[ab]", "key.b"),
            ("key.[!ab]", "key.c"),
            ("key.[a-c]", "key.b"),
            ("x/[slug", "x/[slug"),
            ("Finance (2024)/**", "Finance (2024)/q1"),
        ] {
            assert!(covers(spec, path, LINUX), "{spec} should cover {path}");
            assert!(hits(spec, path, LINUX), "{spec} should hit {path}");
        }
    }

    #[test]
    fn a_pattern_names_nothing_else() {
        let hosts = absolute("etc/hosts");
        for (spec, path) in [
            (hosts.as_str(), "/etc/hosts2"),
            ("~/notes/**", "~/notes"),
            ("~/notes/**", "~/notes2/a"),
            ("/src/**", "src/a"),
            ("/etc/passwd", "/etc/passwd"),
            ("./.env", "sub/.env"),
            ("src/*.rs", "src/a/b.rs"),
            ("src/*.rs", "x/src/a.rs"),
            (".env", "/elsewhere/.env"),
            (".env", "a.env"),
            ("*.pem", "key.pemx"),
            ("docs/", "docs"),
            ("key.?", "key.ab"),
            ("src/**", "src/../secret"),
            ("src/**", "srcx/a"),
            ("x/*", "x"),
            ("a/b/**", "a"),
        ] {
            assert!(!covers(spec, path, LINUX), "{spec} must not cover {path}");
            assert!(!hits(spec, path, LINUX), "{spec} must not hit {path}");
        }
    }

    #[test]
    fn one_folder_with_two_stars_counts_deeper_only_for_deny_and_ask() {
        assert!(covers("src/**", "src/app.ts", LINUX));
        assert!(!covers("src/**", "vendor/pkg/src/lib.js", LINUX));
        assert!(hits("src/**", "vendor/pkg/src/lib.js", LINUX));
        for spec in ["/src/**", "./src/**", "src/a/**"] {
            assert!(!hits(spec, "vendor/pkg/src/a/lib.js", LINUX), "{spec}");
        }
        assert!(covers("**/src/**", "vendor/pkg/src/lib.js", LINUX));
        assert!(!covers("*", "/elsewhere/a", LINUX));
        assert!(covers("*", "a/b/c", LINUX));
    }

    #[test]
    fn case_counts_only_where_the_system_tells_names_apart() {
        for os in [MAC, WINDOWS] {
            assert!(hits("secrets/**", "SECRETS/Key", os));
            assert!(hits("~/.ssh/**", "~/.SSH/id_rsa", os));
        }
        assert!(!hits("secrets/**", "SECRETS/Key", LINUX));
    }

    #[test]
    fn windows_paths_are_compared_in_their_posix_form() {
        let p = |s: &str| posix(Path::new(s), WINDOWS);
        assert_eq!(p(r"C:\Users\Alice"), "/c/users/alice");
        assert_eq!(p(r"\\?\C:\a"), "/c/a");
        assert_eq!(p(r"\\?\UNC\host\share"), "//host/share");
        assert_eq!(p(r"C:\a\.env. "), "/c/a/.env");
        assert_eq!(p(r"C:\a\.env::$DATA"), "/c/a/.env");
        assert_eq!(p(r"C:\a\..\b"), "/c/a/../b");
        assert_eq!(p(r"C:\a\...\b"), "/c/a/.../b");
    }

    #[test]
    fn a_pattern_says_whether_it_was_written_for_a_folder() {
        let cfg = dirs().cfg;
        let aims = |s: &str| pattern(s, Reach::Narrow, LINUX).aims_at(&cfg, LINUX);
        assert!(aims("~/.config/noname/**"));
        assert!(aims("~/.config/noname/permissions.json"));
        assert!(aims(&absolute("nowhere/home/.config/noname/engines/*")));
        for s in [
            "~/**",
            "~/.config/**",
            "**",
            "*.json",
            "//**",
            "~/.config/non*/x",
        ] {
            assert!(!aims(s), "{s}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_rule_without_a_drive_denies_on_every_drive_and_allows_on_none() {
        assert!(hits("//etc/hosts", "/etc/hosts", WINDOWS));
        assert!(hits("//etc/**", r"D:\etc\hosts", WINDOWS));
        assert!(!covers("//etc/hosts", "/etc/hosts", WINDOWS));
        for spec in ["//C:/etc/**", r"C:\etc\**", "//c/etc/**"] {
            assert!(covers(spec, r"C:\etc\hosts", WINDOWS), "{spec}");
            assert!(!hits(spec, r"D:\etc\hosts", WINDOWS), "{spec}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_count_as_both_their_name_and_their_target() {
        use std::os::unix::fs::symlink;
        let t = Scratch::new("rules-links");
        let top = t.path().canonicalize().unwrap();
        let (project, secret) = (top.join("project"), top.join("secret"));
        std::fs::create_dir_all(project.join("sub")).unwrap();
        std::fs::create_dir_all(&secret).unwrap();
        std::fs::write(secret.join("key"), "k").unwrap();
        symlink(secret.join("key"), project.join("key")).unwrap();
        symlink(&secret, project.join("out")).unwrap();
        symlink(secret.join("new"), project.join("dangling")).unwrap();
        symlink(&project, top.join("alias")).unwrap();
        let d = Dirs {
            cwd: project.clone(),
            home: top.clone(),
            cfg: top.join("cfg"),
            extra: vec![],
        };
        let pat = |s: &str, r| Pattern::new(s, &project, &d, LINUX, r);
        let spot = |p: &str| Spot::new(&project, &d.home, p);
        for p in ["key", "out/key", "dangling", "out/new", "sub/../out/key"] {
            assert!(!pat("**", Reach::Narrow).covers(&spot(p), LINUX), "{p}");
            assert!(pat("~/secret/**", Reach::Wide).hits(&spot(p), LINUX), "{p}");
            assert!(!spot(p).inside(&d), "{p}");
        }
        assert!(pat("key", Reach::Wide).hits(&spot("key"), LINUX));
        assert!(pat("dangling", Reach::Wide).hits(&spot("dangling"), LINUX));
        assert!(pat("~/alias/sub/**", Reach::Wide).hits(&spot("sub/a"), LINUX));
        assert!(!pat("~/alias/sub/**", Reach::Narrow).covers(&spot("sub/a"), LINUX));
        assert!(spot("sub/a").inside(&d));
    }

    #[test]
    fn git_and_the_config_folder_are_guarded() {
        let d = dirs();
        let g = |p: &str, os| Spot::new(&d.cwd, &d.home, p).guarded(&d, os);
        for p in [
            ".git/config",
            "a/.GIT/hooks/x",
            "~/.config/noname/permissions.json",
            "~/.config/noname",
        ] {
            assert!(g(p, LINUX), "{p}");
        }
        assert!(g("~/.config/NONAME/x", MAC));
        assert!(g(".git./config", WINDOWS));
        for p in ["src/a", ".github/x", ".gitignore", "~/.config/nonamex/a"] {
            assert!(!g(p, LINUX), "{p}");
        }
        assert!(Spot::new(&d.cwd, &d.home, "sub/.ENV.local").secret());
        assert!(!Spot::new(&d.cwd, &d.home, ".env.example").secret());
    }
}
