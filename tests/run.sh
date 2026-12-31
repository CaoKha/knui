#!/usr/bin/env bash
# Runs one test of the built app on an invisible GNOME display.
#   tests/run.sh scroll|scaled|pages|login|closing|ads|exit|reopen|sandbox|terminals|spaces|tabs|themes|usage|worktrees|removal|panel|changes|browse|look|windows|notices|scripts|agent|agents|mcp|lend|use|pictures|soak <seconds>|all [seconds]
# The kernel caps everything it starts at 5 GB with no swap, so it can't freeze the machine, and
# stopping the scope ends exactly those processes.
# GVFS_DISABLE_FUSE: gvfs would mount in the runtime folder, and killed with the scope it leaves a dead
# mount in the repository, on which file watchers such as rust-analyzer's fail.
set -euo pipefail
K=$(cd "$(dirname "$0")/.." && pwd)
free_mb=$(awk '/MemAvailable/{print int($2/1024)}' /proc/meminfo)
[ "$free_mb" -ge 9000 ] || { echo "Only $free_mb MB free: not starting." >&2; exit 1; }
unit=knui-test-$$
trap 'systemctl --user stop "$unit.scope" 2>/dev/null || true' EXIT
run=$K/.local/r
# Empty each time: Chromium offers what earlier runs typed, over the page, and the app opens the
# earlier panes. The shell's settings are of the panel's test.
rm -rf "$run/d/knui" "$run/s/knui" "$run/f/knui" "$run/h/.bash_profile" "$run/h/.bashrc"
mkdir -p "$run"/{h,rt,c,s,d,f} && chmod 700 "$run/rt"
systemd-run --user --scope --quiet --unit="$unit" -p MemoryMax=5G -p MemorySwapMax=0 -p TasksMax=2000 \
  env -u DISPLAY -u WAYLAND_DISPLAY -u DBUS_SESSION_BUS_ADDRESS -u GNOME_SETUP_DISPLAY \
  -u CLAUDE_CONFIG_DIR -u CODEX_HOME -u PI_CODING_AGENT_DIR \
  HOME="$run/h" XDG_RUNTIME_DIR="$run/rt" XDG_CACHE_HOME="$run/c" XDG_STATE_HOME="$run/s" \
  XDG_DATA_HOME="$run/d" XDG_CONFIG_HOME="$run/f" GVFS_DISABLE_FUSE=1 \
  nice -n 5 dbus-run-session -- python3 "$K/tests/drive.py" "$@" 2> >(grep -v '^dbus-daemon' >&2)
