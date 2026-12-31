//! Spaces, tabs, splits and terminals, without any window. knui-server runs the terminals and keeps the
//! layout, so both outlive the app.

mod client;
mod console;
mod keys;
mod launch;
mod layout;
mod project;
mod screen;
mod script;
mod selection;
mod server;
mod terminal;
mod viewer;
pub mod wire;
mod workspace;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use client::{Client, Event};
pub use console::{Input, News};
pub use keys::{Button, Key, Mods};
pub use launch::{launch, session};
pub use layout::{Direction, Layout, Node, Page, Pane, PaneId, Panel, Space, Tab, View, ViewId};
pub use project::{name, project, repository};
pub use screen::{Caret, Colour, Fill, Frame, Glyph, Ink, Palette, Place, Row, Run, Size, Theme};
pub use script::command;
pub use selection::Reach;
pub use server::serve;
pub use terminal::Terminal;
pub use viewer::Viewer;
use wire::FromApp;
pub use wire::{Activity, Foreground, State, Status, pages_socket};
pub use workspace::Workspace;

/// The workspace, as knui-server has it.
pub struct Core {
    client: Client,
    /// None until the first connection.
    workspace: Option<Workspace>,
    /// Why knui-server can't be used now.
    offline: Option<String>,
    /// Why it didn't save the last layout.
    unsaved: Option<String>,
    /// What became of a saved layout that could not be read.
    unreadable: Option<String>,
}

impl Core {
    /// Calls `wake` each time there is something for [`Core::update`]. `server` is the program of
    /// knui-server. Programs get the `session` variables, as that can be older than this login and its
    /// display.
    pub fn start(
        server: PathBuf,
        session: BTreeMap<String, String>,
        palette: Palette,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self {
            client: Client::start(server, session, palette, wake),
            workspace: None,
            offline: None,
            unsaved: None,
            unreadable: None,
        }
    }

    /// All terminals have these colours from now on.
    pub fn paint(&self, palette: Palette) {
        self.client.send(FromApp::Paint(palette));
    }

    pub fn workspace(&self) -> Option<&Workspace> {
        self.workspace.as_ref()
    }

    pub fn workspace_mut(&mut self) -> Option<&mut Workspace> {
        self.workspace.as_mut()
    }

    pub fn problem(&self) -> Option<&str> {
        let problems = [&self.offline, &self.unsaved, &self.unreadable];
        problems.into_iter().find_map(|problem| problem.as_deref())
    }

    /// Takes in what happened, and has the layout saved. Call it after each change too. Returns whether
    /// anything happened.
    pub fn update(&mut self) -> bool {
        let mut happened = false;
        while let Some(event) = self.client.next_event() {
            happened = true;
            self.handle(event);
        }
        if let Some(workspace) = &mut self.workspace {
            if let Some(layout) = workspace.next_save() {
                self.client.send(FromApp::Save(layout));
            }
            for pane in workspace.take_restarts() {
                self.client.send(FromApp::Restart(pane));
            }
        }
        happened
    }

    /// Has the last changes saved, before the app ends. Returns soon also if nobody can save them.
    pub fn quit(&mut self) {
        if let Some(workspace) = &mut self.workspace {
            // Nobody waits for the answer to the one before.
            workspace.saved();
            if let Some(layout) = workspace.next_save() {
                self.client.send(FromApp::Save(layout));
            }
        }
        self.client.quit();
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Connected {
                layout,
                unreadable,
                terminals,
            } => {
                self.offline = None;
                self.unreadable = unreadable.or(self.unreadable.take());
                // Only this app changes it, so later its own is the newest.
                let workspace = self.workspace.get_or_insert_with(|| Workspace::new(layout));
                workspace.connected(terminals);
            }
            Event::Disconnected(why) => {
                self.offline = Some(why);
                if let Some(workspace) = &mut self.workspace {
                    workspace.disconnected();
                }
            }
            Event::Saved(saved) => {
                self.unsaved = saved
                    .err()
                    .map(|why| format!("the layout is not saved: {why}"));
                if let Some(workspace) = &mut self.workspace {
                    workspace.saved();
                }
            }
            Event::Changed(terminals) => {
                if let Some(workspace) = &mut self.workspace {
                    workspace.changed(terminals);
                }
                self.client.send(FromApp::Taken);
            }
        }
    }
}
