# knui

A desktop app for running coding agents beside live web pages. See [BRIEF.md](BRIEF.md).

```sh
. scripts/env.sh && scripts/gently.sh cargo build --release
tests/core.sh                                       # layout and terminals, on servers of its own
```

## The code

- `crates/knui-core`: spaces, tabs, splits, panels and terminals, without any window. Its program `knui-server` runs the terminals as a service of systemd, so they outlive the app and a crash or an update of the server. `knui-server list` shows them.
- `crates/knui-terminal`: a terminal without a window: what programs write in, the cells of the screen out.
