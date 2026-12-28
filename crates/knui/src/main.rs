//! The app: `knui [<folder> or <address>]...`.

mod ads;
mod boxes;
mod branches;
mod changes;
mod engine;
mod git;
mod github;
mod icons;
mod keyboard;
mod lines;
mod look;
mod menu;
mod notices;
mod page;
mod panel;
mod programs;
mod reader;
mod removal;
mod settings;
mod shell;
mod sidebar;
mod terminal;
mod themes;
mod under;
mod view;
mod web;
mod worktree;

use std::fs::{DirBuilder, File, TryLockError};
use std::os::unix::fs::DirBuilderExt;
use std::sync::Arc;
use std::{env, fs};

use anyhow::{Context, anyhow, bail, ensure};
use knui_wire::{Key, Keys, Shortcut};
use rune::{App, AppSpec, ColorScheme, Ime, KeyEvent, KeyboardDispatch, Titlebar, Tx, Waker};
use url::Url;

use settings::Settings;
use shell::{Ask, State};
use web::Web;

/// What programs in terminals need to reach this login's display, sound and keys.
const SESSION: [&str; 5] = [
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "SSH_AUTH_SOCK",
];

fn shortcut(event: &KeyEvent) -> Option<Shortcut> {
    let key = match event.key {
        rune::Key::Command(letter) => Key::Char(letter.to_ascii_uppercase()),
        rune::Key::PageUp => Key::PageUp,
        rune::Key::PageDown => Key::PageDown,
        _ => return None,
    };
    let rune::Mods {
        ctrl, shift, alt, ..
    } = event.mods;
    Shortcut::from_keys(Keys {
        ctrl,
        shift,
        alt,
        key,
    })
}

fn on_key(s: &mut State, event: &KeyEvent, tx: &mut Tx) -> bool {
    if s.panel.changes.key(event, tx) {
        return true;
    }
    let shortcut = shortcut(event);
    if let Some(shortcut) = shortcut
        && (shortcut.repeats() || !tx.key_repeat())
    {
        s.run(shortcut, tx);
    }
    shortcut.is_some()
}

fn on_ime(s: &mut State, event: &Ime, tx: &mut Tx) -> bool {
    // As any key does: the next Ctrl+C is for the terminal.
    if matches!(event, Ime::Preedit(text, ..) | Ime::Commit(text) if !text.is_empty()) {
        tx.clear_text_selection();
    }
    s.terminals.compose(event)
}

/// What an argument asks for.
fn ask(argument: String) -> anyhow::Result<Ask> {
    if argument.contains("://") {
        // As Chromium writes it, to find it again among the open pages.
        let url = Url::parse(&argument).with_context(|| format!("can't open {argument}"))?;
        return Ok(Ask::Page(url.into()));
    }
    let folder = fs::canonicalize(&argument).with_context(|| format!("can't open {argument}"))?;
    ensure!(folder.is_dir(), "{argument} is not a folder");
    let folder = folder.into_os_string().into_string();
    let folder = folder.map_err(|_| anyhow!("the name of {argument} is not text"))?;
    Ok(Ask::Folder(folder))
}

fn main() -> anyhow::Result<()> {
    let asked: Vec<Ask> = env::args().skip(1).map(ask).collect::<Result<_, _>>()?;
    ensure!(
        env::var_os("DISPLAY").is_some(),
        "Knui needs an X11 display, such as XWayland"
    );
    let session = SESSION
        .iter()
        .filter_map(|name| Some((name.to_string(), env::var(name).ok()?)))
        .collect();
    for wayland in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"] {
        // Chromium can only put a page in another program's window on X11, so that is what Rune must use.
        // SAFETY: no other thread has started.
        unsafe { env::remove_var(wayland) };
    }

    let downloads = dirs::download_dir()
        .or_else(|| Some(env::home_dir()?.join("Downloads")))
        .context("no home folder")?;
    let folders = rune::dirs::AppDirs::new("knui").context("no home folder")?;
    let profile = folders.data().join("web");
    let adblock = folders.data().join("adblock");
    // Private: it holds the logins, encrypted with a key that isn't secret.
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&profile)?;
    // Two apps would save their layouts over each other. The lock ends with this process.
    let lock = File::create(folders.data().join("app.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => bail!("Knui is open already"),
        Err(TryLockError::Error(error)) => return Err(error).context("can't lock the data folder"),
    }

    let settings = Settings::read(&folders.config().join("config.toml"));
    let scheme = if settings.look().light {
        ColorScheme::Light
    } else {
        ColorScheme::Dark
    };

    // Built beside this program.
    let server = env::current_exe()?.with_file_name("knui-server");
    let spec = AppSpec {
        poll: Some(shell::poll),
        families: ("Inter", look::MONO),
        ..AppSpec::without_init("Knui", (1280.0, 820.0), view::view)
    };
    let app = App::new(spec)
        .titlebar(Titlebar::new(view::TOP).own_frame(true))
        .color_scheme(scheme)
        // Else each key waits for a frame, and a key that is held down goes on after its release.
        .keyboard_dispatch(KeyboardDispatch::Immediate)
        .on_key_capture(on_key)
        .on_ime(on_ime)
        // Rune then ends the process without dropping anything.
        .on_quit(|s: &mut State, _| s.core.quit());
    let handle = app.handle();
    let at_window = app.handle();
    programs::prepare();
    notices::prepare(app.handle());
    app.on_window(move |window| {
        let window = window.clone();
        at_window.update(move |s: &mut State, _| s.menus.bind(window));
    })
    .init(move || {
        let wake: Waker = Arc::new(move || handle.wake());
        let web = Web::new(profile, downloads, adblock, wake.clone());
        State::new(settings, web, server, session, asked, wake)
    })
    .run();
    drop(lock);
    Ok(())
}
