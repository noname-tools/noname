//! The `V` implementation of the chat view: key handling, the demo scenarios for `--dump` and drawing a frame.

use crate::*;

impl V for V1 {
    fn key(&mut self, k: &Ke, a: &mut App) -> bool {
        if a.fs.is_some() {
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
                K::Enter if k.modifiers.is_empty() => {
                    a.inp = format!("/{}", m[sel].0);
                    a.cur = a.inp.chars().count();
                    a.ms = 0;
                    a.submit();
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
        // the frame needs 7 rows (input, status and borders) and some width; below that
        // say so on one line instead of drawing past the edge
        if ar.height < 7 || ar.width < 24 {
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
            return;
        }
        let w = (ar.width as usize).saturating_sub(6);
        let x0 = ar.x + (ar.width - w as u16) / 2;
        let iw = w - 2;
        let (il, (cx, cy)) = match &a.fs {
            Some((q, _)) => (
                vec![q.clone()],
                (unicode_width::UnicodeWidthStr::width(q.as_str()), 0),
            ),
            None => inwrap(&a.inp, a.cur, iw),
        };
        let ih = il.len().clamp(1, (ar.height as usize / 3).max(8));
        let mut extra: Vec<Line<'static>> = vec![];
        let mut bt: Vec<Line<'static>> = vec![];
        if let Some(b) = &a.btw {
            let l = vec![
                pad(2),
                Span::styled("btw  ", st(L2()).bold()),
                Span::styled(b.q.clone(), st(MU())),
            ];
            bt.push(Line::from(l));
            for l in md(&b.a, w - 9, &mdt()) {
                let mut sp = vec![pad(7)];
                sp.extend(l.spans);
                bt.push(Line::from(sp));
            }
            if !b.done() {
                tail_nz(&mut bt, a, 77);
            }
        }
        if a.tk.is_none() {
            agents(&mut bt, a, w);
        }
        let bwh = bt.len() as u16;
        if let Some((sel, opt)) = a.rw {
            let us = a.users();
            let n = us.len();
            let lo = sel.saturating_sub(6).min(n.saturating_sub(7));
            extra.push(Line::from(Span::styled("rewind", st(L2()).bold())));
            for (j, &bi) in us.iter().enumerate().skip(lo).take(7) {
                let t = match a.bs.get(bi) {
                    Some(B::U(t, _)) => t.lines().next().unwrap_or("").to_string(),
                    _ => String::new(),
                };
                let t: String = if t.chars().count() > w - 8 {
                    t.chars().take(w - 9).collect::<String>() + "…"
                } else {
                    t
                };
                let on = j == sel;
                extra.push(Line::from(vec![
                    Span::styled(if on { "› " } else { "  " }, st(LI()).bold()),
                    Span::styled(t, if on { st(WH()).bold() } else { st(MU()) }),
                ]));
                if on && let Some(o) = opt {
                    let mut sp = vec![pad(4)];
                    for (k, l) in ["code + conversation", "conversation", "code"]
                        .iter()
                        .enumerate()
                    {
                        if k > 0 {
                            sp.push(pad(4));
                        }
                        if k == o {
                            sp.push(Span::styled(format!("[ {l} ]"), st(LI()).bold()));
                        } else {
                            sp.push(Span::styled(format!("  {l}  "), st(FA())));
                        }
                    }
                    extra.push(Line::from(sp));
                }
            }
            extra.push(Line::default());
        }
        let am = atm(a);
        if !am.is_empty() && a.rw.is_none() {
            let sel = a.ms.min(am.len() - 1);
            let lo = sel.saturating_sub(5).min(am.len().saturating_sub(6));
            for (j, pth) in am.iter().enumerate().skip(lo).take(6) {
                let on = j == sel;
                let (d, b) = match pth.trim_end_matches('/').rsplit_once('/') {
                    Some((d, b)) => (
                        format!("{d}/"),
                        format!("{b}{}", if pth.ends_with('/') { "/" } else { "" }),
                    ),
                    None => (String::new(), pth.clone()),
                };
                extra.push(Line::from(vec![
                    Span::styled(if on { "› " } else { "  " }, st(LI()).bold()),
                    Span::styled("@", st(FA())),
                    Span::styled(d, st(if on { MU() } else { FA() })),
                    Span::styled(b, if on { st(WH()).bold() } else { st(L2()) }),
                ]));
            }
            extra.push(Line::default());
        }
        let mm = menu(a);
        if !mm.is_empty() && a.rw.is_none() {
            let sel = a.ms.min(mm.len() - 1);
            let lo = sel.saturating_sub(5).min(mm.len().saturating_sub(6));
            let cw = mm
                .iter()
                .skip(lo)
                .take(6)
                .map(|x| x.0.chars().count())
                .max()
                .unwrap_or(0)
                .min(36)
                + 3;
            for (j, (c, d)) in mm.iter().enumerate().skip(lo).take(6) {
                let on = j == sel;
                let c: String = c.chars().take(36).collect();
                let dw = w.saturating_sub(cw + 4);
                let d: String = if d.chars().count() > dw {
                    d.chars().take(dw.saturating_sub(1)).collect::<String>() + "…"
                } else {
                    d.clone()
                };
                extra.push(Line::from(vec![
                    Span::styled(if on { "› " } else { "  " }, st(LI()).bold()),
                    Span::styled(
                        format!("/{c:<w$}", w = cw - 1),
                        if on { st(WH()).bold() } else { st(L2()) },
                    ),
                    Span::styled(d, st(if on { MU() } else { FA() })),
                ]));
            }
            if mm.len() > 6 {
                extra.push(Line::from(Span::styled(
                    format!("  {} more", mm.len() - 6),
                    st(FA()),
                )));
            }
            extra.push(Line::default());
        }
        if let Some(q) = &a.qa {
            let c = &q.qs[q.i];
            let hd = vec![Span::styled(
                if c.h.is_empty() {
                    "question".to_string()
                } else {
                    c.h.to_lowercase()
                },
                st(L2()).bold(),
            )];
            let rt = if q.qs.len() > 1 {
                vec![Span::styled(
                    format!("{}/{}", q.i + 1, q.qs.len()),
                    st(FA()),
                )]
            } else {
                vec![]
            };
            extra.push(lr(hd, rt, w));
            extra.push(Line::from(Span::styled(c.q.clone(), st(WH()).bold())));
            extra.push(Line::default());
            let lw = c
                .opts
                .iter()
                .map(|o| o.0.chars().count())
                .max()
                .unwrap_or(0)
                .min(40)
                + 3;
            for (j, (l, d)) in c.opts.iter().enumerate() {
                let on = j == q.sel;
                let mut sp = vec![Span::styled(if on { "› " } else { "  " }, st(LI()).bold())];
                if c.multi {
                    sp.push(Span::styled(
                        if q.pick[j] { "[x] " } else { "[ ] " },
                        st(if q.pick[j] { GR() } else { FA() }),
                    ));
                } else {
                    sp.push(Span::styled(format!("{}  ", j + 1), st(FA())));
                }
                let l: String = l.chars().take(40).collect();
                sp.push(Span::styled(
                    format!("{l:<lw$}"),
                    if on { st(WH()).bold() } else { st(FG()) },
                ));
                let dw = w.saturating_sub(lw + 10);
                let d: String = if d.chars().count() > dw {
                    d.chars().take(dw.saturating_sub(1)).collect::<String>() + "…"
                } else {
                    d.clone()
                };
                sp.push(Span::styled(d, st(if on { MU() } else { FA() })));
                extra.push(Line::from(sp));
            }
            let on = q.sel == c.opts.len();
            extra.push(Line::from(vec![
                Span::styled(if on { "› " } else { "  " }, st(LI()).bold()),
                Span::styled(if c.multi { "    " } else { "   " }, st(FA())),
                Span::styled("other", if on { st(WH()).bold() } else { st(MU()) }),
            ]));
            extra.push(Line::default());
        }
        if let Some(sel) = a.ns {
            extra.push(Line::from(Span::styled("noname", st(L2()).bold())));
            let rows = a.nrows();
            let cw = rows.iter().map(|r| r.0.len()).max().unwrap_or(0) + 3;
            for (j, (k, v)) in rows.iter().enumerate() {
                let on = j == sel;
                extra.push(Line::from(vec![
                    Span::styled(if on { "› " } else { "  " }, st(LI()).bold()),
                    Span::styled(
                        format!("{k:<cw$}"),
                        if on { st(WH()).bold() } else { st(MU()) },
                    ),
                    Span::styled(v.clone(), st(if on { L2() } else { FA() })),
                ]));
            }
            extra.push(Line::default());
        }
        if let Some(p) = &a.pk {
            if p.kind == 5 {
                let mut bar = vec![Span::styled("Settings  ", st(L2()).bold())];
                for (i, t) in noname::usage_tabs().iter().enumerate() {
                    bar.push(if i == p.tab {
                        Span::styled(format!(" {t} "), st(WH()).bold().reversed())
                    } else {
                        Span::styled(format!(" {t} "), st(MU()))
                    });
                    bar.push(Span::raw(" "));
                }
                extra.push(Line::from(bar));
                extra.push(Line::default());
                let page: &[(char, String)] = p.pages.get(p.tab).map_or(&[], |x| x.as_slice());
                let hh = (ar.height as usize * 2 / 3).clamp(6, 30);
                for (c, l) in page.iter().skip(p.off).take(hh) {
                    match c {
                        // a row of buttons (`b`) or of dot separated names (`d`); the picked one starts with `*`
                        'b' | 'd' => {
                            let mut sp = vec![pad(2)];
                            for (i, n) in l.split('\t').enumerate() {
                                let (on, n) = match n.strip_prefix('*') {
                                    Some(x) => (true, x),
                                    None => (false, n),
                                };
                                if i > 0 {
                                    sp.push(Span::styled(
                                        if *c == 'd' { " · " } else { " " },
                                        st(FA()),
                                    ));
                                }
                                let txt = if *c == 'b' {
                                    format!(" {n} ")
                                } else {
                                    n.to_string()
                                };
                                sp.push(match (on, *c) {
                                    (true, 'b') => Span::styled(txt, st(WH()).bold().reversed()),
                                    (true, _) => Span::styled(txt, st(LI()).bold()),
                                    _ => Span::styled(txt, st(MU())),
                                });
                            }
                            extra.push(Line::from(sp));
                            continue;
                        }
                        // the year heat map: 4 label characters, then one cell per week; the oldest weeks drop out when narrow
                        'x' | 'z' => {
                            let cells: Vec<char> = l.chars().skip(4).collect();
                            let room = w.saturating_sub(8).max(8);
                            let cut = cells.len().saturating_sub(room);
                            let mut sp = vec![
                                pad(2),
                                Span::styled(l.chars().take(4).collect::<String>(), st(MU())),
                            ];
                            for ch in cells.iter().skip(cut) {
                                sp.push(match (*c, *ch) {
                                    ('z', ch) => Span::styled(ch.to_string(), st(MU())),
                                    (_, '.') => Span::styled("·", st(FA())),
                                    (_, ' ') => Span::raw(" "),
                                    (_, n) => Span::styled(
                                        "█",
                                        st(noname::heat(
                                            n.to_digit(10)
                                                .and_then(|d| u8::try_from(d).ok())
                                                .unwrap_or(1),
                                        )),
                                    ),
                                });
                            }
                            extra.push(Line::from(sp));
                            continue;
                        }
                        'l' => {
                            let mut sp = vec![pad(2), Span::styled("Less ", st(MU()))];
                            for n in 0..5u8 {
                                sp.push(if n == 0 {
                                    Span::styled("· ", st(FA()))
                                } else {
                                    Span::styled("█ ", st(noname::heat(n)))
                                });
                            }
                            sp.push(Span::styled("More", st(MU())));
                            extra.push(Line::from(sp));
                            continue;
                        }
                        _ => {}
                    }
                    let s = match c {
                        'h' => st(L2()).bold(),
                        'i' => st(L2()),
                        'w' => st(WH()),
                        'g' => st(GR()),
                        'y' => st(PK()),
                        'r' => st(RD()),
                        'f' => st(FA()),
                        _ => st(MU()),
                    };
                    let mut l = l.clone();
                    if l.chars().count() > w.saturating_sub(4) {
                        l = l.chars().take(w.saturating_sub(5)).collect::<String>() + "~";
                    }
                    extra.push(Line::from(vec![pad(2), Span::styled(l, s)]));
                }
                let more = if page.len() > p.off + hh {
                    format!("  ·  ↓ {} more", page.len() - p.off - hh)
                } else {
                    String::new()
                };
                extra.push(Line::from(Span::styled(
                    format!(
                        "  ←/→ tab  ·  ↑↓ scroll{}  ·  esc close{more}",
                        if p.tab == 3 {
                            "  ·  r range  ·  v view"
                        } else {
                            ""
                        }
                    ),
                    st(FA()),
                )));
            } else if p.kind == 4 {
                let sel = p.items.get(p.sel).map(|x| x.2.clone()).unwrap_or_default();
                extra.push(lr(
                    vec![
                        Span::styled("diff  ", st(L2()).bold()),
                        Span::styled(sel, st(WH()).bold()),
                    ],
                    vec![Span::styled(
                        format!("{}/{}", (p.off + 1).min(p.lines.len()), p.lines.len()),
                        st(FA()),
                    )],
                    w,
                ));
                let hh = (ar.height as usize / 2).clamp(6, 30);
                for (c, l) in p.lines.iter().skip(p.off).take(hh) {
                    let col = match c {
                        '+' => GR(),
                        '-' => RD(),
                        '@' => CY(),
                        _ => MU(),
                    };
                    let mut l = l.clone();
                    if l.chars().count() > w.saturating_sub(4) {
                        l = l.chars().take(w.saturating_sub(5)).collect::<String>() + "~";
                    }
                    if *c == '@' {
                        extra.push(Line::from(Span::styled(l, st(col))));
                    } else {
                        extra.push(Line::from(vec![
                            Span::styled(format!("{c} "), st(col)),
                            Span::styled(l, st(col)),
                        ]));
                    }
                }
            } else {
                extra.push(Line::from(Span::styled(p.title.clone(), st(L2()).bold())));
                if p.items.is_empty() {
                    extra.push(Line::from(
                        vec![pad(2)]
                            .into_iter()
                            .chain(noise(6, a.t, 610, &gd()))
                            .collect::<Vec<_>>(),
                    ));
                }
                let n = p.items.len();
                let lo = p.sel.saturating_sub(9).min(n.saturating_sub(10));
                let cw = p
                    .items
                    .iter()
                    .map(|x| x.0.chars().count())
                    .max()
                    .unwrap_or(0)
                    .min(48)
                    + 3;
                for (j, (l, rt, _)) in p.items.iter().enumerate().skip(lo).take(10) {
                    let on = j == p.sel;
                    let l: String = l.chars().take(48).collect();
                    let rc = if rt.contains("failed") || rt.contains("needs-auth") {
                        RD()
                    } else if rt.contains("connected") || rt.starts_with('+') {
                        GR()
                    } else {
                        FA()
                    };
                    extra.push(Line::from(vec![
                        Span::styled(if on { "› " } else { "  " }, st(LI()).bold()),
                        Span::styled(
                            format!("{l:<cw$}"),
                            if on { st(WH()).bold() } else { st(FG()) },
                        ),
                        Span::styled(rt.clone(), st(if on { MU() } else { rc })),
                    ]));
                }
            }
            extra.push(Line::default());
        }
        if let Some((sel, det)) = a.tk {
            let n = a.tasks.len();
            let sel = sel.min(n.saturating_sub(1));
            let tsec =
                |t: &Task| (if t.t1 > 0 { t.t1 } else { a.t }).saturating_sub(t.t0) as f32 / 30.0;
            let stx = |t: &Task| -> (String, Color) {
                match t.st {
                    0 => (dur(tsec(t)), CY()),
                    1 => (format!("done  {}", dur(tsec(t))), GR()),
                    2 => ("failed".into(), RD()),
                    _ => ("stopped".into(), FA()),
                }
            };
            let meta = |t: &Task| -> String {
                let mut m = vec![];
                if t.tools > 0 {
                    m.push(format!("{} tools", t.tools));
                }
                if t.toks > 0 {
                    m.push(format!("{:.1}k tok", t.toks as f32 / 1000.0));
                }
                m.join(" · ")
            };
            if !det {
                extra.push(lr(
                    vec![Span::styled("tasks", st(L2()).bold())],
                    vec![Span::styled(
                        format!("{}/{}", a.tasks.iter().filter(|t| t.st == 0).count(), n),
                        st(FA()),
                    )],
                    w,
                ));
                let lo = sel.saturating_sub(7).min(n.saturating_sub(8));
                for (j, t) in a.tasks.iter().enumerate().skip(lo).take(8) {
                    let on = j == sel;
                    let (sym, kn, _) = TKIND[t.kind as usize];
                    let (sx, sc) = stx(t);
                    let m = meta(t);
                    let rt = if m.is_empty() {
                        sx.clone()
                    } else {
                        format!("{m}   {sx}")
                    };
                    let dw = w.saturating_sub(rt.chars().count() + 18);
                    let d: String = if t.desc.chars().count() > dw {
                        t.desc
                            .chars()
                            .take(dw.saturating_sub(1))
                            .collect::<String>()
                            + "…"
                    } else {
                        t.desc.clone()
                    };
                    let mut l = vec![Span::styled(if on { "› " } else { "  " }, st(LI()).bold())];
                    if t.st == 0 {
                        l.push(Span::styled(
                            sym,
                            st(grad(&[LI(), CY()], pulse(a.t + j as u64 * 9, 45.0))).bold(),
                        ));
                    } else {
                        l.push(Span::styled(sym, st(if t.st == 2 { RD() } else { FA() })));
                    }
                    l.push(Span::styled(format!(" {kn:<11}"), st(MU())));
                    l.push(Span::styled(d, if on { st(WH()).bold() } else { st(FG()) }));
                    let mut rr = vec![];
                    if !m.is_empty() {
                        rr.push(Span::styled(format!("{m}   "), st(FA())));
                    }
                    rr.push(Span::styled(sx, st(sc)));
                    extra.push(lr(l, rr, w));
                }
            } else if let Some(t) = a.tasks.get(sel) {
                let (sym, kn, _) = TKIND[t.kind as usize];
                let (sx, sc) = stx(t);
                extra.push(lr(
                    vec![
                        Span::styled(format!("{sym} {kn}  "), st(L2()).bold()),
                        Span::styled(t.desc.clone(), st(WH()).bold()),
                    ],
                    vec![Span::styled(sx, st(sc))],
                    w,
                ));
                let m = meta(t);
                if !m.is_empty() {
                    extra.push(Line::from(Span::styled(m, st(FA()))));
                }
                extra.push(Line::default());
                let src: Vec<String> = if t.kind <= 1 {
                    t.out
                        .lines()
                        .filter(|l| !l.trim().is_empty())
                        .map(str::to_string)
                        .collect()
                } else if !t.acts.is_empty() {
                    t.acts.clone()
                } else {
                    t.last.lines().map(str::to_string).collect()
                };
                let hh = (ar.height as usize / 3).clamp(4, 14);
                if src.is_empty() {
                    extra.push(Line::from(Span::styled("  no output yet", st(FA()))));
                }
                for l in src
                    .iter()
                    .rev()
                    .take(hh)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                {
                    let mut l = l.clone();
                    if l.chars().count() > w.saturating_sub(6) {
                        l = l.chars().take(w.saturating_sub(7)).collect::<String>() + "~";
                    }
                    extra.push(Line::from(vec![
                        Span::styled("| ", st(FA())),
                        Span::styled(l, st(MU())),
                    ]));
                }
                if t.kind == 2 && !t.last.is_empty() && t.acts.last() != Some(&t.last) {
                    extra.push(Line::from(vec![
                        Span::styled("  ", st(FA())),
                        Span::styled(
                            t.last.lines().next().unwrap_or("").to_string(),
                            st(FG()).italic(),
                        ),
                    ]));
                }
            }
            extra.push(Line::default());
        }
        if let Some(sel) = a.pp {
            extra.push(Line::from(Span::styled(
                "default permission",
                st(L2()).bold(),
            )));
            for (j, m) in MODES.iter().enumerate() {
                let on = j == sel;
                extra.push(Line::from(vec![
                    Span::styled(if on { "› " } else { "  " }, st(LI()).bold()),
                    Span::styled(m.to_string(), if on { st(WH()).bold() } else { st(MU()) }),
                ]));
            }
            extra.push(Line::default());
        }
        if let Some((sel, _)) = a.tp {
            extra.push(Line::from(Span::styled("theme", st(L2()).bold())));
            for (j, t) in pal::all().iter().enumerate() {
                let on = j == sel;
                extra.push(Line::from(vec![
                    Span::styled(if on { "› " } else { "  " }, st(LI()).bold()),
                    Span::styled(t.name, if on { st(WH()).bold() } else { st(MU()) }),
                ]));
            }
            extra.push(Line::default());
        }
        if let Some((sel, _)) = a.bp {
            let v = noname::bg::avail();
            extra.push(Line::from(Span::styled("background", st(L2()).bold())));
            let lo = sel.saturating_sub(8).min(v.len().saturating_sub(9));
            for (j, k) in v.iter().enumerate().skip(lo).take(9) {
                let on = j == sel;
                extra.push(Line::from(vec![
                    Span::styled(if on { "› " } else { "  " }, st(LI()).bold()),
                    Span::styled(k.to_string(), if on { st(WH()).bold() } else { st(MU()) }),
                ]));
            }
            extra.push(Line::default());
        }
        if let Some((all, sel)) = &a.rs {
            let v = a.rhits();
            let sel = (*sel).min(v.len().saturating_sub(1));
            let hd = vec![
                Span::styled("resume", st(L2()).bold()),
                Span::styled("  ", st(FA())),
                Span::styled(
                    if a.rq.is_empty() {
                        "type to search".to_string()
                    } else {
                        a.rq.clone()
                    },
                    if a.rq.is_empty() { st(FA()) } else { st(WH()) },
                ),
            ];
            extra.push(lr(
                hd,
                vec![Span::styled(format!("{}/{}", v.len(), all.len()), st(FA()))],
                w,
            ));
            extra.push(Line::default());
            let lo = sel.saturating_sub(5).min(v.len().saturating_sub(6));
            for (j, (_, t, meta)) in v.iter().enumerate().skip(lo).take(6) {
                let on = j == sel;
                let tw = w.saturating_sub(4);
                let t: String = if t.chars().count() > tw {
                    t.chars().take(tw.saturating_sub(1)).collect::<String>() + "…"
                } else {
                    t.clone()
                };
                extra.push(Line::from(vec![
                    Span::styled(if on { "› " } else { "  " }, st(LI()).bold()),
                    Span::styled(t, if on { st(WH()).bold() } else { st(FG()) }),
                ]));
                extra.push(Line::from(vec![
                    pad(2),
                    Span::styled(meta.clone(), st(if on { MU() } else { FA() })),
                ]));
            }
            if v.is_empty() {
                extra.push(Line::from(Span::styled("  no match", st(FA()))));
            }
            extra.push(Line::default());
        }
        if a.stodo && !a.todo.is_empty() {
            for (s, t) in &a.todo {
                let (m, c) = match s {
                    2 => ("[x] ", GR()),
                    1 => ("[>] ", LI()),
                    _ => ("[ ] ", FA()),
                };
                extra.push(Line::from(vec![
                    Span::styled(m, st(c)),
                    Span::styled(t.clone(), st(if *s == 2 { MU() } else { FG() })),
                ]));
            }
            extra.push(Line::default());
        }
        let h = ar.height;
        let top_in = lay(0) == 1;
        let tvis = match lay(4) {
            0 => !a.bs.iter().any(|b| matches!(b, B::U(..))),
            1 => true,
            _ => false,
        };
        let tp = lay(3);
        let lgw = LOGO[0].chars().count();
        let tvis = tvis && w >= lgw + 4 && h >= 24;
        let rt = if tvis && (1..=3).contains(&tp) {
            5u16
        } else {
            0
        };
        let rb = if tvis && tp == 4 { 5u16 } else { 0 };
        // Fit everything in the window: the input, the panels above it (menus, pickers)
        // and the rows under it share what the frame leaves, so nothing is drawn past the
        // bottom (ratatui panics there). The body keeps up to 3 lines (1 while a panel is open); a panel that does not
        // fit scrolls to its selected row, rows under the input end with "↓ n more".
        let ih = ih.min(h.saturating_sub(6 + rt + rb) as usize).max(1);
        let room = h.saturating_sub(ih as u16 + 6 + rt + rb);
        // an open menu or picker gets the room first; the conversation keeps one line then
        let room = room - room.min(if extra.is_empty() { 3 } else { 1 });
        let eh = (extra.len() as u16).min(room);
        let extra = fit_panel(extra, eh as usize);
        let bwh = bwh.min(room - eh);
        if bt.len() > bwh as usize {
            let more = bt.len() - bwh as usize + 1;
            bt.truncate((bwh as usize).saturating_sub(1));
            if bwh > 0 {
                bt.push(Line::from(vec![
                    pad(2),
                    Span::styled(format!("↓ {more} more"), st(FA())),
                ]));
            }
        }
        let bh = h.saturating_sub(ih as u16 + bwh + eh + 6 + rt + rb);
        let (top, ey, ry, iy, bty) = if top_in {
            let iy = 2u16 + rt;
            let ry = iy + ih as u16;
            let bty = ry + 1;
            let ey = bty + bwh;
            (ey + eh + 1, ey, ry, iy, bty)
        } else {
            let top = 2u16 + rt;
            let ey = top + bh + 1;
            let ry = ey + eh;
            let iy = ry + 1;
            (top, ey, ry, iy, iy + ih as u16)
        };
        let sy = if top_in {
            h.saturating_sub(1)
        } else {
            bty + bwh + 1 + rb
        };
        let lgx = match tp {
            1 => x0,
            2 => x0 + (w - lgw.min(w)) as u16 / 2,
            _ => x0 + (w - lgw.min(w)) as u16,
        };
        let lgel = a.t.saturating_sub(a.tc) * 2;
        let lgy = if rt > 0 {
            Some(0u16)
        } else if rb > 0 {
            Some(sy - 5)
        } else {
            None
        };
        if let Some(y0) = lgy {
            for (i, l) in LOGO.iter().enumerate() {
                let sp = unlig(decode(
                    l,
                    lgel.saturating_sub(i as u64 * 6),
                    a.t,
                    i as u64 + 50,
                    st(LI()),
                    &gd(),
                ));
                f.render_widget(
                    Paragraph::new(Line::from(sp)),
                    Rect {
                        x: lgx,
                        y: y0 + i as u16,
                        width: lgw as u16,
                        height: 1,
                    },
                );
            }
        }
        let col = |y: u16, hh: u16| Rect {
            x: x0,
            y,
            width: w as u16,
            height: hh,
        };

        let mid = tvis && tp == 0 && bh >= 6;
        if a.bs.is_empty() {
            a.cg.set((0, 0, 0, 0));
            if mid {
                let y = top + bh / 2 - 3;
                for (i, l) in LOGO.iter().enumerate() {
                    let sp = unlig(decode(
                        l,
                        lgel.saturating_sub(i as u64 * 6),
                        a.t,
                        i as u64 + 50,
                        st(LI()),
                        &gd(),
                    ));
                    f.render_widget(
                        Paragraph::new(Line::from(sp)).alignment(Alignment::Center),
                        col(y + i as u16, 1),
                    );
                }
            }
        } else {
            let bl = body(a, w);
            let mx = bl.len().saturating_sub(bh as usize);
            a.smax.set(mx);
            let tg = a.scr.min(mx) as f32;
            let n = a.t.saturating_sub(self.lt).min(60) as i32;
            self.sf += (tg - self.sf) * (1.0 - 0.55f32.powi(n));
            if (tg - self.sf).abs() < 0.4 {
                self.sf = tg;
            }
            let mut scr = self.sf.round() as usize;
            let nb = bl.len();
            // links of the visible lines, found with a margin so a wrapped link that
            // starts above or ends below the screen still opens whole
            let (v0, vn) = if nb <= bh as usize {
                (0, nb)
            } else {
                (nb - bh as usize - scr.min(nb - bh as usize), bh as usize)
            };
            let wl = links(&bl, v0.saturating_sub(16), (v0 + vn + 16).min(nb), w);
            a.bv.set((nb, bh as usize));
            *a.btx.borrow_mut() = bl
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect();
            let ls = tail(bl, bh as usize, &mut scr);
            let pad_top = bh as usize - ls.len();
            let s0 = nb.saturating_sub(ls.len() + scr);
            a.cg.set((top + pad_top as u16, ls.len(), s0, x0));
            let mut lk = a.links.borrow_mut();
            lk.clear();
            LK.with(|l| {
                for (i, xa, xb, t) in l.borrow().iter() {
                    if *i >= s0 && *i < s0 + ls.len() {
                        let y = top + pad_top as u16 + (*i - s0) as u16;
                        lk.push((y, x0 + xa, x0 + xb, t.clone()));
                    }
                }
            });
            let y0 = top + pad_top as u16;
            let nl = ls.len();
            let mut ul = vec![];
            for (i, xa, xb, u) in wl {
                if i < s0 || i >= s0 + ls.len() {
                    continue;
                }
                let y = y0 + (i - s0) as u16;
                if !lk
                    .iter()
                    .any(|x| x.0 == y && x.1 < x0 + xb && x0 + xa < x.2)
                {
                    lk.push((y, x0 + xa, x0 + xb, u));
                    ul.push((y, x0 + xa, x0 + xb));
                }
            }
            drop(lk);
            f.render_widget(
                Paragraph::new(ls),
                col(top + pad_top as u16, bh - pad_top as u16),
            );
            let buf = f.buffer_mut();
            for (y, xa, xb) in ul {
                for x in xa..xb {
                    if let Some(c) = buf.cell_mut((x, y)) {
                        c.set_style(c.style().add_modifier(ratatui::style::Modifier::UNDERLINED));
                    }
                }
            }
            if let Some((_, ix)) = &a.fs {
                for (j, (i, x, hw)) in a.fhits().into_iter().enumerate() {
                    if i < s0 || i >= s0 + nl {
                        continue;
                    }
                    let y = y0 + (i - s0) as u16;
                    for xx in x0 + x as u16..(x0 + (x + hw) as u16).min(x0 + w as u16) {
                        if let Some(c) = buf.cell_mut((xx, y)) {
                            if j == *ix {
                                c.modifier.insert(Modifier::REVERSED | Modifier::BOLD);
                            } else {
                                c.modifier.insert(Modifier::UNDERLINED);
                                c.fg = PE();
                            }
                        }
                    }
                }
            }
            if scr > 0 {
                f.render_widget(
                    Paragraph::new(Span::styled(format!("↓ {scr}"), st(FA())))
                        .alignment(Alignment::Right),
                    col(top + bh - 1, 1),
                );
            }
            if mid {
                let y0 = top + bh / 2 - 2;
                let xl = x0 + (w - lgw) as u16 / 2;
                let c = grad(&[FA(), BASE()], 0.45);
                let buf = f.buffer_mut();
                let mut put = vec![];
                let clear = (y0.saturating_sub(1)..y0 + 5).all(|y| {
                    (xl.saturating_sub(2)..xl + lgw as u16 + 2)
                        .all(|x| buf.cell((x, y)).is_none_or(|k| k.symbol() == " "))
                });
                for (i, l) in LOGO.iter().enumerate() {
                    for (j, ch) in l.chars().enumerate() {
                        if clear && ch != ' ' {
                            put.push((xl + j as u16, y0 + i as u16, ch));
                        }
                    }
                }
                for (x, y, ch) in put {
                    if let Some(k) = buf.cell_mut((x, y)) {
                        k.set_char(ch).set_style(st(c));
                    }
                }
            }
        }
        f.render_widget(Paragraph::new(extra), col(ey, eh));
        let rule = Span::styled("─".repeat(w), st(FA()));
        let el = a.t.saturating_sub(a.ts);
        if a.ts > 0 && el < 20 {
            let head = (el as f32 / 14.0 * (w + 16) as f32) as i64;
            let sp: Vec<Span<'static>> = (0..w as i64)
                .map(|x| {
                    let d = head - x;
                    let c = if (0..16).contains(&d) {
                        grad(&[WH(), LI(), FA()], d as f32 / 16.0)
                    } else {
                        FA()
                    };
                    Span::styled("─", st(c))
                })
                .collect();
            f.render_widget(Paragraph::new(Line::from(sp)), col(ry, 1));
        } else {
            f.render_widget(Paragraph::new(rule.clone()), col(ry, 1));
        }
        let pc = if a.ask.is_some() || a.qa.is_some() {
            PK()
        } else {
            [LI(), PK(), CY(), GR(), RD()][a.mode]
        };
        let pg: Vec<Span<'static>> = if a.tm > 0 && a.t.saturating_sub(a.tm) < 9 {
            noise(1, a.t, 61, &gd())
        } else {
            vec![Span::styled(
                ["›", "+", "?", "»", "!"][a.mode],
                st(pc).bold(),
            )]
        };
        let gh = ghost(a);
        let mut il2: Vec<Line> = vec![];
        let sk = cy.saturating_sub(ih - 1);
        for (j, l) in il.iter().enumerate().skip(sk).take(ih) {
            let mut sp = if j == 0 { pg.clone() } else { vec![pad(1)] };
            sp.push(pad(1));
            let ff = a.inp.is_empty()
                && a.ts > 0
                && a.t.saturating_sub(a.ts) < 12
                && a.hist.last().is_some_and(|h| !h.starts_with('/'));
            if j == 0 && ff {
                let el = a.t.saturating_sub(a.ts);
                let h = a.hist.last().cloned().unwrap_or_default();
                for (ci, ch) in h.chars().take(w.saturating_sub(4)).enumerate() {
                    let r = hsh(ci as u64, 7) % 10;
                    if ch == ' ' || r + 2 < el {
                        sp.push(pad(1));
                    } else if r < el + 2 {
                        sp.push(Span::styled(
                            nz(a.t, ci as u64).to_string(),
                            st(grad(&gd(), (ci % 12) as f32 / 12.0)),
                        ));
                    } else {
                        sp.push(Span::styled(ch.to_string(), st(WH())));
                    }
                }
            } else {
                sp.extend(imgspans(l, st(WH()), st(PE()).bold()));
            }
            if j == 0 {
                if let Some((rest, _)) = &gh {
                    sp.push(Span::styled(rest.clone(), st(FA())));
                } else if a.inp.is_empty()
                    && !a.busy
                    && a.ask.is_none()
                    && let Some(x) = &a.sug
                {
                    sp.push(Span::styled(
                        x.lines().next().unwrap_or("").to_string(),
                        st(FA()).italic(),
                    ));
                }
            }
            let dn = il.len().saturating_sub(sk + ih);
            let hint: Vec<Span<'static>> = if j == sk && sk > 0 {
                vec![Span::styled(format!("↑ {sk} "), st(FA()))]
            } else if j + 1 == sk + ih && il.len() > ih {
                let x = a.expand(&a.inp);
                let n = x.chars().count();
                let c = if n >= 1000 {
                    format!("{:.1}k", n as f32 / 1000.0)
                } else {
                    n.to_string()
                };
                let mut v = vec![];
                if dn > 0 {
                    v.push(Span::styled(format!("↓ {dn}   "), st(FA())));
                }
                v.push(Span::styled(
                    format!("{} lines · {c} chars ", x.lines().count()),
                    st(FA()),
                ));
                v
            } else {
                vec![]
            };
            il2.push(if hint.is_empty() {
                Line::from(sp)
            } else {
                lr(sp, hint, w)
            });
        }
        if let Some((q, ix)) = &a.fs {
            let n = a.fhits().len();
            let r = if q.is_empty() {
                "type to search  ·  esc close".to_string()
            } else if n == 0 {
                "no match  ·  esc close".to_string()
            } else {
                format!(
                    "{}/{n}  ·  enter older  ·  shift+enter newer  ·  esc close ",
                    ix + 1
                )
            };
            il2 = vec![lr(
                vec![
                    Span::styled("/", st(LI()).bold()),
                    pad(1),
                    Span::styled(q.clone(), st(WH())),
                ],
                vec![Span::styled(r, st(FA()))],
                w,
            )];
        }
        f.render_widget(Paragraph::new(il2), col(iy, ih as u16));
        a.ig.set((iy, ih as u16, iw));
        let cyy = cy - sk;
        setcur(f, a, x0 + 2 + cx as u16, iy + cyy as u16);
        f.render_widget(Paragraph::new(bt), col(bty, bwh));
        let tg = [a.ctx, a.h5, a.d7];
        let n = a.t.saturating_sub(self.lt).min(400) as i32;
        let k = 1.0 - 0.88f32.powi(n);
        for (d, t) in self.db.iter_mut().zip(tg) {
            *d += (t.max(0.0) - *d) * k;
        }
        self.lt = a.t;
        let db = self.db;
        // opencode and agy send no usage numbers, so its empty bars are left out instead of showing dashes
        let oc = a.is_opencode() || a.is_agy();
        let vis = bars();
        let nolabel = free::enabled() && free::claude_enabled();
        // the bars are `bw` cells wide; a narrow window shrinks them instead of dropping the usage
        let mk = |bw: usize| -> Vec<Vec<Span<'static>>> {
            let (c1, c2) = bar(db[0], bw, "▰", "▱");
            let (h1, h2) = bar(db[1], bw, "▰", "▱");
            let (d1, d2) = bar(db[2], bw, "▰", "▱");
            let pct = |j: usize| {
                Span::styled(
                    if tg[j] < 0.0 {
                        " –".to_string()
                    } else {
                        format!(" {:.0}%", db[j])
                    },
                    st(FG()),
                )
            };
            let segs = [
                vec![
                    Span::styled(if nolabel { "" } else { "context " }, st(FA())),
                    Span::styled(c1, st(LI())),
                    Span::styled(c2, st(FA())),
                    pct(0),
                ],
                vec![
                    Span::styled("5h ", st(FA())),
                    Span::styled(h1, st(CY())),
                    Span::styled(h2, st(FA())),
                    pct(1),
                ],
                vec![
                    Span::styled("week ", st(FA())),
                    Span::styled(d1, st(CY())),
                    Span::styled(d2, st(FA())),
                    pct(2),
                ],
            ];
            segs.into_iter()
                .enumerate()
                .filter(|(j, _)| vis[*j] && !(oc && tg[*j] < 0.0))
                .map(|(_, x)| x)
                .collect()
        };
        let shown = mk(10);
        let toast = match &a.toast {
            Some((t, e)) if !t.starts_with("mode") => {
                decode(t, a.t + 60 - e, a.t, 13, st(L2()), &gd())
            }
            _ => vec![],
        };
        let mut model = if a.work {
            vec![Span::styled("work  ", st(PK()).bold())]
        } else {
            vec![]
        };
        if let Some(p) = a.prof() {
            model.push(Span::styled(format!("{p}  "), st(L2()).bold()));
        }
        if a.code_on() {
            model.push(Span::styled("code mode  ", st(L2()).bold()));
        }
        model.extend(decode(
            &a.mname.replace(' ', "-"),
            a.t / 2,
            a.t,
            41,
            st(LI()),
            &gd(),
        ));
        // effort sits on the usage line, on the side opposite the bars; with usage off it stays by the model
        let eff = (!a.effs.is_empty()).then(|| vec![Span::styled(a.effs.clone(), st(FA()))]);
        if lay(1) == 4
            && let Some(e) = &eff
        {
            model.push(pad(2));
            model.extend(e.clone());
        }
        let cwd = vec![
            Span::styled(a.cwd.clone(), st(MU())),
            Span::styled(
                if a.br.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", a.br)
                },
                st(FA()),
            ),
        ];
        let mut rows: [[Vec<Ch>; 3]; 2] = Default::default();
        match lay(5) {
            0 => rows[0][0].push(Ch::S(cwd)),
            1 => rows[0][1].push(Ch::S(cwd)),
            2 => rows[0][2].insert(0, Ch::S(cwd)),
            3 => rows[1][0].push(Ch::S(cwd)),
            4 => rows[1][1].push(Ch::S(cwd)),
            5 => rows[1][2].push(Ch::S(cwd)),
            _ => {}
        }
        let mut mid: Vec<Span<'static>> = vec![];
        if let (true, Some(n)) = (free::enabled(), a.frv) {
            mid.extend([
                Span::styled("free ", st(FA())),
                Span::styled(free::short(n), st(FG())),
                Span::styled(" tok", st(FA())),
            ]);
        }
        if let (true, Some(n)) = (free::claude_enabled(), a.clv) {
            if !mid.is_empty() {
                mid.push(pad(3));
            }
            mid.extend([
                Span::styled("claude ", st(FA())),
                Span::styled(free::short(n), st(FG())),
                Span::styled(" tok", st(FA())),
            ]);
        }
        // the totals sit next to the effort label; with no effort side (or effort by the model) they stay centred
        let by_eff = eff.is_some() && lay(1) < 4;
        if !mid.is_empty() && !by_eff {
            rows[1][1].push(Ch::S(mid.clone()));
        }
        let run: Vec<usize> = (0..TKIND.len())
            .map(|k| {
                a.tasks
                    .iter()
                    .filter(|t| t.st == 0 && t.kind == k as u8)
                    .count()
            })
            .collect();
        if run.iter().sum::<usize>() > 0 {
            let mut sp = noise(1, a.t, 420, &gd());
            sp.push(pad(1));
            let mut first = true;
            for (k, &c) in run.iter().enumerate() {
                if c == 0 {
                    continue;
                }
                if !first {
                    sp.push(Span::styled(" · ", st(FA())));
                }
                first = false;
                sp.push(Span::styled(c.to_string(), st(tcol(k as u8)).bold()));
                sp.push(Span::styled(
                    format!(" {}", if c == 1 { TKIND[k].1 } else { TKIND[k].2 }),
                    st(tcol(k as u8)),
                ));
            }
            rows[1][2].push(Ch::S(sp));
        }
        if let Some(h) = a.hooks.iter().find(|h| a.t.saturating_sub(h.2) > 15) {
            let mut sp = noise(1, a.t, 430, &gd());
            sp.push(Span::styled(format!(" hook {}", h.1), st(MU())));
            rows[1][2].push(Ch::S(sp));
        }
        if !toast.is_empty() {
            rows[1][2].push(Ch::S(toast));
        }
        match lay(1) {
            0 => rows[1][0].push(Ch::U),
            1 => rows[1][2].push(Ch::U),
            2 => rows[0][0].push(Ch::U),
            3 => rows[0][2].push(Ch::U),
            _ => {}
        }
        match lay(2) {
            0 => rows[0][2].push(Ch::S(model)),
            1 => rows[1][2].push(Ch::S(model)),
            _ => {}
        }
        if let Some(e) = eff {
            let m = (!mid.is_empty() && by_eff).then(|| Ch::S(mid.clone()));
            // on the right-hand side the totals sit 2 columns left of the effort label
            let mr = m.as_ref().map(|_| {
                let mut v = mid.clone();
                // "medium" is two letters longer than "high": two columns less so the gap looks the same
                // (and so the context bar and the label still fit in a narrow window)
                let gap = if a.effs == "medium" { 0 } else { 2 };
                v.push(pad(gap));
                Ch::S(v)
            });
            match lay(1) {
                0 => rows[1][2].extend(mr.into_iter().chain([Ch::S(e)])),
                1 => {
                    rows[1][0].insert(0, Ch::S(e));
                    rows[1][0].splice(1..1, m);
                }
                2 => rows[0][2].extend(mr.into_iter().chain([Ch::S(e)])),
                3 => {
                    rows[0][0].insert(0, Ch::S(e));
                    rows[0][0].splice(1..1, m);
                }
                _ => {}
            }
        }
        for (ri, y) in [(0usize, rt), (1, sy)] {
            let [l, c, r] = &rows[ri];
            let c = join(c, &shown, 2);
            let cwn = sw(&c);
            let mut mode = 2;
            let (mut ls, mut rs) = (join(l, &shown, mode), join(r, &shown, mode));
            let fits = |ls: &[Span], rs: &[Span]| {
                if cwn > 0 {
                    sw(ls).max(sw(rs)) * 2 + cwn + 4 <= w
                } else {
                    sw(ls) + sw(rs) + 2 <= w
                }
            };
            while !fits(&ls, &rs) && mode > 0 {
                mode -= 1;
                ls = join(l, &shown, mode);
                rs = join(r, &shown, mode);
            }
            if mode == 0 && l.iter().chain(r).any(|x| matches!(x, Ch::U)) {
                // even one bar does not fit at full size: shorten the bars before giving up
                for bw in (3..10).rev() {
                    let sh = mk(bw);
                    let (l2, r2) = (join(l, &sh, 1), join(r, &sh, 1));
                    if fits(&l2, &r2) {
                        (ls, rs) = (l2, r2);
                        break;
                    }
                }
            }
            let cok = cwn > 0 && fits(&ls, &rs);
            f.render_widget(Paragraph::new(lr(ls, rs, w)), col(y, 1));
            if cok {
                let cx = x0 + (w.saturating_sub(cwn) / 2) as u16;
                f.render_widget(
                    Paragraph::new(Line::from(c)),
                    Rect {
                        x: cx,
                        y,
                        width: cwn as u16,
                        height: 1,
                    },
                );
            }
        }
        if self.bg.as_ref().map(|b| b.name) != a.bgw {
            let ar = f.area();
            self.bg = a
                .bgw
                .and_then(|k| noname::bg::Bg::new(k, ar.height, ar.width).ok());
        }
        if a.msel.is_some() || a.csel.is_some() {
            *a.txt.borrow_mut() = Some(f.buffer_mut().clone());
        }
        if let Some(b) = &mut self.bg {
            b.paint(f.buffer_mut(), a.t);
        }
    }
}
