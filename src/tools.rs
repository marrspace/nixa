//! Tool lokal yang bisa dipanggil model: shell, read_file, write_file,
//! edit_file, list_dir, search. Semua output dibatasi ukurannya supaya
//! riwayat percakapan (dan RAM) tidak meledak.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub type Approver = Box<dyn FnMut(&str, &str) -> bool + Send>;

pub struct Ctx {
    pub root: PathBuf,
    pub yes: bool,
    pub allow_outside: bool,
    /// Cara meminta persetujuan: CLI membaca stdin, TUI menampilkan modal.
    pub approver: Approver,
}

impl Ctx {
    pub fn cli(root: PathBuf, yes: bool, allow_outside: bool) -> Self {
        Self {
            root,
            yes,
            allow_outside,
            approver: Box::new(|kind, detail| {
                eprint!("\n[{kind}] {}\nJalankan? [y/N] ", truncate(detail, 500));
                let _ = std::io::stderr().flush();
                let mut line = String::new();
                if std::io::stdin().read_line(&mut line).is_err() {
                    return false;
                }
                matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
            }),
        }
    }
}

const MAX_TOOL_OUTPUT: usize = 12_000; // karakter per hasil tool
const MAX_READ_BYTES: u64 = 64 * 1024;
const MAX_WRITE_BYTES: usize = 512 * 1024;
const MAX_SEARCH_FILE: u64 = 512 * 1024;

pub fn definitions() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "shell",
                "description": "Jalankan perintah shell (sh -c) di direktori kerja. Butuh persetujuan user kecuali mode --yes.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": {"type": "string"},
                        "timeout_secs": {"type": "integer", "description": "Default 120, maks 600"}
                    },
                    "required": ["command"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Baca file teks dengan nomor baris. Maks 64KB per panggilan.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "offset": {"type": "integer", "description": "Baris awal, mulai dari 1"},
                        "limit": {"type": "integer", "description": "Jumlah baris, default 400"}
                    },
                    "required": ["path"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Tulis/timpa file teks (folder induk dibuat otomatis). Butuh persetujuan user kecuali mode --yes.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "content": {"type": "string"}
                    },
                    "required": ["path", "content"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "edit_file",
                "description": "Ganti tepat satu kemunculan teks `old` dengan `new` di file. Gagal bila `old` tidak ditemukan atau muncul lebih dari sekali.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "old": {"type": "string"},
                        "new": {"type": "string"}
                    },
                    "required": ["path", "old", "new"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "list_dir",
                "description": "Daftar isi direktori (maks 200 entri).",
                "parameters": {
                    "type": "object",
                    "properties": {"path": {"type": "string", "description": "Default '.'"}}
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search",
                "description": "Cari teks (substring persis) secara rekursif, lewati .git/target/node_modules. Maks 100 hasil.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "pattern": {"type": "string"},
                        "path": {"type": "string", "description": "Default '.'"},
                        "ignore_case": {"type": "boolean"}
                    },
                    "required": ["pattern"]
                }
            }
        }
    ])
}

pub fn execute(ctx: &mut Ctx, name: &str, args: &Value) -> String {
    let result = match name {
        "shell" => tool_shell(ctx, args),
        "read_file" => tool_read(ctx, args),
        "write_file" => tool_write(ctx, args),
        "edit_file" => tool_edit(ctx, args),
        "list_dir" => tool_list(ctx, args),
        "search" => tool_search(ctx, args),
        other => Err(format!("tool tidak dikenal: {other}")),
    };
    match result {
        Ok(out) => truncate(&out, MAX_TOOL_OUTPUT),
        Err(e) => format!("ERROR: {e}"),
    }
}

// ---------- helper ----------

pub fn truncate(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_string();
    }
    let head_n = max_chars * 2 / 3;
    let tail_n = max_chars - head_n;
    let head: String = s.chars().take(head_n).collect();
    let tail: String = s.chars().skip(total - tail_n).collect();
    format!(
        "{head}\n[... {} karakter dipotong ...]\n{tail}",
        total - max_chars
    )
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("argumen '{key}' wajib berupa string"))
}

