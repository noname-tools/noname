//! What the provider's model list says about a model: its context window and the effort levels it
//! takes. A list is read once per model; what it does not tell stays unknown.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use super::{api, http, prov};

/// How long the model list may take, so a turn never waits long for it.
const PATIENCE: Duration = Duration::from_secs(5);

/// What is known about one model.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Facts {
    /// Tokens the context window holds.
    pub(crate) window: Option<u64>,
    /// The effort levels the model takes; empty when it takes none, `None` when not known.
    pub(crate) efforts: Option<Vec<String>>,
}

/// The facts found so far, by provider address and model.
pub(crate) type Cache = Arc<Mutex<HashMap<(String, String), Facts>>>;

/// The facts `cache` holds for `model` of `p`, with the window of its engine file first.
pub(crate) fn known(cache: &Cache, p: &prov::Prov, model: &str) -> Facts {
    let mut f = cache
        .lock()
        .ok()
        .and_then(|c| c.get(&(p.url.clone(), model.to_string())).cloned())
        .unwrap_or_default();
    if let Ok(Some(w)) = p.context {
        f.window = Some(w);
    }
    f
}

/// Like [`known`], after asking `p` for its model list when `cache` has nothing about `model`.
pub(crate) fn of(cache: &Cache, p: &prov::Prov, key: &str, model: &str) -> Facts {
    let at = (p.url.clone(), model.to_string());
    if cache.lock().is_ok_and(|c| !c.contains_key(&at)) {
        let page = match p.api {
            prov::Api::Anthropic => "/models?limit=1000",
            prov::Api::Openai => "/models",
        };
        let url = format!("{}{page}", p.url);
        let found = match http::get_within(&url, &api::headers(p.api, key), PATIENCE) {
            Ok(body) => Some(match serde_json::from_str::<Value>(&body) {
                Ok(list) => parse(&list, model),
                Err(e) => {
                    crate::report(format!("the model list of {} is unreadable: {e}", p.name));
                    Facts::default()
                }
            }),
            // a provider without a model list will not have one later either; one that was not
            // reached is asked again
            Err(e) => e.starts_with("HTTP ").then(Facts::default),
        };
        if let Some(found) = found
            && let Ok(mut c) = cache.lock()
        {
            c.insert(at, found);
        }
    }
    known(cache, p, model)
}

/// The facts about `model` in the model list `list`.
fn parse(list: &Value, model: &str) -> Facts {
    let found = list["data"]
        .as_array()
        .or(list["models"].as_array())
        .into_iter()
        .flatten()
        .find(|m| {
            let id = m["id"].as_str().or(m["name"].as_str()).unwrap_or("");
            id == model || id.strip_prefix("models/") == Some(model)
        });
    let Some(m) = found else {
        return Facts::default();
    };
    let window = [
        "context_length",
        "context_window",
        "max_context_length",
        "max_input_tokens",
        "max_model_len",
    ]
    .iter()
    .find_map(|k| m[*k].as_u64().filter(|w| *w > 0));
    Facts {
        window,
        efforts: efforts(m),
    }
}

fn efforts(m: &Value) -> Option<Vec<String>> {
    let c = &m["capabilities"]["effort"];
    if let Some(any) = c["supported"].as_bool() {
        return Some(
            crate::EFF
                .iter()
                .filter(|l| any && c[**l]["supported"] == true)
                .map(|l| l.to_string())
                .collect(),
        );
    }
    let takes = m["supported_parameters"].as_array()?;
    let any = takes
        .iter()
        .any(|p| p == "reasoning" || p == "reasoning_effort");
    (!any).then(Vec::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_window_comes_from_whichever_field_the_provider_uses() {
        for field in [
            "context_length",
            "context_window",
            "max_context_length",
            "max_input_tokens",
            "max_model_len",
        ] {
            let list = json!({"data": [{"id": "other"}, {"id": "m", field: 8000}]});
            assert_eq!(parse(&list, "m").window, Some(8000), "{field}");
        }
        let gemini = json!({"data": [{"id": "models/m", "context_length": 5}]});
        assert_eq!(parse(&gemini, "m").window, Some(5));
    }

    #[test]
    fn a_model_without_a_window_or_not_listed_stays_unknown() {
        let list = json!({"data": [{"id": "m", "context_length": 0}]});
        assert_eq!(parse(&list, "m"), Facts::default());
        assert_eq!(parse(&list, "n"), Facts::default());
        assert_eq!(parse(&json!({"error": "no"}), "m"), Facts::default());
    }

    #[test]
    fn anthropic_says_which_effort_levels_a_model_takes() {
        let yes = json!({"supported": true});
        let no = json!({"supported": false});
        let list = json!({"data": [
            {"id": "some", "capabilities": {"effort": {"supported": true, "low": yes, "medium": yes,
                "high": yes, "xhigh": null, "max": yes}}},
            {"id": "none", "capabilities": {"effort": {"supported": false, "low": no}}},
        ]});
        assert_eq!(
            parse(&list, "some").efforts,
            Some(vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "max".into()
            ])
        );
        assert_eq!(parse(&list, "none").efforts, Some(vec![]));
    }

    #[test]
    fn a_parameter_list_without_reasoning_means_no_effort() {
        let list = json!({"data": [
            {"id": "plain", "supported_parameters": ["tools", "temperature"]},
            {"id": "thinks", "supported_parameters": ["reasoning", "tools"]},
            {"id": "silent"},
        ]});
        assert_eq!(parse(&list, "plain").efforts, Some(vec![]));
        assert_eq!(parse(&list, "thinks").efforts, None);
        assert_eq!(parse(&list, "silent").efforts, None);
    }

    #[test]
    fn the_engine_file_wins_over_the_model_list() {
        let (port, _got) = http::serve_models(
            r#"{"data":[{"id":"m","context_length":1000}]}"#.into(),
            vec![("".into(), false)],
        );
        let src = format!("url = http://127.0.0.1:{port}/v1");
        let cache = Cache::default();
        let p = prov::parse("mine", &src, None);
        assert_eq!(of(&cache, &p, "", "m").window, Some(1000));
        let p = prov::parse("mine", &format!("{src}\ncontext = 500"), None);
        assert_eq!(of(&cache, &p, "", "m").window, Some(500));
    }

    #[test]
    fn a_provider_that_is_not_reached_is_asked_again() {
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
            l.local_addr().expect("the port").port()
        };
        let p = prov::parse("off", &format!("url = http://127.0.0.1:{port}/v1"), None);
        let cache = Cache::default();
        assert_eq!(of(&cache, &p, "", "m"), Facts::default());
        assert!(cache.lock().expect("cache").is_empty());
    }
}
