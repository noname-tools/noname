//! Text layout: word wrapping, styled wrapping, the input box layout and the paste, `@` and image tokens in the input.

use crate::*;

pub(crate) fn tokend(cs: &[char]) -> Option<usize> {
    if cs.last() != Some(&']') {
        return None;
    }
    let o = cs.iter().rposition(|&c| c == '[')?;
    let t: String = cs[o..].iter().collect();
    atok(&t).filter(|&(_, l)| l == t.chars().count()).map(|_| o)
}

/// Reads a `[pasted #N]` token at the start of `s` as (N, length in characters).
pub fn ptok(s: &str) -> Option<(usize, usize)> {
    let r = s.strip_prefix(PTAG)?;
    let d: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
    if d.is_empty() {
        return None;
    }
    let e = r[d.len()..]
        .chars()
        .take(32)
        .position(|c| c == ']' || c == '[' || c == '\n')?;
    if r[d.len()..].chars().nth(e) != Some(']') {
        return None;
    }
    Some((d.parse().ok()?, PTAG.chars().count() + d.len() + e + 1))
}

pub(crate) const PSEN: char = '\u{2060}';
pub(crate) const PTAG: &str = "[\u{2060}pasted #";

/// Reads an image or pasted token at the start of `s` as (N, length in characters).
pub fn atok(s: &str) -> Option<(usize, usize)> {
    imgtok(s).or_else(|| ptok(s))
}

/// Reads an `[image #N]` token at the start of `s` as (N, length in characters).
pub fn imgtok(s: &str) -> Option<(usize, usize)> {
    let r = s.strip_prefix("[image #")?;
    let d: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
    if d.is_empty() || !r[d.len()..].starts_with(']') {
        return None;
    }
    Some((d.parse().ok()?, 9 + d.len()))
}

/// Splits `s` into spans, using `hi` for image and pasted tokens and `base` for the rest.
pub fn imgspans(s: &str, base: Style, hi: Style) -> Vec<Span<'static>> {
    let mut v = vec![];
    let mut cur = String::new();
    let mut rest = s;
    while !rest.is_empty() {
        if let Some((_, l)) = atok(rest) {
            if !cur.is_empty() {
                v.push(Span::styled(std::mem::take(&mut cur), base));
            }
            let b: usize = rest.chars().take(l).map(char::len_utf8).sum();
            v.push(Span::styled(rest[..b].replace(PSEN, ""), hi));
            rest = &rest[b..];
        } else {
            let Some(c) = rest.chars().next() else { break };
            cur.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    if !cur.is_empty() {
        v.push(Span::styled(cur, base));
    }
    v
}

/// Splits the indentation off the line `s` that is wrapped to width `w`. A deep one is cut, so
/// at least half the width is left for the text.
pub(crate) fn indent(s: &str, w: usize) -> (String, &str) {
    let t = s.trim_start_matches(' ');
    (" ".repeat((s.len() - t.len()).min(w / 2)), t)
}

/// Word-wraps `s` to width `w`, keeping existing line breaks and the indentation of each line.
/// A tab becomes four spaces.
pub fn wrap(s: &str, w: usize) -> Vec<String> {
    let mut o = vec![];
    for para in s.replace('\t', "    ").split('\n') {
        let (ind, t) = indent(para, w);
        for l in wsegs(&[(t.to_string(), Style::default())], w - ind.len()) {
            o.push(l.iter().fold(ind.clone(), |s, x| s + &x.content));
        }
    }
    o
}

/// The line `l` in rows of at most `w` columns, where the rows after the first start in column
/// `indent`, under the value that follows a label. Rows end after a space or a `/` where one is in
/// reach, so names and paths stay readable.
pub fn hanging(l: &str, indent: usize, w: usize) -> Vec<String> {
    let cut = l.char_indices().nth(indent).map_or(l.len(), |x| x.0);
    let (label, value) = l.split_at(cut);
    let room = w.saturating_sub(indent).max(4);
    let mut rows = vec![String::new()];
    let mut used = 0;
    for piece in value.split_inclusive([' ', '/']) {
        if used > 0 && used + piece.trim_end().width() > room {
            rows.push(String::new());
            used = 0;
        }
        for c in piece.chars() {
            let wide = c.width().unwrap_or(0);
            if used + wide > room {
                if c == ' ' {
                    continue;
                }
                rows.push(String::new());
                used = 0;
            }
            if let Some(row) = rows.last_mut() {
                row.push(c);
                used += wide;
            }
        }
    }
    rows.iter()
        .enumerate()
        .map(|(i, r)| {
            let start = if i == 0 {
                label.to_string()
            } else {
                " ".repeat(indent)
            };
            format!("{start}{}", r.trim_end())
        })
        .collect()
}

fn words(s: &str) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    let mut sp = None;
    for c in s.chars() {
        let isp = c == ' ';
        match v.last_mut() {
            Some(last) if sp == Some(isp) => last.push(c),
            _ => {
                v.push(c.to_string());
                sp = Some(isp);
            }
        }
    }
    v
}

