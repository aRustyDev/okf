use std::{fs, path::Path, process::Command};

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn run(root: &Path, args: &[&str]) -> (std::process::Output, Option<serde_json::Value>) {
    let output = Command::new(env!("CARGO_BIN_EXE_okf"))
        .current_dir(root)
        .env("HOME", root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(args)
        .output()
        .unwrap();
    let json = serde_json::from_slice(&output.stdout).ok();
    (output, json)
}

#[test]
fn catalog_map_and_dependency_commands_share_context() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, ".okf.toml", "context = 'bundle'\n");
    write(
        root,
        "bundle/index.md",
        "---\nokf_version: '0.3'\n---\n\n# Original\n",
    );
    write(
        root,
        "bundle/tables/a.md",
        "---\ntype: Table\ntitle: A\ntags: [auth]\n---\n[B](b.md) [B again](b.md)\n",
    );
    write(
        root,
        "bundle/tables/b.md",
        "---\ntype: Table\n---\n[C](c.md)\n",
    );
    write(root, "bundle/tables/c.md", "---\ntype: Table\n---\n");
    let (out, data) = run(root, &["catalog"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let data = data.unwrap();
    assert_eq!(data["schema"], "okf.catalog.v1");
    assert_eq!(
        data["data"]["groups"]["tables"].as_array().unwrap().len(),
        3
    );
    let (out, data) = run(root, &["deps", "tables/c", "--transitive"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let data = data.unwrap();
    let items = data["data"]["dependents"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["path"], "tables/b.md");
    assert_eq!(items[1]["path"], "tables/a.md");
    assert_eq!(items[1]["distance"], 2);
    let (out, data) = run(root, &["deps", "bundle", "tables/b"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        data.unwrap()["data"]["dependents"]["tables/a.md"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    for command in ["read", "show", "backlinks"] {
        let (out, data) = run(root, &[command, "tables/b"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(data.is_some());
    }
    let (out, data) = run(root, &["map"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(data.unwrap()["data"]["directories"][0]["body"]
        .as_str()
        .unwrap()
        .contains("Original"));
}

#[test]
fn schema_reflects_cli_and_unknown_target_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let (out, data) = run(tmp.path(), &["schema", "deps"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let data = data.unwrap();
    assert_eq!(data["data"]["command"]["name"], "deps");
    assert!(data["data"]["command"]["arguments"]
        .as_array()
        .unwrap()
        .iter()
        .any(|arg| arg["long"] == "transitive"));
    let (out, _) = run(tmp.path(), &["schema", "absent"]);
    assert!(!out.status.success());
}
