//! The layout of one frame: which rows and columns every part of the chat view gets.

use super::logo::logo_w;
use crate::*;

/// Where the parts of one frame go. `x0` and `w` are the content column all parts share.
pub(super) struct Geo {
    pub(super) x0: u16,
    pub(super) w: usize,
    /// First row and height of the conversation.
    pub(super) top: u16,
    pub(super) bh: u16,
    /// First row and height of the open menu or picker.
    pub(super) ey: u16,
    pub(super) eh: u16,
    /// Row of the rule next to the input.
    pub(super) ry: u16,
    /// First row and height of the input.
    pub(super) iy: u16,
    pub(super) ih: usize,
    /// First row and height of the btw answer and the agents.
    pub(super) bty: u16,
    pub(super) bwh: u16,
    /// The upper and the lower status row.
    pub(super) st: [u16; 2],
    /// Top left corner of the logo when it has rows of its own.
    pub(super) logo: Option<(u16, u16)>,
    /// The logo sits in the middle of the conversation.
    pub(super) mid: bool,
}

impl Geo {
    /// Splits `ar` for an input of `il` lines, a panel of `extra` lines and `bt` lines next to the input.
    pub(super) fn new(a: &App, ar: Rect, w: usize, il: usize, extra: usize, bt: usize) -> Geo {
        let x0 = ar.x + (ar.width - w as u16) / 2;
        let h = ar.height;
        let ih = il.clamp(1, (h as usize / 3).max(8));
        let tvis = match lay(4) {
            0 => !a.bs.iter().any(|b| matches!(b, B::U(..))),
            1 => true,
            _ => false,
        };
        let tp = lay(3);
        let lgw = logo_w();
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
        let room = room - room.min(if extra == 0 { 3 } else { 1 });
        let eh = (extra as u16).min(room);
        let bwh = (bt as u16).min(room - eh);
        let bh = h.saturating_sub(ih as u16 + bwh + eh + 6 + rt + rb);
        let top_in = lay(0) == 1;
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
        let logo = if rt > 0 {
            Some((lgx, 0))
        } else if rb > 0 {
            Some((lgx, sy - 5))
        } else {
            None
        };
        Geo {
            x0,
            w,
            top,
            bh,
            ey,
            eh,
            ry,
            iy,
            ih,
            bty,
            bwh,
            st: [rt, sy],
            logo,
            mid: tvis && tp == 0 && bh >= 6,
        }
    }

    /// The `hh` rows from row `y` on, as wide as the content column.
    pub(super) fn col(&self, y: u16, hh: u16) -> Rect {
        Rect {
            x: self.x0,
            y,
            width: self.w as u16,
            height: hh,
        }
    }
}
