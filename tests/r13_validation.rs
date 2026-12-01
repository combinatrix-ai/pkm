use std::path::Path;
use std::process::{Command, Output};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pkm"))
        .args(args)
        .current_dir(root)
        .env("HOME", root)
        .env("PKM_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap()
}

fn vault() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("pkm.yaml"), "vault_path: .\n").unwrap();
    dir
}

#[test]
fn invalid_task_status_names_valid_values_and_exits_one() {
    let dir = vault();
    std::fs::write(
        dir.path().join("pkm.yaml"),
        "vault_path: .\ntasks:\n  statuses:\n    forward:\n      char: \">\"\n      closed: true\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("Tasks.md"), "- [ ] Open\n- [>] Forward\n").unwrap();

    let invalid = run(dir.path(), &["tasks", "--status", "opne"]);
    let stderr = String::from_utf8_lossy(&invalid.stderr);
    assert_eq!(invalid.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("opne"), "{stderr}");
    for status in ["all", "cancel", "done", "forward", "open", "wip"] {
        assert!(stderr.contains(status), "missing {status:?}: {stderr}");
    }

    let configured = run(
        dir.path(),
        &["tasks", "--status", "forward", "--format", "json"],
    );
    assert!(
        configured.status.success(),
        "{}",
        String::from_utf8_lossy(&configured.stderr)
    );
    let tasks: Vec<serde_json::Value> = serde_json::from_slice(&configured.stdout).unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["status"], "forward");
}

#[test]
fn task_tag_filter_accepts_a_leading_hash() {
    let dir = vault();
    std::fs::write(
        dir.path().join("Tasks.md"),
        "- [ ] Work item #work\n- [ ] Home item #home\n",
    )
    .unwrap();

    let output = run(dir.path(), &["tasks", "--tag", "#work", "--format", "json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tasks: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["text"], "Work item #work");
}

#[test]
fn task_format_errors_name_the_valid_values_and_exit_one() {
    let dir = vault();

    let output = run(dir.path(), &["tasks", "-f", "jsno"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    for format in ["text", "json", "paths"] {
        assert!(stderr.contains(format), "missing {format:?}: {stderr}");
    }
}

#[test]
fn query_format_errors_name_the_valid_values_and_exit_one() {
    let dir = vault();

    let output = run(dir.path(), &["query", "--format", "jsno"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    for format in ["text", "json", "paths"] {
        assert!(stderr.contains(format), "missing {format:?}: {stderr}");
    }
}

#[test]
fn ambiguous_where_expression_is_an_error() {
    let dir = vault();
    std::fs::write(dir.path().join("Summary.md"), "---\nsummary: a=b\n---\n").unwrap();

    let output = run(
        dir.path(),
        &["query", "--where", "summary~a=b", "--format", "json"],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "stdout: {}",
        output.stdout.escape_ascii()
    );
    assert!(stderr.contains("--where"), "{stderr}");
}
