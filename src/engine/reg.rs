//! Every engine `/model` can offer, built-in ones and those the user adds as flat files in
//! `<config>/engines/<name>`. A file holds `key = value` lines and either names a CLI noname
//! drives (`cli = codex`), an agent that speaks ACP (`acp = my-agent --acp`) or an HTTP API
//! (`url = ...`). Keys noname does not know are ignored, so a file keeps working when noname
//! learns new ones. A file named like a built-in engine extends it.

use super::native::prov;

/// What noname starts for an engine.
#[derive(Clone, Debug)]
pub(crate) enum Kind {
    /// One of the CLIs noname drives itself.
    Cli(String),
    /// An agent that speaks ACP, started with this command line.
    Acp(String),
    /// An HTTP API, which the native engine talks to.
    Api(prov::Prov),
    /// An API or an added engine whose file cannot be read, with the message that says why.
    Broken(String),
}

/// One engine, by the name its `/model` tab carries.
#[derive(Clone, Debug)]
pub(crate) struct Eng {
    pub(crate) name: String,
    pub(crate) kind: Kind,
}

/// The CLIs noname drives itself, in the order their tabs come.
pub(crate) const CLIS: [&str; 4] = ["claude", "codex", "opencode", "agy"];

/// The ACP agents noname knows, as (name, command line).
pub(crate) const ACPS: [(&str, &str); 10] = [
    ("copilot", "copilot --acp"),
    ("gemini", "gemini --acp"),
    ("qwen", "qwen --acp"),
    ("goose", "goose acp"),
    ("cline", "cline --acp"),
    ("junie", "junie --acp true"),
    ("auggie", "auggie --acp"),
    ("devin", "devin acp"),
    ("vibe", "vibe-acp"),
    ("opencode", "opencode acp"),
];

/// Folder with the user's engine files.
pub(crate) fn dir() -> String {
    crate::sys::cfgfile("engines")
}

/// The built-in engine of that name.
pub(crate) fn builtin(name: &str) -> Option<Kind> {
    if let Some(c) = CLIS.iter().find(|c| **c == name) {
        return Some(Kind::Cli((*c).to_string()));
    }
    if let Some(p) = prov::builtin(name) {
        return Some(Kind::Api(p));
    }
    ACPS.iter()
        .find(|(n, _)| *n == name)
        .map(|(_, c)| Kind::Acp((*c).to_string()))
}

fn unreadable(name: &str, why: String) -> Kind {
    match builtin(name) {
        Some(k @ (Kind::Cli(_) | Kind::Acp(_))) => k,
        _ => Kind::Broken(why),
    }
}

/// The engine a file describes, on top of the built-in one of that name if any.
pub(crate) fn parse(name: &str, src: &str) -> Option<Kind> {
    let m = prov::kv(src);
    if let Some(c) = m.get("cli").filter(|c| CLIS.contains(&c.as_str())) {
        return Some(Kind::Cli(c.clone()));
    }
    if let Some(c) = m.get("acp").filter(|c| !c.is_empty()) {
        return Some(Kind::Acp(c.clone()));
    }
    if m.contains_key("url") {
        return Some(Kind::Api(prov::parse(name, src, prov::builtin(name))));
    }
    match builtin(name)? {
        Kind::Api(_) => Some(Kind::Api(prov::parse(name, src, prov::builtin(name)))),
        k => Some(k),
    }
}

/// The API engine of that name, the file extending the built-in one. An `acp` line in the file
/// is for the ACP agent of that name and leaves the API alone.
fn api_of(name: &str, src: Option<&str>) -> Option<Kind> {
    match (src, prov::builtin(name)) {
        (Some(src), b @ Some(_)) => Some(Kind::Api(prov::parse(name, src, b))),
        (Some(src), None) => parse(name, src).filter(|k| matches!(k, Kind::Api(_))),
        (None, b) => b.map(Kind::Api),
    }
}

/// The engine a name stands for in a start or a switch: `claude` for a file with `cli = claude`,
/// the name itself otherwise. Claude is not built through `by_name`, so the callers need this.
pub(crate) fn canon(name: &str) -> String {
    match get(name).map(|e| e.kind) {
        Some(Kind::Cli(c)) if c == "claude" => c,
        _ => name.to_string(),
    }
}

/// The text of every engine file in `d` that can be read, as (name, text), sorted by name.
fn files(d: &str) -> Vec<(String, String)> {
    let mut v = vec![];
    let Ok(rd) = std::fs::read_dir(d) else {
        return v;
    };
    for e in rd.flatten() {
        let Some(n) = e.file_name().to_str().map(String::from) else {
            continue;
        };
        if n.starts_with('.') {
            continue;
        }
        // a letter that is not UTF-8 is replaced, as the native engine reads the file
        if let Ok(Some(t)) = prov::read_file(d, &n) {
            v.push((n, t));
        }
    }
    v.sort();
    v
}

