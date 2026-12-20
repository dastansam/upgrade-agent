//! What the model gets to see.

use std::fs;
use std::path::{Path, PathBuf};

use crate::cargo::Failure;
use crate::llm::Message;

const CONTEXT_LINES: usize = 25;
const MAX_SOURCE_BYTES: usize = 100_000;

const SYSTEM: &str = r#"You fix a Rust crate after one of its dependencies was bumped across a breaking version. The new version stays: adapt the code to it and keep the behaviour the crate had before.

Reply with one JSON object and nothing else:
{"edits":[{"file":"src/lib.rs","find":"exact text","replace":"new text"}]}

- `file` is relative to the crate root. Only existing .rs files can be edited, not Cargo.toml.
- `find` is copied exactly from the file, with its whitespace and without the line number prefix, and occurs exactly once in the file. Add neighbouring lines if it would not be unique.
- Edits apply in order. Fix the whole cause in one reply when it needs several edits.
- Fix the code, not the test, unless the test uses an API that no longer exists. Never delete or weaken a test."#;

/// Starts a conversation about one failure.
pub fn open(root: &Path, failure: &Failure) -> Vec<Message> {
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    let user = format!("Cargo.toml:\n{manifest}\n{}", describe(root, failure));
    vec![Message::system(SYSTEM), Message::user(user)]
}

/// The failure together with the code needed to fix it.
pub fn describe(root: &Path, failure: &Failure) -> String {
    match &failure.test {
        Some(name) => {
            let test = test_source(root, name).unwrap_or_else(|| "(not found)".into());
            format!(
                "`cargo check` is clean but `cargo test` fails.\n\n{}:\n{}\n\nThe test:\n{test}\n\nThe crate:\n{}",
                failure.title,
                failure.detail,
                crate_source(root)
            )
        }
        None => {
            let code = match &failure.place {
                Some((file, line)) => numbered(root, file, *line),
                None => crate_source(root),
            };
            format!("{}\n\n{code}", failure.detail)
        }
    }
}

/// The lines around an error, with their numbers.
fn numbered(root: &Path, file: &str, line: usize) -> String {
    let Ok(text) = fs::read_to_string(root.join(file)) else {
        return String::new();
    };
    let first = line.saturating_sub(CONTEXT_LINES).max(1);
    let lines: Vec<String> = text
        .lines()
        .enumerate()
        .map(|(index, text)| (index + 1, text))
        .filter(|(number, _)| (first..=line + CONTEXT_LINES).contains(number))
        .map(|(number, text)| format!("{number:>5} | {text}"))
        .collect();
    format!("{file}:\n{}", lines.join("\n"))
}

/// The source of a test, from its `fn` line to the brace that closes it.
fn test_source(root: &Path, name: &str) -> Option<String> {
    let needle = format!("fn {}(", name.rsplit("::").next()?);
    rust_files(root).into_iter().find_map(|file| {
        let text = fs::read_to_string(root.join(&file)).ok()?;
        let lines: Vec<&str> = text.lines().collect();
        let start = lines.iter().position(|line| line.contains(&needle))?;
        let indent = &lines[start][..lines[start].len() - lines[start].trim_start().len()];
        let close = format!("{indent}}}");
        let end = lines[start..].iter().position(|line| *line == close).unwrap_or(0);
        Some(format!("{}:\n{}", file.display(), lines[start..=start + end].join("\n")))
    })
}

/// A test only names itself, not the code it runs, so the model gets `src/`.
fn crate_source(root: &Path) -> String {
    let mut source = String::new();
    for file in rust_files(root).iter().filter(|file| file.starts_with("src")) {
        let text = fs::read_to_string(root.join(file)).unwrap_or_default();
        if source.len() + text.len() > MAX_SOURCE_BYTES {
            source.push_str(&format!("{}: (left out, too long)\n\n", file.display()));
        } else {
            source.push_str(&format!("{}:\n{text}\n", file.display()));
        }
    }
    source
}

/// All .rs files of the crate, relative to its root, in a stable order.
fn rust_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if path.is_dir() {
                if name != "target" && !name.to_string_lossy().starts_with('.') {
                    dirs.push(path);
                }
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path.strip_prefix(root).unwrap_or(&path).to_path_buf());
            }
        }
    }
    files.sort();
    files
}
