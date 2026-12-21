//! Integration test: mock endpoint OpenAI-compatible di localhost.
//! Test 1: respons JSON biasa (gateway mengabaikan stream) meminta tool
//! shell, lalu jawaban final. Test 2: SSE streaming dengan fragmen
//! tool_call terpotong-potong. Keduanya memastikan harness benar-benar
//! menjalankan shell dan mengirim hasilnya balik.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;

fn read_request(stream: &std::net::TcpStream) -> String {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body).unwrap();
    String::from_utf8_lossy(&body).into_owned()
}

/// Jalankan mock server yang membalas `responses` berurutan.
/// Kembalikan (alamat, penerima body request).
fn spawn_mock(responses: Vec<(&'static str, String)>) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for (content_type, body) in responses {
            let (mut stream, _) = listener.accept().unwrap();
            tx.send(read_request(&stream)).unwrap();
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
        }
    });
    (addr, rx)
}

fn run_nixa(addr: &str, prompt: &str) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_nixa"))
        .args([
            "--yes",
            "--base-url",
            &format!("http://{addr}/v1"),
            "--model",
            "model-test",
            prompt,
        ])
        .env("NIXA_API_KEY", "test-key")
        .output()
        .unwrap()
}

#[test]
fn agent_loop_json_biasa_menjalankan_tool() {
    let (addr, rx) = spawn_mock(vec![
        (
            "application/json",
            r#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call1","type":"function","function":{"name":"shell","arguments":"{\"command\":\"echo halo-nixa\"}"}}]}}]}"#
                .to_string(),
        ),
        (
            "application/json",
            r#"{"choices":[{"message":{"role":"assistant","content":"selesai: halo-nixa"}}]}"#
                .to_string(),
        ),
    ]);

    let output = run_nixa(&addr, "jalankan echo halo-nixa");
    let _req1 = rx.recv().unwrap();
    let req2 = rx.recv().unwrap();

    assert!(
        output.status.success(),
        "exit gagal: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("selesai: halo-nixa"), "stdout: {stdout}");
    assert!(
        req2.contains("halo-nixa") && req2.contains("tool_call_id"),
        "request kedua harus memuat hasil tool: {req2}"
    );
}

#[test]
fn agent_loop_streaming_sse_merakit_fragmen() {
    let sse1 = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"kucek \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call1\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"echo \"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"halo-stream\\\"}\"}}]}}]}\n\n",
        "data: [DONE]\n\n"
    )
    .to_string();
    let sse2 = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"selesai \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"stream\"}}]}\n\n",
        "data: [DONE]\n\n"
    )
    .to_string();
    let (addr, rx) = spawn_mock(vec![
        ("text/event-stream", sse1),
        ("text/event-stream", sse2),
    ]);

    let output = run_nixa(&addr, "jalankan echo halo-stream");
    let req1 = rx.recv().unwrap();
    let req2 = rx.recv().unwrap();

    assert!(
        output.status.success(),
        "exit gagal: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        req1.contains("\"stream\":true"),
        "request harus streaming: {req1}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("kucek"), "delta awal hilang: {stdout}");
    assert!(
        stdout.contains("selesai stream"),
        "delta final hilang: {stdout}"
    );
    assert!(
        req2.contains("halo-stream") && req2.contains("tool_call_id"),
        "hasil tool dari fragmen SSE harus terkirim balik: {req2}"
    );
}
