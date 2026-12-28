# knui

A desktop app for running coding agents beside live web pages. See [BRIEF.md](BRIEF.md).

```sh
scripts/gently.sh scripts/setup.sh                  # once, and when the Chromium version changes
. scripts/env.sh && scripts/gently.sh cargo build --release
tests/core.sh                                       # layout and terminals, on servers of its own
```

The web engine only runs with Chromium's sandbox on, which needs an AppArmor profile on Ubuntu. The profile only covers a folder named `knui` in your home folder. Install it once:

```sh
sudo install -m 644 packaging/apparmor/knui-web /etc/apparmor.d/ && sudo apparmor_parser -r /etc/apparmor.d/knui-web
```

## The code

- `crates/knui-core`: spaces, tabs, splits, panels and terminals, without any window. Its program `knui-server` runs the terminals as a service of systemd, so they outlive the app and a crash or an update of the server. `knui-server list` shows them.
- `crates/knui-terminal`: a terminal without a window: what programs write in, the cells of the screen out.
- `crates/knui-web`: the web engine, a process of its own that puts Chromium's windows inside the app's.
- `crates/knui-wire`: what it and the app say to each other.
