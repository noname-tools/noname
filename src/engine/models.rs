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

/// Fetches the list for `tab` once per run, with `get` on a background thread; the rows keep the
/// order `get` gives.
fn fetch(tab: &str, get: impl FnOnce() -> Result<Vec<String>, String> + Send + 'static) {
    let mut a = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    if !a.get_or_insert_with(HashSet::new).insert(tab.to_string()) {
        return;
    }
    let tab = tab.to_string();
    std::thread::spawn(move || {
        // a provider that does not list its models keeps its default model in the tab
        if let Ok(v) = get()
            && let Ok(mut l) = LISTS.lock()
        {
            l.insert(tab, v);
            VERSION.fetch_add(1, Ordering::Relaxed);
        }
    });
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v.dedup();
    v
}

/// Keeps the models an engine offered in its session for its tab `tab`.
pub(crate) fn offer(tab: &str, models: &[String]) {
    let mut l = LISTS.lock().unwrap_or_else(|e| e.into_inner());
    if models.is_empty() || l.get(tab).is_some_and(|old| old == models) {
        return;
    }
    l.insert(tab.to_string(), models.to_vec());
    VERSION.fetch_add(1, Ordering::Relaxed);
}

fn row(engine: &str, model: &str, label: &str, note: &str) -> (String, String, String) {
    (
        label.to_string(),
        note.to_string(),
        format!("{engine}\t{model}"),
    )
}

/// The tabs for `/model`: one per engine that can run here, each with its models. `claude`
/// lists Claude's models as (id, name), which a running Claude reports; without them the
/// built-in list is used.
pub(crate) fn tabs(claude: &[(String, String)]) -> Vec<Tab> {
    tabs_of(super::reg::all(), claude)
}

fn tabs_of(engines: Vec<super::reg::Eng>, claude: &[(String, String)]) -> Vec<Tab> {
    use super::reg::{self, Kind};
    let mut v: Vec<Tab> = vec![];
    for e in engines {
        let ok = reg::avail(&e.kind, || {
            VERSION.fetch_add(1, Ordering::Relaxed);
        });
        if ok == Some(false) || matches!(&e.kind, Kind::Cli(c) if c == "claude" && e.name != *c) {
            continue;
        }
        let rows = match &e.kind {
            Kind::Cli(c) if c == "claude" => claude_rows(claude),
            Kind::Cli(c) if c == "opencode" => opencode_rows(),
            Kind::Cli(c) if c == "codex" => codex_rows(&e.name),
            Kind::Cli(_) => vec![row(&e.name, "", "default", "its own setting")],
            Kind::Acp(_) => acp_rows(&e.name),
            Kind::Api(p) => api_rows(&e.name, p, ok.is_some()),
            Kind::Broken(why) => vec![row("native", &e.name, "error", why)],
        };
        let title = if v.iter().any(|(t, _)| *t == e.name) {
            format!("{} acp", e.name)
        } else {
            e.name
        };
        v.push((title, rows));
    }
    v
}

fn claude_rows(claude: &[(String, String)]) -> Vec<(String, String, String)> {
    if claude.is_empty() {
        crate::MID_ALL[..5]
            .iter()
            .map(|(id, nm)| row("claude", id, nm, id))
            .collect()
    } else {
        claude
            .iter()
            .map(|(id, nm)| row("claude", id, nm, id))
            .collect()
    }
}

/// Codex's models under the engine `name`, "default" first.
fn codex_rows(name: &str) -> Vec<(String, String, String)> {
    fetch("codex", super::codex::models);
    let mut rows = vec![row(name, "", "default", "its own setting")];
    rows.extend(listed("codex").iter().map(|m| row(name, m, m, "")));
    rows
}

/// The default of ACP agent `name`, and the models it offered in a session of this run.
fn acp_rows(name: &str) -> Vec<(String, String, String)> {
    let engine = format!("acp:{name}");
    let mut rows = vec![row(&engine, "", "default", "over ACP")];
    rows.extend(listed(&engine).iter().map(|m| row(&engine, m, m, "")));
    rows
}

