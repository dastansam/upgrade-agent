use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Check,
    Test,
}

/// How far the crate has come. Greater is better, compared top to bottom.
///
/// A library that does not compile hides every error in the targets that use
/// it, so one more compiled target is progress even when the count goes up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Progress {
    pub stage: Stage,
    compiled_targets: usize,
    remaining: Reverse<usize>,
}

impl Progress {
    pub fn remaining(&self) -> usize {
        self.remaining.0
    }
}

impl std::fmt::Display for Progress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = match self.stage {
            Stage::Check => "check error",
            Stage::Test => "failing test",
        };
        let plural = if self.remaining.0 == 1 { "" } else { "s" };
        write!(f, "{} {what}{plural}", self.remaining.0)
    }
}

/// One compiler error or one failing test.
#[derive(Debug, Clone)]
pub struct Failure {
    pub title: String,
    /// The rendered compiler error, or the output of the test.
    pub detail: String,
    /// Where the compiler points: file and 1-based line.
    pub place: Option<(String, usize)>,
    /// The code at that place. Unlike the line number, edits above keep it.
    pub code: String,
    /// Path of the failing test, such as `query::tests::gets_a_key`.
    pub test: Option<String>,
}

impl Failure {
    pub fn is_same(&self, other: &Failure) -> bool {
        let key = |f: &Failure| (f.title.clone(), f.place.clone().map(|p| p.0), f.code.clone());
        key(self) == key(other)
    }
}

pub struct Outcome {
    pub progress: Progress,
    /// Empty when check and tests are green.
    pub failures: Vec<Failure>,
}

/// Runs `cargo check`, then `cargo test` once the check is clean.
pub fn evaluate(root: &Path) -> Result<Outcome> {
    // Without --keep-going, how many errors are reported depends on timing.
    let check = cargo(root, &["check", "--all-targets", "--keep-going", "--message-format=json"])?;
    let (compiled_targets, errors) = parse_check(&String::from_utf8_lossy(&check.stdout));
    if !check.status.success() && errors.is_empty() {
        bail!("cargo check failed outside the crate's own code:\n{}", tail(&check.stderr));
    }
    if !errors.is_empty() {
        return Ok(outcome(Stage::Check, compiled_targets, errors));
    }

    let test = cargo(root, &["test", "--no-fail-fast"])?;
    let mut failing = Vec::new();
    if !test.status.success() {
        failing = parse_tests(&String::from_utf8_lossy(&test.stdout));
        if failing.is_empty() {
            failing.push(Failure {
                title: "cargo test failed without naming a test".into(),
                detail: format!("{}\n{}", tail(&test.stdout), tail(&test.stderr)),
                place: None,
                code: String::new(),
                test: None,
            });
        }
    }
    Ok(outcome(Stage::Test, compiled_targets, failing))
}

fn outcome(stage: Stage, compiled_targets: usize, failures: Vec<Failure>) -> Outcome {
    let remaining = Reverse(failures.len());
    Outcome { progress: Progress { stage, compiled_targets, remaining }, failures }
}

pub(crate) fn cargo(root: &Path, args: &[&str]) -> Result<Output> {
    Command::new("cargo")
        .args(args)
        .current_dir(root)
        .env("CARGO_TERM_COLOR", "never")
        // The model's code runs in here, it has no business with the key.
        .env_remove("FIREWORKS_API_KEY")
        .output()
        .context("cannot run cargo")
}

fn tail(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(40)..].join("\n")
}

#[derive(Deserialize)]
struct CargoMessage {
    reason: String,
    #[serde(default)]
    package_id: String,
    message: Option<Diagnostic>,
}

#[derive(Deserialize)]
struct Diagnostic {
    message: String,
    level: String,
    code: Option<Code>,
    spans: Vec<Span>,
    rendered: Option<String>,
}

#[derive(Deserialize)]
struct Code {
    code: String,
}

#[derive(Deserialize)]
struct Span {
    file_name: String,
    line_start: usize,
    is_primary: bool,
    text: Vec<SpanText>,
    expansion: Option<Box<Expansion>>,
}

#[derive(Deserialize)]
struct SpanText {
    text: String,
}

#[derive(Deserialize)]
struct Expansion {
    span: Span,
}

