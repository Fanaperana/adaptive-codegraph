//! What the prompt hook adds to a prompt, and when it stays silent.

use adaptive_codegraph_core::service::Workspace;
use std::path::Path;

const STORE: &str = "\
/// Keeps user records.
pub struct RecordStore;
impl RecordStore {
    /// Write one record to the journal file.
    pub fn append_record(&self, r: &str) -> usize { r.len() }
}
pub fn import_all(s: &RecordStore) -> usize { s.append_record(\"x\") }
";

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/lib.rs"), STORE).unwrap();
    dir
}

fn index(dir: &Path) {
    Workspace::open(dir).unwrap().refresh(true).unwrap();
}

/// Outcome and text, from a new process's point of view.
fn ask(dir: &Path, prompt: &str) -> (&'static str, String) {
    let ws = Workspace::open(dir).unwrap();
    let a = ws.prompt_context(prompt, 1500).unwrap();
    (a.outcome, a.text.unwrap_or_default())
}

#[test]
fn no_index_is_silent_and_creates_nothing() {
    let dir = project();
    assert_eq!(ask(dir.path(), "what calls append_record?"), ("no-index", String::new()));
    assert!(!dir.path().join(".adaptive-codegraph").exists());
}

#[test]
fn a_named_symbol_brings_its_source_and_callers() {
    let dir = project();
    index(dir.path());
    let (outcome, text) = ask(dir.path(), "why is append_record slow?");
    assert_eq!(outcome, "named");
    assert!(text.contains("pub fn append_record(&self"), "{text}");
    assert!(text.contains("import_all"), "{text}");
}

#[test]
fn a_named_file_brings_its_outline() {
    let dir = project();
    index(dir.path());
    let (outcome, text) = ask(dir.path(), "tidy up src/lib.rs");
    assert_eq!(outcome, "named");
    assert!(text.contains("RecordStore") && text.contains("import_all"), "{text}");
}

#[test]
fn plain_words_bring_a_list_without_source() {
    let dir = project();
    index(dir.path());
    let (outcome, text) = ask(dir.path(), "where do we append a record to the journal");
    assert_eq!(outcome, "related");
    assert!(text.contains("append_record - src/lib.rs:5"), "{text}");
}

#[test]
fn prompts_that_are_not_about_code_are_silent() {
    let dir = project();
    index(dir.path());
    for p in [
        "",
        "yes",
        "commit and push everything",
        "/clear",
        "!ls src",
        "use JavaScript instead",
        "keep a record",
    ] {
        assert_eq!(ask(dir.path(), p), ("silent", String::new()), "{p}");
    }
}

#[test]
fn edited_files_are_read_as_they_are_now() {
    let dir = project();
    index(dir.path());
    let file = dir.path().join("src/lib.rs");
    std::fs::write(&file, format!("// one\n// two\n{}", STORE.replace("r.len()", "r.len() + 1"))).unwrap();
    let (_, text) = ask(dir.path(), "why is append_record slow?");
    assert!(text.contains("src/lib.rs:7") && text.contains("r.len() + 1"), "{text}");

    // Gone from the file: nothing to show, rather than wrong lines.
    std::fs::write(&file, "pub fn other() {}\n").unwrap();
    assert_eq!(ask(dir.path(), "why is append_record slow?").0, "silent");
}

#[test]
fn text_stays_within_the_budget() {
    let dir = project();
    let body: String = (0..400).map(|i| format!("    let value_{i} = {i}; // é\n")).collect();
    std::fs::write(dir.path().join("src/big.rs"), format!("pub fn big_function() {{\n{body}}}\n")).unwrap();
    index(dir.path());
    for budget in [50, 300, 1500] {
        let ws = Workspace::open(dir.path()).unwrap();
        let text = ws.prompt_context("explain big_function", budget).unwrap().text.unwrap_or_default();
        assert!(text.chars().count() <= budget * 4, "{budget}: {}", text.chars().count());
    }
}

/// The graph is loaded without raw facts; a refresh must read them back.
#[test]
fn refresh_after_a_light_load_equals_a_full_index() {
    let dir = project();
    std::fs::write(
        dir.path().join("src/user.rs"),
        "use crate::RecordStore;\npub fn a(s: &RecordStore) { s.append_record(\"a\"); }\n",
    )
    .unwrap();
    index(dir.path());
    std::fs::write(
        dir.path().join("src/new.rs"),
        "pub fn b(s: &crate::RecordStore) { s.append_record(\"b\"); }\n",
    )
    .unwrap();

    let callers = |ws: &Workspace| {
        let mut v: Vec<String> = ws
            .callers_data("append_record")
            .unwrap()
            .callers
            .iter()
            .map(|c| c.caller.name.clone())
            .collect();
        v.sort();
        v
    };
    let mut light = Workspace::open(dir.path()).unwrap();
    light.ensure_fresh().unwrap();
    let after_refresh = callers(&light);
    index(dir.path());
    let mut full = Workspace::open(dir.path()).unwrap();
    full.ensure_fresh().unwrap();
    assert_eq!(after_refresh, callers(&full));
    assert_eq!(after_refresh, ["a", "b", "import_all"]);
}
