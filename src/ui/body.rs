//! The chat body: turns the app's blocks into wrapped, styled lines and groups runs of similar tool calls.

use crate::*;
use std::ops::Range;
use unicode_width::UnicodeWidthStr;

thread_local! {
    /// The body lines from..to that hold the command of the open permission question.
    pub(crate) static ASKED: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

pub(crate) fn hid(a: &App, i: usize, b: &B) -> bool {
    match b {
        B::Th(s) | B::T(s) => s.trim().is_empty() && a.streaming() != Some(i),
        B::Ask(k) => matches!(k.ans, Some('y') | Some('a')),
        B::Tl(t) => t.nm == "askuserquestion",
        _ => false,
    }
}

pub(crate) fn gok(b: &B) -> bool {
    matches!(b, B::Tl(t) if matches!(t.k, Tk::Read | Tk::Grep | Tk::Web | Tk::Oth) && t.st != St::Err && t.nm != "askuserquestion")
}

/// Commands in a row from which on they show as one line.
const BASHRUN: usize = 3;

fn bok(b: &B) -> bool {
    matches!(b, B::Tl(t) if t.k == Tk::Bash && t.st != St::Err)
}

/// Whether `x` and `y` are failed calls that look the same. A bare `Exit code 1` says too little
/// to tell two commands apart, so with a single line of output the command has to match as well.
fn same_err(x: &B, y: &B) -> bool {
    let (B::Tl(x), B::Tl(y)) = (x, y) else {
        return false;
    };
    x.st == St::Err
        && y.st == St::Err
        && x.nm == y.nm
        && x.sum == y.sum
        && x.body == y.body
        && (x.a == y.a || x.body.len() > 1)
}

/// Whether `x` and `y` belong together when one follows the other.
pub(crate) fn alike(x: &B, y: &B) -> bool {
    (gok(x) && gok(y)) || (bok(x) && bok(y)) || same_err(x, y)
}

/// Calls like `b` in a row from which on they show as one.
pub(crate) fn few(b: &B) -> usize {
    if bok(b) { BASHRUN } else { 2 }
}

/// Whether the output of `t` shows below it.
pub(crate) fn shows(a: &App, t: &noname::Tool) -> bool {
    t.st != St::Run && (t.k == Tk::Edit || t.st == St::Err || a.open)
}

/// For each of the blocks `r` the run of similar calls it belongs to, as its first block; that one
/// also lists the others.
fn groups(a: &App, r: Range<usize>) -> Vec<Option<(usize, Vec<usize>)>> {
    let (o, n) = (r.start, r.end);
    let mut g: Vec<Option<(usize, Vec<usize>)>> = r.map(|_| None).collect();
    if a.open {
        return g;
    }
    let mut i = o;
    while i < n {
        let b0 = &a.bs[i];
        let min = few(b0);
        let mut m = vec![i];
        let mut j = i + 1;
        while j < n {
            let b = &a.bs[j];
            if alike(b0, b) {
                m.push(j);
            } else if !hid(a, j, b) {
                break;
            }
            j += 1;
        }
        if m.len() >= min {
            for &x in &m {
                g[x - o] = Some((i, vec![]));
            }
            g[i - o] = Some((i, m));
        }
        i = j;
    }
    g
}

pub(crate) fn gline(a: &App, ix: &[usize], w: usize) -> Vec<Line<'static>> {
    let ts: Vec<&noname::Tool> = ix
        .iter()
        .filter_map(|&i| {
            if let B::Tl(t) = &a.bs[i] {
                Some(t)
            } else {
                None
            }
        })
        .collect();
    let run = ts.iter().any(|t| t.st == St::Run);
    let cnt = |k: Tk| ts.iter().filter(|t| t.k == k).count();
    let mut rd: Vec<&str> = ts
        .iter()
        .filter(|t| t.k == Tk::Read)
        .map(|t| t.a.as_str())
        .collect();
    rd.sort();
    rd.dedup();
    let parts: [(usize, [&str; 2], &str, &str); 5] = [
        (cnt(Tk::Bash), ["ran", "running"], "command", "commands"),
        (rd.len(), ["read", "reading"], "file", "files"),
        (
            cnt(Tk::Grep),
            ["searched for", "searching for"],
            "pattern",
            "patterns",
        ),
        (cnt(Tk::Web), ["fetched", "fetching"], "page", "pages"),
        (cnt(Tk::Oth), ["called", "calling"], "tool", "tools"),
    ];
    let sd = ix[0] as u64 * 7 + 3;
    let mut l = vec![pad(2)];
    if run {
        l.extend(noise(1, a.t, sd, &gd()));
    } else {
        let (c, col) = sy(ts.last().map(|t| t.k).unwrap_or(Tk::Oth));
        l.push(Span::styled(c, st(col).bold()));
    }
    l.push(pad(1));
    let mut first = true;
    for (n, vb, one, many) in parts {
        if n == 0 {
            continue;
        }
        if !first {
            l.push(Span::styled(", ", st(MU())));
        }
        let v = vb[run as usize];
        let v = if first {
            format!("{}{}", v[..1].to_uppercase(), &v[1..])
        } else {
            v.to_string()
        };
        first = false;
        l.push(Span::styled(format!("{v} "), st(MU())));
        l.push(Span::styled(n.to_string(), st(FG()).bold()));
        l.push(Span::styled(
            format!(" {}", if n == 1 { one } else { many }),
            st(MU()),
        ));
    }
    let t0 = ts
        .iter()
        .map(|t| t.t0)
        .filter(|&x| x > 0)
        .min()
        .unwrap_or(0);
    let r = if run {
        let mut r = noise(6, a.t, sd + 1, &gd());
        r.push(Span::styled(
            format!("  {:.1}s", a.t.saturating_sub(t0) as f32 / 30.0),
            st(FA()),
        ));
        r
    } else {
        vec![]
    };
    let mut v = vec![lr(l, r, w)];
    if run && let Some(t) = ts.iter().rev().find(|t| t.st == St::Run) {
        let (c, _) = sy(t.k);
        let s = fit_text(&t.a, w.saturating_sub(10), '~');
        v.push(Line::from(vec![
            pad(4),
            Span::styled(format!("{c} "), st(FA())),
            Span::styled(s, st(FA())),
        ]));
    }
    v
}

