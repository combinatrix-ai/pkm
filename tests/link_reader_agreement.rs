use std::fs;
use std::process::{Command, Output};

use tempfile::{tempdir, TempDir};

fn vault(files: &[(&str, &str)]) -> TempDir {
    let root = tempdir().unwrap();
    fs::write(root.path().join("pkm.yaml"), "vault_path: .\n").unwrap();
    for (relative, content) in files {
        let path = root.path().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    root
}

fn run(root: &TempDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pkm"))
        .args(args)
        .current_dir(root.path())
        .output()
        .unwrap()
}

fn json(root: &TempDir, args: &[&str], exit: i32) -> serde_json::Value {
    let output = run(root, args);
    assert_eq!(
        output.status.code(),
        Some(exit),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn table_link_shapes_reach_broken_links_backlinks_and_orphans() {
    let root = vault(&[
        (
            "Source.md",
            "---\ntags: [\"[[Yaml Tag Is Not A Link]]\"]\nrelated: \"[[Frontmatter Target]]\"\n---\n| [[Missing\\|alias]] | [[Target\\|alias]] | [encoded](a%23b.md) | [[Bracket Target|see [1]]] | [[Frontmatter Target]] | [caret](caret^name.md) |\n",
        ),
        ("Target.md", "A target.\n"),
        ("a#b.md", "A hash in the filename.\n"),
        ("caret^name.md", "A caret in the filename.\n"),
        ("Bracket Target.md", "A target with a bracketed alias.\n"),
        ("Frontmatter Target.md", "A frontmatter target.\n"),
    ]);

    let broken = json(&root, &["broken-links", "--format", "json"], 0);
    let broken_targets: Vec<&str> = broken
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| issue["target"].as_str().unwrap())
        .collect();
    assert_eq!(broken_targets, ["Missing"]);

    let lint = json(
        &root,
        &["lint", "--check", "broken-links", "--format", "json"],
        1,
    );
    assert_eq!(lint["summary"]["broken_links"], 1);

    for target in [
        "Target.md",
        "a#b.md",
        "caret^name.md",
        "Bracket Target.md",
        "Frontmatter Target.md",
    ] {
        let backlinks = json(&root, &["backlinks", target, "--format", "json"], 0);
        assert!(
            backlinks
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["source"] == "Source.md"),
            "{target}: {backlinks:#}"
        );
    }

    let orphans = json(&root, &["orphans", "--format", "json"], 0);
    let orphan_paths: Vec<&str> = orphans
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    for target in [
        "Target.md",
        "a#b.md",
        "caret^name.md",
        "Bracket Target.md",
        "Frontmatter Target.md",
    ] {
        assert!(!orphan_paths.contains(&target), "{target}: {orphans:#}");
    }
    assert!(!broken_targets.contains(&"Yaml Tag Is Not A Link"));
}

#[test]
fn math_is_ignored_without_hiding_links_after_it_or_currency_links() {
    let root = vault(&[
        (
            "Source.md",
            "$$\n[1+x](1-x)=1-x^2\n$$\n$\\text{[[Inline Math]] #inline-math-tag}$\ncosts $5 and [[Note]] $10\n$$x$$[[After Math]]\n",
        ),
        ("Note.md", "A linked note.\n"),
        ("After Math.md", "A linked note after display math.\n"),
    ]);

    let broken = json(&root, &["broken-links", "--format", "json"], 0);
    assert_eq!(broken.as_array().unwrap().len(), 0, "{broken:#}");

    for target in ["Note.md", "After Math.md"] {
        let backlinks = json(&root, &["backlinks", target, "--format", "json"], 0);
        assert!(
            backlinks
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["source"] == "Source.md"),
            "{target}: {backlinks:#}"
        );
    }
}
