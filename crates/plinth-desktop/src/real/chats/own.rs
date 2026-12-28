//! What a conversation sets for itself: its system prompt and the parameters of its requests, in the `settings` of its row.

use super::super::state::App;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::num::NonZeroU32;

/// Goes between the system prompt and the notes when a request has both.
pub(super) const NOTES: &str = "Summary of the earlier part of this conversation:";

/// Only what the user has filled in is here, and only that is sent: the engine or the service has its own defaults, and it says itself
/// when it does not take a value.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Params {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<NonZeroU32>,
    /// Not for a cloud service: the services have no common field for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_k: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_p: Option<f64>,
}

/// A field of a file or a row that may be from an import or a newer version: `None` when it cannot be read.
fn field<T: DeserializeOwned>(v: &Value, name: &str) -> Option<T> {
    serde_json::from_value(v.get(name)?.clone()).ok()
}

impl Params {
    /// What can be read of them. The rest is left out.
    pub fn read(v: &Value) -> Params {
        Params {
            max_tokens: field(v, "max_tokens"),
            thinking: field(v, "thinking"),
            temperature: field(v, "temperature"),
            top_p: field(v, "top_p"),
            top_k: field(v, "top_k"),
            min_p: field(v, "min_p"),
        }
    }

    /// The parameters that have the same name everywhere.
    pub fn put(&self, body: &mut Value) {
        let mut own = json!(self);
        let own = own.as_object_mut().expect("a struct is an object");
        own.remove("thinking");
        body.as_object_mut().expect("a request is an object").append(own);
    }
}

/// The assistant a conversation began with. Only to show: what it had was copied.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assistant {
    id: String,
    name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Own {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// `None` only for a conversation from before there were parameters of its own. It goes on with the longest answer and the thinking of
    /// the settings, which held for every conversation then: thinking that was switched off stays off.
    pub params: Option<Params>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assistant: Option<Assistant>,
}

impl Own {
    /// What the store has. It can be from an import or a newer version, so a field that cannot be read is left out: it must not keep the
    /// conversation from being used.
    pub fn read(settings: &Value) -> Own {
        let params = settings.get("params").filter(|p| p.is_object()).map(Params::read);
        Own { system_prompt: field(settings, "system_prompt").and_then(written), params, assistant: field(settings, "assistant") }
    }

    /// As the store keeps it. From here on the conversation has parameters of its own, also when none is filled in.
    pub fn json(self) -> Value {
        json!(Own { system_prompt: self.system_prompt.and_then(written), params: Some(self.params.unwrap_or_default()), assistant: self.assistant })
    }

    /// The parameters of a request that is sent now.
    pub fn params(&self, app: &App) -> Params {
        let settings = app.settings();
        let mut params = self.params.clone().unwrap_or_else(|| Params {
            max_tokens: settings.chat.max_tokens.and_then(NonZeroU32::new),
            thinking: settings.chat.thinking,
            ..Params::default()
        });
        // That switch is about other programs. The gateway leaving it out would not be enough: Strata and PolyStrata get it
        // when they start, for every request that does not say.
        if settings.api.thinking_off_by_default {
            params.thinking.get_or_insert(true);
        }
        params
    }

    /// The one system message of a request. Two would not do: some templates take only one, and some engines make a message of the user
    /// out of the second. The prompt comes first, so an engine that keeps what it has read keeps it when the notes change.
    pub fn system(&self, notes: Option<&str>) -> Option<String> {
        match (self.system_prompt.as_deref(), notes) {
            (Some(prompt), Some(notes)) => Some(format!("{prompt}\n\n{NOTES}\n{notes}")),
            (one, other) => one.or(other).map(Into::into),
        }
    }
}

/// A prompt of nothing but white space is none.
fn written(prompt: String) -> Option<String> {
    (!prompt.trim().is_empty()).then_some(prompt)
}
