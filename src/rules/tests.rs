use super::*;
use crate::scratch::Scratch;

/// A project folder and a config folder of their own.
struct Setup {
    _dir: Scratch,
    places: Places,
}

fn setup(tag: &str) -> Setup {
    let dir = Scratch::new(tag);
    let top = dir.path().canonicalize().map(crate::sys::unverbatim);
    let top = top.expect("the scratch folder is there");
    let (cwd, cfg) = (top.join("project"), top.join("config"));
    for d in [cwd.join("src"), cwd.join(".git"), cfg.clone()] {
        std::fs::create_dir_all(d).expect("a folder in the scratch folder");
    }
    Setup {
        _dir: dir,
        places: Places { cfg, cwd },
    }
}

fn json(allow: &[&str], ask: &[&str], deny: &[&str]) -> String {
    serde_json::json!({"permissions": {"allow": allow, "ask": ask, "deny": deny}}).to_string()
}

fn with(tag: &str, allow: &[&str], ask: &[&str], deny: &[&str]) -> Setup {
    let s = setup(tag);
    s.global(&json(allow, ask, deny));
    s
}

fn command(c: &str) -> Request {
    Request::one(Kind::Runs, Act::Command(c.into()))
}

fn read(path: &str) -> Request {
    let path = path.into();
    Request::one(Kind::Reads, Act::Read { tool: "Read", path })
}

fn edit(path: &str) -> Request {
    let path = path.into();
    Request::one(Kind::Edits, Act::Edit { tool: "Edit", path })
}

fn fetch(url: &str) -> Request {
    Request::one(Kind::Reads, Act::Fetch(url.into()))
}

fn tool(name: &str) -> Request {
    Request::one(Kind::Other, Act::Tool(name.into()))
}

impl Setup {
    fn global(&self, text: &str) {
        std::fs::write(self.places.cfg.join("permissions.json"), text).expect("written");
    }

    fn rules(&self) -> Rules {
        Rules::load(&self.places)
    }

    fn judge(&self, req: &Request) -> Ruling {
        self.rules().judge(req, DEFAULT)
    }

    fn run(&self, c: &str) -> Ruling {
        self.judge(&command(c))
    }

    fn offer(&self, req: &Request) -> Vec<String> {
        self.rules().offer(req, DEFAULT)
    }
}

/// The absolute path `p` as noname writes it in a rule.
fn written(p: &Path) -> String {
    let os = Os {
        windows: cfg!(windows),
        fold: false,
    };
    format!("/{}", paths::posix(p, os))
}

fn deny(rule: &str) -> Ruling {
    Ruling::Deny(rule.into())
}

#[test]
fn deny_wins_over_ask_and_ask_over_allow() {
    let s = with(
        "order",
        &["Bash(git *)"],
        &["Bash(git push *)"],
        &["Bash(git push --force *)"],
    );
    assert_eq!(s.run("git status"), Ruling::Allow);
    assert_eq!(s.run("git push"), Ruling::Ask("Bash(git push *)".into()));
    assert_eq!(
        s.run("git push --force x"),
        deny("Bash(git push --force *)")
    );
    assert_eq!(s.run("ls"), Ruling::Open);
}

