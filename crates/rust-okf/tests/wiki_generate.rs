#[path = "../src/wiki.rs"]
#[allow(dead_code)]
mod wiki;
#[path = "../src/wiki_generate.rs"]
mod wiki_generate;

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
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn fixture() -> (tempfile::TempDir, String) {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.invalid"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "git@github.com:example/project.git",
        ],
    );
    fs::write(repo.join("src/a file.rs"), "pub fn first() {}\n// source\n").unwrap();
    fs::write(repo.join("src/b.py"), "def second():\n    pass\n").unwrap();
    fs::write(repo.join("data.bin"), [0, 1, 2]).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "baseline"]);
    let commit = git(&repo, &["rev-parse", "HEAD"]);
    (temp, commit)
}

#[test]
fn creates_pinned_wiki_with_navigable_provenance() {
    let (temp, commit) = fixture();
    let repo = temp.path().join("repo");
    let output = temp.path().join("wiki");
    fs::write(repo.join("src/a file.rs"), "uncommitted change\n").unwrap();
    let plan = wiki_generate::generate(&repo, &output, "HEAD", None, "github", true).unwrap();
    assert_eq!(plan["state"], "missing");
    assert_eq!(plan["concepts"], 2);
    assert!(!output.exists());
    let result = wiki_generate::generate(&repo, &output, "HEAD", None, "github", false).unwrap();
    assert_eq!(result["state"], "created");
    assert_eq!(result["commit"], commit);
    let graph = Graph::load(&output).unwrap();
    assert_eq!(graph.metrics.concepts, 2);
    assert!(graph.audit("SKILL.md").passed);
    let source = wiki::source(&graph, &repo, "src/a file.rs", None, false).unwrap();
    assert_eq!(source["direct"].as_array().unwrap().len(), 1);
    assert_eq!(source["direct"][0]["occurrences"][0]["commit"], commit);
    assert_eq!(
        wiki_generate::generate(&repo, &output, "HEAD", None, "github", false).unwrap()["state"],
        "unchanged"
    );
}

#[test]
fn preserves_authored_content_and_never_replaces_different_snapshot() {
    let (temp, _) = fixture();
    let repo = temp.path().join("repo");
    let output = temp.path().join("wiki");
    wiki_generate::generate(&repo, &output, "HEAD", None, "github", false).unwrap();
    fs::write(output.join("notes.md"), "authored\n").unwrap();
    assert_eq!(
        wiki_generate::generate(&repo, &output, "HEAD", None, "github", false).unwrap()["state"],
        "unchanged"
    );
    fs::write(output.join("index.md"), "authored index\n").unwrap();
    assert!(wiki_generate::generate(&repo, &output, "HEAD", None, "github", false).is_err());
    assert_eq!(
        fs::read_to_string(output.join("index.md")).unwrap(),
        "authored index\n"
    );
    assert_eq!(
        fs::read_to_string(output.join("notes.md")).unwrap(),
        "authored\n"
    );
}

#[test]
fn concurrent_generators_cannot_replace_destination() {
    let (temp, _) = fixture();
    let repo = temp.path().join("repo");
    let output = temp.path().join("wiki");
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            wiki_generate::generate(&repo, &output, "HEAD", None, "github", false)
                .map(|v| v["state"].as_str().unwrap().to_owned())
                .map_err(|e| e.to_string())
        });
        let second = scope.spawn(|| {
            wiki_generate::generate(&repo, &output, "HEAD", None, "github", false)
                .map(|v| v["state"].as_str().unwrap().to_owned())
                .map_err(|e| e.to_string())
        });
        (first.join().unwrap(), second.join().unwrap())
    });
    let created = [first, second]
        .into_iter()
        .filter(|r| r.as_deref() == Ok("created"))
        .count();
    assert_eq!(created, 1);
    assert_eq!(Graph::load(&output).unwrap().metrics.concepts, 2);
}

