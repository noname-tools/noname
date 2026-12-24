//! Model providers as flat files: built-in ones for the common APIs, and
//! `<config>/providers/<name>` files with `key = value` lines that add or override them.

use std::collections::BTreeMap;

/// The wire format a provider speaks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Api {
    /// OpenAI chat completions, which most providers and local servers offer.
    Openai,
    /// Anthropic's messages API.
    Anthropic,
}

/// Where and how to reach one provider.
#[derive(Clone, Debug)]
pub(crate) struct Prov {
    pub(crate) name: String,
    /// Base URL; `/chat/completions`, `/messages` or `/models` is appended.
    pub(crate) url: String,
    /// Where the API key comes from: `env:VAR`, `cmd:COMMAND`, `file:PATH`, or empty for none.
    pub(crate) key: String,
    pub(crate) api: Api,
    /// Model used when only the provider is named.
    pub(crate) model: String,
}

const BUILTIN: [(&str, &str, &str, Api, &str); 9] = [
    (
        "ollama",
        "http://localhost:11434/v1",
        "",
        Api::Openai,
        "qwen3",
    ),
    ("lmstudio", "http://localhost:1234/v1", "", Api::Openai, ""),
    (
        "openrouter",
        "https://openrouter.ai/api/v1",
        "env:OPENROUTER_API_KEY",
        Api::Openai,
        "openrouter/auto",
    ),
    (
        "openai",
        "https://api.openai.com/v1",
        "env:OPENAI_API_KEY",
        Api::Openai,
        "gpt-5",
    ),
    (
        "anthropic",
        "https://api.anthropic.com/v1",
        "env:ANTHROPIC_API_KEY",
        Api::Anthropic,
        "claude-sonnet-5-5",
    ),
    (
        "gemini",
        "https://generativelanguage.googleapis.com/v1beta/openai",
        "env:GEMINI_API_KEY",
        Api::Openai,
        "gemini-2.5-pro",
    ),
    (
        "groq",
        "https://api.groq.com/openai/v1",
        "env:GROQ_API_KEY",
        Api::Openai,
        "",
    ),
    (
        "deepseek",
        "https://api.deepseek.com/v1",
        "env:DEEPSEEK_API_KEY",
        Api::Openai,
        "deepseek-chat",
    ),
    (
        "mistral",
        "https://api.mistral.ai/v1",
        "env:MISTRAL_API_KEY",
        Api::Openai,
        "mistral-large-latest",
    ),
];

/// Folder with the user's provider files.
pub(crate) fn dir() -> String {
    crate::sys::cfgfile("providers")
}

/// `key = value` lines of a flat file; `#` starts a comment line or, after a space, a note behind the value; keys are lowercase.
pub(crate) fn kv(src: &str) -> BTreeMap<String, String> {
    src.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_lowercase(), crate::strip_note(v).to_string()))
        .collect()
}

/// Provider `name` from file text `src`, on top of the built-in one of that name if any.
pub(crate) fn parse(name: &str, src: &str, base: Option<Prov>) -> Prov {
    let m = kv(src);
    let mut p = base.unwrap_or(Prov {
        name: name.to_string(),
        url: String::new(),
        key: String::new(),
        api: Api::Openai,
        model: String::new(),
    });
    if let Some(u) = m.get("url") {
        p.url = u.trim_end_matches('/').to_string();
    }
    if let Some(k) = m.get("key") {
        p.key = k.clone();
    }
    if let Some(a) = m.get("api") {
        p.api = if a == "anthropic" {
            Api::Anthropic
        } else {
            Api::Openai
        };
    }
    if let Some(x) = m.get("model") {
        p.model = x.clone();
    }
    p
}

/// The provider of that name noname ships with.
pub(crate) fn builtin(name: &str) -> Option<Prov> {
    BUILTIN
        .iter()
        .find(|b| b.0 == name)
        .map(|&(n, u, k, a, m)| Prov {
            name: n.into(),
            url: u.into(),
            key: k.into(),
            api: a,
            model: m.into(),
        })
}

/// Provider `name`: the user's file wins over the built-in one, which it extends. Engine files
/// come first, the older `providers/` folder still counts.
pub(crate) fn get(name: &str) -> Option<Prov> {
    // tests talk to a server of their own, on a port they get to know at run time
    #[cfg(test)]
    if let Some(port) = name.strip_prefix("test-port-") {
        let src = format!("url = http://127.0.0.1:{port}/v1");
        return Some(parse(name, &src, None));
    }
    for d in [crate::engine::reg::dir(), dir()] {
        // a letter that is not UTF-8 is replaced: the built-in provider must not take the file's place
        if let Ok(b) = std::fs::read(std::path::Path::new(&d).join(name)) {
            return Some(parse(name, &String::from_utf8_lossy(&b), builtin(name)));
        }
    }
    builtin(name)
}

/// Every provider name, built-in, from the engine files that describe an API and from the older
/// `providers/` folder, sorted.
pub(crate) fn names() -> Vec<String> {
    names_in(&crate::engine::reg::dir(), &dir())
}