#[test]
fn every_part_of_a_compound_command_needs_to_be_allowed() {
    let s = with("parts", &["Bash(git commit *)"], &[], &["Bash(git push *)"]);
    let by_shell: &[&str] = if cfg!(windows) {
        &["git commit -m \"a && rm -rf /\"", "git commit -m x >nul"]
    } else {
        &[
            "git commit -m 'a && rm -rf /'",
            "git commit -m x # && rm -rf /",
            "git commit -m x >/dev/null",
            "(git commit -m x)",
        ]
    };
    for c in by_shell {
        assert_eq!(s.run(c), Ruling::Allow, "{c:?}");
    }
    for c in [
        "git commit -m x",
        "git commit -m x && git commit -m y",
        "git commit -m x 2>&1",
        "timeout 5 git commit -m x",
        "nice git commit -m x",
        "nohup git commit -m x",
        "RUST_LOG=debug git commit -m x",
        "git commit -m x\ngit commit -m y",
    ] {
        assert_eq!(s.run(c), Ruling::Allow, "{c:?}");
    }
    for c in [
        "git commit -m x && rm a",
        "git commit -m x; rm a",
        "git commit -m x || rm a",
        "git commit -m x | sh",
        "git commit -m x & rm a",
        "git commit -m x\nrm a",
        "git commit -m x $(rm a)",
        "git commit -m x `rm a`",
        "(git commit -m x; rm a)",
        "git commit -m x > out.txt",
        "git commit -m x >> ~/.bashrc",
        "git commit -m x > .git/hooks/pre-commit",
        "git commit -m x > $OUT",
        "git commit -m x < /etc/shadow",
        "git commit -m x &> f",
        "git commit -F <(evil)",
        "git commit -F - <<EOF\nx\nEOF",
        "git commit -m 'open",
        "git commit -m x &&",
        "git commit -m x $'\\'' && rm a",
        "git commit -m x ${y:-$(rm a)}",
        "GIT_SSH_COMMAND=evil git commit -m x",
        "PATH=/tmp:$PATH git commit -m x",
        "sudo git commit -m x",
        "env git commit -m x",
        "./git commit -m x",
        "\"git\" commit -m x",
        "git commit -m x && FOO=1",
        "FOO=1",
        "cd /tmp && git commit -m x",
        "git commit -m x\rrm a",
    ] {
        assert_eq!(s.run(c), Ruling::Open, "{c:?}");
    }
    let by_shell: &[&str] = if cfg!(windows) {
        &[
            "git commit -m 'a && rm -rf /'",
            "git commit -m x # && rm -rf /",
            "git commit -m x >/dev/null",
            "(git commit -m x)",
        ]
    } else {
        &["git commit -m \"$(rm a)\""]
    };
    for c in by_shell {
        assert_eq!(s.run(c), Ruling::Open, "{c:?}");
    }
    for c in [
        "git push origin main",
        "git commit -m x && git push",
        "git commit -m \"$(git push)\"",
        "git commit -m x `git push`",
        "(cd a && git push)",
        "for i in 1; do git push; done",
        "if true; then git push; fi",
        "echo 'unclosed && git push",
        "FOO=bar git push",
        "timeout --weird 1 git push",
        "sudo git push",
        "xargs -n1 git push",
        "bash -c 'git push'",
        "sh -lc \"cd x && git push\"",
        "eval 'git push'",
        "\\git push",
        "g'i't pu\"sh\"",
        "git  push",
        "git\tpush",
        "git push\\\n origin",
        "cat <<E\n'\nE\ngit push",
    ] {
        assert_eq!(s.run(c), deny("Bash(git push *)"), "{c:?}");
    }
}

#[test]
fn a_very_long_command_is_never_allowed_and_still_denied() {
    let s = with("long", &["Bash(echo *)", "Bash"], &[], &["Bash(rm *)"]);
    let long = format!("echo {}", "a".repeat(shell::LONGEST));
    assert_eq!(s.run(&long), Ruling::Open);
    assert_eq!(s.run(&format!("{long}; rm x")), deny("Bash(rm *)"));
    let deep = format!("{}rm x{}", "$(".repeat(3000), ")".repeat(3000));
    assert_eq!(s.run(&deep), deny("Bash(rm *)"));
}

#[test]
fn a_bare_bash_rule_allows_every_command_but_not_into_guarded_places() {
    for rule in ["Bash", "Bash(*)"] {
        let s = with("bare", &[rule], &[], &[]);
        let nothing = if cfg!(windows) { "nul" } else { "/dev/null" };
        let c = format!("make && ./a.out | tee {nothing}");
        assert_eq!(s.run(&c), Ruling::Allow);
        assert_eq!(s.run("echo 'open"), Ruling::Open);
        assert_eq!(s.run("echo x > .git/config"), Ruling::Open);
        assert_eq!(s.run("cp x .git/hooks/pre-push"), Ruling::Open);
    }
}

#[test]
fn a_cd_keeps_git_and_relative_files_from_being_allowed() {
    let s = with(
        "cd",
        &["Bash(cd *)", "Bash(cargo test *)", "Bash(git status)"],
        &[],
        &["Read(~/.ssh/**)"],
    );
    assert_eq!(s.run("cd src && cargo test"), Ruling::Allow);
    assert_eq!(s.run("cd . && git status"), Ruling::Allow);
    assert_eq!(s.run("cd src && git status"), Ruling::Open);
    let mode = |c| s.rules().judge(&command(c), EDITS);
    assert_eq!(mode("cargo test > log"), Ruling::Allow);
    assert_eq!(mode("cd /tmp && cargo test > log"), Ruling::Open);
    assert_eq!(s.run("cd ~/.ssh && cat id_rsa"), deny("Read(~/.ssh/**)"));
    assert_eq!(s.run("cd ~; cat .ssh/id_rsa"), deny("Read(~/.ssh/**)"));
}

