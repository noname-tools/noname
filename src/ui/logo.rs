//! The logo: at the edge of the window, in the empty chat and faded behind the conversation.

use super::geo::Geo;
use crate::*;

/// Width of the logo in columns.
pub(super) fn logo_w() -> usize {
    LOGO[0].chars().count()
}

fn lines(a: &App) -> impl Iterator<Item = Line<'static>> {
    let (t, el) = (a.t, a.t.saturating_sub(a.tc) * 2);
    LOGO.iter().enumerate().map(move |(i, l)| {
        Line::from(unlig(decode(
            l,
            el.saturating_sub(i as u64 * 6),
            t,
            i as u64 + 50,
            st(LI()),
            &gd(),
        )))
    })
}

/// Draws the logo with its top left corner at `x`, `y`.
pub(super) fn draw_logo(f: &mut Frame, a: &App, (x, y): (u16, u16)) {
    for (i, l) in lines(a).enumerate() {
        f.render_widget(
            Paragraph::new(l),
            Rect {
                x,
                y: y + i as u16,
                width: logo_w() as u16,
                height: 1,
            },
        );
    }
}

/// Draws the logo in the middle of a chat without messages.
pub(super) fn draw_logo_empty(f: &mut Frame, a: &App, g: &Geo) {
    let y = g.top + g.bh / 2 - 3;
    for (i, l) in lines(a).enumerate() {
        f.render_widget(
            Paragraph::new(l).alignment(Alignment::Center),
            g.col(y + i as u16, 1),
        );
    }
}

/// Draws the faded logo behind the conversation, only when no text is in its way.
pub(super) fn draw_logo_behind(f: &mut Frame, g: &Geo) {
    let lgw = logo_w();
    let y0 = g.top + g.bh / 2 - 2;
    let xl = g.x0 + (g.w - lgw) as u16 / 2;
    let buf = f.buffer_mut();
    let clear = (y0.saturating_sub(1)..y0 + 5).all(|y| {
        (xl.saturating_sub(2)..xl + lgw as u16 + 2)
            .all(|x| buf.cell((x, y)).is_none_or(|k| k.symbol() == " "))
    });
    if !clear {
        return;
    }
    let c = grad(&[FA(), BASE()], 0.45);
    for (i, l) in LOGO.iter().enumerate() {
        for (j, ch) in l.chars().enumerate().filter(|x| x.1 != ' ') {
            if let Some(k) = buf.cell_mut((xl + j as u16, y0 + i as u16)) {
                k.set_char(ch).set_style(st(c));
            }
        }
    }
}
