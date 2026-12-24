//! Small text helpers for the chat view: colours, glyphs, glitch effect, number formats, the logo and progress bars.

use crate::*;

pub(crate) fn gd() -> [Color; 3] {
    [LI(), L2(), CY()]
}

pub(crate) fn tail_nz(v: &mut Vec<Line<'static>>, a: &App, seed: u64) {
    if let Some(l) = v.last_mut() {
        l.spans.push(pad(1));
        l.spans.extend(noise(3, a.t, seed, &gd()));
    }
}

pub(crate) fn sy(k: Tk) -> (&'static str, Color) {
    match k {
        Tk::Read => (".", CY()),
        Tk::Edit => ("+", GR()),
        Tk::Bash => ("$", LI()),
        Tk::Grep => ("?", CY()),
        Tk::Web => ("@", L2()),
        Tk::Task => ("&", PK()),
        Tk::Oth => ("*", PE()),
    }
}

pub(crate) fn mdt() -> Md {
    Md {
        t: st(FG()),
        b: st(WH()).bold(),
        c: st(L2()),
        fe: st(PE()),
        kw: st(LI()),
        st: st(GR()),
        cm: st(FA()).italic(),
        nu: st(PK()),
        bul: "- ",
        bs: st(LI()),
        fpre: "  | ",
        fps: st(FA()),
        live: false,
    }
}

pub(crate) fn glitch(v: Vec<Span<'static>>, el: u64, t: u64) -> Vec<Span<'static>> {
    if el >= 16 {
        return v;
    }
    let mut o = vec![];
    if (t / 2) % 3 == 1 {
        o.push(pad(1));
    }
    let mut k = 0u64;
    for sp in v {
        let mut run = String::new();
        for c in sp.content.chars() {
            k += 1;
            if c != ' ' && hsh(t / 2, k).is_multiple_of(6) {
                if !run.is_empty() {
                    o.push(Span::styled(std::mem::take(&mut run), sp.style));
                }
                let gc = if hsh(t, k).is_multiple_of(2) {
                    RD()
                } else {
                    PK()
                };
                o.push(Span::styled(nz(t, k).to_string(), st(gc).bold()));
            } else {
                run.push(c);
            }
        }
        if !run.is_empty() {
            o.push(Span::styled(run, sp.style));
        }
    }
    o
}

pub(crate) fn unlig(v: Vec<Span<'static>>) -> Vec<Span<'static>> {
    let mut o = vec![];
    for sp in v {
        for c in sp.content.chars() {
            let s = if c == '\\' {
                sp.style.remove_modifier(Modifier::BOLD)
            } else {
                sp.style.add_modifier(Modifier::BOLD)
            };
            o.push(Span::styled(c.to_string(), s));
        }
    }
    o
}

pub(crate) fn fnum(n: usize) -> String {
    if n == 0 { String::new() } else { n.to_string() }
}

pub(crate) fn pad(n: usize) -> Span<'static> {
    Span::raw(" ".repeat(n))
}

pub(crate) const LOGO: [&str; 4] = [
    r"   ____  ____  ____  ____ _____ ___  ___ ",
    r"  / __ \/ __ \/ __ \/ __ `/ __ `__ \/ _ \",
    r" / / / / /_/ / / / / /_/ / / / / / /  __/",
    r"/_/ /_/\____/_/ /_/\__,_/_/ /_/ /_/\___/ ",
];

#[derive(Clone)]
pub(crate) enum Ch {
    S(Vec<Span<'static>>),
    U,
}

pub(crate) fn join(v: &[Ch], us: &[Vec<Span<'static>>], mode: u8) -> Vec<Span<'static>> {
    let mut o: Vec<Span<'static>> = vec![];
    for x in v {
        let part: Vec<Span<'static>> = match x {
            Ch::S(s) => s.clone(),
            Ch::U if mode == 0 => vec![],
            Ch::U => {
                let mut p = vec![];
                for (j, sg) in us
                    .iter()
                    .take(if mode == 1 { 1 } else { usize::MAX })
                    .enumerate()
                {
                    if j > 0 {
                        p.push(pad(3));
                    }
                    p.extend(sg.clone());
                }
                p
            }
        };
        if part.is_empty() || sw(&part) == 0 {
            continue;
        }
        if !o.is_empty() {
            o.push(pad(4));
        }
        o.extend(part);
    }
    o
}

/// `████░░░░ 45%`; with no total yet a block sweeps through the bar.
pub(crate) fn pbar(done: usize, tot: usize, bw: usize, t: u64) -> Vec<Span<'static>> {
    if tot == 0 {
        let k = 4.min(bw);
        let x = (t as usize / 3) % (bw + k);
        let cell = |i: usize| if i + k > x && i <= x { "█" } else { "░" };
        let s: String = (0..bw).map(cell).collect();
        return vec![Span::styled(s, st(FA())), Span::styled("     ", st(FA()))];
    }
    let f = done as f32 / tot as f32;
    let k = ((f * bw as f32).round() as usize).min(bw);
    vec![
        Span::styled("█".repeat(k), st(LI())),
        Span::styled("░".repeat(bw - k), st(FA())),
        Span::styled(
            format!(" {:>3}%", (f * 100.0).round() as u32),
            st(FG()).bold(),
        ),
    ]
}

/// 950, 14.3k, 1.2m, 1.0b
pub(crate) fn ntok(n: u64) -> String {
    // each unit ends where rounding would show 1000 of it
    if n < 1000 {
        n.to_string()
    } else if n < 999_950 {
        format!("{:.1}k", n as f64 / 1e3)
    } else if n < 999_950_000 {
        format!("{:.1}m", n as f64 / 1e6)
    } else {
        format!("{:.1}b", n as f64 / 1e9)
    }
}

pub(crate) fn dur(s: f32) -> String {
    if s < 60.0 {
        format!("{s:.0}s")
    } else if s < 3600.0 {
        format!("{}m {:02}s", s as u64 / 60, s as u64 % 60)
    } else {
        format!("{}h {:02}m", s as u64 / 3600, s as u64 % 3600 / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_never_shows_a_thousand_of_a_unit() {
        assert_eq!(ntok(950), "950");
        assert_eq!(ntok(999_949), "999.9k");
        assert_eq!(ntok(999_950), "1.0m");
        assert_eq!(ntok(999_949_990), "999.9m");
        assert_eq!(ntok(999_950_000), "1.0b");
    }
}