/// Word-wraps styled text segments to width `w` into lines of spans.
pub fn wsegs(segs: &[(String, Style)], w: usize) -> Vec<Vec<Span<'static>>> {
    wsegs2(segs, w, w)
}

/// Word-wraps styled text segments into lines of spans: the first line `w0` wide, the
/// others `w`. Text that touches across segments (no space between, as in a highlighted
/// `https://...`) stays one word, so a line never breaks inside it except at the edge.
pub fn wsegs2(segs: &[(String, Style)], w0: usize, w: usize) -> Vec<Vec<Span<'static>>> {
    let (w0, w) = (w0.max(4), w.max(4));
    // words across segments: (is space, pieces with their style)
    let mut wds: Vec<(bool, Vec<(String, Style)>)> = vec![];
    for (t, st) in segs {
        for wd in words(t) {
            let sp = wd.starts_with(' ');
            match wds.last_mut() {
                Some((s, p)) if *s == sp => p.push((wd, *st)),
                _ => wds.push((sp, vec![(wd, *st)])),
            }
        }
    }
    let lim = |ls: &Vec<Vec<Span<'static>>>| if ls.is_empty() { w0 } else { w };
    let mut ls = vec![];
    let mut cur: Vec<Span<'static>> = vec![];
    let mut cw = 0;
    for (sp, ps) in wds {
        let ww: usize = ps.iter().map(|p| p.0.width()).sum();
        if sp {
            if cw == 0 {
                continue;
            }
            if cw + ww > lim(&ls) {
                ls.push(std::mem::take(&mut cur));
                cw = 0;
                continue;
            }
            cur.extend(ps.into_iter().map(|(t, s)| Span::styled(t, s)));
            cw += ww;
            continue;
        }
        if cw + ww > lim(&ls) && cw > 0 {
            while let Some(l) = cur.last() {
                if l.content.trim().is_empty() {
                    cur.pop();
                } else {
                    break;
                }
            }
            ls.push(std::mem::take(&mut cur));
            cw = 0;
        }
        if ww > lim(&ls) {
            for (t, st) in ps {
                let mut b = String::new();
                for c in t.chars() {
                    let x = c.width().unwrap_or(0);
                    if cw + x > lim(&ls) {
                        if !b.is_empty() {
                            cur.push(Span::styled(std::mem::take(&mut b), st));
                        }
                        ls.push(std::mem::take(&mut cur));
                        cw = 0;
                    }
                    b.push(c);
                    cw += x;
                }
                if !b.is_empty() {
                    cur.push(Span::styled(b, st));
                }
            }
            continue;
        }
        cur.extend(ps.into_iter().map(|(t, s)| Span::styled(t, s)));
        cw += ww;
    }
    if !cur.is_empty() || ls.is_empty() {
        ls.push(cur);
    }
    ls
}

/// The width of each character of `s` as the screen draws it: a whole cluster, such as an emoji
/// with a skin tone or a variation selector, counts on its first character, the rest is 0.
pub(crate) fn charw(s: &str) -> Vec<usize> {
    let mut o = vec![];
    // control characters end a cluster and are not drawn
    for part in s.split_inclusive(char::is_control) {
        let text = part.trim_end_matches(char::is_control);
        for g in Span::raw(text).styled_graphemes(Style::new()) {
            o.push(g.symbol.width());
            o.resize(o.len() + g.symbol.chars().count() - 1, 0);
        }
        o.resize(o.len() + part[text.len()..].chars().count(), 0);
    }
    o
}

