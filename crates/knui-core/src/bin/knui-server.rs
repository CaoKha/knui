//! Runs the terminals of knui and keeps its layout, so that both outlive the app. `knui-server list` says
//! what a running one has, as JSON.

use std::env;
use std::os::unix::net::UnixStream;

use anyhow::{Context, bail};
use knui_core::wire::{self, Hello, Terminals};

fn main() -> anyhow::Result<()> {
    match env::args().nth(1).as_deref() {
        None => knui_core::serve(),
        Some("list") => list(),
        Some(other) => bail!("knui-server doesn't know {other}"),
    }
}

fn list() -> anyhow::Result<()> {
    let mut server = UnixStream::connect(wire::socket()).context("no knui-server runs")?;
    wire::send(&mut server, &Hello::List)?;
    let terminals: Terminals<'_> = wire::receive(&mut server)?;
    println!("{}", serde_json::to_string_pretty(&terminals)?);
    Ok(())
}
