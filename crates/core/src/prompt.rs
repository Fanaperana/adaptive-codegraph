//! # Prompt gate
//!
//! Decides whether a user prompt is about code in this project, and which
//! symbols it is about. Used by the `prompt-hook` command, which runs on
//! every prompt: a wrong "yes" costs tokens and distracts the model, so each
//! candidate must exist in the index before it counts.
//!
//! - **Named**: the prompt contains a code-shaped token (`Store::save`,
//!   `parse_config`, `src/store.rs`) that is a real symbol or file.
//! - **Related**: plain words that together match one symbol's name and docs.
//! - **Silent**: everything else.

use crate::model::Symbol;
use crate::query;
use crate::search::{split_ident, SearchIndex, STOPWORDS};
use crate::store::{ends_with_path, Slice, Store};
use std::collections::HashSet;

/// Only the start of a prompt is read: the rest is usually a pasted log.
const MAX_PROMPT_CHARS: usize = 4000;
const SEARCH_LIMIT: usize = 10;
const MAX_NAMED: usize = 3;
const MAX_RELATED: usize = 5;
/// A bare name shared by more symbols than this says nothing about which
/// one the user means.
const MAX_SAME_NAME: usize = 4;

/// Words that describe a task, not the code it touches.
const TASK_WORDS: &[&str] = &[
    "add",
    "all",
    "also",
    "bug",
    "change",
    "check",
    "commit",
    "create",
    "delete",
    "done",
    "everything",
    "explain",
    "fail",
    "file",
    "files",
    "fix",
    "good",
    "help",
    "implement",
    "issue",
    "keep",
    "last",
    "let",
    "like",
    "line",
    "look",
    "make",
    "me",
    "more",
    "my",
    "name",
    "need",
    "new",
    "next",
    "no",
    "not",
    "now",
    "ok",
    "one",
    "please",
    "problem",
    "project",
    "push",
    "readme",
    "refactor",
    "release",
    "remove",
    "rename",
    "repo",
    "review",
    "run",
    "same",
    "see",
    "show",
    "start",
    "stop",
    "tell",
    "test",
    "tests",
    "thanks",
    "thing",
    "try",
    "up",
    "update",
    "use",
    "using",
    "version",
    "want",
    "why",
    "work",
    "write",
    "yes",
    "your",
];

/// What a prompt is about.
#[derive(Debug)]
pub enum Gate<'a> {
    /// Symbols and files the prompt names.
    Named {
        symbols: Vec<&'a Symbol>,
        files: Vec<&'a str>,
    },
    /// Symbols whose name and docs match the prompt's words, best first.
    Related(Vec<&'a Symbol>),
    Silent,
}

/// What a prompt could refer to, read from its text alone.
pub struct Request {
    tokens: Vec<String>,
    words: Vec<String>,
}

/// `None` when no index could make this prompt relevant.
pub fn parse(prompt: &str) -> Option<Request> {
    let prompt = prompt.trim();
    // Slash commands and shell escapes are not questions about code.
    if prompt.starts_with(['/', '!']) {
        return None;
    }
    let end = prompt.char_indices().nth(MAX_PROMPT_CHARS).map_or(prompt.len(), |(i, _)| i);
    let tokens = code_tokens(&prompt[..end]);
    let words = content_words(&prompt[..end]);
    (!tokens.is_empty() || words.len() > 1).then_some(Request { tokens, words })
}

impl Request {
    /// Everything [`Request::gate`] may look at.
    pub fn slice(&self, search: &SearchIndex) -> anyhow::Result<Slice> {
        let hits = if self.words.len() > 1 {
            query::search_pool(search, &self.words.join(" "), SEARCH_LIMIT)?
        } else {
            Vec::new()
        };
        Ok(Slice {
            names: self.tokens.iter().map(|t| last_name(t).to_string()).collect(),
            ids: hits.iter().map(|h| h.id).collect(),
            paths: self.tokens.iter().filter_map(|t| file_path(t)).collect(),
        })
    }

    /// Classify the prompt against the index.
    pub fn gate<'a>(&self, store: &'a Store, search: &SearchIndex) -> anyhow::Result<Gate<'a>> {
        let (symbols, files) = named(store, &self.tokens);
        if !symbols.is_empty() || !files.is_empty() {
            return Ok(Gate::Named { symbols, files });
        }
        let related = related(store, search, &self.words)?;
        Ok(if related.is_empty() { Gate::Silent } else { Gate::Related(related) })
    }
}

/// `save` in `Store::save`.
fn last_name(token: &str) -> &str {
    token.rsplit([':', '.']).next().unwrap_or(token)
}

/// `src/store.rs` in `src/store.rs` or `store.rs:120`.
fn file_path(token: &str) -> Option<String> {
    let path = token.split(':').next().unwrap_or("").replace('\\', "/");
    (path.contains('.') && !token.contains("::")).then_some(path)
}

