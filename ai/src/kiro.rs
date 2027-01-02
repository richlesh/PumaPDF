// SPDX-License-Identifier: AGPL-3.0-or-later
//! Runs `kiro-cli chat --no-interactive` as a child process.
//!
//! The prompt goes in through stdin. The API key, if any, goes in `KIRO_API_KEY` in the
//! child's environment, never on the command line. Images are written as PNG files to a
//! private temporary directory that is the child's working directory, and Kiro reads them
//! with its `read_file` tool, which is the only tool it is allowed to run.
use crate::{AiConfig, Error, PngBytes, Result};
use serde_json::Value;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const STDERR_TAIL_CHARS: usize = 2000;

/// Finds the kiro-cli binary: the explicit path, else `KIRO_CHAT_CLI_BIN`, else
/// `~/.local/bin`, else `PATH`.
pub fn resolve_binary(explicit: &str) -> Result<PathBuf> {
    let explicit = explicit.trim();
    if !explicit.is_empty() {
        let p = PathBuf::from(explicit);
        return if is_executable(&p) {
            Ok(p)
        } else {
            Err(Error::Cli(format!("kiro-cli was not found at {explicit}")))
        };
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(v) = std::env::var_os("KIRO_CHAT_CLI_BIN").filter(|v| !v.is_empty()) {
        candidates.push(v.into());
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        candidates.push(Path::new(&home).join(".local/bin/kiro-cli"));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            candidates.push(dir.join("kiro-cli"));
            candidates.push(dir.join("kiro-cli.exe"));
        }
    }
    candidates
        .into_iter()
        .find(|p| is_executable(p))
        .ok_or_else(|| {
            Error::Cli(
                "kiro-cli was not found. Install Kiro CLI or set its path in the AI settings."
                    .into(),
            )
        })
}

fn is_executable(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// A private directory removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self> {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "pumapdf-kiro-{}-{}-{nanos}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&dir).map_err(|e| Error::Cli(format!("temporary folder: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(Self(dir))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Arguments after the binary name.
pub(crate) fn build_args(model: &str, with_tools: bool) -> Vec<String> {
    let mut a: Vec<String> = [
        "chat",
        "--v3",
        "--no-interactive",
        "--workspace-trust",
        "untrusted",
        "--output-format",
        "stream-json",
    ]
    .map(String::from)
    .to_vec();
    // Only reading the attached images is allowed; with no images, no tools at all.
    a.push(format!(
        "--trust-tools={}",
        if with_tools { "read_file" } else { "" }
    ));
    if !model.is_empty() {
        a.push("--model".into());
        a.push(model.into());
    }
    a
}

/// Builds the one prompt Kiro receives.
pub(crate) fn build_prompt(system: &str, user_text: &str, image_names: &[String]) -> String {
    let mut p = String::new();
    if !system.trim().is_empty() {
        p.push_str("<instructions>\n");
        p.push_str(system);
        p.push_str("\n</instructions>\n\n");
    }
    p.push_str(user_text);
    if !image_names.is_empty() {
        p.push_str("\n\nThe image file(s) for this request are in the current folder: ");
        p.push_str(&image_names.join(", "));
        p.push_str(". Open each one with read_file and look at it. Use no other tool.");
    }
    p
}

/// Runs one prompt and returns the reply text.
pub(crate) fn chat(
    cfg: &AiConfig,
    key: &str,
    system: &str,
    user_text: &str,
    images: &[PngBytes],
) -> Result<String> {
    let bin = resolve_binary(&cfg.cli_path)?;
    let dir = TempDir::new()?;
    let mut names = Vec::new();
    for (i, png) in images.iter().enumerate() {
        let name = format!("image-{}.png", i + 1);
        std::fs::write(dir.0.join(&name), png)
            .map_err(|e| Error::Cli(format!("temporary image: {e}")))?;
        names.push(name);
    }
    let prompt = build_prompt(system, user_text, &names);
    let args = build_args(cfg.effective_model(), !names.is_empty());

    let mut cmd = Command::new(&bin);
    cmd.args(&args)
        .current_dir(&dir.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if !key.is_empty() {
        cmd.env("KIRO_API_KEY", key);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::Cli(format!("could not start {}: {e}", bin.display())))?;

    // Feed stdin and drain both pipes on their own threads so none can block the others.
    let mut stdin = child.stdin.take().expect("piped");
    let writer = std::thread::spawn(move || {
        // The child may exit early; its exit status and stderr are reported below.
        let _ = stdin.write_all(prompt.as_bytes());
    });
    let mut out = child.stdout.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let mut err = child.stderr.take().expect("piped");
    let err_reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });

    let limit = Duration::from_secs(cfg.timeout_secs.max(1));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() >= limit => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Transport(format!(
                    "kiro-cli did not finish within {} seconds",
                    limit.as_secs()
                )));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(Error::Cli(e.to_string())),
        }
    };
    let _ = writer.join();
    let stdout = reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();

    let parsed = parse_stream(&stdout);
    if parsed.finished && parsed.status.as_deref() == Some("success") {
        return Ok(parsed.text());
    }
    let detail = parsed
        .error
        .clone()
        .unwrap_or_else(|| tail(stderr.trim(), STDERR_TAIL_CHARS));
    let mut msg = format!("kiro-cli failed (exit {}", status.code().unwrap_or(-1));
    if let Some(s) = &parsed.status {
        msg.push_str(", ");
        msg.push_str(s);
    }
    msg.push(')');
    if !detail.is_empty() {
        msg.push_str(": ");
        msg.push_str(&detail);
    }
    Err(Error::Cli(msg))
}