/// Like [`names`], from the folders `engines` and `old`.
pub(crate) fn names_in(engines: &str, old: &str) -> Vec<String> {
    let files = |d: &str| -> Vec<(String, std::path::PathBuf)> {
        std::fs::read_dir(d)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((e.file_name().to_str()?.to_string(), e.path())))
            .filter(|(n, _)| !n.starts_with('.'))
            .collect()
    };
    let api = |(n, p): &(String, std::path::PathBuf)| {
        // read like `get` reads it, a letter that is not UTF-8 replaced
        std::fs::read(p).is_ok_and(|b| {
            matches!(
                crate::engine::reg::parse(n, &String::from_utf8_lossy(&b)),
                Some(crate::engine::reg::Kind::Api(_))
            )
        })
    };
    let mut v: Vec<String> = BUILTIN.iter().map(|b| b.0.to_string()).collect();
    v.extend(files(engines).into_iter().filter(api).map(|(n, _)| n));
    v.extend(files(old).into_iter().map(|(n, _)| n));
    v.sort();
    v.dedup();
    v
}

/// `provider/model` -> (provider, model); a model id may hold more slashes
/// (`openrouter/anthropic/claude`). A bare name is a provider with its default model.
pub(crate) fn split(spec: &str) -> (Prov, String) {
    let (p, m) = spec.split_once('/').unwrap_or((spec, ""));
    // lint-allow(result-to-default): an unknown provider keeps its name and an empty URL, which the turn reports
    let prov = get(p).unwrap_or_else(|| Prov {
        name: p.to_string(),
        url: String::new(),
        key: String::new(),
        api: Api::Openai,
        model: String::new(),
    });
    let m = if m.is_empty() {
        prov.model.clone()
    } else {
        m.to_string()
    };
    (prov, m)
}

/// What is known about a `cmd:` key: whether the command last gave one, when it ended, and
/// whether it runs now.
#[derive(Clone, Copy, Default)]
struct Probe {
    ok: Option<bool>,
    at: Option<std::time::Instant>,
    runs: bool,
}

static PROBES: std::sync::Mutex<BTreeMap<String, Probe>> = std::sync::Mutex::new(BTreeMap::new());

/// How long the answer of a key command counts before it is asked again.
const FRESH: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether `p` has its key, for the model picker. A key command may take long or ask for a
/// password, so it runs in the background and `done` is called after it; until its first
/// answer the result is `None`.
pub(crate) fn ready(p: &Prov, done: impl FnOnce() + Send + 'static) -> Option<bool> {
    if !p.key.trim().starts_with("cmd:") {
        return Some(key(p).is_ok());
    }
    let mut m = PROBES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let x = m.entry(p.key.clone()).or_default();
    if !x.runs && x.at.is_none_or(|t| t.elapsed() >= FRESH) {
        x.runs = true;
        let p = p.clone();
        std::thread::spawn(move || {
            let ok = key(&p).is_ok();
            PROBES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    p.key,
                    Probe {
                        ok: Some(ok),
                        at: Some(std::time::Instant::now()),
                        runs: false,
                    },
                );
            done();
        });
    }
    x.ok
}

