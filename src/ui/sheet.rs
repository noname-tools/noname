//! The drawn conversation. A long chat has far more lines than one frame can build, so its blocks are drawn
//! in parts that stay until something in them changes. After a new width or theme, or with another chat, the
//! parts come back from the newest one up, a few on every frame, so the window never waits for them.

use crate::*;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::time::{Duration, Instant};

/// Blocks a part has at least, unless the chat ends before.
const BLOCKS: usize = 32;
/// Blocks at the end of the chat whose animations play; further up everything is done at once.
const LIVE: usize = 40;
/// With more changed parts than this it is another chat.
const CHANGED: usize = 4;
/// With more new blocks than this a chat was loaded.
const LOADED: usize = 256;
/// Time a frame may take for parts that nobody sees yet.
const BUDGET: Duration = Duration::from_millis(8);
/// Number of the first line drawn. Lines above it count down from there, so the numbers of the lines
/// below stay the same while older parts come in.
const ORIGIN: usize = 1 << 40;
/// Parts that always keep their lines; with more, only those around the view do.
const KEPT: usize = 16;
/// Lines above those asked for from which on a part keeps only its text.
const FAR: usize = 512;

struct Part {
    /// The blocks in it.
    r: Range<usize>,
    /// Fingerprint of those blocks when they were drawn.
    sum: u64,
    /// Whether something in it was moving then.
    moves: bool,
    /// Its number of lines, known even when `lines` were dropped.
    n: usize,
    lines: Option<Vec<Line<'static>>>,
    links: Vec<(usize, u16, u16, String)>,
    asked: (usize, usize),
}

/// The parts drawn so far, without gaps up to the end of the chat.
#[derive(Default)]
pub(crate) struct Sheet {
    look: u64,
    w: usize,
    parts: VecDeque<Part>,
    foot: Vec<Line<'static>>,
}

/// What the lines depend on besides the blocks: width, details shown or not, and the colours.
fn look(a: &App, w: usize) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    (w, a.open, mdt()).hash(&mut h);
    [FG(), WH(), FA(), BASE()].hash(&mut h);
    [MU(), CY(), GR(), RD(), PE(), PK(), LI(), L2()].hash(&mut h);
    h.finish()
}

/// The last visible block before block `i`.
fn prev(a: &App, i: usize) -> Option<usize> {
    let v = a.bs[..i].iter().enumerate();
    v.rev().find(|(j, b)| !hid(a, *j, b)).map(|x| x.0)
}

/// Kind of the last visible block before block `i`, with 0 for a tool call that took more than its line
/// and so gets a free line after it.
fn before(a: &App, i: usize) -> Option<u8> {
    let j = prev(a, i)?;
    let B::Tl(t) = &a.bs[j] else {
        return Some(kind(&a.bs[j]));
    };
    let (mut n, mut run, mut k) = (1, t.st == St::Run, j);
    while !a.open
        && t.st != St::Err
        && let Some(p) = prev(a, k).filter(|&p| alike(&a.bs[p], &a.bs[j]))
    {
        n += 1;
        run |= matches!(&a.bs[p], B::Tl(t) if t.st == St::Run);
        k = p;
    }
    let tall = if n >= few(&a.bs[j]) {
        run
    } else {
        let bash = t.k == Tk::Bash && t.st == St::Ok;
        let task = t.k == Tk::Task && t.st == St::Run;
        shows(a, t) || (!a.open && (bash || task) && !t.body.is_empty())
    };
    Some(if tall { 0 } else { 4 })
}

/// Whether a part can start at block `i`: it is visible and no run of similar calls goes on over it.
fn starts(a: &App, i: usize) -> bool {
    let b = &a.bs[i];
    !hid(a, i, b) && (a.open || prev(a, i).is_none_or(|p| !alike(&a.bs[p], b)))
}

/// The end of a part that starts at block `from`.
fn end(a: &App, from: usize) -> usize {
    let n = a.bs.len();
    (from + BLOCKS..n).find(|&i| starts(a, i)).unwrap_or(n)
}

/// The start of a part that ends before block `to`.
fn start(a: &App, to: usize) -> usize {
    (1..=to.saturating_sub(BLOCKS))
        .rev()
        .find(|&i| starts(a, i))
        .unwrap_or(0)
}

/// Mixes in `s` by its place and length: a text that changed has another of the two.
fn txt(mix: &mut impl FnMut(usize), s: &str) {
    mix(s.as_ptr() as usize);
    mix(s.len());
}

