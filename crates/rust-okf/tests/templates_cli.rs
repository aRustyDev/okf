use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_okf"))
        .current_dir(root)
        .env("HOME", root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn creates_from_the_matching_type_and_never_overwrites() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, ".okf.toml", "context = 'bundle'\n");
    write(
        root,
        "bundle/index.md",
        "---\nokf_version: '0.3'\n---\n\n# Index\n",
    );
    let source = "---\ntype: Table\ndescription: 'Document the table'\n---\n\n# Schema\n\nTODO\n";
    write(root, "bundle/.okf/templates/Table.template.md", source);
    write(
        root,
        "bundle/.okf/templates/Metric.template.md",
        "---\ntype: Metric\n---\n\n# Formula\n",
    );
    fs::create_dir(root.join("bundle/tables")).unwrap();
    let created = run(root, &["new", "tables/users", "--type", "Table"]);
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&created.stdout).unwrap();
    assert_eq!(data["schema"], "okf.new.v1");
    assert_eq!(data["data"]["path"], "tables/users.md");
    assert_eq!(
        fs::read_to_string(root.join("bundle/tables/users.md")).unwrap(),
        source
    );
    assert_eq!(
        fs::read_to_string(root.join("bundle/.okf/templates/Table.template.md")).unwrap(),
        source
    );
    let repeat = run(root, &["new", "tables/users.md", "--type", "Metric"]);
    assert!(!repeat.status.success());
    assert_eq!(
        fs::read_to_string(root.join("bundle/tables/users.md")).unwrap(),
        source
    );
    let graph = run(root, &["graph", "bundle"]);
    assert!(
        graph.status.success(),
        "{}",
        String::from_utf8_lossy(&graph.stderr)
    );
    let graph: serde_json::Value = serde_json::from_slice(&graph.stdout).unwrap();
    assert_eq!(graph["data"]["metrics"]["concepts"], 1);
}

#[test]
fn rejects_invalid_templates_and_unsafe_destinations_without_writes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "bundle/index.md",
        "---\nokf_version: '0.3'\n---\n\n# Index\n",
    );
    write(
        root,
        "bundle/.okf/templates/Table.template.md",
        "---\ntype: Other\n---\n",
    );
    for path in ["one", "../outside", "log.md", ".hidden/item"] {
        let out = run(
            root,
            &["new", path, "--type", "Table", "--bundle", "bundle"],
        );
        assert!(!out.status.success(), "unexpected success for {path}");
    }
    assert!(!root.join("outside.md").exists());
    assert!(!root.join("bundle/one.md").exists());
    write(
        root,
        "bundle/.okf/templates/Table.template.md",
        "---\ntype: Table\nid: 0b643d46-0a5c-4847-aa20-6ec3251f0b37\n---\n",
    );
    let out = run(
        root,
        &["new", "one", "--type", "Table", "--bundle", "bundle"],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("must not contain an id"));
    assert!(!root.join("bundle/one.md").exists());
    write(
        root,
        "bundle/.okf/templates/Table.template.md",
        "---\ntype: Table\nx-okf-id: 0b643d46-0a5c-4847-aa20-6ec3251f0b37\n---\n",
    );
    let out = run(
        root,
        &["new", "one", "--type", "Table", "--bundle", "bundle"],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("x-okf-id"));
    assert!(!root.join("bundle/one.md").exists());
}

#[cfg(unix)]
#[test]
fn rejects_symlinked_template_and_destination_directories() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "bundle/.okf/templates/Table.template.md",
        "---\ntype: Table\n---\n",
    );
    fs::create_dir(root.join("outside")).unwrap();
    symlink(root.join("outside"), root.join("bundle/link")).unwrap();
    let out = run(
        root,
        &["new", "link/file", "--type", "Table", "--bundle", "bundle"],
    );
    assert!(!out.status.success());
    assert!(!root.join("outside/file.md").exists());
    fs::remove_file(root.join("bundle/.okf/templates/Table.template.md")).unwrap();
    write(root, "outside/source.md", "---\ntype: Table\n---\n");
    symlink(
        root.join("outside/source.md"),
        root.join("bundle/.okf/templates/Table.template.md"),
    )
    .unwrap();
    let out = run(
        root,
        &["new", "file", "--type", "Table", "--bundle", "bundle"],
    );
    assert!(!out.status.success());
    assert!(!root.join("bundle/file.md").exists());
}

#[cfg(unix)]
#[test]
fn concurrent_creators_do_not_replace_each_other() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let table = "---\ntype: Table\n---\n\nTable content\n";
    let metric = "---\ntype: Metric\n---\n\nMetric content\n";
    write(root, "bundle/.okf/templates/Table.template.md", table);
    write(root, "bundle/.okf/templates/Metric.template.md", metric);
    let start = |kind| {
        Command::new(env!("CARGO_BIN_EXE_okf"))
            .current_dir(root)
            .env("HOME", root)
            .args(["new", "same", "--type", kind, "--bundle", "bundle"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut first = start("Table");
    let mut second = start("Metric");
    let a = first.wait().unwrap().success();
    let b = second.wait().unwrap().success();
    assert_ne!(a, b);
    let actual = fs::read_to_string(root.join("bundle/same.md")).unwrap();
    assert_eq!(actual, if a { table } else { metric });
}
