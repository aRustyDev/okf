use okf_engine::{
    config,
    graph::Graph,
    lore::{Lore, LoreError},
};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
};

fn write(root: &Path, path: &str, value: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, value).unwrap();
}

fn init_checkout(root: &Path) {
    fs::create_dir_all(root).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .arg(root)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn mapped_git_projection_filters_aliases_and_nested_ownership() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let git = root.join("checkout");
    init_checkout(&git);
    write(&git, "docs/index.md", "---\nokf_version: '0.3'\n---\n");
    write(
        &git,
        "docs/a.md",
        "---\ntype: Table\n---\n[B](deep/b.md) [private](private/secret.md)\n",
    );
    write(&git, "docs/deep/b.md", "---\ntype: Table\n---\n");
    write(&git, "docs/deep/no.txt", "secret");
    write(&git, "docs/private/secret.md", "---\ntype: Secret\n---\n");
    write(&git, "docs/archived/no.md", "---\ntype: Secret\n---\n");
    write(root, "secret/s.md", "---\ntype: Secret\n---\n");
    write(root, "lore.json", &json!({"docsets": {
        "public": {"paths":["/docs"], "aliases":["/manual"], "projection":{"store":"git/example/team/repo", "subpath":"docs", "include":["**/*.md"], "exclude":["archived/**"]}},
        "private": {"paths":[{"secret":"/docs/private"}]}
    }}).to_string());
    let stores = BTreeMap::from([("git/example/team/repo".into(), git)]);
    let lore = Lore::load_with_git_stores(
        &root.join("lore.json"),
        None,
        Some(BTreeSet::from(["public".into()])),
        &stores,
    )
    .unwrap();
    let mount = lore.resolve("/manual").unwrap();
    assert_eq!(
        lore.files(mount).unwrap(),
        [
            Path::new("a.md"),
            Path::new("deep/b.md"),
            Path::new("index.md")
        ]
    );
    assert!(matches!(
        lore.resolve("/docs/private"),
        Err(LoreError::Unavailable(_))
    ));
    let graph = Graph::load_lore(&lore, &["/manual"]).unwrap();
    assert!(graph.nodes.iter().any(|n| n.path == "lore:/docs/deep/b.md"));
    assert!(
        !graph
            .nodes
            .iter()
            .any(|n| n.path.contains("secret") || n.path.contains("archived"))
    );
    assert!(
        graph
            .references
            .iter()
            .any(|r| r.raw == "private/secret.md" && r.target.is_none())
    );
}

#[test]
fn projection_rejects_escape_and_unsupported_filters_and_fails_closed_without_mapping() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let git = root.join("checkout");
    init_checkout(&git);
    let stores = BTreeMap::from([("git/example/team/repo".into(), git)]);
    let manifest = root.join("lore.json");
    for projection in [
        json!({"store":"git/example/team/repo", "subpath":"../outside"}),
        json!({"store":"git/example/team/repo", "subpath":"/etc"}),
        json!({"store":"git/example/team/repo", "include":["**/[ab].md"]}),
        json!({"store":"git/example/team/repo", "deny":["private/**"]}),
    ] {
        fs::write(
            &manifest,
            json!({"docsets":{"remote":{"projection":projection}}}).to_string(),
        )
        .unwrap();
        assert!(Lore::load_with_git_stores(&manifest, None, None, &stores).is_err());
        let unavailable = Lore::load(&manifest, None, None).unwrap();
        assert!(matches!(
            unavailable.resolve("/remote"),
            Err(LoreError::UnsupportedProjection(_))
        ));
    }
}

#[cfg(unix)]
#[test]
fn projected_subpaths_and_files_do_not_follow_symlinks() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let git = root.join("checkout");
    init_checkout(&git);
    write(root, "outside/private.md", "secret");
    symlink(root.join("outside"), git.join("redirect")).unwrap();
    let stores = BTreeMap::from([("git/example/team/repo".into(), git.clone())]);
    let manifest = root.join("lore.json");
    fs::write(&manifest, json!({"docsets":{"remote":{"projection":{"store":"git/example/team/repo","subpath":"redirect"}}}}).to_string()).unwrap();
    assert!(Lore::load_with_git_stores(&manifest, None, None, &stores).is_err());
    fs::write(
        &manifest,
        json!({"docsets":{"remote":{"projection":{"store":"git/example/team/repo"}}}}).to_string(),
    )
    .unwrap();
    let lore = Lore::load_with_git_stores(&manifest, None, None, &stores).unwrap();
    assert!(
        lore.files(lore.resolve("/remote").unwrap())
            .unwrap()
            .is_empty()
    );
}

