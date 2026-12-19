//! nixa — agent harness CLI kecil berbahasa Rust.
//! Satu binary untuk Termux dan VPS Linux, ngobrol ke endpoint
//! OpenAI-compatible (default 9router), tool lokal dengan persetujuan user.
//! Interaktif = TUI (ratatui) dengan streaming; `--repl` untuk mode polos.

mod api;
mod tools;
mod tui;

use serde_json::{json, Value};
use std::io::{IsTerminal, Read, Write};

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
const MAX_HISTORY_CHARS: usize = 160_000;

/// Kejadian selama satu putaran agent, untuk ditampilkan CLI maupun TUI.
pub(crate) enum Event {
    /// Potongan teks jawaban (streaming).
    Delta(String),
    ToolStart {
        name: String,
        detail: String,
    },
    ToolDone {
        preview: String,
    },
    Notice(String),
    Step(usize),
}

pub(crate) struct Config {
    pub(crate) base_url: String,
    pub(crate) api_key: String,
    pub(crate) model: String,
    pub(crate) max_steps: usize,
    pub(crate) timeout_secs: u64,
    pub(crate) yes: bool,
    pub(crate) allow_outside: bool,
    pub(crate) streaming: bool,
    pub(crate) force_repl: bool,
    pub(crate) list_models: bool,
    pub(crate) system: Option<String>,
    pub(crate) prompt: Option<String>,
}

fn env_or(key: &str, fallback: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| fallback.to_string())
}

/// Baca file konfigurasi sederhana `KEY=VALUE` (satu per baris, `#` komentar).
/// Path: env NIXA_CONFIG, atau ~/.config/nixa/config.
fn load_config_file() -> std::collections::HashMap<String, String> {
    let path = match std::env::var("NIXA_CONFIG") {
        Ok(p) => std::path::PathBuf::from(p),
        Err(_) => match std::env::var("HOME") {
            Ok(home) => std::path::PathBuf::from(home).join(".config/nixa/config"),
            Err(_) => return Default::default(),
        },
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => parse_config_str(&text),
        Err(_) => Default::default(),
    }
}

fn parse_config_str(text: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let value = value.trim().trim_matches('"').trim_matches('\'');
            map.insert(key.trim().to_ascii_uppercase(), value.to_string());
        }
    }
    map
}

fn print_help() {
    println!(
        "nixa {VERSION} — agent harness CLI (Rust, minim memory)\n\
         \n\
         Pakai:\n\
         \x20 nixa [opsi] \"prompt\"     mode sekali jalan (streaming)\n\
         \x20 nixa [opsi]              TUI interaktif\n\
         \x20 nixa --repl              REPL polos tanpa TUI\n\
         \x20 echo \"prompt\" | nixa --yes   prompt dari stdin\n\
         \n\
         Opsi:\n\
         \x20 --model <nama>        model (env NIXA_MODEL; kosong = deteksi\n\
         \x20                       otomatis dari GET /models endpoint)\n\
         \x20 --base-url <url>      endpoint OpenAI-compatible (env NIXA_BASE_URL,\n\
         \x20                       default {DEFAULT_BASE_URL})\n\
         \x20 --yes                 setujui shell/tulis file tanpa tanya\n\
         \x20 --allow-outside       izinkan file tool di luar direktori kerja\n\
         \x20 --no-stream           matikan streaming (env NIXA_STREAM=0)\n\
         \x20 --list-models         daftar model di endpoint lalu keluar\n\
         \x20 --max-steps <n>       maks putaran tool per prompt (default 16)\n\
         \x20 --system <teks>       system prompt tambahan\n\
         \x20 -h, --help            bantuan ini\n\
         \x20 -V, --version         versi\n\
         \n\
         Env: NIXA_API_KEY (atau OPENAI_API_KEY), NIXA_MODEL, NIXA_BASE_URL,\n\
         \x20    atau file ~/.config/nixa/config (BASE_URL=, API_KEY=, MODEL=)\n\
         \x20    NIXA_MAX_STEPS, NIXA_TIMEOUT_SECS, NIXA_STREAM\n\
         \n\
         TUI/REPL: /help /clear /model /exit — Esc keluar, PgUp/PgDn scroll"
    );
}

