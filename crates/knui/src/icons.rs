//! The icons. Where they come from: `icons/LICENSES.md`.

use rune::{Color, Icon};

use crate::look::Look;

macro_rules! icons {
    ($($name:ident $file:literal)*) => {
        $(pub(crate) static $name: Icon = Icon::svg($file, include_str!(concat!("../icons/", $file, ".svg")));)*
    };
}

icons! {
    ACTIVITY "activity"
    BACK "back"
    BOT "bot"
    BOT_OFF "bot-off"
    CARGO "cargo"
    CHANGES "changes"
    CHECK "check"
    CHEVRON_DOWN "chevron-down"
    CHEVRON_RIGHT "chevron-right"
    CLAUDE "claude"
    CODEX "codex"
    COPY "copy"
    CROSS "cross"
    DASHED "dashed"
    DOCKER "docker"
    FORWARD "forward"
    GAUGE "gauge"
    GEMINI "gemini"
    GIT "git"
    GIT_BRANCH "git-branch"
    GLOBE "globe"
    ISSUE "issue"
    MERGE "merge"
    MOON "moon"
    NODE "node"
    NVIM "nvim"
    OPENCODE "opencode"
    PALETTE "palette"
    PANEL_LEFT "panel-left"
    PANEL_RIGHT "panel-right"
    PI "pi"
    PLUS "plus"
    PULL_CLOSED "pull-closed"
    PULL_DRAFT "pull-draft"
    PULL "pull"
    PYTHON "python"
    RELOAD "reload"
    SETTINGS "settings"
    SHIELD "shield"
    SHIELD_OFF "shield-off"
    SPLIT_DOWN "split-down"
    SPLIT_RIGHT "split-right"
    SQUARE_PEN "square-pen"
    SUN "sun"
    TERMINAL "terminal"
    VIM "vim"
    X "x"
}

/// The icon of a program, by its name, in its own colour if it has one.
pub(crate) fn of_program(look: &Look, name: &str) -> (&'static Icon, Option<Color>) {
    let icon = match name {
        "claude" | "claude-code" => return (&CLAUDE, Some(look.claude)),
        "codex" => return (&CODEX, Some(look.accent)),
        "opencode" => &OPENCODE,
        "pi" => &PI,
        "gemini" => &GEMINI,
        "nvim" => &NVIM,
        "vi" | "vim" | "vim.basic" => &VIM,
        "git" | "lazygit" | "tig" | "gh" => &GIT,
        "node" | "npm" | "pnpm" | "yarn" => &NODE,
        "python" | "python3" | "uv" => &PYTHON,
        "cargo" | "rustc" => &CARGO,
        "docker" => &DOCKER,
        "htop" | "btop" | "top" => &ACTIVITY,
        "ssh" => &GLOBE,
        _ => &TERMINAL,
    };
    (icon, None)
}