/// What kind of block `b` is, which decides the free lines in front of it.
pub(crate) fn kind(b: &B) -> u8 {
    match b {
        B::U(..) => 1,
        B::T(_) => 2,
        B::Th(_) => 3,
        B::Tl(_) => 4,
        B::Ask(_) => 7,
        B::Sys(_) | B::Err(_) | B::Qa(..) => 5,
        B::Rc(..) => 6,
    }
}

/// The last user message when it still flies in.
pub(crate) fn flying(a: &App) -> Option<usize> {
    let fly = a.ts > 0 && a.hist.last().is_some_and(|h| !h.starts_with('/'));
    fly.then(|| a.bs.iter().rposition(|b| matches!(b, B::U(..))))
        .flatten()
}

/// Late enough for every animation that started before to be over.
const OVER: u64 = 1 << 40;

/// The whole conversation as lines, for tests that look at the text.
#[cfg(test)]
pub(crate) fn body(a: &App, w: usize) -> Vec<Line<'static>> {
    LK.with(|l| l.borrow_mut().clear());
    ASKED.set((0, 0));
    let mut v = part(
        a,
        w,
        0..a.bs.len(),
        None,
        flying(a),
        /* calm = */ false,
    );
    v.extend(foot(a));
    v
}

/// The blocks `r` as lines of width `w`. `pv` is the kind of the visible block in front of them and
/// `fly` the message that flies in. With `calm` every animation of a finished block is over. Their links
/// go to `LK` and the open permission question to `ASKED`, both counted from the first line here.
pub(crate) fn part(
    a: &App,
    w: usize,
    r: Range<usize>,
    pv: Option<u8>,
    fly: Option<usize>,
    calm: bool,
) -> Vec<Line<'static>> {
    let now = if calm { OVER } else { a.t };
    let m = mdt();
    let live = Md {
        live: true,
        ..mdt()
    };
    let mut v: Vec<Line<'static>> = vec![];
    let mut pk = pv.unwrap_or(0);
    let mut tl0 = 0usize;
    let gs = groups(a, r.clone());
    let from = r.start;
    let top = |v: &[Line]| pv.is_none() && v.is_empty();
    for (i, b) in a.bs.iter().enumerate().take(r.end).skip(from) {
        if hid(a, i, b) {
            continue;
        }
        let mut rep = 1;
        if let Some((s0, ix)) = &gs[i - from] {
            if *s0 != i {
                continue;
            }
            if matches!(b, B::Tl(t) if t.st == St::Err) {
                rep = ix.len();
            }
        }
        if let Some((_, ix)) = &gs[i - from]
            && rep == 1
        {
            if !top(&v) && (pk != 4 || v.len() > tl0 + 1) {
                v.push(Line::default());
            }
            pk = 4;
            tl0 = v.len();
            v.extend(gline(a, ix, w));
            continue;
        }
        let k = kind(b);
        if !top(&v) && k != 6 && (k != pk || k == 1 || k == 2 || (k == 4 && v.len() > tl0 + 1)) {
            v.push(Line::default());
            if k == 1 {
                v.push(Line::default());
            }
        }
        pk = k;
        tl0 = v.len();
        match b {
            B::U(s, _) => {
                let s = &*if s.contains('\u{2060}') {
                    std::borrow::Cow::Owned(s.replace('\u{2060}', ""))
                } else {
                    std::borrow::Cow::Borrowed(s.as_str())
                };
                let el = if fly == Some(i) {
                    now.saturating_sub(a.ts) * 3
                } else {
                    u64::MAX / 2
                };
                for (j, l) in wrap(s, w - 4).into_iter().enumerate() {
                    let mut sp = vec![Span::styled(
                        if j == 0 { "> " } else { "  " },
                        st(LI()).bold(),
                    )];
                    sp.extend(decode(
                        &l,
                        el.saturating_sub(j as u64 * 30),
                        a.t,
                        300 + j as u64,
                        st(WH()).bold(),
                        &gd(),
                    ));
                    v.push(Line::from(sp));
                }
            }
            B::Th(s) if s.trim().is_empty() => {
                let mut sp = vec![pad(2), Span::styled("~ ", st(FA()))];
                sp.extend(noise(6, a.t, i as u64, &gd()));
                sp.push(Span::styled("  thinking", st(FA())));
                v.push(Line::from(sp));
            }
            B::Th(s) => {
                let ls = wrap(s, w - 6);
                let n = if a.open || a.streaming() == Some(i) {
                    ls.len()
                } else {
                    1
                };
                for (j, l) in ls.iter().take(n).enumerate() {
                    let mut sp = vec![
                        pad(2),
                        Span::styled(if j == 0 { "~ " } else { "  " }, st(FA())),
                        Span::styled(l.clone(), st(MU()).italic()),
                    ];
                    if j == n - 1 && n < ls.len() {
                        sp.push(Span::styled(" ...", st(FA())));
                    }
                    v.push(Line::from(sp));
                }
                if a.streaming() == Some(i) {
                    tail_nz(&mut v, a, i as u64);
                }
            }
            B::T(s) => {
                let on = a.streaming() == Some(i);
                let (ls, lk) = mdl(s, w - 2, if on { &live } else { &m });
                for (j, xa, xb, u) in lk {
                    link(v.len() + j, 2 + xa as usize, (xb - xa) as usize, &u);
                }
                for l in ls {
                    let mut sp = vec![pad(2)];
                    sp.extend(l.spans);
                    v.push(Line::from(sp));
                }
                if on {
                    tail_nz(&mut v, a, i as u64);
                }
            }
            B::Tl(t) => {
                let (c, col) = sy(t.k);
                let sd = i as u64 * 7 + 3;
                let ea = if t.t0 > 0 {
                    now.saturating_sub(t.t0)
                } else {
                    now
                };
                let ef = if t.t0 > 0 {
                    now.saturating_sub(t.t1)
                } else {
                    now
                };
                let mut l = vec![pad(2)];
                if t.st == St::Run {
                    l.extend(noise(1, a.t, sd, &gd()));
                } else {
                    let cc = if t.st == St::Err { RD() } else { col };
                    l.push(Span::styled(
                        if t.st == St::Err { "x" } else { c }.to_string(),
                        st(cc).bold(),
                    ));
                }
                l.push(pad(1));
                l.push(Span::styled(format!("{:<6} ", t.nm), st(MU())));
                let times = format!("  x{rep}");
                let r = if t.st == St::Run {
                    let mut r = noise(6, a.t, sd + 1, &gd());
                    r.push(Span::styled(format!("  {:.1}s", a.secs(t)), st(FA())));
                    r
                } else if t.st == St::Err {
                    // the output below says it too, so the command goes first when both do not fit
                    let fits = sw(&l) + t.a.width() + 1 + t.sum.width() <= w;
                    let sum = if fits || t.body.is_empty() {
                        t.sum.as_str()
                    } else {
                        ""
                    };
                    let mut r = vec![Span::styled(sum.to_string(), st(RD()))];
                    if rep > 1 {
                        r.push(Span::styled(times, st(RD()).bold()));
                    }
                    r
                } else if t.k == Tk::Edit {
                    let (ad, de) = t.sum.split_once(' ').unwrap_or((&t.sum, ""));
                    let mut r = decode(ad, ef, a.t, sd, st(GR()), &gd());
                    r.push(pad(1));
                    r.extend(decode(
                        de,
                        ef.saturating_sub(2),
                        a.t,
                        sd + 5,
                        st(RD()),
                        &gd(),
                    ));
                    r
                } else if t.k == Tk::Bash && !a.open {
                    let n = t.body.len();
                    let s = if n == 0 {
                        "no output".to_string()
                    } else if n == 1 {
                        "1 line".into()
                    } else {
                        format!("{n} lines")
                    };
                    decode(&s, ef, a.t, sd, st(FA()), &gd())
                } else {
                    decode(&t.sum, ef, a.t, sd, st(FA()), &gd())
                };
                let x0 = sw(&l);
                let arg = fit_text(&t.a, w.saturating_sub(x0 + sw(&r) + 1).max(w / 3), '~');
                l.extend(decode(&arg, ea, a.t, sd, st(FG()), &gd()));
                let line = lr(l, r, w);
                if matches!(t.k, Tk::Read | Tk::Edit) && !t.a.is_empty() {
                    link(v.len(), x0, arg.width().min(w.saturating_sub(x0 + 1)), &t.a);
                } else if arg.len() < t.a.len() {
                    // a link that the edge cuts still opens whole
                    let to = arg.width();
                    let all = [Line::from(t.a.replace('\n', " "))];
                    for (_, xa, xb, u) in plain(&all, 0, 1, usize::MAX) {
                        let (xa, xb) = (usize::from(xa), usize::from(xb));
                        if xa + 1 < to && xb >= to {
                            link(v.len(), x0 + xa, to - xa, &u);
                        }
                    }
                }
                if t.st == St::Err {
                    let el = now.saturating_sub(t.t1);
                    let mut sp: Vec<Span<'static>> = line
                        .spans
                        .into_iter()
                        .map(|x| {
                            if x.style.fg == Some(FG()) || x.style.fg == Some(MU()) {
                                Span::styled(x.content, st(RD()))
                            } else {
                                x
                            }
                        })
                        .collect();
                    sp = glitch(sp, el, a.t);
                    v.push(Line::from(sp));
                } else {
                    v.push(line);
                }
                if t.k == Tk::Task && t.st == St::Run && !a.open {
                    let ps: Vec<&String> = t
                        .body
                        .iter()
                        .filter_map(|l| if let Ln::P(x) = l { Some(x) } else { None })
                        .collect();
                    if ps.len() > 3 {
                        v.push(Line::from(vec![
                            pad(4),
                            Span::styled("| ", st(FA())),
                            Span::styled(
                                format!("+{} more tool uses", ps.len() - 3),
                                st(FA()).italic(),
                            ),
                        ]));
                    }
                    for x in ps
                        .iter()
                        .rev()
                        .take(3)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                    {
                        let x = fit_text(x, w.saturating_sub(10), '~');
                        v.push(Line::from(vec![
                            pad(4),
                            Span::styled("| ", st(FA())),
                            Span::styled(x, st(FA())),
                        ]));
                    }
                }
                if t.k == Tk::Bash && t.st == St::Ok && !a.open && !t.body.is_empty() {
                    let n = t.body.len();
                    let k = if n > 5 { 4 } else { n };
                    if n > k {
                        v.push(Line::from(vec![
                            pad(4),
                            Span::styled("| ", st(FA())),
                            Span::styled(format!("+{} lines · ctrl+o", n - k), st(FA()).italic()),
                        ]));
                    }
                    for ln in &t.body[n - k..] {
                        if let Ln::P(x) = ln {
                            let x = fit_text(x, w.saturating_sub(8), '~');
                            let c = if x.contains("FAIL")
                                || (x.contains("failed") && !x.contains(" 0 failed"))
                                || x.starts_with("error")
                            {
                                RD()
                            } else {
                                MU()
                            };
                            v.push(Line::from(vec![
                                pad(4),
                                Span::styled("| ", st(FA())),
                                Span::styled(x, st(c)),
                            ]));
                        }
                    }
                }
                let show = shows(a, t);
                let auto = t.k == Tk::Edit || t.st == St::Err;
                let base = if auto {
                    if t.t0 > 0 { t.t1 } else { 0 }
                } else {
                    a.to
                };
                let kk = if auto && a.open {
                    usize::MAX
                } else {
                    now.saturating_sub(base) as usize + 1
                };
                if show {
                    let el = now.saturating_sub(base);
                    let nd = t.body.iter().filter(|x| matches!(x, Ln::D(..))).count() as u64;
                    let fx = t.k == Tk::Edit && !a.open;
                    let (mut jd, mut ja) = (0u64, 0u64);
                    for ln in t.body.iter().take(if fx { usize::MAX } else { kk }) {
                        let (n, s, c, mk) = match ln {
                            Ln::P(s) => (
                                String::new(),
                                s.clone(),
                                if s.contains("FAIL") || s.contains("failed") {
                                    RD()
                                } else {
                                    MU()
                                },
                                ' ',
                            ),
                            Ln::A(n, s) => (fnum(*n), s.clone(), GR(), '+'),
                            Ln::D(n, s) => (fnum(*n), s.clone(), RD(), '-'),
                            Ln::C(n, s) => (fnum(*n), s.clone(), FA(), ' '),
                        };
                        let s = fit_text(&s, w.saturating_sub(14), '~');
                        if t.k == Tk::Grep
                            && let Ln::P(x) = ln
                        {
                            let tok = x.split_whitespace().next().unwrap_or("");
                            let fp = tok.split(':').next().unwrap_or("");
                            if !fp.is_empty() && std::path::Path::new(fp).is_file() {
                                let tg = tok
                                    .trim_end_matches(':')
                                    .split(':')
                                    .take(2)
                                    .collect::<Vec<_>>()
                                    .join(":");
                                link(v.len(), 12, tok.width(), &tg);
                            }
                        }
                        let mut sp = vec![
                            pad(4),
                            Span::styled("| ", st(FA())),
                            Span::styled(format!("{n:>3} "), st(FA())),
                        ];
                        match ln {
                            Ln::D(..) if fx => {
                                let ts = nd + 5 + jd;
                                jd += 1;
                                if el < jd {
                                    continue;
                                }
                                let (col, md) = if el < ts {
                                    (RD(), Modifier::empty())
                                } else {
                                    let f = ((el - ts) as f32 / 10.0).min(1.0);
                                    (
                                        grad(&[RD(), grad(&[RD(), BASE()], 0.5)], f),
                                        Modifier::CROSSED_OUT,
                                    )
                                };
                                sp.push(Span::styled("- ", st(col)));
                                sp.push(Span::styled(s, st(col).add_modifier(md)));
                            }
                            Ln::A(..) if fx => {
                                let sa = if nd > 0 { nd + 7 } else { 0 } + ja * 2;
                                ja += 1;
                                if el < sa {
                                    continue;
                                }
                                let nc = ((el - sa) * 6) as usize;
                                let cs: Vec<char> = s.chars().collect();
                                sp.push(Span::styled("+ ", st(GR())));
                                if nc >= cs.len() {
                                    sp.push(Span::styled(s, st(GR())));
                                } else {
                                    sp.push(Span::styled(
                                        cs[..nc].iter().collect::<String>(),
                                        st(GR()),
                                    ));
                                    sp.push(Span::styled(cs[nc].to_string(), st(WH()).bold()));
                                }
                            }
                            _ => {
                                sp.push(Span::styled(format!("{mk} "), st(c)));
                                sp.push(Span::styled(s, st(c)));
                            }
                        }
                        v.push(Line::from(sp));
                    }
                    pk = 0;
                }
            }
            B::Ask(k) => match k.ans {
                None => {
                    let iw = w.min(64) - 4;
                    let pc = grad(&[PK(), grad(&[PK(), BASE()], 0.75)], pulse(a.t, 60.0));
                    v.push(Line::from(vec![
                        pad(2),
                        Span::styled("+- ", st(pc)),
                        Span::styled("permission", st(PK()).bold()),
                        Span::styled(format!(" {}+", "-".repeat(iw.saturating_sub(13))), st(pc)),
                    ]));
                    let row = |sp: Vec<Span<'static>>| {
                        let n = sw(&sp);
                        let mut x = vec![pad(2), Span::styled("| ", st(pc))];
                        x.extend(sp);
                        x.push(pad(iw.saturating_sub(n + 1)));
                        x.push(Span::styled("|", st(pc)));
                        Line::from(x)
                    };
                    v.push(row(vec![]));
                    let from = v.len();
                    // a question of Code Mode has its answers below the chat
                    let code = a.qa.as_ref().is_some_and(|q| q.code);
                    let ls: Vec<&str> = if code {
                        k.cmd.lines().collect()
                    } else {
                        vec![&k.cmd]
                    };
                    for l in ls {
                        for l in chop(&askline(l), iw.saturating_sub(4).max(8)) {
                            v.push(row(vec![Span::styled(l, st(WH()).bold())]));
                        }
                    }
                    if code || a.ask == Some(i) {
                        ASKED.set((from, v.len()));
                    }
                    v.push(row(vec![]));
                    if code {
                        v.push(Line::from(vec![
                            pad(2),
                            Span::styled(format!("+{}+", "-".repeat(iw)), st(pc)),
                        ]));
                        continue;
                    }
                    v.push(row(vec![
                        Span::styled("[y]", st(GR()).bold()),
                        Span::styled(" allow   ", st(FG())),
                        Span::styled("[n]", st(RD()).bold()),
                        Span::styled(" deny   ", st(FG())),
                        Span::styled("[a]", st(LI()).bold()),
                        Span::styled(" always allow", st(FG())),
                    ]));
                    for g in &k.grant {
                        for l in chop(&askline(g), iw.saturating_sub(8).max(8)) {
                            v.push(row(vec![pad(4), Span::styled(l, st(MU()))]));
                        }
                    }
                    if !k.save.is_empty() {
                        v.push(row(vec![
                            Span::styled("[p]", st(LI()).bold()),
                            Span::styled(" always in this project:", st(FG())),
                        ]));
                        for rule in &k.save {
                            for l in chop(&askline(rule), iw.saturating_sub(8).max(8)) {
                                v.push(row(vec![pad(4), Span::styled(l, st(WH()))]));
                            }
                        }
                    }
                    v.push(Line::from(vec![
                        pad(2),
                        Span::styled(format!("+{}+", "-".repeat(iw)), st(pc)),
                    ]));
                }
                Some(c) => {
                    let (t, col) = match c {
                        'n' => ("denied", RD()),
                        // taken back by the engine, or nobody is left to answer
                        'w' => ("withdrawn", MU()),
                        _ => ("allowed", GR()),
                    };
                    let cmd = fit_text(&askline(&k.cmd), w.saturating_sub(11 + t.len()), '~');
                    v.push(lr(
                        vec![
                            pad(2),
                            Span::styled("! ", st(PK()).bold()),
                            Span::styled(format!("{:<6}", "ask"), st(MU())),
                            Span::styled(cmd, st(FG())),
                        ],
                        vec![Span::styled(t, st(col))],
                        w,
                    ));
                }
            },
            B::Qa(q, r) => {
                for (j, l) in wrap(q, w - 4).into_iter().enumerate() {
                    v.push(Line::from(vec![
                        pad(2),
                        Span::styled(if j == 0 { "? " } else { "  " }, st(CY()).bold()),
                        Span::styled(l, st(MU())),
                    ]));
                }
                for l in wrap(r, w - 4) {
                    v.push(Line::from(vec![pad(4), Span::styled(l, st(WH()))]));
                }
            }
            B::Rc(x, t0) => {
                let el = now.saturating_sub(*t0) * 2;
                let mut sp = vec![pad(2)];
                sp.extend(decode(x, el, a.t, i as u64 + 900, st(FA()), &gd()));
                v.push(Line::from(sp));
            }
            B::Sys(s) => {
                for (j, l) in wrap(s, w - 4).into_iter().enumerate() {
                    v.push(Line::from(vec![
                        pad(2),
                        Span::styled(if j == 0 { "- " } else { "  " }, st(FA())),
                        Span::styled(l, st(MU())),
                    ]));
                }
            }
            B::Err(s) => {
                for (j, l) in wrap(s, w - 4).into_iter().enumerate() {
                    v.push(Line::from(vec![
                        pad(2),
                        Span::styled(if j == 0 { "! " } else { "  " }, st(RD())),
                        Span::styled(l, st(RD())),
                    ]));
                }
            }
        }
    }
    v
}