#[test]
fn a_command_does_not_get_to_write_files_no_rule_names() {
    let s = with("files", &["Bash(echo *)", "Bash(tee *)"], &[], &[]);
    let mode = |c: &str, m| s.rules().judge(&command(c), m);
    for c in ["echo a > out.txt", "echo a | tee out.txt"] {
        assert_eq!(mode(c, DEFAULT), Ruling::Open, "{c}");
        assert_eq!(mode(c, EDITS), Ruling::Allow, "{c}");
    }
    for c in [
        "echo a > ../out",
        "echo a > /etc/passwd",
        "echo a > ~/x",
        "echo a > .git/config",
        "echo a > src/../.git/config",
        "echo a > *.txt",
        "echo a | tee ../out",
        "echo a | tee -a .git/config",
    ] {
        assert_eq!(mode(c, EDITS), Ruling::Open, "{c}");
    }
    s.global(&json(&["Bash(echo *)", "Edit(./out.txt)"], &[], &[]));
    assert_eq!(mode("echo a > out.txt", DEFAULT), Ruling::Allow);
    assert_eq!(mode("echo a > other.txt", DEFAULT), Ruling::Open);
}

#[test]
fn a_command_that_names_the_config_folder_or_git_asks() {
    let s = with("guard", &["Bash(cp *)"], &[], &[]);
    let cfg = s.places.cfg.to_string_lossy().into_owned();
    assert_eq!(s.run("cp a b"), Ruling::Allow);
    for c in [
        "cp a .git/hooks/pre-commit".to_string(),
        "cp a .GIT/config".to_string(),
        "cp a .g*/config".to_string(),
        "cp a src/../.git/config".to_string(),
        "cp --target-directory=.git a".to_string(),
        "cp -t.git/hooks a".to_string(),
        format!("cp evil {cfg}/permissions.json"),
        format!("cp evil '{cfg}'"),
        "cp evil ../config/permissions.json".to_string(),
    ] {
        assert_eq!(s.run(&c), Ruling::Open, "{c}");
    }
    let rule = format!("Edit({}/**)", written(&s.places.cfg));
    s.global(&json(&["Bash(cp *)", &rule], &[], &[]));
    assert_eq!(
        s.run(&format!("cp a {cfg}/permissions.json")),
        Ruling::Allow
    );
    assert_eq!(s.run("cp a .git/config"), Ruling::Open);
}

#[test]
fn path_rules_reach_the_files_a_command_names() {
    let s = with(
        "bashpaths",
        &["Bash"],
        &[],
        &["Read(~/.ssh/**)", "Edit(secrets/**)"],
    );
    for c in [
        "cat ~/.ssh/id_rsa",
        "cat $HOME/.ssh/id_rsa",
        "cat \"${HOME}\"/.ssh/id_rsa",
        "head -n1 ~/.ssh/../.ssh/id_rsa",
        "tail < ~/.ssh/id_rsa",
        "cp ~/.ssh/id_rsa /tmp/x",
        "sudo cat ~/.ssh/id_rsa",
        "base64 ~/.ssh/*",
    ] {
        assert_eq!(s.run(c), deny("Read(~/.ssh/**)"), "{c}");
    }
    for c in [
        "echo x > secrets/a",
        "rm deep/secrets/a",
        "echo x | tee secrets/a",
        "sed -i s/a/b/ secrets/a",
        "mv a secrets/b",
    ] {
        assert_eq!(s.run(c), deny("Edit(secrets/**)"), "{c}");
    }
    assert_eq!(s.run("cat secrets/a"), Ruling::Allow);
    assert_eq!(s.run("echo ~/.ssh/id_rsa"), Ruling::Allow);
}

#[test]
fn read_and_edit_rules_name_paths() {
    let s = with(
        "paths",
        &["Read(~/notes/**)", "Edit(src/**)"],
        &["Edit(src/gen/**)"],
        &["Read(*.pem)"],
    );
    assert_eq!(s.judge(&read("~/notes/a")), Ruling::Allow);
    assert_eq!(s.judge(&read("~/notes/../x")), Ruling::Open);
    assert_eq!(s.judge(&edit("src/a.rs")), Ruling::Allow);
    assert_eq!(s.judge(&edit("src/../a.rs")), Ruling::Open);
    assert_eq!(
        s.judge(&edit("src/gen/a.rs")),
        Ruling::Ask("Edit(src/gen/**)".into())
    );
    assert_eq!(s.judge(&read("a/key.pem")), deny("Read(*.pem)"));
    assert_eq!(s.judge(&edit("src/key.pem")), deny("Read(*.pem)"));
}

