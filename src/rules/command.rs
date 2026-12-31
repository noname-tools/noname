//! `Bash(…)` rules: how a pattern matches one command, what may stand in front of a command, and the
//! rule noname offers to write for one.

use super::shell::{self, Dialect, Segment, Word};

/// Whether upper and lower case count as different.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Case {
    Exact,
    /// As for program names on Windows and macOS.
    Ignored,
}

/// Variables whose value in front of a command changes nothing about what it runs.
const HARMLESS: [&str; 14] = [
    "CARGO_TERM_COLOR",
    "CI",
    "COLUMNS",
    "FORCE_COLOR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LINES",
    "NODE_ENV",
    "NO_COLOR",
    "RUST_BACKTRACE",
    "RUST_LOG",
    "TERM",
    "TZ",
];

/// Commands that run what follows them, so a deny rule looks at every word behind them.
const WRAPPERS: [&str; 27] = [
    "builtin",
    "busybox",
    "call",
    "chronic",
    "chroot",
    "command",
    "doas",
    "env",
    "eval",
    "exec",
    "flock",
    "ionice",
    "nice",
    "noglob",
    "nohup",
    "nsenter",
    "parallel",
    "setsid",
    "start",
    "stdbuf",
    "sudo",
    "systemd-run",
    "time",
    "timeout",
    "unshare",
    "watch",
    "xargs",
];

/// Commands a rule with a `*` never covers, as what they run is up to their arguments.
const RUNNERS: [&str; 4] = ["flock", "ionice", "setsid", "watch"];

/// What makes `find` run, delete or write something.
const FIND_ACTS: [&str; 11] = [
    "-delete",
    "-exec",
    "-execdir",
    "-files0-from",
    "-fls",
    "-fprint",
    "-fprint0",
    "-fprintf",
    "-ok",
    "-okdir",
    "-rm",
];

const KEYWORDS: [&str; 17] = [
    "!", "[[", "case", "coproc", "do", "done", "elif", "else", "esac", "fi", "for", "function",
    "if", "then", "until", "while", "{",
];

const READERS: [&str; 34] = [
    ".",
    "awk",
    "base64",
    "bat",
    "cat",
    "cmp",
    "cut",
    "diff",
    "egrep",
    "fgrep",
    "file",
    "findstr",
    "grep",
    "head",
    "hexdump",
    "jq",
    "less",
    "md5sum",
    "more",
    "nl",
    "od",
    "rg",
    "sha1sum",
    "sha256sum",
    "sort",
    "source",
    "stat",
    "strings",
    "tac",
    "tail",
    "type",
    "uniq",
    "wc",
    "xxd",
];

const CHANGERS: [&str; 22] = [
    "chmod", "chown", "copy", "cp", "dd", "del", "erase", "install", "ln", "mkdir", "move", "mv",
    "rd", "ren", "rm", "rmdir", "rsync", "scp", "shred", "tee", "touch", "truncate",
];

/// Commands `cmd` runs also with a switch written right behind the name.
const BUILTINS: [&str; 14] = [
    "cd", "chdir", "copy", "del", "dir", "erase", "md", "mkdir", "move", "rd", "ren", "rmdir",
    "start", "type",
];

/// The command `seg` without what `cmd` allows to be glued to its name: `@del/q` runs `del`. `None`
/// when nothing is.
pub(super) fn unglued(seg: &Segment) -> Option<Segment> {
    let first = &seg.words.first()?.val;
    let bare = first.trim_start_matches('@');
    let (name, switches) = match bare.find('/') {
        Some(at) if BUILTINS.contains(&bare[..at].to_ascii_lowercase().as_str()) => {
            bare.split_at(at)
        }
        _ => (bare, ""),
    };
    if name == first {
        return None;
    }
    let word = |text: &str| Word {
        raw: text.to_string(),
        val: text.to_string(),
        ..Word::default()
    };
    let glued = [name, switches].into_iter().filter(|t| !t.is_empty());
    Some(Segment {
        words: glued
            .map(word)
            .chain(seg.words.iter().skip(1).cloned())
            .collect(),
        redirects: seg.redirects.clone(),
    })
}

