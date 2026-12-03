//! Safe planning and generation of managed OKF directory indexes.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;

use crate::graph::Graph;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

const START: &str = "<!-- okf:contents:start -->";
const END: &str = "<!-- okf:contents:end -->";
const LOCK_NAME: &str = ".okf-index.lock";
const JOURNAL_NAME: &str = ".okf-index.journal";
type DirectoryConcepts = BTreeMap<PathBuf, Vec<(String, String, Option<String>)>>;

#[derive(Debug, Error)]
pub enum IndexError {
    #[error("indexing requires a standalone local bundle")]
    UnsupportedBundle,
    #[error("bundle has conformance errors")]
    InvalidBundle,
    #[error("strict indexing found unresolved references")]
    StructuralFindings,
    #[error("invalid or ambiguous managed index markers in {0}")]
    InvalidMarkers(PathBuf),
    #[error("index changed since planning: {0}")]
    Conflict(PathBuf),
    #[error(
        "index changed during publication: {path}; the displaced file is preserved at {backup}"
    )]
    ConcurrentEdit { path: PathBuf, backup: PathBuf },
    #[error("another index writer holds the bundle lock: {0}")]
    LockTimeout(PathBuf),
    #[error("invalid recovery journal {path}: {message}")]
    InvalidJournal { path: PathBuf, message: String },
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Change {
    path: PathBuf,
    relative: PathBuf,
    before: Option<Vec<u8>>,
    after: Vec<u8>,
    #[serde(default)]
    staged: Option<PathBuf>,
}

#[derive(Debug)]
pub struct IndexPlan {
    root: PathBuf,
    changes: Vec<Change>,
}

/// A retained preimage inode and the bundle-relative index it came from.
#[derive(Debug, Clone, Serialize)]
pub struct IndexBackup {
    pub index: PathBuf,
    /// Absolute path to the retained inode, including later writes through an
    /// editor descriptor opened before publication.
    pub path: PathBuf,
}

/// Files published by an index operation and their retained preimages.
#[derive(Debug, Clone, Serialize)]
pub struct IndexReport {
    pub changed_paths: Vec<PathBuf>,
    pub backups: Vec<IndexBackup>,
}

fn io(path: &Path, source: std::io::Error) -> IndexError {
    IndexError::Io {
        path: path.into(),
        source,
    }
}

fn existing(path: &Path) -> Result<Option<Vec<u8>>, IndexError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {
            fs::read(path).map(Some).map_err(|e| io(path, e))
        }
        Ok(_) => Err(IndexError::Conflict(path.into())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(path, e)),
    }
}

fn escape_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
        .replace(['\r', '\n'], " ")
}

