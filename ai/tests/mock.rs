// SPDX-License-Identifier: AGPL-3.0-or-later
//! Tests against a hand-rolled HTTP server on 127.0.0.1. No real network.
use pumapdf_ai::{AiClient, AiConfig, Error, Provider};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc::{channel, Receiver};
use std::thread;
use std::time::Duration;

struct Req {
    path: String,
    headers: Vec<(String, String)>,
    body: Value,
}

impl Req {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Serves one canned `(status, body)` per entry, in order, then stops. `delay` is applied
/// before each reply. Returns the base URL and a channel of the requests received.
fn serve(replies: Vec<(u16, String)>, delay: Duration) -> (String, Receiver<Req>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = channel();
    thread::spawn(move || {
        for (status, body) in replies {
            let Ok((mut s, _)) = listener.accept() else {
                return;
            };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let (head_end, len) = loop {
                let n = s.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..p]).to_lowercase();
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    break (p + 4, len);
                }
            };
            while buf.len() < head_end + len {
                let n = s.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            let mut lines = head.lines();
            let path = lines
                .next()
                .unwrap_or("")
                .split(' ')
                .nth(1)
                .unwrap_or("")
                .to_string();
            let headers = lines
                .filter_map(|l| l.split_once(':'))
                .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                .collect();
            let parsed = serde_json::from_slice(&buf[head_end..]).unwrap_or(Value::Null);
            let _ = tx.send(Req {
                path,
                headers,
                body: parsed,
            });
            thread::sleep(delay);
            let resp = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes());
        }
    });
    (url, rx)
}

fn openai_reply(text: &str) -> (u16, String) {
    (
        200,
        json!({"choices": [{"message": {"role": "assistant", "content": text}}]}).to_string(),
    )
}

fn anthropic_reply(text: &str) -> (u16, String) {
    (
        200,
        json!({"content": [{"type": "text", "text": text}]}).to_string(),
    )
}

fn cfg(provider: Provider, url: String, key: &str) -> AiConfig {
    AiConfig {
        provider,
        base_url: url,
        model: "test-model".into(),
        api_key: key.into(),
        cli_path: String::new(),
        timeout_secs: 5,
    }
}

#[test]
fn openai_text_request_shape() {
    let (url, rx) = serve(vec![openai_reply("hi")], Duration::ZERO);
    let c = AiClient::new(cfg(
        Provider::OpenAiCompatible,
        format!("{url}/v1/"),
        "sk-test",
    ))
    .unwrap();
    assert_eq!(c.chat("sys", "hello", &[]).unwrap(), "hi");
    let r = rx.recv().unwrap();
    assert_eq!(r.path, "/v1/chat/completions");
    assert_eq!(r.header("authorization"), Some("Bearer sk-test"));
    assert_eq!(r.body["model"], "test-model");
    assert_eq!(
        r.body["messages"][0],
        json!({"role": "system", "content": "sys"})
    );
    assert_eq!(
        r.body["messages"][1],
        json!({"role": "user", "content": "hello"})
    );
}

#[test]
fn openai_image_parts_and_keyless() {
    let (url, rx) = serve(vec![openai_reply("ok")], Duration::ZERO);
    let c = AiClient::new(cfg(Provider::OpenAiCompatible, url, "")).unwrap();
    c.chat("s", "look", &[vec![1, 2, 3]]).unwrap();
    let r = rx.recv().unwrap();
    assert_eq!(r.path, "/chat/completions");
    assert!(r.header("authorization").is_none());
    let parts = &r.body["messages"][1]["content"];
    assert_eq!(parts[0], json!({"type": "text", "text": "look"}));
    assert_eq!(parts[1]["type"], "image_url");
    assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,AQID");
}