/// The line under the conversation while the agent thinks or waits to try again.
pub(crate) fn foot(a: &App) -> Vec<Line<'static>> {
    let mut v = vec![];
    // a short session is there before anybody could read the line
    if let Some((pct, _)) = a
        .loading()
        .filter(|x| x.1 > std::time::Duration::from_millis(200))
    {
        let mut sp = vec![pad(2)];
        sp.extend(noise(8, a.t, 98, &gd()));
        sp.push(Span::styled(
            format!("  reading the older messages  {pct}%"),
            st(MU()),
        ));
        sp.push(Span::styled("  ·  esc to skip", st(FA())));
        v.push(Line::from(sp));
    }
    if a.busy
        && a.ask.is_none()
        && a.streaming().is_none()
        && !matches!(a.bs.last(), Some(B::Tl(t)) if t.st == St::Run)
    {
        v.push(Line::default());
        let mut sp = vec![pad(2)];
        sp.extend(noise(8, a.t, 99, &gd()));
        match &a.retry {
            Some((m, until)) => {
                let s = until.saturating_sub(a.t) as f32 / 30.0;
                sp.push(Span::styled(
                    format!(
                        "  retrying{}  ",
                        if s >= 0.5 {
                            format!(" in {s:.0}s")
                        } else {
                            String::new()
                        }
                    ),
                    st(PE()),
                ));
                sp.push(Span::styled(m.clone(), st(FA())));
            }
            None => sp.push(Span::styled(
                format!("  thinking  {:.1}s", a.turn_secs()),
                st(FA()),
            )),
        }
        v.push(Line::from(sp));
    }
    v
}

