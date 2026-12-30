#!/usr/bin/env bash
# Runs a heavy command so the desktop stays usable: scripts/gently.sh cargo build --release
# Low CPU priority, 8 GB of memory at most, and frozen while programs are waiting on the disk.
# No MemoryHigh: slowing the command down raises the whole session's memory pressure, and then
# systemd-oomd kills something in it.
# If this script itself is killed, stop the command with: systemctl --user stop 'knui-heavy-*.scope'
set -euo pipefail
free_mb=$(awk '/MemAvailable/{print int($2/1024)}' /proc/meminfo)
[ "$free_mb" -ge 11000 ] || { echo "Only $free_mb MB free: not starting." >&2; exit 1; }
unit=knui-heavy-$$.scope
# Bash has what it starts with & ignore Ctrl+C, also in the terminals that a test opens. env undoes that.
systemd-run --user --scope --quiet --collect --unit="$unit" -p MemoryMax=8G -p MemorySwapMax=0 \
  -p CPUWeight=idle nice -n 15 env --default-signal=INT,QUIT "$@" <&0 &
job=$!
trap 'systemctl --user kill --signal=KILL "$unit" 2>/dev/null || true; systemctl --user thaw "$unit" 2>/dev/null || true' EXIT
frozen=0
while kill -0 "$job" 2>/dev/null; do
  # Share of the last 10 seconds in which nothing could run because of the disk.
  stalled=$(awk '/^full/{sub("avg10=", "", $2); print int($2)}' /proc/pressure/io)
  if [ "$frozen" = 0 ] && [ "$stalled" -ge 10 ]; then
    # Set first: a freeze that reports a failure may still have worked.
    frozen=1
    systemctl --user freeze "$unit" 2>/dev/null || true
    echo "gently: paused, disk busy ($stalled%)" >&2
  elif [ "$frozen" = 1 ] && [ "$stalled" -lt 4 ]; then
    systemctl --user thaw "$unit" && frozen=0 && echo "gently: resumed" >&2
  fi
  sleep 1
done
wait "$job"