#[cfg(unix)]
#[test]
fn a_link_cannot_lend_its_allowed_name_to_another_file() {
    use std::os::unix::fs::symlink;
    let s = with(
        "linked",
        &["Edit(src/**)", "Read(//**)"],
        &[],
        &["Read(/shut/**)"],
    );
    let cwd = &s.places.cwd;
    let outside = cwd.parent().expect("the scratch folder").join("outside");
    std::fs::create_dir_all(&outside).expect("made");
    std::fs::create_dir_all(cwd.join("shut")).expect("made");
    symlink(&outside, cwd.join("src/out")).expect("linked");
    symlink(outside.join("new"), cwd.join("src/dangling")).expect("linked");
    symlink(cwd.join("shut"), cwd.join("src/peek")).expect("linked");
    symlink(cwd.join(".git"), cwd.join("src/repo")).expect("linked");
    for p in ["src/out/a", "src/dangling", "src/repo/config"] {
        assert_eq!(s.judge(&edit(p)), Ruling::Open, "{p}");
    }
    assert_eq!(s.judge(&edit("src/a")), Ruling::Allow);
    s.global(&json(
        &["Read"],
        &[],
        &["Read(src/peek/**)", "Edit(//**/outside/**)"],
    ));
    assert_eq!(s.judge(&read("src/peek/a")), deny("Read(src/peek/**)"));
    assert_eq!(
        s.judge(&edit("src/dangling")),
        deny("Edit(//**/outside/**)")
    );
}

#[test]
fn git_and_the_config_folder_need_a_rule_written_for_them() {
    let s = with(
        "protected",
        &["Edit", "Edit(~/**)", "Edit(**)", "Write"],
        &[],
        &[],
    );
    let cfg = s.places.cfg.join("x").to_string_lossy().into_owned();
    assert_eq!(s.judge(&edit("src/a")), Ruling::Allow);
    for p in [".git/config", cfg.as_str()] {
        assert_eq!(s.judge(&edit(p)), Ruling::Open, "{p}");
    }
    let rule = format!("Edit({}/**)", written(&s.places.cfg));
    s.global(&json(&["Edit(.git/**)", &rule], &[], &[]));
    for p in [".git/config", cfg.as_str()] {
        assert_eq!(s.judge(&edit(p)), Ruling::Allow, "{p}");
    }
}

#[test]
fn a_web_rule_is_about_the_host_only() {
    let s = with(
        "web",
        &["WebFetch(domain:example.com)", "WebFetch(domain:*.docs.rs)"],
        &[],
        &["WebFetch(domain:evil.com)"],
    );
    for url in [
        "https://example.com",
        "http://EXAMPLE.com./a?b#c",
        "https://user@example.com:443/x",
        "https://a.b.docs.rs/x",
    ] {
        assert_eq!(s.judge(&fetch(url)), Ruling::Allow, "{url}");
    }
    for url in [
        "https://docs.rs",
        "https://a.example.com",
        "https://example.com.other.test",
        "https://example.com@other.test/",
        "https://other.test/example.com",
        "https://other.test\\@example.com",
        "ftp://example.com",
        "example.com",
        "https://exam%70le.com",
        "https://example.com:x",
    ] {
        assert_eq!(s.judge(&fetch(url)), Ruling::Open, "{url}");
    }
    for url in [
        "https://evil.com",
        "https://example.com@evil.com/",
        "https://evil.com\\@example.com",
        "HTTPS://EVIL.COM./x",
        "evil.com/x",
    ] {
        let want = deny("WebFetch(domain:evil.com)");
        assert_eq!(s.judge(&fetch(url)), want, "{url}");
    }
    assert!(domain("example.*", "example.org"));
    assert!(!domain("example.*", "example.evil.test"));
    assert!(domain("*", "a.test"));
}

#[test]
fn mcp_rules_name_a_tool_or_a_server() {
    let s = with(
        "mcp",
        &["mcp__srv", "mcp__git__get_*", "mcp__reports", "mcp__*"],
        &[],
        &["mcp__bad__v2"],
    );
    for n in ["mcp__srv__do", "mcp__git__get_x", "mcp__reports__list"] {
        assert_eq!(s.judge(&tool(n)), Ruling::Allow, "{n}");
    }
    for n in [
        "mcp__srv2__do",
        "mcp__git__push",
        "mcp__reports__v2__list",
        "mcp__other__x",
        "Task",
    ] {
        assert_eq!(s.judge(&tool(n)), Ruling::Open, "{n}");
    }
    assert_eq!(s.judge(&tool("mcp__bad__v2__x")), deny("mcp__bad__v2"));
    s.global(&json(&["mcp__reports__v2__*"], &[], &[]));
    assert_eq!(s.judge(&tool("mcp__reports__v2__list")), Ruling::Allow);
    s.global(&json(&[], &[], &["mcp__*"]));
    assert_eq!(s.judge(&tool("mcp__srv__do")), deny("mcp__*"));
    assert_eq!(s.run("ls"), Ruling::Open);
    s.global(&json(&[], &[], &["*"]));
    assert_eq!(s.run("ls"), deny("*"));
}