fn encode_segment(value: &str) -> String {
    let mut output = String::new();
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(byte) {
            output.push(*byte as char);
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

fn section(dir: &Path, directories: &BTreeSet<PathBuf>, concepts: &DirectoryConcepts) -> String {
    let mut out = String::from("\n\n## Contents\n\n");
    if let Some(entries) = concepts.get(dir) {
        for (filename, title, description) in entries {
            out.push_str(&format!(
                "- [{}]({})",
                escape_label(title),
                encode_segment(filename)
            ));
            if let Some(description) = description {
                out.push_str(" - ");
                out.push_str(&description.replace(['\r', '\n'], " "));
            }
            out.push('\n');
        }
    }
    for child in directories
        .iter()
        .filter(|path| path.parent() == Some(dir) && path != &dir)
    {
        if let Some(name) = child.file_name().and_then(|name| name.to_str()) {
            out.push_str(&format!(
                "- [{}]({}/index.md)\n",
                escape_label(name),
                encode_segment(name)
            ));
        }
    }
    out.push('\n');
    out
}

fn render(path: &Path, before: Option<&[u8]>, generated: &str) -> Result<Vec<u8>, IndexError> {
    let Some(bytes) = before else {
        return Ok(format!("# Index\n\n{START}{generated}{END}\n").into_bytes());
    };
    let text = std::str::from_utf8(bytes).map_err(|_| IndexError::InvalidMarkers(path.into()))?;
    let starts: Vec<_> = text
        .match_indices(START)
        .map(|(offset, _)| offset)
        .collect();
    let ends: Vec<_> = text.match_indices(END).map(|(offset, _)| offset).collect();
    match (starts.as_slice(), ends.as_slice()) {
        ([], []) => {
            let separator = if text.is_empty() || text.ends_with("\n\n") {
                ""
            } else if text.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            Ok(format!("{text}{separator}{START}{generated}{END}\n").into_bytes())
        }
        ([start], [end]) if start + START.len() <= *end => Ok(format!(
            "{}{generated}{}",
            &text[..start + START.len()],
            &text[*end..]
        )
        .into_bytes()),
        _ => Err(IndexError::InvalidMarkers(path.into())),
    }
}

/// Build a write plan after checking the entire bundle and all managed markers.
pub fn plan_index(graph: &Graph, strict: bool) -> Result<IndexPlan, IndexError> {
    if !graph.root.is_dir()
        || graph
            .nodes
            .iter()
            .any(|node| node.path.starts_with("lore:"))
    {
        return Err(IndexError::UnsupportedBundle);
    }
    if graph
        .findings
        .iter()
        .any(|finding| finding.severity == "error")
    {
        return Err(IndexError::InvalidBundle);
    }
    if strict
        && graph
            .references
            .iter()
            .any(|reference| reference.resolution == "unresolved")
    {
        return Err(IndexError::StructuralFindings);
    }
    let mut directories = BTreeSet::from([PathBuf::new()]);
    let mut concepts = DirectoryConcepts::new();
    for node in graph.nodes.iter().filter(|node| node.kind == "concept") {
        let path = Path::new(&node.path);
        if path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err(IndexError::UnsupportedBundle);
        }
        let directory = path.parent().unwrap_or(Path::new(""));
        let filename = path
            .file_name()
            .and_then(|part| part.to_str())
            .ok_or(IndexError::UnsupportedBundle)?
            .to_owned();
        let title = node
            .title
            .clone()
            .unwrap_or_else(|| filename.trim_end_matches(".md").to_owned());
        let description = node
            .metadata
            .as_ref()
            .and_then(|value| value.get("description"))
            .and_then(|value| value.as_str())
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        concepts
            .entry(directory.to_path_buf())
            .or_default()
            .push((filename, title, description));
        let mut ancestor = Some(directory);
        while let Some(path) = ancestor {
            directories.insert(path.to_path_buf());
            ancestor = path.parent();
        }
    }
    for entries in concepts.values_mut() {
        entries.sort_by(|a, b| a.0.cmp(&b.0));
    }
    let mut changes = Vec::new();
    for directory in &directories {
        let relative = directory.join("index.md");
        let path = graph.root.join(&relative);
        let before = existing(&path)?;
        let after = render(
            &path,
            before.as_deref(),
            &section(directory, &directories, &concepts),
        )?;
        if before.as_deref() != Some(after.as_slice()) {
            changes.push(Change {
                path,
                relative,
                before,
                after,
                staged: None,
            });
        }
    }
    Ok(IndexPlan {
        root: graph.root.clone(),
        changes,
    })
}

#[derive(Serialize, Deserialize)]
struct Journal {
    version: u32,
    changes: Vec<Change>,
}

fn sync_directory(path: &Path) -> Result<(), IndexError> {
    File::open(path)
        .and_then(|file| file.sync_all())
        .map_err(|e| io(path, e))
}

fn lock_bundle(root: &Path) -> Result<File, IndexError> {
    let path = root.join(LOCK_NAME);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| io(&path, e))?;
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(TryLockError::WouldBlock) => return Err(IndexError::LockTimeout(path)),
            Err(TryLockError::Error(error)) => return Err(io(&path, error)),
        }
    }
}

fn temporary_file(directory: &Path) -> Result<(PathBuf, File), IndexError> {
    loop {
        let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(".okf-index-{}-{serial}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io(&path, error)),
        }
    }
}

fn backup_file(directory: &Path) -> Result<(PathBuf, File), IndexError> {
    loop {
        let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(".okf-index-backup-{}-{serial}", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io(&path, error)),
        }
    }
}