/// Input box layout for width `w` as (start, end) character indices of each visual line.
pub fn inlay(s: &str, w: usize) -> (Vec<usize>, Vec<usize>) {
    let w = w.max(2);
    let cs: Vec<char> = s.chars().collect();
    let mut tk = vec![false; cs.len()];
    let mut i = 0;
    while i < cs.len() {
        if cs[i] == '[' {
            let t: String = cs[i..].iter().take(48).collect();
            if let Some((_, l)) = atok(&t) {
                for x in tk.iter_mut().take(i + l).skip(i + 1) {
                    *x = true;
                }
                i += l;
                continue;
            }
        }
        i += 1;
    }
    let cw = charw(s);
    let mut st = vec![0];
    let mut en = vec![];
    let mut col = 0;
    let mut brk: Option<usize> = None;
    for i in 0..cs.len() {
        let c = cs[i];
        if c == '\n' {
            en.push(i);
            st.push(i + 1);
            col = 0;
            brk = None;
            continue;
        }
        let x = cw[i];
        if c == ' ' && !tk[i] {
            if col + x > w {
                en.push(i + 1);
                st.push(i + 1);
                col = 0;
                brk = None;
            } else {
                col += x;
                brk = Some(i + 1);
            }
            continue;
        }
        if col + x > w {
            let s0 = st.last().copied().unwrap_or(0);
            let b = brk.filter(|&b| b > s0 && b <= i).unwrap_or(i);
            en.push(b);
            st.push(b);
            col = cw[b..i].iter().sum();
            brk = None;
            // a wide character may not fit after the carried word either
            if col + x > w {
                en.push(i);
                st.push(i);
                col = 0;
            }
        }
        col += x;
    }
    en.push(cs.len());
    (st, en)
}

/// Wraps the input `s` to width `w`: the visual lines and the cursor as (column, line) for character index `cur`.
pub fn inwrap(s: &str, cur: usize, w: usize) -> (Vec<String>, (usize, usize)) {
    let w = w.max(2);
    let cs: Vec<char> = s.chars().collect();
    let (st, en) = inlay(s, w);
    let mut ls: Vec<String> = st
        .iter()
        .zip(&en)
        .map(|(&a, &b)| {
            cs[a..b]
                .iter()
                .collect::<String>()
                .trim_end_matches(' ')
                .to_string()
        })
        .collect();
    let cur = cur.min(cs.len());
    let mut cy = st.iter().rposition(|&a| a <= cur).unwrap_or(0);
    let mut cx: usize = charw(s)[st[cy]..cur].iter().sum();
    if cx >= w {
        if cur == cs.len() {
            ls.push(String::new());
            cy = ls.len() - 1;
            cx = 0;
        } else {
            cx = w - 1;
        }
    }
    (ls, (cx, cy))
}

/// The visible stand-in for a control character.
fn visible(c: char) -> char {
    match c {
        '\u{0}'..='\u{1f}' => char::from_u32(0x2400 + c as u32).unwrap_or('\u{fffd}'),
        '\u{7f}' => '\u{2421}',
        _ => '\u{fffd}',
    }
}

/// Replaces every control character except the newline with a visible stand-in.
pub(crate) fn defang(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c != '\n' && c.is_control() {
                visible(c)
            } else {
                c
            }
        })
        .collect()
}

/// A command as the permission prompt shows it: controls and line breaks are visible, nothing is cut.
pub fn askline(s: &str) -> String {
    defang(s).replace('\n', "\u{23ce}")
}

/// Cuts `s` into rows at most `w` columns wide and keeps every character, unlike `wrap`. A
/// grapheme, such as a joined emoji, stays in one row.
pub fn chop(s: &str, w: usize) -> Vec<String> {
    let mut o = vec![];
    let mut l = String::new();
    let mut n = 0;
    for (c, x) in s.chars().zip(charw(s)) {
        if n + x > w && n > 0 {
            o.push(std::mem::take(&mut l));
            n = 0;
        }
        l.push(c);
        n += x;
    }
    o.push(l);
    o
}

