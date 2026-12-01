use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::{Command, Output};

use tempfile::TempDir;

struct Fixture {
    _workspace: TempDir,
    root: PathBuf,
    outside: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().join("vault");
        let outside = workspace.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        Self {
            _workspace: workspace,
            root,
            outside,
        }
    }

    fn config(&self, body: &str) {
        std::fs::write(self.root.join("pkm.yaml"), format!("vault_path: .\n{body}")).unwrap();
    }

    fn run<I, S>(&self, args: I) -> Output
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Command::new(env!("CARGO_BIN_EXE_pkm"))
            .args(args)
            .current_dir(&self.root)
            .env("HOME", &self.root)
            .env("PKM_NO_UPDATE_CHECK", "1")
            .output()
            .unwrap()
    }
}

fn yaml(value: &str) -> String {
    serde_json::to_string(value).unwrap()
}

fn assert_rejected(output: &Output, key: &str) {
    assert!(!output.status.success(), "command succeeded");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(key), "stderr lacks {key:?}: {stderr}");
    assert!(
        stderr.contains("Nothing was written"),
        "stderr does not promise that nothing was written: {stderr}"
    );
}

#[test]
fn tasks_default_file_cannot_escape_with_parent_components() {
    let fixture = Fixture::new();
    let traversed = fixture.outside.join("Tasks.md");
    fixture.config(&format!(
        "tasks:\n  default_file: {}\n",
        yaml("../outside/Tasks.md")
    ));
    let output = fixture.run(["tasks", "new", "outside task"]);
    assert_rejected(&output, "tasks.default_file");
    assert!(!traversed.exists());
    assert!(!fixture.root.join("Tasks.md").exists());
}

#[test]
fn tasks_default_file_cannot_be_absolute() {
    let fixture = Fixture::new();
    let absolute = fixture.outside.join("Absolute.md");
    fixture.config(&format!(
        "tasks:\n  default_file: {}\n",
        yaml(absolute.to_str().unwrap())
    ));
    let output = fixture.run(["tasks", "new", "absolute task"]);
    assert_rejected(&output, "tasks.default_file");
    assert!(!absolute.exists());
    assert!(!fixture.root.join("Absolute.md").exists());
}

#[test]
fn tasks_default_file_cannot_escape_through_a_symlinked_folder() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    symlink(&fixture.outside, fixture.root.join("Escape")).unwrap();
    let outside_file = fixture.outside.join("Tasks.md");
    fixture.config("tasks:\n  default_file: Escape/Tasks.md\n");

    let output = fixture.run(["tasks", "new", "outside task"]);

    assert_rejected(&output, "tasks.default_file");
    assert!(!outside_file.exists());
    assert!(!fixture.root.join("Escape/Tasks.md").exists());
}

#[test]
fn tasks_inbox_cannot_escape_the_vault() {
    let fixture = Fixture::new();
    let outside_file = fixture.outside.join("Inbox.md");
    fixture.config(&format!(
        "tasks:\n  default_file: inbox\n  inbox: {}\n",
        yaml("../outside/Inbox.md")
    ));

    let output = fixture.run(["tasks", "new", "outside inbox task"]);

    assert_rejected(&output, "tasks.inbox");
    assert!(!outside_file.exists());
    assert!(!fixture.root.join("Inbox.md").exists());
}

#[test]
fn tasks_file_flag_cannot_escape_the_vault() {
    let fixture = Fixture::new();
    fixture.config("");
    let output = fixture.run([
        "tasks",
        "new",
        "outside flag task",
        "--file",
        "../outside/Flag.md",
    ]);

    assert_rejected(&output, "--file");
    assert!(!fixture.outside.join("Flag.md").exists());
    assert!(!fixture.root.join("Flag.md").exists());
}

#[test]
fn tasks_daily_target_stays_inside_the_vault() {
    let fixture = Fixture::new();
    fixture.config(&format!(
        "daily_notes:\n  folder: {}\n  format: fixed\n",
        yaml("../outside")
    ));

    let output = fixture.run(["tasks", "new", "outside daily task"]);

    assert_rejected(&output, "daily_notes.folder");
    assert!(!fixture.outside.join("fixed.md").exists());
    assert!(!fixture.root.join("fixed.md").exists());
}