#[test]
fn only_what_is_clear_can_be_allowed_and_everything_named_can_be_denied() {
    let s = with("unclear", &["Bash"], &[], &["Read(//etc/**)"]);
    let mut req = command("ls");
    req.clear = false;
    assert_eq!(s.judge(&req), Ruling::Open);
    req.more = vec![Act::Read {
        tool: "Read",
        path: "/etc/hosts".into(),
    }];
    assert_eq!(s.judge(&req), deny("Read(//etc/**)"));
    req.acts.clear();
    req.more.clear();
    req.clear = true;
    assert_eq!(s.judge(&req), Ruling::Open);
}

#[test]
fn upper_case_is_no_way_around_a_deny_where_the_system_ignores_it() {
    let s = with(
        "case",
        &["Bash(ls *)"],
        &[],
        &["Bash(rm *)", "Read(shut/**)"],
    );
    let mut r = s.rules();
    r.os = Os {
        windows: cfg!(windows),
        fold: true,
    };
    let judge = |r: &Rules, q: &Request| r.judge(q, DEFAULT);
    assert_eq!(judge(&r, &command("RM x")), deny("Bash(rm *)"));
    assert_eq!(judge(&r, &read("SHUT/a")), deny("Read(shut/**)"));
    assert_eq!(judge(&r, &command("LS x")), Ruling::Open);
    r.os.fold = false;
    assert_eq!(judge(&r, &command("RM x")), Ruling::Open);
}

#[test]
fn cmd_on_windows_is_read_its_own_way() {
    let s = with("cmd", &["Bash(echo *)"], &[], &["Bash(del *)"]);
    let mut r = s.rules();
    r.dialect = Dialect::Cmd;
    for c in [
        "echo 'a & calc'",
        "echo a ^& calc",
        "echo %COMSPEC%",
        "echo \"a\\\" & calc\"",
        "echo # & calc",
        "echo a & calc",
    ] {
        assert_eq!(r.judge(&command(c), DEFAULT), Ruling::Open, "{c}");
    }
    assert_eq!(r.judge(&command("echo hi"), DEFAULT), Ruling::Allow);
    for c in [
        "echo 'a & del x'",
        "echo # & del x",
        "cmd /c del x",
        "@del x",
        "del/q x",
        "echo a & @DEL/f/q x",
        "call del x",
        "start \"\" /b del x",
    ] {
        let mut r = r.clone();
        r.os.fold = true;
        assert_eq!(r.judge(&command(c), DEFAULT), deny("Bash(del *)"), "{c}");
    }
    assert_eq!(
        r.judge(&command("echo a >/dev/null"), DEFAULT),
        Ruling::Open
    );
    assert_eq!(r.judge(&command("echo a >NUL"), DEFAULT), Ruling::Allow);
    s.global(&json(&[], &[], &["Read(~/.ssh/**)"]));
    let mut r = s.rules();
    r.dialect = Dialect::Cmd;
    for c in [
        "type %USERPROFILE%/.ssh/id_rsa",
        "type \"%UserProfile%/.ssh/id_rsa\"",
    ] {
        assert_eq!(
            r.judge(&command(c), DEFAULT),
            deny("Read(~/.ssh/**)"),
            "{c}"
        );
    }
}

#[test]
fn a_broken_file_takes_every_allow_rule_away_and_keeps_the_deny_rules() {
    let s = with("broken", &["Bash(ls)"], &[], &[]);
    let project = s.places.project();
    std::fs::create_dir_all(project.parent().expect("a folder")).expect("made");
    let text = "{\"permissions\": {\n  \"allow\": [\"Bash(cat x)\"],\n  \"deny\": [\"Bash(rm *)\", \"Read(.env)\"],\n}}";
    std::fs::write(&project, text).expect("written");
    let r = s.rules();
    let said = r.broken().expect("broken");
    assert!(
        said.contains("line 4") && said.contains("permissions"),
        "{said}"
    );
    assert_eq!(r.judge(&command("ls"), DEFAULT), Ruling::Open);
    assert_eq!(r.judge(&command("cat x"), DEFAULT), Ruling::Open);
    assert_eq!(r.judge(&command("rm y"), DEFAULT), deny("Bash(rm *)"));
    assert_eq!(r.judge(&read(".env"), DEFAULT), deny("Read(.env)"));
    for mode in [EDITS, AUTO, BYPASS] {
        assert_eq!(r.mode(mode), DEFAULT);
        assert_eq!(r.decide(&command("ls"), mode), Decision::Ask(vec![]));
        assert_eq!(r.decide(&edit("src/a"), mode), Decision::Ask(vec![]));
    }
    assert_eq!(r.mode(PLAN), PLAN);
}

