//! The `V` implementation of the chat view: key handling, the demo scenarios for `--dump` and drawing a frame.

use super::geo::Geo;
use super::input::{draw_input, draw_rule, wrapped};
use super::logo::draw_logo;
use crate::*;

/// What Enter does with the slash menu open: the input to use and whether to run it now.
/// A row the user moved to wins and runs. Otherwise what was typed is kept and run when it names a menu
/// entry exactly or is no prefix of any entry (only a substring match, so `/skills` must not become
/// `/reload-skills`); a partial name (`/sta`) and a bare `/` only complete to the top row, so a skill the
/// user did not see picked (`/ru` → `/run`) never starts on its own.
fn enter_text(typed: &str, m: &[(String, String)], ms: usize) -> (String, bool) {
    let q = typed.strip_prefix('/').unwrap_or(typed);
    let sel = ms.min(m.len().saturating_sub(1));
    let keep = !q.is_empty()
        && ms == 0
        && (m.iter().any(|x| x.0 == q) || !m.iter().any(|x| x.0.starts_with(q)));
    if keep || m.is_empty() {
        (typed.to_string(), true)
    } else {
        (format!("/{}", m[sel].0), ms > 0)
    }
}

impl V for V1 {
    fn key(&mut self, k: &Ke, a: &mut App) -> bool {
        if a.over() {
            return false;
        }
        let am = atm(a);
        if !am.is_empty() && a.rw.is_none() && a.pk.is_none() && a.tk.is_none() {
            let sel = a.ms.min(am.len() - 1);
            match k.code {
                K::Up => {
                    a.ms = sel.saturating_sub(1);
                    return true;
                }
                K::Down => {
                    a.ms = (sel + 1).min(am.len() - 1);
                    return true;
                }
                K::Tab | K::Right | K::Enter if k.modifiers.is_empty() => {
                    a.atpick(&am[sel]);
                    return true;
                }
                K::Esc => {
                    a.fhide = a.attok().map(|x| x.1);
                    return true;
                }
                _ => {}
            }
        }
        let m = menu(a);
        if !m.is_empty() && a.rw.is_none() && a.rs.is_none() {
            let sel = a.ms.min(m.len() - 1);
            match k.code {
                K::Up => {
                    a.ms = sel.saturating_sub(1);
                    return true;
                }
                K::Down => {
                    a.ms = (sel + 1).min(m.len() - 1);
                    return true;
                }
                K::Tab | K::Right => {
                    a.inp = format!("/{} ", m[sel].0);
                    a.cur = a.inp.chars().count();
                    a.ms = 0;
                    return true;
                }
                // A bare `/` has not picked anything yet: Enter keeps the menu open
                // unless the user moved the selection (`a.ms > 0`) onto an entry.
                K::Enter if k.modifiers.is_empty() && a.inp == "/" && a.ms == 0 => return true,
                K::Enter if k.modifiers.is_empty() => {
                    let (t, run) = enter_text(&a.inp, &m, a.ms);
                    a.inp = if run { t } else { format!("{t} ") };
                    a.cur = a.inp.chars().count();
                    a.ms = 0;
                    if run {
                        a.submit();
                    }
                    return true;
                }
                K::Esc => {
                    a.mhide = Some(a.inp.clone());
                    return true;
                }
                _ => {}
            }
        }
        let end = a.cur == a.inp.chars().count();
        if matches!(k.code, K::Tab | K::Right) && end && a.rw.is_none() {
            if let Some((r, _)) = ghost(a) {
                a.inp.push_str(&r);
                a.inp.push(' ');
                a.cur = a.inp.chars().count();
                return true;
            }
            if a.inp.is_empty()
                && let Some(x) = a.sug.take()
            {
                a.inp = x;
                a.cur = a.inp.chars().count();
                return true;
            }
            return k.code == K::Tab;
        }
        false
    }

