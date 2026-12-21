//! The `V` implementation of the chat view: key handling, the demo scenarios for `--dump` and drawing a frame.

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
        let extra = panels(a, w, ar.height);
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
            sync_text(&mut a.btx.borrow_mut(), &bl);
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
        // engines that send no usage numbers leave the empty bars out instead of showing dashes
        let oc = !a.limits();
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
