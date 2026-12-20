use std::collections::BTreeMap;
use std::fmt::Write;
use std::time::Duration;

use crate::cargo::Progress;
use crate::llm::Reply;

pub struct Round {
    pub error: String,
    pub before: Progress,
    pub model: String,
    pub time: Duration,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub result: RoundResult,
}

pub enum RoundResult {
    Kept(Progress),
    RolledBack(Progress),
    NoEdit,
}

impl Round {
    pub fn new(error: &str, before: Progress, reply: &Reply, result: RoundResult) -> Self {
        Self {
            error: error.to_string(),
            before,
            model: reply.model.clone(),
            time: reply.time,
            prompt_tokens: reply.prompt_tokens,
            completion_tokens: reply.completion_tokens,
            result,
        }
    }
}

impl std::fmt::Display for RoundResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RoundResult::Kept(after) if after.remaining() == 0 => write!(f, "kept, all green"),
            RoundResult::Kept(after) => write!(f, "kept, now {after}"),
            RoundResult::RolledBack(after) => write!(f, "rolled back, it led to {after}"),
            RoundResult::NoEdit => write!(f, "no edit applied"),
        }
    }
}

/// `ending` says in one sentence how the run ended.
pub fn render(ending: &str, branch: &str, start: &str, rounds: &[Round], wall: Duration) -> String {
    let mut out = String::new();
    let rolled_back = rounds.iter().filter(|r| matches!(r.result, RoundResult::RolledBack(_))).count();
    let nexus_time: Duration = rounds.iter().map(|r| r.time).sum();
    let prompt: u64 = rounds.iter().map(|r| r.prompt_tokens).sum();
    let completion: u64 = rounds.iter().map(|r| r.completion_tokens).sum();

    let _ = writeln!(out, "# Upgrade report\n\n{ending}\n");
    let _ = writeln!(out, "- Branch: `{branch}`, started from `{start}`");
    let _ = writeln!(out, "- Rounds: {}, of which {rolled_back} rolled back", rounds.len());
    let _ = writeln!(
        out,
        "- Time: {:.1}s in total, {:.1}s of it waiting for Nexus",
        wall.as_secs_f64(),
        nexus_time.as_secs_f64()
    );
    let _ = writeln!(out, "- Tokens: {} ({prompt} in, {completion} out)", prompt + completion);
    if rounds.is_empty() {
        return out;
    }

    let mut by_model: BTreeMap<&str, usize> = BTreeMap::new();
    for round in rounds {
        *by_model.entry(&round.model).or_default() += 1;
    }
    let _ = writeln!(out, "\n## Nexus routing\n\n| Model | Rounds |\n| --- | --- |");
    for (model, count) in by_model {
        let _ = writeln!(out, "| {model} | {count} |");
    }

    let _ = writeln!(out, "\n## Rounds\n\n| # | Error | Before | Nexus picked | Time | Tokens in/out | Result |");
    let _ = writeln!(out, "| --- | --- | --- | --- | --- | --- | --- |");
    for (index, round) in rounds.iter().enumerate() {
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {:.1}s | {}/{} | {} |",
            index + 1,
            round.error.replace('|', "\\|"),
            round.before,
            round.model,
            round.time.as_secs_f64(),
            round.prompt_tokens,
            round.completion_tokens,
            round.result
        );
    }
    out
}
