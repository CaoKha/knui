//! Runs the terminals of knui and keeps its layout, so that both outlive the app. `knui-server list` says
//! what a running one has, as JSON. `knui-server resume <pane>` becomes the agent that ran in a pane before
//! the computer was off: the server has the shell of that pane run it.

use std::env;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::Command;

use anyhow::{Context, bail};
use knui_core::PaneId;
use knui_core::wire::{self, Agent, Hello, Terminals};
use serde::de::DeserializeOwned;

fn main() -> anyhow::Result<()> {
    match env::args().nth(1).as_deref() {
        None => knui_core::serve(),
        Some("list") => list(),
        Some("resume") => {
            let pane = env::args()
                .nth(2)
                .context("it needs the number of a pane")?;
            resume(PaneId(pane.parse()?))
        }
        Some(other) => bail!("knui-server doesn't know {other}"),
    }
}

fn list() -> anyhow::Result<()> {
    let terminals: Terminals<'_> = ask(&Hello::List)?;
    println!("{}", serde_json::to_string_pretty(&terminals)?);
    Ok(())
}

fn resume(pane: PaneId) -> anyhow::Result<()> {
    let agent: Option<Agent> = ask(&Hello::Resume(pane))?;
    let agent = agent.context("there is nothing to go on with here")?;
    let (program, arguments) = agent.command.split_first().context("no command")?;
    // The user can still do it by hand.
    let what = || format!("can't run {:?} in {:?}", agent.command, agent.folder);
    env::set_current_dir(&agent.folder).with_context(what)?;
    let mut command = Command::new(program);
    command.args(arguments).env("PWD", &agent.folder);
    Err(command.exec()).with_context(what)
}

fn ask<T: DeserializeOwned>(what: &Hello) -> anyhow::Result<T> {
    let mut server = UnixStream::connect(wire::socket()).context("no knui-server runs")?;
    wire::send(&mut server, what)?;
    Ok(wire::receive(&mut server)?)
}
