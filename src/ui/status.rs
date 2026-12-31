//! The two status rows: folder, model, usage bars, effort, token totals, running tasks and toasts.

use super::geo::Geo;
use crate::*;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The upper and the lower status row, each split into left, centre and right.
type Rows = [[Vec<Ch>; 3]; 2];

impl V1 {
    /// Moves the usage bars a step towards their values and draws both status rows.
    pub(super) fn draw_status(&mut self, f: &mut Frame, a: &App, g: &Geo) {
        let n = a.t.saturating_sub(self.lt).min(400) as i32;
        let k = 1.0 - 0.88f32.powi(n);
        for (d, t) in self.db.iter_mut().zip([a.ctx, a.h5, a.d7]) {
            *d += (t.max(0.0) - *d) * k;
        }
        let shown = self.usage(a, 10);
        for (row, y) in rows(a).iter().zip(g.st) {
            self.draw_row(f, a, g, y, row, &shown);
        }
    }

    /// The usage bars that are switched on, each `bw` cells wide.
    fn usage(&self, a: &App, bw: usize) -> Vec<Vec<Span<'static>>> {
        let nolabel = free::enabled() && free::claude_enabled();
        // engines that send no usage numbers leave the empty bars out instead of showing dashes
        let oc = !a.limits();
        let vis = bars();
        let segs = [
            (if nolabel { "" } else { "context " }, LI(), a.ctx),
            ("5h ", CY(), a.h5),
            ("week ", CY(), a.d7),
        ];
        // without a known window the context has no bar, only its tokens
        let counted = a.ctx < 0.0 && a.ctx_tok > 0;
        segs.into_iter()
            .enumerate()
            .filter(|(j, (_, _, tg))| vis[*j] && (!(oc && *tg < 0.0) || (*j == 0 && counted)))
            .map(|(j, (label, c, tg))| {
                if j == 0 && counted {
                    return vec![
                        Span::styled(label, st(FA())),
                        Span::styled(free::short(a.ctx_tok), st(FG())),
                        Span::styled(" tok", st(FA())),
                    ];
                }
                let (on, off) = bar(self.db[j], bw, "▰", "▱");
                let pct = if tg < 0.0 {
                    " –".to_string()
                } else {
                    format!(" {:.0}%", self.db[j])
                };
                vec![
                    Span::styled(label, st(FA())),
                    Span::styled(on, st(c)),
                    Span::styled(off, st(FA())),
                    Span::styled(pct, st(FG())),
                ]
            })
            .collect()
    }

    /// Draws one status row on row `y`, with fewer and shorter bars when the window is narrow.
    fn draw_row(
        &self,
        f: &mut Frame,
        a: &App,
        g: &Geo,
        y: u16,
        [l, c, r]: &[Vec<Ch>; 3],
        shown: &[Vec<Span<'static>>],
    ) {
        let w = g.w;
        let c = join(c, shown, 2);
        let cwn = sw(&c);
        let mut mode = 2;
        let (mut ls, mut rs) = (join(l, shown, mode), join(r, shown, mode));
        let fits = |ls: &[Span], rs: &[Span]| {
            if cwn > 0 {
                sw(ls).max(sw(rs)) * 2 + cwn + 4 <= w
            } else {
                sw(ls) + sw(rs) + 2 <= w
            }
        };
        while !fits(&ls, &rs) && mode > 0 {
            mode -= 1;
            ls = join(l, shown, mode);
            rs = join(r, shown, mode);
        }
        if mode == 0 && l.iter().chain(r).any(|x| matches!(x, Ch::U)) {
            // even one bar does not fit at full size: shorten the bars before giving up
            for bw in (3..10).rev() {
                let sh = self.usage(a, bw);
                let (l2, r2) = (join(l, &sh, 1), join(r, &sh, 1));
                if fits(&l2, &r2) {
                    (ls, rs) = (l2, r2);
                    break;
                }
            }
        }
        // a folder that does not fit loses its start, so that the other side stays whole
        let over = (sw(&ls) + sw(&rs) + 1).saturating_sub(w);
        if over > 0 {
            for s in ls.iter_mut().chain(&mut rs).filter(|s| s.content == a.cwd) {
                let room = s.content.width().saturating_sub(over).max(8);
                s.content = tail(&s.content, room).into();
            }
        }
        let cok = cwn > 0 && fits(&ls, &rs);
        f.render_widget(Paragraph::new(lr(ls, rs, w)), g.col(y, 1));
        if cok {
            f.render_widget(
                Paragraph::new(Line::from(c)),
                Rect {
                    x: g.x0 + (w.saturating_sub(cwn) / 2) as u16,
                    y,
                    width: cwn as u16,
                    height: 1,
                },
            );
        }
    }
}

