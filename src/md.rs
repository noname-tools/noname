//! Markdown rendering for the chat: inline styles, links, highlighted code, tables and a
//! cache that keeps rendered messages between frames.

use crate::*;

/// Styles for rendering markdown and code in the chat.
#[derive(Hash)]
pub struct Md {
    /// Normal text.
    pub t: Style,
    /// Bold text and table headings.
    pub b: Style,
    /// Inline code.
    pub c: Style,
    /// Identifiers in code blocks.
    pub fe: Style,
    /// Keywords in code blocks.
    pub kw: Style,
    /// String literals in code blocks.
    pub st: Style,
    /// Comments in code blocks.
    pub cm: Style,
    /// Numbers in code blocks.
    pub nu: Style,
    /// Bullet prefix of list items.
    pub bul: &'static str,
    /// Style of the bullet prefix.
    pub bs: Style,
    /// Prefix of each line in a code block.
    pub fpre: &'static str,
    /// Style of the code block prefix and of table cells after the first column.
    pub fps: Style,
    /// The text is still coming in, so a `**` on its last line that has no end yet is bold.
    pub live: bool,
}

/// A markdown link `[label](target)` that starts at cs[i]: (label, target, index after it).
fn mdlink(cs: &[char], i: usize) -> Option<(String, String, usize)> {
    let mut j = i + 1;
    while j < cs.len() && cs[j] != ']' && cs[j] != '[' {
        j += 1;
    }
    if j >= cs.len() || cs[j] != ']' || j == i + 1 || cs.get(j + 1) != Some(&'(') {
        return None;
    }
    let mut k = j + 2;
    let mut d = 0;
    while k < cs.len() && !cs[k].is_whitespace() {
        match cs[k] {
            '(' => d += 1,
            ')' if d == 0 => break,
            ')' => d -= 1,
            _ => {}
        }
        k += 1;
    }
    if k >= cs.len() || cs[k] != ')' || k == j + 2 {
        return None;
    }
    let lb: String = cs[i + 1..j].iter().collect();
    let u: String = cs[j + 2..k].iter().collect();
    let u = u
        .strip_prefix('<')
        .and_then(|x| x.strip_suffix('>'))
        .map(str::to_string)
        .unwrap_or(u);
    Some((lb.replace('`', ""), u, k + 1))
}

/// Where the bold text that the `**` at cs[i] opens ends: the index of the closing `**`, or the
/// end of the line when it is `live`. As in CommonMark the stars have to touch the text they
/// enclose, so `**kwargs` keeps them. A power like `2**10` opens nothing either.
fn bold_end(cs: &[char], i: usize, live: bool) -> Option<usize> {
    let space = |c: Option<&char>| c.is_none_or(|c| c.is_whitespace());
    let punct = |c: Option<&char>| c.is_some_and(char::is_ascii_punctuation);
    let word = |c: Option<&char>| c.is_some_and(char::is_ascii_alphanumeric);
    let touches = |inner: Option<&char>, outer: Option<&char>| {
        !space(inner) && (!punct(inner) || space(outer) || punct(outer))
    };
    let (inner, outer) = (cs.get(i + 2), cs[..i].last());
    if !touches(inner, outer) || (word(inner) && word(outer)) {
        return None;
    }
    let mut code = false;
    for k in i + 3..cs.len() {
        if cs[k - 1] == '`' {
            code = !code;
        }
        if !code && cs[k..].starts_with(&['*', '*']) && touches(cs.get(k - 1), cs.get(k + 2)) {
            return Some(k);
        }
    }
    live.then_some(cs.len())
}

