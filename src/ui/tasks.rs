//! Running background tasks shown under the prompt, with progress bars for agent batches and workflows.

use crate::*;

/// Running background tasks under the prompt, like Claude Code shows them: one line per
/// task, the last activity under it, and a progress bar for workflows and agent batches.
pub(crate) fn agents(bt: &mut Vec<Line<'static>>, a: &App, w: usize) {
    let run: Vec<&Task> = a.tasks.iter().filter(|t| t.st == 0).collect();
    if run.is_empty() {
        return;
    }
    let cut = |s: &str, n: usize| -> String {
        if s.chars().count() > n {
            s.chars().take(n.saturating_sub(1)).collect::<String>() + "…"
        } else {
            s.to_string()
        }
    };
    let show = 4;
    for (j, t) in run.iter().take(show).enumerate() {
        let (sym, kn, _) = TKIND[t.kind as usize];
        let sx = dur(a.t.saturating_sub(t.t0) as f32 / 30.0);
        let dot = Span::styled(
            sym,
            st(grad(&[tcol(t.kind), FA()], pulse(a.t + j as u64 * 9, 45.0))).bold(),
        );
        if t.kind == 3 {
            // ◯ deep-research  ██████░░░░  40%   2m 26s · ↓ 1.2m tokens · ⚠ 1 failed
            let done = t.wf.iter().filter(|x| x.1 != 0).count();
            let bad = t.wf.iter().filter(|x| x.1 == 2).count();
            let nm = if t.name.is_empty() {
                t.desc.clone()
            } else {
                t.name.clone()
            };
            let mut rr = vec![Span::styled(sx, st(CY()))];
            if t.toks > 0 {
                rr.push(Span::styled(
                    format!(" · ↓ {} tokens", ntok(t.toks)),
                    st(FA()),
                ));
            }
            if bad > 0 {
                rr.push(Span::styled(format!(" · ⚠ {bad} failed"), st(RD())));
            }
            let bw = w.saturating_sub(sw(&rr) + 30).clamp(8, 24);
            let mut l = vec![
                pad(2),
                dot,
                Span::styled(format!(" {:<14} ", cut(&nm, 14)), st(FG()).bold()),
            ];
            l.extend(pbar(done, t.wf.len(), bw, a.t));
            bt.push(lr(l, rr, w));
            let mut l2 = vec![pad(4)];
            if !t.wf.is_empty() {
                l2.push(Span::styled(
                    format!("{done}/{} agents", t.wf.len()),
                    st(MU()),
                ));
            }
            if !t.phase.is_empty() {
                l2.push(Span::styled(
                    format!(
                        "{}{}",
                        if t.wf.is_empty() { "" } else { " · " },
                        cut(&t.phase, 30)
                    ),
                    st(FA()),
                ));
            }
            if l2.len() > 1 {
                bt.push(Line::from(l2));
            }
            continue;
        }
        let mut m = vec![];
        if t.tools > 0 {
            m.push(format!("{} tools", t.tools));
        }
        if t.toks > 0 {
            m.push(format!("↓ {} tokens", ntok(t.toks)));
        }
        let rt = if m.is_empty() {
            sx.clone()
        } else {
            format!("{}   {sx}", m.join(" · "))
        };
        let d = cut(&t.desc, w.saturating_sub(rt.chars().count() + 18));
        let l = vec![
            pad(2),
            dot,
            Span::styled(format!(" {kn:<11}"), st(tcol(t.kind))),
            Span::styled(d, st(FG())),
        ];
        let mut rr = vec![];
        if !m.is_empty() {
            rr.push(Span::styled(format!("{}   ", m.join(" · ")), st(FA())));
        }
        rr.push(Span::styled(sx, st(CY())));
        bt.push(lr(l, rr, w));
        if !t.last.is_empty() {
            let s = t.last.lines().next().unwrap_or("");
            bt.push(Line::from(vec![
                pad(14),
                Span::styled(cut(s, w.saturating_sub(16)), st(FA())),
            ]));
        }
    }
    let batch = agent_batch(&a.tasks);
    if batch.len() >= 2 {
        let done = batch.iter().filter(|t| t.st != 0).count();
        let mut l = vec![pad(2), Span::styled("agents      ", st(tcol(2)))];
        l.extend(pbar(done, batch.len(), 20, a.t));
        l.push(Span::styled(
            format!("  {done}/{} done", batch.len()),
            st(FA()),
        ));
        bt.push(Line::from(l));
    }
    let more = if run.len() > show {
        format!("+{} more  ·  ", run.len() - show)
    } else {
        String::new()
    };
    bt.push(Line::from(vec![
        pad(2),
        Span::styled(format!("{more}↓ to manage"), st(FA())),
    ]));
}

/// Agents and code agents started together, counted from the oldest one still running.
pub(crate) fn agent_batch(ts: &[Task]) -> Vec<&Task> {
    let ag = |t: &&Task| matches!(t.kind, 2 | 4);
    let t0 = ts
        .iter()
        .filter(ag)
        .filter(|t| t.st == 0)
        .map(|t| t.t0)
        .min();
    t0.map(|t0| ts.iter().filter(ag).filter(|t| t.t0 >= t0).collect())
        .unwrap_or_default()
}
