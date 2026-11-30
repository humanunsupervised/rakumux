//! The footer's links: `Upgrade plan` (rakumux.com's plan page, where a
//! Free account goes Pro) and `GitHub` (the repository, to star it). A
//! terminal can't open a browser for us (over SSH there's none), so each
//! opens a dialog with its URL, which `c` copies over OSC 52.

use super::types::AppMode;
use super::App;

/// Where a Free account goes Pro.
pub const UPGRADE_URL: &str = "https://rakumux.com/plan";
/// Rakumux's repository, to star it.
pub const GITHUB_URL: &str = "https://github.com/humanunsupervised/rakumux";

/// Which link the dialog shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkDialog {
    /// Upgrade to Pro, with what Pro adds.
    Upgrade,
    /// Star Rakumux on GitHub.
    GitHub,
}

impl LinkDialog {
    /// The dialog's title.
    pub fn title(self) -> &'static str {
        match self {
            LinkDialog::Upgrade => "Upgrade to Pro",
            LinkDialog::GitHub => "Rakumux on GitHub",
        }
    }

    /// The URL it shows.
    pub fn url(self) -> &'static str {
        match self {
            LinkDialog::Upgrade => UPGRADE_URL,
            LinkDialog::GitHub => GITHUB_URL,
        }
    }

    /// What it says above the URL: Pro's additions, or why to star it.
    pub fn points(self) -> &'static [&'static str] {
        match self {
            LinkDialog::Upgrade => &[
                "90 days of chat history, not just 7",
                "Voice: 30 hours a month",
                "Every agent's prompts, reasoning and fixes, months later",
                "Support independent, open-source development",
            ],
            LinkDialog::GitHub => &["Star Rakumux, report a bug or read the source."],
        }
    }
}

impl App {
    /// Open the link dialog for `link`.
    pub fn open_link(&mut self, link: LinkDialog) {
        self.mode = AppMode::Link(link);
    }

    /// `c` in the link dialog: its URL on the clipboard of the terminal
    /// this window runs in (OSC 52, also over SSH where the terminal
    /// allows it).
    pub fn copy_link(&mut self) {
        use base64::Engine;
        let AppMode::Link(link) = self.mode else {
            return;
        };
        let data = base64::engine::general_purpose::STANDARD.encode(link.url());
        self.write_clipboard("c", &data);
        self.set_status(format!("Copied {}", link.url()));
    }
}