fn arg_usize(args: &Value, key: &str, default: usize) -> usize {
    args.get(key)
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(default)
}

fn approve(ctx: &mut Ctx, kind: &str, detail: &str) -> bool {
    if ctx.yes {
        return true;
    }
    (ctx.approver)(kind, detail)
}

/// Normalisasi leksikal: buang `.`, selesaikan `..` tanpa menyentuh disk.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => (),
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Selesaikan path relatif terhadap root, kanonikalisasi leluhur yang ada
/// (menangkap symlink), lalu kurung di dalam root kecuali --allow-outside.
fn resolve(ctx: &Ctx, raw: &str) -> Result<PathBuf, String> {
    let given = Path::new(raw);
    let joined = if given.is_absolute() {
        given.to_path_buf()
    } else {
        ctx.root.join(given)
    };
    let normalized = normalize(&joined);

    let mut ancestor = normalized.as_path();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let canonical = loop {
        match ancestor.canonicalize() {
            Ok(c) => break c,
            Err(_) => {
                match ancestor.file_name() {
                    Some(name) => rest.push(name.to_os_string()),
                    None => return Err(format!("path tidak valid: {raw}")),
                }
                ancestor = ancestor.parent().ok_or("path tidak valid")?;
            }
        }
    };
    let mut resolved = canonical;
    for part in rest.iter().rev() {
        resolved.push(part);
    }

    if !ctx.allow_outside && !resolved.starts_with(&ctx.root) {
        return Err(format!(
            "path di luar direktori kerja ditolak: {} (pakai --allow-outside untuk mengizinkan)",
            resolved.display()
        ));
    }
    Ok(resolved)
}

// ---------- shell ----------

fn read_capped<R: Read + Send + 'static>(mut r: R) -> std::thread::JoinHandle<(Vec<u8>, u64)> {
    std::thread::spawn(move || {
        let mut kept: Vec<u8> = Vec::new();
        let mut total: u64 = 0;
        let mut buf = [0u8; 8192];
        loop {
            match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    total += n as u64;
                    if kept.len() < 32 * 1024 {
                        let take = (32 * 1024 - kept.len()).min(n);
                        kept.extend_from_slice(&buf[..take]);
                    }
                }
            }
        }
        (kept, total)
    })
}

fn tool_shell(ctx: &mut Ctx, args: &Value) -> Result<String, String> {
    let command = arg_str(args, "command")?;
    let timeout = arg_usize(args, "timeout_secs", 120).clamp(1, 600) as u64;
    if !approve(ctx, "shell", command) {
        return Err("ditolak user".into());
    }
    // "sh" dicari dari PATH: jalan di Termux ($PREFIX/bin/sh) dan VPS (/bin/sh).
    let mut child = Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(&ctx.root)
        .env("NIXA", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("gagal menjalankan sh: {e}"))?;

    let out_h = read_capped(child.stdout.take().unwrap());
    let err_h = read_capped(child.stderr.take().unwrap());

    let deadline = Instant::now() + Duration::from_secs(timeout);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let (out, _) = out_h.join().unwrap_or_default();
                    let (err, _) = err_h.join().unwrap_or_default();
                    return Ok(format!(
                        "TIMEOUT setelah {timeout} detik, proses dibunuh.\nstdout:\n{}\nstderr:\n{}",
                        String::from_utf8_lossy(&out),
                        String::from_utf8_lossy(&err)
                    ));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("gagal menunggu proses: {e}")),
        }
    };

    let (out, out_total) = out_h.join().unwrap_or_default();
    let (err, err_total) = err_h.join().unwrap_or_default();
    let mut text = format!(
        "exit: {}\nstdout:\n{}",
        status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".into()),
        String::from_utf8_lossy(&out)
    );
    if out_total > out.len() as u64 {
        text.push_str(&format!(
            "\n[stdout total {out_total} byte, ditampilkan sebagian]"
        ));
    }
    if err_total > 0 {
        text.push_str(&format!("\nstderr:\n{}", String::from_utf8_lossy(&err)));
        if err_total > err.len() as u64 {
            text.push_str(&format!(
                "\n[stderr total {err_total} byte, ditampilkan sebagian]"
            ));
        }
    }
    Ok(text)
}