/// Splits `s` into styled parts. A link is its label alone, underlined, with its index in `us` as
/// the underline colour: so it survives the wrapping, and `md_uncached` turns it into a link.
fn inl(s: &str, base: Style, m: &Md, live: bool, us: &mut Vec<String>) -> Vec<(String, Style)> {
    let mut v = vec![];
    let mut cur = String::new();
    let mut code = false;
    // where the open bold text ends
    let mut bold: Option<usize> = None;
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    let sty = |c: bool, b: Option<usize>| {
        if c {
            m.c
        } else if b.is_some() {
            m.b
        } else {
            base
        }
    };
    while i < cs.len() {
        if cs[i] == '`' {
            v.push((std::mem::take(&mut cur), sty(code, bold)));
            code = !code;
            i += 1;
            continue;
        }
        if !code
            && cs[i] == '['
            && let Some((lb, u, e)) = mdlink(&cs, i)
        {
            v.push((std::mem::take(&mut cur), sty(code, bold)));
            let id = Color::from_u32(us.len() as u32);
            us.push(u);
            v.push((lb, sty(false, bold).underlined().underline_color(id)));
            i = e;
            continue;
        }
        if !code && cs[i..].starts_with(&['*', '*']) {
            let next = match bold {
                Some(e) if i >= e => Some(None),
                Some(_) => None,
                None => bold_end(&cs, i, live).map(Some),
            };
            if let Some(b) = next {
                v.push((std::mem::take(&mut cur), sty(code, bold)));
                bold = b;
                i += 2;
                continue;
            }
        }
        cur.push(cs[i]);
        i += 1;
    }
    v.push((cur, sty(code, bold)));
    v.retain(|x| !x.0.is_empty());
    v
}

const KW: [&str; 16] = [
    "fn", "let", "mut", "pub", "self", "Self", "impl", "struct", "use", "for", "in", "if", "else",
    "match", "return", "as",
];

/// Byte index of a `//` comment that is not inside a string literal.
pub(crate) fn cmt_at(s: &str) -> Option<usize> {
    let mut q = false;
    let mut esc = false;
    for (i, c) in s.char_indices() {
        if esc {
            esc = false
        } else if q && c == '\\' {
            esc = true
        } else if c == '"' {
            q = !q
        } else if !q && s[i..].starts_with("//") {
            return Some(i);
        }
    }
    None
}

/// Syntax-highlights one line of code into spans.
pub fn hl(s: &str, m: &Md) -> Vec<Span<'static>> {
    let mut v = vec![];
    let (code, cmt) = match cmt_at(s) {
        Some(i) => (&s[..i], Some(&s[i..])),
        None => (s, None),
    };
    let mut w = String::new();
    let mut ins = false;
    let flush = |w: &mut String, v: &mut Vec<Span<'static>>| {
        if w.is_empty() {
            return;
        }
        let t = std::mem::take(w);
        let st = if KW.contains(&t.as_str()) {
            m.kw
        } else if t.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            m.nu
        } else {
            m.fe
        };
        v.push(Span::styled(t, st));
    };
    for c in code.chars() {
        if ins {
            w.push(c);
            if c == '"' {
                v.push(Span::styled(std::mem::take(&mut w), m.st));
                ins = false;
            }
            continue;
        }
        if c == '"' {
            flush(&mut w, &mut v);
            ins = true;
            w.push(c);
            continue;
        }
        if c.is_alphanumeric()
            || c == '_'
            || (c == '.' && w.chars().next().is_some_and(|x| x.is_ascii_digit()))
        {
            w.push(c);
        } else {
            flush(&mut w, &mut v);
            v.push(Span::styled(c.to_string(), m.fe));
        }
    }
    if ins {
        v.push(Span::styled(w, m.st));
    } else {
        flush(&mut w, &mut v);
    }
    if let Some(c) = cmt {
        v.push(Span::styled(c.to_string(), m.cm));
    }
    v
}

fn tcols(nat: &[usize], av: usize) -> Vec<usize> {
    let n = nat.len();
    if nat.iter().sum::<usize>() <= av {
        return nat.to_vec();
    }
    let mut cw = vec![0; n];
    let mut left: Vec<usize> = (0..n).collect();
    let mut rem = av;
    loop {
        let sh = rem / left.len().max(1);
        let (fit, big): (Vec<usize>, Vec<usize>) = left.iter().partition(|&&j| nat[j] <= sh);
        if fit.is_empty() {
            for (k, &j) in big.iter().enumerate() {
                cw[j] = (sh + usize::from(k < rem % big.len().max(1))).max(4);
            }
            return cw;
        }
        for &j in &fit {
            cw[j] = nat[j].max(1);
            rem = rem.saturating_sub(cw[j]);
        }
        left = big;
        if left.is_empty() {
            return cw;
        }
    }
}