/// The end of `s` in at most `w` columns, with a mark where the start is gone.
fn tail(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_string();
    }
    let mut used = 1;
    let mut kept: Vec<char> = s
        .chars()
        .rev()
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used <= w
        })
        .collect();
    kept.reverse();
    format!("…{}", kept.into_iter().collect::<String>())
}

/// Puts every part of the status rows where the layout settings want it.
fn rows(a: &App) -> Rows {
    let mut rows = Rows::default();
    let cwd = Ch::S(location(a));
    match lay(5) {
        0 => rows[0][0].push(cwd),
        1 => rows[0][1].push(cwd),
        2 => rows[0][2].push(cwd),
        3 => rows[1][0].push(cwd),
        4 => rows[1][1].push(cwd),
        5 => rows[1][2].push(cwd),
        _ => {}
    }
    // the totals sit next to the effort label; with no effort side (or effort by the model) they stay centred
    let by_eff = !a.effs.is_empty() && lay(1) < 4;
    let tot = totals(a);
    if !tot.is_empty() && !by_eff {
        rows[1][1].push(Ch::S(tot.clone()));
    }
    rows[1][2].extend(
        [running(a), hook(a), toast(a)]
            .into_iter()
            .flatten()
            .map(Ch::S),
    );
    match lay(1) {
        0 => rows[1][0].push(Ch::U),
        1 => rows[1][2].push(Ch::U),
        2 => rows[0][0].push(Ch::U),
        3 => rows[0][2].push(Ch::U),
        _ => {}
    }
    match lay(2) {
        0 => rows[0][2].push(Ch::S(model(a))),
        1 => rows[1][2].push(Ch::S(model(a))),
        _ => {}
    }
    if by_eff {
        put_effort(&mut rows, a, tot);
    }
    rows
}

/// Adds the effort label on the usage line, on the side opposite the bars, with the token totals `tot` next to it.
fn put_effort(rows: &mut Rows, a: &App, mut tot: Vec<Span<'static>>) {
    let e = Ch::S(vec![effort(a)]);
    let some = !tot.is_empty();
    let (row, right) = match lay(1) {
        0 => (1, true),
        1 => (1, false),
        2 => (0, true),
        _ => (0, false),
    };
    if right {
        if some {
            // on the right-hand side the totals sit 2 columns left of the effort label
            // "medium" is two letters longer than "high": two columns less so the gap looks the same
            // (and so the context bar and the label still fit in a narrow window)
            tot.push(pad(if a.effs == "medium" { 0 } else { 2 }));
            rows[row][2].push(Ch::S(tot));
        }
        rows[row][2].push(e);
    } else {
        let t = some.then_some(Ch::S(tot));
        rows[row][0].splice(0..0, [e].into_iter().chain(t));
    }
}

fn effort(a: &App) -> Span<'static> {
    Span::styled(a.effs.clone(), st(FA()))
}

/// The model name with the active profile and code mode before it.
fn model(a: &App) -> Vec<Span<'static>> {
    let mut v = vec![];
    if let Some(p) = a.prof() {
        v.push(Span::styled(format!("{p}  "), st(L2()).bold()));
    }
    if a.code_on() {
        v.push(Span::styled("code mode  ", st(L2()).bold()));
    }
    v.extend(decode(
        &a.mname.replace(' ', "-"),
        a.t / 2,
        a.t,
        41,
        st(LI()),
        &gd(),
    ));
    // with usage off there is no usage line for the effort, so it stays by the model
    if lay(1) == 4 && !a.effs.is_empty() {
        v.extend([pad(2), effort(a)]);
    }
    v
}