// ---------- file ----------

fn tool_read(ctx: &mut Ctx, args: &Value) -> Result<String, String> {
    let path = resolve(ctx, arg_str(args, "path")?)?;
    let offset = arg_usize(args, "offset", 1).max(1);
    let limit = arg_usize(args, "limit", 400).clamp(1, 2000);
    let file = std::fs::File::open(&path)
        .map_err(|e| format!("tidak bisa membuka {}: {e}", path.display()))?;
    let mut buf = Vec::new();
    file.take(MAX_READ_BYTES)
        .read_to_end(&mut buf)
        .map_err(|e| format!("gagal membaca: {e}"))?;
    if buf.contains(&0) {
        return Err(format!("{} tampak biner, tidak dibaca", path.display()));
    }
    let text = String::from_utf8_lossy(&buf);
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        if n < offset {
            continue;
        }
        if n >= offset + limit {
            out.push_str(&format!(
                "[... berhenti di baris {}, pakai offset untuk lanjut ...]\n",
                n - 1
            ));
            break;
        }
        out.push_str(&format!("{n:>5}  {line}\n"));
    }
    if out.is_empty() {
        out = "(kosong / offset melewati akhir file)".into();
    }
    Ok(out)
}

fn tool_write(ctx: &mut Ctx, args: &Value) -> Result<String, String> {
    let raw_path = arg_str(args, "path")?;
    let content = arg_str(args, "content")?;
    if content.len() > MAX_WRITE_BYTES {
        return Err(format!(
            "content {} byte melebihi batas {MAX_WRITE_BYTES}",
            content.len()
        ));
    }
    let path = resolve(ctx, raw_path)?;
    if !approve(
        ctx,
        "write_file",
        &format!("{} ({} byte)\n{}", path.display(), content.len(), content),
    ) {
        return Err("ditolak user".into());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("gagal membuat folder: {e}"))?;
    }
    std::fs::write(&path, content).map_err(|e| format!("gagal menulis {}: {e}", path.display()))?;
    Ok(format!(
        "tertulis {} byte ke {}",
        content.len(),
        path.display()
    ))
}

pub fn replace_once(content: &str, old: &str, new: &str) -> Result<String, String> {
    if old.is_empty() {
        return Err("'old' tidak boleh kosong".into());
    }
    let count = content.matches(old).count();
    match count {
        0 => Err("teks 'old' tidak ditemukan".into()),
        1 => Ok(content.replacen(old, new, 1)),
        n => Err(format!("teks 'old' muncul {n} kali, buat lebih spesifik")),
    }
}

fn tool_edit(ctx: &mut Ctx, args: &Value) -> Result<String, String> {
    let path = resolve(ctx, arg_str(args, "path")?)?;
    let old = arg_str(args, "old")?;
    let new = arg_str(args, "new")?;
    let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.len() > 1024 * 1024 {
        return Err("file > 1MB, edit ditolak".into());
    }
    let content = std::fs::read_to_string(&path)
        .map_err(|e| format!("gagal membaca {}: {e}", path.display()))?;
    let updated = replace_once(&content, old, new)?;
    if !approve(
        ctx,
        "edit_file",
        &format!("{}\n- {}\n+ {}", path.display(), old, new),
    ) {
        return Err("ditolak user".into());
    }
    std::fs::write(&path, &updated).map_err(|e| format!("gagal menulis: {e}"))?;
    Ok(format!(
        "{} diperbarui ({} -> {} byte)",
        path.display(),
        content.len(),
        updated.len()
    ))
}

