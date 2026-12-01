use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use unicode_normalization::UnicodeNormalization;

fn vault(files: &[(&str, &str)]) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("pkm.yaml"), "vault_path: .").unwrap();
    for (name, body) in files {
        let path = root.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    root
}

fn nfd(name: &str) -> String {
    name.nfd().collect()
}

fn write(root: &Path, relative: &str, body: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pkm"))
        .args(args)
        .env("PKM_NO_UPDATE_CHECK", "1")
        .current_dir(root)
        .output()
        .unwrap()
}
#[test]
fn moving_and_renaming_preserves_incoming_outgoing_and_competing_targets() {
    let incoming = "![[A/Note#^id|label]] [note](../A/Note.md) [[B/Note]]";
    let root = vault(&[
        ("A/Note.md", "[data](./Data.md) [[#Summary]]"),
        ("B/Note.md", "other"),
        ("A/Data.md", "data"),
        ("Diary/Today.md", incoming),
        ("B/Index.md", "[[Note]]"),
        ("C/Index.md", "[[New]]"),
        ("D/New.md", "existing"),
    ]);
    let p = root.path();
    let command = ["move", "A/Note.md", "C/New.md"];
    let preview = run(
        p,
        &[&command[..], &["--dry-run", "--format", "json"]].concat(),
    );
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert!(plan["changes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["resolved"] == "A/Data.md" && c["line"] == 1));
    assert_eq!(
        fs::read_to_string(p.join("Diary/Today.md")).unwrap(),
        incoming
    );
    let result = run(p, &command);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for (path, body) in [
        ("C/New.md", "[data](../A/Data.md) [[#Summary]]"),
        ("B/Note.md", "other"),
        (
            "Diary/Today.md",
            "![[C/New#^id|label]] [note](../C/New.md) [[B/Note]]",
        ),
        ("B/Index.md", "[[Note]]"),
        ("C/Index.md", "[[D/New|New]]"),
    ] {
        assert_eq!(fs::read_to_string(p.join(path)).unwrap(), body);
    }
}
#[test]
fn ambiguous_source_or_affected_reference_stops_before_the_move() {
    let root = vault(&[
        ("A/Note.md", "a"),
        ("B/Note.md", "b"),
        ("Index.md", "heading\n[[Note]]"),
    ]);
    let p = root.path();
    for args in [
        ["rename", "Note", "Next"],
        ["rename", "A/Note.md", "Next"],
        ["move", "Missing/Note.md", "New/"],
    ] {
        let output = run(p, &args);
        assert!(!output.status.success());
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        if args[1] == "A/Note.md" {
            assert!(
                diagnostic.contains("Index.md:2")
                    && diagnostic.contains("A/Note.md")
                    && diagnostic.contains("B/Note.md")
            );
        }
        assert_eq!(fs::read_to_string(p.join("A/Note.md")).unwrap(), "a");
        assert_eq!(fs::read_to_string(p.join("B/Note.md")).unwrap(), "b");
    }
}

#[test]
fn directory_move_resolves_case_and_normalization_and_keeps_the_real_source_spelling() {
    let root = vault(&[]);
    let p = root.path();
    let stored = nfd("ガイド");
    write(p, &format!("{stored}/README.md"), "guide\n");
    write(p, "Index.md", "[[ガイド/README]]\n");
    write(p, "Archive/keep.md", "archive\n");

    let preview = run(
        p,
        &[
            "move",
            "ガイド",
            "archive/NewFolder/",
            "--dry-run",
            "--format",
            "json",
        ],
    );
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(plan["old_path"], stored);
    assert_eq!(plan["new_path"], format!("Archive/NewFolder/{stored}"));
    assert!(!p.join("Archive/NewFolder").exists());
    assert_eq!(
        fs::read_to_string(p.join("Index.md")).unwrap(),
        "[[ガイド/README]]\n"
    );

    let moved = run(p, &["move", "ガイド", "archive/NewFolder/"]);
    assert!(
        moved.status.success(),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );
    let destination = p.join("Archive/NewFolder");
    let names = fs::read_dir(&destination)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    assert!(names.iter().any(|name| name == &stored), "{names:?}");
    assert_eq!(
        fs::read_to_string(p.join("Index.md")).unwrap(),
        format!("[[Archive/NewFolder/{stored}/README]]\n")
    );
}

#[test]
fn case_different_source_components_work_for_directory_move_single_move_and_rename() {
    let root = vault(&[]);
    let p = root.path();
    write(p, "Guide/README.md", "guide\n");
    write(p, "DirIndex.md", "[[Guide/README]]\n");
    write(p, "A/Note.md", "note\n");
    write(p, "MoveIndex.md", "[[A/Note]]\n");
    write(p, "Sub/Note.md", "rename\n");
    write(p, "RenameIndex.md", "[[Sub/Note]]\n");

    for args in [
        vec!["move", "gUiDe", "Archive/"],
        vec!["move", "a/nOtE.MD", "Archive/"],
        vec!["rename", "sUb/nOtE.MD", "Final"],
    ] {
        let output = run(p, &args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    assert!(p.join("Archive/Guide/README.md").exists());
    assert!(p.join("Archive/Note.md").exists());
    assert!(p.join("Sub/Final.md").exists());
    assert_eq!(
        fs::read_to_string(p.join("DirIndex.md")).unwrap(),
        "[[Archive/Guide/README]]\n"
    );
    assert_eq!(
        fs::read_to_string(p.join("MoveIndex.md")).unwrap(),
        "[[Archive/Note]]\n"
    );
    assert_eq!(
        fs::read_to_string(p.join("RenameIndex.md")).unwrap(),
        "[[Sub/Final]]\n"
    );
}

#[test]
fn case_only_rename_changes_the_entry_spelling_and_updates_links() {
    let root = vault(&[("note.md", "note\n"), ("Index.md", "[[note]]\n")]);
    let p = root.path();

    let output = run(p, &["rename", "note", "Note", "--format", "json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(p.join("Index.md")).unwrap(),
        "[[Note]]\n"
    );
    let entries = fs::read_dir(p)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    assert!(entries.iter().any(|name| name == "Note.md"), "{entries:?}");
    assert!(!entries.iter().any(|name| name == "note.md"), "{entries:?}");
}

#[test]
fn folded_path_ambiguity_lists_candidates_and_does_not_move_anything_when_supported() {
    let root = vault(&[]);
    let p = root.path();
    let mut pair = None;
    for (first, second) in [
        (nfd("ガイド"), "ガイド".to_string()),
        ("Guide".to_string(), "guide".to_string()),
    ] {
        let first_path = p.join(&first);
        let second_path = p.join(&second);
        fs::create_dir(&first_path).unwrap();
        match fs::create_dir(&second_path) {
            Ok(()) => {
                let entries = fs::read_dir(p)
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .collect::<Vec<_>>();
                if entries.iter().any(|name| name == &first)
                    && entries.iter().any(|name| name == &second)
                {
                    pair = Some((first, second));
                    break;
                }
                fs::remove_dir_all(&first_path).unwrap();
                fs::remove_dir_all(&second_path).unwrap();
            }
            Err(_) => fs::remove_dir_all(&first_path).unwrap(),
        }
    }
    let Some((first, second)) = pair else {
        eprintln!("skipping folded path ambiguity: filesystem cannot store distinct NFC/NFD or case-only directory entries");
        return;
    };

    write(p, &format!("{first}/Note.md"), "first\n");
    write(p, &format!("{second}/Note.md"), "second\n");
    for args in [
        vec!["move", first.as_str(), "Archive/"],
        vec!["move", &format!("{first}/Note.md"), "Archive/"],
        vec!["rename", &format!("{first}/Note.md"), "Next"],
    ] {
        let output = run(p, &args);
        assert!(!output.status.success(), "{args:?}");
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(diagnostic.contains("Ambiguous"), "{diagnostic}");
        assert!(diagnostic.contains(&first), "{diagnostic}");
        assert!(diagnostic.contains(&second), "{diagnostic}");
        assert_eq!(
            fs::read_to_string(p.join(format!("{first}/Note.md"))).unwrap(),
            "first\n"
        );
        assert_eq!(
            fs::read_to_string(p.join(format!("{second}/Note.md"))).unwrap(),
            "second\n"
        );
        assert!(!p.join("Archive").exists());
    }
}

#[test]
fn a_move_warns_when_it_resolves_inbound_links_but_updates_none() {
    let root = vault(&[("Guide/README.md", "guide\n"), ("Index.md", "[[README]]\n")]);
    let output = run(root.path(), &["move", "Guide", "Archive/"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("inbound link"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(root.path().join("Index.md")).unwrap(),
        "[[README]]\n"
    );
}

#[test]
fn a_move_without_inbound_links_does_not_print_the_link_warning() {
    let root = vault(&[("Guide/README.md", "guide\n")]);
    let output = run(root.path(), &["move", "Guide", "Archive/"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !String::from_utf8_lossy(&output.stderr).contains("inbound link"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn rename_rewrites_table_escaped_wikilinks_and_keeps_the_alias() {
    let original = "| [[Target\\|alias]] |\n";
    let root = vault(&[("Target.md", "target\n"), ("Index.md", original)]);
    let p = root.path();

    let preview = run(
        p,
        &[
            "rename",
            "Target",
            "Renamed",
            "--dry-run",
            "--format",
            "json",
        ],
    );
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(plan["changes"].as_array().unwrap().len(), 1);
    assert_eq!(plan["changes"][0]["before"], "[[Target\\|alias]]");
    assert_eq!(plan["changes"][0]["after"], "[[Renamed\\|alias]]");
    assert_eq!(fs::read_to_string(p.join("Index.md")).unwrap(), original);

    let renamed = run(p, &["rename", "Target", "Renamed"]);
    assert!(
        renamed.status.success(),
        "{}",
        String::from_utf8_lossy(&renamed.stderr)
    );
    assert_eq!(
        fs::read_to_string(p.join("Index.md")).unwrap(),
        "| [[Renamed\\|alias]] |\n"
    );
}

#[test]
fn single_file_move_rewrites_table_escaped_wikilinks_and_keeps_the_alias() {
    let original = "| [[Target\\|alias]] |\n";
    let root = vault(&[
        ("Target.md", "target\n"),
        ("A/Target.md", "other target\n"),
        ("Index.md", original),
    ]);
    let p = root.path();

    let preview = run(
        p,
        &["move", "Target.md", "Z/", "--dry-run", "--format", "json"],
    );
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(plan["changes"].as_array().unwrap().len(), 1);
    assert_eq!(plan["changes"][0]["before"], "[[Target\\|alias]]");
    assert_eq!(plan["changes"][0]["after"], "[[Z/Target\\|alias]]");
    assert_eq!(fs::read_to_string(p.join("Index.md")).unwrap(), original);

    let moved = run(p, &["move", "Target.md", "Z/"]);
    assert!(
        moved.status.success(),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );
    assert_eq!(
        fs::read_to_string(p.join("Index.md")).unwrap(),
        "| [[Z/Target\\|alias]] |\n"
    );
}

#[test]
fn rename_leaves_links_in_code_untouched_and_dry_run_lists_only_prose() {
    let original = concat!(
        "See [[Target]].\n",
        "\n",
        "```markdown\n",
        "[[Target]]\n",
        "```\n",
        "\n",
        "    [[Target]]\n",
        "\n",
        "Inline `[[Target]]`.\n",
    );
    let root = vault(&[("Target.md", "target\n"), ("Index.md", original)]);
    let p = root.path();

    let preview = run(
        p,
        &[
            "rename",
            "Target",
            "Renamed",
            "--dry-run",
            "--format",
            "json",
        ],
    );
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    let changes = plan["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{changes:#?}");
    assert_eq!(changes[0]["line"], 1);
    assert_eq!(changes[0]["before"], "[[Target]]");
    assert_eq!(changes[0]["after"], "[[Renamed]]");
    assert_eq!(fs::read_to_string(p.join("Index.md")).unwrap(), original);

    let renamed = run(p, &["rename", "Target", "Renamed"]);
    assert!(
        renamed.status.success(),
        "{}",
        String::from_utf8_lossy(&renamed.stderr)
    );
    assert_eq!(
        fs::read_to_string(p.join("Index.md")).unwrap(),
        concat!(
            "See [[Renamed]].\n",
            "\n",
            "```markdown\n",
            "[[Target]]\n",
            "```\n",
            "\n",
            "    [[Target]]\n",
            "\n",
            "Inline `[[Target]]`.\n",
        )
    );
}

#[test]
fn single_file_move_leaves_links_in_code_untouched_and_dry_run_lists_only_prose() {
    let original = concat!(
        "See [[Target]].\n",
        "\n",
        "```markdown\n",
        "[[Target]]\n",
        "```\n",
        "\n",
        "    [[Target]]\n",
        "\n",
        "Inline `[[Target]]`.\n",
    );
    let root = vault(&[
        ("Target.md", "target\n"),
        ("A/Target.md", "other target\n"),
        ("Index.md", original),
    ]);
    let p = root.path();

    let preview = run(
        p,
        &["move", "Target.md", "Z/", "--dry-run", "--format", "json"],
    );
    assert!(
        preview.status.success(),
        "{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&preview.stdout).unwrap();
    let changes = plan["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{changes:#?}");
    assert_eq!(changes[0]["line"], 1);
    assert_eq!(changes[0]["before"], "[[Target]]");
    assert_eq!(changes[0]["after"], "[[Z/Target|Target]]");
    assert_eq!(fs::read_to_string(p.join("Index.md")).unwrap(), original);

    let moved = run(p, &["move", "Target.md", "Z/"]);
    assert!(
        moved.status.success(),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );
    assert_eq!(
        fs::read_to_string(p.join("Index.md")).unwrap(),
        concat!(
            "See [[Z/Target|Target]].\n",
            "\n",
            "```markdown\n",
            "[[Target]]\n",
            "```\n",
            "\n",
            "    [[Target]]\n",
            "\n",
            "Inline `[[Target]]`.\n",
        )
    );
}

#[test]
fn lint_backlinks_and_rename_agree_on_a_nonexistent_folder() {
    let root = vault(&[
        ("Notes/Thesis.md", "# Thesis"),
        ("Short.md", "[[Thesis]]"),
        ("Qualified.md", "[[Notes/Thesis]]"),
        ("Wrong.md", "[[Wrong/Thesis.md]]"),
    ]);
    let json = |args: &[&str], code| {
        let output = run(root.path(), &[args, &["--format", "json"]].concat());
        assert_eq!(output.status.code(), Some(code));
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let lint = json(&["lint", "--check", "broken-links"], 1);
    assert_eq!(lint["summary"]["broken_links"], 1);
    assert_eq!(lint["issues"][0]["file"], "Wrong.md");
    let backlinks = json(&["backlinks", "Notes/Thesis.md"], 0);
    let mut sources: Vec<_> = backlinks
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["source"].as_str().unwrap())
        .collect();
    sources.sort();
    assert_eq!(sources, ["Qualified.md", "Short.md"]);
    let plan = json(&["rename", "Notes/Thesis.md", "Paper", "--dry-run"], 0);
    assert_eq!(
        plan["files_to_update"],
        serde_json::json!(["Qualified.md", "Short.md"])
    );
}