/// The cells of a table row: it splits at each `|` that is not escaped or in inline code.
fn cells(r: &str) -> Vec<String> {
    let r = r.trim();
    let mut v = vec![];
    let mut cur = String::new();
    let mut code = false;
    let mut it = r.strip_prefix('|').unwrap_or(r).chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' if it.next_if_eq(&'|').is_some() => cur.push('|'),
            '|' if !code => v.push(std::mem::take(&mut cur).trim().to_string()),
            '`' => {
                // a backtick without a second one is no code
                code = !code && it.clone().any(|c| c == '`');
                cur.push(c);
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        v.push(cur.trim().to_string());
    }
    v
}

/// Whether `r` is the line between the header of a table and its rows.
fn issep(r: &str) -> bool {
    let r = r.trim();
    r.starts_with('|') && r.contains('-') && r.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// Draws the table `rows`; the second one is the separator.
fn tbl(rows: &[&str], w: usize, m: &Md, o: &mut Vec<Line<'static>>, us: &mut Vec<String>) {
    let al: Vec<bool> = rows
        .get(1)
        .map(|r| {
            r.trim()
                .trim_matches('|')
                .split('|')
                .map(|x| {
                    let x = x.trim();
                    x.ends_with(':') && !x.starts_with(':')
                })
                .collect()
        })
        .unwrap_or_default();
    // further down, a row of dashes is content
    let rows: Vec<&str> = rows
        .iter()
        .take(1)
        .chain(rows.iter().skip(2))
        .copied()
        .collect();
    let rows = &rows[..];
    let rs: Vec<Vec<Vec<(String, Style)>>> = rows
        .iter()
        .map(|r| cells(r))
        .enumerate()
        .map(|(i, cs)| {
            cs.iter()
                .enumerate()
                .map(|(j, c)| {
                    inl(
                        c,
                        if i == 0 {
                            m.b
                        } else if j == 0 {
                            m.t
                        } else {
                            m.fps
                        },
                        m,
                        /* live = */ false,
                        us,
                    )
                })
                .collect()
        })
        .collect();
    let n = rs.iter().map(|r| r.len()).max().unwrap_or(0);
    if n == 0 {
        return;
    }
    let sep = 3;
    let cwid = |c: &Vec<(String, Style)>| c.iter().map(|x| x.0.width()).sum::<usize>();
    let nat: Vec<usize> = (0..n)
        .map(|j| {
            rs.iter()
                .filter_map(|r| r.get(j))
                .map(cwid)
                .max()
                .unwrap_or(0)
        })
        .collect();
    let av = w.saturating_sub(sep * (n - 1));
    if av < n * 6 {
        let hd: Vec<String> = rs[0]
            .iter()
            .map(|c| c.iter().map(|x| x.0.clone()).collect())
            .collect();
        for r in rs.iter().skip(1) {
            for (j, c) in r.iter().enumerate() {
                let mut sg = vec![];
                if let Some(h) = hd.get(j).filter(|h| !h.is_empty()) {
                    sg.push((format!("{h}: "), m.b));
                }
                sg.extend(c.iter().cloned());
                let pre = if j == 0 {
                    m.bul.to_string()
                } else {
                    " ".repeat(m.bul.width())
                };
                for (k, l) in wsegs(&sg, w.saturating_sub(pre.width()))
                    .into_iter()
                    .enumerate()
                {
                    let mut v = vec![Span::styled(
                        if k == 0 {
                            pre.clone()
                        } else {
                            " ".repeat(pre.width())
                        },
                        m.bs,
                    )];
                    v.extend(l);
                    o.push(Line::from(v));
                }
            }
        }
        return;
    }
    let cw = tcols(&nat, av);
    for (i, r) in rs.iter().enumerate() {
        let cells: Vec<Vec<Vec<Span<'static>>>> = (0..n)
            .map(|j| r.get(j).map(|c| wsegs(c, cw[j])).unwrap_or_default())
            .collect();
        let h = cells.iter().map(|c| c.len()).max().unwrap_or(1).max(1);
        for k in 0..h {
            let mut sp = vec![];
            for j in 0..n {
                if j > 0 {
                    sp.push(Span::styled(" │ ", m.fps));
                }
                let l = cells[j].get(k).cloned().unwrap_or_default();
                let lw = sw(&l);
                let gap = Span::raw(" ".repeat(cw[j].saturating_sub(lw)));
                if al.get(j).copied().unwrap_or(false) {
                    sp.push(gap);
                    sp.extend(l);
                } else {
                    sp.extend(l);
                    if j + 1 < n {
                        sp.push(gap);
                    }
                }
            }
            o.push(Line::from(sp));
        }
        if i == 0 && rs.len() > 1 {
            let ru: Vec<String> = cw.iter().map(|&x| "─".repeat(x)).collect();
            o.push(Line::from(Span::styled(ru.join("─┼─"), m.fps)));
        }
    }
}

/// One code line, word-wrapped to `w` behind the code prefix; wrapped parts keep the indent plus two spaces.
fn code(raw: &str, w: usize, m: &Md, o: &mut Vec<Line<'static>>) {
    let body = raw.trim_start_matches(' ');
    // a very deep indent would push the whole line out of a narrow window
    let ind = " ".repeat((raw.len() - body.len()).min(w / 2));
    let segs: Vec<(String, Style)> = hl(body, m)
        .into_iter()
        .map(|x| (x.content.into_owned(), x.style))
        .collect();
    let room = w.saturating_sub(m.fpre.width() + ind.len());
    // the first line uses the full room and the wrapped parts the room after their two
    // extra spaces, so a long word cut at the edge ends at the right edge on every line
    // and a link in it is joined back whole (see `links` in main.rs)
    let ls = wsegs2(&segs, room, room.saturating_sub(2).max(room / 2));
    if ls.is_empty() {
        o.push(Line::from(vec![
            Span::styled(m.fpre.to_string(), m.fps),
            Span::raw(ind),
        ]));
        return;
    }
    for (i, l) in ls.into_iter().enumerate() {
        let lead = if i == 0 {
            ind.clone()
        } else {
            format!("{ind}  ")
        };
        let mut sp = vec![Span::styled(m.fpre.to_string(), m.fps), Span::raw(lead)];
        sp.extend(l);
        o.push(Line::from(sp));
    }
}

/// The fence a code block was opened with.
#[derive(Clone, Copy)]
pub(crate) struct Fence {
    mark: char,
    len: usize,
    indent: usize,
}

/// Whether `line` is a fence that opens a code block, or that closes the block `open` was opened
/// with. `open` is updated to match.
pub(crate) fn fence(line: &str, open: &mut Option<Fence>) -> bool {
    let t = line.trim_start();
    let Some(mark @ ('`' | '~')) = t.chars().next() else {
        return false;
    };
    let indent = line[..line.len() - t.len()]
        .chars()
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum();
    let rest = t.trim_start_matches(mark);
    let len = t.len() - rest.len();
    match *open {
        // anything else is part of the code, also a fence with a language name
        Some(f) => {
            let closes =
                mark == f.mark && len >= f.len && rest.trim().is_empty() && indent <= f.indent + 3;
            if closes {
                *open = None;
            }
            closes
        }
        // a backtick after an opening fence of backticks makes it inline code
        None => {
            let opens = len >= 3 && (mark == '~' || !rest.contains('`'));
            if opens {
                *open = Some(Fence { mark, len, indent });
            }
            opens
        }
    }
}

/// Rendered markdown: the lines, and the links drawn as their label alone as (line, start column,
/// end column, target) pieces, one for each line a label runs over.
pub type MdOut = (Vec<Line<'static>>, Vec<(usize, u16, u16, String)>);

/// Entries in each generation of the markdown cache; the cache holds at most two.
const MD_CAP: usize = 4096;

thread_local! {
    /// The markdown cache, keyed by a hash of the text, the width and the styles. Two
    /// generations: a hit in the old one moves to the current one, and when the current one is
    /// full it becomes the old one, so whatever the last frames drew stays cached.
    static MD_CACHE: std::cell::RefCell<[std::collections::HashMap<u64, MdOut>; 2]> =
        std::cell::RefCell::new(Default::default());
    /// The newest renders of text that is still coming in. Such text differs on every frame, so
    /// in `MD_CACHE` every length it ever had would stay.
    static MD_LIVE: std::cell::RefCell<std::collections::VecDeque<(u64, MdOut)>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

/// Renders markdown text `s` into lines for width `w`.
pub fn md(s: &str, w: usize, m: &Md) -> Vec<Line<'static>> {
    mdl(s, w, m).0
}

/// Like `md`, with the links in the lines. The chat redraws every message on each frame, so
/// results are cached.
pub fn mdl(s: &str, w: usize, m: &Md) -> MdOut {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (s, w, m).hash(&mut h);
    let k = h.finish();
    if m.live {
        return MD_LIVE.with(|c| {
            let mut c = c.borrow_mut();
            if let Some(e) = c.iter().find(|e| e.0 == k) {
                return e.1.clone();
            }
            // the answer and the btw answer can both stream
            c.truncate(1);
            let e = md_uncached(s, w, m);
            c.push_front((k, e.clone()));
            e
        });
    }
    let hit = MD_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(e) = c[0].get(&k) {
            return Some(e.clone());
        }
        let e = c[1].remove(&k)?;
        c[0].insert(k, e.clone());
        Some(e)
    });
    if let Some(e) = hit {
        return e;
    }
    let e = md_uncached(s, w, m);
    MD_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c[0].len() >= MD_CAP {
            c[1] = std::mem::take(&mut c[0]);
        }
        c[0].insert(k, e.clone());
    });
    e
}