#[test]
fn rejects_missing_remote_and_symlinked_existing_output() {
    let (temp, _) = fixture();
    let repo = temp.path().join("repo");
    git(&repo, &["remote", "remove", "origin"]);
    let output = temp.path().join("wiki");
    assert!(wiki_generate::generate(&repo, &output, "HEAD", None, "github", false).is_err());
    assert!(!output.exists());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&repo, &output).unwrap();
        assert!(wiki_generate::generate(
            &repo,
            &output,
            "HEAD",
            Some("https://github.com/example/project"),
            "github",
            false
        )
        .is_err());
    }
}

#[test]
fn cli_check_generate_validate_and_source_query() {
    let (temp, commit) = fixture();
    let root = temp.path();
    let repo = root.join("repo");
    let output = root.join("wiki");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_okf"))
            .args(args)
            .current_dir(root)
            .env("HOME", root)
            .env("XDG_CACHE_HOME", root.join("cache"))
            .output()
            .unwrap()
    };
    let planned = run(&[
        "wiki", "generate", "--repo", "repo", "--output", "wiki", "--check",
    ]);
    assert_eq!(
        planned.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&planned.stderr)
    );
    assert!(!output.exists());
    let generated = run(&["wiki", "generate", "--repo", "repo", "--output", "wiki"]);
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&generated.stdout).unwrap();
    assert_eq!(data["data"]["commit"], commit);
    let validate = run(&["validate", "wiki"]);
    assert!(
        validate.status.success(),
        "{}",
        String::from_utf8_lossy(&validate.stdout)
    );
    let source = run(&[
        "wiki",
        "source",
        "src/a file.rs",
        "--repo",
        "repo",
        "--bundle",
        "wiki",
    ]);
    assert!(
        source.status.success(),
        "{}",
        String::from_utf8_lossy(&source.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&source.stdout).unwrap();
    assert_eq!(data["data"]["direct"].as_array().unwrap().len(), 1);
    assert!(
        run(&["wiki", "generate", "--repo", "repo", "--output", "wiki", "--check"])
            .status
            .success()
    );
    fs::write(repo.join("src/c.rs"), "pub fn c() {}\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "next"]);
    let next = run(&["wiki", "generate", "--repo", "repo", "--output", "wiki"]);
    assert!(!next.status.success());
    assert!(fs::read_to_string(output.join("SKILL.md"))
        .unwrap()
        .contains(&commit));
}

#[test]
fn gitlab_source_links_round_trip() {
    let (temp, commit) = fixture();
    let repo = temp.path().join("repo");
    let output = temp.path().join("wiki");
    let remote = "git@gitlab.example.com:team/project.git";
    wiki_generate::generate(&repo, &output, &commit, Some(remote), "gitlab", false).unwrap();
    let graph = Graph::load(&output).unwrap();
    let source = wiki::source(&graph, &repo, "src/b.py", Some(remote), false).unwrap();
    assert_eq!(source["direct"].as_array().unwrap().len(), 1);
    assert!(source["direct"][0]["occurrences"][0]["resource"]
        .as_str()
        .unwrap()
        .contains("/-/blob/"));
}

#[test]
fn git_replace_objects_do_not_change_pinned_source() {
    let (temp, commit) = fixture();
    let repo = temp.path().join("repo");
    let output = temp.path().join("wiki");
    let original = git(&repo, &["rev-parse", "HEAD:src/b.py"]);
    fs::write(
        repo.join("replacement.py"),
        "line one\nline two\nline three\n",
    )
    .unwrap();
    let replacement = git(&repo, &["hash-object", "-w", "replacement.py"]);
    git(&repo, &["replace", &original, &replacement]);
    wiki_generate::generate(&repo, &output, &commit, None, "github", false).unwrap();
    let graph = Graph::load(&output).unwrap();
    let source = wiki::source(&graph, &repo, "src/b.py", None, false).unwrap();
    let page = output.join(source["direct"][0]["concept"].as_str().unwrap());
    let page = fs::read_to_string(page).unwrap();
    assert!(page.contains("- Lines: 2"));
    assert!(page.contains(&original));
}