/// The API key of `p`, read from where its `key` points.
///
/// # Errors
///
/// Returns a message for the chat when the key source is set but empty or unreadable.
pub(crate) fn key(p: &Prov) -> Result<String, String> {
    let k = p.key.trim();
    let got = if let Some(v) = k.strip_prefix("env:") {
        std::env::var(v).map_err(|_| format!("{}: set {v} for the API key", p.name))?
    } else if let Some(c) = k.strip_prefix("cmd:") {
        let o = super::tools::shell(c)
            // lint-allow(flattened-error): a fixed message with no source, and this function answers in chat text
            .map_err(|e| format!("{}: key command failed: {e}", p.name))?
            .output()
            .map_err(|e| format!("{}: key command failed: {}", p.name, crate::sys::why(&e)))?;
        if !o.status.success() {
            let er = String::from_utf8_lossy(&o.stderr);
            let why = er.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("");
            return Err(format!(
                "{}: key command failed ({}) {}",
                p.name,
                o.status,
                why.trim()
            ));
        }
        String::from_utf8_lossy(&o.stdout).into_owned()
    } else if let Some(f) = k.strip_prefix("file:") {
        std::fs::read_to_string(f)
            .map_err(|e| format!("{}: key file {f}: {}", p.name, crate::sys::why(&e)))?
    } else {
        k.to_string()
    };
    // the key is the first line: `pass show` and key files may put notes under it, and a line
    // break inside a header would break the request
    let got = got
        .trim()
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_string();
    if got.is_empty() && !k.is_empty() {
        return Err(format!("{}: the API key is empty", p.name));
    }
    Ok(got)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_command_is_asked_in_the_background() {
        let ask = |c: &str| {
            let p = Prov {
                name: "x".into(),
                url: "http://localhost".into(),
                key: format!("cmd:{c}"),
                api: Api::Openai,
                model: String::new(),
            };
            let (tx, rx) = std::sync::mpsc::channel();
            assert_eq!(ready(&p, move || tx.send(()).unwrap()), None);
            rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap();
            ready(&p, || {})
        };
        assert_eq!(ask("echo secret"), Some(true));
        assert_eq!(ask("exit 3"), Some(false));
    }

    #[test]
    fn a_note_after_a_value_is_ignored() {
        let m = kv("model = gpt-x # the fast one\nurl = https://a.example/v1#frag");
        assert_eq!(m["model"], "gpt-x");
        assert_eq!(m["url"], "https://a.example/v1#frag");
    }

    #[test]
    fn a_file_extends_the_builtin_provider() {
        let p = parse(
            "ollama",
            "# mine\nurl = http://box:11434/v1/\nmodel = llama4\n",
            builtin("ollama"),
        );
        assert_eq!(p.url, "http://box:11434/v1");
        assert_eq!(p.model, "llama4");
        assert_eq!(p.api, Api::Openai);
        let q = parse(
            "corp",
            "url = https://x/v1\napi = anthropic\nkey = env:CORP",
            None,
        );
        assert_eq!((q.api, q.key.as_str()), (Api::Anthropic, "env:CORP"));
    }

    #[test]
    fn engine_files_with_a_url_are_providers_too() {
        let d = crate::scratch::Scratch::new("provnames");
        let (e, o) = (d.join("engines"), d.join("providers"));
        for (f, t) in [
            (e.join("corp"), "url = https://x.test/v1"),
            (e.join("mine"), "acp = my-agent --acp"),
            (e.join("groq"), "model = m"),
            (o.join("old"), "url = https://y.test/v1"),
        ] {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        }
        let v = names_in(&e.to_string_lossy(), &o.to_string_lossy());
        let has = |n: &str| v.iter().filter(|x| *x == n).count();
        assert_eq!(
            (has("corp"), has("old"), has("groq"), has("mine")),
            (1, 1, 1, 0)
        );
    }

    #[test]
    fn an_engine_file_with_a_letter_that_is_not_utf8_is_a_provider_too() {
        let d = crate::scratch::Scratch::new("provlatin");
        let e = d.join("engines");
        std::fs::create_dir_all(&e).unwrap();
        std::fs::write(e.join("corp"), b"# caf\xe9\nurl = https://x.test/v1").unwrap();
        let v = names_in(&e.to_string_lossy(), &d.join("none").to_string_lossy());
        assert!(v.iter().any(|n| n == "corp"), "{v:?}");
    }

    #[test]
    fn model_ids_keep_their_slashes() {
        let (p, m) = split("openrouter/anthropic/claude-x");
        assert_eq!(
            (p.name.as_str(), m.as_str()),
            ("openrouter", "anthropic/claude-x")
        );
        let (p, m) = split("deepseek");
        assert_eq!((p.name.as_str(), m.as_str()), ("deepseek", "deepseek-chat"));
    }

    #[test]
    fn a_provider_file_with_a_letter_that_is_not_utf8_still_counts() {
        // a dot file, so no list of engines takes it up while the other tests run
        let d = crate::engine::reg::dir();
        std::fs::create_dir_all(&d).unwrap();
        let f = std::path::Path::new(&d).join(".latin1");
        std::fs::write(&f, b"# caf\xe9\nurl = http://127.0.0.1:9/v1\n").unwrap();
        let p = get(".latin1");
        std::fs::remove_file(&f).unwrap();
        assert_eq!(p.map(|p| p.url).as_deref(), Some("http://127.0.0.1:9/v1"));
    }

    #[test]
    fn keys_come_from_their_source() {
        let mut p = builtin("ollama").unwrap();
        assert_eq!(key(&p).unwrap(), "");
        p.key = "env:NONAME_TEST_SURELY_UNSET".into();
        assert!(key(&p).unwrap_err().contains("NONAME_TEST_SURELY_UNSET"));
        p.key = "literal".into();
        assert_eq!(key(&p).unwrap(), "literal");
    }

    #[test]
    fn only_the_first_line_of_a_key_file_is_the_key() {
        // as `pass show` prints it: the secret first, then notes that are not part of it
        let d = crate::scratch::Scratch::new("keylines");
        let f = d.join("key");
        std::fs::write(&f, "\n  sk-1  \nlogin: me\nurl: x\n").unwrap();
        let mut p = builtin("ollama").unwrap();
        p.key = format!("file:{}", f.display());
        assert_eq!(key(&p).unwrap(), "sk-1");
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_key_command_is_an_error() {
        let mut p = builtin("ollama").unwrap();
        p.key = "cmd:echo k".into();
        assert_eq!(key(&p).unwrap(), "k");
        p.key = "cmd:echo partial; echo locked >&2; exit 3".into();
        let e = key(&p).unwrap_err();
        assert!(
            e.contains("key command failed") && e.contains("locked"),
            "{e}"
        );
    }
}
