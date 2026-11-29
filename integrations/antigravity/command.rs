//! Antigravity CLI's command line (`agy`, checked with 1.5.19).
use super::*;

pub(super) const COMMAND: AgentCommand = AgentCommand {
    label: "antigravity",
    programs: &["agy"],
    prompt: PromptBy::Flag("--prompt-interactive"),
    takes_prompt: &["-p", "--print", "--prompt", "-i", "--prompt-interactive"],
    headless: None,
    unattended: "--dangerously-skip-permissions",
    arguments: &[
        switch(
            "--dangerously-skip-permissions",
            "Approve every tool without asking",
        ),
        option("--mode", "mode", "How it asks before it acts").values(&[
            "auto",
            "accept-edits",
            "plan",
        ]),
        option("--model", "model", "The model"),
        option("--effort", "level", "How hard it thinks")
            .values(&["low", "medium", "high", "xhigh", "max"]),
        option("--agent", "name", "Run as this agent"),
        option("--add-dir", "folder", "Another folder it may work in").again(),
        option("--project", "project", "Run in this project"),
        switch("--sandbox", "Restrict what its commands may touch"),
        option("--settings", "settings", "Settings for this session only"),
    ],
};
