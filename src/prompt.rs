//! What the model gets to see.

use std::fs;
use std::path::{Path, PathBuf};

use crate::cargo::Failure;
use crate::deps;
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
pub fn open(root: &Path, failure: &Failure, failures: &[Failure]) -> Vec<Message> {
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    let user = format!("Cargo.toml:\n{manifest}\n{}", describe(root, failure, failures));
    vec![Message::system(SYSTEM), Message::user(user)]
}

/// The failure together with the code needed to fix it.
pub fn describe(root: &Path, failure: &Failure, failures: &[Failure]) -> String {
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
            let mut text = format!("{}\n\n{code}", failure.detail);
            if let Some((file, _)) = &failure.place {
                let others = other_errors(failures, failure, file);
                if !others.is_empty() {
                    text.push_str(&format!(
                        "\n\nOther errors in {file}:\nFix as many of them in the same reply as you are sure about.\n{}",
                        others.join("\n")
                    ));
                }
            }
            let source = match &failure.place {
                Some((file, _)) => fs::read_to_string(root.join(file)).unwrap_or_default(),
                None => String::new(),
            };
            let hints = deps::hints(root, &failure.detail, &source);
            if !hints.is_empty() {
                text.push_str("\n\n");
                text.push_str(&hints);
            }
            text
        }
    }
}

/// The whole file when it fits, otherwise the lines around the error, with
/// their numbers.
fn numbered(root: &Path, file: &str, line: usize) -> String {
    let Ok(text) = fs::read_to_string(root.join(file)) else {
        return String::new();
    };
    let first = line.saturating_sub(CONTEXT_LINES).max(1);
    let last = line + CONTEXT_LINES;
    let whole = text.len() <= MAX_SOURCE_BYTES;
    let lines: Vec<String> = text
        .lines()
        .enumerate()
        .map(|(index, text)| (index + 1, text))
        .filter(|(number, _)| whole || (first..=last).contains(number))
        .map(|(number, text)| format!("{number:>5} | {text}"))
        .collect();
    format!("{file}:\n{}", lines.join("\n"))
}

/// Other errors in the same file, so one reply can fix several at once.
fn other_errors(failures: &[Failure], failure: &Failure, file: &str) -> Vec<String> {
    let mut others: Vec<(usize, String)> = failures
        .iter()
        .filter(|other| !other.is_same(failure))
        .filter_map(|other| match &other.place {
            Some((place, line)) if place == file => Some((*line, other.title.clone())),
            _ => None,
        })
        .collect();
    others.sort();
    others.dedup();
    others.into_iter().take(30).map(|(line, title)| format!("line {line}: {title}")).collect()
}

/// The source of a test, from its `fn` line to the brace that closes it.
fn test_source(root: &Path, name: &str) -> Option<String> {
    let needle = format!("fn {}(", name.rsplit("::").next()?);
    // Only the end of the name is searched for, which is not unique, so the
    // files its module path points at come first.
    let files = rust_files(root);
    let mut search = likely_files(&files, name);
    search.extend(files);
    search.into_iter().find_map(|file| {
        let text = fs::read_to_string(root.join(&file)).ok()?;
        let lines: Vec<&str> = text.lines().collect();
        let start = lines.iter().position(|line| line.contains(&needle))?;
        let indent = &lines[start][..lines[start].len() - lines[start].trim_start().len()];
        let close = format!("{indent}}}");
        let end = lines[start..].iter().position(|line| *line == close).unwrap_or(0);
        Some(format!("{}:\n{}", file.display(), lines[start..=start + end].join("\n")))
    })
}

/// The files a test is most likely in, most likely first. `a::b::tests::name`
/// lives in `src/a/b.rs` or `src/a/b/mod.rs`, or in `src/a.rs` when `b` is
/// inline. `tests::name` is in the crate root, a bare name mostly in `tests/`.
fn likely_files(files: &[PathBuf], name: &str) -> Vec<PathBuf> {
    let modules: Vec<&str> = name.split("::").collect();
    let modules = &modules[..modules.len().saturating_sub(1)];
    let mut candidates = Vec::new();
    for len in (1..=modules.len()).rev() {
        let path = modules[..len].join("/");
        candidates.push(PathBuf::from(format!("src/{path}.rs")));
        candidates.push(PathBuf::from(format!("src/{path}/mod.rs")));
    }
    if modules.is_empty() {
        candidates.extend(files.iter().filter(|file| file.starts_with("tests")).cloned());
    }
    candidates.extend(["src/lib.rs", "src/main.rs"].map(PathBuf::from));
    candidates.into_iter().filter(|file| files.contains(file)).collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_module_path_picks_the_file_not_the_sort_order() {
        let root = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let path = root.path().join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        // `src/a.rs` sorts before `src/a/b.rs`, `src/error.rs` before `src/query.rs`,
        // and both carry the same test name as the file the module path points at.
        write("src/a.rs", "mod tests {\n    fn nested() {\n        assert!(false);\n    }\n}\n");
        write("src/a/b.rs", "mod tests {\n    fn nested() {\n        assert!(true);\n    }\n}\n");
        write("src/error.rs", "mod tests {\n    fn parses() {\n        assert!(false);\n    }\n}\n");
        write("src/query.rs", "mod tests {\n    fn parses() {\n        assert!(true);\n    }\n}\n");
        write("src/lib.rs", "mod tests {\n    fn parses() {\n        assert!(true);\n    }\n}\n");

        let test = test_source(root.path(), "query::tests::parses").unwrap();
        assert!(test.starts_with("src/query.rs"), "got {test}");
        let test = test_source(root.path(), "error::tests::parses").unwrap();
        assert!(test.starts_with("src/error.rs"), "got {test}");
        let test = test_source(root.path(), "tests::parses").unwrap();
        assert!(test.starts_with("src/lib.rs"), "got {test}");
        let test = test_source(root.path(), "a::b::tests::nested").unwrap();
        assert!(test.starts_with("src/a/b.rs"), "got {test}");
    }
}