/// Fingerprint of the blocks `r`, and whether something in them moves. It reads only what lies in the
/// block itself, because it runs over the whole chat on every frame.
fn state(a: &App, r: Range<usize>, fly: Option<usize>, w: usize) -> (u64, bool) {
    let calm = r.end + LIVE <= a.bs.len();
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    let mut mix = |x: usize| h = (h ^ x as u64).wrapping_mul(0x0100_0000_01b3).rotate_left(5);
    let mut moves = false;
    mix(before(a, r.start).map_or(9, usize::from));
    for (i, b) in a.bs.iter().enumerate().take(r.end).skip(r.start) {
        mix(usize::from(kind(b)));
        match b {
            B::U(s, _) => {
                txt(&mut mix, s);
                if fly == Some(i) {
                    let rows = s.lines().count() + 2 * s.len() / w.max(1);
                    moves |= a.t.saturating_sub(a.ts) < (w + 40 + 10 * rows) as u64;
                }
            }
            B::T(s) | B::Th(s) => {
                let on = a.streaming() == Some(i);
                txt(&mut mix, s);
                mix(usize::from(on));
                moves |= on;
            }
            B::Tl(t) => {
                for x in [t.st as usize, t.t0 as usize, t.t1 as usize] {
                    mix(x);
                }
                txt(&mut mix, &t.a);
                txt(&mut mix, &t.sum);
                mix(t.body.as_ptr() as usize);
                mix(t.body.len());
                let len = 40 + w + t.a.len().max(t.sum.len()) + 3 * t.body.len();
                let since = if t.t0 == 0 { a.to } else { t.t1.max(a.to) };
                moves |= t.st == St::Run || (!calm && a.t.saturating_sub(since) < len as u64);
            }
            B::Ask(k) => {
                txt(&mut mix, &k.cmd);
                mix(k.ans.map_or(0, |c| c as usize));
                mix(usize::from(a.ask == Some(i)));
                moves |= k.ans.is_none();
            }
            B::Qa(q, s) => {
                txt(&mut mix, q);
                txt(&mut mix, s);
            }
            B::Sys(s) | B::Err(s) => txt(&mut mix, s),
            B::Rc(s, t) => {
                txt(&mut mix, s);
                moves |= !calm && a.t.saturating_sub(*t) < s.len() as u64 + 2;
            }
        }
    }
    (h, moves)
}

impl Part {
    fn new(a: &App, r: Range<usize>, fly: Option<usize>, w: usize) -> Part {
        LK.with(|l| l.borrow_mut().clear());
        ASKED.set((0, 0));
        let calm = r.end + LIVE <= a.bs.len();
        let lines = part(a, w, r.clone(), before(a, r.start), fly, calm);
        let (sum, moves) = state(a, r.clone(), fly, w);
        Part {
            r,
            sum,
            moves,
            n: lines.len(),
            lines: Some(lines),
            links: LK.with(|l| std::mem::take(&mut *l.borrow_mut())),
            asked: ASKED.get(),
        }
    }
}

/// Writes the text of `l` into `t`; returns whether it was another one before.
fn text(l: &Line, t: &mut String) -> bool {
    let new = !reads(l, t);
    if new {
        t.clear();
        l.spans.iter().for_each(|sp| t.push_str(&sp.content));
    }
    new
}

/// The text of `l`, in no more memory than it needs: there is one for every line of the chat.
fn plain(l: &Line) -> String {
    let mut s = String::with_capacity(l.spans.iter().map(|sp| sp.content.len()).sum());
    l.spans.iter().for_each(|sp| s.push_str(&sp.content));
    s
}

impl Sheet {
    /// Number of lines drawn so far.
    pub(crate) fn len(&self) -> usize {
        self.parts.iter().map(|p| p.n).sum::<usize>() + self.foot.len()
    }

    #[cfg(test)]
    fn kept(&self) -> usize {
        self.parts
            .iter()
            .filter_map(|p| p.lines.as_ref())
            .map(Vec::len)
            .sum()
    }

    /// Forgets everything that was drawn.
    pub(crate) fn clear(&mut self, a: &App) {
        self.parts.clear();
        self.foot.clear();
        a.btx.borrow_mut().clear();
        a.org.set(ORIGIN);
        a.btv.update(|v| v + 1);
        a.prep.set(false);
    }

