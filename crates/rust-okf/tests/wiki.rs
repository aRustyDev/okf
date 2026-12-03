#[path = "../src/wiki.rs"]
mod wiki;

use okf_engine::graph::Graph;
use std::{fs, path::Path, process::Command};

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}
fn setup() -> (tempfile::TempDir, String) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("repo/src")).unwrap();
    fs::create_dir(root.join("bundle")).unwrap();
    git(&root.join("repo"), &["init", "-q"]);
    git(&root.join("repo"), &["config", "user.name", "Test"]);
    git(
        &root.join("repo"),
        &["config", "user.email", "test@example.invalid"],
    );
    git(&root.join("repo"), &["config", "commit.gpgsign", "false"]);
    git(
        &root.join("repo"),
        &[
            "remote",
            "add",
            "origin",
            "git@github.com:example/project.git",
        ],
    );
    fs::write(root.join("repo/src/a.rs"), "pub fn a() {}\n").unwrap();
    git(&root.join("repo"), &["add", "."]);
    git(&root.join("repo"), &["commit", "-qm", "baseline"]);
    let head = git(&root.join("repo"), &["rev-parse", "HEAD"]);
    fs::write(
        root.join("bundle/index.md"),
        "---\nokf_version: '0.2'\n---\n\n# Code wiki\n",
    )
    .unwrap();
    fs::write(root.join("bundle/a.md"), format!("---\ntype: file\ntitle: a.rs\nresource: https://github.com/example/project/blob/{head}/src/a.rs\nsources:\n  - resource: https://github.com/example/project/blob/{head}/src/a.rs\n---\n\n# A\n")).unwrap();
    fs::write(
        root.join("bundle/b.md"),
        "---\ntype: symbol\n---\n\n[File](a.md)\n",
    )
    .unwrap();
    fs::write(
        root.join("bundle/c.md"),
        "---\ntype: doc\n---\n\n[Symbol](b.md)\n",
    )
    .unwrap();
    fs::write(root.join("bundle/other.md"), format!("---\ntype: file\nresource: https://github.com/example/other/blob/{head}/src/a.rs\n---\n")).unwrap();
    (temp, head)
}

#[test]
fn source_provenance_is_scoped_and_positioned_and_dependents_are_explained() {
    let (temp, head) = setup();
    let root = temp.path();
    let graph = Graph::load(&root.join("bundle")).unwrap();
    let output = wiki::source(&graph, &root.join("repo/src"), "src/a.rs", None, true).unwrap();
    let direct = output["direct"].as_array().unwrap();
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[0]["concept"], "a.md");
    let refs = direct[0]["occurrences"].as_array().unwrap();
    assert_eq!(refs.len(), 2);
    assert_eq!(refs[0]["commit"], head);
    assert_eq!(refs[0]["at_head"], true);
    assert!(refs
        .iter()
        .all(|r| r["span"]["start_line"].as_u64().unwrap() >= 4));
    let deps = output["dependents"].as_array().unwrap();
    assert_eq!(deps.len(), 2);
    assert_eq!(deps[0]["concept"], "b.md");
    assert_eq!(deps[1]["concept"], "c.md");
    assert_eq!(deps[1]["distance"], 2);
    assert!(wiki::source(&graph, &root.join("repo"), "../outside", None, false).is_err());
}

