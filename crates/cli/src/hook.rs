//! Claude Code `UserPromptSubmit` hook.
//!
//! Input: `{"prompt": ..., "cwd": ...}` on stdin. Output: hook JSON with
//! `additionalContext`, or nothing. Each run appends one line to
//! `.adaptive-codegraph/prompt-hook.jsonl` (outcome, size, time; never the
//! prompt itself), so its cost can be measured.

use adaptive_codegraph_core::service::Workspace;
use anyhow::Result;
use serde::Deserialize;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

const LOG_FILE: &str = "prompt-hook.jsonl";
const MAX_LOG_BYTES: u64 = 1_000_000;

#[derive(Deserialize)]
struct Input {
    #[serde(default)]
    prompt: String,
    cwd: PathBuf,
}

pub fn run(budget: usize) -> Result<()> {
    let t0 = Instant::now();
    if ["ACG_DISABLE", "ACG_NO_PROMPT_HOOK"].iter().any(|v| std::env::var_os(v).is_some()) {
        return Ok(());
    }
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw)?;
    let input: Input = serde_json::from_str(&raw)?;
    let Some(base) = indexed_root(&input.cwd) else {
        return Ok(());
    };

    let ws = Workspace::open(&base)?;
    let answer = ws.prompt_context(&input.prompt, budget)?;
    if let Some(text) = &answer.text {
        let out = serde_json::json!({
            "hookSpecificOutput": { "hookEventName": "UserPromptSubmit", "additionalContext": text }
        });
        println!("{out}");
    }
    let line = serde_json::json!({
        "at": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs(),
        "outcome": answer.outcome,
        "chars": answer.text.as_ref().map_or(0, |t| t.len()),
        "ms": t0.elapsed().as_millis() as u64,
    });
    log(&ws.index_dir().join(LOG_FILE), &line.to_string())
}

/// Nearest folder at or above `cwd` that already has an index. The hook
/// never creates one.
fn indexed_root(cwd: &Path) -> Option<PathBuf> {
    let cwd = cwd.canonicalize().ok()?;
    // A config file can move the index, so it also marks a root.
    cwd.ancestors()
        .find(|d| d.join(".adaptive-codegraph/graph.bin").is_file() || d.join(".adaptive-codegraph.toml").is_file())
        .map(Path::to_path_buf)
}

fn log(path: &Path, line: &str) -> Result<()> {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG_BYTES) {
        std::fs::remove_file(path)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{line}")?;
    Ok(())
}
