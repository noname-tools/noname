//! The conversation: smooth scrolling, the visible lines, their links and the search hits.

use super::geo::Geo;
use super::logo::{draw_logo_behind, draw_logo_empty};
use crate::*;

/// The lines of the conversation on screen: `n` lines from line `s0` on, the first one on row `y0`.
struct Seen {
    y0: u16,
    s0: usize,
    n: usize,
}

impl Seen {
    /// Screen row of line `i`, `None` when it is scrolled out of view.
    fn row(&self, i: usize) -> Option<u16> {
        (i >= self.s0 && i < self.s0 + self.n).then(|| self.y0 + (i - self.s0) as u16)
    }
}

impl V1 {
    /// Draws the conversation, or the logo while there is none.
    pub(super) fn draw_chat(&mut self, f: &mut Frame, a: &App, g: &Geo) {
        if a.bs.is_empty() {
            a.cg.set((0, 0, 0, 0));
            if g.mid {
                draw_logo_empty(f, a, g);
            }
            return;
        }
        let bh = g.bh as usize;
        let bl = body(a, g.w);
        let nb = bl.len();
        let mut scr = self.scroll(a, nb.saturating_sub(bh));
        // links of the visible lines, found with a margin so a wrapped link that
        // starts above or ends below the screen still opens whole
        let (v0, vn) = if nb <= bh {
            (0, nb)
        } else {
            (nb - bh - scr.min(nb - bh), bh)
        };
        let wl = links(&bl, v0.saturating_sub(16), (v0 + vn + 16).min(nb), g.w);
        a.bv.set((nb, bh));
        sync_text(&mut a.btx.borrow_mut(), &bl);
        let ls = tail(bl, bh, &mut scr);
        let pad_top = (bh - ls.len()) as u16;
        let seen = Seen {
            y0: g.top + pad_top,
            s0: nb.saturating_sub(ls.len() + scr),
            n: ls.len(),
        };
        a.cg.set((seen.y0, seen.n, seen.s0, g.x0));
        let ul = set_links(a, g.x0, &seen, wl);
        f.render_widget(Paragraph::new(ls), g.col(seen.y0, g.bh - pad_top));
        let buf = f.buffer_mut();
        for (y, xa, xb) in ul {
            for x in xa..xb {
                if let Some(c) = buf.cell_mut((x, y)) {
                    c.set_style(c.style().add_modifier(Modifier::UNDERLINED));
                }
            }
        }
        mark_hits(buf, a, g, &seen);
        if scr > 0 {
            f.render_widget(
                Paragraph::new(Span::styled(format!("↓ {scr}"), st(FA())))
                    .alignment(Alignment::Right),
                g.col(g.top + g.bh - 1, 1),
            );
        }
        if g.mid {
            draw_logo_behind(f, g);
        }
    }

    /// Moves the scroll position a step towards where the user scrolled, at most `mx` lines up, and returns it.
    fn scroll(&mut self, a: &App, mx: usize) -> usize {
        a.smax.set(mx);
        let tg = a.scr.min(mx) as f32;
        let n = a.t.saturating_sub(self.lt).min(60) as i32;
        self.sf += (tg - self.sf) * (1.0 - 0.55f32.powi(n));
        if (tg - self.sf).abs() < 0.4 {
            self.sf = tg;
        }
        self.sf.round() as usize
    }
}

/// Stores the clickable areas on screen in `a.links` and returns those of `wl` as (row, from, to) to underline.
/// A link found in the text gives way to one the body already set on the same cells.
fn set_links(
    a: &App,
    x0: u16,
    seen: &Seen,
    wl: Vec<(usize, u16, u16, String)>,
) -> Vec<(u16, u16, u16)> {
    let mut lk = a.links.borrow_mut();
    lk.clear();
    LK.with(|l| {
        for (i, xa, xb, t) in l.borrow().iter() {
            if let Some(y) = seen.row(*i) {
                lk.push((y, x0 + xa, x0 + xb, t.clone()));
            }
        }
    });
    let mut ul = vec![];
    for (i, xa, xb, u) in wl {
        let Some(y) = seen.row(i) else {
            continue;
        };
        if !lk
            .iter()
            .any(|x| x.0 == y && x.1 < x0 + xb && x0 + xa < x.2)
        {
            lk.push((y, x0 + xa, x0 + xb, u));
            ul.push((y, x0 + xa, x0 + xb));
        }
    }
    ul
}

/// Highlights the hits of an open search; the current one is reversed.
fn mark_hits(buf: &mut Buffer, a: &App, g: &Geo, seen: &Seen) {
    let Some((_, ix)) = &a.fs else {
        return;
    };
    let x0 = g.x0;
    for (j, (i, x, hw)) in a.fhits().into_iter().enumerate() {
        let Some(y) = seen.row(i) else {
            continue;
        };
        for xx in x0 + x as u16..(x0 + (x + hw) as u16).min(x0 + g.w as u16) {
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
