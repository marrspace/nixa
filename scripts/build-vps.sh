#!/bin/sh
# Build nixa di VPS Linux. Tambahkan argumen "musl" untuk binary statis
# (butuh: rustup target add x86_64-unknown-linux-musl + musl-tools).
set -eu
cd "$(dirname "$0")/.."
command -v cargo >/dev/null 2>&1 || {
  echo "cargo belum ada. Pasang via https://rustup.rs lalu ulangi." >&2
  exit 1
}
if [ "${1:-}" = "musl" ]; then
  cargo build --release --target x86_64-unknown-linux-musl
  BIN=target/x86_64-unknown-linux-musl/release/nixa
else
  cargo build --release
  BIN=target/release/nixa
fi
mkdir -p "$HOME/.local/bin"
cp "$BIN" "$HOME/.local/bin/nixa"
echo "terpasang: $HOME/.local/bin/nixa (pastikan ada di PATH)"
"$HOME/.local/bin/nixa" --version
