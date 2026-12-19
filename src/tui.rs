//! TUI nixa (ratatui + crossterm): header model, chat streaming, log tool,
//! modal persetujuan, kotak input, status bar. Agent jalan di thread
//! pekerja; UI tetap responsif dan approval lewat channel.

use crate::{Agent, Event, VERSION};
use ratatui::{
    layout::{Constraint, Direction, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
    Frame,
};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

const MINT: Color = Color::Rgb(0, 255, 194);
const DIM: Color = Color::Rgb(140, 150, 155);
const AMBER: Color = Color::Rgb(255, 196, 0);
const RED: Color = Color::Rgb(255, 95, 95);

#[derive(Clone, PartialEq)]
enum Kind {
    User,
    Assistant,
    Tool,
    Notice,
    Error,
}

struct Msg {
    kind: Kind,
    text: String,
}

enum UiEvent {
    Agent(Event),
    Approval {
        kind: String,
        detail: String,
        reply: Sender<bool>,
    },
    TurnDone {
        agent: Box<Agent>,
        result: Result<String, String>,
    },
}

struct State {
    model: String,
    cwd: String,
    max_steps: usize,
    messages: Vec<Msg>,
    input: String,
    cursor: usize, // posisi kursor dalam karakter
    history: Vec<String>,
    hist_idx: Option<usize>,
    running: bool,
    status: String,
    step: usize,
    follow: bool,
    scroll: usize, // offset baris dari atas saat tidak follow
    pending: Option<(String, String, Sender<bool>)>,
    assistant_open: bool, // pesan assistant terakhir masih menerima delta
}

impl State {
    fn new(model: String, cwd: String, max_steps: usize) -> Self {
        Self {
            model,
            cwd,
            max_steps,
            messages: Vec::new(),
            input: String::new(),
            cursor: 0,
            history: Vec::new(),
            hist_idx: None,
            running: false,
            status: "siap".into(),
            step: 0,
            follow: true,
            scroll: 0,
            pending: None,
            assistant_open: false,
        }
    }

    fn push(&mut self, kind: Kind, text: String) {
        self.messages.push(Msg { kind, text });
        if self.messages.len() > 500 {
            self.messages.drain(0..100);
        }
        self.follow = true;
    }

    fn on_agent_event(&mut self, event: Event) {
        match event {
            Event::Delta(chunk) => {
                self.status = "menjawab".into();
                if self.assistant_open {
                    if let Some(last) = self.messages.last_mut() {
                        last.text.push_str(&chunk);
                    }
                } else {
                    self.push(Kind::Assistant, chunk);
                    self.assistant_open = true;
                }
                self.follow = true;
            }
            Event::ToolStart { name, detail } => {
                self.assistant_open = false;
                self.status = format!("tool {name}");
                self.push(Kind::Tool, format!("⚙ {name} {detail}"));
            }
            Event::ToolDone { preview } => {
                if preview.starts_with("ERROR") {
                    self.push(Kind::Error, format!("  {preview}"));
                } else if !preview.is_empty() {
                    self.push(Kind::Notice, format!("  {preview}"));
                }
            }
            Event::Notice(msg) => {
                self.assistant_open = false;
                self.push(Kind::Notice, msg);
            }
            Event::Step(n) => {
                self.step = n;
                if self.status == "siap" {
                    self.status = "berpikir".into();
                }
            }
        }
    }

    fn chat_lines(&self) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for msg in &self.messages {
            let (label, style) = match msg.kind {
                Kind::User => (
                    "nix  ",
                    Style::default().fg(MINT).add_modifier(Modifier::BOLD),
                ),
                Kind::Assistant => (
                    "nixa ",
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Kind::Tool => ("", Style::default().fg(AMBER)),
                Kind::Notice => ("", Style::default().fg(DIM)),
                Kind::Error => ("", Style::default().fg(RED)),
            };
            let body_style = match msg.kind {
                Kind::User | Kind::Assistant => Style::default().fg(Color::White),
                Kind::Tool => Style::default().fg(DIM),
                Kind::Notice => Style::default().fg(DIM),
                Kind::Error => Style::default().fg(RED),
            };
            for (i, part) in msg.text.lines().enumerate() {
                if i == 0 && !label.is_empty() {
                    lines.push(Line::from(vec![
                        Span::styled(label.to_string(), style),
                        Span::styled(part.to_string(), body_style),
                    ]));
                } else if label.is_empty() {
                    lines.push(Line::from(Span::styled(part.to_string(), body_style)));
                } else {
                    lines.push(Line::from(vec![
                        Span::raw("     "),
                        Span::styled(part.to_string(), body_style),
                    ]));
                }
            }
            if msg.kind == Kind::User || msg.kind == Kind::Assistant {
                lines.push(Line::from(""));
            }
        }
        lines
    }
}

/// Perkiraan jumlah baris hasil wrap (karakter per baris = lebar area).
fn wrapped_height(lines: &[Line], width: u16) -> usize {
    let w = width.max(1) as usize;
    lines
        .iter()
        .map(|line| {
            let len: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
            len.max(1).div_ceil(w)
        })
        .sum()
}

fn draw(frame: &mut Frame, state: &mut State) {
    let area = frame.area();
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .split(area);

    let header = Paragraph::new(Line::from(vec![
        Span::styled(
            " nixa ",
            Style::default()
                .fg(Color::Black)
                .bg(MINT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {}", state.model),
            Style::default().fg(Color::White),
        ),
        Span::styled(format!("  {}", state.cwd), Style::default().fg(DIM)),
    ]));
    frame.render_widget(header, rows[0]);

    let lines = state.chat_lines();
    let chat_height = rows[1].height.saturating_sub(1) as usize; // border atas
    let total = wrapped_height(&lines, rows[1].width);
    let bottom = total.saturating_sub(chat_height);
    let offset = if state.follow {
        bottom
    } else {
        state.scroll.min(bottom)
    };
    state.scroll = offset;
    if offset >= bottom {
        state.follow = true;
    }
    let chat = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::TOP)
                .border_style(Style::default().fg(DIM)),
        )
        .wrap(Wrap { trim: false })
        .scroll((offset.min(u16::MAX as usize) as u16, 0));
    frame.render_widget(chat, rows[1]);

    let input_line = if state.input.is_empty() {
        Line::from(vec![
            Span::styled("› ", Style::default().fg(MINT).add_modifier(Modifier::BOLD)),
            Span::styled("tulis prompt…  (/help)", Style::default().fg(DIM)),
        ])
    } else {
        Line::from(vec![
            Span::styled("› ", Style::default().fg(MINT).add_modifier(Modifier::BOLD)),
            Span::raw(state.input.clone()),
        ])
    };
    let border = if state.pending.is_some() { AMBER } else { MINT };
    let input = Paragraph::new(input_line)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(border)),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(input, rows[2]);
    if state.pending.is_none() {
        let x = rows[2].x + 3 + state.cursor as u16;
        if x < rows[2].x + rows[2].width.saturating_sub(1) {
            frame.set_cursor_position(Position {
                x,
                y: rows[2].y + 1,
            });
        }
    }

    let dot_color = if state.running { AMBER } else { MINT };
    let hint = if area.width < 60 {
        "   Esc keluar"
    } else {
        "   PgUp/PgDn scroll   Esc keluar"
    };
    let status = Paragraph::new(Line::from(vec![
        Span::styled(
            format!(" ● {}", state.status),
            Style::default().fg(dot_color),
        ),
        Span::styled(
            format!("   langkah {}/{}{hint}", state.step, state.max_steps),
            Style::default().fg(DIM),
        ),
    ]));
    frame.render_widget(status, rows[3]);

    if let Some((kind, detail, _)) = &state.pending {
        let w = area.width.saturating_sub(6).clamp(20, 56);
        let detail_lines = detail.lines().count().min(4);
        let h = (6 + detail_lines) as u16;
        let modal = Rect {
            x: area.x + area.width.saturating_sub(w) / 2,
            y: area.y + area.height.saturating_sub(h) / 2,
            width: w,
            height: h.min(area.height),
        };
        frame.render_widget(Clear, modal);
        let mut body = vec![Line::from(Span::styled(
            format!("Jalankan {kind}?"),
            Style::default().fg(AMBER).add_modifier(Modifier::BOLD),
        ))];
        for part in detail.lines().take(4) {
            body.push(Line::from(Span::styled(
                part.to_string(),
                Style::default().fg(Color::White),
            )));
        }
        body.push(Line::from(""));
        body.push(Line::from(vec![
            Span::styled(
                " [y] jalan ",
                Style::default()
                    .fg(Color::Black)
                    .bg(MINT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                " [n] batal ",
                Style::default().fg(Color::White).bg(Color::Rgb(70, 76, 80)),
            ),
        ]));
        let widget = Paragraph::new(body)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(AMBER))
                    .title(" persetujuan "),
            )
            .wrap(Wrap { trim: false });
        frame.render_widget(widget, modal);
    }
}