/// The start of `s` that takes at most `w` columns. It ends between two graphemes, so a joined
/// emoji stays whole, and a control character counts as one column, as in `str::width`.
pub fn head(s: &str, w: usize) -> &str {
    let (mut end, mut n) = (0, 0);
    for part in s.split_inclusive(char::is_control) {
        let text = part.trim_end_matches(char::is_control);
        for g in Span::raw(text).styled_graphemes(Style::new()) {
            n += g.symbol.width();
            if n > w {
                return &s[..end];
            }
            end += g.symbol.len();
        }
        for c in part[text.len()..].chars() {
            n += 1;
            if n > w {
                return &s[..end];
            }
            end += c.len_utf8();
        }
    }
    s
}

/// The end of `s` that takes at most `w` columns, measured and cut like `head`.
pub fn tail(s: &str, w: usize) -> &str {
    let ws: Vec<usize> = s
        .chars()
        .zip(charw(s))
        .map(|(c, x)| if c.is_control() { 1 } else { x })
        .collect();
    let mut n: usize = ws.iter().sum();
    if n <= w {
        return s;
    }
    for ((i, _), x) in s.char_indices().zip(ws) {
        if n <= w && x > 0 {
            return &s[i..];
        }
        n -= x;
    }
    ""
}

/// `s` in at most `w` columns, with `mark` where the rest is missing.
pub fn fit_text(s: &str, w: usize, mark: char) -> String {
    if head(s, w).len() == s.len() {
        s.to_string()
    } else {
        format!("{}{mark}", head(s, w.saturating_sub(1)))
    }
}

/// `s` followed by the spaces that fill it up to `w` columns, so the next column lines up.
pub fn padded(s: &str, w: usize) -> String {
    format!("{s}{}", " ".repeat(w.saturating_sub(s.width())))
}

/// Drops every control character, for text that goes into the window title.
pub(crate) fn untitled(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

/// Replaces any cell whose symbol holds a control character with a visible stand-in.
pub(crate) fn defang_buf(b: &mut Buffer) {
    for c in &mut b.content {
        if let Some(x) = c.symbol().chars().find(|x| x.is_control()) {
            c.set_char(visible(x));
        }
    }
}

/// The text of terminal output `s` as it would stay on screen: no escape sequences or control
/// characters, tabs as spaces, and a line rewritten after a carriage return only once.
pub(crate) fn strip(s: &str) -> String {
    let mut o = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' {
            if it.peek() == Some(&'[') {
                it.next();
                while let Some(&n) = it.peek() {
                    it.next();
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            } else if matches!(it.peek(), Some(']' | 'P' | 'X' | '^' | '_')) {
                // OSC (hyperlink, title), DCS, SOS, PM and APC (sixel and kitty images, tmux
                // passthrough) carry a string that runs to BEL or ESC \
                it.next();
                while let Some(n) = it.next() {
                    if n == '\x07' {
                        break;
                    }
                    if n == '\x1b' {
                        if it.peek() == Some(&'\\') {
                            it.next();
                        }
                        break;
                    }
                }
            } else {
                // a charset switch such as ESC ( B has bytes between ESC and its final byte
                while it.next_if(|n| (' '..='/').contains(n)).is_some() {}
                it.next();
            }
        } else if c == '\r' {
            // as in a terminal, the line only goes when something comes after the \r
            if it.peek().is_some_and(|&n| n != '\n' && n != '\r') {
                if let Some(p) = o.rfind('\n') {
                    o.truncate(p + 1);
                } else {
                    o.clear();
                }
            }
        } else if c == '\t' {
            o.push_str("    ");
        } else if !c.is_control() || c == '\n' {
            o.push(c);
        }
    }
    o
}

#[cfg(test)]
mod strip_tests {
    use super::strip;

    #[test]
    fn osc_sequences_are_removed_whole() {
        assert_eq!(
            strip("a\x1b]8;;https://x.y\x1b\\link\x1b]8;;\x1b\\ b"),
            "alink b"
        );
        assert_eq!(strip("\x1b]0;title\x07ok"), "ok");
        assert_eq!(strip("\x1b[1mbold\x1b[0m"), "bold");
    }

