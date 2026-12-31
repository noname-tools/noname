use std::time::Instant;

use super::*;
use crate::B;
use crate::snap::tests::Folder;

fn changes(f: &Folder) -> Value {
    compute(&f.place(), Some(Ok(None))).expect("the changes")
}

fn labels(d: &Value) -> Vec<String> {
    let mut v: Vec<String> = rows(d)
        .into_iter()
        .map(|(label, change, _)| format!("{label}  {change}"))
        .collect();
    v.sort();
    v
}

fn text(d: &Value, path: &str) -> Vec<String> {
    crate::difflines(Some(d), path)
        .into_iter()
        .map(|(c, l)| if c == '@' { l } else { format!("{c}{l}") })
        .collect()
}

fn repo(tag: &str) -> Folder {
    let f = Folder::new(tag);
    f.git(&["init", "-q"]);
    f.write("a.txt", "one\ntwo\n");
    f.write("staged.txt", "old\n");
    f.write("gone.txt", "bye\n");
    f.write(".gitignore", "*.log\n");
    f.git(&["add", "."]);
    f.git(&["commit", "-qm", "first"]);
    f
}

#[test]
fn a_repository_shows_what_differs_from_head() {
    let f = repo("diff-repo");
    f.write("a.txt", "one\n2\n");
    f.write("staged.txt", "new\n");
    f.git(&["add", "staged.txt"]);
    f.remove("gone.txt");
    f.write("made/new.txt", "x\ny\n");
    f.write("x.log", "ignored");
    f.write("blob", "a\0b");
    let index = std::fs::read(f.path(".git/index")).expect("index");
    let d = changes(&f);
    assert_eq!(
        labels(&d),
        [
            "a.txt  +1 -1",
            "blob  new  binary",
            "gone.txt  deleted  +0 -1",
            "made/new.txt  new  +2 -0",
            "staged.txt  +1 -1",
        ]
    );
    assert_eq!(text(&d, "a.txt"), ["@@ -1,2 +1,2 @@", " one", "-two", "+2"]);
    assert_eq!(text(&d, "made/new.txt"), ["@@ -0,0 +1,2 @@", "+x", "+y"]);
    assert_eq!(text(&d, "blob"), [" no diff text"]);
    assert_eq!(d["stats"]["linesAdded"], 4);
    assert_eq!(
        std::fs::read(f.path(".git/index")).expect("index"),
        index,
        "the user's index is not written"
    );
}

#[test]
fn drivers_of_the_repository_do_not_run() {
    let f = repo("diff-driver");
    f.git(&["config", "diff.external", "noname-no-such-driver"]);
    f.git(&["config", "diff.own.textconv", "noname-no-such-filter"]);
    f.git(&["config", "diff.noprefix", "true"]);
    f.write(".gitattributes", "a.txt diff=own\n");
    f.write("a.txt", "changed\n");
    assert!(labels(&changes(&f)).contains(&"a.txt  +1 -2".to_string()));
}

#[test]
fn a_repository_without_a_commit_lists_everything() {
    let f = Folder::new("diff-empty");
    f.git(&["init", "-q"]);
    f.write("staged", "1\n");
    f.git(&["add", "staged"]);
    f.write("loose", "2\n");
    assert_eq!(
        labels(&changes(&f)),
        ["loose  new  +1 -0", "staged  added  +1 -0"]
    );
}