#[test]
fn anthropic_request_shape_and_parsing() {
    let reply = (
        200,
        json!({"content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}]})
            .to_string(),
    );
    let (url, rx) = serve(vec![reply], Duration::ZERO);
    let c = AiClient::new(cfg(Provider::Anthropic, url, "ak-test")).unwrap();
    assert_eq!(c.chat("sys", "look", &[vec![1, 2, 3]]).unwrap(), "ab");
    let r = rx.recv().unwrap();
    assert_eq!(r.path, "/v1/messages");
    assert_eq!(r.header("x-api-key"), Some("ak-test"));
    assert_eq!(r.header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(r.body["model"], "test-model");
    assert_eq!(r.body["system"], "sys");
    assert!(r.body["max_tokens"].as_u64().unwrap() > 0);
    let parts = &r.body["messages"][0]["content"];
    assert_eq!(
        parts[0],
        json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AQID"}})
    );
    assert_eq!(parts[1], json!({"type": "text", "text": "look"}));
}

#[test]
fn anthropic_requires_key() {
    // The environment may supply one; only assert when it does not.
    if std::env::var("PUMAPDF_AI_KEY").is_err() && std::env::var("ANTHROPIC_API_KEY").is_err() {
        let e = AiClient::new(cfg(Provider::Anthropic, "http://127.0.0.1:1".into(), "")).err();
        assert!(matches!(e, Some(Error::MissingKey(_))));
    }
}

#[test]
fn http_error_carries_status_and_message_not_key() {
    let body = json!({"error": {"message": "bad key"}}).to_string();
    let (url, _rx) = serve(vec![(401, body)], Duration::ZERO);
    let c = AiClient::new(cfg(Provider::OpenAiCompatible, url, "sk-secret")).unwrap();
    let e = c.chat("s", "u", &[]).unwrap_err();
    match &e {
        Error::Http { status, message } => {
            assert_eq!(*status, 401);
            assert_eq!(message, "bad key");
        }
        other => panic!("{other:?}"),
    }
    assert!(!e.to_string().contains("sk-secret"));
}

#[test]
fn malformed_and_empty_responses() {
    let (url, _rx) = serve(
        vec![
            (200, "not json".into()),
            (200, json!({"choices": []}).to_string()),
            openai_reply("  "),
        ],
        Duration::ZERO,
    );
    let c = AiClient::new(cfg(Provider::OpenAiCompatible, url, "k")).unwrap();
    assert!(matches!(c.chat("s", "u", &[]), Err(Error::Parse(_))));
    assert!(matches!(c.chat("s", "u", &[]), Err(Error::Parse(_))));
    assert!(matches!(c.chat("s", "u", &[]), Err(Error::Empty)));
}

#[test]
fn timeout_is_a_transport_error() {
    let (url, _rx) = serve(vec![openai_reply("late")], Duration::from_millis(3000));
    let mut config = cfg(Provider::OpenAiCompatible, url, "k");
    config.timeout_secs = 1;
    let c = AiClient::new(config).unwrap();
    assert!(matches!(c.chat("s", "u", &[]), Err(Error::Transport(_))));
}

#[test]
fn connection_refused_is_a_transport_error() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    let c = AiClient::new(cfg(Provider::OpenAiCompatible, url, "k")).unwrap();
    assert!(matches!(c.chat("s", "u", &[]), Err(Error::Transport(_))));
}

#[test]
fn clean_markdown_chunks_and_joins() {
    let md = "# One\n\naaaa aaaa\n\n# Two\n\nbbbb bbbb\n\n# Three\n\ncccc cccc";
    // Echo-style replies: the model wraps its answer in a fence, which must be stripped.
    let (url, rx) = serve(
        vec![
            openai_reply("```markdown\n# One\n\nAAAA\n```"),
            openai_reply("# Two\n\nBBBB"),
            openai_reply("# Three\n\nCCCC"),
        ],
        Duration::ZERO,
    );
    let c = AiClient::new(cfg(Provider::OpenAiCompatible, url, "k")).unwrap();
    let out = c.clean_markdown_chunked(md, 20).unwrap();
    assert_eq!(out, "# One\n\nAAAA\n\n# Two\n\nBBBB\n\n# Three\n\nCCCC");
    let sent: Vec<String> = (0..3)
        .map(|_| {
            rx.recv().unwrap().body["messages"][1]["content"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert!(sent[0].contains("# One") && !sent[0].contains("# Two"));
    assert!(sent[2].contains("cccc cccc"));
}

#[test]
fn table_and_formula_tasks() {
    let (url, rx) = serve(
        vec![
            openai_reply("| a | b |\n|---|---|\n| 1 | 2 |"),
            openai_reply("$$\\frac{a}{b}$$"),
            anthropic_reply("x"),
        ],
        Duration::ZERO,
    );
    let c = AiClient::new(cfg(Provider::OpenAiCompatible, url, "k")).unwrap();
    assert!(c
        .table_to_markdown(&[9], Some("a b 1 2"))
        .unwrap()
        .starts_with("| a | b |"));
    let r = rx.recv().unwrap();
    let text = r.body["messages"][1]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(text.contains("a b 1 2"));
    assert_eq!(c.formula_to_latex(&[9]).unwrap(), "\\frac{a}{b}");
    // ocr_page sends the image; the odd reply shape here is a parse error, not a panic.
    assert!(c.ocr_page(&[9]).is_err());
}

// ---- Kiro CLI, against a fake `kiro-cli` shell script ----

#[cfg(unix)]
mod kiro {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    /// Writes a script that records its arguments, stdin, KIRO_API_KEY and the image it was
    /// given into `dir`, then prints `output`.
    fn fake(dir: &Path, output: &str) -> PathBuf {
        let path = dir.join("kiro-cli");
        let script = format!(
            "#!/bin/sh\necho \"$@\" > '{d}/args'\ncat > '{d}/stdin'\necho \"$KIRO_API_KEY\" > '{d}/key'\nls > '{d}/ls'\ncat <<'EOF'\n{output}\nEOF\n",
            d = dir.display()
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pumapdf-ai-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn kiro_cfg(bin: &Path, key: &str, model: &str) -> AiConfig {
        AiConfig {
            provider: Provider::KiroCli,
            cli_path: bin.display().to_string(),
            api_key: key.into(),
            model: model.into(),
            timeout_secs: 10,
            ..AiConfig::default()
        }
    }

    const OK: &str = r##"{"type":"runFinished","data":{"status":"success","finalText":"# Page"}}"##;

    #[test]
    fn kiro_text_request() {
        let d = scratch("text");
        let bin = fake(&d, OK);
        let c = AiClient::new(kiro_cfg(&bin, "ksk-secret", "")).unwrap();
        assert_eq!(c.chat("sys", "hello", &[]).unwrap(), "# Page");
        let args = std::fs::read_to_string(d.join("args")).unwrap();
        assert!(
            args.contains("--no-interactive")
                && args.contains("--trust-tools=")
                && !args.contains("read_file"),
            "{args}"
        );
        assert!(!args.contains("--model"));
        assert!(
            !args.contains("ksk-secret"),
            "key must not be on the command line"
        );
        let stdin = std::fs::read_to_string(d.join("stdin")).unwrap();
        assert!(stdin.contains("sys") && stdin.contains("hello"));
        assert_eq!(
            std::fs::read_to_string(d.join("key")).unwrap().trim(),
            "ksk-secret"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn kiro_image_goes_to_a_temp_file_that_is_removed() {
        let d = scratch("image");
        let bin = fake(&d, OK);
        let c = AiClient::new(kiro_cfg(&bin, "", "auto")).unwrap();
        c.ocr_page(b"\x89PNGfake").unwrap();
        let args = std::fs::read_to_string(d.join("args")).unwrap();
        assert!(
            args.contains("--trust-tools=read_file") && args.contains("--model auto"),
            "{args}"
        );
        assert!(std::fs::read_to_string(d.join("ls"))
            .unwrap()
            .contains("image-1.png"));
        assert!(std::fs::read_to_string(d.join("stdin"))
            .unwrap()
            .contains("image-1.png"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn kiro_failure_is_reported() {
        let d = scratch("fail");
        let bin = fake(
            &d,
            r#"{"type":"runFinished","data":{"status":"error","error":{"message":"not logged in"}}}"#,
        );
        let c = AiClient::new(kiro_cfg(&bin, "", "")).unwrap();
        let e = c.chat("s", "u", &[]).unwrap_err();
        assert!(matches!(e, Error::Cli(_)), "{e:?}");
        assert!(e.to_string().contains("not logged in"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn kiro_missing_binary() {
        let mut cfg = kiro_cfg(Path::new("/nonexistent/kiro-cli"), "", "");
        cfg.timeout_secs = 2;
        let c = AiClient::new(cfg).unwrap();
        assert!(matches!(c.chat("s", "u", &[]), Err(Error::Cli(_))));
    }
}
