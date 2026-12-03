#[path = "../src/affected.rs"]
mod affected;
use std::{fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
fn write(root: &Path, path: &str, body: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}
fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    git(root.path(), &["init", "-q"]);
    git(root.path(), &["config", "user.name", "Test"]);
    git(root.path(), &["config", "user.email", "test@example.test"]);
    git(root.path(), &["config", "commit.gpgsign", "false"]);
    write(
        root.path(),
        "bundle/index.md",
        "---\nokf_version: '0.3'\n---\n",
    );
    write(root.path(), "bundle/b.md", "---\ntype: T\n---\nTarget\n");
    write(
        root.path(),
        "bundle/a.md",
        "---\ntype: T\n---\n[B](b.md) [again](b.md)\n",
    );
    write(root.path(), "bundle/c.md", "---\ntype: T\n---\n[A](a.md)\n");
    git(root.path(), &["add", "."]);
    git(root.path(), &["commit", "-qm", "base"]);
    root
}
#[test]
fn deletion_uses_base_links_to_explain_current_dependents() {
    let root = fixture();
    fs::remove_file(root.path().join("bundle/b.md")).unwrap();
    let result = affected::affected(&root.path().join("bundle"), "HEAD").unwrap();
    let rows = result["affected"].as_array().unwrap();
    let a = rows.iter().find(|row| row["path"] == "a.md").unwrap();
    let reason = &a["reasons"][0];
    assert_eq!(reason["snapshot"], "base");
    assert_eq!(reason["changed_path"], "b.md");
    assert_eq!(reason["distance"], 1);
    assert_eq!(
        reason["witness"][0]["occurrences"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let c = rows.iter().find(|row| row["path"] == "c.md").unwrap();
    assert_eq!(c["reasons"][0]["distance"], 2);
    assert_eq!(
        rows.iter().find(|row| row["path"] == "b.md").unwrap()["exists_in_worktree"],
        false
    );
}
#[test]
fn rename_compares_both_sides_and_untracked_files() {
    let root = fixture();
    git(root.path(), &["mv", "bundle/b.md", "bundle/new.md"]);
    write(
        root.path(),
        "bundle/a.md",
        "---\ntype: T\n---\n[New](new.md)\n",
    );
    write(
        root.path(),
        "bundle/untracked.md",
        "---\ntype: T\n---\nFresh\n",
    );
    let result = affected::affected(&root.path().join("bundle"), "HEAD").unwrap();
    let changes = result["changes"].as_array().unwrap();
    assert!(changes
        .iter()
        .any(|c| c["old_path"] == "b.md" && c["new_path"] == "new.md"));
    assert!(changes
        .iter()
        .any(|c| c["status"] == "untracked" && c["new_path"] == "untracked.md"));
    let rows = result["affected"].as_array().unwrap();
    let a = rows.iter().find(|row| row["path"] == "a.md").unwrap();
    assert!(a["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["snapshot"] == "base" && r["changed_path"] == "b.md"));
    assert!(a["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["snapshot"] == "working" && r["changed_path"] == "new.md"));
    assert_eq!(
        rows.iter().find(|row| row["path"] == "new.md").unwrap()["exists_in_worktree"],
        true
    );
}

#[test]
fn cli_reports_versioned_affected_data() {
    let root = fixture();
    fs::remove_file(root.path().join("bundle/b.md")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_okf"))
        .current_dir(root.path())
        .args(["affected", "bundle", "--base", "HEAD"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["schema"], "okf.affected.v1");
    assert!(result["data"]["affected"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["path"] == "a.md"));
}
