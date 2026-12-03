//! Updating the configured context while preserving unrelated TOML text.
use std::error::Error;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use okf_engine::{config, lore::Lore};
use serde_json::{json, Value};
use toml_edit::{value, DocumentMut, Item};

static COUNTER: AtomicU64 = AtomicU64::new(0);
type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Auto,
    Project,
    User,
}

fn error(message: impl Into<String>) -> Box<dyn Error> {
    io::Error::new(ErrorKind::InvalidInput, message.into()).into()
}

fn lock(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(25))
            }
            Err(TryLockError::WouldBlock) => {
                return Err(error(format!(
                    "config writer lock timed out: {}",
                    path.display()
                )));
            }
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

fn context_value(
    raw: &str,
    start: &Path,
    anchor: &Path,
    effective: &config::EffectiveConfig,
) -> Result<String> {
    if raw.starts_with("lore:") {
        let manifest = effective
            .settings
            .lore
            .file
            .clone()
            .or_else(|| {
                effective
                    .workspace
                    .as_ref()
                    .map(|root| root.join("lore.json"))
            })
            .ok_or_else(|| error("OpenLore selection requires a manifest"))?;
        let visible = effective
            .settings
            .lore
            .visible_docsets
            .clone()
            .map(|items| items.into_iter().collect());
        let lore = Lore::load_with_git_stores(
            &manifest,
            effective.settings.lore.source_root.as_deref(),
            visible,
            &effective.settings.lore.git_stores,
        )?;
        let mount = lore.resolve(raw)?;
        return Ok(format!("lore:{}", mount.display));
    }
    if raw.starts_with('@') {
        let name = raw.trim_start_matches('@');
        let selected = effective
            .settings
            .bundles
            .get(name)
            .ok_or_else(|| error(format!("unknown bundle {raw}")))?;
        return context_value(selected, start, anchor, effective);
    }
    let candidate = Path::new(raw);
    let absolute = fs::canonicalize(if candidate.is_absolute() {
        candidate.to_owned()
    } else {
        start.join(candidate)
    })?;
    if !absolute.is_dir() {
        return Err(error(format!(
            "bundle is not a directory: {}",
            absolute.display()
        )));
    }
    let stored = absolute.strip_prefix(anchor).unwrap_or(&absolute);
    let stored = if stored.as_os_str().is_empty() {
        Path::new(".")
    } else {
        stored
    };
    Ok(stored
        .to_str()
        .ok_or_else(|| error("bundle path is not valid Unicode"))?
        .to_owned())
}

