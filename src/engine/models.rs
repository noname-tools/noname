//! What `/model` offers: one tab per engine or provider that is installed or has a key, each
//! with its models. Lists that take a moment (opencode's models, a provider's `/models`) are
//! fetched in the background; [`version`] counts the lists that came in, so an open picker
//! knows when to show them.

use std::collections::{BTreeMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use super::native::prov;

/// One tab: its title and its rows as (label, note, key). A key is `ENGINE\tMODEL` (`claude`,
/// `native`, `codex`, `acp:gemini`, ...), with an empty model for the engine's default.
pub(crate) type Tab = crate::ModelTab;

static LISTS: Mutex<BTreeMap<String, Vec<String>>> = Mutex::new(BTreeMap::new());
static ASKED: Mutex<Option<HashSet<String>>> = Mutex::new(None);
static VERSION: AtomicU64 = AtomicU64::new(0);

/// How many background model lists came in so far.
pub(crate) fn version() -> u64 {
    VERSION.load(Ordering::Relaxed)
}

fn listed(tab: &str) -> Vec<String> {
    LISTS
        .lock()
        .map(|l| l.get(tab).cloned().unwrap_or_default())
        .unwrap_or_default()
}

/// Fetches the list for `tab` once per run, with `get` on a background thread.
fn fetch(tab: &str, get: impl FnOnce() -> Result<Vec<String>, String> + Send + 'static) {
    let mut a = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    if !a.get_or_insert_with(HashSet::new).insert(tab.to_string()) {
        return;
    }
    let tab = tab.to_string();
    std::thread::spawn(move || {
        // a provider that does not list its models keeps its default model in the tab
        if let Ok(mut v) = get()
            && let Ok(mut l) = LISTS.lock()
        {
            v.sort();
            v.dedup();
            l.insert(tab, v);
            VERSION.fetch_add(1, Ordering::Relaxed);
        }
    });
}

fn row(engine: &str, model: &str, label: &str, note: &str) -> (String, String, String) {
    (
        label.to_string(),
        note.to_string(),
        format!("{engine}\t{model}"),
    )
}

/// The tabs for `/model`. `claude` lists Claude's models as (id, name), which a running Claude
/// reports; without them the built-in list is used.
pub(crate) fn tabs(claude: &[(String, String)]) -> Vec<Tab> {
    let has = |b: &str| crate::sys::which(b).is_some();
    let mut v: Vec<Tab> = vec![];
    if has("claude") {
        let rows = if claude.is_empty() {
            crate::MID_ALL[..5]
                .iter()
                .map(|(id, nm)| row("claude", id, nm, id))
                .collect()
        } else {
            claude
                .iter()
                .map(|(id, nm)| row("claude", id, nm, id))
                .collect()
        };
        v.push(("claude".into(), rows));
    }
    if has("codex") {
        v.push((
            "codex".into(),
            vec![row("codex", "", "default", "codex's own setting")],
        ));
    }
    if has("opencode") {
        fetch("opencode", || {
            let o = match std::process::Command::new(crate::sys::bin("opencode"))
                .arg("models")
                .stdin(std::process::Stdio::null())
                .output()
            {
                Ok(o) => o,
                Err(e) => return Err(format!("opencode models: {e}")),
            };
            Ok(String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| l.contains('/') && !l.contains(' '))
                .map(String::from)
                .collect())
        });
        let mut rows = vec![row("opencode", "", "default", "opencode's own setting")];
        rows.extend(listed("opencode").iter().map(|m| row("opencode", m, m, "")));
        v.push(("opencode".into(), rows));
    }
    if has("agy") {
        v.push((
            "agy".into(),
            vec![row("agy", "", "default", "agy's own setting")],
        ));
    }
    for n in prov::names() {
        let Some(p) = prov::get(&n) else { continue };
        if prov::key(&p).is_err() || p.url.is_empty() {
            continue;
        }
        let q = p.clone();
        fetch(&n, move || list(&q));
        let mut ms = listed(&n);
        if !p.model.is_empty() && !ms.contains(&p.model) {
            ms.insert(0, p.model.clone());
        }
        let rows = ms
            .iter()
            .map(|m| {
                let note = if *m == p.model { "default" } else { "" };
                row("native", &format!("{n}/{m}"), m, note)
            })
            .collect();
        v.push((n, rows));
    }
    for (n, cmd) in super::acp::AGENTS {
        let bin = cmd.split_whitespace().next().unwrap_or(n);
        if n == "opencode" || !has(bin) {
            continue;
        }
        v.push((
            n.to_string(),
            vec![row(&format!("acp:{n}"), "", "default", "over ACP")],
        ));
    }
    v
}

/// The model ids provider `p` lists at its `/models` endpoint.
///
/// # Errors
///
/// Returns a message when the key, the request or the answer fails.
pub(crate) fn list(p: &prov::Prov) -> Result<Vec<String>, String> {
    let k = prov::key(p)?;
    let b = super::native::http::get(
        &format!("{}/models", p.url),
        &super::native::api::headers(p.api, &k),
    )?;
    let v: serde_json::Value = match serde_json::from_str(&b) {
        Ok(v) => v,
        Err(e) => return Err(format!("{}: unreadable model list: {e}", p.name)),
    };
    Ok(v["data"]
        .as_array()
        .or(v["models"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| m["id"].as_str().or(m["name"].as_str()))
        .map(|id| id.strip_prefix("models/").unwrap_or(id).to_string())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_carry_the_engine_and_the_model_in_their_key() {
        assert_eq!(
            row("native", "openai/gpt-x", "gpt-x", "default"),
            (
                "gpt-x".into(),
                "default".into(),
                "native\topenai/gpt-x".into()
            )
        );
        assert_eq!(row("acp:gemini", "", "default", "").2, "acp:gemini\t");
    }
}