    /// Puts `p` in place of part `k`, on screen and in the text.
    fn put(&mut self, a: &App, k: usize, p: Part) {
        let at: usize = self.parts.iter().take(k).map(|p| p.n).sum();
        let old = self.parts[k].n;
        let mut bt = a.btx.borrow_mut();
        let ls = p.lines.as_deref().unwrap_or_default();
        if p.n == old {
            let mut new = false;
            for (l, t) in ls.iter().zip(bt.range_mut(at..at + old)) {
                new |= text(l, t);
            }
            a.btv.update(|v| v + u64::from(new));
        } else {
            let mut rest = bt.split_off(at + old);
            bt.truncate(at);
            bt.extend(ls.iter().map(plain));
            bt.append(&mut rest);
            a.btv.update(|v| v + 1);
        }
        self.parts[k] = p;
    }

    /// Brings the parts up to date with the chat at width `w`, and draws older ones until `need` lines are
    /// there or the time of this frame is used up.
    pub(crate) fn update(&mut self, a: &App, w: usize, need: usize) {
        let t0 = Instant::now();
        let n = a.bs.len();
        let fly = flying(a);
        if a.btx.borrow().len() != self.len() {
            // another session came in, the text of the parts went with the old one
            self.clear(a);
        }
        {
            let mut bt = a.btx.borrow_mut();
            let keep = bt.len().saturating_sub(self.foot.len());
            bt.truncate(keep);
        }
        self.foot.clear();
        let look = look(a, w);
        let mut now: Vec<(u64, bool)> = vec![];
        if look == self.look && !self.parts.is_empty() {
            // blocks that went, and parts that no longer start where a part can
            let whole = |p: &Part, k: usize| p.r.end <= n && (k == 0 || starts(a, p.r.start));
            let ok = (0..self.parts.len())
                .take_while(|&k| whole(&self.parts[k], k))
                .count();
            if ok < self.parts.len() {
                let ok = ok.saturating_sub(1);
                let lines = self.parts.iter().take(ok).map(|p| p.n).sum();
                self.parts.truncate(ok);
                a.btx.borrow_mut().truncate(lines);
                a.btv.update(|v| v + 1);
            }
            now.extend(self.parts.iter().map(|p| state(a, p.r.clone(), fly, w)));
        }
        let changed = now.iter().zip(&self.parts).filter(|(s, p)| s.0 != p.sum);
        let last = self.parts.back().map(|p| p.r.end);
        let other = changed.count() > CHANGED || last.is_none_or(|l| n > l + LOADED);
        if look != self.look || other {
            self.clear(a);
            now.clear();
            (self.look, self.w) = (look, w);
        }
        for (k, s) in now.iter().enumerate() {
            let p = &self.parts[k];
            let seen = p.lines.is_some() || a.t.is_multiple_of(16);
            if s.0 != p.sum || ((p.moves || s.1) && seen) {
                let new = Part::new(a, p.r.clone(), fly, w);
                self.put(a, k, new);
            }
        }
        // new blocks: the last part takes them until it is full
        if let Some(p) = self.parts.back() {
            let (from, to) = (p.r.start, end(a, p.r.start));
            if to != p.r.end {
                let new = Part::new(a, from..to, fly, w);
                self.put(a, self.parts.len() - 1, new);
            }
        }
        while let Some(to) = self.parts.back().map(|p| p.r.end).filter(|&to| to < n) {
            let p = Part::new(a, to..end(a, to), fly, w);
            let ls = p.lines.iter().flatten().map(plain);
            a.btx.borrow_mut().extend(ls);
            a.btv.update(|v| v + 1);
            self.parts.push_back(p);
        }
        // older ones, first what the view needs
        let (mut have, mut grew) = (self.len(), false);
        loop {
            let to = self.parts.front().map_or(n, |p| p.r.start);
            let late = t0.elapsed() >= BUDGET;
            // at least one a frame: checking a huge chat can use up the time by itself
            if to == 0 || (late && grew && have >= need.min(200)) {
                break;
            }
            grew = true;
            let mut p = Part::new(a, start(a, to)..to, fly, w);
            let far = self.parts.len() >= KEPT && have >= need.saturating_add(FAR);
            have += p.n;
            let mut bt = a.btx.borrow_mut();
            for l in p.lines.iter().flatten().rev() {
                bt.push_front(plain(l));
            }
            // dropped at once: a whole frame of them would leave holes all over the memory
            if far {
                p.lines = None;
            }
            a.org.update(|o| o.saturating_sub(p.n));
            a.btv.update(|v| v + 1);
            self.parts.push_front(p);
        }
        a.prep
            .set(self.parts.front().is_some_and(|p| p.r.start > 0));
        self.foot = foot(a);
        a.btx.borrow_mut().extend(self.foot.iter().map(plain));
    }