/// The engine `name`, the user's file winning over the built-in one it extends.
pub(crate) fn get(name: &str) -> Option<Eng> {
    get_in(&dir(), &prov::dir(), name)
}

/// Like [`get`], from the folders `engines` and `old`, the older one that only holds APIs.
fn get_in(engines: &str, old: &str, name: &str) -> Option<Eng> {
    let kind = match prov::read_file(engines, name) {
        Ok(Some(src)) => parse(name, &src)?,
        Ok(None) => match prov::read_file(old, name) {
            Ok(Some(src)) => api_of(name, Some(&src)).or_else(|| builtin(name))?,
            Ok(None) => builtin(name)?,
            Err(why) => unreadable(name, why),
        },
        Err(why) => unreadable(name, why),
    };
    Some(Eng {
        name: name.to_string(),
        kind,
    })
}

fn tag(k: &Kind) -> u8 {
    match k {
        Kind::Cli(_) => 0,
        Kind::Api(_) => 1,
        Kind::Acp(_) => 2,
        Kind::Broken(_) => 3,
    }
}

/// Every engine there is: the CLIs first, then the HTTP APIs and the ACP agents by name. One
/// name can be both an API and an ACP agent, as `gemini` is, and then it is two engines.
pub(crate) fn all() -> Vec<Eng> {
    all_in(&dir(), &prov::dir())
}

fn all_in(engines: &str, old: &str) -> Vec<Eng> {
    let fs = files(engines);
    let mut v: Vec<Eng> = vec![];
    let mut add = |name: String, kind: Option<Kind>| {
        if let Some(kind) = kind
            && !v
                .iter()
                .any(|e| e.name == name && tag(&e.kind) == tag(&kind))
        {
            v.push(Eng { name, kind });
        }
    };
    let text = |v: &[(String, String)], n: &str| v.iter().find(|f| f.0 == n).map(|f| f.1.clone());
    let file = |n: &str| text(&fs, n);
    for c in CLIS {
        add(
            c.to_string(),
            match file(c) {
                Some(src) => parse(c, &src),
                None => builtin(c),
            },
        );
    }
    for n in prov::names_in(engines, old) {
        let src = prov::read_file(engines, &n).and_then(|s| match s {
            Some(s) => Ok(Some(s)),
            None => prov::read_file(old, &n),
        });
        let k = match src {
            Ok(src) => api_of(&n, src.as_deref()),
            Err(why) => Some(unreadable(&n, why)),
        };
        add(n, k);
    }
    for (n, c) in ACPS {
        add(
            n.to_string(),
            Some(Kind::Acp(acp_cmd(n).unwrap_or(c.into()))),
        );
    }
    for (n, src) in &fs {
        add(n.clone(), parse(n, src));
    }
    v
}

/// The command line an ACP agent of that name starts with, the user's file winning.
pub(crate) fn acp_cmd(name: &str) -> Option<String> {
    if let Some(src) = file_text(name)
        && let Some(c) = prov::kv(&src).get("acp").filter(|c| !c.is_empty())
    {
        return Some(c.clone());
    }
    ACPS.iter()
        .find(|(n, _)| *n == name)
        .map(|(_, c)| (*c).to_string())
}

/// `args` with the `model` of the engine file `name` added, unless a model is already asked for.
pub(crate) fn with_model(src: Option<&str>, mut args: Vec<String>) -> Vec<String> {
    if args.iter().any(|a| a == "-m" || a == "--model") {
        return args;
    }
    if let Some(m) = src
        .map(prov::kv)
        .and_then(|m| m.get("model").cloned())
        .filter(|m| !m.is_empty())
    {
        args.extend(["-m".to_string(), m]);
    }
    args
}

/// The text of the engine file `name`, if there is one. A file that cannot be read is reported.
pub(crate) fn file_text(name: &str) -> Option<String> {
    prov::read_file(&dir(), name).unwrap_or_else(|why| {
        crate::report(why);
        None
    })
}

