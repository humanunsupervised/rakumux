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
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<Reasoning>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Reasoning {
    options: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    by_model: BTreeMap<String, Vec<String>>,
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
            reasoning: Some(Reasoning {
                options: Vec::new(),
                by_model: BTreeMap::new(),
                current: view
                    .terminal
                    .as_ref()
                    .and_then(|terminal| terminal.agent_reasoning.as_ref())
                    .filter(|value| SessionModel::levels(agent).contains(&value.as_str()))
                    .cloned(),
            }),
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

/// Only surface known levels. Model caches also contain prompts and provider
/// metadata which are not model choices and must stay on the machine.
fn levels(agent: &str, current: Option<&str>, data: &Value) -> Vec<String> {
    let supported = SessionModel::levels(agent);
    if agent == "codex" {
        if let Some(rows) = data["models"]
            .as_array()
            .and_then(|rows| {
                rows.iter().find(|row| {
                    row["visibility"] == "list"
                        && row["slug"]
                            .as_str()
                            .is_some_and(|slug| Some(slug) == current)
                })
            })
            .and_then(|row| row["supported_reasoning_levels"].as_array())
        {
            return supported
                .iter()
                .copied()
                .filter(|level| {
                    rows.iter()
                        .any(|row| row["effort"].as_str() == Some(*level))
                })
                .map(String::from)
                .collect();
        }
        return ["low", "medium", "high", "xhigh"]
            .into_iter()
            .map(String::from)
            .collect();
    }
    if agent == "opencode" {
        return ["default", "low", "medium", "high", "xhigh", "max"]
            .into_iter()
            .map(String::from)
            .collect();
    }
    supported.iter().copied().map(String::from).collect()
}

pub(super) fn fill(list: &mut [SessionState], reasoning: bool) {
    let mut catalogs = BTreeMap::new();
    for session in list {
        if let (Some(agent), Some(models)) = (session.agent, session.models.as_mut()) {
            let (options, by_model) = catalogs.entry(agent).or_insert_with(|| {
                let data = cache(agent).unwrap_or_default();
                let options = names(agent, &data);
                // A different Codex model can offer different levels. Send
                // only the listed models and their public effort names.
                let mut by_model = BTreeMap::new();
                if reasoning && agent == "codex" {
                    for name in &options {
                        by_model.insert(name.clone(), levels(agent, Some(name), &data));
                    }
                }
                (options, by_model)
            });
            models.options.clone_from(options);
            if !reasoning {
                models.reasoning = None;
            } else if let Some(picker) = &mut models.reasoning {
                picker.options = models
                    .current
                    .as_ref()
                    .and_then(|name| by_model.get(name))
                    .cloned()
                    .unwrap_or_else(|| levels(agent, None, &Value::Null));
                picker.by_model.clone_from(by_model);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reasoning_choices_follow_the_selected_model() {
        let cache = json!({"models": [{"visibility":"list", "slug":"gpt-5",
            "supported_reasoning_levels":[{"effort":"low"}, {"effort":"private"},
            {"effort":"low"}, {"effort":"xhigh"}]}]});
        assert_eq!(levels("codex", Some("gpt-5"), &cache), ["low", "xhigh"]);
        assert_eq!(
            levels("codex", None, &cache),
            ["low", "medium", "high", "xhigh"]
        );
        assert!(levels("claude-code", None, &cache).contains(&"max".to_string()));
    }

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
