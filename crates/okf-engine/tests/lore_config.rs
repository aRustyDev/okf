use okf_engine::{
    config,
    lore::{Lore, LoreError},
};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn mapped_roots_respect_hidden_nested_ownership_and_aliases() {
    let dir = tempfile::tempdir().unwrap();
    for path in ["handbook/private", "secret", "other"] {
        fs::create_dir_all(dir.path().join(path)).unwrap();
    }
    fs::write(dir.path().join("handbook/main.md"), "main").unwrap();
    fs::write(dir.path().join("handbook/private/hidden.md"), "hidden").unwrap();
    fs::write(dir.path().join("secret/private.md"), "private").unwrap();
    let manifest = dir.path().join("lore.json");
    fs::write(
        &manifest,
        json!({"docsets": {
            "docs": {"paths": [{"handbook":"/docs"}, "/other"], "aliases": ["/manual"]},
            "private": {"paths": [{"secret":"/docs/private"}]},
            "remote": {"projection": {"store":"git/example"}}
        }})
        .to_string(),
    )
    .unwrap();
    let visible = BTreeSet::from(["docs".to_string()]);
    let lore = Lore::load(&manifest, None, Some(visible)).unwrap();
    assert!(lore.diagnostics.is_empty());
    let mount = lore.resolve("/manual").unwrap();
    assert_eq!(mount.display, "/docs");
    assert_eq!(lore.canonical_display("/manual/main.md"), "/docs/main.md");
    assert_eq!(lore.owner("/docs/private/hidden.md"), Some("private"));
    assert_eq!(lore.files(mount).unwrap(), vec![Path::new("main.md")]);
    assert!(matches!(
        lore.resolve("/docs/private"),
        Err(LoreError::Unavailable(_))
    ));
    assert!(matches!(
        lore.resolve("/remote"),
        Err(LoreError::Unavailable(_))
    ));
    let unrestricted = Lore::load(&manifest, None, None).unwrap();
    assert!(matches!(
        unrestricted.resolve("/remote"),
        Err(LoreError::UnsupportedProjection(_))
    ));
}

#[test]
fn configuration_precedence_and_path_origins() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let home = dir.path().join("home");
    fs::create_dir_all(repo.join(".config")).unwrap();
    fs::create_dir_all(home.join(".config")).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["config", "--local", "okf.context", "git-bundle"])
            .status()
            .unwrap()
            .success()
    );
    fs::write(home.join(".config/okf.toml"), "context = 'home-bundle'\n").unwrap();
    fs::write(repo.join(".config/okf.toml"), "context = 'config-bundle'\n").unwrap();
    fs::write(repo.join(".okf.toml"), "context = 'project-bundle'\n").unwrap();
    let result = config::load(&repo, &home, Some(json!({"context":"cli-bundle"}))).unwrap();
    assert_eq!(
        result.settings.context.unwrap(),
        fs::canonicalize(&repo)
            .unwrap()
            .join("cli-bundle")
            .to_str()
            .map(str::to_owned)
            .unwrap()
    );
    let origins = &result.origins["context"];
    assert_eq!(origins.len(), 5);
    assert_eq!(origins.last().unwrap().source, "command line");
    assert!(origins[1].source.contains("config"));
}

#[test]
fn home_file_is_not_loaded_twice_when_workspace_is_home() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    fs::create_dir(home.join(".config")).unwrap();
    fs::write(home.join(".config/okf.toml"), "context = 'bundles/a'\n").unwrap();
    let result = config::load(home, home, None).unwrap();
    assert_eq!(result.origins["context"].len(), 1);
    assert_eq!(
        result.settings.context.unwrap(),
        fs::canonicalize(home)
            .unwrap()
            .join("bundles/a")
            .to_str()
            .unwrap()
    );
}

#[cfg(unix)]
#[test]
fn symlinked_home_and_workspace_share_one_config_origin() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real-home");
    let alias = dir.path().join("home-alias");
    fs::create_dir_all(real.join(".config")).unwrap();
    fs::write(real.join(".config/okf.toml"), "context = 'bundles/a'\n").unwrap();
    symlink(&real, &alias).unwrap();
    let result = config::load(&real, &alias, None).unwrap();
    assert_eq!(result.origins["context"].len(), 1);
    assert_eq!(
        result.origins["context"][0].source,
        fs::canonicalize(&real)
            .unwrap()
            .join(".config/okf.toml")
            .to_str()
            .unwrap()
    );
    assert_eq!(
        result.settings.context.unwrap(),
        fs::canonicalize(&real)
            .unwrap()
            .join("bundles/a")
            .to_str()
            .unwrap()
    );
}

#[test]
fn model_paths_follow_provider_anchors_and_precedence() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(home.join(".config")).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    fs::write(
        home.join(".config/okf.toml"),
        "[model]\npath = 'models/base'\nextensions_dir = 'ext/home'\n",
    )
    .unwrap();
    fs::write(
        workspace.join(".okf.toml"),
        "[model]\npath = 'models/project'\n",
    )
    .unwrap();
    let config = config::load(&workspace, &home, None).unwrap();
    assert_eq!(
        config.settings.model["path"],
        json!(fs::canonicalize(&workspace).unwrap().join("models/project"))
    );
    assert_eq!(
        config.settings.model["extensions_dir"],
        json!(home.join("ext/home"))
    );
    assert_eq!(config.origins["model.path"].len(), 2);
    assert_eq!(config.origins["model.extensions_dir"].len(), 1);
}