fn opencode_rows() -> Vec<(String, String, String)> {
    fetch("opencode", || {
        let o = match std::process::Command::new(crate::sys::bin("opencode"))
            .arg("models")
            .stdin(std::process::Stdio::null())
            .output()
        {
            Ok(o) => o,
            Err(e) => return Err(format!("opencode models: {e}")),
        };
        Ok(sorted(
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| l.contains('/') && !l.contains(' '))
                .map(String::from)
                .collect(),
        ))
    });
    let mut rows = vec![row("opencode", "", "default", "its own setting")];
    rows.extend(listed("opencode").iter().map(|m| row("opencode", m, m, "")));
    rows
}

/// The rows of provider `p`; its list is only fetched once its key is `known`.
fn api_rows(name: &str, p: &prov::Prov, known: bool) -> Vec<(String, String, String)> {
    let q = p.clone();
    let tab = name.to_string();
    if known {
        fetch(name, move || list(&q).map(sorted));
    }
    let mut ms = listed(&tab);
    if !p.model.is_empty() {
        ms.retain(|m| *m != p.model);
        ms.insert(0, p.model.clone());
    }
    ms.iter()
        .map(|m| {
            let note = if *m == p.model { "default" } else { "" };
            row("native", &format!("{name}/{m}"), m, note)
        })
        .collect()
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

    #[test]
    fn an_unreadable_file_shows_its_error_in_its_own_tab() {
        use super::super::reg::{Eng, Kind};
        let why = "engines/x cannot be read: no permission";
        let broken = |n: &str| Eng {
            name: n.into(),
            kind: Kind::Broken(why.into()),
        };
        let v = tabs_of(vec![broken("anthropic"), broken("mine")], &[]);
        let error = |n: &str| ("error".to_string(), why.to_string(), format!("native\t{n}"));
        assert_eq!(
            v,
            [
                ("anthropic".to_string(), vec![error("anthropic")]),
                ("mine".to_string(), vec![error("mine")]),
            ]
        );
    }

    #[test]
    fn the_codex_tab_has_default_first_and_keeps_the_order_of_codex() {
        LISTS
            .lock()
            .unwrap()
            .insert("codex".into(), vec!["gpt-9".into(), "gpt-1".into()]);
        ASKED
            .lock()
            .unwrap()
            .get_or_insert_with(HashSet::new)
            .insert("codex".into());
        let v = codex_rows("mine");
        let v: Vec<(&str, &str)> = v.iter().map(|r| (&*r.0, &*r.2)).collect();
        assert_eq!(
            v,
            [
                ("default", "mine\t"),
                ("gpt-9", "mine\tgpt-9"),
                ("gpt-1", "mine\tgpt-1")
            ]
        );
    }

    #[test]
    fn an_acp_tab_lists_the_models_the_agent_offered() {
        let row = |m: &str, label: &str, note: &str| {
            (label.into(), note.into(), format!("acp:offered\t{m}"))
        };
        assert_eq!(acp_rows("offered"), [row("", "default", "over ACP")]);
        offer("acp:offered", &["m1".to_string()]);
        offer("acp:offered", &[]);
        assert_eq!(
            acp_rows("offered"),
            [row("", "default", "over ACP"), row("m1", "m1", "")]
        );
    }

    #[test]
    fn an_api_tab_starts_with_its_default_model() {
        let p = super::super::native::prov::builtin("deepseek").unwrap();
        let ms = ["a", "deepseek-chat", "z"].map(String::from);
        LISTS
            .lock()
            .unwrap()
            .insert("first-test".into(), ms.to_vec());
        let v = api_rows("first-test", &p, /* known = */ false);
        let v: Vec<(&str, &str)> = v.iter().map(|r| (&*r.0, &*r.1)).collect();
        assert_eq!(v, [("deepseek-chat", "default"), ("a", ""), ("z", "")]);
    }
}
