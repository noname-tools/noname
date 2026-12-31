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

/// The lines that were on screen in the last frame while the view is scrolled up.
struct Was {
    from: usize,
    text: Vec<String>,
    /// Number after the last line of the chat.
    end: usize,
}

impl Was {
    fn of(a: &App) -> Was {
        let (_, n, from, _) = a.cg.get();
        let (org, bt) = (a.org.get(), a.btx.borrow());
        let n = if a.scr.get() > 0 { n } else { 0 };
        let at = from.saturating_sub(org);
        Was {
            from,
            text: bt.iter().skip(at).take(n).cloned().collect(),
            end: org + bt.len(),
        }
    }
}

impl V1 {
    /// Draws the conversation, or the logo while there is none.
    pub(super) fn draw_chat(&mut self, f: &mut Frame, a: &App, g: &Geo) {
        if a.bs.is_empty() && a.loading().is_none() {
            self.sh.clear(a);
            a.cg.set((0, 0, 0, 0));
            if g.mid {
                draw_logo_empty(f, a, g);
            }
            return;
        }
        let bh = g.bh as usize;
        let was = Was::of(a);
        self.sh.update(a, g.w, a.scr.get().saturating_add(bh));
        let nb = self.sh.len();
        self.hold(a, &was, nb.saturating_sub(bh));
        let mut scr = self.scroll(a, nb.saturating_sub(bh));
        // links of the visible lines, found with a margin so a wrapped link that
        // starts above or ends below the screen still opens whole
        let (v0, vn) = if nb <= bh {
            (0, nb)
        } else {
            (nb - bh - scr.min(nb - bh), bh)
        };
        let from = v0.saturating_sub(16);
        let mut ls = self.sh.lines(a, from..(v0 + vn + 16).min(nb));
        let mut wl = links(&ls, 0, ls.len(), g.w);
        wl.iter_mut().for_each(|l| l.0 += from);
        a.bv.set((nb, bh));
        scr = scr.min(nb.saturating_sub(bh));
        ls.drain(..v0 - from);
        ls.truncate(vn);
        let pad_top = (bh - ls.len()) as u16;
        let seen = Seen {
            y0: g.top + pad_top,
            s0: nb.saturating_sub(ls.len() + scr),
            n: ls.len(),
        };
        a.cg.set((seen.y0, seen.n, a.org.get() + seen.s0, g.x0));
        let ul = set_links(a, g.x0, &seen, wl);
        f.render_widget(Paragraph::new(ls), g.col(seen.y0, g.bh - pad_top));
        let buf = f.buffer_mut();
        for (y, xa, xb) in ul {
            for x in xa..xb.min(g.x0 + g.w as u16) {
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
        draw_unseen(f, g, &seen);
        if scr > 0 && a.prep.get() {
            f.render_widget(
                Paragraph::new(Span::styled("  ↑ older messages follow…", st(FA()))),
                g.col(g.top - 1, 1),
            );
        }
        if g.mid {
            draw_logo_behind(f, g);
        }
    }

    /// Keeps a view that is scrolled up on its lines when the text below them grows or shrinks:
    /// the scroll position counts from the bottom, so it takes on the difference. When the lines
    /// themselves moved (a new width, details shown or hidden) it stays as it is.
    fn hold(&mut self, a: &App, was: &Was, mx: usize) {
        let up = a.scr.get();
        if up > a.smax.get() {
            // the top of the chat, or a place that comes back once all of it is laid out again
            return;
        }
        let (org, bt) = (a.org.get(), a.btx.borrow());
        let same = (was.from..)
            .zip(&was.text)
            .filter(|(i, t)| i.checked_sub(org).and_then(|i| bt.get(i)) == Some(t))
            .count();
        // a tool that runs in view changes its line on every frame, so most lines have to do
        if up == 0 || same * 2 <= was.text.len() {
            return;
        }
        let to = (up + org + bt.len()).saturating_sub(was.end).max(1).min(mx);
        self.sf += to as f32 - up as f32;
        a.scr.set(to);
    }

    /// Moves the scroll position a step towards where the user scrolled, at most `mx` lines up, and returns it.
    fn scroll(&mut self, a: &App, mx: usize) -> usize {
        a.smax.set(mx);
        let tg = a.scr.get().min(mx) as f32;
        let n = a.t.saturating_sub(self.lt).min(60) as i32;
        self.sf += (tg - self.sf) * (1.0 - 0.55f32.powi(n));
        if (tg - self.sf).abs() < 0.4 {
            self.sf = tg;
        }
        self.sf.round() as usize
    }
}

/// Says on the free rows around the conversation how much of an open permission question is
/// scrolled out of view, because its keys work all the same.
fn draw_unseen(f: &mut Frame, g: &Geo, seen: &Seen) {
    let (from, to) = ASKED.get();
    let above = seen.s0.clamp(from, to) - from;
    let below = to - (seen.s0 + seen.n).clamp(from, to);
    for (n, y, arrow, key) in [
        (above, g.top - 1, "↑", "page up"),
        (below, g.top + g.bh, "↓", "page down"),
    ] {
        if n > 0 {
            let s = if n == 1 { "" } else { "s" };
            let t = format!("{arrow} {n} more line{s} of this request  ·  {key}");
            f.render_widget(
                Paragraph::new(Line::from(vec![pad(2), Span::styled(t, st(PK()).bold())])),
                g.col(y, 1),
            );
        }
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
        match lk
            .iter()
            .find(|x| x.0 == y && x.1 < x0 + xb && x0 + xa < x.2)
        {
            // the visible start of a link that the edge cuts
            Some(x) if u.strip_suffix('~').is_some_and(|u| x.3.starts_with(u)) => {
                ul.push((y, x.1, x.2))
            }
            Some(_) => {}
            None => {
                lk.push((y, x0 + xa, x0 + xb, u));
                ul.push((y, x0 + xa, x0 + xb));
            }
        }
    }
    ul
}

/// Highlights the hits of an open search; the current one is reversed.
fn mark_hits(buf: &mut Buffer, a: &App, g: &Geo, seen: &Seen) {
    let (x0, hits) = (g.x0, a.fhits());
    let ix = a.fsel(&hits);
    let org = a.org.get();
    for (j, &(i, x, hw)) in hits.iter().enumerate() {
        let Some(y) = i.checked_sub(org).and_then(|i| seen.row(i)) else {
            continue;
        };
        for xx in x0 + x as u16..(x0 + (x + hw) as u16).min(x0 + g.w as u16) {
            if let Some(c) = buf.cell_mut((xx, y)) {
                if j == ix {
                    c.modifier.insert(Modifier::REVERSED | Modifier::BOLD);
                } else {
                    c.modifier.insert(Modifier::UNDERLINED);
                    c.fg = PE();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn view() -> V1 {
        V1 {
            db: [0.0; 3],
            lt: 0,
            sf: 0.0,
            bg: None,
            sh: Sheet::default(),
        }
    }

    /// Draws `a` once every animation has ended and returns the rows of the screen.
    fn screen(v: &mut V1, a: &mut App, w: u16, h: u16) -> Vec<String> {
        a.t += 1000;
        let mut t = Terminal::new(TestBackend::new(w, h)).expect("the test backend cannot fail");
        t.draw(|f| v.draw(f, a))
            .expect("the test backend cannot fail");
        let b = t.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| b[(x, y)].symbol()).collect())
            .collect()
    }

    fn asking(cmd: &str) -> App {
        let mut a = App::new();
        a.bs = vec![B::Ask(noname::Ask {
            cmd: cmd.into(),
            ..Default::default()
        })];
        a.ask = Some(0);
        a
    }

    #[test]
    fn a_question_shows_the_rule_p_would_write() {
        let mut a = asking("cargo test -p x");
        let s = screen(&mut view(), &mut a, 80, 24).concat();
        assert!(!s.contains("[p]") && s.contains("[a] always allow"), "{s}");
        if let Some(B::Ask(k)) = a.bs.first_mut() {
            k.save = vec!["Bash(cargo test *)".into()];
        }
        let rows = screen(&mut view(), &mut a, 80, 24);
        let at = rows
            .iter()
            .position(|r| r.contains("[p] always in this project:"))
            .expect("the row for p");
        assert!(rows[at + 1].contains("Bash(cargo test *)"), "{rows:?}");
    }

    #[test]
    fn a_withdrawn_request_is_not_called_denied() {
        let mut a = asking("ls");
        if let Some(B::Ask(k)) = a.bs.first_mut() {
            k.ans = Some('w');
        }
        a.ask = None;
        let s = screen(&mut view(), &mut a, 80, 24).concat();
        assert!(s.contains("withdrawn") && !s.contains("denied"), "{s}");
    }

    #[test]
    fn a_long_request_says_what_is_out_of_view_and_scrolls_to_all_of_it() {
        let words: Vec<String> = (100..500).map(|i| format!("word{i}")).collect();
        let mut a = asking(&words.join("_"));
        let mut v = view();
        let s = screen(&mut v, &mut a, 80, 24).concat();
        assert!(s.contains("word499") && s.contains("[y] allow"), "{s}");
        assert!(!s.contains("word100"), "{s}");
        assert!(s.contains("more lines of this request  ·  page up"), "{s}");
        assert!(!s.contains("page down"), "{s}");
        a.scr.set(a.smax.get());
        let s = screen(&mut v, &mut a, 80, 24).concat();
        assert!(s.contains("| word100"), "{s}");
        assert!(
            s.contains("more lines of this request  ·  page down"),
            "{s}"
        );
        assert!(!s.contains("page up"), "{s}");
        a.scr.set(0);
        let s = screen(&mut v, &mut a, 80, 80).concat();
        assert!(s.contains("word100") && s.contains("word499"), "{s}");
        assert!(!s.contains("of this request"), "{s}");
    }

    #[test]
    fn the_request_box_holds_the_whole_text() {
        let cmd = format!("echo {}; END", "a ".repeat(2000));
        let text: String = body(&asking(&cmd), 80)
            .iter()
            .filter_map(|l| Some(l.spans.get(2)?.content.to_string()))
            .collect();
        assert!(text.contains(&cmd), "{text}");
    }

    #[test]
    fn wide_characters_stay_inside_the_request_box() {
        for w in [24, 40, 64, 120] {
            let mut a = asking(&format!("echo {} ; END", "界".repeat(60)));
            let s = screen(&mut view(), &mut a, w, 50).concat();
            let s = s.replace([' ', '|'], "");
            assert_eq!(s.matches('界').count(), 60, "{w}: {s}");
            assert!(s.contains(";END"), "{w}: {s}");
        }
    }

    #[test]
    fn the_same_label_opens_the_link_of_its_own_message() {
        let mut a = App::new();
        a.bs = vec![
            B::T("first [here](https://one.example/a)".into()),
            B::T("second [here](https://two.example/b)".into()),
        ];
        let s = screen(&mut view(), &mut a, 80, 30);
        let lk = a.links.borrow();
        for (word, u) in [("first", "one.example/a"), ("second", "two.example/b")] {
            let y = s.iter().position(|l| l.contains(word)).unwrap_or(0) as u16;
            let at: Vec<&str> = lk.iter().filter(|x| x.0 == y).map(|x| &*x.3).collect();
            assert_eq!(at, [format!("https://{u}")], "{s:?}");
        }
    }

    fn lines(n: usize) -> Vec<B> {
        (0..n).map(|i| B::Sys(format!("line {i}"))).collect()
    }

    #[test]
    fn a_scrolled_up_view_stays_on_its_lines_while_text_comes_in_below() {
        let mut a = App::new();
        a.bs = lines(60);
        let mut v = view();
        screen(&mut v, &mut a, 80, 30);
        a.scr.set(20);
        let at = |s: &[String]| s.iter().position(|l| l.contains("- line 30 "));
        let before = at(&screen(&mut v, &mut a, 80, 30));
        assert!(before.is_some());
        for n in [61, 70, 69, 90] {
            a.bs = lines(n);
            let s = screen(&mut v, &mut a, 80, 30);
            assert_eq!(at(&s), before, "{n}: {s:?}");
            assert!(s.concat().contains(&format!("↓ {}", n - 40)), "{n}: {s:?}");
        }
        // at the bottom the view follows the text
        a.scr.set(0);
        screen(&mut v, &mut a, 80, 30);
        a.bs = lines(120);
        let s = screen(&mut v, &mut a, 80, 30);
        assert!(s.concat().contains("- line 119 "), "{s:?}");
    }

    #[test]
    fn a_view_far_up_comes_back_after_a_huge_chat_is_laid_out_again() {
        let mut a = App::new();
        a.bs = (0..20_000)
            .map(|i| B::T(format!("answer {i} {}", "word ".repeat(40))))
            .collect();
        let mut v = view();
        let all = |v: &mut V1, a: &mut App| {
            for _ in 0..5000 {
                let s = screen(v, a, 100, 30);
                if !a.prep.get() {
                    return s;
                }
            }
            panic!("the chat is never laid out");
        };
        all(&mut v, &mut a);
        a.scr.set(a.smax.get() / 2);
        for _ in 0..60 {
            all(&mut v, &mut a);
        }
        let (at, was) = (a.scr.get(), all(&mut v, &mut a));
        a.open = !a.open;
        screen(&mut v, &mut a, 100, 30);
        assert!(a.smax.get() < at, "only the end is laid out at first");
        a.open = !a.open;
        for _ in 0..60 {
            all(&mut v, &mut a);
        }
        assert_eq!(all(&mut v, &mut a), was);
    }

    #[test]
    fn a_new_width_keeps_the_distance_to_the_bottom() {
        let mut a = App::new();
        a.bs = (0..60)
            .map(|i| B::U(format!("{i} {}", "word ".repeat(20)), String::new()))
            .collect();
        let mut v = view();
        screen(&mut v, &mut a, 130, 30);
        a.scr.set(20);
        screen(&mut v, &mut a, 130, 30);
        screen(&mut v, &mut a, 60, 30);
        assert_eq!(a.scr.get(), 20);
    }

    fn drawn(a: &App) -> Buffer {
        let mut t = Terminal::new(TestBackend::new(80, 30)).expect("the test backend cannot fail");
        let mut v = view();
        t.draw(|f| v.draw(f, a))
            .expect("the test backend cannot fail");
        t.backend().buffer().clone()
    }

    #[test]
    fn the_input_cursor_is_right_behind_an_emoji_of_several_characters() {
        for e in [
            "\u{2764}\u{fe0f}",
            "\u{1f44d}\u{1f3fd}",
            "\u{1f469}\u{200d}\u{1f4bb}",
        ] {
            let mut a = App::new();
            a.inp = format!("{e}{e}{e}X");
            a.cur = a.inp.chars().count();
            a.t += 1000;
            let b = drawn(&a);
            let (cx, cy) = a.cp.get().expect("cursor");
            let x = (0..80).find(|&x| b[(x, cy)].symbol() == "X").expect("X");
            assert_eq!(cx, x + 1, "{e:?}");
        }
    }

    #[test]
    fn copy_stays_on_the_word_behind_an_emoji_of_several_characters() {
        for line in [
            "\u{26a0}\u{fe0f} run rm -i now",
            "\u{1f44d}\u{1f3fd} run rm -i now",
        ] {
            let mut a = App::new();
            a.bs = vec![B::T(line.into())];
            a.t += 1000;
            let b = drawn(&a);
            let (x, y) = (0..30)
                .flat_map(|y| (0..76).map(move |x| (x, y)))
                .find(|&(x, y)| {
                    (0..4).map(|i| b[(x + i, y)].symbol()).collect::<String>() == "run "
                })
                .expect("run");
            let p = a.cpos(x, y).expect("in chat");
            a.csel = Some((p, (p.0, p.1 + 2)));
            assert_eq!(a.ctext(), "run", "{line:?}");
            a.csel = a.word(p);
            assert_eq!(a.ctext(), "run", "{line:?}");
        }
    }

    #[test]
    fn find_marks_the_hit_behind_an_emoji_of_several_characters() {
        let mut a = App::new();
        a.bs = vec![B::T(
            "\u{2705}\u{26a0}\u{fe0f}\u{2764}\u{fe0f} then delete".into(),
        )];
        screen(&mut view(), &mut a, 80, 30);
        a.fs = Some(("delete".into(), (usize::MAX, 0)));
        a.t += 1000;
        let b = drawn(&a);
        let marked: String = (0..29)
            .flat_map(|y| (0..80).map(move |x| (x, y)))
            .filter(|&p| b[p].modifier.contains(Modifier::REVERSED))
            .map(|p| b[p].symbol())
            .collect();
        assert_eq!(marked, "delete");
    }

    #[test]
    fn a_double_click_takes_a_combining_accent_but_not_the_comma() {
        let mut a = App::new();
        a.bs = vec![B::T("cafe\u{301}, then".into())];
        screen(&mut view(), &mut a, 80, 30);
        let found = a
            .btx
            .borrow()
            .iter()
            .enumerate()
            .find_map(|(i, l)| l.find("cafe").map(|x| (i, x as u16)));
        let (i, x) = found.expect("line");
        a.csel = a.word((a.org.get() + i, x));
        assert_eq!(a.ctext(), "cafe\u{301}");
    }

    #[test]
    fn a_deeply_indented_code_line_stays_on_screen() {
        let mut a = App::new();
        a.bs = vec![B::T(format!(
            "```py\n{}result = compute(value)\n```",
            "\t".repeat(8)
        ))];
        let v = screen(&mut view(), &mut a, 40, 30);
        let flat: String = v
            .concat()
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '|')
            .collect();
        assert!(flat.contains("compute(value)"), "{v:?}");
    }
}