/// Counts compiled targets and collects the errors, without the repeats that
/// come from building the library twice (plain and as a test).
fn parse_check(stdout: &str) -> (usize, Vec<Failure>) {
    let mut compiled = 0;
    let mut seen = BTreeSet::new();
    let mut errors = Vec::new();
    let messages = stdout.lines().filter_map(|line| serde_json::from_str::<CargoMessage>(line).ok());
    for message in messages.filter(|m| m.package_id.starts_with("path+")) {
        if message.reason == "compiler-artifact" {
            compiled += 1;
        }
        let Some(diagnostic) = message.message else { continue };
        if !diagnostic.level.starts_with("error") || diagnostic.message.starts_with("aborting due to") {
            continue;
        }
        let span = diagnostic.spans.into_iter().find(|span| span.is_primary).map(in_crate);
        let title = match &diagnostic.code {
            Some(code) => format!("{}: {}", code.code, diagnostic.message),
            None => diagnostic.message,
        };
        let place = span.as_ref().map(|span| (span.file_name.clone(), span.line_start));
        if !seen.insert((title.clone(), place.clone())) {
            continue;
        }
        let code = span.and_then(|span| span.text.into_iter().next());
        errors.push(Failure {
            detail: diagnostic.rendered.unwrap_or_else(|| title.clone()),
            title,
            place,
            code: code.map(|line| line.text.trim().to_string()).unwrap_or_default(),
            test: None,
        });
    }
    (compiled, errors)
}

/// Follows a macro from another crate out to the line that calls it.
fn in_crate(mut span: Span) -> Span {
    while Path::new(&span.file_name).is_absolute() || span.file_name.starts_with('<') {
        match span.expansion.take() {
            Some(expansion) => span = expansion.span,
            None => break,
        }
    }
    span
}

/// Reads the failing tests out of libtest's text output, in name order because
/// the tests themselves finish in any order.
fn parse_tests(stdout: &str) -> Vec<Failure> {
    let names: BTreeSet<&str> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("test ")?.strip_suffix(" ... FAILED"))
        .map(|name| name.strip_suffix(" - should panic").unwrap_or(name))
        .collect();
    names
        .into_iter()
        .map(|name| Failure {
            title: format!("test {name} failed"),
            detail: test_output(stdout, name).unwrap_or("(no output)").to_string(),
            place: None,
            code: String::new(),
            test: Some(name.to_string()),
        })
        .collect()
}

fn test_output<'a>(stdout: &'a str, name: &str) -> Option<&'a str> {
    let header = format!("---- {name} stdout ----\n");
    let block = &stdout[stdout.find(&header)? + header.len()..];
    let end = ["\n---- ", "\nfailures:\n"].iter().filter_map(|stop| block.find(stop)).min();
    Some(block[..end.unwrap_or(block.len())].trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(stage: Stage, compiled_targets: usize, remaining: usize) -> Progress {
        Progress { stage, compiled_targets, remaining: Reverse(remaining) }
    }

    #[test]
    fn revealing_hidden_errors_is_progress_but_adding_errors_is_not() {
        let before = progress(Stage::Check, 0, 1);
        assert!(progress(Stage::Check, 2, 5) > before, "the library compiles now, its users do not yet");
        assert!(progress(Stage::Test, 3, 5) > before, "tests run now");
        assert!(progress(Stage::Check, 0, 2) < before, "more errors in the same target");
        assert!(progress(Stage::Check, 2, 1) < progress(Stage::Test, 3, 5), "a test fix broke the build");
    }

    #[test]
    fn reads_each_failing_test_with_its_own_output() {
        let stdout = "\
test b::two ... FAILED
test a::one - should panic ... FAILED
test c::three ... ok

failures:

---- b::two stdout ----

thread 'b::two' panicked at src/lib.rs:1:1:
left: 1

---- a::one stdout ----
note: test did not panic as expected

failures:
    a::one
    b::two
";
        let failures = parse_tests(stdout);
        let seen: Vec<_> = failures.iter().map(|f| (f.test.as_deref().unwrap(), f.detail.as_str())).collect();
        assert_eq!(
            seen,
            [
                ("a::one", "note: test did not panic as expected"),
                ("b::two", "thread 'b::two' panicked at src/lib.rs:1:1:\nleft: 1"),
            ]
        );
    }
}