#[cfg(unix)]
#[test]
fn projected_read_fails_if_a_file_or_directory_is_swapped_after_enumeration() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let checkout = root.join("checkout");
    init_checkout(&checkout);
    write(&checkout, "docs/nested/visible.md", "public");
    write(root, "outside/private.md", "secret");
    let manifest = root.join("lore.json");
    fs::write(&manifest, json!({"docsets":{"remote":{"projection":{"store":"git/example/team/repo","subpath":"docs"}}}}).to_string()).unwrap();
    let stores = BTreeMap::from([("git/example/team/repo".into(), checkout.clone())]);
    let lore = Lore::load_with_git_stores(&manifest, None, None, &stores).unwrap();
    let mount = lore.resolve("/remote").unwrap();
    let path = Path::new("nested/visible.md");
    assert_eq!(lore.files(mount).unwrap(), [path]);
    let secure = lore.secure_root(mount).unwrap().unwrap();
    fs::rename(
        checkout.join("docs/nested/visible.md"),
        checkout.join("docs/nested/saved.md"),
    )
    .unwrap();
    symlink(
        root.join("outside/private.md"),
        checkout.join("docs/nested/visible.md"),
    )
    .unwrap();
    assert!(secure.open_file(path).is_err());
    fs::remove_file(checkout.join("docs/nested/visible.md")).unwrap();
    fs::rename(
        checkout.join("docs/nested/saved.md"),
        checkout.join("docs/nested/visible.md"),
    )
    .unwrap();
    fs::rename(
        checkout.join("docs/nested"),
        checkout.join("docs/nested-old"),
    )
    .unwrap();
    symlink(root.join("outside"), checkout.join("docs/nested")).unwrap();
    assert!(secure.open_file(path).is_err());
}

#[cfg(unix)]
#[test]
fn projected_root_replacement_is_detected_even_when_replacement_is_a_directory() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let checkout = root.join("checkout");
    init_checkout(&checkout);
    write(&checkout, "docs/a.md", "original");
    let manifest = root.join("lore.json");
    fs::write(&manifest, json!({"docsets":{"remote":{"projection":{"store":"git/example/team/repo","subpath":"docs"}}}}).to_string()).unwrap();
    let stores = BTreeMap::from([("git/example/team/repo".into(), checkout.clone())]);
    let lore = Lore::load_with_git_stores(&manifest, None, None, &stores).unwrap();
    let mount = lore.resolve("/remote").unwrap();
    assert_eq!(lore.files(mount).unwrap(), [Path::new("a.md")]);
    fs::rename(checkout.join("docs"), checkout.join("docs-old")).unwrap();
    write(&checkout, "docs/a.md", "replacement");
    assert!(lore.files(mount).is_err());
    assert!(Graph::load_lore(&lore, &["/remote"]).is_err());
}

#[test]
fn projected_store_mappings_follow_config_provider_anchors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("project");
    let home = temp.path().join("home");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(home.join(".config")).unwrap();
    write(
        &home,
        ".config/okf.toml",
        "[lore.git_stores]\n\"git/example.com/a/repo\" = 'clones/a'\n",
    );
    write(
        &root,
        ".okf.toml",
        "[lore.git_stores]\n\"git/example.com/b/repo\" = 'clones/b'\n",
    );
    let settings = config::load(&root, &home, None).unwrap().settings;
    assert_eq!(
        settings.lore.git_stores["git/example.com/a/repo"],
        home.join("clones/a")
    );
    assert_eq!(
        settings.lore.git_stores["git/example.com/b/repo"],
        fs::canonicalize(root).unwrap().join("clones/b")
    );
}