    fn scen(&mut self, s: &str, a: &mut App) {
        match s {
            "plan" => a.mode = 2,
            "byp" => a.mode = 4,
            "morph" => {
                a.mode = 3;
                a.t = 5;
                a.tm = 1;
            }
            _ => {}
        }
        if s == "tasks" || s == "taskd" {
            let mk = |kind: u8,
                      desc: &str,
                      st: u8,
                      t0: u64,
                      t1: u64,
                      tools: u64,
                      toks: u64,
                      out: &str,
                      acts: &[&str]| Task {
                id: desc.into(),
                kind,
                desc: desc.into(),
                st,
                t0,
                t1,
                tool: String::new(),
                last: acts.last().map(|x| x.to_string()).unwrap_or_default(),
                tools,
                toks,
                out: out.into(),
                acts: acts.iter().map(|x| x.to_string()).collect(),
                ..Default::default()
            };
            a.tasks = vec![
                mk(
                    0,
                    "cargo watch -x test",
                    0,
                    1,
                    0,
                    0,
                    0,
                    "running 14 tests\ntest feed::tick ... ok\ntest swipe::snap ... ok\ntest result: ok. 14 passed",
                    &[],
                ),
                mk(
                    1,
                    "tail -f logs/app.log | grep ERROR",
                    0,
                    1,
                    0,
                    0,
                    0,
                    "",
                    &[],
                ),
                mk(
                    2,
                    "explore: where is the feed rendered",
                    0,
                    1,
                    0,
                    14,
                    32100,
                    "",
                    &["grep render  src", "read src/feed.rs", "read src/ui/mod.rs"],
                ),
                mk(3, "review-changes", 1, 1, 400, 0, 0, "", &[]),
            ];
            a.t = a.t.max(900);
            a.tk = Some((if s == "taskd" { 0 } else { 2 }, s == "taskd"));
        }
        if s == "agents" {
            let ag = |desc: &str, st: u8, t0: u64, tools: u64, toks: u64, last: &str| Task {
                id: desc.into(),
                kind: 2,
                desc: desc.into(),
                st,
                t0,
                t1: if st == 0 { 0 } else { t0 + 300 },
                last: last.into(),
                tools,
                toks,
                ..Default::default()
            };
            a.tasks = vec![
                ag(
                    "research: VTE clipboard support",
                    1,
                    10,
                    9,
                    21400,
                    "read vte docs",
                ),
                ag(
                    "research: OSC 8 hyperlinks",
                    0,
                    10,
                    6,
                    15800,
                    "WebFetch gitlab.gnome.org/GNOME/vte",
                ),
                ag(
                    "research: wl-clipboard on GNOME",
                    0,
                    12,
                    3,
                    7100,
                    "WebSearch wl-copy mutter data-control",
                ),
                Task {
                    id: "sh".into(),
                    kind: 0,
                    desc: "cargo build --release".into(),
                    st: 0,
                    t0: 30,
                    ..Default::default()
                },
                Task {
                    id: "wf".into(),
                    kind: 3,
                    desc: "review the changes".into(),
                    name: "deep-research".into(),
                    st: 0,
                    t0: 20,
                    wf: vec![(1, 1), (2, 1), (3, 0), (4, 0), (5, 0)],
                    phase: "Verify".into(),
                    tools: 31,
                    toks: 88200,
                    ..Default::default()
                },
            ];
            a.t = a.t.max(900);
        }
        if s == "chat" {
            let tl = |k: Tk, nm: &str, ar: &str, sum: &str, st: St, body: Vec<Ln>| {
                B::Tl(noname::Tool {
                    k,
                    nm: nm.into(),
                    a: ar.into(),
                    sum: sum.into(),
                    body,
                    st,
                    t0: 1,
                    t1: 2,
                })
            };
            let p = |x: &[&str]| x.iter().map(|s| Ln::P(s.to_string())).collect::<Vec<_>>();
            a.bs = vec![
                B::U("compare the three renderers and run the tests".into(), String::new()),
                B::T("Here is the comparison:\n\n| renderer | fps | memory | notes |\n|---|---:|---:|---|\n| ratatui | 60 | 2.1 MB | diffing backend, **fast** on large buffers |\n| crossterm raw | 30 | 1.4 MB | no diffing, writes every cell each frame which flickers in some terminals |\n| notcurses | 120 | 8.9 MB | `C` dependency |\n\nTests next.".into()),
                tl(Tk::Task, "agent", "explore: where is the feed rendered", "14 tools · 32.1k tok · 45s", St::Ok, p(&["grep render  src", "read src/feed.rs"])),
                tl(Tk::Task, "agent", "research: wl-clipboard on GNOME", "", St::Run, p(&["web wl-copy mutter data-control", "read docs/clip.md", "bash rg -n clipboard src", "web gitlab.gnome.org/GNOME/mutter/-/issues/524", "read src/img.rs"])),
                tl(Tk::Bash, "bash", "cargo test --release 2>&1 | tail -20", "test result: ok. 14 passed; 0 failed", St::Ok, p(&["running 14 tests", "test feed::tick ... ok", "test swipe::snap ... ok", "test swipe::fling ... ok", "test md::table ... ok", "test result: ok. 14 passed; 0 failed"])),
                tl(Tk::Bash, "bash", "git status --short", "ok", St::Ok, p(&[" M src/main.rs", " M src/lib.rs"])),
                tl(Tk::Bash, "bash", "cargo build --release", "", St::Run, vec![]),
            ];
            a.t = a.t.max(900);
        }
        if s == "slash" {
            a.inp = "/co".into();
            a.cur = 3;
        }
    }

