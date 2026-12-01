use std::fs;
use std::process::{Command, Output};

use tempfile::TempDir;

fn vault(files: &[(&str, &str)]) -> TempDir {
    let root = tempfile::tempdir().unwrap();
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
        .env("PKM_NO_UPDATE_CHECK", "1")
        .current_dir(root.path())
        .output()
        .unwrap()
}

fn backlinks(root: &TempDir, target: &str) -> Vec<String> {
    let output = run(root, &["backlinks", target, "--format", "json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let entries: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    entries
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["source"].as_str().unwrap().to_owned())
        .collect()
}

fn orphans(root: &TempDir) -> Vec<String> {
    let output = run(root, &["orphans", "--format", "json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn backlinks_and_orphans_use_the_same_resolved_incoming_edges() {
    let root = vault(&[
        ("a/Note.md", "Note in a.\n"),
        ("b/Note.md", "Note in b.\n"),
        ("sources/A.md", "[[a/Note]]\n"),
        ("sources/B.md", "[[b/Note]]\n"),
        ("metadata/Tags.md", "---\ntags: [\"[[a/Note]]\"]\n---\n"),
        ("orphan/Lonely.md", "No incoming links.\n"),
        ("self/Self.md", "[[self/Self]]\n"),
    ]);

    assert_eq!(backlinks(&root, "a/Note.md"), ["sources/A.md"]);
    assert_eq!(backlinks(&root, "b/Note.md"), ["sources/B.md"]);
    assert_eq!(backlinks(&root, "self/Self.md"), ["self/Self.md"]);

    let orphan_paths = orphans(&root);
    for note in [
        "a/Note.md",
        "b/Note.md",
        "sources/A.md",
        "sources/B.md",
        "metadata/Tags.md",
        "orphan/Lonely.md",
        "self/Self.md",
    ] {
        assert_eq!(
            orphan_paths.iter().any(|path| path == note),
            backlinks(&root, note).is_empty(),
            "orphan status and backlinks disagree for {note}; orphans: {orphan_paths:?}"
        );
    }
}

#[test]
fn a_self_link_is_not_an_orphan() {
    let root = vault(&[("self/Self.md", "[[self/Self]]\n")]);

    assert_eq!(backlinks(&root, "self/Self.md"), ["self/Self.md"]);
    assert!(!orphans(&root).iter().any(|path| path == "self/Self.md"));
}

#[test]
fn backlinks_include_unresolved_links_for_a_missing_note() {
    let root = vault(&[
        ("refs/Bare.md", "[[Planned Note]]\n"),
        ("refs/BareWithExtension.md", "[[Planned Note.md]]\n"),
        ("refs/Qualified.md", "[[Ideas/Planned Note]]\n"),
        (
            "refs/QualifiedWithExtension.md",
            "[[Ideas/Planned Note.md]]\n",
        ),
        ("refs/Folded.md", "[[ideas/planned note]]\n"),
        ("refs/Other.md", "[[Other Note]]\n[[Ideas/Other Note]]\n"),
    ]);

    let mut bare_sources = backlinks(&root, "Planned Note");
    bare_sources.sort();
    assert_eq!(
        bare_sources,
        [
            "refs/Bare.md",
            "refs/BareWithExtension.md",
            "refs/Folded.md",
            "refs/Qualified.md",
            "refs/QualifiedWithExtension.md",
        ]
    );

    let mut qualified_sources = backlinks(&root, "Ideas/Planned Note");
    qualified_sources.sort();
    assert_eq!(
        qualified_sources,
        [
            "refs/Folded.md",
            "refs/Qualified.md",
            "refs/QualifiedWithExtension.md",
        ]
    );
}

#[test]
fn missing_note_fallback_excludes_links_that_resolve_to_an_existing_file() {
    let root = vault(&[
        ("Elsewhere/Planned Note.md", "The existing note.\n"),
        ("refs/Bare.md", "[[Planned Note]]\n"),
        ("refs/ResolvedPath.md", "[[Elsewhere/Planned Note]]\n"),
        ("refs/UnresolvedPath.md", "[[Ideas/Planned Note]]\n"),
    ]);

    assert_eq!(backlinks(&root, "Planned Note"), ["refs/UnresolvedPath.md"]);
}
