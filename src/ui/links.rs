//! Clickable web links, markdown link labels and file paths in the rendered chat lines.

use crate::*;

thread_local! {
    pub(crate) static LK: std::cell::RefCell<Vec<(usize, u16, u16, String)>> = const { std::cell::RefCell::new(vec![]) };
}

pub(crate) fn link(i: usize, x: usize, len: usize, t: &str) {
    if !t.is_empty() && len > 0 {
        LK.with(|l| {
            l.borrow_mut()
                .push((i, x as u16, (x + len) as u16, t.to_string()))
        });
    }
}

/// The characters of a rendered line with their column and width.
pub(crate) fn cols(l: &Line) -> Vec<(usize, char, usize)> {
    let mut o = vec![];
    let mut x = 0;
    for sp in &l.spans {
        for c in sp.content.chars() {
            let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
            o.push((x, c, cw));
            x += cw;
        }
    }
    o
}

/// Web links in a rendered line: (start column, end column, url).
#[cfg(test)]
pub(crate) fn urls(l: &Line) -> Vec<(u16, u16, String)> {
    links(std::slice::from_ref(l), 0, 1, usize::MAX)
        .into_iter()
        .map(|(_, xa, xb, u)| (xa, xb, u))
        .collect()
}

/// Web links in lines a..b of the body, as (line, start column, end column, url) pieces.
/// The wrapper cuts a word longer than the width hard at the right edge (column `w`) and
/// goes on at the same column on the next line, so such a cut is joined back first:
/// a link that wraps over several lines gives one piece per line, each with the full url.
pub(crate) fn links(bl: &[Line], a: usize, b: usize, w: usize) -> Vec<(usize, u16, u16, String)> {
    let mut o = vec![];
    let mut k = a;
    while k < b {
        let sg = seps(&bl[k]);
        let mut e = k;
        while e < b && !sg.is_empty() && seps(&bl[e]) == sg {
            e += 1;
        }
        let real = e > k
            && (k..e).any(|i| {
                cols(&bl[i])
                    .iter()
                    .any(|c| c.0 < sg[0] && !c.1.is_whitespace())
            });
        if !real {
            let mut e = k + 1;
            while e < b && seps(&bl[e]).is_empty() {
                e += 1;
            }
            o.extend(plain(bl, k, e, w));
            k = e;
            continue;
        }
        // a table: every column is its own narrow text, cut at its own right edge
        for j in 0..=sg.len() {
            let x0 = if j == 0 { 0 } else { sg[j - 1] + 2 };
            // bars one space apart have no column between them: it is empty, not negative
            let x1 = sg.get(j).map(|&x| (x - 1).max(x0));
            let sub: Vec<Line> = (k..e).map(|i| cut(&bl[i], x0, x1)).collect();
            let cw = x1
                .map(|x1| x1 - x0)
                .unwrap_or_else(|| sub.iter().map(|l| l.width()).max().unwrap_or(0));
            for (i, xa, xb, u) in plain(&sub, 0, sub.len(), cw) {
                o.push((k + i, xa + x0 as u16, xb + x0 as u16, u));
            }
        }
        k = e;
    }
    o
}

/// The part of a line from column x0 up to x1 (or its end), styles kept.
pub(crate) fn cut(l: &Line, x0: usize, x1: Option<usize>) -> Line<'static> {
    let mut v = vec![];
    let mut x = 0;
    for sp in &l.spans {
        for c in sp.content.chars() {
            let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
            if x >= x0 && x1.is_none_or(|x1| x + cw <= x1) {
                v.push(Span::styled(c.to_string(), sp.style));
            }
            x += cw;
        }
    }
    Line::from(v)
}