fn publish_journal(root: &Path, changes: &mut [Change]) -> Result<(), IndexError> {
    let journal_path = root.join(JOURNAL_NAME);
    for change in changes.iter_mut().filter(|change| change.before.is_some()) {
        let directory = change.path.parent().expect("index has parent");
        let (staged, mut file) = backup_file(directory)?;
        let result = (|| {
            let permissions = fs::metadata(&change.path)
                .map_err(|e| io(&change.path, e))?
                .permissions();
            file.set_permissions(permissions)
                .map_err(|e| io(&staged, e))?;
            file.write_all(&change.after).map_err(|e| io(&staged, e))?;
            file.sync_all().map_err(|e| io(&staged, e))?;
            sync_directory(directory)?;
            Ok(())
        })();
        if let Err(error) = result {
            let _ = fs::remove_file(&staged);
            return Err(error);
        }
        change.staged = Some(staged);
    }
    let contents = serde_json::to_vec(&Journal {
        version: 2,
        changes: changes.to_vec(),
    })
    .map_err(|error| IndexError::InvalidJournal {
        path: journal_path.clone(),
        message: error.to_string(),
    })?;
    let (temporary, mut file) = temporary_file(root)?;
    let result = (|| {
        file.write_all(&contents)
            .map_err(|error| io(&temporary, error))?;
        file.sync_all().map_err(|error| io(&temporary, error))?;
        fs::hard_link(&temporary, &journal_path).map_err(|error| io(&journal_path, error))?;
        sync_directory(root)?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    result
}

// Atomically exchange the prepared inode and the current path. The displaced
// inode stays at `staged` permanently, so editors that already hold it open
// can finish writing without those bytes being discarded.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn exchange(staged: &Path, target: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let source = CString::new(staged.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from(ErrorKind::InvalidInput))?;
    let destination = CString::new(target.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::from(ErrorKind::InvalidInput))?;
    #[cfg(target_os = "macos")]
    unsafe extern "C" {
        fn renamex_np(
            from: *const std::ffi::c_char,
            to: *const std::ffi::c_char,
            flags: std::ffi::c_uint,
        ) -> std::ffi::c_int;
    }
    #[cfg(target_os = "linux")]
    unsafe extern "C" {
        fn renameat2(
            olddirfd: std::ffi::c_int,
            oldpath: *const std::ffi::c_char,
            newdirfd: std::ffi::c_int,
            newpath: *const std::ffi::c_char,
            flags: std::ffi::c_uint,
        ) -> std::ffi::c_int;
    }
    #[cfg(target_os = "macos")]
    let result = unsafe { renamex_np(source.as_ptr(), destination.as_ptr(), 0x00000002) };
    #[cfg(target_os = "linux")]
    let result = unsafe { renameat2(-100, source.as_ptr(), -100, destination.as_ptr(), 2) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn exchange(_staged: &Path, _target: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        ErrorKind::Unsupported,
        "atomic index replacement is unavailable on this platform",
    ))
}

fn publish(change: &Change) -> Result<(), IndexError> {
    publish_with_hook(change, || {})
}

fn publish_with_hook(change: &Change, before_exchange: impl FnOnce()) -> Result<(), IndexError> {
    let directory = change.path.parent().expect("index has parent");
    if change.before.is_some() {
        let staged = change.staged.as_ref().ok_or_else(|| IndexError::InvalidJournal { path: change.path.clone(), message: "missing durable staged index; preserve the existing journal and regenerate manually".into() })?;
        if existing(&change.path)? != change.before {
            return Err(IndexError::Conflict(change.path.clone()));
        }
        if existing(staged)?.as_deref() != Some(change.after.as_slice()) {
            return Err(IndexError::Conflict(staged.clone()));
        }
        before_exchange();
        exchange(staged, &change.path).map_err(|error| io(&change.path, error))?;
        sync_directory(directory)?;
        if existing(staged)? != change.before {
            return Err(IndexError::ConcurrentEdit {
                path: change.path.clone(),
                backup: staged.clone(),
            });
        }
        return Ok(());
    }
    let (temporary, mut file) = temporary_file(directory)?;
    let result = (|| {
        file.write_all(&change.after)
            .map_err(|e| io(&temporary, e))?;
        file.sync_all().map_err(|e| io(&temporary, e))?;
        if existing(&change.path)? != change.before {
            return Err(IndexError::Conflict(change.path.clone()));
        }
        {
            fs::hard_link(&temporary, &change.path).map_err(|error| {
                if error.kind() == ErrorKind::AlreadyExists {
                    IndexError::Conflict(change.path.clone())
                } else {
                    io(&change.path, error)
                }
            })?;
            fs::remove_file(&temporary).map_err(|e| io(&temporary, e))?;
        }
        sync_directory(directory)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn recover_locked(root: &Path) -> Result<Vec<PathBuf>, IndexError> {
    let path = root.join(JOURNAL_NAME);
    let Some(contents) = existing(&path)? else {
        return Ok(Vec::new());
    };
    let mut journal: Journal =
        serde_json::from_slice(&contents).map_err(|error| IndexError::InvalidJournal {
            path: path.clone(),
            message: error.to_string(),
        })?;
    if journal.version != 1 && journal.version != 2 {
        return Err(IndexError::InvalidJournal {
            path,
            message: "unsupported version".into(),
        });
    }
    let mut unique = BTreeSet::new();
    for change in &journal.changes {
        if change
            .relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
            || change
                .relative
                .file_name()
                .is_none_or(|name| name != "index.md")
            || change.path != root.join(&change.relative)
            || !unique.insert(&change.relative)
        {
            return Err(IndexError::InvalidJournal {
                path: path.clone(),
                message: "invalid index path".into(),
            });
        }
        let parent = change.path.parent().expect("index has parent");
        let resolved_parent = fs::canonicalize(parent).map_err(|error| io(parent, error))?;
        if resolved_parent != parent {
            return Err(IndexError::Conflict(parent.to_path_buf()));
        }
        let now = existing(&change.path)?;
        if now != change.before && now.as_deref() != Some(change.after.as_slice()) {
            return Err(IndexError::Conflict(change.path.clone()));
        }
        if change.before.is_some() && journal.version == 2 {
            let staged = change
                .staged
                .as_ref()
                .ok_or_else(|| IndexError::InvalidJournal {
                    path: path.clone(),
                    message:
                        "journal predates atomic exchange; inspect and remove it before retrying"
                            .into(),
                })?;
            if staged.parent() != Some(parent)
                || !staged
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(".okf-index-backup-"))
            {
                return Err(IndexError::InvalidJournal {
                    path: path.clone(),
                    message: "invalid staged index path".into(),
                });
            }
            let staged_contents = existing(staged)?;
            if now.as_deref() == Some(change.after.as_slice()) {
                if staged_contents != change.before {
                    return Err(IndexError::ConcurrentEdit {
                        path: change.path.clone(),
                        backup: staged.clone(),
                    });
                }
            } else if staged_contents.as_deref() != Some(change.after.as_slice()) {
                return Err(IndexError::Conflict(staged.clone()));
            }
        }
    }
    if journal.version == 1 {
        // Upgrade journals from the prior writer before publishing more files.
        // Already-applied preimages are retained as recovery files.
        for change in journal
            .changes
            .iter_mut()
            .filter(|change| change.before.is_some())
        {
            let directory = change.path.parent().expect("index has parent");
            let (staged, mut file) = backup_file(directory)?;
            let now = existing(&change.path)?;
            let permissions = fs::metadata(&change.path)
                .map_err(|error| io(&change.path, error))?
                .permissions();
            file.set_permissions(permissions)
                .map_err(|error| io(&staged, error))?;
            let contents = if now.as_deref() == Some(change.after.as_slice()) {
                change.before.as_deref().expect("filtered preimage")
            } else {
                change.after.as_slice()
            };
            file.write_all(contents)
                .map_err(|error| io(&staged, error))?;
            file.sync_all().map_err(|error| io(&staged, error))?;
            sync_directory(directory)?;
            change.staged = Some(staged);
        }
        journal.version = 2;
        let contents =
            serde_json::to_vec(&journal).map_err(|error| IndexError::InvalidJournal {
                path: path.clone(),
                message: error.to_string(),
            })?;
        let (temporary, mut file) = temporary_file(root)?;
        file.write_all(&contents)
            .map_err(|error| io(&temporary, error))?;
        file.sync_all().map_err(|error| io(&temporary, error))?;
        fs::rename(&temporary, &path).map_err(|error| io(&path, error))?;
        sync_directory(root)?;
        return recover_locked(root);
    }
    let mut recovered = Vec::new();
    for change in &journal.changes {
        if existing(&change.path)? != Some(change.after.clone()) {
            publish(change)?;
            recovered.push(change.relative.clone());
        }
    }
    fs::remove_file(&path).map_err(|error| io(&path, error))?;
    sync_directory(root)?;
    Ok(recovered)
}

/// Resume an interrupted index run before loading and planning a new graph.
pub fn recover_index(root: &Path) -> Result<Vec<PathBuf>, IndexError> {
    let root = fs::canonicalize(root).map_err(|error| io(root, error))?;
    let _lock = lock_bundle(&root)?;
    recover_locked(&root)
}

impl IndexPlan {
    pub fn changed_paths(&self) -> impl Iterator<Item = &Path> {
        self.changes.iter().map(|change| change.relative.as_path())
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// Serialize writers, recover an interrupted plan, and publish this plan.
    pub fn apply(self) -> Result<Vec<PathBuf>, IndexError> {
        Ok(self.apply_with_backups()?.changed_paths)
    }

    /// Publish and report retained preimages for every replaced index.
    pub fn apply_with_backups(mut self) -> Result<IndexReport, IndexError> {
        let _lock = lock_bundle(&self.root)?;
        recover_locked(&self.root)?;
        for change in &self.changes {
            if existing(&change.path)? != change.before {
                return Err(IndexError::Conflict(change.path.clone()));
            }
        }
        if self.changes.is_empty() {
            return Ok(IndexReport {
                changed_paths: Vec::new(),
                backups: Vec::new(),
            });
        }
        publish_journal(&self.root, &mut self.changes)?;
        let changed_paths = recover_locked(&self.root)?;
        let backups = self
            .changes
            .iter()
            .filter_map(|change| {
                change.staged.as_ref().map(|path| IndexBackup {
                    index: change.relative.clone(),
                    path: path.clone(),
                })
            })
            .collect();
        Ok(IndexReport {
            changed_paths,
            backups,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn fixture(root: &Path) -> IndexPlan {
        let root = fs::canonicalize(root).unwrap();
        fs::create_dir(root.join("tables")).unwrap();
        fs::write(root.join("index.md"), "authored").unwrap();
        IndexPlan {
            changes: vec![
                Change {
                    path: root.join("index.md"),
                    relative: "index.md".into(),
                    before: Some(b"authored".to_vec()),
                    after: b"authored\ngenerated".to_vec(),
                    staged: None,
                },
                Change {
                    path: root.join("tables/index.md"),
                    relative: "tables/index.md".into(),
                    before: None,
                    after: b"child".to_vec(),
                    staged: None,
                },
            ],
            root,
        }
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn report_lists_the_original_content_backup_for_replaced_indexes() {
        let temp = tempfile::tempdir().unwrap();
        let plan = fixture(temp.path());
        let report = plan.apply_with_backups().unwrap();
        assert_eq!(
            report.changed_paths,
            vec![PathBuf::from("index.md"), PathBuf::from("tables/index.md")]
        );
        assert_eq!(report.backups.len(), 1);
        assert_eq!(report.backups[0].index, PathBuf::from("index.md"));
        assert!(report.backups[0].path.is_absolute());
        assert_eq!(fs::read(&report.backups[0].path).unwrap(), b"authored");
    }

    #[test]
    fn empty_plan_reports_no_files_or_backups() {
        let temp = tempfile::tempdir().unwrap();
        let plan = IndexPlan {
            root: fs::canonicalize(temp.path()).unwrap(),
            changes: Vec::new(),
        };
        let report = plan.apply_with_backups().unwrap();
        assert!(report.changed_paths.is_empty());
        assert!(report.backups.is_empty());
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn concurrent_write_between_check_and_exchange_is_preserved() {
        let temp = tempfile::tempdir().unwrap();
        let mut plan = fixture(temp.path());
        publish_journal(&plan.root, &mut plan.changes).unwrap();
        let change = &plan.changes[0];
        let err = publish_with_hook(change, || {
            fs::write(&change.path, b"editor update").unwrap();
        })
        .unwrap_err();
        let IndexError::ConcurrentEdit { path, backup } = err else {
            panic!("unexpected error: {err}")
        };
        assert_eq!(path, change.path);
        assert_eq!(fs::read(&backup).unwrap(), b"editor update");
        assert_eq!(fs::read(&change.path).unwrap(), change.after);
        assert!(matches!(
            recover_index(&plan.root),
            Err(IndexError::ConcurrentEdit { .. })
        ));
        assert_eq!(fs::read(backup).unwrap(), b"editor update");
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn editor_open_before_exchange_can_finish_into_preserved_inode() {
        let temp = tempfile::tempdir().unwrap();
        let mut plan = fixture(temp.path());
        publish_journal(&plan.root, &mut plan.changes).unwrap();
        let change = &plan.changes[0];
        let mut editor = OpenOptions::new().append(true).open(&change.path).unwrap();
        publish(change).unwrap();
        editor.write_all(b" edited later").unwrap();
        assert_eq!(
            fs::read(change.staged.as_ref().unwrap()).unwrap(),
            b"authored edited later"
        );
        assert!(matches!(
            recover_index(&plan.root),
            Err(IndexError::ConcurrentEdit { .. })
        ));
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn legacy_journal_recovers_pending_and_already_published_entries() {
        let temp = tempfile::tempdir().unwrap();
        let plan = fixture(temp.path());
        fs::write(&plan.changes[0].path, &plan.changes[0].after).unwrap();
        let journal = Journal {
            version: 1,
            changes: plan.changes.clone(),
        };
        fs::write(
            plan.root.join(JOURNAL_NAME),
            serde_json::to_vec(&journal).unwrap(),
        )
        .unwrap();
        assert_eq!(
            recover_index(&plan.root).unwrap(),
            vec![PathBuf::from("tables/index.md")]
        );
        assert_eq!(
            fs::read(&plan.changes[0].path).unwrap(),
            plan.changes[0].after
        );
        assert_eq!(
            fs::read(&plan.changes[1].path).unwrap(),
            plan.changes[1].after
        );
        let backups: Vec<_> = fs::read_dir(&plan.root)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".okf-index-backup-")
            })
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(&backups[0]).unwrap(), b"authored");
    }

    #[test]
    fn child_interrupts_after_publication() {
        let Ok(root) = std::env::var("OKF_TEST_INTERRUPT_ROOT") else {
            return;
        };
        let mut plan = fixture(Path::new(&root));
        let _lock = lock_bundle(&plan.root).unwrap();
        publish_journal(&plan.root, &mut plan.changes).unwrap();
        publish(&plan.changes[0]).unwrap();
        std::process::exit(9);
    }

    #[test]
    fn recovery_after_process_death() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "index::tests::child_interrupts_after_publication",
            ])
            .env("OKF_TEST_INTERRUPT_ROOT", &root)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(9));
        assert_eq!(
            recover_index(&root).unwrap(),
            vec![PathBuf::from("tables/index.md")]
        );
        assert_eq!(
            fs::read(root.join("index.md")).unwrap(),
            b"authored\ngenerated"
        );
        assert_eq!(fs::read(root.join("tables/index.md")).unwrap(), b"child");
    }

    #[test]
    fn recovery_finishes_partially_published_plan() {
        let temp = tempfile::tempdir().unwrap();
        let mut plan = fixture(temp.path());
        publish_journal(&plan.root, &mut plan.changes).unwrap();
        publish(&plan.changes[0]).unwrap();
        assert_eq!(
            recover_index(&plan.root).unwrap(),
            vec![PathBuf::from("tables/index.md")]
        );
        assert_eq!(
            fs::read(plan.root.join("index.md")).unwrap(),
            b"authored\ngenerated"
        );
        assert_eq!(
            fs::read(plan.root.join("tables/index.md")).unwrap(),
            b"child"
        );
        assert!(!plan.root.join(JOURNAL_NAME).exists());
        assert!(recover_index(&plan.root).unwrap().is_empty());
    }

    #[test]
    fn recovery_detects_authored_edit_before_resuming() {
        let temp = tempfile::tempdir().unwrap();
        let mut plan = fixture(temp.path());
        publish_journal(&plan.root, &mut plan.changes).unwrap();
        publish(&plan.changes[0]).unwrap();
        fs::write(plan.root.join("index.md"), "human edited").unwrap();
        assert!(matches!(
            recover_index(&plan.root),
            Err(IndexError::Conflict(_))
        ));
        assert_eq!(
            fs::read(plan.root.join("index.md")).unwrap(),
            b"human edited"
        );
        assert!(!plan.root.join("tables/index.md").exists());
        assert!(plan.root.join(JOURNAL_NAME).exists());
    }

    #[test]
    fn child_holds_lock() {
        let Ok(root) = std::env::var("OKF_TEST_LOCK_ROOT") else {
            return;
        };
        let root = Path::new(&root);
        let _lock = lock_bundle(root).unwrap();
        fs::write(root.join("lock-ready"), "ready").unwrap();
        while !root.join("lock-release").exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn lock_serializes_separate_processes() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let exe = std::env::current_exe().unwrap();
        let mut child = Command::new(exe)
            .args(["--exact", "index::tests::child_holds_lock"])
            .env("OKF_TEST_LOCK_ROOT", &root)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !root.join("lock-ready").exists() {
            assert!(Instant::now() < deadline, "lock child did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.join(LOCK_NAME))
            .unwrap();
        assert!(matches!(lock.try_lock(), Err(TryLockError::WouldBlock)));
        fs::write(root.join("lock-release"), "release").unwrap();
        assert!(child.wait().unwrap().success());
        assert!(lock.try_lock().is_ok());
    }
}
