use std::{fs, path::Path, process::Command};

fn run(root: &Path, args: &[&str]) -> (std::process::Output, serde_json::Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_okf"))
        .current_dir(root)
        .env("HOME", root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(args)
        .output()
        .unwrap();
    let value = serde_json::from_slice(&output.stdout).unwrap_or(serde_json::Value::Null);
    (output, value)
}

#[test]
fn index_publishes_backlink_generation_and_check_does_not_write() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let (init, _) = run(root, &["init", "bundle"]);
    assert!(init.status.success());
    fs::write(
        root.join("bundle/a.md"),
        "---\nid: 4f715b8d-5ffb-4c20-9c29-baf941c644e4\ntype: Table\ntitle: A\n---\n[B](b.md)\n",
    )
    .unwrap();
    fs::write(
        root.join("bundle/b.md"),
        "---\nid: 6270f4ef-e7ad-4b04-bba2-199123066691\ntype: Table\ntitle: B\n---\n",
    )
    .unwrap();
    let (check, _) = run(root, &["index", "bundle", "--check"]);
    assert_eq!(check.status.code(), Some(1));
    assert!(!root.join("cache").exists());
    let (first, first_data) = run(root, &["index", "bundle"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(first_data["data"]["generation"]["id"].is_string());
    let (links, links_data) = run(root, &["backlinks", "bundle", "b"]);
    assert!(
        links.status.success(),
        "{}",
        String::from_utf8_lossy(&links.stderr)
    );
    assert!(links_data["data"]["backlinks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["source"] == "a.md"));
    let (second, second_data) = run(root, &["index", "bundle"]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(second_data["data"]["changed_paths"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(second_data["data"]["generation"]["changed"], false);
}