/// Whether the engine can run here: its CLI is installed, or its API has a URL and a key.
/// `None` while a key command still runs; `done` is called when it has ended. A file that cannot
/// be read counts as yes, so that its error is listed.
pub(crate) fn avail(k: &Kind, done: impl FnOnce() + Send + 'static) -> Option<bool> {
    Some(match k {
        Kind::Cli(c) => crate::sys::which(c).is_some(),
        Kind::Acp(c) => c
            .split_whitespace()
            .next()
            .is_some_and(|b| crate::sys::which(b).is_some()),
        Kind::Api(p) if p.url.is_empty() => false,
        Kind::Api(p) => return prov::ready(p, done),
        Kind::Broken(_) => true,
    })
}

/// The engine and model `/noname` starts with, as the picker's `ENGINE\tMODEL` key, or `None`
/// while none is saved and noname starts Claude.
pub(crate) fn default_pick() -> Option<String> {
    let t = crate::readopt(crate::sys::cfgfile("model"))?;
    let (e, m) = t
        .trim()
        .split_once(char::is_whitespace)
        .unwrap_or((t.trim(), ""));
    (!e.is_empty()).then(|| format!("{e}\t{}", m.trim()))
}

/// Saves the engine and model to start with, `None` to go back to Claude.
pub(crate) fn set_default_pick(key: Option<&str>) {
    let f = crate::sys::cfgfile("model");
    match key {
        None => crate::rmfile(&f),
        Some(k) => {
            let (e, m) = k.split_once('\t').unwrap_or((k, ""));
            crate::wcfg(&f, format!("{e} {m}").trim());
        }
    }
}