fn parse_args() -> Result<Option<Config>, String> {
    let file_cfg = load_config_file();
    let pick = |env_key: &str, file_keys: &[&str], fallback: &str| -> String {
        if let Ok(v) = std::env::var(env_key) {
            return v;
        }
        for k in file_keys {
            if let Some(v) = file_cfg.get(*k) {
                return v.clone();
            }
        }
        fallback.to_string()
    };
    let mut cfg = Config {
        base_url: pick(
            "NIXA_BASE_URL",
            &["BASE_URL", "NIXA_BASE_URL"],
            DEFAULT_BASE_URL,
        ),
        api_key: std::env::var("NIXA_API_KEY")
            .or_else(|_| std::env::var("OPENAI_API_KEY"))
            .unwrap_or_else(|_| {
                file_cfg
                    .get("API_KEY")
                    .or_else(|| file_cfg.get("NIXA_API_KEY"))
                    .cloned()
                    .unwrap_or_default()
            }),
        // Kosong = deteksi otomatis dari /models saat mulai.
        model: pick("NIXA_MODEL", &["MODEL", "NIXA_MODEL"], ""),
        max_steps: env_or("NIXA_MAX_STEPS", "16").parse().unwrap_or(16),
        timeout_secs: env_or("NIXA_TIMEOUT_SECS", "180").parse().unwrap_or(180),
        yes: false,
        allow_outside: false,
        streaming: env_or("NIXA_STREAM", "1") != "0",
        force_repl: false,
        list_models: false,
        system: None,
        prompt: None,
    };

    let mut words: Vec<String> = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("nixa {VERSION}");
                return Ok(None);
            }
            "--yes" | "-y" => cfg.yes = true,
            "--allow-outside" => cfg.allow_outside = true,
            "--no-stream" => cfg.streaming = false,
            "--repl" => cfg.force_repl = true,
            "--list-models" => cfg.list_models = true,
            "--tui" => cfg.force_repl = false,
            "--model" => cfg.model = it.next().ok_or("--model butuh nilai")?,
            "--base-url" => cfg.base_url = it.next().ok_or("--base-url butuh nilai")?,
            "--system" => cfg.system = Some(it.next().ok_or("--system butuh nilai")?),
            "--max-steps" => {
                cfg.max_steps = it
                    .next()
                    .ok_or("--max-steps butuh nilai")?
                    .parse()
                    .map_err(|_| "--max-steps harus angka")?
            }
            _ if arg.starts_with("--model=") => cfg.model = arg[8..].to_string(),
            _ if arg.starts_with("--base-url=") => cfg.base_url = arg[11..].to_string(),
            _ if arg.starts_with('-') && arg.len() > 1 => {
                return Err(format!("opsi tidak dikenal: {arg} (lihat --help)"))
            }
            _ => words.push(arg),
        }
    }
    if !words.is_empty() {
        cfg.prompt = Some(words.join(" "));
    }
    Ok(Some(cfg))
}

pub(crate) struct Agent {
    pub(crate) cfg: Config,
    pub(crate) ctx: tools::Ctx,
    messages: Vec<Value>,
    tools_enabled: bool,
    streaming: bool,
}

impl Agent {
    pub(crate) fn new(cfg: Config) -> Result<Self, String> {
        let root = std::env::current_dir()
            .and_then(|p| p.canonicalize())
            .map_err(|e| format!("direktori kerja tidak terbaca: {e}"))?;
        let mut system = format!(
            "Kamu nixa, agent coding yang berjalan di terminal user. \
             Direktori kerja: {}. OS: {}. \
             Gunakan tool untuk membaca file sebelum mengubahnya, buat perubahan \
             sekecil mungkin, lalu verifikasi dengan menjalankan cek/test yang relevan. \
             Jangan mengklaim berhasil tanpa bukti hasil tool. Jawab ringkas dalam \
             bahasa user. Persetujuan shell/tulis file diurus harness, bukan kamu.",
            root.display(),
            std::env::consts::OS
        );
        if let Some(extra) = &cfg.system {
            system.push_str("\n\n");
            system.push_str(extra);
        }
        let streaming = cfg.streaming;
        let ctx = tools::Ctx::cli(root, cfg.yes, cfg.allow_outside);
        Ok(Self {
            messages: vec![json!({"role": "system", "content": system})],
            cfg,
            ctx,
            tools_enabled: true,
            streaming,
        })
    }

    pub(crate) fn reset(&mut self) {
        self.messages.truncate(1);
    }

    pub(crate) fn set_approver(&mut self, approver: tools::Approver) {
        self.ctx.approver = approver;
    }

    fn trim_history(&mut self) {
        let size = |msgs: &[Value]| -> usize { msgs.iter().map(|m| m.to_string().len()).sum() };
        while self.messages.len() > 2 && size(&self.messages) > MAX_HISTORY_CHARS {
            self.messages.remove(1);
            // Buang hasil tool yatim yang pasangannya ikut terpotong.
            while self.messages.len() > 1
                && self.messages[1].get("role").and_then(Value::as_str) == Some("tool")
            {
                self.messages.remove(1);
            }
        }
    }