/// Markdown link labels in lines a..b (drawn underlined, see `link_target`), as
/// (line, start column, end column, target) pieces; a label wrapped over lines is joined.
pub(crate) fn labels(bl: &[Line], a: usize, b: usize) -> Vec<(usize, u16, u16, String)> {
    // runs of underlined text per line: (line, start, end, text, last content of the line)
    let mut rs: Vec<(usize, usize, usize, String, bool)> = vec![];
    for (k, l) in bl.iter().enumerate().take(b).skip(a) {
        let mut x = 0;
        let mut cur: Option<(usize, usize, String)> = None;
        let mut end = 0;
        for sp in &l.spans {
            let ul = sp.style.add_modifier.contains(Modifier::UNDERLINED);
            for c in sp.content.chars() {
                let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
                if ul {
                    let r = cur.get_or_insert((x, x, String::new()));
                    r.1 = x + cw;
                    r.2.push(c);
                } else if let Some((s, e, t)) = cur.take() {
                    rs.push((k, s, e, t, false));
                }
                if !c.is_whitespace() {
                    end = x + cw;
                }
                x += cw;
            }
        }
        if let Some((s, e, t)) = cur.take() {
            rs.push((k, s, e, t, false));
        }
        if let Some(r) = rs.last_mut().filter(|r| r.0 == k && r.2 >= end) {
            r.4 = true;
        }
    }
    let mut o = vec![];
    let mut i = 0;
    while i < rs.len() {
        let mut j = i + 1;
        while j < rs.len()
            && rs[j - 1].4
            && rs[j].0 == rs[j - 1].0 + 1
            && cols(&bl[rs[j].0])
                .iter()
                .find(|c| !c.1.is_whitespace())
                .is_some_and(|c| c.0 == rs[j].1)
        {
            j += 1;
        }
        let all: String = rs[i..j]
            .iter()
            .map(|r| r.3.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(u) = noname::link_target(&all) {
            for r in &rs[i..j] {
                o.push((r.0, r.1 as u16, r.2 as u16, u.clone()));
            }
            i = j;
        } else {
            if let Some(u) = noname::link_target(&rs[i].3) {
                o.push((rs[i].0, rs[i].1 as u16, rs[i].2 as u16, u));
            }
            i += 1;
        }
    }
    o
}

/// Columns of the ` │ ` cell separators in a table line (none for other lines).
pub(crate) fn seps(l: &Line) -> Vec<usize> {
    let c = cols(l);
    (1..c.len().saturating_sub(1))
        .filter(|&i| c[i].1 == '│' && c[i - 1].1 == ' ' && c[i + 1].1 == ' ')
        .map(|i| c[i].0)
        .collect()
}

/// Web links and paths in lines a..b that are not table rows.
pub(crate) fn plain(bl: &[Line], a: usize, b: usize, w: usize) -> Vec<(usize, u16, u16, String)> {
    let mut o = labels(bl, a, b);
    o.extend(plain2(bl, a, b, w));
    o
}

pub(crate) fn plain2(bl: &[Line], a: usize, b: usize, w: usize) -> Vec<(usize, u16, u16, String)> {
    // (line, column, char, width); a '\n' with line usize::MAX separates lines that are not joined
    let mut cs: Vec<(usize, usize, char, usize)> = vec![];
    let mut from = 0;
    // the line before: its code gutter, where its text starts, and whether it is a wrapped part
    let mut pg: Option<(String, usize, bool)> = None;
    let mut nx = if a < b { cols(&bl[a]) } else { vec![] };
    for k in a..b {
        let cur = std::mem::take(&mut nx);
        let st = cs.len();
        cs.extend(
            cur.iter()
                .filter(|c| c.0 >= from)
                .map(|c| (k, c.0, c.1, c.2)),
        );
        from = 0;
        // a wrapped part of a code line sits behind the same gutter, two columns further in
        // than the line it belongs to (or as far as the wrapped part before it)
        let (gk, ek) = gutter(&cur);
        let wrapped = |w: bool, g: &str, e: usize, gn: &str, en: usize| {
            !g.is_empty() && g == gn && (e.checked_add(2) == Some(en) || (w && en == e))
        };
        let wk = pg
            .take()
            .is_some_and(|(g, e, w)| wrapped(w, &g, e, &gk, ek));
        pg = Some((gk.clone(), ek, wk));
        if k + 1 < b {
            nx = cols(&bl[k + 1]);
            if let Some(&(lx, lc, lw)) = cur.last()
                && !lc.is_whitespace()
                && lx + lw == w
            {
                // the last word of this line, and where it starts
                let p = cs[st..]
                    .iter()
                    .rev()
                    .take_while(|c| !c.2.is_whitespace())
                    .last()
                    .map(|c| c.1)
                    .unwrap_or(0);
                let cont = nx
                    .iter()
                    .find(|c| c.0 >= p)
                    .is_some_and(|c| c.0 == p && !c.1.is_whitespace());
                if cont
                    && nx
                        .iter()
                        .take_while(|c| c.0 < p)
                        .all(|c| c.1.is_whitespace())
                {
                    from = p;
                    continue;
                }
                // a code block line: the word is all the text behind the `|` gutter and
                // goes on in the next line, a wrapped part of the same code line
                let (gn, en) = gutter(&nx);
                if p == ek && en < usize::MAX && wrapped(wk, &gk, ek, &gn, en) {
                    from = en;
                    continue;
                }
            }
        }
        cs.push((usize::MAX, 0, '\n', 0));
    }
    let t: Vec<char> = cs.iter().map(|c| c.2).collect();
    let mut o = vec![];
    let mut i = 0;
    while i < t.len() {
        let r = &t[i..];
        let at = r.starts_with(&['h', 't', 't', 'p', 's', ':', '/', '/'])
            || r.starts_with(&['h', 't', 't', 'p', ':', '/', '/']);
        if !at || (i > 0 && t[i - 1].is_alphanumeric()) {
            if let Some(e) = path_at(&t, i) {
                piece(&cs, i, e, t[i..e].iter().collect(), &mut o);
                i = e;
            } else {
                i += 1;
            }
            continue;
        }
        let mut j = i;
        while j < t.len()
            && !t[j].is_whitespace()
            && !matches!(t[j], '<' | '>' | '"' | '`' | '│' | '…')
        {
            j += 1;
        }
        let mut e = j;
        while e > i
            && matches!(
                t[e - 1],
                '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '_'
            )
        {
            e -= 1;
        }
        // a closing bracket belongs to the url only when it opened inside it
        while e > i && matches!(t[e - 1], ')' | ']') {
            let (op, cl) = if t[e - 1] == ')' {
                ('(', ')')
            } else {
                ('[', ']')
            };
            let n = |c: char| t[i..e].iter().filter(|&&x| x == c).count();
            if n(cl) > n(op) { e -= 1 } else { break }
        }
        let u: String = t[i..e].iter().collect();
        if u.len() > 10 {
            piece(&cs, i, e, u, &mut o);
        }
        i = j.max(i + 1);
    }
    o
}

/// The gutter of a line: its leading spaces and `|` / `│` bars, as (the gutter without its
/// trailing spaces, the column where the text after it starts or usize::MAX when none).
pub(crate) fn gutter(l: &[(usize, char, usize)]) -> (String, usize) {
    let g: Vec<&(usize, char, usize)> = l
        .iter()
        .take_while(|c| c.1.is_whitespace() || matches!(c.1, '|' | '│'))
        .collect();
    let s: String = g.iter().map(|c| c.1).collect();
    let end = l.get(g.len()).map(|c| c.0).unwrap_or(usize::MAX);
    (s.trim_end().to_string(), end)
}

/// One link piece per line that chars i..e of `cs` run over, each with the full target.
pub(crate) fn piece(
    cs: &[(usize, usize, char, usize)],
    i: usize,
    e: usize,
    u: String,
    o: &mut Vec<(usize, u16, u16, String)>,
) {
    let mut q = i;
    while q < e {
        let ln = cs[q].0;
        let mut z = q;
        while z < e && cs[z].0 == ln {
            z += 1;
        }
        let xb = cs[z - 1].1 + cs[z - 1].3;
        o.push((ln, cs[q].1 as u16, xb as u16, u.clone()));
        q = z;
    }
}

/// A file or folder path that starts at t[i] and exists on disk: returns where it ends.
/// It must start a word (after a space, a bracket, a quote or `*`) and look like a path
/// (a `/`, a `.` or a leading `~`); a `:line` or `:line:col` after it is kept, so the
/// click can open the file at that line.
pub(crate) fn path_at(t: &[char], i: usize) -> Option<usize> {
    if t[i].is_whitespace()
        || (i > 0
            && !(t[i - 1].is_whitespace()
                || matches!(
                    t[i - 1],
                    '(' | '[' | '{' | '"' | '\'' | '`' | '<' | '*' | '='
                )))
    {
        return None;
    }
    if !(t[i] == '/' || t[i] == '~' || t[i] == '.' || t[i].is_alphanumeric() || t[i] == '_') {
        return None;
    }
    let word = |mut j: usize| {
        while j < t.len()
            && !t[j].is_whitespace()
            && !matches!(t[j], '<' | '>' | '"' | '`' | '│' | '…' | '|')
        {
            j += 1;
        }
        j
    };
    let hit = |j: usize| {
        let mut e = j;
        while e > i
            && matches!(
                t[e - 1],
                '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | ')' | ']' | '}'
            )
        {
            e -= 1;
        }
        let s: String = t[i..e].iter().collect();
        let ok = s.chars().count() >= 2
            && (s.contains(['/', '\\']) || s.contains('.') || s.starts_with('~'))
            && s.chars().any(|c| c.is_alphanumeric());
        (ok && noname::sys::exists(noname::sys::split_line(&s).0)).then_some(e)
    };
    // a path can hold spaces ("~/project The Researcher"): a path with a `/` tries up to
    // 8 more words after single spaces and keeps the longest one that exists
    let mut j = word(i);
    let mut best = None;
    for n in 0..=8 {
        best = hit(j).or(best);
        if n == 8 || t.get(j) != Some(&' ') || !t[i..j].iter().any(|c| matches!(c, '/' | '\\')) {
            break;
        }
        j = word(j + 1);
    }
    best
}
