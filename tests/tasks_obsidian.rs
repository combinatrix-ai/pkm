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

fn vault(body: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("pkm.yaml"), "vault_path: .\n").unwrap();
    std::fs::write(dir.path().join("Tasks.md"), body).unwrap();
    dir
}

fn json_tasks(root: &Path, args: &[&str]) -> Vec<serde_json::Value> {
    let output = run(root, args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn markdown_task_recognition_matches_every_observed_obsidian_row() {
    let cases = [
        ("- [ ] dash", Some(("open", "dash"))),
        ("* [ ] star", Some(("open", "star"))),
        ("+ [ ] plus", Some(("open", "plus"))),
        ("1. [ ] ordered", Some(("open", "ordered"))),
        ("2) [ ] paren", Some(("open", "paren"))),
        ("> - [ ] quote", Some(("open", "quote"))),
        ("> > * [x] quote2", Some(("done", "quote2"))),
        ("- [!] bang", Some(("unknown", "bang"))),
        ("- [✓] unicode", Some(("unknown", "unicode"))),
        (
            "- []] closing bracket",
            Some(("unknown", "closing bracket")),
        ),
        ("- [ ] ", Some(("open", ""))),
        ("  - [/] indented", Some(("wip", "indented"))),
        ("\t- [-] tab", Some(("cancel", "tab"))),
        ("- [ ]\ttabafter", Some(("open", "tabafter"))),
        ("- [ ]", None),
        ("- [ ]x", None),
        ("- [ ]nospace2", None),
        ("-[ ] nospace", None),
        ("1.[ ] x", None),
        ("1.[ ] nodigitspace", None),
    ];
    let contents = cases
        .iter()
        .map(|(line, _)| *line)
        .collect::<Vec<_>>()
        .join("\n");
    let dir = vault(&contents);

    let tasks = json_tasks(
        dir.path(),
        &["tasks", "--status", "all", "--format", "json"],
    );
    let expected: Vec<_> = cases.iter().filter_map(|(_, expected)| *expected).collect();
    assert_eq!(tasks.len(), expected.len());
    for (task, (status, text)) in tasks.iter().zip(expected) {
        assert_eq!(task["status"], status);
        assert_eq!(task["text"], text);
        assert_eq!(
            task["closed"],
            matches!(status, "done" | "cancel" | "unknown")
        );
        assert_eq!(task["done"], status == "done");
    }

    let open = json_tasks(dir.path(), &["tasks", "--format", "json"]);
    let open_texts: Vec<_> = open
        .iter()
        .map(|task| task["text"].as_str().unwrap())
        .collect();
    assert_eq!(
        open_texts,
        ["dash", "star", "plus", "ordered", "paren", "quote", "", "indented", "tabafter",]
    );

    let included = json_tasks(dir.path(), &["tasks", "--all", "--format", "json"]);
    let unknown: Vec<_> = included
        .iter()
        .filter(|task| task["status"] == "unknown")
        .collect();
    assert_eq!(unknown.len(), 3);
    for task in &unknown {
        assert_eq!(task["closed"], true);
        assert_eq!(task["done"], false);
    }

    let unknown_only = json_tasks(
        dir.path(),
        &["tasks", "--status", "unknown", "--format", "json"],
    );
    assert_eq!(unknown_only.len(), 3);
    assert_eq!(
        unknown_only
            .iter()
            .map(|task| task["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["bang", "unicode", "closing bracket"]
    );
    assert!(unknown_only.iter().all(|task| task["closed"] == true));

    let done_only = json_tasks(dir.path(), &["tasks", "--done", "--format", "json"]);
    assert_eq!(done_only.len(), 1);
    assert_eq!(done_only[0]["text"], "quote2");
    assert_eq!(done_only[0]["done"], true);
}

#[test]
fn prose_only_still_masks_new_markdown_task_forms_in_code_and_comments() {
    let dir = vault(
        "```md\n* [ ] fenced star\n1. [ ] fenced ordered\n```\n\
%%\n> - [ ] commented quote\n%%\n\
> - [ ] visible quote\n",
    );

    let tasks = json_tasks(
        dir.path(),
        &[
            "tasks",
            "--prose-only",
            "--status",
            "all",
            "--format",
            "json",
        ],
    );

    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["text"], "visible quote");
}

#[test]
fn done_preserves_markdown_list_prefix_and_checkbox_suffix() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("pkm.yaml"),
        "vault_path: .\ntasks:\n  statuses:\n    done:\n      date_format: null\n",
    )
    .unwrap();
    let original = concat!(
        "  * [ ]   Star with  two spaces  \n",
        "+ [ ]  Plus marker  \n",
        "3.  [ ]\tNumbered dot\tmarker  \n",
        "3) [ ]  Numbered paren marker \n",
        "> - [ ]  Quote with  spaces \n",
    );
    std::fs::write(dir.path().join("Tasks.md"), original).unwrap();

    let result = run(
        dir.path(),
        &[
            "tasks",
            "done",
            "--file",
            "Tasks.md",
            "Star with  two spaces",
            "Plus marker",
            "Numbered dot\tmarker",
            "Numbered paren marker",
            "Quote with  spaces",
        ],
    );
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let changed = std::fs::read_to_string(dir.path().join("Tasks.md")).unwrap();

    assert_eq!(
        changed,
        concat!(
            "  * [x]   Star with  two spaces  \n",
            "+ [x]  Plus marker  \n",
            "3.  [x]\tNumbered dot\tmarker  \n",
            "3) [x]  Numbered paren marker \n",
            "> - [x]  Quote with  spaces \n",
        )
    );
}
