//! The panel above the input: slash-command and `@` menus, the inline suggestion, and fitting the panel to its rows.

use crate::*;
use unicode_width::UnicodeWidthStr;

pub(crate) fn dlg(a: &App) -> bool {
    a.qa.is_some() || a.ask.is_some()
}

pub(crate) fn atm(a: &App) -> Vec<String> {
    if dlg(a) { vec![] } else { a.atmenu() }
}

pub(crate) fn menu(a: &App) -> Vec<(String, String)> {
    let Some(q) = a.inp.strip_prefix('/').filter(|_| !dlg(a)) else {
        return vec![];
    };
    if q.contains(' ') || a.inp.contains('\n') || a.mhide.as_deref() == Some(a.inp.as_str()) {
        return vec![];
    }
    let mut cs = a.cmds();
    cs.dedup_by(|x, y| x.0 == y.0);
    let mut p: Vec<(String, String)> = cs
        .iter()
        .filter(|(c, _)| c.starts_with(q))
        .cloned()
        .collect();
    p.sort_by_key(|(c, _)| (c.contains(':'), c.len()));
    let mut r: Vec<(String, String)> = cs
        .iter()
        .filter(|(c, _)| !c.starts_with(q) && c.contains(q))
        .cloned()
        .collect();
    r.sort_by_key(|(c, _)| (c.contains(':'), c.len()));
    p.extend(r);
    if p.len() == 1 && p[0].0 == q {
        return vec![];
    }
    p
}

pub(crate) fn ghost(a: &App) -> Option<(String, String)> {
    let q = a.inp.strip_prefix('/')?;
    if a.cur != a.inp.chars().count() {
        return None;
    }
    let m = menu(a);
    let (c, d) = m.get(a.ms.min(m.len().saturating_sub(1)))?;
    let r = c.strip_prefix(q)?;
    Some((r.to_string(), d.clone()))
}

