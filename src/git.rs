use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, ensure};

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .context("cannot run git")?;
    ensure!(
        output.status.success(),
        "git {} failed:\n{}{}",
        args.join(" "),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim_end().to_string())
}

/// Every rollback is a `reset --hard`, so nothing uncommitted may be around.
pub fn ensure_clean(root: &Path) -> Result<()> {
    let status = git(root, &["status", "--porcelain"])?;
    ensure!(status.is_empty(), "the git tree is not clean, commit or stash first:\n{status}");
    Ok(())
}

pub fn head(root: &Path) -> Result<String> {
    git(root, &["rev-parse", "--short", "HEAD"])
}

/// Creates `upgrade-agent/<unix-ts>` and switches to it.
pub fn start_branch(root: &Path) -> Result<String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let branch = format!("upgrade-agent/{now}");
    git(root, &["switch", "--quiet", "-c", &branch])?;
    Ok(branch)
}

pub fn is_tracked(root: &Path, file: &Path) -> bool {
    git(root, &["ls-files", "--error-unmatch", "--", &file.to_string_lossy()]).is_ok()
}

pub fn commit_all(root: &Path, message: &str) -> Result<String> {
    git(root, &["commit", "--quiet", "-am", message])?;
    head(root)
}

pub fn undo_last_commit(root: &Path) -> Result<()> {
    git(root, &["reset", "--quiet", "--hard", "HEAD~1"])?;
    Ok(())
}

pub fn commit_report(root: &Path, file: &str) -> Result<()> {
    git(root, &["add", "--", file])?;
    git(root, &["commit", "--quiet", "-am", "upgrade report"])?;
    Ok(())
}