fn submit(state: &mut State, agent_slot: &mut Option<Agent>, tx: &Sender<UiEvent>, text: String) {
    state.push(Kind::User, text.clone());
    state.history.push(text.clone());
    state.hist_idx = None;
    state.running = true;
    state.status = "berpikir".into();
    state.step = 0;
    state.assistant_open = false;

    let mut agent = agent_slot.take().expect("agent tersedia saat idle");
    let approval_tx = tx.clone();
    agent.set_approver(Box::new(move |kind, detail| {
        let (reply_tx, reply_rx) = mpsc::channel::<bool>();
        let sent = approval_tx.send(UiEvent::Approval {
            kind: kind.to_string(),
            detail: detail.to_string(),
            reply: reply_tx,
        });
        sent.is_ok() && reply_rx.recv().unwrap_or(false)
    }));
    let event_tx = tx.clone();
    std::thread::spawn(move || {
        let result = agent.run_turn(&text, &mut |event| {
            let _ = event_tx.send(UiEvent::Agent(event));
        });
        let _ = event_tx.send(UiEvent::TurnDone {
            agent: Box::new(agent),
            result,
        });
    });
}

pub(crate) fn run(agent: Agent) -> i32 {
    use crossterm::{
        event::{
            self, DisableMouseCapture, EnableMouseCapture, Event as CtEvent, KeyCode, KeyEventKind,
            KeyModifiers, MouseEventKind,
        },
        execute,
        terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
    };
    use ratatui::backend::CrosstermBackend;
    use std::io::stdout;

    let model = agent.cfg.model.clone();
    let cwd = agent.ctx.root.display().to_string();
    let max_steps = agent.cfg.max_steps;
    let mut state = State::new(model, cwd, max_steps);
    state.push(
        Kind::Notice,
        format!("nixa {VERSION} — tulis prompt, /help untuk perintah."),
    );

    if enable_raw_mode().is_err() {
        eprintln!("error: terminal tidak mendukung raw mode; pakai --repl");
        return 1;
    }
    let mut out = stdout();
    let _ = execute!(out, EnterAlternateScreen, EnableMouseCapture);
    let backend = CrosstermBackend::new(out);
    let mut terminal = match ratatui::Terminal::new(backend) {
        Ok(t) => t,
        Err(_) => {
            let _ = disable_raw_mode();
            return 1;
        }
    };

    let (tx, rx): (Sender<UiEvent>, Receiver<UiEvent>) = mpsc::channel();
    let mut agent_slot: Option<Agent> = Some(agent);
    let mut code = 0;

    'main: loop {
        if terminal.draw(|f| draw(f, &mut state)).is_err() {
            code = 1;
            break;
        }

        // Serap kejadian dari thread pekerja.
        while let Ok(event) = rx.try_recv() {
            match event {
                UiEvent::Agent(ev) => state.on_agent_event(ev),
                UiEvent::Approval {
                    kind,
                    detail,
                    reply,
                } => {
                    state.status = "menunggu persetujuan".into();
                    state.pending = Some((kind, detail, reply));
                }
                UiEvent::TurnDone { agent, result } => {
                    agent_slot = Some(*agent);
                    state.running = false;
                    state.assistant_open = false;
                    state.status = "siap".into();
                    if let Err(e) = result {
                        state.push(Kind::Error, format!("error: {e}"));
                    }
                }
            }
        }

        let ready = event::poll(Duration::from_millis(50)).unwrap_or(false);
        if !ready {
            continue;
        }
        let ct_event = match event::read() {
            Ok(e) => e,
            Err(_) => {
                code = 1;
                break;
            }
        };

        match ct_event {
            CtEvent::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => {
                    state.follow = false;
                    state.scroll = state.scroll.saturating_sub(3);
                }
                MouseEventKind::ScrollDown => {
                    state.scroll = state.scroll.saturating_add(3);
                }
                _ => (),
            },
            CtEvent::Key(key) if key.kind != KeyEventKind::Release => {
                // Modal persetujuan menelan semua tombol.
                if let Some((_, _, reply)) = state.pending.take() {
                    let yes = matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y'));
                    let _ = reply.send(yes);
                    state.status = if yes {
                        "menjalankan".into()
                    } else {
                        "dibatalkan".into()
                    };
                    continue 'main;
                }

                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Esc => {
                        if state.running {
                            state.push(
                                Kind::Notice,
                                "request berjalan belum bisa dibatalkan; tunggu selesai.".into(),
                            );
                        } else {
                            break 'main;
                        }
                    }
                    KeyCode::Char('c') if ctrl => {
                        if !state.running {
                            break 'main;
                        }
                    }
                    KeyCode::Enter => {
                        let text = state.input.trim().to_string();
                        if text.is_empty() || state.running {
                            continue 'main;
                        }
                        state.input.clear();
                        state.cursor = 0;
                        match text.as_str() {
                            "/exit" | "/quit" => break 'main,
                            "/clear" => {
                                state.messages.clear();
                                if let Some(agent) = agent_slot.as_mut() {
                                    agent.reset();
                                }
                                state.push(Kind::Notice, "riwayat dibersihkan.".into());
                            }
                            "/model" => {
                                let msg = format!("model: {}", state.model);
                                state.push(Kind::Notice, msg);
                            }
                            "/help" => {
                                state.push(
                                    Kind::Notice,
                                    "/clear bersihkan riwayat · /model model aktif · /exit keluar · PgUp/PgDn scroll".into(),
                                );
                            }
                            _ => submit(&mut state, &mut agent_slot, &tx, text),
                        }
                    }
                    KeyCode::Backspace => {
                        if state.cursor > 0 {
                            state.cursor -= 1;
                            let byte = char_to_byte(&state.input, state.cursor);
                            state.input.remove(byte);
                        }
                    }
                    KeyCode::Delete => {
                        if state.cursor < state.input.chars().count() {
                            let byte = char_to_byte(&state.input, state.cursor);
                            state.input.remove(byte);
                        }
                    }
                    KeyCode::Left => state.cursor = state.cursor.saturating_sub(1),
                    KeyCode::Right => {
                        state.cursor = (state.cursor + 1).min(state.input.chars().count())
                    }
                    KeyCode::Home => state.cursor = 0,
                    KeyCode::End => state.cursor = state.input.chars().count(),
                    KeyCode::Up => {
                        if !state.history.is_empty() {
                            let idx = match state.hist_idx {
                                None => state.history.len() - 1,
                                Some(i) => i.saturating_sub(1),
                            };
                            state.hist_idx = Some(idx);
                            state.input = state.history[idx].clone();
                            state.cursor = state.input.chars().count();
                        }
                    }
                    KeyCode::Down => {
                        if let Some(i) = state.hist_idx {
                            if i + 1 < state.history.len() {
                                state.hist_idx = Some(i + 1);
                                state.input = state.history[i + 1].clone();
                            } else {
                                state.hist_idx = None;
                                state.input.clear();
                            }
                            state.cursor = state.input.chars().count();
                        }
                    }
                    KeyCode::PageUp => {
                        state.follow = false;
                        state.scroll = state.scroll.saturating_sub(10);
                    }
                    KeyCode::PageDown => {
                        state.scroll = state.scroll.saturating_add(10);
                        // follow diaktifkan lagi oleh draw saat mentok bawah
                        // hanya bila user menekan End di chat kosong; sederhana:
                        // biarkan offset, draw meng-clamp ke bottom.
                    }
                    KeyCode::Char(c) if !ctrl => {
                        let byte = char_to_byte(&state.input, state.cursor);
                        state.input.insert(byte, c);
                        state.cursor += 1;
                        state.hist_idx = None;
                    }
                    _ => (),
                }
            }
            _ => (),
        }
    }

    let _ = disable_raw_mode();
    let _ = execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture
    );
    code
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

