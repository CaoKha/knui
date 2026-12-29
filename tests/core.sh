#!/usr/bin/env bash
# Tests knui-core: its rules, a real terminal, and random kills. Its servers are its own: some are services
# in the user's systemd, with a name of this run.
#   tests/core.sh [cargo test arguments]
set -euo pipefail
K=$(cd "$(dirname "$0")/.." && pwd)
. "$K/scripts/env.sh"
export KNUI_TEST_DIR=$K/.local/k # Short, for its sockets.
export KNUI_TEST_SESSION=knui-core-$$
# A test that is stopped leaves its service running, and a server without systemd outlives the app.
clean() {
  for server in $(pgrep -x knui-server); do
    if grep -qzx "KNUI_TEST_SESSION=$KNUI_TEST_SESSION" "/proc/$server/environ" 2>/dev/null; then
      kill "$server" 2>/dev/null || true
    fi
  done
  systemctl --user stop "$KNUI_TEST_SESSION-*.service" "$KNUI_TEST_SESSION-*.scope" 2>/dev/null || true
  rm -f "${XDG_RUNTIME_DIR:?}/systemd/user/$KNUI_TEST_SESSION"-*
  rm -rf "${XDG_RUNTIME_DIR:?}/$KNUI_TEST_SESSION"-*
  systemctl --user daemon-reload
}
trap clean EXIT
rm -rf "$KNUI_TEST_DIR" && mkdir -p "$KNUI_TEST_DIR"
cd "$K"
cargo test --release -p knui-core "$@"