#[test]
fn a_touched_file_with_the_same_text_is_not_a_change() {
    let f = repo("diff-touched");
    f.write("a.txt", "one\ntwo\n");
    assert_eq!(labels(&changes(&f)), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn a_changed_type_and_mode_are_listed_once() {
    use std::os::unix::fs::PermissionsExt;
    let f = repo("diff-type");
    f.remove("gone.txt");
    std::os::unix::fs::symlink("a.txt", f.path("gone.txt")).expect("link");
    std::fs::set_permissions(f.path("a.txt"), std::fs::Permissions::from_mode(0o755))
        .expect("chmod");
    f.write("staged.txt", "after\n");
    assert_eq!(
        labels(&changes(&f)),
        [
            "a.txt  +0 -0",
            "gone.txt  type changed  +1 -1",
            "staged.txt  +1 -1"
        ]
    );
}

#[test]
fn big_changes_are_cut() {
    let f = repo("diff-cut");
    let lines = "x\n".repeat(MAX_LINES + 5);
    f.write("many", &lines);
    let mut p = f.place();
    p.max_bytes = 1 << 20;
    let d = compute(&p, None).expect("the changes");
    assert_eq!(labels(&d), [format!("many  new  +{} -0", MAX_LINES + 5)]);
    let t = text(&d, "many");
    assert_eq!(t.len(), MAX_LINES + 2);
    assert_eq!(
        t.last().map(String::as_str),
        Some(" … 5 more lines not shown")
    );
    assert_eq!(
        labels(&changes(&f)),
        ["many  new  binary"],
        "over the size limit"
    );
}

#[test]
fn outside_a_repository_the_first_snapshot_is_compared() {
    let f = Folder::new("diff-plain");
    f.write("a", "old\n");
    let p = f.place();
    let budget = Budget::new(LIMIT);
    let id = Shadow::open(&p, &budget)
        .and_then(|s| s.snapshot(&budget))
        .expect("a snapshot");
    f.write("a", "new\n");
    f.write("b", "made\n");
    let d = compute(&p, Some(Ok(Some(id)))).expect("the changes");
    assert_eq!(labels(&d), ["a  +1 -1", "b  added  +1 -0"]);
    assert_eq!(text(&d, "a"), ["@@ -1,1 +1,1 @@", "-old", "+new"]);
    assert!(labels(&changes(&f)).is_empty(), "nothing was sent yet");
    assert_eq!(
        compute(&p, Some(Err(Fail::Folder))),
        Err("this is not a git repository and this is your home folder or above it".into())
    );
    assert_eq!(
        compute(&p, None),
        Err("this is not a git repository".into())
    );
}

#[test]
fn without_git_the_diff_says_so() {
    let f = Folder::new("diff-nogit");
    let mut p = f.place();
    p.git = None;
    assert_eq!(compute(&p, None), Err("git is not installed".into()));
}

fn app(f: &Folder) -> App {
    let e = crate::engine::by_name("codex", vec![]).expect("codex");
    let mut a = App::with_engine(e).expect("app");
    a.snaps.place = Some(f.place());
    a
}

fn settle(a: &mut App) {
    let t = Instant::now();
    while a.dfq.is_some() {
        assert!(t.elapsed() < LIMIT);
        a.step();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_command_lists_the_changes_on_another_engine() {
    let f = repo("diff-command");
    f.write("a.txt", "one\n");
    let mut a = app(&f);
    assert!(a.cmds().iter().any(|c| c.0 == "diff"));
    a.cmd("diff");
    assert!(
        a.pk.as_ref()
            .is_some_and(|p| p.kind == 3 && p.items.is_empty())
    );
    settle(&mut a);
    let p = a.pk.as_ref().expect("the list");
    assert_eq!(p.title, "diff  1 files  +0 -1");
    assert_eq!(p.items, [("a.txt".into(), "+0 -1".into(), "a.txt".into())]);
}

#[test]
fn no_changes_and_a_closed_list_leave_the_screen_alone() {
    let f = repo("diff-none");
    let mut a = app(&f);
    a.cmd("diff");
    settle(&mut a);
    assert!(a.pk.is_none());
    assert_eq!(a.toast.as_ref().map(|t| t.0.as_str()), Some("no changes"));
    f.write("a.txt", "changed");
    a.cmd("diff");
    a.pk = None;
    settle(&mut a);
    assert!(a.pk.is_none());
}

#[test]
fn when_claude_cannot_answer_noname_does_or_says_what_claude_said() {
    let f = repo("diff-instead");
    f.write("a.txt", "one\n");
    let mut a = app(&f);
    let open = |a: &mut App| {
        a.pk = Some(Pk {
            kind: 3,
            ..Default::default()
        });
        a.diff_instead("claude said no".into());
        settle(a);
    };
    open(&mut a);
    assert_eq!(a.pk.as_ref().map(|p| p.items.len()), Some(1));
    a.snaps.place = Some(Folder::new("diff-instead-plain").place());
    open(&mut a);
    assert!(a.pk.is_none());
    assert!(matches!(a.bs.last(), Some(B::Err(t)) if t == "claude said no"));
    a.bs.clear();
    a.diff_instead("claude said no".into());
    settle(&mut a);
    assert!(
        matches!(a.bs.last(), Some(B::Err(t)) if t == "claude said no"),
        "also with the list closed"
    );
}
