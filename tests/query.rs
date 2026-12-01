use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;

fn vault(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("pkm.yaml"), "vault_path: .\n").unwrap();
    for (relative, content) in files {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    dir
}

fn pkm(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pkm"))
        .args(args)
        .current_dir(root)
        .env("HOME", root)
        .env("PKM_NO_UPDATE_CHECK", "1")
        .output()
        .expect("pkm runs")
}

fn number_note() -> (&'static str, &'static str) {
    ("Numbers.md", "---\nyear: 2024\nratio: 1.25\n---\n")
}

#[test]
fn query_text_keeps_yaml_integer_and_float_rendering() {
    let dir = vault(&[number_note()]);
    let output = pkm(
        dir.path(),
        &["query", "--field", "year", "--field", "ratio"],
    );
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("2024"), "{stdout}");
    assert!(stdout.contains("1.25"), "{stdout}");
    assert!(!stdout.contains("2024.0"), "{stdout}");
}

#[test]
fn query_json_keeps_yaml_integer_and_float_types() {
    let dir = vault(&[number_note()]);
    let output = pkm(
        dir.path(),
        &[
            "query", "--field", "year", "--field", "ratio", "--format", "json",
        ],
    );
    assert!(output.status.success());
    let records: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(records[0]["year"].as_i64(), Some(2024));
    assert_eq!(records[0]["ratio"].as_f64(), Some(1.25));
}

#[test]
fn frontmatter_get_json_keeps_yaml_integer_and_float_types() {
    let dir = vault(&[number_note()]);
    let output = pkm(
        dir.path(),
        &["frontmatter", "get", "Numbers.md", "-f", "json"],
    );
    assert!(output.status.success());
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(metadata["year"].as_i64(), Some(2024));
    assert_eq!(metadata["ratio"].as_f64(), Some(1.25));
}

#[test]
fn query_from_matches_whole_path_components_and_exact_files() {
    let dir = vault(&[
        ("Projects/inside.md", "inside\n"),
        ("Projects/Nested/deep.md", "deep\n"),
        ("Projects-old/other.md", "other\n"),
        ("Projects-old.md", "sibling note\n"),
        ("Projects.md", "same stem\n"),
    ]);

    let output = pkm(
        dir.path(),
        &["query", "--from", "Projects", "--format", "paths"],
    );
    assert!(output.status.success());
    let paths: Vec<&str> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(paths, ["Projects/Nested/deep.md", "Projects/inside.md"]);

    let output = pkm(
        dir.path(),
        &["query", "--from", "Projects/inside.md", "--format", "paths"],
    );
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Projects/inside.md\n"
    );
}