/// Tokens that look like code. `backticks` and a trailing `()` mark a token
/// as code whatever its shape.
fn code_tokens(prompt: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut in_ticks = false;
    for (i, part) in prompt.split('`').enumerate() {
        if i > 0 {
            in_ticks = !in_ticks;
        }
        for raw in part.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\'' | '<' | '>' | '[' | ']' | '{' | '}' | '='))
        {
            let called = raw.contains("()");
            let tok = raw.split('(').next().unwrap_or("");
            let tok = tok.trim_matches(|c: char| !(c.is_alphanumeric() || c == '_'));
            if tok.len() < 3 || tok.contains("//") {
                continue;
            }
            if (in_ticks || called || is_code_shaped(tok)) && !out.iter().any(|t| t == tok) {
                out.push(tok.to_string());
            }
        }
    }
    out
}

fn is_code_shaped(tok: &str) -> bool {
    let inner_upper = tok
        .as_bytes()
        .windows(2)
        .any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase());
    inner_upper || tok.contains('_') || tok.contains("::") || tok.contains(['/', '\\', '.'])
}

fn is_target(s: &Symbol) -> bool {
    !matches!(s.kind.as_str(), "file" | "field" | "variable" | "enum_variant" | "impl")
}

fn named<'a>(store: &'a Store, tokens: &[String]) -> (Vec<&'a Symbol>, Vec<&'a str>) {
    let mut symbols: Vec<&Symbol> = Vec::new();
    let mut files: Vec<&str> = Vec::new();
    for tok in tokens {
        if let Some(path) = file_path(tok) {
            let mut hits = store.facts.keys().filter(|f| ends_with_path(f, &path));
            if let (Some(f), None) = (hits.next(), hits.next()) {
                files.push(f);
                continue;
            }
        }
        let name = last_name(tok);
        let found: Vec<&Symbol> = query::resolve_symbols(store, tok)
            .into_iter()
            .filter(|s| s.name == name && is_target(s))
            .collect();
        if found.len() <= MAX_SAME_NAME {
            symbols.extend(found.first());
        }
    }
    let mut seen = HashSet::new();
    symbols.retain(|s| seen.insert(s.id));
    symbols.truncate(MAX_NAMED);
    files.dedup();
    files.truncate(1);
    (symbols, files)
}

/// Whether two lowercase words share a stem (`parse` / `parsing`).
fn same_stem(a: &str, b: &str) -> bool {
    let common = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
    a == b || (common >= 4 && a.len() - common <= 3 && b.len() - common <= 3)
}

fn content_words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in split_ident(text).split_whitespace() {
        if w.len() > 2 && !STOPWORDS.contains(&w) && !TASK_WORDS.contains(&w) && !out.iter().any(|o| same_stem(o, w)) {
            out.push(w.to_string());
        }
    }
    out
}

fn related<'a>(store: &'a Store, search: &SearchIndex, words: &[String]) -> anyhow::Result<Vec<&'a Symbol>> {
    if words.len() < 2 {
        return Ok(Vec::new());
    }
    let hits = query::search(store, search, &words.join(" "), SEARCH_LIMIT)?;
    let matches = |s: &Symbol| -> (usize, usize) {
        let name = split_ident(&format!("{} {}", s.container.as_deref().unwrap_or(""), s.name));
        let doc = split_ident(&format!(
            "{} {}",
            s.doc.as_deref().unwrap_or(""),
            s.signature.as_deref().unwrap_or("")
        ));
        let count = |text: &str| words.iter().filter(|w| text.split_whitespace().any(|t| same_stem(w, t))).count();
        (count(&name), count(&format!("{name} {doc}")))
    };
    let is_match = |s: &Symbol| {
        let (in_name, in_all) = matches(s);
        // Two words in the name, or one there and most of the rest in the docs.
        in_name >= 2 || (in_name >= 1 && in_all >= 3 && in_all * 2 >= words.len())
    };
    let hits: Vec<&Symbol> = hits.into_iter().map(|(s, _)| s).filter(|s| is_target(s)).collect();
    if !hits.iter().take(3).any(|s| is_match(s)) {
        return Ok(Vec::new());
    }
    Ok(hits.into_iter().take(MAX_RELATED).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_tokens_keep_only_code_shapes() {
        assert_eq!(
            code_tokens("why does Store::save call parse_config() in src/store.rs? Fix the Service"),
            vec!["Store::save", "parse_config", "src/store.rs"]
        );
        assert_eq!(code_tokens("rename `save` to persist, then run()"), vec!["save", "run"]);
        assert!(code_tokens("Please update the README and push it.").is_empty());
    }

    #[test]
    fn stems() {
        assert!(same_stem("parse", "parsing"));
        assert!(same_stem("color", "colored"));
        assert!(!same_stem("port", "portable"));
        assert!(!same_stem("test", "text"));
    }
}
