//! What an ACP agent lets the client set for a session: model, mode and effort, as config options
//! or in the older `models` and `modes` fields, and the requests that change them.

use serde_json::{Value, json};

use super::sv;

/// A setting of a session.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Set {
    Model,
    Mode,
    Effort,
}

const SETS: [Set; 3] = [Set::Model, Set::Mode, Set::Effort];

impl Set {
    fn category(self) -> &'static str {
        match self {
            Set::Model => "model",
            Set::Mode => "mode",
            Set::Effort => "thought_level",
        }
    }
}

#[derive(Clone, Debug)]
enum Via {
    Config(String),
    SetModel,
    SetMode,
}

#[derive(Clone, Debug)]
struct Offered {
    via: Via,
    current: String,
    values: Vec<String>,
}

/// The settings the agent offers, and the ones noname wants for the next message.
#[derive(Default)]
pub(crate) struct Choices {
    offered: [Option<Offered>; 3],
    home: [Option<String>; 3],
    chosen: [Option<String>; 3],
    once: [Option<String>; 3],
    /// The mode to use when the session is in plan mode and nothing asks for that.
    pub(crate) unplanned: Option<&'static str>,
}

fn option(o: &Value) -> Offered {
    let values = o["options"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|v| {
            v["options"]
                .as_array()
                .map_or(std::slice::from_ref(v), Vec::as_slice)
        })
        .map(|v| sv(v, "value"))
        .filter(|v| !v.is_empty())
        .collect();
    Offered {
        via: Via::Config(sv(o, "id")),
        current: sv(o, "currentValue"),
        values,
    }
}

fn older(r: &Value, field: &str, current: &str, list: &str, id: &str, via: Via) -> Option<Offered> {
    let o = r.get(field)?.as_object()?;
    Some(Offered {
        via,
        current: o
            .get(current)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        values: o
            .get(list)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|v| sv(v, id))
            .filter(|v| !v.is_empty())
            .collect(),
    })
}

impl Choices {
    fn read(&mut self, r: &Value) {
        let config = r["configOptions"].as_array();
        for set in SETS {
            let found = config.and_then(|a| {
                a.iter()
                    .find(|o| o["category"] == set.category())
                    .or_else(|| a.iter().find(|o| o["id"] == set.category()))
                    .map(option)
            });
            let found = found.or_else(|| match set {
                Set::Model => older(
                    r,
                    "models",
                    "currentModelId",
                    "availableModels",
                    "modelId",
                    Via::SetModel,
                ),
                Set::Mode => older(
                    r,
                    "modes",
                    "currentModeId",
                    "availableModes",
                    "id",
                    Via::SetMode,
                ),
                Set::Effort => None,
            });
            if found.is_some() {
                self.offered[set as usize] = found;
            }
        }
    }

    /// Takes the answer of `session/new` or `session/load`.
    pub(crate) fn opened(&mut self, r: &Value) {
        self.offered = Default::default();
        self.read(r);
        self.home = SETS.map(|s| self.current(s).map(String::from));
    }

    /// Takes the answer to the request [`Choices::next`] made.
    pub(crate) fn changed(&mut self, set: Set, value: &str, r: &Value) {
        if let Some(o) = &mut self.offered[set as usize] {
            o.current = value.to_string();
        }
        self.read(r);
    }

    /// The value the session runs with.
    pub(crate) fn current(&self, set: Set) -> Option<&str> {
        self.offered[set as usize]
            .as_ref()
            .map(|o| o.current.as_str())
            .filter(|c| !c.is_empty())
    }

    /// The models the agent offers, empty while it has not said or offers none.
    pub(crate) fn models(&self) -> &[String] {
        self.offered[Set::Model as usize]
            .as_ref()
            .map_or(&[], |o| &o.values)
    }

    /// Keeps `value` for this and every later session.
    pub(crate) fn choose(&mut self, set: Set, value: &str) {
        self.chosen[set as usize] = Some(value.to_string());
    }

    /// The value picked with [`Choices::choose`].
    pub(crate) fn chosen(&self, set: Set) -> Option<&str> {
        self.chosen[set as usize].as_deref()
    }

    /// Uses `value` for the next message only, or nothing special with `None`.
    pub(crate) fn once(&mut self, set: Set, value: Option<&str>) {
        self.once[set as usize] = value.map(String::from);
    }

