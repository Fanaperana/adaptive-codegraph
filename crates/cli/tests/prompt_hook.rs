//! The hook as Claude Code runs it. Exit code 2 would block the user's
//! prompt, so every input must end with success.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn hook(input: &str, env: &[(&str, &str)]) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_adaptive-codegraph-cli"))
        .arg("prompt-hook")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{input}");
    String::from_utf8(out.stdout).unwrap()
}

fn input(cwd: &Path, prompt: &str) -> String {
    serde_json::json!({ "prompt": prompt, "cwd": cwd, "hook_event_name": "UserPromptSubmit" }).to_string()
}

#[test]
fn bad_input_is_silent() {
    for i in [
        "",
        "not json",
        "{}",
        r#"{"prompt": 3, "cwd": "."}"#,
        r#"{"prompt": "x_y", "cwd": "/no/such/folder"}"#,
    ] {
        assert_eq!(hook(i, &[]), "", "{i}");
    }
}

#[test]
fn answers_from_a_subfolder_and_logs_without_the_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("src");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    std::fs::write(sub.join("lib.rs"), "pub fn load_settings() {}\n").unwrap();
    let prompt = "SECRETWORD what does load_settings do";
    assert_eq!(hook(&input(&sub, prompt), &[]), "", "no index yet");

    let ok = Command::new(env!("CARGO_BIN_EXE_adaptive-codegraph-cli"))
        .args(["--base", dir.path().to_str().unwrap(), "index", "--quiet"])
        .env("ACG_NO_EMBED", "1")
        .status()
        .unwrap();
    assert!(ok.success());

    let out: serde_json::Value = serde_json::from_str(&hook(&input(&sub, prompt), &[])).unwrap();
    let h = &out["hookSpecificOutput"];
    assert_eq!(h["hookEventName"], "UserPromptSubmit");
    assert!(h["additionalContext"].as_str().unwrap().contains("pub fn load_settings()"));

    assert_eq!(hook(&input(&sub, prompt), &[("ACG_NO_PROMPT_HOOK", "1")]), "");

    let log = std::fs::read_to_string(dir.path().join(".adaptive-codegraph/prompt-hook.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 1);
    assert!(log.contains("\"outcome\":\"named\"") && !log.contains("SECRETWORD"));
}