/// The command `name` without its folder and, on Windows, its `.exe`.
fn base(name: &str) -> &str {
    let n = name.rsplit(['/', '\\']).next().unwrap_or(name);
    n.strip_suffix(".exe").unwrap_or(n)
}

fn matches_any_text(p: &[char], s: &[char]) -> bool {
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < s.len() {
        if p.get(i) == Some(&'*') {
            i += 1;
            star = Some((i, j));
        } else if p.get(i) == Some(&s[j]) {
            (i, j) = (i + 1, j + 1);
        } else if let Some((after, at)) = star {
            (i, j) = (after, at + 1);
            star = Some((after, at + 1));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// Whether the command `text` matches the pattern of a `Bash(…)` rule.
pub(super) fn matches(pattern: &str, text: &str, case: Case) -> bool {
    let fold = |s: &str| match case {
        Case::Exact => s.to_string(),
        Case::Ignored => s.to_lowercase(),
    };
    let (mut p, text) = (fold(pattern.trim()), fold(text.trim()));
    if let Some(start) = p.strip_suffix(":*") {
        p = format!("{start} *");
    }
    if !p.contains('*') {
        return p == text;
    }
    if let Some(start) = p.strip_suffix(" *")
        && !start.contains('*')
        && start == text
    {
        return true;
    }
    let p: Vec<char> = p.chars().collect();
    let s: Vec<char> = text.chars().collect();
    matches_any_text(&p, &s)
}

/// The words as written, one space between them.
pub(super) fn line(words: &[Word]) -> String {
    words
        .iter()
        .map(|w| w.raw.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn plain_line(words: &[Word]) -> String {
    words
        .iter()
        .map(|w| w.val.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The variable the word sets, when it is an assignment in front of a command.
fn assigned(w: &Word) -> Option<&str> {
    let (name, _) = w.raw.split_once('=')?;
    let name = name.strip_suffix('+').unwrap_or(name);
    let starts = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
    (starts && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).then_some(name)
}

fn harmless(w: &Word) -> bool {
    !w.dynamic && assigned(w).is_some_and(|n| HARMLESS.contains(&n))
}

/// Whether the command only sets harmless variables.
pub(super) fn only_sets(seg: &Segment) -> bool {
    !seg.words.is_empty() && seg.words.iter().all(harmless)
}

/// The word as the name of a command: written out, without quotes or expansions.
fn name(w: &Word) -> Option<&str> {
    let literal = w.raw == w.val && !w.dynamic && (!w.glob || w.val == "[");
    literal.then_some(w.val.as_str())
}

/// How many words the wrapper at the start of `w` takes with its own options, or `None` when it is
/// no wrapper an allow rule may look behind.
fn wrapper(w: &[Word]) -> Option<usize> {
    let arg = |i: usize| w.get(i).map(|w| w.val.as_str());
    let option = |i: usize| arg(i).filter(|a| a.starts_with('-'));
    let number = |a: &str| {
        let a = a.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(a);
        !a.is_empty() && a.chars().all(|c| c.is_ascii_digit() || c == '.')
    };
    let mut i = 1;
    match name(w.first()?)? {
        "nohup" => {}
        "noglob" | "command" | "builtin" => {
            if option(1).is_some() {
                return None;
            }
        }
        "time" => i += usize::from(arg(1) == Some("-p")),
        "xargs" => {
            if option(1).is_some() {
                return None;
            }
        }
        "nice" => {
            if let Some(o) = option(1) {
                if o == "-n" || o == "--adjustment" {
                    i += 2;
                } else if number(o.trim_start_matches('-').trim_start_matches('n'))
                    || o.starts_with("--adjustment=")
                {
                    i += 1;
                } else {
                    return None;
                }
            }
        }
        "stdbuf" => {
            while let Some(o) = option(i) {
                if matches!(o, "-i" | "-o" | "-e") {
                    i += 2;
                } else if ["-i", "-o", "-e", "--input=", "--output=", "--error="]
                    .iter()
                    .any(|p| o.starts_with(p))
                {
                    i += 1;
                } else {
                    return None;
                }
            }
        }
        "timeout" => {
            while let Some(o) = option(i) {
                if matches!(o, "-s" | "-k" | "--signal" | "--kill-after") {
                    i += 2;
                } else if ["--preserve-status", "--foreground", "-v", "--verbose"].contains(&o)
                    || ["-s", "-k", "--signal=", "--kill-after="]
                        .iter()
                        .any(|p| o.starts_with(p))
                {
                    i += 1;
                } else {
                    return None;
                }
            }
            if !arg(i).is_some_and(number) {
                return None;
            }
            i += 1;
        }
        _ => return None,
    }
    (i < w.len()).then_some(i)
}

/// The words of the command itself, without the harmless variables and the wrappers in front of it.
/// `None` when something else stands there that may change what runs.
fn unwrapped(mut w: &[Word]) -> Option<&[Word]> {
    loop {
        let first = w.first()?;
        if assigned(first).is_some() {
            if !harmless(first) {
                return None;
            }
            w = &w[1..];
        } else if let Some(n) = wrapper(w) {
            w = &w[n..];
        } else {
            return Some(w);
        }
    }
}

/// Whether what the command `w` does is up to its arguments, so that only an exact rule covers it.
fn runs_anything(w: &[Word]) -> bool {
    match w.first().map(|f| base(&f.val)) {
        Some(n) if RUNNERS.contains(&n) => true,
        Some("find") => w.iter().any(|a| {
            FIND_ACTS.contains(&a.val.as_str()) || a.dynamic || (a.glob && a.val.contains('{'))
        }),
        _ => false,
    }
}

/// Whether an allow rule with the pattern `pattern` covers the command `seg`.
pub(super) fn allows(pattern: &str, seg: &Segment) -> bool {
    let exact = !pattern.contains('*');
    if exact && pattern.trim() == line(&seg.words) {
        return true;
    }
    let Some(w) = unwrapped(&seg.words) else {
        return false;
    };
    if w.first().and_then(name).is_none() {
        return false;
    }
    if runs_anything(w) {
        exact && pattern.trim() == line(w)
    } else {
        matches(pattern, &line(w), Case::Exact)
    }
}

/// The command `seg` runs, when it is clear which that is.
pub(super) fn program(seg: &Segment) -> Option<&str> {
    unwrapped(&seg.words)?.first().and_then(name).map(base)
}

/// Every way to read the commands of `seg`, for deny and ask rules: with and without what stands in
/// front of them, and the scripts they hand to another shell.
pub(super) fn forms(seg: &Segment, dialect: Dialect, depth: usize, out: &mut Vec<String>) {
    let w = &seg.words;
    out.push(line(w));
    out.push(plain_line(w));
    let mut at = 0;
    while w
        .get(at)
        .is_some_and(|x| assigned(x).is_some() || KEYWORDS.contains(&x.val.as_str()))
    {
        at += 1;
    }
    let mut starts = vec![at];
    match w.get(at).map(|x| base(&x.val).to_lowercase()) {
        Some(n) if WRAPPERS.contains(&n.as_str()) || n == "cmd" => {
            starts.extend((at + 1..w.len()).take(64));
        }
        Some(n) if n == "find" => {
            starts.extend(
                (at + 1..w.len())
                    .filter(|&i| FIND_ACTS.contains(&w[i - 1].val.as_str()))
                    .take(64),
            );
        }
        _ => {}
    }
    for s in starts {
        let Some(rest) = w.get(s..).filter(|r| !r.is_empty()) else {
            continue;
        };
        let text = plain_line(rest);
        let first = &rest[0].val;
        if base(first) != first {
            out.push(format!("{}{}", base(first), &text[first.len()..]));
        }
        out.push(text);
        if depth < 3
            && let Some(script) = script(rest)
        {
            for seg in shell::split(&script, dialect).segments {
                forms(&seg, dialect, depth + 1, out);
            }
        }
    }
}

/// The script the command `w` hands to a shell.
fn script(w: &[Word]) -> Option<String> {
    let n = base(&w.first()?.val).to_lowercase();
    let after = |is: &dyn Fn(&str) -> bool| {
        let i = w.iter().skip(1).position(|a| is(&a.val))?;
        w.get(i + 2..).filter(|r| !r.is_empty())
    };
    match n.as_str() {
        "bash" | "dash" | "fish" | "ksh" | "sh" | "zsh" => {
            let c = |a: &str| a.starts_with('-') && !a.starts_with("--") && a.contains('c');
            let script = after(&c)?.iter().find(|a| !a.val.starts_with('-'));
            script.map(|a| a.val.clone())
        }
        "eval" => w.get(1..).map(plain_line),
        "cmd" => {
            after(&|a| a.eq_ignore_ascii_case("/c") || a.eq_ignore_ascii_case("/k")).map(plain_line)
        }
        _ => None,
    }
}

/// How a command uses a file it names.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Use {
    Reads,
    Changes,
}

/// The files the command `seg` names to read or change, for the path rules of deny and ask.
pub(super) fn files(seg: &Segment) -> Vec<(Use, Word)> {
    let w = &seg.words;
    let mut at = 0;
    while w
        .get(at)
        .is_some_and(|x| assigned(x).is_some() || KEYWORDS.contains(&x.val.as_str()))
    {
        at += 1;
    }
    let known = |x: &Word| {
        let n = base(&x.val).to_lowercase();
        READERS.contains(&n.as_str()) || CHANGERS.contains(&n.as_str()) || n == "sed"
    };
    let wrapped = w.get(at).is_some_and(|x| WRAPPERS.contains(&base(&x.val)));
    let Some(cmd) = (at..w.len())
        .take(if wrapped { 64 } else { 1 })
        .find(|&i| known(&w[i]))
    else {
        return vec![];
    };
    let n = base(&w[cmd].val).to_lowercase();
    let in_place = w[cmd..]
        .iter()
        .any(|a| a.val.starts_with("-i") || a.val.starts_with("--in-place"));
    let how = if CHANGERS.contains(&n.as_str()) || (n == "sed" && in_place) {
        Use::Changes
    } else {
        Use::Reads
    };
    w[cmd + 1..]
        .iter()
        .filter_map(|a| {
            let val = match a.val.split_once('=') {
                Some((_, v)) => v,
                None if a.val.starts_with('-') => return None,
                None => &a.val,
            };
            let word = Word {
                val: val.to_string(),
                ..a.clone()
            };
            (!val.is_empty()).then_some((how, word))
        })
        .collect()
}

/// The folder the command `seg` changes to: `Some(None)` for the home folder.
pub(super) fn cd(seg: &Segment) -> Option<Option<&Word>> {
    let mut w = seg.words.iter().skip_while(|x| {
        assigned(x).is_some() || KEYWORDS.contains(&x.val.as_str()) || x.val == "command"
    });
    matches!(w.next()?.val.as_str(), "cd" | "pushd" | "chdir")
        .then(|| w.find(|a| !a.val.starts_with('-') && !a.val.eq_ignore_ascii_case("/d")))
}

/// Subcommands after which anything can follow, so a rule for them names the whole command.
fn open_ended(tool: &str, sub: &str) -> bool {
    let list: &[&str] = match tool {
        "git" => &[
            "bisect",
            "config",
            "daemon",
            "difftool",
            "filter-branch",
            "for-each-repo",
            "hook",
            "mergetool",
            "rebase",
            "submodule",
        ],
        "cargo" => &["config", "install"],
        "npm" | "pnpm" | "yarn" | "bun" => &[
            "add", "config", "create", "dlx", "exec", "explore", "i", "init", "install", "x",
        ],
        "go" => &["env", "generate", "get", "install", "run", "tool"],
        "docker" | "podman" | "kubectl" => &["compose", "cp", "create", "exec", "run"],
        "gh" => &["alias", "api", "codespace", "extension"],
        "rustup" => &["run"],
        "pip" | "pip3" => &["install"],
        _ => &[],
    };
    list.contains(&sub)
}

/// The pattern of a rule that would cover the command `seg` again: its name and subcommand for a
/// few known tools, else the exact command. Never a `*` for a shell or an interpreter.
pub(super) fn suggestion(seg: &Segment) -> Option<String> {
    let w = unwrapped(&seg.words)?;
    let tool = name(w.first()?)?;
    let sub = |i: usize| {
        w.get(i).and_then(name).filter(|s| {
            s.starts_with(|c: char| c.is_ascii_alphabetic())
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_-:.".contains(c))
        })
    };
    let words = match tool {
        "git" | "cargo" | "go" | "docker" | "podman" | "kubectl" | "rustup" | "pip" | "pip3" => 2,
        "npm" | "pnpm" | "yarn" | "bun" if matches!(sub(1), Some("run" | "run-script")) => 3,
        "npm" | "pnpm" | "yarn" | "bun" => 2,
        "gh" => 3,
        _ => 0,
    };
    let known = words > 0
        && (1..words).all(|i| sub(i).is_some())
        && sub(1).is_some_and(|s| !open_ended(tool, s));
    if known {
        return Some(format!("{} *", line(&w[..words])));
    }
    let exact = line(&seg.words);
    (!exact.contains('*')).then_some(exact)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(line: &str) -> Segment {
        shell::split(line, Dialect::Sh).segments.remove(0)
    }

    #[test]
    fn patterns_match_as_the_docs_show() {
        for (p, text) in [
            ("npm run build", "npm run build"),
            ("npm run *", "npm run build"),
            ("npm run *", "npm run test --watch"),
            ("npm run *", "npm run"),
            ("git log * main", "git log --oneline main"),
            ("git log * main", "git log --output=f main"),
            ("git * main", "git merge main"),
            ("* --version", "node --version"),
            ("ls *", "ls -la"),
            ("ls *", "ls"),
            ("ls*", "lsof"),
            ("ls:*", "ls -la"),
            ("ls:*", "ls"),
            ("* --help *", "npm --help x"),
        ] {
            assert!(matches(p, text, Case::Exact), "{p} should match {text}");
        }
        for (p, text) in [
            ("npm run build", "npm run build --watch"),
            ("npm run *", "npm install"),
            ("git log * main", "git log main"),
            ("git * main", "git log"),
            ("* --version", "node -v"),
            ("ls *", "lsof"),
            ("* --help *", "npm --help"),
            ("git:* push", "git push"),
            ("RM *", "rm x"),
        ] {
            assert!(!matches(p, text, Case::Exact), "{p} must not match {text}");
        }
        assert!(matches("rm *", "RM -rf x", Case::Ignored));
        let long = "a ".repeat(100_000);
        assert!(!matches("*a*a*a*a*a*a*b", &long, Case::Exact));
    }

    #[test]
    fn allow_looks_behind_wrappers_and_harmless_variables_only() {
        for line in [
            "npm test x",
            "NODE_ENV=test npm test x",
            "RUST_LOG=debug CI=1 npm test x",
            "timeout 30 npm test x",
            "timeout -s KILL -k 5s 30m npm test x",
            "timeout --preserve-status 1.5 npm test x",
            "nice npm test x",
            "nice -n 10 npm test x",
            "nice -10 npm test x",
            "nohup npm test x",
            "time -p npm test x",
            "stdbuf -oL -e 0 npm test x",
            "command npm test x",
            "builtin npm test x",
            "noglob npm test x",
            "xargs npm test x",
            "nohup timeout 5 nice npm test x",
        ] {
            assert!(allows("npm test *", &seg(line)), "{line}");
        }
        for line in [
            "PATH=/tmp npm test x",
            "LD_PRELOAD=x.so npm test x",
            "FOO=1 npm test x",
            "RUST_LOG=$(rm) npm test x",
            "sudo npm test x",
            "env npm test x",
            "env FOO=1 npm test x",
            "command -v npm test",
            "xargs -n1 npm test x",
            "timeout npm test x",
            "timeout --weird 5 npm test x",
            "nice --foo npm test x",
            "npx npm test x",
            "bash -c 'npm test x'",
            "'npm' test x",
            "$NPM test x",
            "/tmp/npm test x",
            "./npm test x",
            "NPM test x",
        ] {
            assert!(!allows("npm test *", &seg(line)), "{line}");
        }
    }

    #[test]
    fn what_runs_its_arguments_needs_the_exact_command() {
        for line in [
            "watch ls x",
            "setsid ls x",
            "flock l ls x",
            "ionice ls x",
            "find . -delete",
            "find . -exec rm {} +",
            "find . -fprint f",
            "find -files0-from f",
            "find . $X",
        ] {
            let name = line.split(' ').next().unwrap_or("");
            assert!(!allows(&format!("{name} *"), &seg(line)), "{line}");
            if !line.contains('*') {
                assert!(allows(line, &seg(line)), "{line}");
            }
        }
        assert!(allows("find *", &seg("find . -name x")));
        assert!(allows("find *", &seg("find . -name '{}'")));
        assert!(!allows("find *", &seg("find . {-delete,-print}")));
    }

    #[test]
    fn deny_sees_the_command_however_it_is_dressed() {
        for text in [
            "rm -rf x",
            "FOO=bar rm -rf x",
            "timeout 9 rm -rf x",
            "timeout --weird rm -rf x",
            "nice rm -rf x",
            "sudo -u root rm -rf x",
            "env -i A=1 rm -rf x",
            "xargs -n1 rm -rf x",
            "/bin/rm -rf x",
            "\\rm -rf x",
            "'rm' \"-rf\" x",
            "bash -c 'rm -rf x'",
            "bash -c -- 'rm -rf x'",
            "busybox rm -rf x",
            "call rm -rf x",
            "sh -lc \"cd a && rm -rf x\"",
            "sudo bash -c 'rm -rf x'",
            "eval 'rm -rf x'",
            "find . -exec rm -rf x ';'",
            "then rm -rf x",
            "! rm -rf x",
        ] {
            let mut v = vec![];
            for s in shell::split(text, Dialect::Sh).segments {
                forms(&s, Dialect::Sh, 0, &mut v);
            }
            let hit = v.iter().any(|f| matches("rm -rf *", f, Case::Exact));
            assert!(hit, "{text}: {v:?}");
        }
        for text in [
            "echo rm -rf x",
            "git commit -m 'rm -rf x'",
            "firmware -rf x",
        ] {
            let mut v = vec![];
            forms(&seg(text), Dialect::Sh, 0, &mut v);
            let hit = v.iter().any(|f| matches("rm -rf *", f, Case::Exact));
            assert!(!hit, "{text}");
        }
    }

    #[test]
    fn the_files_of_known_commands_are_named() {
        let of = |line: &str| -> Vec<(Use, String)> {
            files(&seg(line))
                .into_iter()
                .map(|(u, w)| (u, w.val))
                .collect()
        };
        let r = |f: &str| (Use::Reads, f.to_string());
        let c = |f: &str| (Use::Changes, f.to_string());
        assert_eq!(of("cat -n a b"), [r("a"), r("b")]);
        assert_eq!(of("sudo cat a"), [r("a")]);
        assert_eq!(of("sed -n 1p a"), [r("1p"), r("a")]);
        assert_eq!(of("sed -i s/a/b/ f"), [c("s/a/b/"), c("f")]);
        assert_eq!(of("cp a b"), [c("a"), c("b")]);
        assert_eq!(of("dd if=a of=b"), [c("a"), c("b")]);
        assert_eq!(of("/usr/bin/tee log"), [c("log")]);
        assert!(of("echo a").is_empty() && of("git rm a").is_empty());
    }

    #[test]
    fn the_suggestion_names_tool_and_subcommand_or_the_exact_command() {
        for (line, rule) in [
            ("cargo test --locked", "cargo test *"),
            ("git push origin main", "git push *"),
            ("git status", "git status *"),
            ("npm run build -- -w", "npm run build *"),
            ("npm test", "npm test *"),
            ("gh pr list -L 3", "gh pr list *"),
            ("timeout 5 cargo build", "cargo build *"),
            ("ls -la", "ls -la"),
            ("git -C x push", "git -C x push"),
            ("git config user.name x", "git config user.name x"),
            ("git rebase -x make", "git rebase -x make"),
            ("npm exec foo", "npm exec foo"),
            ("npm run", "npm run"),
            ("docker run x", "docker run x"),
            ("gh api /x", "gh api /x"),
            ("python3 -c 'print(1)'", "python3 -c 'print(1)'"),
            ("bash x.sh", "bash x.sh"),
            ("sudo ls", "sudo ls"),
            ("ssh host ls", "ssh host ls"),
            ("env A=1 cargo test", "env A=1 cargo test"),
        ] {
            assert_eq!(suggestion(&seg(line)).as_deref(), Some(rule), "{line}");
        }
        for line in ["rm build/*", "python3 x.py '*'", "PATH=x cargo test"] {
            assert_eq!(suggestion(&seg(line)), None, "{line}");
        }
    }
}
