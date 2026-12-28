//! The model names offered on this machine. Read only public model metadata
//! from the agents' caches, never their credentials or provider settings.
use super::{BTreeMap, Serialize, SessionState, SessionView};
use serde_json::Value;
use session_core::model::SessionModel;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

const MAX_MODELS: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Options {
    options: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    current: Option<String>,
}

impl Options {
    pub(super) fn for_session(agent: &str, view: &SessionView) -> Option<Self> {
        if !matches!(agent, "codex" | "claude-code" | "opencode") {
            return None;
        }
        let current = view
            .terminal
            .as_ref()
            .and_then(|terminal| terminal.agent_model.as_ref())
            .filter(|name| allowed(agent, name))
            .cloned();
        Some(Self {
            current,
            options: Vec::new(),
        })
    }
}

fn allowed(agent: &str, name: &str) -> bool {
    SessionModel::valid_name(agent, name) && crate::cloud::chat_text(name).as_deref() == Some(name)
}

fn cache(agent: &str) -> Option<Value> {
    let (env, default, file) = match agent {
        "codex" => ("CODEX_HOME", ".codex", "models_cache.json"),
        "opencode" => ("XDG_STATE_HOME", ".local/state", "opencode/model.json"),
        _ => return None,
    };
    let home = std::env::var_os(env)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(default)))?;
    let handle = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(home.join(file))
        .ok()?;
    let meta = handle.metadata().ok()?;
    const LIMIT: u64 = 4 * 1024 * 1024;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut data = Vec::new();
    handle.take(LIMIT).read_to_end(&mut data).ok()?;
    serde_json::from_slice(&data).ok()
}

fn names(agent: &str, cache: &Value) -> Vec<String> {
    let mut names = Vec::new();
    let mut add = |name: &str| {
        if names.len() < MAX_MODELS
            && allowed(agent, name)
            && !names.iter().any(|other| other == name)
        {
            names.push(name.to_owned());
        }
    };
    match agent {
        "claude-code" => {
            for alias in ["opus", "sonnet", "haiku", "fable"] {
                add(alias);
            }
        }
        "codex" => {
            for row in cache["models"].as_array().into_iter().flatten() {
                if row["visibility"] == "list" {
                    if let Some(name) = row["slug"].as_str() {
                        add(name);
                    }
                }
            }
        }
        "opencode" => {
            for key in ["favorite", "recent"] {
                for row in cache[key].as_array().into_iter().flatten() {
                    if let Some(name) = row["modelID"].as_str() {
                        add(name);
                    }
                }
            }
        }
        _ => {}
    }
    names
}

pub(super) fn fill(list: &mut [SessionState]) {
    let mut catalogs = BTreeMap::new();
    for session in list {
        if let (Some(agent), Some(models)) = (session.agent, session.models.as_mut()) {
            models.options = catalogs
                .entry(agent)
                .or_insert_with(|| names(agent, &cache(agent).unwrap_or_default()))
                .clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_listed_model_identifiers_and_unique_favorites_leave_the_machine() {
        let codex = json!({"models":[
            {"slug":"gpt-5","visibility":"list","instructions":"not a model"},
            {"slug":"demo","visibility":"hide"},
            {"slug":"bad\ncommand","visibility":"list"},
            {"slug":"gpt-5","visibility":"list"}
        ]});
        assert_eq!(names("codex", &codex), ["gpt-5"]);
        let open = json!({"favorite":[{"modelID":"abc","providerID":"not a model"}],
            "recent":[{"modelID":"abc"},{"modelID":"xyz"}]});
        assert_eq!(names("opencode", &open), ["abc", "xyz"]);
        assert!(names("other", &codex).is_empty());
    }
}
