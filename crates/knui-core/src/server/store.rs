//! The layout on disk. A crash at any moment leaves the old one or the new one.

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind, Write};
use std::mem;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;

use crate::wire::{self, Life, Name, Script};
use crate::{Layout, PaneId};

pub(super) struct Store {
    folder: PathBuf,
    /// Where each shell was last.
    folders: BTreeMap<PaneId, String>,
    /// The terminals that scripts started, also those that are gone.
    scripts: BTreeMap<PaneId, Script>,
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
    const SCRIPTS: &str = "scripts.json";
    /// How many scripts are known after their terminal is gone.
    const KNOWN: usize = 1000;

    pub(super) fn open() -> anyhow::Result<Self> {
        let folder = dirs::state_dir().context("no home folder")?;
        let folder = folder.join(wire::session());
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)
            .with_context(|| format!("could not make {}", folder.display()))?;
        // Without it a shell opens in the folder of its space.
        let folders = fs::read(folder.join(Self::FOLDERS)).ok();
        let folders = folders.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        // Without it they lose their names.
        let scripts = fs::read(folder.join(Self::SCRIPTS)).ok();
        let scripts = scripts.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Ok(Self {
            folder,
            folders: folders.unwrap_or_default(),
            scripts: scripts.unwrap_or_default(),
        })
    }

    /// A layout that this version can't read is set aside, before a new one takes its place.
    pub(super) fn load(&mut self) -> anyhow::Result<Saved> {
        // Of no use without it: a new layout gives other panes the same numbers.
        let folders = mem::take(&mut self.folders);
        let file = self.folder.join(Self::LAYOUT);
        let bytes = match fs::read(&file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Saved::default()),
            Err(error) => return Err(error).context("the saved layout can't be opened"),
        };
        let read = serde_json::from_slice::<Layout>(&bytes);
        let error = match (read, String::from_utf8(bytes)) {
            (Ok(layout), Ok(text)) => {
                self.folders = folders;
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
        Ok(())
    }

    /// A shell is in this folder now. That can happen often.
    pub(super) fn visit(&mut self, pane: PaneId, folder: &str) {
        if self.folders.get(&pane).is_some_and(|last| last == folder) {
            return;
        }
        self.folders.insert(pane, folder.to_owned());
        self.note(Self::FOLDERS, &self.folders);
    }

    pub(super) fn scripts(&self) -> &BTreeMap<PaneId, Script> {
        &self.scripts
    }

    /// Forgets the oldest ones that are over, if there are many.
    pub(super) fn add_script(&mut self, pane: PaneId, script: Script) {
        let is_over = |script: &Script| script.life != Life::Runs;
        let over = self.scripts.iter().filter(|(_, script)| is_over(script));
        let over: Vec<PaneId> = over.map(|(pane, _)| *pane).collect();
        for pane in &over[..over.len().saturating_sub(Self::KNOWN)] {
            self.scripts.remove(pane);
        }
        self.scripts.insert(pane, script);
        self.note(Self::SCRIPTS, &self.scripts);
    }

    /// An error if one that runs has this name.
    pub(super) fn is_free(&self, name: &Name) -> Result<(), String> {
        let mut scripts = self.scripts.values();
        if scripts.any(|script| script.name == *name && script.life == Life::Runs) {
            return Err(format!("{} runs already", name.as_str()));
        }
        Ok(())
    }

    /// Its program starts again, unless another one has its name by now.
    pub(super) fn script_runs(&mut self, pane: PaneId) -> Result<(), String> {
        if let Some(script) = self.scripts.get(&pane) {
            self.is_free(&script.name)?;
        }
        if let Some(script) = self.scripts.get_mut(&pane) {
            script.life = Life::Runs;
            self.note(Self::SCRIPTS, &self.scripts);
        }
        Ok(())
    }

    /// Only the first of these counts. Does nothing for a terminal of the user.
    pub(super) fn script_is_over(&mut self, pane: PaneId, code: Option<i32>) {
        if let Some(script) = self.scripts.get_mut(&pane)
            && script.life == Life::Runs
        {
            script.life = Life::Over { code };
            self.note(Self::SCRIPTS, &self.scripts);
        }
    }

    /// Saves what can be lost in a crash of the computer, so it doesn't wait for the disk.
    fn note(&self, name: &str, what: &impl Serialize) {
        let what = serde_json::to_vec(what).expect("it is all text and numbers");
        let new = self.unfinished(name);
        let written = fs::write(&new, what);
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