fn read_existing(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {
            Ok(Some(fs::read(path)?))
        }
        Ok(_) => Err(error(format!(
            "configuration path is not a regular file: {}",
            path.display()
        ))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn write_atomic(path: &Path, before: &Option<Vec<u8>>, contents: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| error("configuration has no parent"))?;
    let (temporary, mut file) = loop {
        let serial = COUNTER.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(".okf-config-{}-{serial}.tmp", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    };
    let result = (|| -> Result<()> {
        if before.is_some() {
            file.set_permissions(fs::metadata(path)?.permissions())?;
        }
        file.write_all(contents)?;
        file.sync_all()?;
        if read_existing(path)? != *before {
            return Err(error(format!(
                "configuration changed while editing: {}",
                path.display()
            )));
        }
        if before.is_none() {
            fs::hard_link(&temporary, path)?;
            fs::remove_file(&temporary)?;
        } else {
            fs::rename(&temporary, path)?;
        }
        File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Set the default bundle and return its stored and effective values with provenance.
pub fn set_context(start: &Path, home: &Path, raw: &str, scope: Scope) -> Result<Value> {
    set_context_inner(start, home, raw, scope, None)
}

/// Set context only if the selected file still matches the editor's snapshot.
pub fn set_context_if_unchanged(
    start: &Path,
    home: &Path,
    raw: &str,
    scope: Scope,
    expected_path: &Path,
    expected: Option<Vec<u8>>,
) -> Result<Value> {
    set_context_inner(start, home, raw, scope, Some((expected_path, expected)))
}

fn set_context_inner(
    start: &Path,
    home: &Path,
    raw: &str,
    scope: Scope,
    expected: Option<(&Path, Option<Vec<u8>>)>,
) -> Result<Value> {
    let start = fs::canonicalize(start)?;
    let home = fs::canonicalize(home)?;
    let current = config::load(&start, &home, None)?;
    let project = current.workspace.as_deref();
    let (writer_scope, anchor, path): (&str, &Path, PathBuf) = match (scope, project) {
        (Scope::Auto | Scope::Project, Some(root)) => ("project", root, root.join(".okf.toml")),
        (Scope::Project, None) => {
            return Err(error("project scope requires a workspace or repository"));
        }
        (Scope::Auto | Scope::User, _) => ("user", &home, home.join(".config/okf.toml")),
    };
    if expected
        .as_ref()
        .is_some_and(|(expected_path, _)| *expected_path != path)
    {
        return Err(error("configuration destination changed while editing"));
    }
    let stored = context_value(raw, &start, anchor, &current)?;
    let parent = path
        .parent()
        .ok_or_else(|| error("configuration has no parent"))?;
    fs::create_dir_all(parent)?;
    let _lock = lock(&parent.join(".okf-config.lock"))?;
    if expected.is_some() {
        let refreshed = config::load(&start, &home, None)?;
        let refreshed_path = match (scope, refreshed.workspace.as_deref()) {
            (Scope::Auto | Scope::Project, Some(root)) => root.join(".okf.toml"),
            (Scope::Project, None) => {
                return Err(error("configuration destination changed while editing"));
            }
            (Scope::Auto | Scope::User, _) => home.join(".config/okf.toml"),
        };
        if refreshed_path != path {
            return Err(error("configuration destination changed while editing"));
        }
    }
    let before = read_existing(&path)?;
    if expected.is_some_and(|(_, expected)| expected != before) {
        return Err(error(format!(
            "configuration changed while editing: {}",
            path.display()
        )));
    }
    let mut document: DocumentMut = match before.as_deref() {
        Some(bytes) => std::str::from_utf8(bytes)?.parse()?,
        None => DocumentMut::new(),
    };
    let mut replacement = value(stored.clone());
    if let (Some(old), Item::Value(new)) = (
        document.get("context").and_then(Item::as_value),
        &mut replacement,
    ) {
        *new.decor_mut() = old.decor().clone();
    }
    document["context"] = replacement;
    let after = document.to_string().into_bytes();
    if before.as_deref() != Some(after.as_slice()) {
        write_atomic(&path, &before, &after)?;
    }
    let updated = config::load(&start, &home, None)?;
    let origins = updated.origins.get("context").cloned().unwrap_or_default();
    let effective = updated.settings.context;
    let winning_origin = origins.last().map(|origin| origin.source.clone());
    let shadowed = winning_origin.as_deref() != Some(path.to_string_lossy().as_ref());
    Ok(
        json!({ "file": path, "scope": writer_scope, "stored": stored,
        "effective": effective, "origin": winning_origin, "shadowed": shadowed, "origins": origins }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn guarded_update_preserves_an_external_edit() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let repo = temp.path().join("repo");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(repo.join("bundle")).unwrap();
        let path = repo.join(".okf.toml");
        fs::write(&path, "context = 'old'\n").unwrap();
        let before = Some(fs::read(&path).unwrap());
        fs::write(&path, "context = 'external'\n").unwrap();
        assert!(
            set_context_if_unchanged(&repo, &home, "bundle", Scope::Project, &path, before)
                .is_err()
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "context = 'external'\n");
    }

    #[test]
    fn writes_project_context_and_preserves_other_text() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("project");
        let home = temp.path().join("home");
        fs::create_dir_all(repo.join("bundles/a")).unwrap();
        fs::create_dir_all(&home).unwrap();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        fs::write(
            repo.join(".okf.toml"),
            "# keep this\ncontext = 'old' # context note\n\n[lint]\nrequire = ['title']\n",
        )
        .unwrap();
        let result = set_context(&repo, &home, "./bundles/a", Scope::Auto).unwrap();
        assert_eq!(result["scope"], "project");
        assert_eq!(result["stored"], "bundles/a");
        let text = fs::read_to_string(repo.join(".okf.toml")).unwrap();
        assert!(text.contains("# keep this"));
        assert!(text.contains("# context note"));
        assert!(text.contains("require = ['title']"));
        assert_eq!(result["shadowed"], false);
    }

    #[test]
    fn user_writer_reports_shadowed_effective_value() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("project");
        let home = temp.path().join("home");
        fs::create_dir_all(repo.join("prod")).unwrap();
        fs::create_dir_all(home.join("mybundle")).unwrap();
        fs::write(repo.join(".okf.toml"), "context = 'prod'\n").unwrap();
        let result = set_context(
            &repo,
            &home,
            home.join("mybundle").to_str().unwrap(),
            Scope::User,
        )
        .unwrap();
        assert_eq!(result["stored"], "mybundle");
        assert_eq!(result["scope"], "user");
        assert_eq!(result["shadowed"], true);
        assert_eq!(
            result["effective"].as_str().unwrap(),
            fs::canonicalize(repo.join("prod"))
                .unwrap()
                .to_str()
                .unwrap()
        );
        assert!(home.join(".config/okf.toml").is_file());
    }

    #[test]
    fn canonicalizes_lore_alias_and_refuses_missing_targets() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        let home = temp.path().join("home");
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(
            root.join("lore.json"),
            r#"{"docsets":{"docs":{"paths":["/docs"],"aliases":["/manual"]}}}"#,
        )
        .unwrap();
        let result = set_context(&root, &home, "lore:/manual", Scope::Auto).unwrap();
        assert_eq!(result["stored"], "lore:/docs");
        let before = fs::read(root.join(".okf.toml")).unwrap();
        assert!(set_context(&root, &home, "./missing", Scope::Auto).is_err());
        assert_eq!(fs::read(root.join(".okf.toml")).unwrap(), before);
    }
}