    #[test]
    fn strings_of_images_and_passthrough_are_removed_whole() {
        // a sixel image (DCS), a kitty image (APC) and an OSC 52 wrapped for tmux
        assert_eq!(strip("a\x1bPq#0;2;0;0;0#0~~\x1b\\b"), "ab");
        assert_eq!(strip("x\x1b_Gf=24,s=1;AAAA\x1b\\y"), "xy");
        assert_eq!(strip("1\x1bPtmux;\x1b\x1b]52;c;aGk=\x07\x1b\\2"), "12");
        assert_eq!(strip("p\x1b^note\x1b\\q\x1bXs\x1b\\r"), "pqr");
    }

    #[test]
    fn charset_escapes_are_removed_whole() {
        // what tput sgr0 prints for xterm-256color
        assert_eq!(strip("\x1b[1mbold\x1b(B\x1b[m"), "bold");
        assert_eq!(strip("a\x1b)0b\x1b7c"), "abc");
    }

    #[test]
    fn a_line_stays_until_text_after_a_carriage_return_replaces_it() {
        assert_eq!(strip("Step 1\rStep 2\rStep 3\r"), "Step 3");
        assert_eq!(strip("a\r\r\nb\r\r\n"), "a\nb\n");
        assert_eq!(strip("50%\r100%\r\ndone\r\x1b[K"), "100%\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::widgets::Paragraph;

    #[test]
    fn prompt_commands_show_every_character() {
        assert_eq!(
            askline("echo ok\nrm -rf ~\x1b[2J"),
            "echo ok\u{23ce}rm -rf ~\u{241b}[2J"
        );
    }

    #[test]
    fn a_long_value_goes_on_under_itself() {
        assert_eq!(
            hanging("Name:   one two three", 8, 16),
            ["Name:   one two", "        three"]
        );
        assert_eq!(hanging("Name:   ab", 8, 40), ["Name:   ab"]);
        assert_eq!(
            hanging("Path:   ~/config/noname/permissions.json", 8, 24),
            ["Path:   ~/config/noname/", "        permissions.json"]
        );
        let long = hanging("Path:   aaaaaaaaaaaaaaaaaaaa", 8, 16);
        assert_eq!(long.len(), 3, "{long:?}");
        assert!(long.iter().all(|r| r.len() <= 16), "{long:?}");
    }

    #[test]
    fn wrapped_lines_keep_their_indentation() {
        assert_eq!(
            wrap("list:\n  one two three\n\nend", 9),
            ["list:", "  one two", "  three", "", "end"]
        );
        assert_eq!(wrap("if x:\n\treturn", 20), ["if x:", "    return"]);
        assert!(
            wrap(&format!("{}a b c", " ".repeat(50)), 10)
                .iter()
                .all(|l| l.len() <= 10)
        );
    }

    #[test]
    fn chopped_rows_fit_the_width_and_keep_every_character() {
        let s = "a  b 界界界 \u{2764}\u{fe0f}\u{2764}\u{fe0f}\u{2764}\u{fe0f}   c";
        for w in 2..20 {
            let v = chop(s, w);
            assert_eq!(v.concat(), s);
            for l in v {
                let sp = Span::raw(l);
                let n: usize = sp
                    .styled_graphemes(Style::new())
                    .map(|g| g.symbol.width())
                    .sum();
                assert!(n <= w, "{n} > {w}: {sp:?}");
            }
        }
    }

    #[test]
    fn a_joined_emoji_is_not_chopped_apart() {
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        assert_eq!(
            chop(&format!("ab{family}cd"), 4),
            [format!("ab{family}"), "cd".into()]
        );
        assert_eq!(
            chop(&format!("abc{family}"), 4),
            ["abc".to_string(), family.into()]
        );
    }

    #[test]
    fn cuts_count_columns_and_keep_graphemes_whole() {
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let s = format!("a界{family}e\u{301}\u{2764}\u{fe0f}b");
        for w in 0..12 {
            for (part, whole) in [
                (head(&s, w), s.starts_with(head(&s, w))),
                (tail(&s, w), s.ends_with(tail(&s, w))),
            ] {
                assert!(whole && part.width() <= w, "{w}: {part:?}");
                let halves = part.matches('\u{200d}').count();
                assert!(halves == 0 || part.contains(family), "{w}: {part:?}");
                assert!(!part.starts_with(['\u{301}', '\u{fe0f}']), "{w}: {part:?}");
            }
            let f = fit_text(&s, w, '~');
            assert!(f.width() <= w.max(1), "{w}: {f:?}");
        }
        assert_eq!(head(&s, 5), format!("a界{family}"));
        assert_eq!(tail(&s, 3), "\u{2764}\u{fe0f}b");
        assert_eq!(tail(&s, 4), "e\u{301}\u{2764}\u{fe0f}b");
    }

    #[test]
    fn ascii_is_cut_as_by_character_count() {
        let s = "ab\tcd\nef";
        for w in 0..10 {
            let n = w.min(s.len());
            assert_eq!(head(s, w), &s[..n], "{w}");
            assert_eq!(tail(s, w), &s[s.len() - n..], "{w}");
        }
        assert_eq!(fit_text("abcdef", 6, '~'), "abcdef");
        assert_eq!(fit_text("abcdef", 5, '…'), "abcd…");
        assert_eq!(fit_text("abcdef", 0, '…'), "…");
        assert_eq!(fit_text("", 0, '~'), "");
        assert_eq!(padded("ab", 4), "ab  ");
        assert_eq!(padded("界界", 6), "界界  ");
        assert_eq!(padded("abc", 2), "abc");
    }

    #[test]
    fn controls_become_visible() {
        assert_eq!(
            defang("a\x1b]52;c;QQ==\x07b\nc"),
            "a\u{241b}]52;c;QQ==\u{2407}b\nc"
        );
        assert_eq!(untitled("x\x1b]52;c;QQ==\x07y"), "x]52;c;QQ==y");
    }

    #[test]
    fn drawn_text_has_no_control_cells() {
        let mut t = Terminal::new(TestBackend::new(40, 3)).expect("the test backend cannot fail");
        t.draw(|f| {
            f.render_widget(Paragraph::new("a\x1b]0;x\x07b\u{9b}c"), f.area());
            f.buffer_mut()
                .set_stringn(0, 2, "\x1b[2J", 10, Style::new());
            f.buffer_mut()[(5, 2)].set_symbol("\x1b");
            defang_buf(f.buffer_mut());
        })
        .expect("the test backend cannot fail");
        let b = t.backend().buffer();
        assert!(
            b.content
                .iter()
                .all(|c| !c.symbol().chars().any(char::is_control))
        );
        assert_eq!(b[(5, 2)].symbol(), "\u{241b}");
    }

    #[test]
    fn every_character_has_a_width() {
        let odd = [
            "a",
            "\u{e9}",
            "e\u{301}",
            "\u{301}",
            "\u{200d}",
            "\u{200b}",
            "\u{feff}",
            "\u{ad}",
            "\r",
            "\n",
            "\t",
            "\u{85}",
            "\u{7f}",
            "\u{1f469}\u{200d}\u{1f4bb}",
            "\u{1f1e8}\u{1f1ed}",
            "\u{1f1e8}",
            "\u{2764}\u{fe0f}",
            "\u{fe0f}",
            "\u{1f3fd}",
            "\u{65e5}",
            "\u{1100}\u{1161}\u{11a8}",
            "\u{0e33}",
            "\u{202e}",
            "\u{2028}",
            "\u{600}",
            " ",
        ];
        let mut x = 7u64;
        for _ in 0..2_000 {
            let mut s = String::new();
            for _ in 0..6 {
                x = x
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                s += odd[(x >> 33) as usize % odd.len()];
            }
            let v = charw(&s);
            assert_eq!(v.len(), s.chars().count(), "{s:?}");
            let n = s.chars().count();
            for w in [2, 3, 5, 8] {
                for cur in 0..=n {
                    let (ls, (cx, cy)) = inwrap(&s, cur, w);
                    assert!(
                        cy < ls.len().max(1) + 1 && cx <= w.max(2),
                        "{s:?} {cur} {w} {cy} {cx}"
                    );
                }
            }
        }
    }

    #[test]
    fn wide_characters_stay_inside_the_input() {
        let v = inwrap(" [image #1]\u{65e5} /", 0, 11).0;
        assert!(v.iter().all(|l| l.width() <= 11), "{v:?}");
    }
}
