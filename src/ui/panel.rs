//! The panel above the input: slash-command and `@` menus, the inline suggestion, and fitting the panel to its rows.

use crate::*;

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
    if q.contains(' ') || a.inp.contains('\n') {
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