    pub(crate) fn run_turn(
        &mut self,
        user_text: &str,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<String, String> {
        self.messages
            .push(json!({"role": "user", "content": user_text}));
        self.trim_history();

        for step in 0..self.cfg.max_steps.max(1) {
            on_event(Event::Step(step + 1));
            let mut body = json!({
                "model": self.cfg.model,
                "messages": self.messages,
                "temperature": 0.2,
                "stream": self.streaming
            });
            if self.tools_enabled {
                body["tools"] = tools::definitions();
                body["tool_choice"] = json!("auto");
            }

            let message = if self.streaming {
                let mut delta = |text: &str| on_event(Event::Delta(text.to_string()));
                match api::chat_completion_stream(
                    &self.cfg.base_url,
                    &self.cfg.api_key,
                    self.cfg.timeout_secs,
                    &body,
                    &mut delta,
                ) {
                    Ok(m) => m,
                    Err(e) => match self.fallback(&e, on_event) {
                        true => continue,
                        false => return Err(e.to_string()),
                    },
                }
            } else {
                match api::chat_completion(
                    &self.cfg.base_url,
                    &self.cfg.api_key,
                    self.cfg.timeout_secs,
                    &body,
                ) {
                    Ok(resp) => {
                        let message =
                            resp.pointer("/choices/0/message").cloned().ok_or_else(|| {
                                format!(
                                    "respons tidak punya choices[0].message: {}",
                                    tools::truncate(&resp.to_string(), 400)
                                )
                            })?;
                        let text = extract_text(&message);
                        if !text.is_empty() {
                            on_event(Event::Delta(text));
                        }
                        message
                    }
                    Err(e) => match self.fallback(&e, on_event) {
                        true => continue,
                        false => return Err(e.to_string()),
                    },
                }
            };

            let calls: Vec<Value> = message
                .get("tool_calls")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();

            self.messages.push(message.clone());

            if calls.is_empty() {
                return Ok(extract_text(&message));
            }

            for call in &calls {
                let id = call.get("id").and_then(Value::as_str).unwrap_or("call");
                let name = call
                    .pointer("/function/name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let args = parse_tool_args(call.pointer("/function/arguments"));
                on_event(Event::ToolStart {
                    name: name.clone(),
                    detail: tools::truncate(&args.to_string(), 160),
                });
                let result = tools::execute(&mut self.ctx, &name, &args);
                let preview = result.lines().next().unwrap_or("").to_string();
                on_event(Event::ToolDone {
                    preview: tools::truncate(&preview, 140),
                });
                self.messages.push(json!({
                    "role": "tool",
                    "tool_call_id": id,
                    "content": result
                }));
            }
            self.trim_history();
        }
        Err(format!(
            "berhenti: mencapai batas {} putaran tool (naikkan --max-steps bila perlu)",
            self.cfg.max_steps
        ))
    }

    /// HTTP 400/422: coba turunkan kemampuan sekali per tingkat
    /// (lepas tool dulu, lalu lepas streaming). True = ulangi request.
    fn fallback(&mut self, e: &api::ApiError, on_event: &mut dyn FnMut(Event)) -> bool {
        if !matches!(e.status, Some(400) | Some(422)) {
            return false;
        }
        if self.tools_enabled {
            self.tools_enabled = false;
            on_event(Event::Notice(format!(
                "endpoint menolak tool ({e}); lanjut tanpa tool untuk sesi ini."
            )));
            return true;
        }
        if self.streaming {
            self.streaming = false;
            on_event(Event::Notice(format!(
                "endpoint menolak streaming ({e}); lanjut tanpa streaming."
            )));
            return true;
        }
        false
    }
}

fn parse_tool_args(raw: Option<&Value>) -> Value {
    match raw {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_else(|_| json!({})),
        Some(v) if v.is_object() => v.clone(),
        _ => json!({}),
    }
}

fn extract_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// Satu putaran mode CLI/REPL: delta dicetak langsung saat tiba.
fn run_cli_turn(agent: &mut Agent, text: &str) -> Result<(), String> {
    let mut printed = false;
    let result = agent.run_turn(text, &mut |event| match event {
        Event::Delta(chunk) => {
            print!("{chunk}");
            let _ = std::io::stdout().flush();
            printed = true;
        }
        Event::ToolStart { name, detail } => {
            if printed {
                println!();
                printed = false;
            }
            eprintln!("[tool] {name} {detail}");
        }
        Event::Notice(msg) => eprintln!("[nixa] {msg}"),
        Event::ToolDone { .. } | Event::Step(_) => (),
    });
    match result {
        Ok(answer) => {
            if printed {
                println!();
            } else if !answer.is_empty() {
                println!("{answer}");
            }
            Ok(())
        }
        Err(e) => {
            if printed {
                println!();
            }
            Err(e)
        }
    }
}

fn repl(agent: &mut Agent) -> i32 {
    eprintln!(
        "nixa {VERSION} — model {} — /help untuk perintah, /exit untuk keluar",
        agent.cfg.model
    );
    let stdin = std::io::stdin();
    loop {
        eprint!("nixa> ");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        match stdin.read_line(&mut line) {
            Ok(0) => break, // EOF
            Ok(_) => (),
            Err(e) => {
                eprintln!("error: {e}");
                return 1;
            }
        }
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        match text {
            "/exit" | "/quit" => break,
            "/clear" => {
                agent.reset();
                eprintln!("[nixa] riwayat dibersihkan");
                continue;
            }
            "/model" => {
                eprintln!("[nixa] model: {} @ {}", agent.cfg.model, agent.cfg.base_url);
                continue;
            }
            "/help" => {
                eprintln!("/clear  bersihkan riwayat\n/model  model aktif\n/exit   keluar");
                continue;
            }
            _ => (),
        }
        if let Err(e) = run_cli_turn(agent, text) {
            eprintln!("error: {e}");
        }
    }
    0
}

fn real_main() -> i32 {
    let cfg = match parse_args() {
        Ok(Some(c)) => c,
        Ok(None) => return 0,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };

    if cfg.api_key.is_empty() {
        eprintln!("[nixa] peringatan: API key kosong (env NIXA_API_KEY atau ~/.config/nixa/config); endpoint yang butuh auth akan menolak.");
    }

    let mut cfg = cfg;
    if cfg.list_models {
        return match api::list_models(&cfg.base_url, &cfg.api_key, cfg.timeout_secs) {
            Ok(ids) => {
                let chosen = api::choose_model(&ids);
                for id in &ids {
                    let mark = if Some(id) == chosen.as_ref() {
                        " *"
                    } else {
                        ""
                    };
                    println!("{id}{mark}");
                }
                if ids.is_empty() {
                    eprintln!("[nixa] endpoint tidak melaporkan model apa pun.");
                }
                0
            }
            Err(e) => {
                eprintln!("error: gagal mengambil daftar model: {e}");
                1
            }
        };
    }
    if cfg.model.is_empty() {
        match api::list_models(&cfg.base_url, &cfg.api_key, cfg.timeout_secs) {
            Ok(ids) => match api::choose_model(&ids) {
                Some(model) => {
                    eprintln!("[nixa] model terdeteksi otomatis: {model}");
                    cfg.model = model;
                }
                None => {
                    eprintln!("error: endpoint tidak melaporkan model; set NIXA_MODEL atau --model manual.");
                    return 1;
                }
            },
            Err(e) => {
                eprintln!("error: deteksi model gagal ({e}); set NIXA_MODEL atau --model manual.");
                return 1;
            }
        }
    }

    let prompt = cfg.prompt.clone();
    let force_repl = cfg.force_repl;
    let mut agent = match Agent::new(cfg) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };

    if let Some(p) = prompt {
        return match run_cli_turn(&mut agent, &p) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        };
    }

    if !std::io::stdin().is_terminal() {
        let mut buf = String::new();
        if std::io::stdin().read_to_string(&mut buf).is_err() || buf.trim().is_empty() {
            eprintln!("error: prompt kosong (lihat --help)");
            return 2;
        }
        return match run_cli_turn(&mut agent, buf.trim()) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("error: {e}");
                1
            }
        };
    }

    if force_repl {
        repl(&mut agent)
    } else {
        tui::run(agent)
    }
}

fn main() {
    std::process::exit(real_main());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_config_file_sederhana() {
        let map = parse_config_str(
            "# komentar\nBASE_URL=https://contoh.example/v1\nAPI_KEY=\"rahasia\"\nMODEL=\nbaris-rusak\n",
        );
        assert_eq!(map["BASE_URL"], "https://contoh.example/v1");
        assert_eq!(map["API_KEY"], "rahasia");
        assert_eq!(map["MODEL"], "");
        assert_eq!(map.len(), 3);
    }
}