fn md_uncached(s: &str, w: usize, m: &Md) -> MdOut {
    // a tab has no width of its own and would vanish from the screen
    let s = &s.replace('\t', "    ");
    let mut o = vec![];
    let mut us = vec![];
    // the fence that opened the code block, None outside of one
    let mut inf = None;
    let mut tb: Vec<&str> = vec![];
    let mut it = s.lines().peekable();
    while let Some(raw) = it.next() {
        let t = raw.trim_start();
        if inf.is_none()
            && t.starts_with('|')
            && (!tb.is_empty() || it.peek().is_some_and(|n| issep(n)))
        {
            tb.push(raw);
            continue;
        }
        if !tb.is_empty() {
            tbl(&tb, w, m, &mut o, &mut us);
            tb.clear();
        }
        if fence(raw, &mut inf) {
            continue;
        }
        if inf.is_some() {
            code(raw, w, m, &mut o);
            continue;
        }
        if raw.trim().is_empty() {
            o.push(Line::default());
            continue;
        }
        let (mut pre, mut body) = indent(raw, w);
        if let Some(r) = body.strip_prefix("- ") {
            pre.push_str(m.bul);
            body = r;
        }
        let pw = pre.width();
        let ind = " ".repeat(pw);
        let live = m.live && it.peek().is_none();
        for (i, l) in wsegs(&inl(body, m.t, m, live, &mut us), w.saturating_sub(pw))
            .into_iter()
            .enumerate()
        {
            let mut v = vec![Span::styled(
                if i == 0 { pre.clone() } else { ind.clone() },
                m.bs,
            )];
            v.extend(l);
            o.push(Line::from(v));
        }
    }
    if !tb.is_empty() {
        tbl(&tb, w, m, &mut o, &mut us);
    }
    let mut r: Vec<Line<'static>> = vec![];
    for l in o {
        let e = l.spans.iter().all(|x| x.content.trim().is_empty());
        if e && r
            .last()
            .is_none_or(|p: &Line| p.spans.iter().all(|x| x.content.trim().is_empty()))
        {
            continue;
        }
        r.push(l);
    }
    while r
        .last()
        .is_some_and(|l| l.spans.iter().all(|x| x.content.trim().is_empty()))
    {
        r.pop();
    }
    let lk = take_links(&mut r, &us);
    (r, lk)
}

