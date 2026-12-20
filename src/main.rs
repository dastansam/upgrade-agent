mod cargo;
mod deps;
mod edit;
mod git;
mod llm;
mod prompt;
mod report;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use clap::Parser;

use cargo::{Failure, Outcome, Progress};
use llm::{Message, Nexus};
use report::{Round, RoundResult};

const REPORT: &str = "upgrade-report.md";

/// Fix a crate after a breaking dependency upgrade: loops over `cargo check`
/// and `cargo test`, asking Fireworks Nexus for each fix, on its own git branch.
#[derive(Parser)]
struct Args {
    /// The crate, with the dependency already bumped and committed
    #[arg(default_value = ".")]
    dir: PathBuf,
    /// Most Nexus calls to make, over both stages
    #[arg(long, default_value_t = 15)]
    max_rounds: usize,
    /// Longest reply to allow, reasoning included
    #[arg(long, default_value_t = 16384)]
    max_tokens: u32,
    /// Where the chat completions API lives
    #[arg(long, default_value = "https://api.fireworks.ai/inference/v1")]
    base_url: String,
}

struct Best {
    progress: Progress,
    round: usize,
    commit: String,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = Args::parse();
    let started = Instant::now();
    let root = args.dir.canonicalize().context("no such crate directory")?;
    ensure_workspace_root(&root)?;
    let nexus = Nexus {
        http: reqwest::Client::builder().timeout(Duration::from_secs(600)).build()?,
        base_url: args.base_url,
        key: std::env::var("FIREWORKS_API_KEY").context("FIREWORKS_API_KEY is not set")?,
        max_tokens: args.max_tokens,
    };
    git::ensure_clean(&root)?;
    let start = git::head(&root)?;
    let branch = git::start_branch(&root)?;
    println!("On branch {branch}, started from {start}");

    let mut rounds = Vec::new();
    let mut best = None;
    let result = fix(&root, &nexus, args.max_rounds, &start, &mut rounds, &mut best).await;

    // The report is written however the run ended, a failed call included.
    let ending = match (&result, &best) {
        (Ok(true), _) => "`cargo check` and `cargo test` are green.".to_string(),
        (_, best) => {
            let reason = match &result {
                Err(err) => format!("Stopped by an error: {err:#}"),
                Ok(_) => format!("Gave up after {} rounds.", rounds.len()),
            };
            let best = best.as_ref().map_or(String::new(), |best| {
                format!("\n\nBest state: {} after round {}, commit `{}`.", best.progress, best.round, best.commit)
            });
            format!("{reason}{best}")
        }
    };
    let text = report::render(&ending, &branch, &start, &rounds, started.elapsed());
    println!("\n{text}");
    fs::write(root.join(REPORT), &text)?;
    git::commit_report(&root, REPORT)?;
    if !matches!(result, Ok(true)) {
        bail!("{} is not green yet, the work so far is on branch {branch}", root.display());
    }
    Ok(())
}

/// Error paths are relative to the workspace root, so that is where to run.
fn ensure_workspace_root(root: &Path) -> Result<()> {
    let output = Command::new("cargo")
        .args(["locate-project", "--workspace", "--message-format=plain"])
        .current_dir(root)
        .output()
        .context("cannot run cargo")?;
    ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let manifest = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    let workspace = manifest.parent().context("cargo gave no manifest path")?.canonicalize()?;
    ensure!(workspace == root, "run this on the workspace root, {}", workspace.display());
    Ok(())
}

/// Returns whether the crate ended up green.
async fn fix(
    root: &Path,
    nexus: &Nexus,
    max_rounds: usize,
    start: &str,
    rounds: &mut Vec<Round>,
    best: &mut Option<Best>,
) -> Result<bool> {
    let mut state = cargo::evaluate(root)?;
    println!("Start: {}", state.progress);
    *best = Some(Best { progress: state.progress, round: 0, commit: start.to_string() });

    // One conversation per failure, so "that fix" means something to the model.
    let mut chat = Vec::new();
    while let Some(target) = state.failures.first().cloned() {
        if rounds.len() == max_rounds {
            return Ok(false);
        }
        let number = rounds.len() + 1;
        println!("\nRound {number}: {}", target.title);
        if chat.is_empty() {
            chat = prompt::open(root, &target, &state.failures);
        }
        let reply = nexus.ask(&chat).await?;
        println!(
            "  {} answered in {:.1}s, {} tokens in, {} out",
            reply.model,
            reply.time.as_secs_f64(),
            reply.prompt_tokens,
            reply.completion_tokens
        );
        let text = if reply.text.is_empty() { "(empty reply)" } else { &reply.text };
        chat.push(Message::assistant(text));

        let mut applied = edit::apply(root, &reply.text);
        if applied.count == 0 && reply.cut_off {
            applied.refused = vec!["the reply was cut off at the token limit, think briefly and send only the JSON".into()];
        }
        for reason in &applied.refused {
            println!("  refused: {reason}");
        }
        let refused = applied.refused.join("\n");
        let before = state.progress;
        let result = if applied.count == 0 {
            chat.push(Message::user(format!("No edit was applied:\n{refused}")));
            RoundResult::NoEdit
        } else {
            let commit = git::commit_all(root, &format!("round {number}: {}", target.title))?;
            let next = cargo::evaluate(root)?;
            let after = next.progress;
            if after < before {
                git::undo_last_commit(root)?;
                let new = new_failure(&state, &next);
                chat.push(Message::user(format!(
                    "That fix made things worse: {}\n\n{}\n\nIt was rolled back, so the files are as they were before it. Try another fix.",
                    new.title, new.detail
                )));
                RoundResult::RolledBack(after)
            } else {
                if best.as_ref().is_none_or(|best| after > best.progress) {
                    *best = Some(Best { progress: after, round: number, commit });
                }
                let again = next.failures.first().filter(|f| f.is_same(&target) && after == before);
                match again {
                    Some(failure) => chat.push(Message::user(format!(
                        "The edits were applied, but the same error is there again. {refused}\n\n{}",
                        prompt::describe(root, failure, &next.failures)
                    ))),
                    None => chat.clear(),
                }
                state = next;
                RoundResult::Kept(after)
            }
        };
        println!("  {result}");
        rounds.push(Round::new(&target.title, before, &reply, result));
    }
    Ok(true)
}

/// What a bad fix broke: the first failure that was not there before it.
fn new_failure<'a>(before: &Outcome, after: &'a Outcome) -> &'a Failure {
    after
        .failures
        .iter()
        .find(|new| !before.failures.iter().any(|old| old.is_same(new)))
        .unwrap_or(&after.failures[0])
}