/// The folder and its git branch.
fn location(a: &App) -> Vec<Span<'static>> {
    let br = if a.br.is_empty() {
        String::new()
    } else {
        format!(" ({})", a.br)
    };
    vec![
        Span::styled(a.cwd.clone(), st(MU())),
        Span::styled(br, st(FA())),
    ]
}

/// The free and the Claude token totals that are switched on.
fn totals(a: &App) -> Vec<Span<'static>> {
    let mut v = vec![];
    for (on, label, n) in [
        (free::enabled(), "free ", a.frv),
        (free::claude_enabled(), "claude ", a.clv),
    ] {
        if let (true, Some(n)) = (on, n) {
            if !v.is_empty() {
                v.push(pad(3));
            }
            v.extend([
                Span::styled(label, st(FA())),
                Span::styled(free::short(n), st(FG())),
                Span::styled(" tok", st(FA())),
            ]);
        }
    }
    v
}

/// How many tasks of each kind run, `None` when nothing does.
fn running(a: &App) -> Option<Vec<Span<'static>>> {
    let mut v = vec![];
    for (k, kind) in TKIND.iter().enumerate() {
        let c = a
            .tasks
            .iter()
            .filter(|t| t.st == 0 && t.kind == k as u8)
            .count();
        if c == 0 {
            continue;
        }
        if v.is_empty() {
            v = noise(1, a.t, 420, &gd());
            v.push(pad(1));
        } else {
            v.push(Span::styled(" · ", st(FA())));
        }
        v.push(Span::styled(c.to_string(), st(tcol(k as u8)).bold()));
        v.push(Span::styled(
            format!(" {}", if c == 1 { kind.1 } else { kind.2 }),
            st(tcol(k as u8)),
        ));
    }
    (!v.is_empty()).then_some(v)
}

/// The first hook that has been running long enough to mention.
fn hook(a: &App) -> Option<Vec<Span<'static>>> {
    let h = a.hooks.iter().find(|h| a.t.saturating_sub(h.2) > 15)?;
    let mut v = noise(1, a.t, 430, &gd());
    v.push(Span::styled(format!(" hook {}", h.1), st(MU())));
    Some(v)
}

/// The short notice; mode changes already show in the prompt sign.
fn toast(a: &App) -> Option<Vec<Span<'static>>> {
    let (t, e) = a.toast.as_ref().filter(|x| !x.0.starts_with("mode"))?;
    let v = decode(t, a.t + 60 - e, a.t, 13, st(L2()), &gd());
    (!v.is_empty()).then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn the_end_of_a_folder_stays_when_it_has_to_be_cut() {
        assert_eq!(tail("~/projects/noname", 40), "~/projects/noname");
        assert_eq!(tail("~/projects/noname", 8), "…/noname");
        assert_eq!(tail("~/設計/設計", 6), "…/設計");
    }

    #[test]
    fn a_long_folder_gives_way_to_the_model_name() {
        let mut a = App::new();
        a.cwd = "~/projects/private/noname/worktrees/cmds".into();
        a.br = "core/cmds".into();
        a.mname = "anthropic/claude-sonnet-5-6".into();
        a.t = 100_000;
        let mut v = V1 {
            db: [0.0; 3],
            lt: 0,
            sf: 0.0,
            bg: None,
            sh: Sheet::default(),
        };
        let mut term = Terminal::new(TestBackend::new(60, 24)).expect("the test backend");
        term.draw(|f| v.draw(f, &a)).expect("drawn");
        let buf = term.backend().buffer();
        let rows: Vec<String> = (0..24)
            .map(|y| (0..60).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        let row = rows
            .iter()
            .find(|r| r.contains("(core/cmds)"))
            .expect("the folder row");
        assert!(
            row.contains('…') && row.contains("cmds (core/cmds)"),
            "{row:?}"
        );
        assert!(row.contains("anthropic/claude-sonnet-5-6"), "{row:?}");
    }
}
