//! Runs the terminals of knui and keeps its layout, so that both outlive the app. With a command, it asks
//! the one that runs: `knui-server help` says what for.

use std::env;
use std::os::unix::net::UnixStream;

use anyhow::Context;
use knui_core::wire::{self, Hello, Terminals};

fn main() -> anyhow::Result<()> {
    // A script can cut a text in the middle of a character.
    let words = env::args_os().skip(1);
    let mut words = words.map(|word| word.to_string_lossy().into_owned());
    match words.next().as_deref() {
        None => knui_core::serve(),
        Some("list") => list(),
        Some(command) => knui_core::command([command.to_owned()].into_iter().chain(words)),
    }
}

/// All of it, for tests.
fn list() -> anyhow::Result<()> {
    let mut server = UnixStream::connect(wire::socket()).context("no knui-server runs")?;
    wire::send(&mut server, &Hello::List)?;
    let terminals: Terminals<'_> = wire::receive(&mut server)?;
    println!("{}", serde_json::to_string_pretty(&terminals)?);
    Ok(())
}