/// The panel lines (menus and pickers above the input) cut to `h` rows. When they do not
/// fit, the window scrolls so the selected row (the one starting with "› ") stays in view,
/// with "↑ n more" / "↓ n more" on the first and last row when there is more.
pub(crate) fn fit_panel(v: Vec<Line<'static>>, h: usize) -> Vec<Line<'static>> {
    let n = v.len();
    if n <= h {
        return v;
    }
    if h == 0 {
        return vec![];
    }
    let foc = v
        .iter()
        .position(|l| l.spans.first().is_some_and(|s| s.content == "› "))
        .unwrap_or(0);
    // rows for content: the arrows take a row each when there is more on that side
    let mut s = foc.saturating_sub(h / 2).min(n - h);
    let up = |s: usize| s > 0 && h >= 3;
    let down = |s: usize| s + h < n && h >= 3;
    // keep the selected row off the arrow rows
    while up(s) && foc <= s && s > 0 {
        s -= 1;
    }
    while down(s) && foc + 1 >= s + h && s + h < n {
        s += 1;
    }
    let (a, b) = (up(s), down(s));
    let mut o: Vec<Line<'static>> = v[s..s + h].to_vec();
    let arrow = |t: String| Line::from(vec![pad(2), Span::styled(t, st(FA()))]);
    if a {
        o[0] = arrow(format!("↑ {} more", s + 1));
    }
    if b {
        let k = o.len() - 1;
        o[k] = arrow(format!("↓ {} more", n - (s + h) + 1));
    }
    o
}

/// The panels above the input for this frame: rewind, menus, questions, pickers, the
/// settings and the todo list, in that order. `w` is the chat width and `rows` the window height.
pub(crate) fn panels(a: &App, w: usize, rows: u16) -> Vec<Line<'static>> {
    let mut extra: Vec<Line<'static>> = vec![];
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
            let t = fit_text(&t, w.saturating_sub(8), '…');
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
                if o != 1
                    && let Some(n) = a.rewind_count(bi)
                {
                    extra.push(Line::from(vec![pad(6), Span::styled(n, st(FA()))]));
                }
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
            .map(|x| head(&x.0, 36).width())
            .max()
            .unwrap_or(0)
            + 3;
        for (j, (c, d)) in mm.iter().enumerate().skip(lo).take(6) {
            let on = j == sel;
            let c = head(c, 36);
            let d = fit_text(d, w.saturating_sub(cw + 4), '…');
            extra.push(Line::from(vec![
                Span::styled(if on { "› " } else { "  " }, st(LI()).bold()),
                Span::styled(
                    format!("/{}", padded(c, cw - 1)),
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
        for l in wrap(&c.q, w) {
            extra.push(Line::from(Span::styled(l, st(WH()).bold())));
        }
        extra.push(Line::default());
        let lw = c
            .opts
            .iter()
            .map(|o| head(&o.0, 40).width())
            .max()
            .unwrap_or(0)
            + 3;
        for (j, (l, d)) in c.opts.iter().enumerate() {
            let on = j == q.sel;
            // what an answer allows has to be readable to its end
            if q.code && d.is_empty() && !c.multi {
                for (k, l) in chop(&askline(l), w.saturating_sub(5).max(8))
                    .into_iter()
                    .enumerate()
                {
                    let (mark, no) = match (k, on) {
                        (0, true) => ("› ", format!("{}  ", j + 1)),
                        (0, false) => ("  ", format!("{}  ", j + 1)),
                        _ => ("  ", "   ".to_string()),
                    };
                    extra.push(Line::from(vec![
                        Span::styled(mark, st(LI()).bold()),
                        Span::styled(no, st(FA())),
                        Span::styled(l, if on { st(WH()).bold() } else { st(FG()) }),
                    ]));
                }
                continue;
            }
            let mut sp = vec![Span::styled(if on { "› " } else { "  " }, st(LI()).bold())];
            if c.multi {
                sp.push(Span::styled(
                    if q.pick[j] { "[x] " } else { "[ ] " },
                    st(if q.pick[j] { GR() } else { FA() }),
                ));
            } else {
                sp.push(Span::styled(format!("{}  ", j + 1), st(FA())));
            }
            sp.push(Span::styled(
                padded(head(l, 40), lw),
                if on { st(WH()).bold() } else { st(FG()) },
            ));
            let d = fit_text(d, w.saturating_sub(lw + 10), '…');
            sp.push(Span::styled(d, st(if on { MU() } else { FA() })));
            extra.push(Line::from(sp));
        }
        if q.other {
            let on = q.sel == c.opts.len();
            extra.push(Line::from(vec![
                Span::styled(if on { "› " } else { "  " }, st(LI()).bold()),
                Span::styled(if c.multi { "    " } else { "   " }, st(FA())),
                Span::styled("other", if on { st(WH()).bold() } else { st(MU()) }),
            ]));
        }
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
        if p.kind == 5 || p.kind == 10 {
            let mut bar = vec![Span::styled("Settings  ", st(L2()).bold())];
            for (i, t) in p.tabs().iter().enumerate() {
                bar.push(if i == p.tab {
                    Span::styled(format!(" {t} "), st(WH()).bold().reversed())
                } else {
                    Span::styled(format!(" {t} "), st(MU()))
                });
                bar.push(Span::raw(" "));
            }
            extra.push(Line::from(bar));
            extra.push(Line::default());
            let lines: &[(char, String)] = p.pages.get(p.tab).map_or(&[], |x| x.as_slice());
            let page: Vec<(char, String)> = lines
                .iter()
                .flat_map(|(c, l)| {
                    if *c == 'k' {
                        noname::hanging(l, 18, w.saturating_sub(4))
                    } else {
                        vec![l.clone()]
                    }
                    .into_iter()
                    .map(move |l| (*c, l))
                })
                .collect();
            p.drawn.set(page.len());
            let off = p.off.min(page.len().saturating_sub(1));
            let hh = (rows as usize * 2 / 3).clamp(6, 30);
            for (c, l) in page.iter().skip(off).take(hh) {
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
                    'w' | 'k' => st(WH()),
                    'g' => st(GR()),
                    'y' => st(PK()),
                    'r' => st(RD()),
                    'f' => st(FA()),
                    _ => st(MU()),
                };
                let l = fit_text(l, w.saturating_sub(4), '~');
                extra.push(Line::from(vec![pad(2), Span::styled(l, s)]));
            }
            let more = if page.len() > off + hh {
                format!("  ·  ↓ {} more", page.len() - off - hh)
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
            let hh = (rows as usize / 2).clamp(6, 30);
            for (c, l) in p.lines.iter().skip(p.off).take(hh) {
                let col = match c {
                    '+' => GR(),
                    '-' => RD(),
                    '@' => CY(),
                    _ => MU(),
                };
                let l = fit_text(l, w.saturating_sub(4), '~');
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
            if p.kind == 7 || p.kind == 8 {
                // the tabs that fit, starting a little left of the open one
                let mut bar = vec![Span::styled(format!("{}  ", p.title), st(L2()).bold())];
                let mut used = p.title.width() + 2;
                let lo = p.tab.saturating_sub(2);
                if lo > 0 {
                    bar.push(Span::styled("‹ ", st(FA())));
                    used += 2;
                }
                for (i, g) in p.groups.iter().enumerate().skip(lo) {
                    let wd = g.0.width() + 3;
                    if used + wd + 2 > w {
                        bar.push(Span::styled("›", st(FA())));
                        break;
                    }
                    used += wd;
                    bar.push(if i == p.tab {
                        Span::styled(format!(" {} ", g.0), st(WH()).bold().reversed())
                    } else {
                        Span::styled(format!(" {} ", g.0), st(MU()))
                    });
                    bar.push(Span::raw(" "));
                }
                extra.push(Line::from(bar));
                extra.push(Line::default());
            } else {
                extra.push(Line::from(Span::styled(p.title.clone(), st(L2()).bold())));
            }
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
                .map(|x| head(&x.0, 48).width())
                .max()
                .unwrap_or(0)
                + 3;
            for (j, (l, rt, _)) in p.items.iter().enumerate().skip(lo).take(10) {
                let on = j == p.sel;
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
                        padded(head(l, 48), cw),
                        if on { st(WH()).bold() } else { st(FG()) },
                    ),
                    Span::styled(rt.clone(), st(if on { MU() } else { rc })),
                ]));
            }
            if p.kind == 2 {
                let log = p.pages.get(p.sel).map_or(&[][..], Vec::as_slice);
                for (_, l) in log.iter().skip(log.len().saturating_sub(4)) {
                    let l = fit_text(l, w.saturating_sub(4), '~');
                    extra.push(Line::from(vec![pad(2), Span::styled(l, st(FA()))]));
                }
            }
            if p.kind == 7 || p.kind == 8 {
                let what = if p.kind == 8 { "start with" } else { "switch" };
                extra.push(Line::from(Span::styled(
                    format!("  ←/→ provider  ·  ↑↓ model  ·  enter {what}  ·  esc close"),
                    st(FA()),
                )));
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
                let d = fit_text(&t.desc, w.saturating_sub(rt.width() + 18), '…');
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
            let hh = (rows as usize / 3).clamp(4, 14);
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
                let l = fit_text(l, w.saturating_sub(6), '~');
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
    if let Some(p) = &a.prm {
        perms(p, a.t, w, &mut extra);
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
            vec![Span::styled(
                if a.rsq.is_some() {
                    format!("reading sessions...  {}", all.len())
                } else {
                    format!("{}/{}", v.len(), all.len())
                },
                st(FA()),
            )],
            w,
        ));
        extra.push(Line::default());
        let lo = sel.saturating_sub(5).min(v.len().saturating_sub(6));
        for (j, (_, t, meta)) in v.iter().enumerate().skip(lo).take(6) {
            let on = j == sel;
            let t = fit_text(t, w.saturating_sub(4), '…');
            extra.push(Line::from(vec![
                Span::styled(if on { "› " } else { "  " }, st(LI()).bold()),
                Span::styled(t, if on { st(WH()).bold() } else { st(FG()) }),
            ]));
            extra.push(Line::from(vec![
                pad(2),
                Span::styled(meta.clone(), st(if on { MU() } else { FA() })),
            ]));
        }
        if v.is_empty() && a.rsq.is_none() {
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
    extra
}

/// The `/permissions` window at tick `t`, as lines of width `w` added to `v`.
fn perms(p: &noname::perms::Panel, t: u64, w: usize, v: &mut Vec<Line<'static>>) {
    use noname::perms::{FOLDERS, short};
    // what does not fit into a narrow window goes on in the next line
    let flow = |v: &mut Vec<Line<'static>>, head: Span<'static>, parts: Vec<Span<'static>>| {
        let mut l = Line::from(head);
        for s in parts {
            if l.width() + s.width() > w && l.width() > 2 {
                v.push(std::mem::replace(&mut l, Line::from("  ")));
            }
            l.push_span(s);
        }
        v.push(l);
    };
    let tabs = p.lists.iter().enumerate().flat_map(|(i, l)| {
        let c = if i == p.tab {
            st(WH()).bold().reversed()
        } else {
            st(MU())
        };
        [Span::styled(format!(" {} ", l.0), c), Span::raw(" ")]
    });
    flow(
        v,
        Span::styled("permissions  ", st(L2()).bold()),
        tabs.collect(),
    );
    let say =
        |c: Color, m: &str| Line::from(Span::styled(fit_text(&format!("  {m}"), w, '~'), st(c)));
    v.push(say(FA(), p.lists[p.tab].2));
    for m in &p.bad {
        let l = wsegs(&[(format!("  {m}"), st(RD()))], w);
        v.extend(l.into_iter().map(Line::from));
    }
    v.push(Line::default());
    let folder = p.tab == FOLDERS;
    if let Some(n) = &p.new {
        let caret = if (t / 15).is_multiple_of(2) {
            "▏"
        } else {
            " "
        };
        // the end of a long rule is where one types
        let room = w.saturating_sub(14).max(4);
        let end = tail(&n.text, room);
        v.push(Line::from(vec![
            Span::styled("› ", st(LI()).bold()),
            Span::styled(if folder { "folder    " } else { "new rule  " }, st(MU())),
            Span::styled(end.to_string(), st(WH()).bold()),
            Span::styled(caret, st(LI())),
        ]));
        if let Some(f) = p.files.get(n.to) {
            v.push(Line::from(vec![
                Span::styled("  for       ", st(MU())),
                Span::styled(fit_text(f.who, w.saturating_sub(12), '~'), st(L2())),
            ]));
            v.push(say(FA(), &format!("          {}", short(&f.path))));
        }
        if !folder {
            v.push(say(
                FA(),
                "like  Bash(npm run *)  Read(~/notes/**)  WebFetch(domain:docs.rs)  Edit",
            ));
        }
    } else {
        let rows = &p.rules[p.tab];
        let on = |j| Span::styled(if j == p.sel { "› " } else { "  " }, st(LI()).bold());
        let hot = |j, c| if j == p.sel { st(WH()).bold() } else { st(c) };
        let lo = p
            .sel
            .saturating_sub(8)
            .min((rows.len() + 1).saturating_sub(9));
        if lo == 0 {
            let what = if folder {
                "add a folder…"
            } else {
                "add a rule…"
            };
            v.push(Line::from(vec![on(0), Span::styled(what, hot(0, MU()))]));
        }
        let cw = rows.iter().map(|r| r.0.width()).max().unwrap_or(0);
        let cw = cw.min(w.saturating_sub(28).max(12));
        for (j, (r, i)) in (1..).zip(rows).skip(lo.max(1) - 1).take(9) {
            let who = p.files.get(*i).map_or("", |f| f.who);
            let r = fit_text(r, cw, '~');
            let gap = " ".repeat(cw - r.width() + 2);
            v.push(Line::from(vec![
                on(j),
                Span::styled(r + &gap, hot(j, FG())),
                Span::styled(fit_text(who, w.saturating_sub(cw + 4), '~'), st(FA())),
            ]));
        }
    }
    match (&p.note, p.rule().filter(|_| p.new.is_none())) {
        (Some((ok, m)), _) => {
            let c = if *ok { GR() } else { RD() };
            let l = wsegs(&[(format!("  {m}"), st(c))], w);
            v.extend(l.into_iter().map(Line::from));
        }
        (None, Some((r, _))) if p.del => {
            v.push(say(PK(), &format!("press d again to delete  {r}")));
        }
        (None, Some((_, i))) => {
            let f = p.files.get(*i).map(|f| short(&f.path)).unwrap_or_default();
            v.push(say(FA(), &format!("in {f}")));
        }
        _ => {}
    }
    let keys = if p.new.is_some() {
        "enter save  ·  tab for whom  ·  esc back"
    } else {
        "←/→ list  ·  ↑↓ select  ·  a add  ·  d delete  ·  esc close"
    };
    let parts = keys.split_inclusive("  ·  ");
    flow(
        v,
        Span::raw("  "),
        parts.map(|s| Span::styled(s, st(FA()))).collect(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn text(v: &[Line]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn the_mcp_panel_shows_the_last_stderr_lines_of_the_selected_server() {
        let mut a = App::new();
        let log = |n: &str| (0..6).map(|i| (' ', format!("{n} line {i}"))).collect();
        a.pk = Some(noname::Pk {
            kind: 2,
            title: "mcp".into(),
            items: ["one", "two"]
                .map(|n| (n.into(), "failed".into(), n.into()))
                .into(),
            pages: vec![log("one"), log("two")],
            sel: 1,
            ..Default::default()
        });
        let shown = text(&panels(&a, 80, 40)).join("\n");
        assert!(
            shown.contains("two line 2") && shown.contains("two line 5"),
            "{shown}"
        );
        assert!(
            !shown.contains("two line 1") && !shown.contains("one line"),
            "{shown}"
        );
    }

    /// An app with one panel open, by the panel's title.
    fn open(which: &str) -> App {
        let mut a = App::new();
        a.bs = vec![B::U(
            "a prompt that is longer than a narrow window".into(),
            String::new(),
        )];
        match which {
            "rewind" => a.rw = Some((0, Some(0))),
            "default permission" => a.pp = Some(1),
            "theme" => a.tp = Some((1, 0)),
            "background" => a.bp = Some((1, None)),
            "permissions" => {
                let d = std::path::Path::new("/nowhere");
                let mut p = noname::perms::Panel::open(0, d, d);
                p.rules[0] = vec![("Bash(npm run a-long-name-of-a-script *)".into(), 0); 30];
                p.sel = 20;
                a.prm = Some(p);
            }
            _ => {
                a.rs = Some((
                    vec![("id".into(), "an older session".into(), "2h".into())],
                    0,
                ))
            }
        }
        a
    }

    const PICKERS: [&str; 6] = [
        "rewind",
        "default permission",
        "theme",
        "background",
        "permissions",
        "resume",
    ];

    #[test]
    fn every_picker_draws_its_title_and_one_selected_row() {
        for which in PICKERS {
            let a = open(which);
            // 18 is what a window of the minimum width leaves for the chat
            for w in [18, 40, 200] {
                let v = text(&panels(&a, w, 24));
                assert!(v[0].starts_with(which), "{which} at {w}: {v:?}");
                let on = v.iter().filter(|l| l.starts_with("› ")).count();
                assert_eq!(on, 1, "{which} at {w}: {v:?}");
            }
        }
    }

    fn screen(a: &App, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).expect("the test backend cannot fail");
        let mut v = V1 {
            db: [0.0; 3],
            lt: 0,
            sf: 0.0,
            bg: None,
            sh: Sheet::default(),
        };
        t.draw(|f| v.draw(f, a))
            .expect("the test backend cannot fail");
        t.backend().to_string()
    }

    #[test]
    fn the_warning_before_leaving_is_whole() {
        let mut a = App::new();
        a.pk = Some(noname::Pk {
            kind: 9,
            title: "/login only works in Claude Code's own screen".into(),
            items: vec![(
                "open Claude Code".into(),
                "2 background tasks stop  ·  noname comes back when you are done".into(),
                "go\tlogin".into(),
            )],
            ..Default::default()
        });
        assert!(screen(&a, 80, 30).contains("2 background tasks stop"));
    }

    #[test]
    fn every_picker_keeps_its_selection_on_screen_in_the_smallest_window() {
        for (w, h) in [(24, 9), (24, 50), (200, 9)] {
            for which in PICKERS {
                let mut a = open(which);
                let s = screen(&a, w, h);
                (a.rw, a.pp, a.tp, a.bp, a.rs) = (None, None, None, None, None);
                a.prm = None;
                // the input has the same marker, so the picker has to add one to it
                let marks = |s: &str| s.matches("› ").count();
                assert_eq!(
                    marks(&s),
                    marks(&screen(&a, w, h)) + 1,
                    "{which} at {w}x{h}:\n{s}"
                );
            }
        }
    }

    #[test]
    fn the_permissions_window_fits_any_width() {
        let d = std::path::Path::new("/nowhere");
        for w in 18..=130 {
            for (tab, r) in [(0, "Bash(npm run *)"), (2, "Read(~/資料/報告書/最終版/**)")] {
                let mut p = noname::perms::Panel::open(tab, d, d);
                p.rules[tab] = vec![(r.into(), 0), ("Edit".into(), 1)];
                p.sel = 1;
                let mut v = vec![];
                perms(&p, 0, w, &mut v);
                let t = text(&v);
                for l in &t {
                    assert!(l.trim_end().width() <= w, "{w}: {l:?}");
                }
                let t = t.join(" ");
                for x in ["Allow", "Ask", "Deny", "Folders", "esc close"] {
                    assert!(t.contains(x), "{x} at {w}: {t}");
                }
                p.new = Some(noname::perms::New {
                    text: r.repeat(6),
                    to: 0,
                });
                v.clear();
                perms(&p, 0, w, &mut v);
                assert!(
                    v.iter().all(|l| l.to_string().trim_end().width() <= w),
                    "{w}"
                );
            }
        }
    }

    #[test]
    fn a_long_question_wraps() {
        let mut a = App::new();
        a.qa = Some(noname::Qa {
            id: "q".into(),
            inp: serde_json::Value::Null,
            qs: vec![noname::Qq {
                q: format!("{}END?", "some words ".repeat(10)),
                h: String::new(),
                opts: vec![("yes".into(), String::new())],
                multi: false,
            }],
            i: 0,
            sel: 0,
            pick: vec![false],
            ans: vec![],
            plan: false,
            code: false,
            other: true,
        });
        let v = text(&panels(&a, 40, 24));
        assert!(v.iter().any(|l| l.ends_with("END?")), "{v:?}");
        assert!(v.iter().all(|l| l.chars().count() <= 40), "{v:?}");
    }

    #[test]
    fn a_long_rewind_prompt_is_cut_to_the_width() {
        let v = text(&panels(&open("rewind"), 20, 24));
        assert_eq!(v[1], "› a prompt th…");
    }

    /// Text with far more columns than characters, with a joined emoji in it.
    fn wide() -> String {
        "設計資料の確認👨\u{200d}👩\u{200d}👧と更新".repeat(8)
    }

    fn rows_of(a: &App, w: usize) -> Vec<String> {
        let v = panels(a, w, 24);
        for l in &v {
            assert!(l.width() <= w, "{w}: {} {l}", l.width());
        }
        text(&v)
    }

    fn cut_rows(v: &[String], mark: char) -> usize {
        v.iter().filter(|l| l.ends_with(mark)).count()
    }

    fn task() -> Task {
        Task {
            kind: 2,
            desc: wide(),
            tools: 3,
            toks: 1200,
            out: wide(),
            acts: vec![wide()],
            ..Default::default()
        }
    }

    #[test]
    fn wide_text_is_cut_in_the_rewind_list_and_resume() {
        let mut a = App::new();
        a.bs = vec![B::U(wide(), String::new())];
        a.rw = Some((0, None));
        assert_eq!(cut_rows(&rows_of(&a, 41), '…'), 1);
        a.rw = None;
        a.rs = Some((vec![("id".into(), wide(), "2h".into())], 0));
        assert_eq!(cut_rows(&rows_of(&a, 41), '…'), 1);
    }

    #[test]
    fn the_task_list_keeps_the_time_in_view() {
        let mut a = App::new();
        a.tasks = vec![task()];
        a.tk = Some((0, false));
        for w in [40, 41, 80] {
            let v = rows_of(&a, w);
            assert!(v[1].contains('…') && v[1].ends_with("   0s"), "{v:?}");
        }
    }

    #[test]
    fn task_output_is_cut_to_the_width() {
        let mut a = App::new();
        a.tasks = vec![task()];
        a.tk = Some((0, true));
        let v = text(&panels(&a, 41, 24));
        let out = v
            .iter()
            .find(|l| l.starts_with("| "))
            .expect("output shows");
        assert!(out.ends_with('~') && out.width() <= 41, "{out:?}");
    }

    #[test]
    fn wide_answers_keep_their_descriptions_in_one_column() {
        let mut a = App::new();
        a.qa = Some(noname::Qa {
            id: "q".into(),
            inp: serde_json::Value::Null,
            qs: vec![noname::Qq {
                q: "which?".into(),
                h: String::new(),
                opts: vec![(wide(), wide()), ("yes".into(), "DESC".into())],
                multi: false,
            }],
            i: 0,
            sel: 0,
            pick: vec![false; 2],
            ans: vec![],
            plan: false,
            code: false,
            other: false,
        });
        let v = rows_of(&a, 80);
        let row = |s: &str| v.iter().find(|l| l.contains(s)).expect("the row shows");
        let at = |l: &str, s: &str| l[..l.find(s).expect("in the row")].width();
        let long = row("1  ");
        assert!(long.ends_with('…'), "{v:?}");
        assert_eq!(at(row("yes"), "DESC"), 2 + 3 + 40 + 3, "{v:?}");
    }

    #[test]
    fn settings_and_diff_pages_are_cut_to_the_width() {
        let mut a = App::new();
        a.pk = Some(noname::Pk {
            kind: 5,
            pages: vec![vec![('w', wide())]],
            ..Default::default()
        });
        let v = text(&panels(&a, 61, 24));
        let row = v.iter().find(|l| l.contains('設')).expect("the row shows");
        assert!(row.ends_with('~') && row.width() <= 61, "{row:?}");
        a.pk = Some(noname::Pk {
            kind: 4,
            lines: vec![('+', wide()), ('@', wide())],
            ..Default::default()
        });
        assert_eq!(cut_rows(&rows_of(&a, 41), '~'), 2);
    }

    #[test]
    fn picker_columns_line_up_and_the_note_stays_in_view() {
        let mut a = App::new();
        a.pk = Some(noname::Pk {
            kind: 0,
            title: "model".into(),
            items: vec![
                (wide(), "connected".into(), String::new()),
                ("short".into(), "failed".into(), String::new()),
            ],
            ..Default::default()
        });
        let v = rows_of(&a, 80);
        let at = |s: &str| {
            let l = v.iter().find(|l| l.contains(s)).expect("the note shows");
            l[..l.find(s).expect("in the row")].width()
        };
        assert_eq!(at("connected"), at("failed"), "{v:?}");
    }

    #[test]
    fn model_tabs_stop_at_the_width() {
        let mut a = App::new();
        let tab = |t: &str| (t.to_string(), vec![]);
        a.pk = Some(noname::Pk {
            kind: 7,
            title: "モデル".into(),
            groups: (0..6).map(|_| tab("日本語の提供元")).collect(),
            ..Default::default()
        });
        let v = text(&panels(&a, 50, 24));
        assert!(v[0].width() <= 50 && v[0].ends_with('›'), "{v:?}");
    }

    #[test]
    fn the_inline_suggestion_needs_the_cursor_at_the_end() {
        let mut a = App::new();
        a.inp = "/them".into();
        a.cur = 5;
        assert_eq!(ghost(&a).map(|g| g.0).as_deref(), Some("e"));
        a.cur = 2;
        assert!(ghost(&a).is_none());
    }
}
