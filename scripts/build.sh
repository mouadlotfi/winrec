#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
MINGW="${HOME}/.local/mingw"
export PATH="${MINGW}/usr/bin:${PATH}"
export RUSTFLAGS="-C linker=rust-lld -C link-self-contained=yes -L native=${MINGW}/usr/x86_64-w64-mingw32/lib -L native=${MINGW}/usr/lib/gcc/x86_64-w64-mingw32/14-posix"
cargo build --release --target x86_64-pc-windows-gnu "$@"
ls -lh target/x86_64-pc-windows-gnu/release/rec.exe
