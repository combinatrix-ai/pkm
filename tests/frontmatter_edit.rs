//! `frontmatter set` and `frontmatter delete` edit one key and keep the rest.

use std::fs;
use std::process::{Command, Output};

use tempfile::{tempdir, TempDir};

const UNPARSABLE: &str = "---\ntitle: Plan: phase 2\ntags: [a]\nstatus: open\n---\n\nbody\n";
const SEQUENCE: &str = "---\n- one\n- two\n---\n\nbody\n";

struct Vault {
    root: TempDir,
}

impl Vault {
    fn with_note(content: &str) -> Self {
        let root = tempdir().unwrap();
        fs::write(root.path().join("pkm.yaml"), "vault_path: .\n").unwrap();
        fs::write(root.path().join("note.md"), content).unwrap();
        Self { root }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_pkm"))
            .args(args)
            .current_dir(self.root.path())
            .output()
            .unwrap()
    }

    fn note(&self) -> String {
        fs::read_to_string(self.root.path().join("note.md")).unwrap()
    }
}

#[test]
fn set_refuses_a_header_that_is_not_valid_yaml_and_leaves_the_note_untouched() {
    let vault = Vault::with_note(UNPARSABLE);

    let output = vault.run(&["frontmatter", "set", "note.md", "reviewed", "true"]);

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("note.md"),
        "the error names the note: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(vault.note(), UNPARSABLE);
}

#[test]
fn delete_refuses_a_header_that_is_not_valid_yaml_and_leaves_the_note_untouched() {
    let vault = Vault::with_note(UNPARSABLE);

    let output = vault.run(&["frontmatter", "delete", "note.md", "status"]);

    assert!(!output.status.success());
    assert_eq!(vault.note(), UNPARSABLE);
}

#[test]
fn set_refuses_a_header_that_is_yaml_but_not_a_mapping() {
    let vault = Vault::with_note(SEQUENCE);

    let output = vault.run(&["frontmatter", "set", "note.md", "reviewed", "true"]);

    assert!(!output.status.success());
    assert_eq!(vault.note(), SEQUENCE);
}

#[test]
fn set_keeps_the_other_keys_of_a_valid_header() {
    let vault = Vault::with_note("---\ntitle: Plan\nstatus: open\n---\n\nbody\n");

    let output = vault.run(&["frontmatter", "set", "note.md", "reviewed", "true"]);

    assert!(output.status.success());
    assert_eq!(
        vault.note(),
        "---\ntitle: Plan\nstatus: open\nreviewed: true\n---\n\nbody\n"
    );
}

#[test]
fn set_fills_an_empty_header() {
    let vault = Vault::with_note("---\n---\n\nbody\n");

    let output = vault.run(&["frontmatter", "set", "note.md", "reviewed", "true"]);

    assert!(output.status.success());
    assert_eq!(vault.note(), "---\nreviewed: true\n---\n\nbody\n");
}

#[test]
fn set_adds_a_header_to_a_note_without_one() {
    let vault = Vault::with_note("# Title\n\nbody\n");

    let output = vault.run(&["frontmatter", "set", "note.md", "reviewed", "true"]);

    assert!(output.status.success());
    assert_eq!(
        vault.note(),
        "---\nreviewed: true\n---\n\n# Title\n\nbody\n"
    );
}

#[test]
fn set_keeps_a_byte_order_mark_before_the_only_frontmatter_header() {
    let vault = Vault::with_note("\u{feff}---\nstatus: open\n---\n\nbody\n");

    let output = vault.run(&["frontmatter", "set", "note.md", "reviewed", "true"]);

    assert!(output.status.success());
    assert_eq!(
        vault.note(),
        "\u{feff}---\nstatus: open\nreviewed: true\n---\n\nbody\n"
    );
}

#[test]
fn set_keeps_crlf_line_endings_in_the_frontmatter_it_writes() {
    let vault = Vault::with_note("---\r\nstatus: open\r\n---\r\n\r\nbody\r\n");

    let output = vault.run(&["frontmatter", "set", "note.md", "reviewed", "true"]);

    assert!(output.status.success());
    assert_eq!(
        vault.note(),
        "---\r\nstatus: open\r\nreviewed: true\r\n---\r\n\r\nbody\r\n"
    );
}
