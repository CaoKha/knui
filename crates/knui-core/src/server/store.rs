//! The layout on disk. A crash at any moment leaves the old one or the new one.

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::wire::{self, Agent, Terminal};
use crate::{Layout, PaneId};

pub(super) struct Store {
    folder: PathBuf,
    /// Where each shell was last.
    folders: BTreeMap<PaneId, String>,
    /// The last agent of each pane.
    agents: BTreeMap<PaneId, Known>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Known {
    agent: Agent,
    stage: Stage,
}

/// An agent whose terminal is gone goes on in the next one. Until it is there it must not be forgotten: the
/// computer can turn off again.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Stage {
    Runs,
    /// The shell of the next terminal has not asked for it yet.
    Waits,
    /// The shell starts it.
    Asked,
}

/// What was saved.
#[derive(Default)]
pub(super) struct Saved {
    pub(super) layout: Layout,
    /// The same, as the app wrote it. None if there was none.
    pub(super) text: Option<String>,
    /// What became of one that could not be read.
    pub(super) unreadable: Option<String>,
}

impl Store {
    const LAYOUT: &str = "layout.json";
    const UNREADABLE: &str = "layout-unreadable.json";
    const FOLDERS: &str = "folders.json";
    const AGENTS: &str = "agents.json";

    pub(super) fn open() -> anyhow::Result<Self> {
        let folder = dirs::state_dir().context("no home folder")?;
        let folder = folder.join(wire::session());
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)
            .with_context(|| format!("could not make {}", folder.display()))?;
        Ok(Self {
            // Without them there is just a shell in the folder of its space.
            folders: read(&folder.join(Self::FOLDERS)).unwrap_or_default(),
            agents: read(&folder.join(Self::AGENTS)).unwrap_or_default(),
            folder,
        })
    }

    /// A layout that this version can't read is set aside, before a new one takes its place.
    pub(super) fn load(&mut self) -> anyhow::Result<Saved> {
        let file = self.folder.join(Self::LAYOUT);
        let bytes = match fs::read(&file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                self.forget();
                return Ok(Saved::default());
            }
            Err(error) => return Err(error).context("the saved layout can't be opened"),
        };
        let read = serde_json::from_slice::<Layout>(&bytes);
        let error = match (read, String::from_utf8(bytes)) {
            (Ok(layout), Ok(text)) => {
                return Ok(Saved {
                    layout,
                    text: Some(text),
                    unreadable: None,
                });
            }
            (Err(error), _) => error.to_string(),
            (Ok(_), Err(error)) => error.to_string(),
        };
        let aside = self.folder.join(Self::UNREADABLE);
        fs::rename(&file, &aside)
            .with_context(|| format!("the saved layout can't be read ({error}) or set aside"))?;
        self.forget();
        let aside = aside.display();
        Ok(Saved {
            unreadable: Some(format!(
                "the saved layout can't be read, and is now in {aside}: {error}"
            )),
            ..Saved::default()
        })
    }

    pub(super) fn save(&mut self, layout: &Layout, text: &str) -> io::Result<()> {
        let new = self.unfinished(Self::LAYOUT);
        let mut file = File::create(&new)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&new, self.folder.join(Self::LAYOUT))?;
        File::open(&self.folder)?.sync_all()?;
        self.folders.retain(|pane, _| layout.pane(*pane).is_some());
        self.agents.retain(|pane, _| layout.pane(*pane).is_some());
        Ok(())
    }

    /// A shell is in this folder now. That can happen often, so it doesn't wait for the disk.
    pub(super) fn visit(&mut self, pane: PaneId, folder: &str) {
        if self.folders.get(&pane).is_some_and(|last| last == folder) {
            return;
        }
        self.folders.insert(pane, folder.to_owned());
        self.write(Self::FOLDERS, &self.folders);
    }

    /// The numbers of the panes start again, so nothing may be left of the old ones.
    fn forget(&mut self) {
        self.folders.clear();
        self.agents.clear();
        self.write(Self::FOLDERS, &self.folders);
        self.write(Self::AGENTS, &self.agents);
    }

    /// This is known about the terminal of a pane now.
    pub(super) fn follow(&mut self, pane: PaneId, terminal: &Terminal) {
        let before = self.agents.get(&pane);
        let is_known = match (before, &terminal.agent) {
            (Some(known), Some(agent)) => known.stage == Stage::Runs && known.agent == **agent,
            (None, None) => true,
            (Some(known), None) => match known.stage {
                Stage::Runs => false,
                Stage::Waits => true,
                // It could not start, or the user ended it at once.
                Stage::Asked => !terminal.is_over() && terminal.shell_folder().is_none(),
            },
            (None, Some(_)) => false,
        };
        if is_known {
            return;
        }
        match &terminal.agent {
            Some(agent) => {
                let agent = Agent::clone(agent);
                self.agents.insert(
                    pane,
                    Known {
                        agent,
                        stage: Stage::Runs,
                    },
                );
            }
            None => {
                self.agents.remove(&pane);
            }
        }
        self.write(Self::AGENTS, &self.agents);
    }

    /// The agent that ran in a pane when the last server ended.
    pub(super) fn running(&self, pane: PaneId) -> Option<&Agent> {
        let known = self.agents.get(&pane)?;
        (known.stage == Stage::Runs).then_some(&known.agent)
    }

    /// A pane gets a new terminal. Returns whether an agent has to go on there.
    pub(super) fn starts(&mut self, pane: PaneId) -> bool {
        self.turn(pane, Stage::Waits);
        self.agents.contains_key(&pane)
    }

    /// The shell of a pane asks what to go on with. It only gets that once.
    pub(super) fn ask(&mut self, pane: PaneId) -> Option<&Agent> {
        if self.agents.get(&pane)?.stage != Stage::Waits {
            return None;
        }
        self.turn(pane, Stage::Asked);
        self.agents.get(&pane).map(|known| &known.agent)
    }

    fn turn(&mut self, pane: PaneId, stage: Stage) {
        if let Some(known) = self.agents.get_mut(&pane)
            && known.stage != stage
        {
            known.stage = stage;
            self.write(Self::AGENTS, &self.agents);
        }
    }

    fn write(&self, name: &str, what: &impl Serialize) {
        let bytes = serde_json::to_vec(what).expect("it is all text and numbers");
        let new = self.unfinished(name);
        let written = fs::write(&new, bytes);
        let written = written.and_then(|()| fs::rename(&new, self.folder.join(name)));
        if let Err(error) = written {
            eprintln!("knui-server: can't save {name}: {error}");
        }
    }

    /// Where the shell of a pane was, if that folder is still there.
    pub(super) fn last(&self, pane: PaneId) -> Option<&str> {
        let folder = self.folders.get(&pane)?;
        Path::new(folder).is_dir().then_some(folder)
    }

    /// Where a file is until it is complete.
    fn unfinished(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{name}.new"))
    }
}

fn read<T: DeserializeOwned>(file: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(file).ok()?).ok()
}