#[test]
fn changed_reports_deleted_and_new_paths_and_cli_keeps_bundle_untouched() {
    let (temp, _) = setup();
    let root = temp.path();
    git(&root.join("repo"), &["mv", "src/a.rs", "src/renamed.rs"]);
    fs::write(root.join("repo/src/untracked.rs"), "new\n").unwrap();
    let graph = Graph::load(&root.join("bundle")).unwrap();
    let changed = wiki::changed(&graph, &root.join("repo"), "HEAD", None, false).unwrap();
    assert!(changed["changes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["status"].as_str().unwrap().starts_with('R')
            && c["old_path"] == "src/a.rs"
            && c["new_path"] == "src/renamed.rs"));
    assert!(changed["sources"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["source_path"] == "src/a.rs" && s["direct"].as_array().unwrap().len() == 1));
    let before = fs::read(root.join("bundle/a.md")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_okf"))
        .current_dir(root)
        .env("HOME", root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args([
            "wiki",
            "source",
            "src/a.rs",
            "--repo",
            "repo",
            "--bundle",
            "bundle",
            "--transitive",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["schema"], "okf.wiki.v1");
    assert_eq!(value["data"]["direct"].as_array().unwrap().len(), 1);
    assert_eq!(before, fs::read(root.join("bundle/a.md")).unwrap());
}

#[test]
fn legacy_sources_are_accepted_only_when_not_bundle_assets() {
    let (temp, _) = setup();
    let root = temp.path();
    fs::write(
        root.join("bundle/legacy.md"),
        "---\ntype: file\nsources:\n  - resource: /src/a.rs\n---\n",
    )
    .unwrap();
    let graph = Graph::load(&root.join("bundle")).unwrap();
    let result = wiki::source(&graph, &root.join("repo"), "src/a.rs", None, false).unwrap();
    assert!(result["direct"]
        .as_array()
        .unwrap()
        .iter()
        .any(
            |entry| entry["concept"] == "legacy.md" && entry["occurrences"][0]["commit"].is_null()
        ));
    fs::create_dir_all(root.join("bundle/src")).unwrap();
    fs::write(root.join("bundle/src/a.rs"), "bundle asset").unwrap();
    let graph = Graph::load(&root.join("bundle")).unwrap();
    let result = wiki::source(&graph, &root.join("repo"), "src/a.rs", None, false).unwrap();
    assert!(!result["direct"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["concept"] == "legacy.md"));
}

#[test]
fn gitlab_and_escaped_paths_use_explicit_remote() {
    let (temp, head) = setup();
    let root = temp.path();
    fs::write(root.join("bundle/gitlab.md"), format!("---\ntype: file\nsources:\n  - resource: https://gitlab.com/group/project/-/blob/{head}/src/with%20spaces.rs\n---\n")).unwrap();
    let graph = Graph::load(&root.join("bundle")).unwrap();
    let result = wiki::source(
        &graph,
        &root.join("repo"),
        "src/with spaces.rs",
        Some("git@gitlab.com:group/project.git"),
        false,
    )
    .unwrap();
    assert_eq!(result["direct"].as_array().unwrap().len(), 1);
    assert_eq!(result["direct"][0]["concept"], "gitlab.md");
    let other = wiki::source(
        &graph,
        &root.join("repo"),
        "src/with spaces.rs",
        Some("https://gitlab.com/group/other"),
        false,
    )
    .unwrap();
    assert!(other["direct"].as_array().unwrap().is_empty());
}

#[test]
fn changed_reuses_indices_without_changing_multi_file_results() {
    let (temp, head) = setup();
    let root = temp.path();
    fs::write(root.join("repo/src/a.rs"), "pub fn changed() {}\n").unwrap();
    fs::write(root.join("repo/src/b.rs"), "pub fn b() {}\n").unwrap();
    fs::write(root.join("repo/src/c.rs"), "pub fn c() {}\n").unwrap();
    fs::write(
        root.join("bundle/file-b.md"),
        format!("---\ntype: file\nsources:\n  - resource: https://github.com/example/project/blob/{head}/src/b.rs\n---\n"),
    ).unwrap();
    fs::write(
        root.join("bundle/file-c.md"),
        "---\ntype: file\nsources:\n  - resource: /src/c.rs\n---\n",
    )
    .unwrap();
    fs::write(
        root.join("bundle/join.md"),
        "---\ntype: doc\n---\n[A](a.md) [B](file-b.md) [C](file-c.md)\n",
    )
    .unwrap();
    let graph = Graph::load(&root.join("bundle")).unwrap();
    let repo = root.join("repo");
    for transitive in [false, true] {
        let report = wiki::changed(&graph, &repo, "HEAD", None, transitive).unwrap();
        let sources = report["sources"].as_array().unwrap();
        assert_eq!(sources.len(), 3);
        for result in sources {
            let path = result["source_path"].as_str().unwrap();
            assert_eq!(
                *result,
                wiki::source(&graph, &repo, path, None, transitive).unwrap()
            );
            assert_eq!(result["direct"].as_array().unwrap().len(), 1);
            assert!(result["dependents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["concept"] == "join.md"));
        }
    }
}