/// Whether `l` reads `t` when its spans are joined.
pub(crate) fn reads(l: &Line, t: &str) -> bool {
    let mut rest = t;
    for sp in &l.spans {
        match rest.strip_prefix(sp.content.as_ref()) {
            Some(r) => rest = r,
            None => return false,
        }
    }
    rest.is_empty()
}

#[cfg(test)]
mod group_tests {
    use super::*;

    fn call(k: Tk, cmd: &str, st: St, out: &[&str]) -> B {
        B::Tl(noname::Tool {
            k,
            nm: k.nm().into(),
            a: cmd.into(),
            sum: out.first().copied().unwrap_or("ok").into(),
            body: out.iter().map(|l| Ln::P(l.to_string())).collect(),
            st,
            t0: 0,
            t1: 0,
        })
    }

    #[test]
    fn an_error_line_is_marked() {
        let t = shown(vec![B::Err("x did not work".into())], false);
        assert!(t.iter().any(|l| l.contains("! x did not work")), "{t:?}");
    }

    fn shown(bs: Vec<B>, open: bool) -> Vec<String> {
        let mut a = App::new();
        a.bs = bs;
        a.open = open;
        a.t = 10_000;
        body(&a, 80)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn wide_text_in_tool_rows_is_cut_to_the_width() {
        let wide = "設計資料の確認👨\u{200d}👩\u{200d}👧と更新".repeat(8);
        let tool = |k: Tk, st: St, lines: usize| {
            B::Tl(noname::Tool {
                k,
                nm: k.nm().into(),
                a: wide.clone(),
                sum: "ok".into(),
                body: (0..lines).map(|_| Ln::P(wide.clone())).collect(),
                st,
                t0: 0,
                t1: 0,
            })
        };
        let cases = [
            (
                vec![tool(Tk::Read, St::Ok, 0), tool(Tk::Read, St::Run, 0)],
                false,
                1,
            ),
            (vec![tool(Tk::Task, St::Run, 3)], false, 3),
            (vec![tool(Tk::Bash, St::Ok, 2)], false, 2),
            (vec![tool(Tk::Oth, St::Ok, 2)], true, 2),
        ];
        for (i, (bs, open, cut)) in cases.into_iter().enumerate() {
            let mut a = App::new();
            a.bs = bs;
            a.open = open;
            a.t = 10_000;
            for w in [40, 41] {
                let v = body(&a, w);
                let t: Vec<String> = v.iter().map(ToString::to_string).collect();
                let got = t
                    .iter()
                    .filter(|l| l.starts_with("    ") && l.ends_with('~'))
                    .count();
                assert_eq!(got, cut, "case {i} at {w}: {t:?}");
                assert!(v.iter().all(|l| l.width() <= w), "case {i} at {w}: {t:?}");
            }
        }
    }

    fn count(v: &[String], s: &str) -> usize {
        v.iter().filter(|l| l.contains(s)).count()
    }

    #[test]
    fn a_long_command_keeps_its_result_in_view() {
        let long = format!("curl {}", "https://example.com/a-long-path/".repeat(9));
        let v = shown(vec![call(Tk::Bash, &long, St::Ok, &["x"; 83])], false);
        assert!(v[0].ends_with("~ 83 lines") && v[0].width() == 80, "{v:?}");
        // the link that the edge cuts opens whole
        let url = long.strip_prefix("curl ").expect("starts with it");
        LK.with(|l| {
            let l = l.borrow();
            assert!(l.iter().any(|x| x.3 == url && x.2 <= 80), "{l:?}");
        });
        let v = shown(vec![call(Tk::Bash, "ls", St::Ok, &["x"; 83])], false);
        assert!(!v[0].contains('~'), "{v:?}");
        // an error is in the output already, so it does not take room from the command
        let v = shown(
            vec![call(Tk::Bash, &long, St::Err, &["it went wrong"])],
            false,
        );
        assert!(v[0].ends_with("~ ") && v[0].width() == 80, "{v:?}");
    }

    #[test]
    fn a_file_link_sits_on_the_path_after_a_long_tool_name() {
        // Antigravity and opencode give their file tools names like `view_file` or `apply_patch`
        let mut b = call(Tk::Read, "src/main.rs", St::Ok, &[]);
        if let B::Tl(t) = &mut b {
            t.nm = "view_file".into();
        }
        let v = shown(vec![b], false);
        let (i, x) = v
            .iter()
            .enumerate()
            .find_map(|(i, l)| Some((i, l[..l.find("src/main.rs")?].width())))
            .expect("the path shows");
        LK.with(|l| {
            let l = l.borrow();
            let on = l
                .iter()
                .any(|k| k.0 == i && usize::from(k.1) == x && k.3 == "src/main.rs");
            assert!(on, "{i} {x} {l:?}");
        });
    }

    // a Windows temp path has a colon after its drive letter, where the grep line is split
    #[cfg(unix)]
    #[test]
    fn a_found_file_with_wide_characters_is_a_link_over_its_whole_name() {
        let d = crate::scratch::Scratch::new("grep-link");
        let f = d.join("資料.rs");
        std::fs::write(&f, "x\n").expect("scratch is writable");
        let tok = format!("{}:3:", f.display());
        let mut a = App::new();
        a.bs = vec![call(Tk::Grep, "x", St::Ok, &[&format!("{tok} x")])];
        a.open = true;
        a.t = 10_000;
        // wide, so a long temp path (macOS keeps it deep in /var/folders) is not cut at the edge
        let v: Vec<String> = body(&a, 400)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        let i = v
            .iter()
            .position(|l| l.starts_with("    |") && l.contains(&tok))
            .expect("the hit shows");
        LK.with(|l| {
            let l = l.borrow();
            let to = usize::from(l.iter().find(|k| k.0 == i).expect("a link").2);
            assert_eq!(to, 12 + tok.width(), "{l:?}");
        });
    }

    #[test]
    fn system_lines_questions_and_answers_wrap() {
        let long = |s: &str| format!("{}{s}", "some words ".repeat(20));
        let v = shown(
            vec![B::Sys(long("END1")), B::Qa(long("END2"), long("END3"))],
            false,
        );
        assert!(v.iter().all(|l| l.width() <= 80), "{v:?}");
        for end in ["END1", "END2", "END3"] {
            assert_eq!(count(&v, end), 1, "{v:?}");
        }
        assert_eq!(count(&v, "- "), 1, "{v:?}");
        assert_eq!(count(&v, "? "), 1, "{v:?}");
    }

    #[test]
    fn three_commands_in_a_row_become_one_line() {
        let run = |n: usize| -> Vec<B> {
            (0..n)
                .map(|i| call(Tk::Bash, &format!("echo {i}"), St::Ok, &["out"]))
                .collect()
        };
        let v = shown(run(3), false);
        assert_eq!(count(&v, "Ran 3 commands"), 1, "{v:?}");
        assert_eq!(count(&v, "echo"), 0, "{v:?}");
        let v = shown(run(2), false);
        assert_eq!(count(&v, "echo"), 2, "{v:?}");
        let v = shown(run(3), true);
        assert_eq!(count(&v, "echo"), 3, "{v:?}");
    }

    #[test]
    fn a_running_command_shows_below_its_group() {
        let v = shown(
            vec![
                call(Tk::Bash, "one", St::Ok, &[]),
                call(Tk::Bash, "two", St::Ok, &[]),
                call(Tk::Bash, "sleep 9", St::Run, &[]),
            ],
            false,
        );
        assert_eq!(count(&v, "Running 3 commands"), 1, "{v:?}");
        assert_eq!(count(&v, "sleep 9"), 1, "{v:?}");
    }

    #[test]
    fn commands_and_reads_stay_apart() {
        let v = shown(
            vec![
                call(Tk::Read, "a.rs", St::Ok, &[]),
                call(Tk::Read, "b.rs", St::Ok, &[]),
                call(Tk::Bash, "make", St::Ok, &[]),
            ],
            false,
        );
        assert_eq!(count(&v, "Read 2 files"), 1, "{v:?}");
        assert_eq!(count(&v, "make"), 1, "{v:?}");
    }

    #[test]
    fn the_same_error_shows_once_with_a_count() {
        let out = ["Exit code 1", "sed: unknown option"];
        let fails = || -> Vec<B> {
            (0..15)
                .map(|i| {
                    let cmd = format!("sed -i {} f{i}", "x".repeat(100));
                    call(Tk::Bash, &cmd, St::Err, &out)
                })
                .collect()
        };
        let v = shown(fails(), false);
        assert_eq!(count(&v, "sed: unknown option"), 1, "{v:?}");
        assert_eq!(count(&v, "x15"), 1, "{v:?}");
        assert!(v.iter().all(|l| l.width() <= 80), "{v:?}");
        assert_eq!(count(&shown(fails(), true), "sed: unknown option"), 15);

        let mut bs = fails();
        bs.push(call(Tk::Bash, "ls", St::Err, &["Exit code 2", "ls: no"]));
        let v = shown(bs, false);
        assert_eq!(count(&v, "ls: no"), 1, "{v:?}");
        assert_eq!(count(&v, "x15"), 1, "{v:?}");
    }

    #[test]
    fn bare_exit_codes_of_different_commands_stay_apart() {
        let fail = |c: &str| call(Tk::Bash, c, St::Err, &["Exit code 1"]);
        let v = shown(vec![fail("grep a f"), fail("test -e g")], false);
        assert_eq!(count(&v, "Exit code 1  x"), 0, "{v:?}");
        assert_eq!(count(&v, "grep a f") + count(&v, "test -e g"), 2, "{v:?}");
    }
}
