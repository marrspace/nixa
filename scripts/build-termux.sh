#!/data/data/com.termux/files/usr/bin/sh
# Build nixa native di Termux, lalu pasang ke $PREFIX/bin.
set -eu
cd "$(dirname "$0")/.."
command -v cargo >/dev/null 2>&1 || {
  echo "cargo belum ada. Jalankan: pkg update && pkg install rust" >&2
  exit 1
}
cargo build --release
cp target/release/nixa "$PREFIX/bin/nixa"
echo "terpasang: $PREFIX/bin/nixa"
nixa --version