/// How a picker key reads in the settings menu.
pub(crate) fn pick_label(key: &str) -> String {
    let (e, m) = key.split_once('\t').unwrap_or((key, ""));
    let e = e
        .strip_prefix("acp:")
        .map_or(e.to_string(), |n| format!("{n} over acp"));
    if m.is_empty() {
        e
    } else {
        format!("{e}  ·  {m}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acp_of(name: &str, src: &str) -> Option<String> {
        match parse(name, src) {
            Some(Kind::Acp(c)) => Some(c),
            _ => None,
        }
    }

    fn cli_of(name: &str, src: &str) -> Option<String> {
        match parse(name, src) {
            Some(Kind::Cli(c)) => Some(c),
            _ => None,
        }
    }

    #[test]
    fn a_pick_reads_as_engine_and_model() {
        assert_eq!(pick_label("claude\thaiku"), "claude  ·  haiku");
        assert_eq!(pick_label("codex\t"), "codex");
        assert_eq!(pick_label("acp:gemini\t"), "gemini over acp");
    }

    #[test]
    fn an_acp_line_makes_an_acp_engine() {
        assert_eq!(
            acp_of("mine", "acp = my-agent --acp\n").as_deref(),
            Some("my-agent --acp")
        );
    }

    #[test]
    fn a_url_makes_an_api_engine() {
        let Some(Kind::Api(p)) = parse("mine", "url = https://x.test/v1/\nmodel = m1\n") else {
            panic!("no api engine");
        };
        assert_eq!(
            (p.url.as_str(), p.model.as_str()),
            ("https://x.test/v1", "m1")
        );
    }

    #[test]
    fn a_cli_line_points_at_a_built_in_driver() {
        assert_eq!(cli_of("mine", "cli = codex\n").as_deref(), Some("codex"));
        assert!(parse("mine", "cli = nope\n").is_none());
    }

    #[test]
    fn keys_noname_does_not_know_are_ignored() {
        assert_eq!(
            acp_of("mine", "# hi\nacp = a --acp\nfuture = 1\n").as_deref(),
            Some("a --acp")
        );
    }

    #[test]
    fn a_file_named_like_a_built_in_engine_extends_it() {
        let Some(Kind::Api(p)) = parse("ollama", "model = llama9\n") else {
            panic!("no api engine");
        };
        assert_eq!(p.model, "llama9");
        assert!(p.url.contains("11434"));
        assert_eq!(cli_of("codex", "model = x\n").as_deref(), Some("codex"));
    }

    #[test]
    fn a_cli_file_adds_its_model_unless_one_is_asked_for() {
        let a = with_model(Some("model = x\n"), vec![]);
        assert_eq!(a, ["-m", "x"]);
        let a = with_model(Some("model = x\n"), vec!["--model".into(), "y".into()]);
        assert_eq!(a, ["--model", "y"]);
        assert!(with_model(Some("# nothing\n"), vec![]).is_empty());
        assert!(with_model(None, vec![]).is_empty());
    }

    #[test]
    fn an_acp_line_in_a_built_in_api_file_keeps_the_api_tab() {
        let Some(Kind::Api(p)) = api_of("gemini", Some("acp = my-gemini --acp\nmodel = m\n"))
        else {
            panic!("the api tab is gone");
        };
        assert_eq!(p.model, "m");
        assert!(api_of("mine", Some("acp = a --acp\n")).is_none());
    }

    #[test]
    fn an_api_in_the_older_folder_is_an_engine_too() {
        let s = crate::scratch::Scratch::new("reg-old");
        for (f, t) in [
            ("old/corp", "url = https://corp.test/v1\n"),
            ("old/groq", "model = m9\n"),
            ("old/both", "url = https://old.test/v1\n"),
            ("new/both", "url = https://new.test/v1\n"),
            ("old/codex", "model = m\n"),
        ] {
            let p = s.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        let d = |n: &str| s.join(n).to_string_lossy().into_owned();
        let (new, old) = (d("new"), d("old"));
        let v = all_in(&new, &old);
        for (n, url, model) in [
            ("corp", "corp.test", ""),
            ("groq", "groq.com", "m9"),
            ("both", "new.test", ""),
        ] {
            let tabs: Vec<Kind> = v
                .iter()
                .filter(|e| e.name == n)
                .map(|e| e.kind.clone())
                .collect();
            let by_name = get_in(&new, &old, n).unwrap().kind;
            for k in [&tabs[..], &[by_name]] {
                assert!(
                    matches!(k, [Kind::Api(p)] if p.url.contains(url) && p.model == model),
                    "{n}: {k:?}"
                );
            }
        }
        assert!(matches!(
            get_in(&new, &old, "codex").unwrap().kind,
            Kind::Cli(_)
        ));
    }

    #[test]
    fn an_engine_file_with_a_letter_that_is_not_utf8_is_listed_and_found() {
        let s = crate::scratch::Scratch::new("reg-latin1");
        std::fs::create_dir_all(s.join("new")).unwrap();
        std::fs::write(
            s.join("new/corp"),
            b"# caf\xe9\nurl = https://corp.test/v1\n",
        )
        .unwrap();
        let d = |n: &str| s.join(n).to_string_lossy().into_owned();
        let (new, old) = (d("new"), d("old"));
        assert!(all_in(&new, &old).iter().any(|e| e.name == "corp"));
        assert!(
            matches!(get_in(&new, &old, "corp").map(|e| e.kind), Some(Kind::Api(p)) if p.url.contains("corp.test"))
        );
    }

    #[test]
    fn an_unreadable_file_never_stands_for_the_older_file_or_the_built_in_api() {
        let s = crate::scratch::Scratch::new("reg-unreadable");
        for d in ["new/anthropic", "old/openai", "new/codex"] {
            std::fs::create_dir_all(s.join(d)).unwrap();
        }
        std::fs::write(s.join("old/anthropic"), "url = https://old.test/v1\n").unwrap();
        std::fs::write(s.join("new/good"), "url = https://good.test/v1\n").unwrap();
        let d = |n: &str| s.join(n).to_string_lossy().into_owned();
        let (new, old) = (d("new"), d("old"));
        let v = all_in(&new, &old);
        for name in ["anthropic", "openai"] {
            let listed: Vec<Kind> = v
                .iter()
                .filter(|e| e.name == name)
                .map(|e| e.kind.clone())
                .collect();
            let by_name = get_in(&new, &old, name).map(|e| e.kind);
            assert_eq!(listed.len(), 1, "{name}: {listed:?}");
            for k in listed.into_iter().chain(by_name) {
                assert!(!matches!(k, Kind::Api(_)), "{name}: {k:?}");
            }
        }
        for name in ["good", "groq", "claude", "codex", "copilot"] {
            assert!(v.iter().any(|e| e.name == name), "{name} is gone");
        }
    }

    #[test]
    fn a_claude_alias_is_claude() {
        assert!(matches!(parse("mine", "cli = claude\n"), Some(Kind::Cli(c)) if c == "claude"));
        assert_eq!(canon("codex"), "codex");
        assert_eq!(canon("claude"), "claude");
    }

    #[test]
    fn an_empty_file_of_an_unknown_name_is_no_engine() {
        assert!(parse("mine", "\n").is_none());
    }

    #[test]
    fn every_built_in_engine_shows_up_once() {
        let v = all();
        let names: Vec<&str> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names[..4], CLIS);
        for (n, _) in ACPS {
            assert!(
                v.iter()
                    .any(|e| e.name == n && matches!(e.kind, Kind::Acp(_))),
                "{n}"
            );
        }
        assert!(matches!(
            v.iter().find(|e| e.name == "opencode").map(|e| &e.kind),
            Some(Kind::Cli(_))
        ));
        assert!(
            v.iter()
                .any(|e| e.name == "opencode" && matches!(e.kind, Kind::Acp(_)))
        );
    }
}