fn tool_list(ctx: &mut Ctx, args: &Value) -> Result<String, String> {
    let raw = args.get("path").and_then(Value::as_str).unwrap_or(".");
    let path = resolve(ctx, raw)?;
    let mut entries: Vec<(bool, String)> = Vec::new();
    for entry in std::fs::read_dir(&path).map_err(|e| format!("{}: {e}", path.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        entries.push((is_dir, entry.file_name().to_string_lossy().into_owned()));
        if entries.len() >= 1000 {
            break;
        }
    }
    entries.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let total = entries.len();
    let mut out = String::new();
    for (is_dir, name) in entries.iter().take(200) {
        out.push_str(name);
        if *is_dir {
            out.push('/');
        }
        out.push('\n');
    }
    if total > 200 {
        out.push_str(&format!(
            "[... {} entri lain tidak ditampilkan ...]\n",
            total - 200
        ));
    }
    if out.is_empty() {
        out = "(direktori kosong)".into();
    }
    Ok(out)
}

// ---------- search ----------

const SKIP_DIRS: [&str; 6] = [
    ".git",
    "target",
    "node_modules",
    ".cargo",
    ".rustup",
    "__pycache__",
];

fn tool_search(ctx: &mut Ctx, args: &Value) -> Result<String, String> {
    let pattern_raw = arg_str(args, "pattern")?;
    if pattern_raw.is_empty() {
        return Err("pattern kosong".into());
    }
    let ignore_case = args
        .get("ignore_case")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let pattern = if ignore_case {
        pattern_raw.to_ascii_lowercase()
    } else {
        pattern_raw.to_string()
    };
    let raw = args.get("path").and_then(Value::as_str).unwrap_or(".");
    let start = resolve(ctx, raw)?;

    let mut hits: Vec<String> = Vec::new();
    let mut visited = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(start, 0)];

    while let Some((path, depth)) = stack.pop() {
        if hits.len() >= 100 || visited >= 5000 {
            break;
        }
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if meta.is_dir() {
            if depth >= 12 {
                continue;
            }
            if let Ok(rd) = std::fs::read_dir(&path) {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                    if is_dir && SKIP_DIRS.contains(&name.as_str()) {
                        continue;
                    }
                    stack.push((entry.path(), depth + 1));
                }
            }
            continue;
        }
        if !meta.is_file() || meta.len() > MAX_SEARCH_FILE {
            continue;
        }
        visited += 1;
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (i, line) in text.lines().enumerate() {
            let hay = if ignore_case {
                line.to_ascii_lowercase()
            } else {
                line.to_string()
            };
            if hay.contains(&pattern) {
                let shown = path.strip_prefix(&ctx.root).unwrap_or(&path);
                hits.push(format!(
                    "{}:{}: {}",
                    shown.display(),
                    i + 1,
                    truncate(line.trim(), 200)
                ));
                if hits.len() >= 100 {
                    break;
                }
            }
        }
    }

    if hits.is_empty() {
        Ok(format!(
            "tidak ada hasil untuk '{pattern_raw}' ({visited} file diperiksa)"
        ))
    } else {
        Ok(hits.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_keeps_head_and_tail() {
        let s = "a".repeat(100);
        let out = truncate(&s, 20);
        assert!(out.contains("80 karakter dipotong"));
        assert_eq!(truncate("pendek", 20), "pendek");
    }

    #[test]
    fn replace_once_rules() {
        assert_eq!(
            replace_once("halo dunia", "dunia", "nix").unwrap(),
            "halo nix"
        );
        assert!(replace_once("aaa", "a", "b").is_err());
        assert!(replace_once("abc", "x", "y").is_err());
        assert!(replace_once("abc", "", "y").is_err());
    }

    #[test]
    fn resolve_confines_to_root() {
        let root = std::env::temp_dir().canonicalize().unwrap();
        let ctx = Ctx::cli(root.clone(), true, false);
        assert!(resolve(&ctx, "sub/file.txt").is_ok());
        assert!(resolve(&ctx, "../keluar.txt").is_err());
        assert!(resolve(&ctx, "/etc/passwd").is_err());
        let open = Ctx::cli(root, true, true);
        assert!(resolve(&open, "/etc/passwd").is_ok());
    }
}