#[test]
fn tasks_created_date_format_cannot_inject_a_new_line() {
    let fixture = Fixture::new();
    fixture.config(&format!(
        "tasks:\n  default_file: Tasks.md\n  created_date_format: {}\n",
        yaml("➕ YYYY-MM-DD\n- [ ] injected")
    ));

    let output = fixture.run(["tasks", "new", "ordinary task"]);

    assert_rejected(&output, "tasks.created_date_format");
    assert!(!fixture.root.join("Tasks.md").exists());
    assert!(!fixture.outside.join("Tasks.md").exists());
}

#[test]
fn daily_folder_cannot_escape_with_parent_components() {
    let fixture = Fixture::new();
    fixture.config(&format!(
        "daily_notes:\n  folder: {}\n  format: fixed\n",
        yaml("../outside")
    ));
    let output = fixture.run(["daily"]);
    assert_rejected(&output, "daily_notes.folder");
    assert!(!fixture.outside.join("fixed.md").exists());
    assert!(!fixture.root.join("fixed.md").exists());
}

#[test]
fn daily_folder_cannot_be_absolute() {
    let fixture = Fixture::new();
    let absolute = fixture.outside.join("absolute-daily");
    fixture.config(&format!(
        "daily_notes:\n  folder: {}\n  format: fixed\n",
        yaml(absolute.to_str().unwrap())
    ));
    let output = fixture.run(["daily"]);
    assert_rejected(&output, "daily_notes.folder");
    assert!(!absolute.join("fixed.md").exists());
    assert!(!fixture.root.join("fixed.md").exists());
}

#[test]
fn daily_folder_cannot_escape_through_a_symlink() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    symlink(&fixture.outside, fixture.root.join("Escape")).unwrap();
    fixture.config("daily_notes:\n  folder: Escape\n  format: fixed\n");

    let output = fixture.run(["daily"]);

    assert_rejected(&output, "daily_notes.folder");
    assert!(!fixture.outside.join("fixed.md").exists());
    assert!(!fixture.root.join("Escape/fixed.md").exists());
}

#[test]
fn daily_format_cannot_escape_the_vault() {
    let fixture = Fixture::new();
    fixture.config(&format!(
        "daily_notes:\n  folder: Journal\n  format: {}\n",
        yaml("../../outside/escaped")
    ));
    let output = fixture.run(["daily"]);
    assert_rejected(&output, "daily_notes.format");
    assert!(!fixture.outside.join("escaped.md").exists());
    assert!(!fixture.root.join("escaped.md").exists());
}

#[test]
fn daily_format_cannot_create_a_control_character_filename() {
    let fixture = Fixture::new();
    fixture.config(&format!(
        "daily_notes:\n  folder: Journal\n  format: {}\n",
        yaml("fixed\nInjected")
    ));
    let output = fixture.run(["daily"]);
    assert_rejected(&output, "daily_notes.format");
    assert!(!fixture.root.join("Journal").exists());
    assert!(!fixture.outside.join("fixed.md").exists());
}

#[test]
fn daily_template_cannot_be_read_through_parent_components() {
    let fixture = Fixture::new();
    let template = fixture.outside.join("template.md");
    std::fs::write(&template, "private template content\n").unwrap();
    fixture.config(&format!(
        "daily_notes:\n  folder: Journal\n  format: fixed\n  template: {}\n",
        yaml("../outside/template.md")
    ));
    let output = fixture.run(["daily"]);
    assert_rejected(&output, "daily_notes.template");
    assert_eq!(
        std::fs::read_to_string(&template).unwrap(),
        "private template content\n"
    );
    assert!(!fixture.root.join("Journal/fixed.md").exists());
}

#[test]
fn daily_template_cannot_be_absolute() {
    let fixture = Fixture::new();
    let template = fixture.outside.join("template.md");
    std::fs::write(&template, "private template content\n").unwrap();
    fixture.config(&format!(
        "daily_notes:\n  folder: Journal\n  format: fixed\n  template: {}\n",
        yaml(template.to_str().unwrap())
    ));
    let output = fixture.run(["daily"]);
    assert_rejected(&output, "daily_notes.template");
    assert!(!fixture.root.join("Journal/fixed.md").exists());
}

