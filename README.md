# Knui

A desktop app for running coding agents beside live web pages. See [BRIEF.md](BRIEF.md), and [DESIGN.md](DESIGN.md) for how it looks and its keys.

```sh
scripts/gently.sh scripts/setup.sh                  # once, and when the Chromium version changes
. scripts/env.sh && scripts/gently.sh cargo build --release
target/release/knui ~/some/project https://example.com   # opens both, beside what was open before
tests/run.sh scroll                                 # on an invisible display; or scaled, pages, login, closing, ads, exit, reopen, sandbox, terminals, spaces, tabs, scripts, usage, worktrees, removal, panel, changes, browse, look, soak <seconds>
tests/run.sh agent                                  # a real Claude Code session, with your login
tests/run.sh all                                    # everything together, with an agent, for two hours
tests/core.sh                                       # layout and terminals, on servers of its own
```

The web engine only runs with Chromium's sandbox on, which needs an AppArmor profile on Ubuntu. The profile only covers a folder named `knui` in your home folder. Install it once, then check it:

```sh
sudo install -m 644 packaging/apparmor/knui-web /etc/apparmor.d/ && sudo apparmor_parser -r /etc/apparmor.d/knui-web
tests/run.sh sandbox
```

Pages load without ads and trackers once this has fetched the rules of [uBlock Origin](https://github.com/gorhill/uBlock) and EasyList. It needs Node 22.13 or later. Run it again to update them, and start Knui again. The shield beside the address allows the ads of a site, for one that doesn't work without them:

```sh
scripts/adblock.sh
```

To fetch them each week, add a timer once. Knui uses them from its next start, and the timer needs this again if the folder moves:

```sh
mkdir -p ~/.config/systemd/user && cp packaging/knui-adblock.timer ~/.config/systemd/user/
sed "s|^ExecStart=|ExecStart=$PWD/|" packaging/knui-adblock.service > ~/.config/systemd/user/knui-adblock.service
systemctl --user daemon-reload && systemctl --user enable --now knui-adblock.timer
```

To start it from the app menu, add it there once. The entry starts the build in this folder, so do it again if the folder moves:

```sh
install -Dm 644 packaging/knui.svg ~/.local/share/icons/hicolor/scalable/apps/knui.svg
sed "s|^Exec=.*|Exec=$PWD/target/release/knui|" packaging/knui.desktop > ~/.local/share/applications/knui.desktop
```

A right click on a space makes a git worktree in `~/.knui/worktrees/<repository>/<branch>`. A new branch starts from the commit that the space is on. The same menu opens the other worktrees of the repository, and removes one after it has named what would be lost.

The gear at the bottom left opens the settings, where Look has the themes. The settings are in `~/.config/knui/config.toml`, and count as soon as the file is saved:

```toml
theme = "tokyo-night"
```

The themes: `catppuccin-macchiato` (the default), `catppuccin-mocha`, `catppuccin-frappe`, `catppuccin-latte`, `dracula`, `everforest-dark`, `github-dark`, `github-light`, `gruvbox-dark`, `gruvbox-light`, `kanagawa`, `nord`, `rose-pine`, `rose-pine-dawn`, `solarized-dark`, `solarized-light`, `tokyo-night`, `tokyo-night-storm`.

When the computer was off, each shell opens where it was. Agents don't start again by themselves: pick their last conversation there, such as with `/resume` in Claude Code.

The gauge beside the gear shows what is left of the plans of Claude Code, Codex and Pi (OpenCode Go). When it opens, Knui reads the sign-ins that they keep (`~/.claude/.credentials.json`, `~/.codex/auth.json`, `~/.pi/agent/auth.json`, or in the folders that `CLAUDE_CONFIG_DIR`, `CODEX_HOME` and `PI_CODING_AGENT_DIR` name, if Knui was started with them), and has `curl` 8.4 or newer ask `api.anthropic.com`, `chatgpt.com` and `opencode.ai`, each with its own. It keeps, shows and logs none of them.

In the changes, select code with the mouse and right-click it to send it to an agent in the same space. It goes into the agent's input, with its file and lines, so that you can add a question.

Pages save files in your downloads folder. The panel reads changes with `git`, and pull requests and issues with [`gh`](https://cli.github.com) and its login, from the host that `gh` uses by default. Their pages open in the app's own browser, so for private repositories sign in to GitHub there once.

## Scripts

`knui-server` runs and uses terminals for scripts, with the window open or closed. It is beside `knui`, in `target/release`:

```sh
knui-server run --name abc-7 --cwd ~/some/project --label issue=ABC-7 -- claude "fix the login"
knui-server ls --label issue=ABC-7    # with --all also those that ended
knui-server wait abc-7 --timeout 600
knui-server read abc-7 --lines 40
knui-server send abc-7 "now open a pull request"
knui-server kill abc-7
```

`run`, `ls` and `get` print JSON, and `knui-server help` tells the rest. A terminal of a script is a tab like any other, so you can go on in it yourself. Like others, an open window closes it when its program ends with code 0, and then `read` has nothing left. `send` is refused while the program asks you something or you type in it. If that starts after the paste, the text stays there without Enter. A script can read, use and end your own terminals too, by the address that `ls` gives. The programs of scripts don't start again by themselves after the computer was off: their tab has a button for that.

## Not there yet


- An address that redirects opens again as it was typed at the next start.
- What you allow a site stays allowed: there is no list to take it back.
- A link that opens a tab can't talk back to the page it came from. Windows can.
- A page notices each click as if it lost the keyboard for a moment.

## The code

- `crates/knui`: the app's window, made with Rune.
- `crates/knui-core`: spaces, tabs, splits, panels and terminals, without any window. Its program `knui-server` runs the terminals as a service of systemd, so they outlive the app and a crash or an update of the server. Its other commands are for scripts.
- `crates/knui-terminal`: a terminal without a window: what programs write in, the cells of the screen out.
- `crates/knui-web`: the web engine, a process of its own that puts Chromium's windows inside the app's.
- `crates/knui-wire`: what the two say to each other.

## License

[Apache-2.0](LICENSE). The icons have [their own licenses](crates/knui/icons/LICENSES.md). What you send in to be included is under Apache-2.0 too, without any other terms, unless you say otherwise.