/// Render keadaan contoh ke teks (untuk test & pratinjau tanpa tty).
#[cfg(test)]
fn dump_text(width: u16, height: u16) -> String {
    use ratatui::{backend::TestBackend, Terminal};
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("terminal test");
    let mut state = State::new("model-test".into(), "~/proyek".into(), 16);
    state.push(Kind::User, "perbaiki error build ini".into());
    state.push(Kind::Assistant, "Siap, kucek dulu errornya.".into());
    state.push(Kind::Tool, "⚙ shell cargo build".into());
    state.running = true;
    state.status = "menunggu persetujuan".into();
    let (reply_tx, _reply_rx) = mpsc::channel::<bool>();
    state.pending = Some((
        "shell".into(),
        "cargo build 2>&1 | head -50".into(),
        reply_tx,
    ));
    terminal.draw(|f| draw(f, &mut state)).expect("draw test");
    let buffer = terminal.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..height {
        for x in 0..width {
            out.push_str(buffer[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_tui_memuat_modal_persetujuan() {
        let text = dump_text(44, 30);
        assert!(text.contains("nixa"), "header hilang:\n{text}");
        assert!(text.contains("persetujuan"), "modal hilang:\n{text}");
        assert!(text.contains("[y] jalan"), "tombol y hilang:\n{text}");
        assert!(text.contains("tulis prompt"), "input hilang:\n{text}");
    }
}
