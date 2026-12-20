//! Runs the real binary on a small broken crate, with a local server that
//! plays Nexus and answers from a script.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

/// Serves one scripted reply per request, as a different model each time. An
/// empty one stands for a model that spent the whole token limit on thinking.
fn fake_nexus(replies: Vec<String>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    thread::spawn(move || {
        for (index, reply) in replies.into_iter().enumerate() {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            seen.lock().unwrap().push(serde_json::from_slice(&body).unwrap());
            let answer = json!({
                "model": format!("model-{}", index + 1),
                "choices": [{
                    "message": {"role": "assistant", "content": reply},
                    "finish_reason": if reply.is_empty() { "length" } else { "stop" },
                }],
                "usage": {"prompt_tokens": 100, "completion_tokens": 10, "total_tokens": 110},
            })
            .to_string();
            let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close";
            write!(reader.get_mut(), "{head}\r\ncontent-length: {}\r\n\r\n{answer}", answer.len()).unwrap();
        }
    });
    (url, requests)
}

fn edits(edits: &[(&str, &str, &str)]) -> String {
    let edits: Vec<Value> = edits
        .iter()
        .map(|(file, find, replace)| json!({"file": file, "find": find, "replace": replace}))
        .collect();
    json!({ "edits": edits }).to_string()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// The library has one error. It hides two more in the integration test, and
/// those hide that `double` gives the wrong answer once it compiles.
fn broken_crate(dir: &Path) -> PathBuf {
    let root = dir.join("krate");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("tests")).unwrap();
    let files = [
        ("Cargo.toml", "[package]\nname = \"krate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        (".gitignore", "/target\n/Cargo.lock\n"),
        ("src/lib.rs", "pub fn double(x: u32) -> u32 {\n    missing(x)\n}\n"),
        (
            "tests/it.rs",
            "#[test]\nfn doubles() {\n    assert_eq!(krate::double(2), 4);\n}\n\n\
             #[test]\nfn one() {\n    assert_eq!(gone_a(), 1);\n}\n\n\
             #[test]\nfn two() {\n    assert_eq!(gone_b(), 2);\n}\n",
        ),
    ];
    for (file, text) in files {
        fs::write(root.join(file), text).unwrap();
    }
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "test"]);
    git(&root, &["config", "user.email", "test@example.com"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "bump"]);
    root
}

fn run(root: &Path, url: &str, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_upgrade-agent"))
        .arg(root)
        .args(["--base-url", url])
        .args(extra)
        .env("FIREWORKS_API_KEY", "test-key")
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .unwrap()
}

fn last_message(request: &Value) -> &str {
    request["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap()
}

#[test]
fn loops_until_check_and_tests_are_green() {
    let dir = tempfile::tempdir().unwrap();
    let root = broken_crate(dir.path());
    let main = git(&root, &["rev-parse", "main"]);
    let (url, requests) = fake_nexus(vec![
        "I would rewrite it.".into(),
        edits(&[("src/lib.rs", "missing(x)", "worse_a(x) + worse_b(x)")]),
        edits(&[("src/lib.rs", "missing(x)", "x + 1")]),
        edits(&[("tests/it.rs", "gone_a()", "1"), ("tests/it.rs", "gone_b()", "2")]),
        edits(&[("src/lib.rs", "x + 1", "x * 2")]),
    ]);

    let output = run(&root, &url, &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));

    let requests = requests.lock().unwrap();
    assert_eq!(requests[0]["model"], "auto");
    assert!(last_message(&requests[0]).contains("    2 |     missing(x)"));
    assert!(last_message(&requests[1]).contains("No edit was applied"));
    // The model hears what its own fix broke, not the error it already knew.
    assert!(last_message(&requests[2]).contains("made things worse: E0425: cannot find function `worse_a`"));
    // Going from one error to two is progress when the library compiles now.
    let check_stage = last_message(&requests[3]);
    assert!(check_stage.contains("cannot find function `gone_a`"), "{check_stage}");
    assert!(check_stage.contains("cannot find function `gone_b`"), "the other error: {check_stage}");
    assert!(check_stage.contains("line "), "{check_stage}");
    let test_stage = last_message(&requests[4]);
    assert!(test_stage.contains("left: 3"), "the test output");
    assert!(test_stage.contains("assert_eq!(krate::double(2), 4)"), "the test source");
    assert!(test_stage.contains("x + 1"), "the code under test");

    let branch = git(&root, &["branch", "--show-current"]);
    assert!(branch.starts_with("upgrade-agent/"));
    assert_eq!(git(&root, &["rev-parse", "main"]), main);
    assert_eq!(git(&root, &["status", "--porcelain"]), "");
    assert_eq!(
        git(&root, &["log", "--format=%s", "--reverse", "main..HEAD"]).lines().collect::<Vec<_>>(),
        [
            "round 3: E0425: cannot find function `missing` in this scope",
            "round 4: E0425: cannot find function `gone_a` in this scope",
            "round 5: test doubles failed",
            "upgrade report",
        ]
    );

    let report = fs::read_to_string(root.join("upgrade-report.md")).unwrap();
    assert!(stdout.contains(&report));
    assert!(report.contains("- Rounds: 5, of which 1 rolled back"));
    assert!(report.contains("- Tokens: 550 (500 in, 50 out)"));
    for model in 1..=5 {
        assert!(report.contains(&format!("| model-{model} | 1 |")));
    }
}

#[test]
fn giving_up_names_the_best_commit_and_leaves_main_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = broken_crate(dir.path());
    let main = git(&root, &["rev-parse", "main"]);
    let (url, _) = fake_nexus(vec![
        edits(&[("src/lib.rs", "missing(x)", "x + 1")]),
        edits(&[("tests/it.rs", "gone_a()", "worse_a() + worse_b()")]),
    ]);

    let output = run(&root, &url, &["--max-rounds", "2"]);
    assert!(!output.status.success());

    let best = git(&root, &["rev-parse", "--short", "HEAD~1"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(&format!("Best state: 2 check errors after round 1, commit `{best}`")), "{stdout}");
    assert!(stdout.contains(&git(&root, &["branch", "--show-current"])));
    assert_eq!(git(&root, &["rev-parse", "main"]), main);
}

#[test]
fn a_model_that_ran_out_of_tokens_is_told_so() {
    let dir = tempfile::tempdir().unwrap();
    let root = broken_crate(dir.path());
    let (url, requests) = fake_nexus(vec![String::new(), edits(&[("src/lib.rs", "missing(x)", "x * 2")])]);

    run(&root, &url, &["--max-rounds", "2"]);

    // "Not the JSON asked for" would send it off to think just as long again.
    let requests = requests.lock().unwrap();
    assert!(last_message(&requests[1]).contains("cut off at the token limit"), "{}", last_message(&requests[1]));
}

#[test]
fn refuses_to_start_on_a_dirty_tree() {
    let dir = tempfile::tempdir().unwrap();
    let root = broken_crate(dir.path());
    fs::write(root.join("src/lib.rs"), "// work in progress\n").unwrap();

    let output = run(&root, "http://127.0.0.1:1", &[]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not clean"));
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
    assert_eq!(fs::read_to_string(root.join("src/lib.rs")).unwrap(), "// work in progress\n");
}