    fn draw(&mut self, f: &mut Frame, a: &App) {
        let ar = f.area();
        // the frame needs 7 rows (input, status and borders) and some width
        if ar.height < 7 || ar.width < 24 {
            draw_too_small(f, ar);
            return;
        }
        let w = (ar.width as usize).saturating_sub(6);
        let inp = wrapped(a, w - 2);
        let mut bt = beside(a, w);
        let extra = panels(a, w, ar.height);
        let g = Geo::new(a, ar, w, inp.0.len(), extra.len(), bt.len());
        cut(&mut bt, g.bwh as usize);
        if let Some(at) = g.logo {
            draw_logo(f, a, at);
        }
        self.draw_chat(f, a, &g);
        f.render_widget(
            Paragraph::new(fit_panel(extra, g.eh as usize)),
            g.col(g.ey, g.eh),
        );
        draw_rule(f, a, &g);
        draw_input(f, a, &g, &inp);
        f.render_widget(Paragraph::new(bt), g.col(g.bty, g.bwh));
        self.draw_status(f, a, &g);
        self.lt = a.t;
        let now = self.bg.as_ref().map(|b| match b {
            Ok(b) => b.name,
            Err(k) => *k,
        });
        if now != a.bgw {
            self.bg = a.bgw.map(|k| {
                // lint-allow(flattened-error): a frame has no caller to hand the error to; it goes whole into the message for the chat
                noname::bg::Bg::new(k, ar.height, ar.width).map_err(|e| {
                    report(format!("background {k} did not start: {e}"));
                    k
                })
            });
        }
        if a.msel.is_some() || a.csel.is_some() {
            *a.txt.borrow_mut() = Some(f.buffer_mut().clone());
        }
        if let Some(Ok(b)) = &mut self.bg {
            b.paint(f.buffer_mut(), a.t);
        }
    }
}

/// Says on one line that the window is too small, instead of drawing past its edge.
fn draw_too_small(f: &mut Frame, ar: Rect) {
    let t = if ar.height < 7 {
        "noname: make the window taller"
    } else {
        "noname: wider"
    };
    let t: String = t.chars().take(ar.width as usize).collect();
    f.render_widget(
        Paragraph::new(Span::styled(t, st(MU()))),
        Rect {
            height: ar.height.min(1),
            ..ar
        },
    );
}

/// The lines on the far side of the input: the btw answer and the running agents.
fn beside(a: &App, w: usize) -> Vec<Line<'static>> {
    let mut v: Vec<Line<'static>> = vec![];
    if let Some(b) = &a.btw {
        v.push(Line::from(vec![
            pad(2),
            Span::styled("btw  ", st(L2()).bold()),
            Span::styled(b.q.clone(), st(MU())),
        ]));
        let m = Md {
            live: !b.done(),
            ..mdt()
        };
        for l in md(&b.a, w - 9, &m) {
            let mut sp = vec![pad(7)];
            sp.extend(l.spans);
            v.push(Line::from(sp));
        }
        if !b.done() {
            tail_nz(&mut v, a, 77);
        }
    }
    if a.tk.is_none() {
        agents(&mut v, a, w);
    }
    v
}

