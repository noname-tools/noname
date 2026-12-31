//! The `/usage` panel: plan limits, extra usage and what eats the limits, from Claude's `get_usage` answer.

use serde_json::{Value, json};

/// Seconds since 1970 for an RFC 3339 time such as `2026-11-24T04:30:00.411104+00:00`.
pub(crate) fn epoch(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b' ') {
        return None;
    }
    let n = |a: usize, z: usize| s.get(a..z)?.parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let (h, mi, se) = (n(11, 13)?, n(14, 16)?, n(17, 19)?);
    // days since 1970-01-01 (civil calendar)
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let mut t = days * 86_400 + h * 3600 + mi * 60 + se;
    // the part after the seconds: optional fraction, then Z or +hh:mm / -hh:mm
    let mut r = &s[19..];
    if let Some(f) = r.strip_prefix('.') {
        r = f.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    if let Some(sign) = r.chars().next().filter(|c| *c == '+' || *c == '-') {
        let z: Vec<&str> = r[1..].split(':').collect();
        let oh = z.first()?.parse::<i64>().ok()?;
        let om = z.get(1).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
        let off = oh * 3600 + om * 60;
        t -= if sign == '+' { off } else { -off };
    }
    Some(t)
}

/// "in 4h 5m", "in 6d 20h" or "now" for the time until `at`.
pub(crate) fn until(at: i64, now: i64) -> String {
    let s = at - now;
    if s <= 0 {
        return "now".into();
    }
    let (d, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    if d > 0 {
        format!("in {d}d {h}h")
    } else if h > 0 {
        format!("in {h}h {m}m")
    } else {
        format!("in {}m", m.max(1))
    }
}

fn bar(p: f64) -> String {
    let n = ((p.clamp(0.0, 100.0) / 100.0) * 30.0).round() as usize;
    format!("{}{}", "█".repeat(n), "░".repeat(30 - n))
}

/// The colour code of a row by how full it is: `g` green, `y` yellow, `r` red.
fn col(p: f64) -> char {
    if p >= 90.0 {
        'r'
    } else if p >= 70.0 {
        'y'
    } else {
        'g'
    }
}

pub(crate) fn row(v: &mut Vec<(char, String)>, name: &str, p: f64, at: Option<&str>, now: i64) {
    v.push(('w', name.to_string()));
    let r = at
        .and_then(epoch)
        .map(|t| format!("  ·  resets {}", until(t, now)))
        .unwrap_or_default();
    v.push((col(p), format!("{}  {:.0}% used{r}", bar(p), p)));
    v.push((' ', String::new()));
}

/// The panel text as (colour code, line). Colour codes: `h` heading, `w` white, `g`/`y`/`r` bar colours,
/// `m` muted, `f` faint, space for an empty line.
pub(crate) fn lines(p: &Value, now: i64) -> Vec<(char, String)> {
    let mut v: Vec<(char, String)> = vec![];
    let plan = p["subscription_type"].as_str().unwrap_or("");
    if !plan.is_empty() {
        v.push(('m', format!("plan  {plan}")));
        v.push((' ', String::new()));
    }
    let rl = &p["rate_limits"];
    if p["rate_limits_available"] == false || !rl.is_object() {
        v.push((
            'm',
            "no plan limits here (API key, not a Claude subscription)".into(),
        ));
        v.push((' ', String::new()));
    } else if let Some(ls) = rl["limits"].as_array().filter(|l| !l.is_empty()) {
        for l in ls {
            let Some(pc) = l["percent"].as_f64() else {
                continue;
            };
            let name = match l["kind"].as_str().unwrap_or("") {
                "session" => "Current session".to_string(),
                "weekly_all" => "Current week (all models)".to_string(),
                "weekly_scoped" => match l["scope"]["model"]["display_name"].as_str() {
                    Some(m) => format!("Current week ({m} only)"),
                    None => "Current week (scoped)".to_string(),
                },
                k => k.replace('_', " "),
            };
            row(&mut v, &name, pc, l["resets_at"].as_str(), now);
        }
    } else {
        for (k, name) in [
            ("five_hour", "Current session"),
            ("seven_day", "Current week (all models)"),
            ("seven_day_opus", "Current week (Opus only)"),
            ("seven_day_sonnet", "Current week (Sonnet only)"),
        ] {
            if let Some(pc) = rl[k]["utilization"].as_f64() {
                row(&mut v, name, pc, rl[k]["resets_at"].as_str(), now);
            }
        }
    }
    let sp = &rl["spend"];
    if sp["enabled"] == true {
        let used = sp["used"]["amount_minor"].as_f64().unwrap_or(0.0)
            / 10f64.powi(sp["used"]["exponent"].as_i64().unwrap_or(2) as i32);
        let cur = sp["used"]["currency"].as_str().unwrap_or("");
        row(
            &mut v,
            &format!("Extra usage  ({used:.2} {cur} spent)"),
            sp["percent"].as_f64().unwrap_or(0.0),
            None,
            now,
        );
    } else if rl["extra_usage"]["is_enabled"] == false {
        v.push(('w', "Extra usage".into()));
        v.push(('m', "off".into()));
        v.push((' ', String::new()));
    }
    let wk = &p["behaviors"]["week"];
    let recs = wk["recommendations"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if !recs.is_empty() {
        let n = wk["request_count"].as_u64().unwrap_or(0);
        let s = wk["session_count"].as_u64().unwrap_or(0);
        v.push(('h', "What is using your limits this week".into()));
        if n > 0 {
            v.push(('f', format!("{n} requests in {s} sessions")));
        }
        for r in recs.iter().take(5) {
            v.push((
                'w',
                format!(
                    "{:>3.0}%  {}",
                    r["pct"].as_f64().unwrap_or(0.0),
                    r["title"].as_str().unwrap_or("")
                ),
            ));
            if let Some(d) = r["detail"].as_str().filter(|d| !d.is_empty()) {
                v.push(('m', format!("      {d}")));
            }
        }
        v.push((' ', String::new()));
    }
    let s = &p["session"];
    if let Some(c) = s["total_cost_usd"].as_f64().filter(|c| *c > 0.0) {
        let a = s["total_lines_added"].as_u64().unwrap_or(0);
        let r = s["total_lines_removed"].as_u64().unwrap_or(0);
        v.push(('h', "This session".into()));
        v.push((
            'm',
            format!("${c:.2}  ·  {a} lines added  ·  {r} lines removed"),
        ));
        v.push((' ', String::new()));
    }
    while v.last().is_some_and(|x| x.0 == ' ') {
        v.pop();
    }
    v
}

/// The tabs of the settings panel, in Claude Code's order. `/status`, `/config`, `/usage` and `/stats` open on their own tab.
pub(crate) const TABS: [&str; 4] = ["Status", "Config", "Usage", "Stats"];

/// The tab index for a slash command name.
pub(crate) fn tab_of(cmd: &str) -> usize {
    match cmd {
        "status" => 0,
        "config" | "settings" => 1,
        "stats" => 3,
        _ => 2,
    }
}

fn kv(v: &mut Vec<(char, String)>, k: &str, val: &str) {
    if !val.is_empty() {
        v.push(('w', format!("{:<18}{val}", format!("{k}:"))));
    }
}

/// What the Status tab shows next to the answers from Claude.
pub(crate) struct Here<'a> {
    pub sid: &'a str,
    pub cwd: &'a str,
    pub model: &'a str,
    pub effort: &'a str,
    pub mode: &'a str,
}

/// The Status tab: version, session, account, model, MCP servers, memory files and setting sources,
/// from the `initialize`, `get_settings` and `mcp_status` answers.
pub(crate) fn status_lines(
    info: &Value,
    set: &Value,
    mcp: &Value,
    h: &Here,
) -> Vec<(char, String)> {
    let mut v: Vec<(char, String)> = vec![];
    let s = |x: &Value| x.as_str().unwrap_or("").to_string();
    kv(&mut v, "Version", &s(&info["claude_code_version"]));
    kv(&mut v, "Session ID", h.sid);
    kv(&mut v, "cwd", h.cwd);
    let ac = &info["account"];
    let plan = s(&ac["subscriptionType"]);
    let login = if !plan.is_empty() {
        format!("{plan} account")
    } else if ac.is_object() {
        "API key".to_string()
    } else {
        String::new()
    };
    kv(&mut v, "Login method", &login);
    kv(&mut v, "Organization", &s(&ac["organization"]));
    kv(&mut v, "Email", &s(&ac["email"]));
    let pr = s(&ac["apiProvider"]);
    if !pr.is_empty() && pr != "firstParty" {
        kv(&mut v, "API provider", &pr);
    }
    v.push((' ', String::new()));
    kv(&mut v, "Model", h.model);
    kv(&mut v, "Effort", h.effort);
    kv(&mut v, "Permission mode", h.mode);
    kv(&mut v, "Output style", &s(&info["output_style"]));
    if let Some(ms) = mcp["mcpServers"].as_array() {
        let ok = ms.iter().filter(|m| m["status"] == "connected").count();
        let bad: Vec<String> = ms
            .iter()
            .filter(|m| m["status"] != "connected" && m["status"] != "disabled")
            .map(|m| format!("{} ({})", s(&m["name"]), s(&m["status"])))
            .collect();
        let mut t = format!("{ok} connected");
        if !bad.is_empty() {
            t += &format!(" · {}", bad.join(", "));
        }
        kv(&mut v, "MCP servers", &t);
    }
    let mem = memory_files(h.cwd);
    if !mem.is_empty() {
        kv(&mut v, "Memory", &mem.join(", "));
    }
    let src: Vec<String> = set["sources"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|x| match x["source"].as_str().unwrap_or("") {
            "userSettings" => "User".to_string(),
            "projectSettings" => "Project".to_string(),
            "localSettings" => "Project local".to_string(),
            "policySettings" => "Managed".to_string(),
            "flagSettings" => "Command line".to_string(),
            o => o.to_string(),
        })
        .collect();
    if !src.is_empty() {
        kv(&mut v, "Setting sources", &src.join(", "));
    }
    if info.is_null() {
        v.push(('m', "loading…".into()));
    }
    v
}

/// The CLAUDE.md files Claude reads for this folder, shortened with `~` and relative paths.
fn memory_files(cwd: &str) -> Vec<String> {
    let home = crate::sys::home();
    memory_files_in(cwd, &home, &crate::engine::claude::claude_dir())
}

fn memory_files_in(cwd: &str, home: &str, cfg: &str) -> Vec<String> {
    // the live view keeps the folder as "~/…"; walk the real path
    let cwd = match cwd.strip_prefix('~') {
        Some(r) if !home.is_empty() && (r.is_empty() || r.starts_with(['/', '\\'])) => {
            format!("{home}{r}")
        }
        _ => cwd.to_string(),
    };
    let cwd = cwd.as_str();
    let mut v = vec![];
    let mut add = |p: String| {
        if std::path::Path::new(&p).is_file() {
            let r = if let Some(x) = p.strip_prefix(&format!("{cwd}/")) {
                x.to_string()
            } else if let Some(x) = p.strip_prefix(home).filter(|_| !home.is_empty()) {
                format!("~{x}")
            } else {
                p
            };
            if !v.contains(&r) {
                v.push(r);
            }
        }
    };
    add(format!("{cfg}/CLAUDE.md"));
    // parents first, as Claude loads them, then the folder itself
    let mut dirs: Vec<&std::path::Path> = std::path::Path::new(cwd).ancestors().collect();
    dirs.reverse();
    for d in dirs {
        let d = d.to_string_lossy();
        if d == "/" || d.is_empty() {
            continue;
        }
        add(format!("{d}/CLAUDE.md"));
        add(format!("{d}/.claude/CLAUDE.md"));
        add(format!("{d}/CLAUDE.local.md"));
    }
    v
}

/// One setting value in a line: plain values as they are, lists and objects counted.
fn short_val(x: &Value) -> String {
    match x {
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Null => "-".into(),
        Value::Array(a) => format!("{} entries", a.len()),
        Value::Object(o) => format!("{} entries", o.len()),
    }
}

/// The Config tab: the settings in effect (merged from all sources), from the `get_settings` answer.
pub(crate) fn config_lines(set: &Value) -> Vec<(char, String)> {
    let mut v: Vec<(char, String)> = vec![];
    let Some(ef) = set["effective"].as_object() else {
        v.push(('m', "loading…".into()));
        return v;
    };
    let mut plain: Vec<(&String, &Value)> = ef.iter().filter(|(_, x)| !x.is_object()).collect();
    plain.sort_by_key(|x| x.0.to_lowercase());
    for (k, x) in plain {
        v.push(('w', format!("{k:<28}{}", short_val(x))));
    }
    let pm = &ef.get("permissions").cloned().unwrap_or(Value::Null);
    if pm.is_object() {
        v.push((' ', String::new()));
        v.push(('h', "Permissions".into()));
        if let Some(m) = pm["defaultMode"].as_str() {
            v.push(('w', format!("{:<28}{m}", "defaultMode")));
        }
        for k in ["allow", "ask", "deny"] {
            if let Some(a) = pm[k].as_array().filter(|a| !a.is_empty()) {
                v.push(('w', format!("{k:<28}{} rules", a.len())));
                for r in a.iter().take(8) {
                    v.push(('m', format!("  {}", r.as_str().unwrap_or(""))));
                }
                if a.len() > 8 {
                    v.push(('f', format!("  … {} more", a.len() - 8)));
                }
            }
        }
    }
    let mut objs: Vec<(&String, &Value)> = ef
        .iter()
        .filter(|(k, x)| x.is_object() && k.as_str() != "permissions")
        .collect();
    objs.sort_by_key(|x| x.0.to_lowercase());
    if !objs.is_empty() {
        v.push((' ', String::new()));
        v.push(('h', "Other".into()));
        for (k, x) in objs {
            v.push(('w', format!("{k:<28}{}", short_val(x))));
        }
    }
    v.push((' ', String::new()));
    v.push((
        'f',
        "read only here: change settings in ~/.claude/settings.json or with /model, /effort, shift+tab".into(),
    ));
    v
}

/// Days since 1970 for a `YYYY-MM-DD` date (the start of an RFC 3339 time works too).
fn day(s: &str) -> Option<i64> {
    epoch(&format!("{}T00:00:00Z", s.get(..10)?)).map(|t| t.div_euclid(86_400))
}

/// Days since 1970 for a `YYYY-MM-DD` date, for other modules.
pub(crate) fn day_of(s: &str) -> Option<i64> {
    day(s)
}

/// (year, month 1-12, day of month) for days since 1970.
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// `YYYY-MM-DD` for days since 1970.
fn ymd(z: i64) -> String {
    let (y, m, d) = civil(z);
    format!("{y:04}-{m:02}-{d:02}")
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "Oct 26" for days since 1970.
fn mday(z: i64) -> String {
    let (_, m, d) = civil(z);
    format!(
        "{} {d}",
        MONTHS[usize::try_from(m - 1).unwrap_or(0).min(11)]
    )
}

fn tokens(m: &Value) -> u64 {
    [
        "inputTokens",
        "outputTokens",
        "cacheReadInputTokens",
        "cacheCreationInputTokens",
    ]
    .iter()
    .map(|k| m[*k].as_u64().unwrap_or(0))
    .fold(0, u64::saturating_add)
}

/// Token counts the way Claude Code prints them: `174.7k`, `76.4m`, `13.6b`.
fn tk(n: u64) -> String {
    // each unit ends where rounding would show 1000 of it
    match n {
        0..=999 => n.to_string(),
        1_000..=999_949 => format!("{:.1}k", n as f64 / 1e3),
        999_950..=999_949_999 => format!("{:.1}m", n as f64 / 1e6),
        _ => format!("{:.1}b", n as f64 / 1e9),
    }
}

fn dur(ms: u64) -> String {
    let s = ms / 1000;
    let (d, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h {m}m")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

/// One user or assistant log line inside the counted days: its day, `uuid`, tool calls and model tokens.
struct Rec {
    dy: i64,
    uuid: Option<String>,
    tools: u64,
    usage: Option<(String, [u64; 4])>,
}

/// A log file's first and last time and its lines inside the counted days.
type Scan = (Option<i64>, i64, Vec<Rec>);

fn scan(f: &std::path::Path, after: i64, upto: i64, tz: i64) -> Scan {
    let (mut first, mut last, mut recs) = (None, 0, vec![]);
    let Ok(b) = std::fs::read(f) else {
        return (first, last, recs);
    };
    // a line cut in the middle of a letter must not hide the rest of the session
    for line in String::from_utf8_lossy(&b).lines() {
        let Some(i) = line.find("\"timestamp\":\"") else {
            continue;
        };
        let Some(ts) = line.get(i + 13..i + 13 + 24) else {
            continue;
        };
        let Some(t) = epoch(ts) else { continue };
        first.get_or_insert(t);
        last = last.max(t);
        let dy = (t + tz).div_euclid(86_400);
        if dy <= after || dy > upto {
            continue;
        }
        // lint-allow(swallowed-error): a log line that is not JSON (a half-written tail) is skipped
        let Ok(o) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let kind = o["type"].as_str().unwrap_or("");
        if kind != "user" && kind != "assistant" {
            continue;
        }
        let mut r = Rec {
            dy,
            uuid: o["uuid"].as_str().map(str::to_string),
            tools: 0,
            usage: None,
        };
        let m = &o["message"];
        if kind == "assistant" {
            r.tools = m["content"].as_array().map_or(0, |c| {
                c.iter().filter(|x| x["type"] == "tool_use").count() as u64
            });
            let model = m["model"].as_str().unwrap_or("");
            let u = &m["usage"];
            if u.is_object() && !model.is_empty() && !model.starts_with('<') {
                let v = [
                    u["input_tokens"].as_u64().unwrap_or(0),
                    u["output_tokens"].as_u64().unwrap_or(0),
                    u["cache_read_input_tokens"].as_u64().unwrap_or(0),
                    u["cache_creation_input_tokens"].as_u64().unwrap_or(0),
                ];
                r.usage = Some((model.to_string(), v));
            }
        }
        recs.push(r);
    }
    (first, last, recs)
}

/// What the logs of the days `after + 1 ..= upto` add to Claude Code's `stats-cache.json`: the day entries,
/// token sums per model, sessions, messages, the longest session and the start hours. `after` is the last
/// counted day (days since 1970, local time), `tz` the offset of local time from UTC in seconds.
/// `roots` are the log folders: `<dir>/projects` like Claude Code, plus the `projects` folders /clear moved away.
/// Each log line counts once, by its `uuid`.
pub(crate) fn live(roots: &[std::path::PathBuf], after: i64, upto: i64, tz: i64) -> Value {
    let mut files = vec![];
    let mut todo = roots.to_vec();
    let from = (after + 1) * 86_400;
    while let Some(d) = todo.pop() {
        // lint-allow(swallowed-error): a log folder that vanished or is unreadable adds no days
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("mcp-logs-") {
                continue;
            }
            // lint-allow(swallowed-error): an entry that vanished while listing is simply not counted
            let Ok(ty) = e.file_type() else { continue };
            if ty.is_dir() {
                todo.push(p);
            } else if name.ends_with(".jsonl") {
                let m = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(i64::MAX, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
                if m.saturating_add(tz) >= from {
                    files.push(p);
                }
            }
        }
    }
    files.sort();
    #[derive(Default)]
    struct D {
        msgs: u64,
        tools: u64,
        sess: u64,
        long: u64,
        tok: std::collections::BTreeMap<String, u64>,
    }
    let mut days: std::collections::BTreeMap<i64, D> = Default::default();
    let mut usage: std::collections::BTreeMap<String, [u64; 4]> = Default::default();
    let mut seen = std::collections::HashSet::new();
    let (mut sessions, mut msgs) = (0u64, 0u64);
    let mut hours: std::collections::BTreeMap<i64, u64> = Default::default();
    let mut longest: Option<(u64, String, String, u64)> = None;
    // reading and parsing is the slow part (gigabytes once /clear moved sessions away), so files are read in parallel
    let n = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    let chunk = files.len().div_ceil(n).max(1);
    let scans: Vec<(&std::path::PathBuf, Scan)> = std::thread::scope(|sc| {
        let hs: Vec<_> = files
            .chunks(chunk)
            .map(|c| {
                sc.spawn(move || {
                    c.iter()
                        .map(|f| (f, scan(f, after, upto, tz)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        hs.into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });
    for (f, (first, last, recs)) in scans {
        let sub = f.components().any(|c| c.as_os_str() == "subagents");
        let sid = f
            .file_stem()
            .map(|x| x.to_string_lossy().to_string())
            .unwrap_or_default();
        let (mut n_new, mut today_days) = (0u64, std::collections::BTreeSet::new());
        for r in recs {
            if let Some(u) = r.uuid
                && !seen.insert(u)
            {
                continue;
            }
            let e = days.entry(r.dy).or_default();
            e.msgs += 1;
            n_new += 1;
            today_days.insert(r.dy);
            if !sub {
                msgs += 1;
            }
            e.tools = e.tools.saturating_add(r.tools);
            if let Some((model, v)) = r.usage {
                let t = e.tok.entry(model.clone()).or_default();
                *t = v.iter().fold(*t, |a, &b| a.saturating_add(b));
                let s = usage.entry(model).or_default();
                for (a, b) in s.iter_mut().zip(v) {
                    *a = a.saturating_add(b);
                }
            }
        }
        if n_new > 0 && !sub {
            for d in &today_days {
                days.entry(*d).or_default().sess += 1;
            }
            let f0 = first.unwrap_or(0);
            let start = (f0 + tz).div_euclid(86_400);
            let fresh = start > after && start <= upto;
            if fresh {
                sessions += 1;
                *hours
                    .entry((f0 + tz).rem_euclid(86_400) / 3600)
                    .or_default() += 1;
            }
            let ms = u64::try_from(last - f0).unwrap_or(0) * 1000;
            if fresh {
                let d = days.entry(start).or_default();
                d.long = d.long.max(ms);
            }
            if longest.as_ref().is_none_or(|l| ms > l.0) {
                let at = format!("{}T00:00:00.000Z", ymd((f0 + tz).div_euclid(86_400)));
                longest = Some((ms, sid, at, n_new));
            }
        }
    }
    let mut v = serde_json::Map::new();
    v.insert(
        "dailyActivity".into(),
        days.iter()
            .filter(|(_, d)| d.msgs > 0)
            .map(|(k, d)| {
                json!({"date": ymd(*k), "messageCount": d.msgs, "sessionCount": d.sess, "toolCallCount": d.tools, "longestSessionMs": d.long})
            })
            .collect(),
    );
    v.insert(
        "dailyModelTokens".into(),
        days.iter()
            .filter(|(_, d)| !d.tok.is_empty())
            .map(|(k, d)| json!({"date": ymd(*k), "tokensByModel": d.tok}))
            .collect(),
    );
    v.insert(
        "modelUsage".into(),
        usage
            .iter()
            .map(|(k, u)| {
                (
                    k.clone(),
                    json!({"inputTokens": u[0], "outputTokens": u[1],
                        "cacheReadInputTokens": u[2], "cacheCreationInputTokens": u[3]}),
                )
            })
            .collect(),
    );
    v.insert("totalSessions".into(), sessions.into());
    v.insert("totalMessages".into(), msgs.into());
    v.insert(
        "hourCounts".into(),
        hours
            .iter()
            .map(|(h, n)| (h.to_string(), Value::from(*n)))
            .collect(),
    );
    if let Some((ms, sid, at, n)) = longest {
        v.insert(
            "longestSession".into(),
            json!({"sessionId": sid, "timestamp": at, "duration": ms, "messageCount": n}),
        );
    }
    Value::Object(v)
}

/// The `projects` folders /clear moved to `folder` (as `<YYYY-MM-DD>_<session>/projects`) and the day of the first move.
pub(crate) fn moved(folder: &str) -> (Option<i64>, Vec<std::path::PathBuf>) {
    let mut first = None;
    let mut roots = vec![];
    for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        let Some(d) = n
            .get(..10)
            .and_then(day)
            .filter(|_| n.get(10..11) == Some("_"))
        else {
            continue;
        };
        first = Some(first.map_or(d, |f: i64| f.min(d)));
        roots.push(e.path().join("projects"));
    }
    (first, roots)
}

/// The day (local time) of the earliest log line in the `projects` folders /clear moved away.
pub(crate) fn start(roots: &[std::path::PathBuf], tz: i64) -> Option<i64> {
    let mut todo = roots.to_vec();
    let mut min: Option<i64> = None;
    while let Some(d) = todo.pop() {
        // lint-allow(swallowed-error): a moved folder without logs has no earliest line
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
                continue;
            }
            if p.extension().is_none_or(|x| x != "jsonl") {
                continue;
            }
            // lint-allow(swallowed-error): a log that vanished or is unreadable has no earliest line
            let Ok(fh) = std::fs::File::open(&p) else {
                continue;
            };
            let t = crate::sys::lines(fh).find_map(|l| {
                let i = l.find("\"timestamp\":\"")?;
                epoch(l.get(i + 13..i + 13 + 24)?)
            });
            if let Some(t) = t {
                let dy = (t + tz).div_euclid(86_400);
                min = Some(min.map_or(dy, |m| m.min(dy)));
            }
        }
    }
    min
}

/// Version of the stats noname keeps itself once /clear moved sessions away.
const KEEP_V: u64 = 1;

/// Stats when /clear moved sessions away (`moved`, the first one dated `first`): noname's own count up to
/// yesterday, kept in the file `keep`, plus today from the logs. So only the days since the last count are
/// read, not every log since the first move. The first count starts from Claude Code's cache `st`, cut back
/// to the day before the earliest moved log line: Claude Code may not have counted those days before the move.
pub(crate) fn counted(
    st: &Value,
    roots: &[std::path::PathBuf],
    moved: &[std::path::PathBuf],
    first: i64,
    keep: &std::path::Path,
    today: i64,
    tz: i64,
) -> Value {
    let last = |s: &Value| s["lastComputedDate"].as_str().and_then(day);
    let file = std::fs::read_to_string(keep)
        // lint-allow(swallowed-error): no kept count, or an unreadable one, is counted again from the cache and the logs
        .ok()
        .and_then(|x| serde_json::from_str::<Value>(&x).ok())
        .filter(|v| v["v"] == KEEP_V && last(&v["st"]).is_some());
    // the local date can go back (a flight west, a corrected clock): a count that is ahead of it gives
    // way to the one before, or the day that comes again would be added to itself
    let kept = file.as_ref().map(|v| {
        [&v["st"], &v["prev"]]
            .into_iter()
            .find(|s| last(s).is_some_and(|d| d < today))
            .cloned()
            .unwrap_or_else(|| trim(&v["st"], today - 1))
    });
    let (base, after) = match &kept {
        Some(s) => (s.clone(), last(s).unwrap_or(today - 1)),
        None => {
            // lint-allow(result-to-default): without moved logs the folder name, the UTC day of the move, is the cut; two days back covers every time zone
            let cut = start(moved, tz).map_or(first - 2, |s| s - 1);
            let b = trim(st, cut);
            let after = last(&b).map_or(cut, |d| d.min(cut));
            (b, after)
        }
    };
    let after = after.min(today - 1);
    let past = if after < today - 1 {
        live(roots, after, today - 1, tz)
    } else {
        json!({})
    };
    let mut sv = merge(&base, &past, today - 1);
    sv["lastComputedDate"] = ymd(today - 1).into();
    if file.as_ref().map(|v| &v["st"]) != Some(&sv) {
        if let Some(d) = keep.parent() {
            // lint-allow(drop-call-result): best effort, without the folder the next opening counts again
            let _ = std::fs::create_dir_all(d);
        }
        // lint-allow(drop-call-result): best effort, a failed save only means the next opening counts again
        let _ = std::fs::write(
            keep,
            json!({"v": KEEP_V, "st": sv, "prev": base}).to_string(),
        );
    }
    let now = live(roots, today - 1, today, tz);
    merge(&sv, &now, today)
}

/// Claude Code's cache cut back to the days up to `cut`. Its later days miss the sessions /clear moved away,
/// so `engine::claude` recounts them from the logs. Totals lose what the dropped days added; each model's
/// in / out / cache split shrinks by the share of its tokens on those days.
// shortcut: hourCounts keep the dropped days (the cache has no hours per day), so start hours count a few twice
pub(crate) fn trim(st: &Value, cut: i64) -> Value {
    if !st["lastComputedDate"]
        .as_str()
        .and_then(day)
        .is_some_and(|d| d > cut)
    {
        return st.clone();
    }
    let late = |d: &&Value| d["date"].as_str().and_then(day).is_some_and(|x| x > cut);
    let n = |x: &Value, k: &str| x[k].as_u64().unwrap_or(0);
    let mut o = st.clone();
    let acts = st["dailyActivity"].as_array().cloned().unwrap_or_default();
    for (t, k) in [
        ("totalMessages", "messageCount"),
        ("totalSessions", "sessionCount"),
    ] {
        let gone: u64 = acts
            .iter()
            .filter(late)
            .map(|d| n(d, k))
            .fold(0, u64::saturating_add);
        o[t] = n(st, t).saturating_sub(gone).into();
    }
    let mut gone: std::collections::BTreeMap<String, u64> = Default::default();
    for d in st["dailyModelTokens"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(late)
    {
        for (m, x) in d["tokensByModel"].as_object().into_iter().flatten() {
            let g = gone.entry(m.clone()).or_default();
            *g = g.saturating_add(x.as_u64().unwrap_or(0));
        }
    }
    for (m, g) in gone {
        let u = &st["modelUsage"][&m];
        let all = tokens(u);
        if all == 0 {
            continue;
        }
        let keep = all.saturating_sub(g);
        for k in [
            "inputTokens",
            "outputTokens",
            "cacheReadInputTokens",
            "cacheCreationInputTokens",
        ] {
            let v = u128::from(n(u, k)) * u128::from(keep) / u128::from(all);
            o["modelUsage"][&m][k] = u64::try_from(v).unwrap_or(u64::MAX).into();
        }
    }
    for k in ["dailyActivity", "dailyModelTokens"] {
        let kept: Vec<Value> = st[k]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|d| !late(d))
            .cloned()
            .collect();
        o[k] = Value::Array(kept);
    }
    if st["longestSession"]["timestamp"]
        .as_str()
        .and_then(day)
        .is_some_and(|x| x > cut)
    {
        o["longestSession"] = Value::Null;
    }
    o["lastComputedDate"] = ymd(cut).into();
    o
}

/// Claude Code's cache plus what `engine::claude` found after its last count, as one stats object that is counted up to `today`.
pub(crate) fn merge(st: &Value, lv: &Value, today: i64) -> Value {
    let none = !lv["dailyActivity"]
        .as_array()
        .is_some_and(|a| !a.is_empty());
    if none && !st.is_object() {
        return Value::Null;
    }
    let mut o = if st.is_object() {
        st.clone()
    } else {
        json!({})
    };
    let n = |x: &Value, k: &str| x[k].as_u64().unwrap_or(0);
    for k in ["dailyActivity", "dailyModelTokens"] {
        let Some(add) = lv[k].as_array().filter(|a| !a.is_empty()) else {
            continue;
        };
        let mut all = o[k].as_array().cloned().unwrap_or_default();
        all.extend(add.iter().cloned());
        o[k] = Value::Array(all);
    }
    if let Some(mu) = lv["modelUsage"].as_object() {
        for (m, u) in mu {
            for k in [
                "inputTokens",
                "outputTokens",
                "cacheReadInputTokens",
                "cacheCreationInputTokens",
            ] {
                let t = o["modelUsage"][m][k]
                    .as_u64()
                    .unwrap_or(0)
                    .saturating_add(n(u, k));
                o["modelUsage"][m][k] = t.into();
            }
        }
    }
    for k in ["totalSessions", "totalMessages"] {
        o[k] = n(&o, k).saturating_add(n(lv, k)).into();
    }
    if let Some(h) = lv["hourCounts"].as_object() {
        for (k, x) in h {
            o["hourCounts"][k] = o["hourCounts"][k]
                .as_u64()
                .unwrap_or(0)
                .saturating_add(x.as_u64().unwrap_or(0))
                .into();
        }
    }
    if lv["longestSession"]["duration"].as_u64() > o["longestSession"]["duration"].as_u64() {
        o["longestSession"] = lv["longestSession"].clone();
    }
    if lv["dailyActivity"]
        .as_array()
        .is_some_and(|a| !a.is_empty())
    {
        if o["firstSessionDate"].is_null()
            && let Some(d) = lv["dailyActivity"][0]["date"].as_str()
        {
            o["firstSessionDate"] = format!("{d}T00:00:00.000Z").into();
        }
        o["lastComputedDate"] = ymd(today).into();
    }
    o
}

/// The tabs inside the Stats tab.
pub(crate) const VIEWS: [&str; 2] = ["Overview", "Models"];
/// The date ranges of the Stats tab (`r` cycles them).
pub(crate) const RANGES: [&str; 3] = ["All time", "Last 7 days", "Last 30 days"];

/// A row of selectable names for the panel: the picked one starts with `*`, names are split by a tab.
fn picks(names: &[&str], at: usize) -> String {
    names
        .iter()
        .enumerate()
        .map(|(i, n)| format!("{}{n}", if i == at { "*" } else { "" }))
        .collect::<Vec<_>>()
        .join("\t")
}

/// The year of activity as a heat map: a month row (`z`), seven day rows (`x`) and the legend (`l`).
/// Every row is a 4 character label and one character per week: `.` no activity, `1`-`4` how much, space for days to come.
fn heat_rows(act: &[(i64, u64)], today: i64) -> Vec<(char, String)> {
    let dow = |d: i64| (d + 4).rem_euclid(7);
    let start = today - dow(today) - 52 * 7;
    let mut vals: Vec<u64> = act.iter().map(|x| x.1).filter(|x| *x > 0).collect();
    vals.sort_unstable();
    let q = |i: usize| {
        vals.get((vals.len().saturating_sub(1) * i) / 4)
            .copied()
            .unwrap_or(0)
    };
    let (q1, q2, q3) = (q(1), q(2), q(3));
    let by: std::collections::HashMap<i64, u64> = act.iter().copied().collect();
    let mut months = vec![' '; 53];
    let mut free = 0usize;
    for c in 0..53usize {
        let wk = start + i64::try_from(c).unwrap_or(0) * 7;
        if let Some(d) = (wk..wk + 7).find(|d| civil(*d).2 == 1)
            && c >= free
            && c + 3 <= 53
            && d <= today + 7
        {
            let name = MONTHS[usize::try_from(civil(d).1 - 1).unwrap_or(0).min(11)];
            for (i, ch) in name.chars().enumerate() {
                months[c + i] = ch;
            }
            free = c + 4;
        }
    }
    let mut v = vec![('z', format!("    {}", months.iter().collect::<String>()))];
    let lab = ["    ", "Mon ", "    ", "Wed ", "    ", "Fri ", "    "];
    for (r, l) in lab.iter().enumerate() {
        let mut s = l.to_string();
        for c in 0..53i64 {
            let d = start + c * 7 + r as i64;
            s.push(if d > today {
                ' '
            } else {
                match by.get(&d).copied().unwrap_or(0) {
                    0 => '.',
                    x if x <= q1 => '1',
                    x if x <= q2 => '2',
                    x if x <= q3 => '3',
                    _ => '4',
                }
            });
        }
        v.push(('x', s));
    }
    v.push((' ', String::new()));
    v.push(('l', String::new()));
    v
}

fn cache_path() -> String {
    let d = crate::engine::claude::claude_dir();
    let d = crate::sys::tilde(&d, &crate::sys::home()).unwrap_or(d);
    let sep = if cfg!(windows) { '\\' } else { '/' };
    format!("{d}{sep}stats-cache.json")
}

/// The Stats tab from Claude Code's own `stats-cache.json` plus the days after its last count (see `merge`).
/// `view` 0 is the Overview (year heat map and totals), 1 the Models; `range` is an index into `RANGES`.
/// `today` is days since 1970; `name` turns a model id into its display name.
pub(crate) fn stats_lines(
    st: &Value,
    today: i64,
    name: fn(&str) -> String,
    range: usize,
    view: usize,
) -> Vec<(char, String)> {
    let mut v: Vec<(char, String)> = vec![];
    if !st.is_object() {
        v.push((
            'm',
            format!("no stats yet: Claude Code writes them to {}", cache_path()),
        ));
        return v;
    }
    let (range, view) = (range.min(2), view.min(1));
    // model names start with a capital, as in Claude Code
    let name = |m: &str| {
        let n = name(m);
        let mut c = n.chars();
        c.next()
            .map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
    };
    let lo = [i64::MIN, today - 6, today - 29][range];
    v.push(('b', picks(&VIEWS, view)));
    v.push((' ', String::new()));
    let acts: Vec<(i64, &Value)> = st["dailyActivity"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|d| Some((day(d["date"].as_str()?)?, d)))
                .collect()
        })
        .unwrap_or_default();
    let msgs = |d: &Value| d["messageCount"].as_u64().unwrap_or(0);
    if view == 0 {
        let all: Vec<(i64, u64)> = acts.iter().map(|x| (x.0, msgs(x.1))).collect();
        v.extend(heat_rows(&all, today));
        v.push((' ', String::new()));
    }
    v.push(('d', picks(&RANGES, range)));
    v.push((' ', String::new()));
    // tokens per model in the range: all time keeps the input / output split of Claude Code's totals
    let split = range == 0 && st["modelUsage"].as_object().is_some_and(|m| !m.is_empty());
    let mut ms: Vec<(String, u64, Option<&Value>)> = vec![];
    if split {
        for (k, x) in st["modelUsage"].as_object().into_iter().flatten() {
            ms.push((k.clone(), tokens(x), Some(x)));
        }
    } else {
        let mut by: std::collections::BTreeMap<String, u64> = Default::default();
        for d in st["dailyModelTokens"].as_array().into_iter().flatten() {
            if day(d["date"].as_str().unwrap_or("")).is_some_and(|x| x >= lo) {
                for (k, x) in d["tokensByModel"].as_object().into_iter().flatten() {
                    let t = by.entry(k.clone()).or_default();
                    *t = t.saturating_add(x.as_u64().unwrap_or(0));
                }
            }
        }
        ms = by.into_iter().map(|(k, t)| (k, t, None)).collect();
    }
    ms.sort_by_key(|x| std::cmp::Reverse(x.1));
    let total: u64 = ms.iter().map(|x| x.1).fold(0, u64::saturating_add);
    let mut days: Vec<i64> = acts
        .iter()
        .filter(|x| x.0 >= lo && msgs(x.1) > 0)
        .map(|x| x.0)
        .collect();
    days.sort_unstable();
    days.dedup();
    if view == 1 {
        if ms.is_empty() {
            v.push(('m', "no model usage in this range".into()));
        }
        for (m, t, x) in ms.iter().take(8) {
            let pc = if total > 0 {
                *t as f64 / total as f64 * 100.0
            } else {
                0.0
            };
            v.push(('w', format!("• {}  ({pc:.1}%)", name(m))));
            let d = match x {
                Some(x) => format!(
                    "  In: {} · Out: {} · Cache read: {} · Cache write: {}",
                    tk(x["inputTokens"].as_u64().unwrap_or(0)),
                    tk(x["outputTokens"].as_u64().unwrap_or(0)),
                    tk(x["cacheReadInputTokens"].as_u64().unwrap_or(0)),
                    tk(x["cacheCreationInputTokens"].as_u64().unwrap_or(0))
                ),
                None => format!("  {} tokens", tk(*t)),
            };
            v.push(('m', d));
        }
        return v;
    }
    let (mut best, mut run) = (0, 0);
    for (i, d) in days.iter().enumerate() {
        run = if i > 0 && days[i - 1] + 1 == *d {
            run + 1
        } else {
            1
        };
        best = best.max(run);
    }
    // the current streak counts back from today, or from yesterday when today has no activity yet
    let mut cur = 0;
    // when nothing counted the last days yet, count back from the last counted day instead
    let counted = st["lastComputedDate"]
        .as_str()
        .and_then(day)
        .unwrap_or(today);
    let mut at = if days.last() == Some(&today) {
        today
    } else if counted < today - 1 {
        counted
    } else {
        today - 1
    };
    while days.binary_search(&at).is_ok() {
        cur += 1;
        at -= 1;
    }
    let pl = |n: i64| format!("{n} {}", if n == 1 { "day" } else { "days" });
    let first = st["firstSessionDate"]
        .as_str()
        .and_then(day)
        .or(days.first().copied());
    let mut span = first.map_or(0, |f| (today - f + 1).max(1));
    if range > 0 {
        span = span.min(today - lo + 1);
    }
    let top = acts
        .iter()
        .filter(|x| x.0 >= lo)
        .max_by_key(|x| (msgs(x.1), std::cmp::Reverse(x.0)))
        .filter(|x| msgs(x.1) > 0)
        .map_or("N/A".to_string(), |x| mday(x.0));
    let sessions = if range == 0 {
        st["totalSessions"].as_u64().unwrap_or(0)
    } else {
        acts.iter()
            .filter(|x| x.0 >= lo)
            .map(|x| x.1["sessionCount"].as_u64().unwrap_or(0))
            .fold(0, u64::saturating_add)
    };
    let ls = &st["longestSession"];
    // a shorter range also takes the longest session that started in it (counted from the logs, not in Claude Code's cache)
    let in_range = acts
        .iter()
        .filter(|x| range > 0 && x.0 >= lo)
        .filter_map(|x| x.1["longestSessionMs"].as_u64())
        .max()
        .filter(|ms| *ms > 0);
    let cached = ls["duration"].as_u64().filter(|_| {
        range == 0
            || ls["timestamp"]
                .as_str()
                .and_then(day)
                .is_some_and(|d| d >= lo)
    });
    let longest = in_range.max(cached).map_or("N/A".to_string(), dur);
    let two = |v: &mut Vec<(char, String)>, a: &str, x: String, b: &str, y: String| {
        let l = format!("{:<17}{x}", format!("{a}:"));
        let pad = l.chars().count().max(32) + 2;
        v.push(('w', format!("{l:<pad$}{:<17}{y}", format!("{b}:"))));
    };
    two(
        &mut v,
        "Favorite model",
        ms.first().map_or("N/A".into(), |m| name(&m.0)),
        "Total tokens",
        tk(total),
    );
    two(&mut v, "Sessions", tk(sessions), "Longest session", longest);
    two(
        &mut v,
        "Active days",
        format!("{}/{span}", days.len()),
        "Longest streak",
        pl(best),
    );
    two(&mut v, "Most active day", top, "Current streak", pl(cur));
    if split {
        let sum = |k: &str| {
            ms.iter()
                .map(|x| x.2.map_or(0, |u| u[k].as_u64().unwrap_or(0)))
                .fold(0u64, u64::saturating_add)
        };
        v.push((
            'f',
            format!(
                "Input {} · Output {} · Cache read {} · Cache write {}",
                tk(sum("inputTokens")),
                tk(sum("outputTokens")),
                tk(sum("cacheReadInputTokens")),
                tk(sum("cacheCreationInputTokens"))
            ),
        ));
        // Brave New World is about 83,000 tokens
        let io = sum("inputTokens").saturating_add(sum("outputTokens"));
        if io >= 2 * 83_000 {
            v.push((' ', String::new()));
            v.push((
                'i',
                format!(
                    "Your input and output are ~{}x the tokens in Brave New World",
                    io / 83_000
                ),
            ));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn memory_files_follow_a_tilde_folder() {
        let home = crate::scratch::Scratch::new("mem");
        let proj = home.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(home.join("CLAUDE.md"), "x").unwrap();
        std::fs::write(proj.join("CLAUDE.md"), "x").unwrap();
        let h = home.path().to_string_lossy().to_string();
        let v = memory_files_in("~/proj", &h, &format!("{h}/.claude"));
        assert_eq!(v, ["~/CLAUDE.md", "CLAUDE.md"]);
    }

    #[test]
    fn huge_counters_saturate() {
        let big = json!({"modelUsage": {"m": {"inputTokens": u64::MAX}}, "totalSessions": u64::MAX,
            "hourCounts": {"3": u64::MAX}});
        let lv = json!({"dailyActivity": [{"date": "2026-01-01"}], "modelUsage": {"m": {"inputTokens": 5}},
            "totalSessions": 7, "hourCounts": {"3": 9}});
        let o = merge(&big, &lv, 20000);
        assert_eq!(o["modelUsage"]["m"]["inputTokens"], u64::MAX);
        assert_eq!(o["totalSessions"], u64::MAX);
        assert_eq!(o["hourCounts"]["3"], u64::MAX);
    }

    #[test]
    fn tabs_by_command() {
        assert_eq!(TABS[tab_of("status")], "Status");
        assert_eq!(TABS[tab_of("config")], "Config");
        assert_eq!(TABS[tab_of("settings")], "Config");
        assert_eq!(TABS[tab_of("usage")], "Usage");
        assert_eq!(TABS[tab_of("stats")], "Stats");
    }

    #[test]
    fn status_tab() {
        let info = json!({"claude_code_version": "2.1.331", "output_style": "default",
            "account": {"email": "a@b.c", "organization": "Org", "subscriptionType": "Claude Max", "apiProvider": "firstParty"}});
        let set = json!({"sources": [{"source": "userSettings"}, {"source": "localSettings"}]});
        let mcp = json!({"mcpServers": [{"name": "x", "status": "connected"}, {"name": "y", "status": "failed"}]});
        let h = Here {
            sid: "abc",
            cwd: "/nowhere",
            model: "opus 5.5",
            effort: "high",
            mode: "auto",
        };
        let t: Vec<String> = status_lines(&info, &set, &mcp, &h)
            .into_iter()
            .map(|x| x.1)
            .collect();
        let has = |s: &str| t.iter().any(|x| x.contains(s));
        assert!(has("2.1.331") && has("Claude Max account") && has("a@b.c") && has("abc"));
        assert!(has("1 connected · y (failed)"));
        assert!(has("User, Project local"));
        assert!(!has("API provider"));
    }

    #[test]
    fn config_tab() {
        let set = json!({"effective": {"theme": "dark", "autoCompactEnabled": true,
            "permissions": {"allow": ["Bash(ls)"], "defaultMode": "auto"}, "env": {"A": "1"}}});
        let t: Vec<String> = config_lines(&set).into_iter().map(|x| x.1).collect();
        let has = |s: &str| t.iter().any(|x| x.contains(s));
        assert!(has("theme") && has("dark") && has("autoCompactEnabled") && has("true"));
        assert!(has("1 rules") && has("Bash(ls)") && has("env"));
        assert_eq!(config_lines(&Value::Null)[0].1, "loading…");
    }

    #[test]
    fn stats_tab() {
        let today = day("2026-11-24").unwrap_or(0);
        let st = json!({
            "firstSessionDate": "2026-11-15T02:10:31.561Z",
            "lastComputedDate": "2026-11-23",
            "totalSessions": 12,
            "longestSession": {"duration": 3_723_000, "timestamp": "2026-11-10T10:00:00.000Z"},
            "dailyActivity": [
                {"date": "2026-11-16", "messageCount": 3, "sessionCount": 1},
                {"date": "2026-11-17", "messageCount": 3, "sessionCount": 1},
                {"date": "2026-11-18", "messageCount": 30, "sessionCount": 2},
                {"date": "2026-11-22", "messageCount": 1, "sessionCount": 1},
                {"date": "2026-11-23", "messageCount": 2, "sessionCount": 1}
            ],
            "dailyModelTokens": [
                {"date": "2026-11-18", "tokensByModel": {"claude-opus-5-5": 500}},
                {"date": "2026-11-23", "tokensByModel": {"claude-opus-5-5": 100, "claude-haiku-5-5": 700}}
            ],
            "modelUsage": {
                "claude-haiku-5-5": {"inputTokens": 10, "outputTokens": 10},
                "claude-opus-5-5": {"inputTokens": 1000, "outputTokens": 2000, "cacheReadInputTokens": 7000}
            }
        });
        let t = |r, v| -> Vec<String> {
            stats_lines(&st, today, |m| m.to_uppercase(), r, v)
                .into_iter()
                .map(|x| x.1)
                .collect()
        };
        let o = t(0, 0);
        let has = |t: &[String], s: &str| t.iter().any(|x| x.contains(s));
        assert!(has(&o, "Favorite model:  CLAUDE-OPUS-5-5"), "{o:?}");
        assert!(has(&o, "Total tokens:    10.0k"), "{o:?}");
        assert!(has(&o, "Current streak:  2 days"), "{o:?}");
        assert!(has(&o, "Longest streak:  3 days"), "{o:?}");
        assert!(has(&o, "Active days:     5/10"), "{o:?}");
        assert!(has(&o, "Most active day: Nov 18"), "{o:?}");
        assert!(has(&o, "Longest session: 1h 2m"), "{o:?}");
        assert!(
            has(
                &o,
                "Input 1.0k · Output 2.0k · Cache read 7.0k · Cache write 0"
            ),
            "{o:?}"
        );
        assert!(!has(&o, "Brave New World"), "too few tokens: {o:?}");
        // the heat map: a month row, seven day rows of 4 + 53 characters, the legend
        let l = stats_lines(&st, today, |m| m.into(), 0, 0);
        assert_eq!(l.iter().filter(|x| x.0 == 'x').count(), 7);
        assert!(
            l.iter()
                .filter(|x| x.0 == 'x')
                .all(|x| x.1.chars().count() == 57)
        );
        assert!(l.iter().any(|x| x.0 == 'z' && x.1.contains("Nov")));
        assert!(l.iter().any(|x| x.0 == 'l'));
        // 24 Nov 2026 is a Tuesday: its column holds the 30-message day (4) on Wednesday 18 Nov, none after Tuesday
        let wed = l
            .iter()
            .filter(|x| x.0 == 'x')
            .nth(3)
            .map(|x| x.1.clone())
            .unwrap_or_default();
        assert!(wed.contains('4'), "{wed:?}");
        // last 7 days: the sessions and tokens of those days only, no input / output split
        let w = t(1, 0);
        assert!(has(&w, "Sessions:        4"), "{w:?}");
        assert!(has(&w, "Favorite model:  CLAUDE-HAIKU-5-5"), "{w:?}");
        assert!(has(&w, "Longest session: N/A"), "{w:?}");
        // a day counted from the logs knows its longest session, so the short range shows it
        let mut st2 = st.clone();
        st2["dailyActivity"][4]["longestSessionMs"] = json!(7_200_000);
        let w2: Vec<String> = stats_lines(&st2, today, |m| m.to_uppercase(), 1, 0)
            .into_iter()
            .map(|x| x.1)
            .collect();
        assert!(has(&w2, "Longest session: 2h"), "{w2:?}");
        st2["dailyActivity"][4]["longestSessionMs"] = json!(60_000);
        let m2: Vec<String> = stats_lines(&st2, today, |m| m.to_uppercase(), 2, 0)
            .into_iter()
            .map(|x| x.1)
            .collect();
        assert!(has(&m2, "Longest session: 1h 2m"), "{m2:?}");
        assert!(!has(&w, "Cache read"), "{w:?}");
        // models view
        let m = t(0, 1);
        assert!(has(&m, "• CLAUDE-OPUS-5-5  (99.8%)"), "{m:?}");
        assert!(has(&m, "In: 1.0k · Out: 2.0k"), "{m:?}");
        let none = &stats_lines(&Value::Null, 0, |m| m.into(), 0, 0)[0].1;
        assert!(none.contains("no stats") && none.ends_with(&cache_path()));
        assert!(cache_path().ends_with("stats-cache.json"));
        // a cache last counted 3 days ago: the streak counts back from that day, not from yesterday
        let mut old = st.clone();
        old["lastComputedDate"] = json!("2026-11-18");
        let later = day("2026-11-21").unwrap_or(0);
        let t: Vec<String> = stats_lines(&old, later, |m| m.into(), 0, 0)
            .into_iter()
            .map(|x| x.1)
            .collect();
        assert!(
            t.iter().any(|x| x.contains("Current streak:  3 days")),
            "{t:?}"
        );
    }

    #[test]
    fn stats_big_numbers() {
        assert_eq!(tk(174_700), "174.7k");
        assert_eq!(tk(76_400_000), "76.4m");
        assert_eq!(tk(13_600_000_000), "13.6b");
        // rounding never shows 1000 of a unit
        assert_eq!(tk(999_949), "999.9k");
        assert_eq!(tk(999_950), "1.0m");
        assert_eq!(tk(999_949_999), "999.9m");
        assert_eq!(tk(999_950_000), "1.0b");
        let st = json!({"modelUsage": {"claude-opus-5-5":
            {"inputTokens": 174_700, "outputTokens": 76_400_000}}});
        let t: Vec<String> = stats_lines(&st, 20_000, |m| m.into(), 0, 0)
            .into_iter()
            .map(|x| x.1)
            .collect();
        assert!(
            t.iter()
                .any(|x| x.contains("~922x the tokens in Brave New World")),
            "{t:?}"
        );
    }

    #[test]
    fn stats_survive_counters_at_the_limit() {
        let st = json!({"modelUsage": {"m": {"inputTokens": u64::MAX, "outputTokens": 1}}});
        let t = stats_lines(&st, 20_000, |m| m.into(), 0, 0);
        assert!(t.iter().any(|x| x.1.contains("Brave New World")), "{t:?}");
    }

    #[test]
    fn dates_round_trip() {
        for d in ["1970-01-01", "2000-02-29", "2026-11-30", "2026-12-31"] {
            assert_eq!(ymd(day(d).unwrap_or(0)), d);
        }
        assert_eq!(mday(day("2026-10-26").unwrap_or(0)), "Oct 26");
    }

    #[test]
    fn live_days_after_the_cache() {
        let dir = crate::scratch::Scratch::new("live");
        let pd = dir.join("projects/-x");
        std::fs::create_dir_all(pd.join("s1/subagents")).unwrap();
        let line = |u: &str, ty: &str, ts: &str, extra: &str| {
            format!(r#"{{"uuid":"{u}","type":"{ty}","timestamp":"{ts}","message":{{{extra}}}}}"#)
        };
        let a = r#""model":"claude-opus-5-5","content":[{"type":"tool_use"}],"usage":{"input_tokens":3,"output_tokens":4,"cache_read_input_tokens":5,"cache_creation_input_tokens":6}"#;
        let body = [
            line(
                "a",
                "user",
                "2026-11-23T10:00:00.000Z",
                r#""content":"old""#,
            ),
            line("b", "user", "2026-11-24T10:00:00.000Z", r#""content":"hi""#),
            line("c", "assistant", "2026-11-24T12:00:00.000Z", a),
            line("c", "assistant", "2026-11-24T12:00:00.000Z", a),
            line(
                "d",
                "assistant",
                "2026-11-24T12:30:00.000Z",
                r#""model":"<synthetic>","usage":{"input_tokens":9}"#,
            ),
        ]
        .join("\n");
        std::fs::write(pd.join("s1.jsonl"), body).unwrap();
        // a session that starts after the cache: counted as a new session
        let s2 = line("f", "user", "2026-11-24T09:00:00.000Z", r#""content":"x""#);
        std::fs::write(pd.join("s2.jsonl"), s2).unwrap();
        let sub = line("e", "assistant", "2026-11-24T11:00:00.000Z", a);
        std::fs::write(pd.join("s1/subagents/agent-1.jsonl"), sub).unwrap();
        let after = day("2026-11-23").unwrap_or(0);
        let lv = live(&[dir.path().join("projects")], after, after + 1, 0);
        let d = &lv["dailyActivity"][0];
        assert_eq!(d["date"], "2026-11-24");
        assert_eq!(d["messageCount"], 5, "b, c, d, e, f once each: {lv}");
        assert_eq!(d["sessionCount"], 2);
        assert_eq!(d["toolCallCount"], 2);
        // s1 began on 23 Nov (before the cache), so only s2 is new
        assert_eq!(lv["totalSessions"], 1);
        assert_eq!(lv["modelUsage"]["claude-opus-5-5"]["outputTokens"], 8);
        assert!(lv["modelUsage"]["<synthetic>"].is_null());
        assert_eq!(lv["longestSession"]["duration"], 95_400_000);
        // merged into a cache counted up to 23 Nov
        let st = json!({"lastComputedDate": "2026-11-23", "totalSessions": 5, "dailyActivity": [
            {"date": "2026-11-23", "messageCount": 1}], "modelUsage": {"claude-opus-5-5": {"outputTokens": 100}}});
        let all = merge(&st, &lv, after + 1);
        assert_eq!(all["totalSessions"], 6);
        assert_eq!(all["lastComputedDate"], "2026-11-24");
        assert_eq!(all["dailyActivity"].as_array().map(Vec::len), Some(2));
        assert_eq!(all["modelUsage"]["claude-opus-5-5"]["outputTokens"], 108);
        assert!(merge(&Value::Null, &json!({}), 0).is_null());
    }

    #[test]
    fn moved_sessions_replace_the_cache_days() {
        let dir = crate::scratch::Scratch::new("moved");
        for f in ["2026-11-25_b", "2026-11-24_a/projects", "notes"] {
            std::fs::create_dir_all(dir.path().join(f)).unwrap();
        }
        let (first, roots) = moved(&dir.path().to_string_lossy());
        assert_eq!(first, day("2026-11-24"));
        assert_eq!(roots.len(), 2);
        let st = json!({"lastComputedDate": "2026-11-25", "totalMessages": 10, "totalSessions": 4,
            "dailyActivity": [{"date": "2026-11-23", "messageCount": 6, "sessionCount": 3},
                {"date": "2026-11-25", "messageCount": 4, "sessionCount": 1}],
            "dailyModelTokens": [{"date": "2026-11-23", "tokensByModel": {"m": 30}},
                {"date": "2026-11-25", "tokensByModel": {"m": 10}}],
            "modelUsage": {"m": {"inputTokens": 20, "outputTokens": 20}},
            "longestSession": {"timestamp": "2026-11-25T00:00:00.000Z", "duration": 9}});
        let t = trim(&st, day("2026-11-23").unwrap_or(0));
        assert_eq!(t["lastComputedDate"], "2026-11-23");
        assert_eq!(t["totalMessages"], 6);
        assert_eq!(t["totalSessions"], 3);
        assert_eq!(t["dailyActivity"].as_array().map(Vec::len), Some(1));
        assert_eq!(t["modelUsage"]["m"]["inputTokens"], 15);
        assert!(t["longestSession"].is_null());
        assert_eq!(trim(&st, day("2026-11-25").unwrap_or(0)), st);
    }

    #[test]
    fn moved_counts_are_kept_up_to_yesterday() {
        let dir = crate::scratch::Scratch::new("counted");
        let line = |u: &str, ty: &str, ts: &str| {
            format!(
                r#"{{"uuid":"{u}","type":"{ty}","timestamp":"{ts}","message":{{"content":"x"}}}}"#
            )
        };
        let pd = dir.join("projects/-x");
        let md = dir.join("moved/2026-11-24_m/projects/-x");
        std::fs::create_dir_all(&pd).unwrap();
        std::fs::create_dir_all(&md).unwrap();
        std::fs::write(
            pd.join("s1.jsonl"),
            line("a", "user", "2026-11-20T10:00:00.000Z"),
        )
        .unwrap();
        // started two days before the move, after the last day Claude Code had counted then
        let m = [
            line("b", "user", "2026-11-22T10:00:00.000Z"),
            line("c", "user", "2026-11-23T10:00:00.000Z"),
        ]
        .join("\n");
        std::fs::write(md.join("m.jsonl"), m).unwrap();
        let (first, moved) = super::moved(&dir.join("moved").to_string_lossy());
        assert_eq!(start(&moved, 0), day("2026-11-22"));
        let st = json!({"lastComputedDate": "2026-11-23", "totalMessages": 1, "totalSessions": 1,
            "dailyActivity": [{"date": "2026-11-20", "messageCount": 1, "sessionCount": 1}]});
        let roots = [dir.join("projects"), moved[0].clone()];
        let keep = dir.join("keep/stats-counted.json");
        let today = day("2026-11-25").unwrap_or(0);
        let run = || counted(&st, &roots, &moved, first.unwrap_or(0), &keep, today, 0);
        let a = run();
        assert_eq!(a["totalMessages"], 3, "{a}");
        assert_eq!(a["totalSessions"], 2, "{a}");
        assert_eq!(a["dailyActivity"].as_array().map(Vec::len), Some(3), "{a}");
        // the next opening reads the kept count, not the moved logs again
        std::fs::remove_file(md.join("m.jsonl")).unwrap();
        let b = run();
        assert_eq!(b["totalMessages"], 3, "{b}");
        let k: Value = serde_json::from_str(&std::fs::read_to_string(&keep).unwrap()).unwrap();
        assert_eq!(k["st"]["lastComputedDate"], "2026-11-24");
    }

    #[test]
    fn a_day_that_comes_again_is_counted_once() {
        let dir = crate::scratch::Scratch::new("day-again");
        let line = |id: &str, t: &str| {
            format!(
                "{}\n",
                json!({"type": "assistant", "uuid": id, "timestamp": t,
                    "message": {"model": "m", "usage": {"input_tokens": 100}}})
            )
        };
        let logs = dir.join("projects");
        std::fs::create_dir(&logs).unwrap();
        // the first session goes on into the second day
        std::fs::write(
            logs.join("a.jsonl"),
            line("a1", "2026-11-23T23:00:00.000Z") + &line("a2", "2026-11-24T01:00:00.000Z"),
        )
        .unwrap();
        let keep = dir.join("keep.json");
        let d = day("2026-11-24").unwrap();
        let run = |today| {
            counted(
                &Value::Null,
                std::slice::from_ref(&logs),
                &[],
                d,
                &keep,
                today,
                0,
            )
        };
        run(d);
        let a = run(d + 1);
        assert_eq!(a["totalMessages"], 2, "{a}");
        assert_eq!(run(d)["totalMessages"], 2);
        assert_eq!(run(d + 1), a);
        // what happens on the repeated day is counted too
        run(d);
        std::fs::write(logs.join("b.jsonl"), line("b1", "2026-11-24T02:00:00.000Z")).unwrap();
        let b = run(d + 1);
        assert_eq!(
            (&b["totalMessages"], &b["totalSessions"]),
            (&json!(3), &json!(2))
        );
        assert_eq!(b["modelUsage"]["m"]["inputTokens"], 300);
        // a clock that was far ahead: neither kept count is old enough, the days ahead are cut off
        run(d + 9);
        run(d + 10);
        assert_eq!(run(d)["modelUsage"]["m"]["inputTokens"], 300);
        assert_eq!(run(d + 1)["modelUsage"]["m"]["inputTokens"], 300);
    }

    #[test]
    fn a_broken_letter_hides_only_its_own_line() {
        let dir = crate::scratch::Scratch::new("bad-utf8");
        let mut b = b"{\"type\":\"user\",\"x\":\"\xc3\n".to_vec();
        for (id, h) in [("u1", 12), ("u2", 13)] {
            let l = json!({"type": "assistant", "uuid": id, "timestamp": format!("2026-11-24T{h}:00:00.000Z"),
                "message": {"model": "m", "usage": {"input_tokens": 100}}});
            b.extend(format!("{l}\n").bytes());
            b.extend(b"\xff\n");
        }
        std::fs::write(dir.join("a.jsonl"), b).unwrap();
        let (roots, d) = ([dir.path().to_path_buf()], day("2026-11-24").unwrap());
        let v = live(&roots, d - 1, d, 0);
        assert_eq!(v["modelUsage"]["m"]["inputTokens"], 200, "{v}");
        assert_eq!(start(&roots, 0), Some(d));
    }

    #[test]
    fn epoch_of_rfc3339() {
        assert_eq!(epoch("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(epoch("2000-03-01T00:00:00+00:00"), Some(951_868_800));
        assert_eq!(
            epoch("2026-11-24T04:30:00.411104+00:00"),
            Some(1_795_494_600)
        );
        assert_eq!(
            epoch("2026-11-24T06:30:00+02:00"),
            epoch("2026-11-24T04:30:00Z")
        );
        assert_eq!(epoch("garbage"), None);
    }

    #[test]
    fn time_until() {
        assert_eq!(until(100, 100), "now");
        assert_eq!(until(100 + 3 * 3600 + 5 * 60, 100), "in 3h 5m");
        assert_eq!(until(100 + 6 * 86_400 + 20 * 3600, 100), "in 6d 20h");
        assert_eq!(until(130, 100), "in 1m");
    }

    #[test]
    fn panel_from_limits() {
        let now = epoch("2026-11-24T00:30:00Z").unwrap_or(0);
        let p = json!({
            "subscription_type": "max",
            "rate_limits_available": true,
            "rate_limits": {
                "limits": [
                    {"kind": "session", "percent": 4, "resets_at": "2026-11-24T04:30:00+00:00"},
                    {"kind": "weekly_all", "percent": 75, "resets_at": "2026-11-30T21:00:00+00:00"},
                    {"kind": "weekly_scoped", "percent": 95, "resets_at": null,
                     "scope": {"model": {"display_name": "Fable"}}}
                ],
                "extra_usage": {"is_enabled": false}
            }
        });
        let l = lines(&p, now);
        let t: Vec<&str> = l.iter().map(|x| x.1.as_str()).collect();
        assert!(t.contains(&"plan  max"));
        assert!(t.contains(&"Current session"));
        assert!(t.contains(&"Current week (Fable only)"));
        assert!(t.iter().any(|x| x.contains("4% used  ·  resets in 4h 0m")));
        assert!(l.iter().any(|x| x.0 == 'y' && x.1.contains("75% used")));
        assert!(l.iter().any(|x| x.0 == 'r' && x.1.contains("95% used")));
        assert!(t.contains(&"off"));
    }

    #[test]
    fn panel_without_plan_limits() {
        let l = lines(&json!({"rate_limits_available": false}), 0);
        assert!(l[0].1.contains("no plan limits"));
    }
}
