//! The input box: the rule next to it, the prompt sign, the typed text with its hints and the search bar.

use super::geo::Geo;
use crate::*;

/// The input wrapped to the window, and the cursor as (column, line) in it.
pub(super) type Wrapped = (Vec<String>, (usize, usize));

/// Wraps what is typed, or the search text while a search is open, to `iw` columns.
pub(super) fn wrapped(a: &App, iw: usize) -> Wrapped {
    match &a.fs {
        Some((q, _)) => (
            vec![q.clone()],
            // the bar cuts a longer search at its edge, the cursor stays there too
            (unicode_width::UnicodeWidthStr::width(q.as_str()).min(iw), 0),
        ),
        None => inwrap(&a.inp, a.cur, iw),
    }
}

/// Draws the rule next to the input; a light runs along it after a message was sent.
pub(super) fn draw_rule(f: &mut Frame, a: &App, g: &Geo) {
    let w = g.w;
    let el = a.t.saturating_sub(a.ts);
    let rule = if a.ts > 0 && el < 20 {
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
        Line::from(sp)
    } else {
        Line::from(Span::styled("─".repeat(w), st(FA())))
    };
    f.render_widget(Paragraph::new(rule), g.col(g.ry, 1));
}

/// Draws the input or the search bar and places the cursor.
pub(super) fn draw_input(f: &mut Frame, a: &App, g: &Geo, (il, (cx, cy)): &Wrapped) {
    let sk = cy.saturating_sub(g.ih - 1);
    let ls = match &a.fs {
        Some((q, _)) => vec![find_bar(a, q, g.w)],
        None => input_lines(a, g, il, sk),
    };
    f.render_widget(Paragraph::new(ls), g.col(g.iy, g.ih as u16));
    a.ig.set((g.iy, g.ih as u16, g.w - 2));
    setcur(f, a, g.x0 + 2 + *cx as u16, g.iy + (cy - sk) as u16);
}

/// The visible lines of the input `il`, of which the first `sk` are scrolled out.
fn input_lines(a: &App, g: &Geo, il: &[String], sk: usize) -> Vec<Line<'static>> {
    let mut v = vec![];
    for (j, l) in il.iter().enumerate().skip(sk).take(g.ih) {
        let mut sp = if j == 0 { sign(a) } else { vec![pad(1)] };
        sp.push(pad(1));
        match sent(a, g.w).filter(|_| j == 0) {
            Some(x) => sp.extend(x),
            None => sp.extend(imgspans(l, st(WH()), st(PE()).bold())),
        }
        if j == 0 {
            if let Some((rest, _)) = ghost(a) {
                sp.push(Span::styled(rest, st(FA())));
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
        let hint = hint(a, j, sk, g.ih, il.len());
        v.push(if hint.is_empty() {
            Line::from(sp)
        } else {
            lr(sp, hint, g.w)
        });
    }
    v
}

/// The sign before the input, in the look of the permission mode.
fn sign(a: &App) -> Vec<Span<'static>> {
    if a.tm > 0 && a.t.saturating_sub(a.tm) < 9 {
        return noise(1, a.t, 61, &gd());
    }
    let c = if a.ask.is_some() || a.qa.is_some() {
        PK()
    } else {
        [LI(), PK(), CY(), GR(), RD()][a.mode]
    };
    vec![Span::styled(
        ["›", "+", "?", "»", "!"][a.mode],
        st(c).bold(),
    )]
}

/// The message just sent, dissolving in the empty input; `None` once it is gone.
fn sent(a: &App, w: usize) -> Option<Vec<Span<'static>>> {
    let el = a.t.saturating_sub(a.ts);
    let h = a.hist.last().filter(|h| !h.starts_with('/'))?;
    if !a.inp.is_empty() || a.ts == 0 || el >= 12 {
        return None;
    }
    let sp = head(h, w.saturating_sub(4))
        .chars()
        .enumerate()
        .map(|(ci, ch)| {
            let r = hsh(ci as u64, 7) % 10;
            if ch == ' ' || r + 2 < el {
                pad(1)
            } else if r < el + 2 {
                Span::styled(
                    nz(a.t, ci as u64).to_string(),
                    st(grad(&gd(), (ci % 12) as f32 / 12.0)),
                )
            } else {
                Span::styled(ch.to_string(), st(WH()))
            }
        })
        .collect();
    Some(sp)
}

/// What stands at the right end of input line `j`: how many of the `n` lines are hidden and the size of the text.
fn hint(a: &App, j: usize, sk: usize, ih: usize, n: usize) -> Vec<Span<'static>> {
    if j == sk && sk > 0 {
        return vec![Span::styled(format!("↑ {sk} "), st(FA()))];
    }
    if j + 1 != sk + ih || n <= ih {
        return vec![];
    }
    let x = a.expand(&a.inp);
    let chars = x.chars().count();
    let c = if chars >= 1000 {
        format!("{:.1}k", chars as f32 / 1000.0)
    } else {
        chars.to_string()
    };
    let dn = n.saturating_sub(sk + ih);
    let mut v = vec![];
    if dn > 0 {
        v.push(Span::styled(format!("↓ {dn}   "), st(FA())));
    }
    v.push(Span::styled(
        format!("{} lines · {c} chars ", x.lines().count()),
        st(FA()),
    ));
    v
}

/// The bar that replaces the input during a search for `q`.
fn find_bar(a: &App, q: &str, w: usize) -> Line<'static> {
    let hits = a.fhits();
    let n = hits.len();
    let r = if q.is_empty() {
        "type to search  ·  esc close".to_string()
    } else if n == 0 {
        "no match  ·  esc close".to_string()
    } else {
        format!(
            "{}/{n}  ·  enter older  ·  shift+enter newer  ·  esc close ",
            a.fsel(&hits) + 1
        )
    };
    lr(
        vec![
            Span::styled("/", st(LI()).bold()),
            pad(1),
            Span::styled(q.to_string(), st(WH())),
        ],
        vec![Span::styled(r, st(FA()))],
        w,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    #[test]
    fn the_message_that_dissolves_is_cut_by_width() {
        let mut a = App::new();
        a.hist = vec!["設計資料の確認".repeat(20)];
        a.ts = 1;
        for t in 1..13 {
            a.t = t;
            let v = sent(&a, 40).unwrap_or_default();
            assert!(sw(&v) <= 36, "{t}: {}", sw(&v));
        }
    }

    #[test]
    fn a_search_wider_than_the_bar_keeps_the_cursor_in_the_window() {
        // 65533 columns also take the cursor past the largest column a terminal has
        for n in [100, 65_533] {
            let mut a = App::new();
            a.fs = Some(("x".repeat(n), (0, 0)));
            let mut v = V1 {
                db: [0.0; 3],
                lt: 0,
                sf: 0.0,
                bg: None,
                sh: Sheet::default(),
            };
            let mut t =
                Terminal::new(TestBackend::new(80, 24)).expect("the test backend cannot fail");
            t.draw(|f| v.draw(f, &a))
                .expect("the test backend cannot fail");
            let (x, _) = a.cp.get().expect("the cursor shows");
            assert!(x < 80, "{n}: {x}");
        }
    }
}