    /// The lines `r`. Leaves the links of the parts they are in and the open permission question in `LK` and
    /// `ASKED`, counted from the first line drawn, and drops the lines of parts far away.
    pub(crate) fn lines(&mut self, a: &App, r: Range<usize>) -> Vec<Line<'static>> {
        let many = self.parts.len() > KEPT;
        let room = 2 * r.len();
        let mut o = Vec::with_capacity(r.len());
        let (mut links, mut asked) = (vec![], (0, 0));
        let mut at = 0;
        for p in &mut self.parts {
            let (from, to) = (at, at + p.n);
            at = to;
            if p.asked.1 > 0 {
                asked = (from + p.asked.0, from + p.asked.1);
            }
            if to <= r.start || from >= r.end {
                if many && (to + room <= r.start || from >= r.end + room) {
                    p.lines = None;
                }
                continue;
            }
            if p.lines.is_none() {
                *p = Part::new(a, p.r.clone(), flying(a), self.w);
            }
            let (x, y) = (r.start.max(from) - from, r.end.min(to) - from);
            o.extend(p.lines.iter().flatten().take(y).skip(x).cloned());
            let own = p.links.iter();
            links.extend(own.map(|l| (l.0 + from, l.1, l.2, l.3.clone())));
        }
        let foot = self.foot.iter().enumerate();
        o.extend(
            foot.filter(|(i, _)| r.contains(&(at + i)))
                .map(|x| x.1.clone()),
        );
        LK.with(|l| *l.borrow_mut() = links);
        ASKED.set(asked);
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn call(k: Tk, st: St, out: usize) -> B {
        B::Tl(noname::Tool {
            k,
            nm: k.nm().into(),
            a: "src/main.rs".into(),
            sum: "ok".into(),
            body: (0..out).map(|i| Ln::P(format!("line {i}"))).collect(),
            st,
            t0: 1,
            t1: 2,
        })
    }

    /// A block picked by `n`, with every kind that follows special rules.
    fn block(n: u64) -> B {
        let s = |t: &str| format!("{t} {n} {}", "words ".repeat(n as usize % 30));
        match n % 17 {
            0 => B::U(s("question"), "12:00".into()),
            1 | 2 => B::T(s("answer")),
            3 => B::Th(String::new()),
            4 => B::Th(s("thinking")),
            5 | 6 => call(Tk::Read, St::Ok, 0),
            7 => call(Tk::Grep, St::Ok, 2),
            8 | 9 => call(Tk::Bash, St::Ok, n as usize % 3),
            10 => call(Tk::Bash, St::Err, 1),
            11 => call(Tk::Edit, St::Ok, n as usize % 4),
            12 => call(Tk::Bash, St::Run, 0),
            13 => call(Tk::Read, St::Run, 0),
            14 => B::Sys(s("note")),
            15 => B::Rc(s("1.2s"), 3),
            _ => B::Qa(s("sure?"), "yes".into()),
        }
    }

