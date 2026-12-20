use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::git;

#[derive(Deserialize)]
struct Reply {
    edits: Vec<Edit>,
}

#[derive(Deserialize)]
struct Edit {
    file: String,
    find: String,
    replace: String,
}

pub struct Applied {
    pub count: usize,
    /// One reason per edit that was not applied.
    pub refused: Vec<String>,
}

/// Applies the edits in a model reply. Edits that break a rule are skipped.
pub fn apply(root: &Path, reply: &str) -> Applied {
    let mut applied = Applied { count: 0, refused: Vec::new() };
    let Some(reply) = parse(reply) else {
        applied.refused.push("the reply was not the JSON object asked for".into());
        return applied;
    };
    if reply.edits.is_empty() {
        applied.refused.push("the reply had no edits".into());
    }
    for edit in &reply.edits {
        match apply_one(root, edit) {
            Ok(()) => applied.count += 1,
            Err(err) => applied.refused.push(format!("{}: {err:#}", edit.file)),
        }
    }
    applied
}

/// Finds the JSON object even when the model wraps it in prose or a code fence.
fn parse(reply: &str) -> Option<Reply> {
    reply.match_indices('{').find_map(|(start, _)| {
        serde_json::Deserializer::from_str(&reply[start..])
            .into_iter::<Reply>()
            .next()?
            .ok()
    })
}

fn apply_one(root: &Path, edit: &Edit) -> Result<()> {
    let path = root.join(&edit.file).canonicalize().context("no such file")?;
    ensure!(path.starts_with(root), "the path is outside the crate");
    // Cargo.toml stays closed: the easiest "fix" is to undo the version bump.
    ensure!(path.extension().is_some_and(|ext| ext == "rs"), "only .rs files can be edited");
    ensure!(git::is_tracked(root, &path), "the file is not tracked by git");

    let text = fs::read_to_string(&path)?;
    ensure!(!edit.find.is_empty(), "`find` is empty");
    let matches = text.matches(&edit.find).count();
    ensure!(matches == 1, "`find` must match exactly once, it matched {matches} times");
    ensure!(edit.find != edit.replace, "the edit changes nothing");
    let edited = text.replacen(&edit.find, &edit.replace, 1);
    // The other easy "fix" is to lose the test that fails.
    let ((tests, silenced), (tests_after, silenced_after)) = (count_tests(&text), count_tests(&edited));
    ensure!(tests_after >= tests, "the edit removes a test");
    ensure!(silenced_after <= silenced, "the edit adds #[ignore] or #[should_panic] to a test");
    fs::write(&path, edited)?;
    Ok(())
}

/// Counts the tests in a file, and the attributes that let a broken one pass.
fn count_tests(text: &str) -> (usize, usize) {
    let code = text.lines().filter(|line| !line.trim_start().starts_with("//"));
    let (mut tests, mut silenced) = (0, 0);
    for attribute in code.flat_map(|line| line.split("#[").skip(1)) {
        let path = attribute.split(|c: char| !c.is_alphanumeric() && !"_:".contains(c)).next();
        match path.and_then(|path| path.rsplit("::").next()) {
            Some("test") => tests += 1,
            Some("ignore" | "should_panic") => silenced += 1,
            _ => {}
        }
    }
    (tests, silenced)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// A crate with one tracked source file, next to a file it must not reach.
    fn crate_dir() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("krate");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        fs::write(root.join("Cargo.toml"), "toml = \"1\"\n").unwrap();
        fs::write(dir.path().join("outside.rs"), "fn a() {}\n").unwrap();
        for args in [&["init", "-q"][..], &["add", "."][..]] {
            assert!(Command::new("git").args(args).current_dir(&root).status().unwrap().success());
        }
        fs::write(root.join("src/untracked.rs"), "fn a() {}\n").unwrap();
        (dir, root)
    }

    fn reply(file: &str, find: &str, replace: &str) -> String {
        serde_json::json!({"edits": [{"file": file, "find": find, "replace": replace}]}).to_string()
    }

    #[test]
    fn applies_a_unique_match_wrapped_in_prose() {
        let (_dir, root) = crate_dir();
        let text = format!("Use {{this}}:\n```json\n{}\n```", reply("src/lib.rs", "fn a()", "fn z()"));
        let applied = apply(&root, &text);
        assert_eq!((applied.count, applied.refused.len()), (1, 0));
        assert_eq!(fs::read_to_string(root.join("src/lib.rs")).unwrap(), "fn z() {}\nfn b() {}\n");
    }

    #[test]
    fn refuses_edits_that_are_ambiguous_or_could_escape_the_rollback() {
        let (dir, root) = crate_dir();
        let outside = dir.path().join("outside.rs");
        for (file, find, reason) in [
            ("src/lib.rs", "fn ", "matched 2 times"),
            ("src/lib.rs", "fn c", "matched 0 times"),
            ("src/lib.rs", "", "empty"),
            ("../outside.rs", "fn a()", "outside the crate"),
            (outside.to_str().unwrap(), "fn a()", "outside the crate"),
            ("Cargo.toml", "\"1\"", "only .rs files"),
            ("src/untracked.rs", "fn a()", "not tracked"),
            ("src/missing.rs", "fn a()", "no such file"),
        ] {
            let applied = apply(&root, &reply(file, find, "x"));
            assert_eq!(applied.count, 0, "{file} {find:?}");
            assert!(applied.refused[0].contains(reason), "{:?}", applied.refused);
        }
        assert_eq!(fs::read_to_string(outside).unwrap(), "fn a() {}\n");
        assert_eq!(fs::read_to_string(root.join("src/lib.rs")).unwrap(), "fn a() {}\nfn b() {}\n");
    }

    #[test]
    fn a_failing_test_can_be_ported_but_not_lost() {
        let (_dir, root) = crate_dir();
        let sync = "#[test]\nfn one() {\n    assert_eq!(old(), 1);\n}\n";
        let source = format!("{sync}\n#[tokio::test]\nasync fn two() {{}}\n");
        fs::write(root.join("src/lib.rs"), &source).unwrap();
        for (find, replace, reason) in [
            (sync, "", "removes a test"),
            ("#[tokio::test]\nasync fn two() {}", "", "removes a test"),
            ("#[test]", "// #[test]", "removes a test"),
            ("#[test]", "#[test]\n#[ignore = \"toml 1\"]", "adds #[ignore]"),
            ("#[test]", "#[test] #[should_panic]", "adds #[ignore] or #[should_panic]"),
        ] {
            let applied = apply(&root, &reply("src/lib.rs", find, replace));
            assert_eq!(applied.count, 0, "{find:?} -> {replace:?}");
            assert!(applied.refused[0].contains(reason), "{:?}", applied.refused);
            assert_eq!(fs::read_to_string(root.join("src/lib.rs")).unwrap(), source);
        }
        let applied = apply(&root, &reply("src/lib.rs", "old()", "new()"));
        assert_eq!((applied.count, applied.refused.len()), (1, 0), "a test may move to the new API");
    }
}