    /// The next request that has to be answered before the message goes out, as the setting, the
    /// value, the method and its parameters. A mode or effort the agent does not offer is left out.
    pub(crate) fn next(&self, sid: &str) -> Option<(Set, String, &'static str, Value)> {
        SETS.into_iter().find_map(|set| {
            let o = self.offered[set as usize].as_ref()?;
            let k = set as usize;
            let unplanned = self
                .unplanned
                .filter(|_| set == Set::Mode && o.current == "plan")
                .map(String::from);
            let want = self.once[k]
                .clone()
                .or_else(|| self.chosen[k].clone())
                .or(unplanned)
                .or_else(|| self.home[k].clone())
                .filter(|w| !w.is_empty() && *w != o.current)?;
            if set != Set::Model && !o.values.contains(&want) {
                return None;
            }
            let (method, params) = match &o.via {
                Via::Config(id) => (
                    "session/set_config_option",
                    json!({"sessionId": sid, "configId": id, "value": want}),
                ),
                Via::SetModel => (
                    "session/set_model",
                    json!({"sessionId": sid, "modelId": want}),
                ),
                Via::SetMode => (
                    "session/set_mode",
                    json!({"sessionId": sid, "modeId": want}),
                ),
            };
            Some((set, want, method, params))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(model: &str, mode: &str) -> Value {
        json!({"configOptions": [
            {"id": "model", "category": "model", "currentValue": model,
             "options": [{"value": "a/x"}, {"group": "g", "options": [{"value": "a/y"}]}]},
            {"id": "mode", "category": "mode", "currentValue": mode,
             "options": [{"value": "build"}, {"value": "plan"}]},
        ]})
    }

    fn step(c: &mut Choices) -> Option<(&'static str, Value)> {
        let (set, value, method, params) = c.next("s")?;
        c.changed(set, &value, &Value::Null);
        Some((method, params))
    }

    #[test]
    fn what_is_wanted_is_set_one_request_after_another() {
        let mut c = Choices::default();
        c.opened(&config("a/x", "build"));
        assert_eq!(c.models(), ["a/x", "a/y"]);
        assert!(c.next("s").is_none());
        c.choose(Set::Model, "a/y");
        c.once(Set::Mode, Some("plan"));
        let model = json!({"sessionId": "s", "configId": "model", "value": "a/y"});
        assert_eq!(step(&mut c), Some(("session/set_config_option", model)));
        assert_eq!(step(&mut c).unwrap().1["value"], "plan");
        assert!(step(&mut c).is_none());
        c.once(Set::Mode, None);
        assert_eq!(step(&mut c).unwrap().1["value"], "build");
    }

    #[test]
    fn a_value_for_one_message_is_taken_back_and_a_chosen_one_stays() {
        let mut c = Choices::default();
        c.opened(&config("a/x", "build"));
        c.once(Set::Model, Some("a/y"));
        assert_eq!(step(&mut c).unwrap().1["value"], "a/y");
        c.once(Set::Model, None);
        assert_eq!(step(&mut c).unwrap().1["value"], "a/x");
        c.choose(Set::Model, "other/model");
        assert_eq!(step(&mut c).unwrap().1["value"], "other/model");
        c.opened(&config("a/x", "build"));
        assert_eq!(step(&mut c).unwrap().1["value"], "other/model");
    }

    #[test]
    fn a_session_left_in_plan_mode_goes_back_only_where_asked() {
        let mut c = Choices::default();
        c.opened(&config("a/x", "plan"));
        assert!(c.next("s").is_none());
        c.unplanned = Some("build");
        assert_eq!(step(&mut c).unwrap().1["value"], "build");
    }

    #[test]
    fn modes_and_efforts_that_are_not_offered_are_left_out() {
        let mut c = Choices::default();
        c.opened(&config("a/x", "build"));
        c.once(Set::Mode, Some("review"));
        c.choose(Set::Effort, "high");
        assert!(c.next("s").is_none());
    }

    #[test]
    fn the_older_fields_use_their_own_methods() {
        let mut c = Choices::default();
        c.opened(&json!({
            "models": {"currentModelId": "m1", "availableModels": [{"modelId": "m1"}, {"modelId": "m2"}]},
            "modes": {"currentModeId": "build", "availableModes": [{"id": "build"}, {"id": "plan"}]},
        }));
        assert_eq!(c.models(), ["m1", "m2"]);
        c.choose(Set::Model, "m2");
        c.once(Set::Mode, Some("plan"));
        let model = json!({"sessionId": "s", "modelId": "m2"});
        assert_eq!(step(&mut c), Some(("session/set_model", model)));
        let mode = json!({"sessionId": "s", "modeId": "plan"});
        assert_eq!(step(&mut c), Some(("session/set_mode", mode)));
    }
}