#[test]
fn a_wrong_entry_names_its_line_and_the_others_still_count() {
    for (text, line) in [
        ("{\"permissions\": {\n\"deny\": [\n\"Bash(rm *)\",\n7]}}", 4),
        (
            "{\"permissions\": {\n\"deny\": [\"Bash(rm *)\",\n\"Bash(x\"]}}",
            3,
        ),
        (
            "{\"permissions\": {\"deny\": [\"Bash(rm *)\"],\n\"ask\": \"Bash\"}}",
            2,
        ),
        (
            "{\"permissions\": {\"deny\": [\"Bash(rm *)\"],\n\"allow\": {}}}",
            2,
        ),
    ] {
        let s = setup("entry");
        s.global(text);
        let r = s.rules();
        let said = r.broken().expect("broken");
        assert!(said.contains(&format!("line {line},")), "{text}: {said}");
        assert_eq!(
            r.judge(&command("rm x"), DEFAULT),
            deny("Bash(rm *)"),
            "{text}"
        );
    }
    for text in ["[]", "{\"permissions\": 3}", "{", "nonsense"] {
        let s = setup("junk");
        s.global(text);
        assert!(s.rules().broken().is_some(), "{text}");
    }
    for text in [
        "",
        "{}",
        "{\"permissions\": null}",
        "{\"permissions\": {\"allow\": null}}",
    ] {
        let s = setup("empty");
        s.global(text);
        assert_eq!(s.rules().broken(), None, "{text}");
    }
    let s = setup("unreadable");
    std::fs::create_dir(s.places.cfg.join("permissions.json")).expect("made");
    let r = s.rules();
    assert!(r.broken().is_some_and(|m| m.contains("cannot read")));
}

#[test]
fn a_file_inside_the_project_allows_nothing() {
    let s = setup("stranger");
    let all = json(&["Bash"], &[], &[]);
    for f in [
        "permissions.json",
        ".claude/settings.json",
        ".claude/settings.local.json",
        ".noname/permissions.json",
    ] {
        let f = s.places.cwd.join(f);
        std::fs::create_dir_all(f.parent().expect("a folder")).expect("made");
        std::fs::write(f, &all).expect("written");
    }
    assert_eq!(s.run("ls"), Ruling::Open);
    assert!(s.places.project().starts_with(&s.places.cfg));
}

#[test]
fn each_project_has_its_own_file_and_a_worktree_shares_the_main_one() {
    let s = setup("projects");
    let top = s
        .places
        .cwd
        .parent()
        .expect("the scratch folder")
        .to_path_buf();
    let at = |d: PathBuf| {
        Places {
            cfg: s.places.cfg.clone(),
            cwd: d,
        }
        .project()
    };
    for d in ["a-b/c", "a/b-c"] {
        std::fs::create_dir_all(top.join(d)).expect("made");
    }
    assert_ne!(at(top.join("a-b/c")), at(top.join("a/b-c")));
    assert_eq!(at(s.places.cwd.join("src")), s.places.project());

    let (main, tree) = (s.places.cwd.clone(), top.join("tree"));
    let gitdir = main.join(".git/worktrees/tree");
    std::fs::create_dir_all(&gitdir).expect("made");
    std::fs::create_dir_all(&tree).expect("made");
    let link = format!("gitdir: {}\n", gitdir.display());
    std::fs::write(tree.join(".git"), &link).expect("written");
    assert_ne!(at(tree.clone()), s.places.project());
    let back = format!("{}\n", tree.join(".git").display());
    std::fs::write(gitdir.join("gitdir"), back).expect("written");
    assert_eq!(at(tree.clone()), s.places.project());
    let other = top.join("forged");
    std::fs::create_dir_all(&other).expect("made");
    std::fs::write(other.join(".git"), link).expect("written");
    assert_ne!(at(other), s.places.project());
}

