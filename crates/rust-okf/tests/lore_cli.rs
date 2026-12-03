use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn write(root: &Path, name: &str, content: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_okf"))
        .args(args)
        .current_dir(root)
        .env("HOME", root.join("home"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .output()
        .unwrap()
}

#[test]
fn lore_graph_and_search_obey_configured_visibility_and_selection() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "lore.json",
        r#"{"docsets":{"docs":{"paths":[{"docs":"/docs"}],"aliases":["/manual"]},"private":{"paths":[{"secret":"/docs/private"}]},"other":{"paths":["/other"]}}}"#,
    );
    write(
        root,
        ".okf.toml",
        "[lore]\nvisible_docsets = ['docs', 'other']\n",
    );
    write(root, "docs/SKILL.md", "# Navigation\n\n[Public](main.md)\n");
    write(
        root,
        "docs/main.md",
        "---\ntype: Table\ntitle: Public\n---\n\nPublic needle\n",
    );
    write(
        root,
        "docs/private/leak.md",
        "---\ntype: Hidden\n---\nNested secretneedle\n",
    );
    write(
        root,
        "secret/secret.md",
        "---\ntype: Hidden\n---\nSecret secretneedle\n",
    );
    write(
        root,
        "other/other.md",
        "---\ntype: Other\n---\nOther needle\n",
    );
    let ambiguous = run(root, &["--lore", "lore.json", "graph"]);
    assert!(!ambiguous.status.success());
    assert!(
        String::from_utf8_lossy(&ambiguous.stderr).contains("select a bundle or pass --all"),
        "{}",
        String::from_utf8_lossy(&ambiguous.stderr)
    );
    let graph = run(root, &["--lore", "lore.json", "--all", "graph"]);
    assert!(
        graph.status.success(),
        "{}",
        String::from_utf8_lossy(&graph.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&graph.stdout).unwrap();
    assert_eq!(data["data"]["metrics"]["concepts"], 2);
    assert!(!String::from_utf8_lossy(&graph.stdout).contains("secret.md"));
    assert!(data["generation"]["id"].is_string());
    let selected = run(root, &["--lore", "lore.json", "graph", "/manual"]);
    assert!(
        selected.status.success(),
        "{}",
        String::from_utf8_lossy(&selected.stderr)
    );
    let selected_data: serde_json::Value = serde_json::from_slice(&selected.stdout).unwrap();
    assert_eq!(selected_data["data"]["metrics"]["concepts"], 1);
    let secret = run(root, &["--lore", "lore.json", "graph", "/docs/private"]);
    assert!(!secret.status.success());
    let search = run(
        root,
        &[
            "--lore",
            "./lore.json",
            "--all",
            "search",
            "--text",
            "needle",
        ],
    );
    assert!(
        search.status.success(),
        "{}",
        String::from_utf8_lossy(&search.stderr)
    );
    let search_data: serde_json::Value = serde_json::from_slice(&search.stdout).unwrap();
    assert_eq!(search_data["data"]["total"], 2);
    assert!(!String::from_utf8_lossy(&search.stdout).contains("secretneedle"));
    if let Ok(extensions) = std::env::var("OKF_TEST_EXTENSIONS") {
        let fts = run(
            root,
            &[
                "--lore",
                "./lore.json",
                "--all",
                "search",
                "--fts",
                "needle",
                "--extensions-dir",
                &extensions,
            ],
        );
        assert!(
            fts.status.success(),
            "{}",
            String::from_utf8_lossy(&fts.stderr)
        );
        let output = String::from_utf8_lossy(&fts.stdout);
        assert!(output.contains("lore:/docs/main.md"));
        assert!(!output.contains("private"));
        if let Ok(model) = std::env::var("OKF_TEST_MODEL_DIR") {
            let semantic = run(
                root,
                &[
                    "--lore",
                    "./lore.json",
                    "--all",
                    "search",
                    "--semantic",
                    "needle",
                    "--extensions-dir",
                    &extensions,
                    "--model-dir",
                    &model,
                ],
            );
            assert!(
                semantic.status.success(),
                "{}",
                String::from_utf8_lossy(&semantic.stderr)
            );
            let output = String::from_utf8_lossy(&semantic.stdout);
            assert!(output.contains("lore:/docs/main.md"));
            assert!(!output.contains("private"));
        }
    }
    let audit = run(root, &["--lore", "lore.json", "audit", "/manual"]);
    assert!(
        audit.status.success(),
        "{}",
        String::from_utf8_lossy(&audit.stderr)
    );
    let read = run(root, &["--lore", "lore.json", "read", "/manual", "main"]);
    assert!(
        read.status.success(),
        "{}",
        String::from_utf8_lossy(&read.stderr)
    );
    assert!(String::from_utf8_lossy(&read.stdout).contains("Public needle"));
    let hidden = run(
        root,
        &["--lore", "lore.json", "read", "/manual", "private/secret"],
    );
    assert!(!hidden.status.success());
}

#[test]
fn config_editor_rejects_non_terminal() {
    let temp = tempfile::tempdir().unwrap();
    let result = run(temp.path(), &["config"]);
    assert_eq!(result.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&result.stderr).contains("requires a terminal"));
}
