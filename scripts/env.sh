# Build settings. Source it before cargo: `. scripts/env.sh`.
# Every download and build file stays in this folder, on disk, with few jobs so the machine stays usable.
K=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export CARGO_HOME=$K/.local/cargo TMPDIR=$K/.local/tmp CEF_PATH=$K/.local/cef
# Also for commands run outside this folder.
export RUSTUP_TOOLCHAIN=$(sed -n 's/^channel = "\(.*\)"$/\1/p' "$K/rust-toolchain.toml")
export CARGO_BUILD_JOBS=2 CMAKE_BUILD_PARALLEL_LEVEL=2
export PATH=$K/.local/tools/bin:$HOME/.cargo/bin:$PATH
mkdir -p "$TMPDIR"