    fn all(s: &mut Sheet, a: &App, w: usize) -> Vec<Line<'static>> {
        for _ in 0..100_000 {
            s.update(a, w, 10);
            if !a.prep.get() {
                break;
            }
        }
        s.lines(a, 0..s.len())
    }

    #[test]
    fn a_session_that_comes_in_is_drawn_from_scratch() {
        let mut s = Sheet::default();
        for n in [3, 4, 3, 1, 9] {
            let mut a = App::new();
            a.bs = (0..n).map(block).collect();
            assert_eq!(all(&mut s, &a, 60), body(&a, 60), "{n} blocks");
            let text: Vec<String> = body(&a, 60).iter().map(plain).collect();
            assert!(a.btx.borrow().iter().eq(&text), "{n} blocks");
        }
    }

    #[test]
    fn parts_look_like_the_whole() {
        for seed in 0..40 {
            let mut a = App::new();
            a.t = 100_000;
            a.open = seed % 5 == 4;
            a.bs = (0..200).map(|i| block(hsh(seed, i))).collect();
            let mut s = Sheet::default();
            for step in 0..12 {
                // from time to time the window changes, or the details open and close
                let w = [60, 60, 60, 41, 41, 90][step as usize % 6];
                a.open ^= step % 5 == 4;
                assert_eq!(all(&mut s, &a, w), body(&a, w), "seed {seed} step {step}");
                let text: Vec<String> = body(&a, w).iter().map(plain).collect();
                assert!(a.btx.borrow().iter().eq(&text), "seed {seed} step {step}");
                a.t += 1;
                let n = hsh(seed, 1000 + step);
                match step % 4 {
                    0 => a.bs.extend((0..n % 50).map(|i| block(hsh(n, i)))),
                    1 => a.bs.truncate(a.bs.len() - n as usize % 60),
                    2 => {
                        let i = n as usize % a.bs.len();
                        a.bs[i] = block(n / 7);
                    }
                    _ => {
                        let runs = a.bs.iter_mut().rev();
                        for b in runs.take(60) {
                            if let B::Tl(t) = b {
                                t.st = if n.is_multiple_of(2) { St::Ok } else { St::Err };
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn older_parts_keep_their_text_only() {
        let mut a = App::new();
        a.t = 100_000;
        a.bs = (0..2_000).map(|i| block(hsh(3, i))).collect();
        // calls that still run are drawn anew on every frame
        for b in &mut a.bs {
            if let B::Tl(t) = b {
                t.st = St::Ok;
            }
        }
        let mut s = Sheet::default();
        let t0 = Instant::now();
        s.update(&a, 80, 50);
        while a.prep.get() && t0.elapsed() < Duration::from_secs(60) {
            s.update(&a, 80, 50);
        }
        assert!(!a.prep.get(), "not laid out in time");
        assert!(s.kept() < s.len() / 3, "{} of {}", s.kept(), s.len());
        assert!(a.btx.borrow().iter().all(|l| l.capacity() == l.len()));
        let text: Vec<String> = body(&a, 80).iter().map(plain).collect();
        assert!(a.btx.borrow().iter().eq(&text));
        assert_eq!(s.lines(&a, 0..s.len()), body(&a, 80));
    }

    #[test]
    fn laying_out_goes_on_when_the_parts_there_take_all_the_time() {
        let mut a = App::new();
        a.t = 100_000;
        // a call that runs is drawn anew on every frame; words between them make them many parts
        a.bs = (0..2_000)
            .map(|i| match i % 2 {
                0 => call(Tk::Bash, St::Run, 20),
                _ => B::T("some words".into()),
            })
            .collect();
        let mut s = Sheet::default();
        let mut seen = 0;
        s.update(&a, 80, 50);
        while a.prep.get() {
            assert!(s.len() > seen, "a frame added nothing to {seen} lines");
            seen = s.len();
            s.update(&a, 80, 50);
        }
        assert_eq!(s.parts.front().map(|p| p.r.start), Some(0));
    }

    #[test]
    fn a_huge_chat_never_holds_up_the_window() {
        let mut a = App::new();
        a.t = 100_000;
        a.bs = (0..50_000).map(|i| block(hsh(7, i))).collect();
        a.bs.push(B::T("the newest answer".into()));
        let mut v = V1 {
            db: [0.0; 3],
            lt: 0,
            sf: 0.0,
            bg: None,
            sh: Sheet::default(),
        };
        let mut show = |a: &mut App, w: u16, h: u16| {
            let mut t = ratatui::Terminal::new(TestBackend::new(w, h))
                .expect("the test backend cannot fail");
            a.t += 1;
            t.draw(|f| v.draw(f, a))
                .expect("the test backend cannot fail");
            t.backend().to_string()
        };
        // the newest part is there at once, in every size, while the rest comes in
        for (w, h) in [(120, 40), (90, 30), (140, 50)] {
            let s = show(&mut a, w, h);
            assert!(
                s.contains("the newest answer") && a.prep.get(),
                "{w}x{h}:\n{s}"
            );
        }
        let (org, seen) = (a.org.get(), a.btx.borrow().len());
        a.scr.set(usize::MAX / 2);
        a.t += 60;
        let s = show(&mut a, 140, 50);
        assert!(s.contains("older messages follow"), "{s}");
        for _ in 0..500 {
            // on a busy machine a frame can have no time left for them
            if a.org.get() < org {
                break;
            }
            show(&mut a, 140, 50);
        }
        assert!(a.org.get() < org && a.btx.borrow().len() > seen);
        // a line keeps its number, so a selection stays on its text
        let last = |a: &App| a.org.get() + a.btx.borrow().len();
        let end = last(&a);
        for _ in 0..3 {
            show(&mut a, 140, 50);
        }
        assert_eq!(last(&a), end);
    }
}
