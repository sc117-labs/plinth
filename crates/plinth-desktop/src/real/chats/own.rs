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

/// Which executor answers this conversation's turns. Ordinary chat is the default and is unchanged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatMode {
    #[default]
    Chat,
    Pi,
}

impl ChatMode {
    fn is_chat(mode: &ChatMode) -> bool {
        *mode == ChatMode::Chat
    }
}

/// How much Pi's file and command tools may do in a conversation. `ask` asks before every write, edit or command;
/// `read_only` keeps only `read` and `ls`; `full` runs write/edit/commands without a confirmation dialog (the host still
/// snapshots originals, rejects UNC/device paths and replaced folders, and keeps timeout/process-tree cleanup). Web search
/// is separate: when the conversation's tools switch enables it and a search service is saved, `ask` and `read_only`
/// confirm every search (with a remembered grant option) and `full` runs it without asking. This is a confirmation gate,
/// not a sandbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PiPermission {
    #[default]
    Ask,
    ReadOnly,
    Full,
}

impl PiPermission {
    fn is_ask(p: &PiPermission) -> bool {
        *p == PiPermission::Ask
    }

    /// The built-in Pi tools this conversation may call. The master tools switch stays on top of this.
    pub fn tool_names(self, tools_enabled: bool) -> Vec<&'static str> {
        if !tools_enabled {
            return Vec::new();
        }
        match self {
            PiPermission::ReadOnly => vec!["read", "ls"],
            PiPermission::Ask | PiPermission::Full => vec!["read", "ls", "write", "edit", super::pi::shell::tool_name()],
        }
    }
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
    /// Added after the first schema. Older versions read settings field by field and ignore what they do not know.
    #[serde(skip_serializing_if = "ChatMode::is_chat")]
    pub mode: ChatMode,
    /// The folder a Pi turn runs in. Kept here so no new table is needed; only a path, never a secret.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Whether this conversation's Pi mode may use its file tools. Absent means on (the default).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pi_tools: Option<bool>,
    /// Read-only, ask every time, or full access. Absent means ask (the default).
    #[serde(skip_serializing_if = "PiPermission::is_ask")]
    pub pi_permission: PiPermission,
}

impl Own {
    /// Which executor this conversation asks for. Anything an older/newer version wrote that cannot be read is ordinary chat.
    pub fn mode(&self) -> ChatMode {
        self.mode
    }

    /// The workspace chosen for the conversation, if any.
    pub fn workspace(&self) -> Option<&str> {
        self.workspace.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }

    /// Whether Pi may use its file tools in this conversation; absent means enabled.
    pub fn pi_tools_enabled(&self) -> bool {
        self.pi_tools.unwrap_or(true)
    }

    /// How much Pi may do; absent means ask every time.
    pub fn pi_permission(&self) -> PiPermission {
        self.pi_permission
    }

    /// What the store has. It can be from an import or a newer version, so a field that cannot be read is left out: it must not keep the
    /// conversation from being used.
    pub fn read(settings: &Value) -> Own {
        let params = settings.get("params").filter(|p| p.is_object()).map(Params::read);
        Own {
            system_prompt: field(settings, "system_prompt").and_then(written),
            params,
            assistant: field(settings, "assistant"),
            mode: field(settings, "mode").unwrap_or_default(),
            workspace: field(settings, "workspace").filter(|w: &String| !w.trim().is_empty()),
            pi_tools: field(settings, "pi_tools"),
            pi_permission: field(settings, "pi_permission").unwrap_or_default(),
        }
    }

    /// As the store keeps it. From here on the conversation has parameters of its own, also when none is filled in.
    pub fn json(self) -> Value {
        json!(Own {
            system_prompt: self.system_prompt.and_then(written),
            params: Some(self.params.unwrap_or_default()),
            assistant: self.assistant,
            mode: self.mode,
            workspace: self.workspace.filter(|w| !w.trim().is_empty()),
            pi_tools: self.pi_tools,
            pi_permission: self.pi_permission,
        })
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
