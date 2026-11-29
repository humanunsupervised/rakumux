//! What Antigravity CLI sets in the processes it starts (its tools' shells,
//! its hooks, its MCP servers): the conversation and step a tool runs for,
//! its own server's address and token, and its data folder. A session
//! started from one of them (`rakumux new` in its shell, `rakumux-mcp`
//! starting `rakumux-api`, which starts the daemon) must not inherit them.
pub(super) const VARIABLES: &[&str] = &[
    "ANTIGRAVITY_AGENT",
    "ANTIGRAVITY_AGENTAPI_EXE",
    "ANTIGRAVITY_APP_DATA_DIR",
    "ANTIGRAVITY_CONVERSATION_ID",
    "ANTIGRAVITY_CSRF_TOKEN",
    "ANTIGRAVITY_LS_ADDRESS",
    "ANTIGRAVITY_LS_VERSION",
    "ANTIGRAVITY_PROJECT_ID",
    "ANTIGRAVITY_SOURCE_METADATA",
    "ANTIGRAVITY_TRAJECTORY_ID",
];

#[cfg(test)]
mod tests {
    #[test]
    fn its_tools_markers_stay_out_of_new_sessions() {
        for name in super::VARIABLES {
            assert!(super::super::inherited_marker(name), "{name}");
        }
        for name in ["GEMINI_API_KEY", "ANTIGRAVITY", "TERM"] {
            assert!(!super::super::inherited_marker(name), "{name}");
        }
    }
}