fn tail(s: &str, max_chars: usize) -> String {
    let n = s.chars().count();
    s.chars().skip(n.saturating_sub(max_chars)).collect()
}

#[derive(Default, Debug)]
pub(crate) struct Parsed {
    pub finished: bool,
    pub status: Option<String>,
    pub error: Option<String>,
    final_text: Option<String>,
    chunks: String,
}

impl Parsed {
    fn text(&self) -> String {
        self.final_text
            .clone()
            .unwrap_or_else(|| self.chunks.clone())
    }
}

/// Reads kiro-cli's JSON Lines events. Unknown events and malformed lines are ignored.
pub(crate) fn parse_stream(stdout: &str) -> Parsed {
    let mut p = Parsed::default();
    for line in stdout.lines() {
        if !line.starts_with('{') {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let data = &ev["data"];
        match ev["type"].as_str() {
            Some("runFinished") => {
                p.finished = true;
                p.status = data["status"].as_str().map(String::from);
                p.final_text = data["finalText"].as_str().map(String::from);
                p.error = data["error"]
                    .as_str()
                    .or_else(|| data["error"]["message"].as_str())
                    .map(String::from);
            }
            Some("sessionUpdate") => {
                let u = &data["update"];
                if u["sessionUpdate"] == "agent_message_chunk" {
                    if let Some(t) = u["content"]["text"].as_str() {
                        p.chunks.push_str(t);
                    }
                }
            }
            _ => {}
        }
    }
    p
}

/// Lists model ids from `kiro-cli chat --list-models -f json`.
pub fn list_models(cli_path: &str) -> Result<Vec<String>> {
    let bin = resolve_binary(cli_path)?;
    let mut child = Command::new(&bin)
        .args(["chat", "--list-models", "-f", "json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Error::Cli(format!("could not start {}: {e}", bin.display())))?;
    let mut out = child.stdout.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > Duration::from_secs(30) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Cli("kiro-cli --list-models timed out".into()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(Error::Cli(e.to_string())),
        }
    }
    parse_models(&reader.join().unwrap_or_default())
}

pub(crate) fn parse_models(out: &str) -> Result<Vec<String>> {
    let v: Value = serde_json::from_str(out.trim()).map_err(|e| Error::Parse(e.to_string()))?;
    let models = v["models"]
        .as_array()
        .ok_or_else(|| Error::Parse("no model list".into()))?;
    Ok(models
        .iter()
        .filter_map(|m| m["model_id"].as_str().map(String::from))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_hide_nothing_secret_and_limit_tools() {
        let a = build_args("", false);
        assert!(a.contains(&"--trust-tools=".to_string()));
        assert!(!a.contains(&"--model".to_string()));
        let a = build_args("auto", true);
        assert!(a.contains(&"--trust-tools=read_file".to_string()));
        assert!(a.windows(2).any(|w| w == ["--model", "auto"]));
    }

    #[test]
    fn prompt_lists_images() {
        let p = build_prompt("be brief", "Transcribe.", &["image-1.png".into()]);
        assert!(p.starts_with("<instructions>\nbe brief\n</instructions>"));
        assert!(p.contains("image-1.png"));
        assert_eq!(build_prompt("", "hi", &[]), "hi");
    }

    #[test]
    fn stream_final_text_then_chunks() {
        let s = "noise\n{\"type\":\"sessionUpdate\",\"data\":{\"update\":{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"text\":\"ab\"}}}}\n{\"type\":\"runFinished\",\"data\":{\"status\":\"success\",\"finalText\":\"abc\"}}\n";
        let p = parse_stream(s);
        assert!(p.finished);
        assert_eq!(p.text(), "abc");
        let p = parse_stream(&s.replace("\"finalText\":\"abc\"", "\"x\":1"));
        assert_eq!(p.text(), "ab");
    }

    #[test]
    fn stream_error() {
        let p = parse_stream(
            "{\"type\":\"runFinished\",\"data\":{\"status\":\"error\",\"error\":{\"message\":\"boom\"}}}",
        );
        assert_eq!(p.status.as_deref(), Some("error"));
        assert_eq!(p.error.as_deref(), Some("boom"));
    }

    #[test]
    fn model_list() {
        let ids = parse_models(r#"{"models":[{"model_id":"auto"},{"model_id":"x"}]}"#).unwrap();
        assert_eq!(ids, ["auto", "x"]);
        assert!(parse_models("nope").is_err());
    }
}
