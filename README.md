# nixa — agent harness CLI Rust

![Platform](https://img.shields.io/badge/platform-VPS%20Linux%20(default)-00FFC2)
![Termux](https://img.shields.io/badge/Termux-supported-00FFC2)
![Rust](https://img.shields.io/badge/Rust-1.0%2B-orange)
![License](https://img.shields.io/badge/license-MIT-blue)

Satu binary kecil, **default untuk VPS Linux** dan **support Termux**
(Android), ngobrol ke endpoint OpenAI-compatible pilihanmu sendiri dan
menjalankan tool lokal dengan persetujuanmu. Endpoint dan API key kamu
setting manual; **model terdeteksi otomatis** dari `GET /models` endpoint
itu (bisa dioverride manual kapan pun).

Kenapa minim memory: tanpa async runtime (tokio), dependensi hanya `ureq`
(TLS rustls murni, tanpa OpenSSL sistem) + `serde_json` + `ratatui`/
`crossterm` untuk TUI. Agent jalan di satu thread pekerja, UI di thread
utama. Semua output tool dan riwayat dibatasi ukurannya.

Terukur di sandbox x86_64 (2026-12-17, v0.2): binary release
**2.003.880 byte**, RSS TUI idle **3.292 kB** (`/proc/<pid>/status` VmRSS).

## Tool yang tersedia untuk model

| Tool | Fungsi | Butuh persetujuan |
|---|---|---|
| `shell` | `sh -c` di direktori kerja, timeout + output terpotong aman | ya |
| `read_file` | baca teks bernomor baris, maks 64KB | tidak |
| `write_file` | tulis/timpa file, folder induk dibuat otomatis | ya |
| `edit_file` | ganti tepat satu kemunculan teks | ya |
| `list_dir` | daftar direktori, maks 200 entri | tidak |
| `search` | cari substring rekursif, lewati `.git`/`target`/`node_modules` | tidak |

File tool terkurung di direktori kerja (symlink ikut dicek) kecuali
`--allow-outside`. `--yes` melewati semua pertanyaan persetujuan — pakai
hanya di folder yang memang kamu percayakan ke model.

## Konfigurasi

Setting manual endpoint + API key, lewat env:

```sh
export NIXA_BASE_URL="https://provider-kamu.example/v1"
export NIXA_API_KEY="..."
# NIXA_MODEL tidak diset = model terdeteksi otomatis dari GET /models
nixa --list-models    # lihat model yang dilaporkan endpoint (* = pilihan otomatis)
```

Atau permanen di file `~/.config/nixa/config` (VPS dan Termux sama):

```ini
BASE_URL=https://provider-kamu.example/v1
API_KEY=...
# MODEL=nama-model   # opsional, kosongkan untuk deteksi otomatis
```

```sh
chmod 600 ~/.config/nixa/config
```

Presedensi: flag CLI > env > file config > default
(`https://api.openai.com/v1`). Provider apa pun bisa, asal
OpenAI-compatible (`/chat/completions` + `/models` + tool calling).
Bila endpoint menolak `tools` (HTTP 400/422), nixa otomatis lanjut mode
chat tanpa tool untuk sesi itu.

## Pakai

```sh
nixa "cek kenapa build gagal lalu perbaiki"   # sekali jalan, streaming
nixa                                          # TUI interaktif (streaming)
nixa --repl                                   # REPL polos tanpa TUI
echo "ringkas README ini" | nixa --yes        # prompt dari stdin
nixa --model nama-model-lain "halo"          # override model manual
nixa --help
```

TUI/REPL: `/clear` bersihkan riwayat, `/model` lihat model aktif, `/exit`
keluar. TUI: panah atas/bawah riwayat prompt, PgUp/PgDn atau roda mouse
scroll chat, Esc keluar. Persetujuan tool tampil sebagai modal `[y]/[n]`.
Streaming SSE aktif secara default (`--no-stream` untuk mematikan); gateway
yang menolak tool/streaming diturunkan otomatis ke mode yang lebih sederhana.

## Install di VPS Linux

```sh
# pasang Rust via https://rustup.rs bila belum ada, lalu:
git clone https://github.com/marrspace/nixa.git
cd nixa
sh scripts/build-vps.sh       # pasang ke ~/.local/bin/nixa
export NIXA_API_KEY="..."
nixa "halo"
```

Binary statis musl (tidak tergantung glibc VPS):

```sh
rustup target add x86_64-unknown-linux-musl
# Debian/Ubuntu: sudo apt install musl-tools
sh scripts/build-vps.sh musl
```

## Install di Termux

```sh
pkg update && pkg install rust git
git clone https://github.com/marrspace/nixa.git
cd nixa
sh scripts/build-termux.sh    # build + pasang ke $PREFIX/bin/nixa
export NIXA_API_KEY="..."
nixa "halo, kamu jalan di mana?"
```

Build pertama di HP bisa beberapa menit (kompilasi dependensi); sesudah itu
binary-nya yang jalan sehari-hari, bukan cargo.

## Keamanan

- API key hanya dari env, tidak pernah dicetak atau ditulis ke file.
- `shell`/`write_file`/`edit_file` minta `y` dulu kecuali `--yes`.
- Output shell dibatasi (32KB ditahan per stream, sisanya dibuang sambil
  dihitung) dan proses dibunuh saat timeout (default 120 detik, maks 600).
- Riwayat dipotong otomatis di 160.000 karakter.

## Batas v0.2 (jujur)

- Request yang sedang berjalan belum bisa dibatalkan dari TUI (Esc saat
  berjalan hanya memberi tahu; tunggu selesai atau timeout).
- Belum ada sesi persisten/resume, MCP, atau sub-agent.
- Build Termux belum diuji di HP fisik; source menghindari path khas Linux
  (`sh` dari PATH, TLS rustls) supaya build native Termux mulus, tapi itu
  tetap perlu bukti di perangkatmu.

## Pengembangan

```sh
cargo test     # 6 unit test + 2 integration test mock server (JSON & SSE)
cargo clippy --all-targets
cargo build --release
```