/// Finds the parts `inl` marked as links in `ls`, takes the marks away and returns the pieces.
fn take_links(ls: &mut [Line], us: &[String]) -> Vec<(usize, u16, u16, String)> {
    let mut o: Vec<(usize, u16, u16, String)> = vec![];
    for (i, l) in ls.iter_mut().enumerate() {
        let mut x = 0;
        // the link that ends at column x
        let mut open = None;
        for sp in &mut l.spans {
            let e = x + sp.content.width() as u16;
            let id = sp.style.underline_color.take();
            if let Some(Color::Rgb(r, g, b)) = id
                && let Some(u) = us.get(u32::from_be_bytes([0, r, g, b]) as usize)
            {
                match o.last_mut().filter(|_| open == id) {
                    Some(p) => p.2 = e,
                    None => o.push((i, x, e, u.clone())),
                }
            }
            open = id;
            x = e;
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mdt() -> Md {
        let s = Style::default();
        Md {
            t: s,
            b: s,
            c: s,
            fe: s,
            kw: s,
            st: s,
            cm: s,
            nu: s,
            bul: "- ",
            bs: s,
            fpre: "  | ",
            fps: s,
            live: false,
        }
    }

    /// The text of `s` with every bold part in `<>`.
    fn bolds(s: &str, live: bool) -> String {
        let m = Md {
            b: Style::new().bold(),
            live,
            ..mdt()
        };
        md(s, 80, &m)
            .iter()
            .flat_map(|l| &l.spans)
            .map(|x| {
                if x.style == m.b {
                    format!("<{}>", x.content)
                } else {
                    x.content.to_string()
                }
            })
            .collect::<String>()
            .replace("><", "")
    }

    fn text(l: &Line) -> String {
        l.spans.iter().map(|x| x.content.as_ref()).collect()
    }

    #[test]
    fn long_code_lines_wrap() {
        let s = "```\n    gamescope -W 3440 -H 1440 -w 1920 -h 1080 -r 175 -f -S stretch --force-grab-cursor -- %command%\n```";
        let ls = md(s, 40, &mdt());
        assert!(ls.len() > 1);
        for l in &ls {
            assert!(text(l).width() <= 40, "too wide: {:?}", text(l));
            assert!(text(l).starts_with("  |     "));
        }
        let joined: Vec<String> = ls
            .iter()
            .map(|l| text(l).trim_start_matches("  | ").trim().to_string())
            .collect();
        assert_eq!(
            joined.join(" "),
            "gamescope -W 3440 -H 1440 -w 1920 -h 1080 -r 175 -f -S stretch --force-grab-cursor -- %command%"
        );
    }

    #[test]
    fn touching_segments_wrap_as_one_word() {
        let s = Style::default();
        let segs = vec![
            ("ab ".to_string(), s),
            ("https".to_string(), s),
            ("://".to_string(), s),
            ("x.io/abc".to_string(), s),
        ];
        let t: Vec<String> = wsegs(&segs, 12)
            .iter()
            .map(|l| l.iter().map(|x| x.content.as_ref()).collect())
            .collect();
        assert_eq!(t, ["ab", "https://x.io", "/abc"]);
        // first line wider than the rest
        let t: Vec<String> = wsegs2(&[("aaaa bbbb cccc".to_string(), s)], 9, 4)
            .iter()
            .map(|l| l.iter().map(|x| x.content.as_ref()).collect())
            .collect();
        assert_eq!(t, ["aaaa bbbb", "cccc"]);
    }

    #[test]
    fn only_stars_around_a_text_make_it_bold() {
        for s in [
            "2**10 is 1024, pass **kwargs on",
            "x**2 + y**2",
            "f(**a), g(**b)",
            "a ** b ** c",
            "**not closed",
            "`**a**`",
        ] {
            assert_eq!(bolds(s, false), s.replace('`', ""));
        }
        for (s, want) in [
            ("a **b c** d", "a <b c> d"),
            ("**a**, (**b**)", "<a>, (<b>)"),
            ("**Note:** x **\"q\"**", "<Note:> x <\"q\">"),
            ("**PR**s", "<PR>s"),
            (
                "\u{91cd}**\u{70b9}\u{ff1a}**\u{5185}",
                "\u{91cd}<\u{70b9}\u{ff1a}>\u{5185}",
            ),
            ("**a `**` b**", "<a >**< b>"),
            ("- **a** b", "- <a> b"),
        ] {
            assert_eq!(bolds(s, false), want);
        }
    }

    #[test]
    fn bold_text_that_is_still_coming_in_shows_without_stars() {
        assert_eq!(bolds("**a** and **b c", true), "<a> and <b c>");
        assert_eq!(bolds("**a\n2**10", true), "**a2**10");
    }

    #[test]
    fn a_pipe_in_code_or_after_a_backslash_stays_in_its_cell() {
        assert_eq!(cells("| `a || b` | or |"), ["`a || b`", "or"]);
        assert_eq!(cells(r"| a \| b | `c\|d` |"), ["a | b", "`c|d`"]);
        assert_eq!(cells("| ` | b |"), ["`", "b"]);
        assert_eq!(cells("| a | | c"), ["a", "", "c"]);
        let ls = md("| op | meaning |\n|---|---|\n| `a || b` | or |", 60, &mdt());
        assert_eq!(text(&ls[2]), "a || b │ or");
    }

    #[test]
    fn a_longer_fence_holds_shorter_ones() {
        let ls = md("````md\n```sh\nls\n```\n````\nafter", 60, &mdt());
        let v: Vec<String> = ls.iter().map(text).collect();
        assert_eq!(v, ["  | ```sh", "  | ls", "  | ```", "after"]);
    }

    #[test]
    fn a_fence_with_a_language_name_does_not_close_a_block() {
        assert_eq!(
            plain("```md\n```rust\nfn x() {}\n```\nafter"),
            ["  | ```rust", "  | fn x() {}", "after"]
        );
        assert_eq!(plain("```\n``` x\n```  \t\nafter"), ["  | ``` x", "after"]);
    }

    #[test]
    fn tildes_open_and_close_blocks() {
        assert_eq!(
            plain("~~~py\nx = 1\n```\n~~~\nafter"),
            ["  | x = 1", "  | ```", "after"]
        );
        assert_eq!(plain("```\n~~~\n```\nafter"), ["  | ~~~", "after"]);
        assert_eq!(plain("~~~~\n~~~\n~~~~~\nafter"), ["  | ~~~", "after"]);
        assert_eq!(plain("~~~ a`b\nx\n~~~\nafter"), ["  | x", "after"]);
        assert_eq!(plain("~~old~~ and ~~~ here"), ["~~old~~ and ~~~ here"]);
    }

    #[test]
    fn a_deeper_fence_stays_in_the_block() {
        assert_eq!(
            plain("```py\n\"\"\"\n    ```\n\"\"\"\n```\nafter"),
            ["  | \"\"\"", "  |     ```", "  | \"\"\"", "after"]
        );
        assert_eq!(plain("```\nx\n   ```\nafter"), ["  | x", "after"]);
        assert_eq!(
            plain("```\nx\n\t```\n```\nafter"),
            ["  | x", "  |     ```", "after"]
        );
    }

    #[test]
    fn fences_inside_list_items_keep_working() {
        assert_eq!(
            plain("1. run\n\n      ```sh\n      make\n      ```\n\n2. done"),
            ["1. run", "", "  |       make", "", "2. done"]
        );
        assert_eq!(plain("   ```\n   x\n```\nafter"), ["  |    x", "after"]);
    }

    #[test]
    fn a_half_streamed_block_shows_as_code() {
        let m = Md {
            live: true,
            ..mdt()
        };
        let s = "Look:\n\n~~~md\n```rust\nfn x() {}\n``";
        for end in (s.find("~~~md").unwrap() + 3)..=s.len() {
            let v: Vec<String> = md(&s[..end], 60, &m).iter().map(text).collect();
            assert!(v.iter().skip(2).all(|l| l.starts_with("  | ")), "{v:?}");
        }
    }

    #[test]
    fn nested_lists_keep_their_levels() {
        let v: Vec<String> = md(
            "- top\n  - child one two three\n    - grandchild\n  more\n1. one\n   - in it",
            20,
            &mdt(),
        )
        .iter()
        .map(text)
        .collect();
        assert_eq!(
            v,
            [
                "- top",
                "  - child one two",
                "    three",
                "    - grandchild",
                "  more",
                "1. one",
                "   - in it"
            ]
        );
    }

    #[test]
    fn tabs_in_code_become_spaces() {
        let ls = md("```go\nif x {\n\treturn\t1\n}\n```", 60, &mdt());
        assert_eq!(text(&ls[1]), "  |     return    1");
    }

    #[test]
    fn short_code_lines_stay_whole() {
        let ls = md("```\n  let x = 1;\n\n```", 80, &mdt());
        assert_eq!(text(&ls[0]), "  |   let x = 1;");
    }

    #[test]
    fn cached_markdown_matches_a_fresh_render() {
        let s = "a **b** `c` [d](https://e.example)\n\n```rust\nfn x() {}\n```\n\n| k | v |\n|---|---|\n| 1 | 2 |";
        let fresh = md_uncached(s, 30, &mdt());
        assert_eq!(mdl(s, 30, &mdt()), fresh);
        assert_eq!(mdl(s, 30, &mdt()), fresh);
        assert_ne!(mdl(s, 12, &mdt()), fresh);
    }

    #[test]
    fn links_with_the_same_label_keep_their_own_targets() {
        let s =
            "[here](u1) and **[here](u2)**\n\n| a | b |\n|---|---|\n| [one two](u3) | [here](u4) |";
        // the second time from the cache
        for _ in 0..2 {
            let (ls, lk) = mdl(s, 16, &mdt());
            let v: Vec<(usize, String, &str)> = lk
                .iter()
                .map(|(i, a, b, u)| {
                    let t = text(&ls[*i]).chars().take(*b as usize).collect::<String>();
                    (*i, t.chars().skip(*a as usize).collect(), u.as_str())
                })
                .collect();
            let want = [
                (0, "here", "u1"),
                (0, "here", "u2"),
                (4, "one two", "u3"),
                (4, "here", "u4"),
            ];
            assert_eq!(v, want.map(|(i, t, u)| (i, t.to_string(), u)));
            let mark = |l: &Line| l.spans.iter().any(|x| x.style.underline_color.is_some());
            assert!(!ls.iter().any(mark));
        }
        // a label that wraps opens whole on every line
        let (_, lk) = mdl("[one two three](u)", 8, &mdt());
        assert_eq!(lk, [(0, 0, 7, "u".into()), (1, 0, 5, "u".into())]);
    }

    #[test]
    fn a_streaming_answer_is_not_kept_once_per_frame() {
        let m = Md {
            live: true,
            ..mdt()
        };
        let mut s = String::new();
        for i in 0..300 {
            s += "some more words of the answer\n\n";
            assert_eq!(mdl(&s, 60, &m), md_uncached(&s, 60, &m), "frame {i}");
        }
        let kept: usize = MD_CACHE.with(|c| {
            let c = c.borrow();
            c.iter().flat_map(|g| g.values()).map(|e| e.0.len()).sum()
        });
        assert!(kept < 2000, "lines kept in the cache: {kept}");
    }

    #[test]
    fn inline_code_in_three_backticks_opens_no_fence() {
        let v = plain("```ls -la``` lists all files.\n\nThen **run** it.");
        assert!(v[0].contains("lists all files"), "{v:?}");
        assert_eq!(v.last().map(String::as_str), Some("Then run it."), "{v:?}");
    }

    #[test]
    fn table_rows_of_dashes_stay() {
        let v = plain("| opt | default |\n|---|---|\n| - | - |\n| - | - |\nend");
        assert_eq!(v.len(), 5, "{v:?}");
    }

    #[test]
    fn a_line_with_bars_is_no_table() {
        let s = "|x| is the absolute value of x";
        assert_eq!(plain(s), [s]);
    }

    fn plain(s: &str) -> Vec<String> {
        md(s, 60, &mdt()).iter().map(text).collect()
    }
}