/// Shortens `v` to `h` lines, the last one saying how many are missing.
fn cut(v: &mut Vec<Line<'static>>, h: usize) {
    if v.len() <= h {
        return;
    }
    let more = v.len() - h + 1;
    v.truncate(h.saturating_sub(1));
    if h > 0 {
        v.push(Line::from(vec![
            pad(2),
            Span::styled(format!("↓ {more} more"), st(FA())),
        ]));
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    fn press(a: &mut App, c: K) -> String {
        let mut v = V1 {
            db: [0.0; 3],
            lt: 0,
            sf: 0.0,
            bg: None,
            sh: Sheet::default(),
        };
        let k = Ke::new(c, M::NONE);
        if !v.key(&k, a) {
            a.key(k);
        }
        a.inp.clone()
    }

    #[test]
    fn the_arrows_walk_past_commands_and_files_in_the_history() {
        let mut a = App::new();
        a.hist = vec!["first".into(), "/co".into(), "see @sr".into()];
        a.fsug = vec!["src/".into(), "src/ui/".into()];
        assert_eq!(press(&mut a, K::Up), "see @sr");
        assert_eq!(press(&mut a, K::Up), "/co");
        assert_eq!(press(&mut a, K::Up), "first");
        assert_eq!(press(&mut a, K::Down), "/co");
        // changing it opens the menu again
        assert!(menu(&a).is_empty());
        assert_eq!(press(&mut a, K::Char('n')), "/con");
        assert!(!menu(&a).is_empty());
        press(&mut a, K::Down);
        assert_eq!((a.inp.as_str(), a.ms), ("/con", 1));
    }
}

#[cfg(test)]
mod enter_tests {
    use super::enter_text;

    fn m(v: &[&str]) -> Vec<(String, String)> {
        v.iter().map(|c| (c.to_string(), String::new())).collect()
    }

    #[test]
    fn exact_name_is_kept_and_runs() {
        let l = m(&["status", "statusline"]);
        assert_eq!(enter_text("/status", &l, 0), ("/status".into(), true));
    }

    #[test]
    fn substring_only_match_keeps_typed_text() {
        let l = m(&["reload-skills"]);
        assert_eq!(enter_text("/skills", &l, 0), ("/skills".into(), true));
    }

    #[test]
    fn partial_name_and_bare_slash_only_complete_to_the_top_row() {
        let l = m(&["run", "rules"]);
        assert_eq!(enter_text("/ru", &l, 0), ("/run".into(), false));
        assert_eq!(enter_text("/", &l, 0), ("/run".into(), false));
    }

    #[test]
    fn a_row_the_user_moved_to_wins_and_runs() {
        let l = m(&["status", "statusline"]);
        assert_eq!(enter_text("/status", &l, 1), ("/statusline".into(), true));
        assert_eq!(enter_text("/sta", &l, 1), ("/statusline".into(), true));
    }
}

#[cfg(test)]
mod bg_tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn a_background_that_does_not_start_is_not_started_on_every_frame() {
        let mut a = App::new();
        // no program has this name, so it fails like one that cannot run
        a.bgw = Some("noname-test-no-such-background");
        let mut v = V1 {
            db: [0.0; 3],
            lt: 0,
            sf: 0.0,
            bg: None,
            sh: Sheet::default(),
        };
        let mut t = Terminal::new(TestBackend::new(80, 24)).expect("the test backend cannot fail");
        t.draw(|f| v.draw(f, &a))
            .expect("the test backend cannot fail");
        assert!(matches!(v.bg, Some(Err("noname-test-no-such-background"))));
        // another background is a real change and gets its own start
        a.bgw = Some("stars");
        t.draw(|f| v.draw(f, &a))
            .expect("the test backend cannot fail");
        assert!(matches!(&v.bg, Some(Ok(b)) if b.name == "stars"));
    }
}