#[test]
fn daily_template_cannot_be_read_through_a_symlink() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let template = fixture.outside.join("template.md");
    std::fs::write(&template, "private template content\n").unwrap();
    symlink(&template, fixture.root.join("outside-template.md")).unwrap();
    fixture.config(
        "daily_notes:\n  folder: Journal\n  format: fixed\n  template: outside-template.md\n",
    );
    let output = fixture.run(["daily"]);
    assert_rejected(&output, "daily_notes.template");
    assert_eq!(
        std::fs::read_to_string(&template).unwrap(),
        "private template content\n"
    );
    assert!(!fixture.root.join("Journal/fixed.md").exists());
}

#[test]
fn daily_rejects_an_existing_target_symlink_that_points_outside() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let outside_file = fixture.outside.join("fixed.md");
    std::fs::write(&outside_file, "outside note\n").unwrap();
    std::fs::create_dir(fixture.root.join("Journal")).unwrap();
    symlink(&outside_file, fixture.root.join("Journal/fixed.md")).unwrap();
    fixture.config("daily_notes:\n  folder: Journal\n  format: fixed\n");

    let output = fixture.run(["daily"]);

    assert_rejected(&output, "daily_notes.format");
    assert_eq!(
        std::fs::read_to_string(&outside_file).unwrap(),
        "outside note\n"
    );
    assert!(fixture
        .root
        .join("Journal/fixed.md")
        .symlink_metadata()
        .is_ok());
}

#[test]
fn tasks_file_flag_rejects_a_symlinked_target_that_points_outside() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let outside_file = fixture.outside.join("Tasks.md");
    std::fs::write(&outside_file, "outside file\n").unwrap();
    symlink(&outside_file, fixture.root.join("Tasks.md")).unwrap();
    fixture.config("");

    let output = fixture.run(["tasks", "new", "outside task", "--file", "Tasks.md"]);

    assert_rejected(&output, "--file");
    assert_eq!(
        std::fs::read_to_string(&outside_file).unwrap(),
        "outside file\n"
    );
    assert!(fixture.root.join("Tasks.md").symlink_metadata().is_ok());
}

#[test]
fn frontmatter_set_cannot_write_to_a_parent_path_outside_the_vault() {
    let fixture = Fixture::new();
    let outside_file = fixture.outside.join("target.md");
    std::fs::write(&outside_file, "# Outside\n").unwrap();
    fixture.config("");

    let output = fixture.run([
        "frontmatter",
        "set",
        "../outside/target.md",
        "status",
        "done",
    ]);

    assert_rejected(&output, "frontmatter.set file");
    assert_eq!(
        std::fs::read_to_string(outside_file).unwrap(),
        "# Outside\n"
    );
    assert!(!fixture.root.join("target.md").exists());
}

#[test]
fn frontmatter_set_still_accepts_an_absolute_path_inside_the_vault() {
    let fixture = Fixture::new();
    let note = fixture.root.join("Note.md");
    std::fs::write(&note, "# Note\n").unwrap();
    fixture.config("");

    let output = fixture.run([
        "frontmatter",
        "set",
        note.to_str().unwrap(),
        "status",
        "done",
    ]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(std::fs::read_to_string(note)
        .unwrap()
        .contains("status: done"));
}

#[test]
fn daily_format_slashes_and_internal_template_symlinks_remain_supported() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    std::fs::create_dir(fixture.root.join("assets")).unwrap();
    std::fs::write(fixture.root.join("assets/template.md"), "# {{title}}\n").unwrap();
    symlink(
        fixture.root.join("assets/template.md"),
        fixture.root.join("template-link.md"),
    )
    .unwrap();
    fixture.config(
        "daily_notes:\n  folder: Journal\n  format: YYYY/MM-DD\n  template: template-link.md\n",
    );

    let output = fixture.run(["daily", "--format", "json"]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let path = result["path"].as_str().unwrap();
    assert!(path.starts_with("Journal/") && path.contains('/'));
    assert!(fixture.root.join(path).is_file());
}

#[test]
fn task_and_daily_paths_stay_in_the_vault_when_parent_components_cancel_inside() {
    let fixture = Fixture::new();
    fixture.config("tasks:\n  default_file: Notes/../Tasks.md\n");

    let output = fixture.run(["tasks", "new", "inside task"]);

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fixture.root.join("Tasks.md").is_file());

    fixture.config("daily_notes:\n  folder: Journal/../Daily\n  format: fixed\n");
    let output = fixture.run(["daily"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(fixture.root.join("Daily/fixed.md").is_file());
}
