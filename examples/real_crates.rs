//! Runs upgrade-agent on dependency upgrades that maintainers merged in real crates.
//!
//!     cargo build --release
//!     cargo run --release --example real_crates -- <work dir> [names...]
//!
//! Each case is set up in `<work dir>/<name>` from eval/cases.tsv: the commit
//! before the upgrade, with only Cargo.toml and Cargo.lock taken from the
//! upgrade commit. A case is one row; a failure is a row that says so.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use anyhow::{Context, Result, bail};

const CASES: &str = include_str!("../eval/cases.tsv");

struct Case {
    name: String,
    repository: String,
    commit: String,
    title: String,
}

fn cases() -> Vec<Case> {
    CASES
        .lines()
        .skip(1)
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut parts = line.split('\t');
            let (Some(name), Some(repository), Some(commit), Some(title)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                panic!("bad row in eval/cases.tsv: {line}");
            };
            Case {
                name: name.to_string(),
                repository: repository.to_string(),
                commit: commit.to_string(),
                title: title.to_string(),
            }
        })
        .collect()
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").args(args).current_dir(dir).output().context("cannot run git")?;
    if !output.status.success() {
        bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&output.stderr));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Brings the case to its starting point, the bump committed on `main`.
fn prepare(case: &Case, dir: &Path) -> Result<()> {
    if dir.exists() {
        git(dir, &["switch", "-f", "main"])?;
        git(dir, &["clean", "-fd"])?;
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    git(dir, &["init", "-q", "-b", "main"])?;
    git(dir, &["remote", "add", "origin", &case.repository])?;
    git(dir, &["fetch", "-q", "--depth", "2", "origin", &case.commit])?;
    git(dir, &["config", "user.name", "upgrade-agent eval"])?;
    git(dir, &["config", "user.email", "eval@example.com"])?;
    git(dir, &["checkout", "-q", "-B", "main", &format!("{}^1", case.commit)])?;
    git(dir, &["checkout", &case.commit, "--", "Cargo.toml"])?;
    if git(dir, &["cat-file", "-e", &format!("{}:Cargo.lock", case.commit)]).is_ok() {
        git(dir, &["checkout", &case.commit, "--", "Cargo.lock"])?;
    }
    git(dir, &["commit", "-q", "-am", &format!("Bump: {}", case.title)])?;
    Ok(())
}

fn binary() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("target/release/upgrade-agent")
}

/// Counts passed and failed tests from cargo's own summary lines.
fn count_tests(output: &str) -> (usize, usize) {
    let numbers = |needle: &str| -> usize {
        output
            .lines()
            .filter_map(|line| line.split_once(needle))
            .filter_map(|(_, rest)| rest.split_whitespace().next()?.parse::<usize>().ok())
            .sum()
    };
    (numbers(" passed; "), numbers(" failed; "))
}

fn run_case(case: &Case, work: &Path) -> Result<String> {
    let dir = work.join(&case.name);
    prepare(case, &dir)?;
    let log_path = work.join(format!("{}.log", case.name));
    let log = fs::File::create(&log_path)?;
    let start = Instant::now();
    let status = Command::new(binary())
        .arg(&dir)
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(Stdio::null())
        .status()
        .context("cannot run upgrade-agent")?;
    let secs = start.elapsed().as_secs();
    let log_text = fs::read_to_string(&log_path)?;
    let rounds = log_text.lines().filter(|line| line.starts_with("Round ")).count();
    let tests = Command::new("cargo")
        .args(["test", "--no-fail-fast"])
        .current_dir(&dir)
        .stdin(Stdio::null())
        .output()
        .context("cannot run cargo test")?;
    let (passed, failed) = count_tests(&String::from_utf8_lossy(&tests.stdout));
    let green = if status.success() && tests.status.success() { "green" } else { "not green" };
    Ok(format!("| {} | {green} | {rounds} | {passed}/{failed} | {secs}s |", case.name))
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(work) = args.next() else {
        bail!("usage: real_crates <work dir> [names...]");
    };
    let work = PathBuf::from(work);
    fs::create_dir_all(&work)?;
    if !binary().is_file() {
        bail!("build it first: cargo build --release");
    }
    let wanted: Vec<String> = args.collect();
    println!("| Crate | Agent ended | Rounds | Tests passed/failed | Time |");
    println!("| --- | --- | --- | --- | --- |");
    std::io::stdout().flush()?;
    for case in cases().iter().filter(|case| wanted.is_empty() || wanted.contains(&case.name)) {
        match run_case(case, &work) {
            Ok(row) => println!("{row}"),
            Err(err) => println!("| {} | setup failed: {err:#} | | | |", case.name),
        }
    }
    Ok(())
}