#[test]
fn extra_folders_come_from_both_files_and_go_when_one_is_broken() {
    let s = setup("folders");
    s.global(r#"{"permissions": {"additionalDirectories": ["~/notes", "../other"]}}"#);
    let r = s.rules();
    assert_eq!(
        r.extra(),
        [
            PathBuf::from(crate::sys::home()).join("notes"),
            s.places.cwd.join("../other"),
        ]
    );
    s.global(r#"{"permissions": {"additionalDirectories": ["~/notes", 1]}}"#);
    assert!(s.rules().extra().is_empty());
}

#[test]
fn the_offered_rule_names_the_tool_or_the_exact_command() {
    let s = setup("offer");
    let offer = |c: &str| s.offer(&command(c));
    assert_eq!(offer("cargo test --locked"), ["Bash(cargo test *)"]);
    assert_eq!(
        offer("cargo build && cargo test"),
        ["Bash(cargo build *)", "Bash(cargo test *)"]
    );
    let script = if cfg!(windows) {
        "bash -c \"ls\""
    } else {
        "bash -c 'ls'"
    };
    assert_eq!(offer(script), [format!("Bash({script})")]);
    assert_eq!(offer("sudo ls"), ["Bash(sudo ls)"]);
    assert_eq!(offer("find . -delete"), ["Bash(find . -delete)"]);
    assert_eq!(offer("PATH=x ls"), ["Bash(PATH=x ls)"]);
    for c in [
        "rm build/*",
        "echo x > out",
        "echo 'open",
        "echo a\necho b > c",
        "echo \u{1b}",
        "cp a .git/config",
    ] {
        assert!(offer(c).is_empty(), "{c:?}: {:?}", offer(c));
    }
    let s = with(
        "offer-some",
        &["Bash(cargo build *)"],
        &["Bash(git *)"],
        &[],
    );
    assert_eq!(
        s.offer(&command("cargo build && npm test")),
        ["Bash(npm test *)"]
    );
    assert!(s.offer(&command("git status")).is_empty());
    assert!(s.offer(&command("cargo build")).is_empty());
}

#[test]
fn the_offered_rule_is_written_and_counts_at_once() {
    let s = setup("remember");
    let outside = s.places.cwd.parent().expect("the scratch folder").join("o");
    std::fs::create_dir_all(&outside).expect("made");
    let notes = outside.join("notes.txt").to_string_lossy().into_owned();
    std::fs::write(&notes, "x").expect("written");
    let git = s.places.cwd.join(".git/config");
    for req in [
        command("cargo test -p x"),
        edit("src/a.rs"),
        edit(&notes),
        edit(".git/config"),
        read(&notes),
        read(&outside.with_file_name("e").join(".env").to_string_lossy()),
        fetch("https://docs.rs/x"),
        tool("mcp__srv__do"),
    ] {
        let save = s.offer(&req);
        assert_eq!(save.len(), 1, "{req:?}: {save:?}");
        remember(&s.places, &save).expect("saved");
        assert_eq!(s.judge(&req), Ruling::Allow, "{save:?}");
        assert!(s.offer(&req).is_empty());
    }
    let text = std::fs::read_to_string(s.places.project()).expect("there");
    for rule in [
        "Bash(cargo test *)",
        "Edit(/**)",
        "/o/notes.txt)",
        &format!("Edit({})", written(&git)),
        "/o/**)",
        "/e/.env)",
        "WebFetch(domain:docs.rs)",
        "mcp__srv__do",
    ] {
        assert!(text.contains(rule), "{rule}: {text}");
    }
    remember(&s.places, &["mcp__srv__do".into()]).expect("saved");
    let again = std::fs::read_to_string(s.places.project()).expect("there");
    assert_eq!(again, text);
    std::fs::write(s.places.project(), "{ oops").expect("written");
    let e = remember(&s.places, &["Edit".into()]).expect_err("broken");
    assert!(e.contains("line 1"), "{e}");
}

#[test]
fn the_mode_and_the_rules_decide_together() {
    let s = with(
        "modes",
        &["Bash(ls)", "Edit", "Read"],
        &["Bash(git push)"],
        &["Bash(rm *)"],
    );
    let r = s.rules();
    for mode in [DEFAULT, EDITS, PLAN, AUTO, BYPASS] {
        let denied = Decision::Denied("Bash(rm *)".into());
        assert_eq!(r.decide(&command("rm x"), mode), denied, "{mode}");
    }
    for mode in [DEFAULT, EDITS, AUTO, BYPASS] {
        let asked = Decision::Ask(vec![]);
        assert_eq!(r.decide(&command("git push"), mode), asked, "{mode}");
    }
    assert_eq!(r.decide(&command("git push"), PLAN), Decision::Refused);
    assert_eq!(r.decide(&command("ls"), DEFAULT), Decision::RunByRule);
    assert_eq!(r.decide(&command("ls"), AUTO), Decision::Run);
    assert_eq!(r.decide(&command("ls"), PLAN), Decision::Refused);
    assert_eq!(r.decide(&edit("src/a"), PLAN), Decision::Refused);
    assert_eq!(r.decide(&edit("src/a"), EDITS), Decision::Run);
    assert_eq!(r.decide(&edit("../a"), EDITS), Decision::RunByRule);
    assert_eq!(r.decide(&read("src/a"), PLAN), Decision::RunByRule);
    let run = tool("mcp__a__b");
    s.global(&json(&["mcp__a"], &[], &[]));
    assert_eq!(s.rules().decide(&run, DEFAULT), Decision::RunByRule);
    assert!(matches!(s.rules().decide(&run, PLAN), Decision::Ask(_)));
}

#[test]
fn the_window_shows_nonames_files_and_names_a_broken_one() {
    let s = with("window", &["Bash(ls)"], &[], &[]);
    let mut p = perms::Panel::of(0, s.places.book());
    assert_eq!(p.rules[0], [("Bash(ls)".to_string(), 1)]);
    assert!(p.bad.is_empty() && p.files[0].path == s.places.project());
    p.add("Bash(a *)");
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    p.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(s.run("a b"), Ruling::Allow, "{:?}", p.note);
    s.global("{\"permissions\": {\"deny\": [1]}}");
    let p = perms::Panel::of(2, s.places.book());
    assert_eq!(p.bad.len(), 1, "{:?}", p.bad);
    assert!(p.bad[0].contains("no allow rule counts"), "{:?}", p.bad);
}

#[test]
fn a_rule_saved_in_a_subfolder_does_not_grow_at_the_top() {
    let top = setup("subfolder");
    let sub = Places {
        cwd: top.places.cwd.join("src"),
        ..top.places.clone()
    };
    assert_eq!(sub.project(), top.places.project());
    let save = Rules::load(&sub).offer(&edit("a.rs"), DEFAULT);
    assert_eq!(save, ["Edit(/src/**)"]);
    remember(&sub, &save).expect("saved");
    let judged = |p: &Places, f: &str| Rules::load(p).judge(&edit(f), DEFAULT);
    assert_eq!(judged(&sub, "a.rs"), Ruling::Allow);
    assert_eq!(judged(&top.places, "src/a.rs"), Ruling::Allow);
    assert_eq!(judged(&top.places, "a.rs"), Ruling::Open);
}

#[test]
fn a_folder_rule_leaves_env_files_to_rules_that_name_them() {
    let s = setup("env");
    let outside = s.places.cwd.with_file_name("x");
    std::fs::create_dir_all(&outside).expect("made");
    let file = |name: &str| outside.join(name).to_string_lossy().into_owned();
    let folder = format!("Read({}/**)", written(&outside));
    let near = format!("Edit({}/**)", written(&outside));
    let broad = [
        "Read", "Read(**)", "Edit", "Edit(**)", "Write", &folder, &near,
    ];
    s.global(&json(&broad, &[], &[]));
    assert_eq!(s.judge(&read(&file("notes"))), Ruling::Allow);
    assert_eq!(s.judge(&read(&file(".env.example"))), Ruling::Allow);
    for name in [".env", ".ENV", ".env.local", "sub/.env"] {
        assert_eq!(s.judge(&read(&file(name))), Ruling::Open, "{name}");
        assert_eq!(s.judge(&edit(&file(name))), Ruling::Open, "{name}");
    }
    assert_eq!(s.judge(&edit(".env")), Ruling::Open);
    assert_eq!(s.run("cat < .env"), Ruling::Open);
    for rule in [
        "Read(.env)".to_string(),
        "Read(**/.env)".to_string(),
        format!("Read({}/.env)", written(&outside)),
        format!("Read({}/**/.env*)", written(&outside)),
    ] {
        s.global(&json(&[&rule], &[], &[]));
        let path = if rule.contains("//") {
            file(".env")
        } else {
            ".env".into()
        };
        assert_eq!(s.judge(&read(&path)), Ruling::Allow, "{rule}");
        assert_eq!(s.judge(&edit(&path)), Ruling::Open, "{rule}");
    }
    s.global(&json(&["Read(**/.env.local)", "Edit(.env)"], &[], &[]));
    assert_eq!(s.judge(&read(".env.local")), Ruling::Allow);
    assert_eq!(s.judge(&read(".env")), Ruling::Open);
    assert_eq!(s.judge(&edit("src/.env")), Ruling::Allow);
}

#[test]
fn p_on_an_env_file_offers_exactly_that_file() {
    let s = setup("env-offer");
    for req in [read(".env"), edit(".env"), edit("src/.env.local")] {
        let save = s.offer(&req);
        let path = match &req.acts[0] {
            Act::Read { path, .. } | Act::Edit { path, .. } => path.clone(),
            _ => String::new(),
        };
        let name = written(&s.places.cwd.join(path));
        assert_eq!(save.len(), 1, "{req:?}: {save:?}");
        assert!(save[0].ends_with(&format!("({name})")), "{save:?} {name}");
    }
}
