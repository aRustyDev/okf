//! Rebuildable Ladybug cache for graphs produced by the engine.

use std::collections::{BTreeMap, HashSet};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use okf_engine::graph::{Graph, ParseCache};
use okf_store::{
    GraphNode, GraphReference, GraphSnapshot, OpenError, SnapshotError, SnapshotStore,
};
use sha2::{Digest, Sha256};

/// Cache location and generation written for a selected graph scope.
#[derive(Debug)]
pub struct RefreshResult {
    pub directory: PathBuf,
    pub generation: String,
    pub changed: bool,
    pub parsed_documents: usize,
}

/// Serializes the source scan and generation publication for one graph view.
/// Acquire this before reading source files and retain it through `refresh`.
pub struct ScopeGuard {
    directory: PathBuf,
    _lock: File,
}

impl ScopeGuard {
    pub fn lock_in(scope_id: &str, cache_root: &Path) -> io::Result<Self> {
        if scope_id.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty graph cache scope",
            ));
        }
        let hash = Sha256::digest(scope_id.as_bytes());
        let directory = cache_root
            .join("okf")
            .join("graphs")
            .join(format!("{hash:x}"));
        std::fs::create_dir_all(&directory)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("scan.lock"))?;
        let started = Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if started.elapsed() < Duration::from_secs(5) => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "timed out acquiring graph scan lock",
                    ));
                }
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
        Ok(Self {
            directory,
            _lock: lock,
        })
    }

    /// Publish the graph and the fingerprint of its visible source inventory.
    /// Compute the fingerprint while holding this guard, and compare before and
    /// after scanning if the source may be edited concurrently.
    pub fn refresh(
        &self,
        graph: &Graph,
        content_digest: &str,
    ) -> Result<RefreshResult, Box<dyn std::error::Error>> {
        if content_digest.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty source digest").into());
        }
        let store = SnapshotStore::new(&self.directory);
        let expected = snapshot(graph, content_digest)?;
        match store.current() {
            Ok(current) if current.snapshot()? == expected => {
                return Ok(RefreshResult {
                    directory: self.directory.clone(),
                    generation: current.generation,
                    changed: false,
                    parsed_documents: 0,
                });
            }
            Ok(_) => {}
            Err(SnapshotError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {}
            Err(SnapshotError::Invalid(_)) | Err(SnapshotError::Open(OpenError::Database(_))) => {}
            Err(error) => return Err(error.into()),
        }
        let generation = store.publish(&expected)?;
        Ok(RefreshResult {
            directory: self.directory.clone(),
            generation,
            changed: true,
            parsed_documents: 0,
        })
    }
}

/// Load and cache one standalone bundle from a stable source inventory.
/// The per-scope lock is held from before the first inventory through publish.
pub fn load_standalone(
    bundle: &Path,
) -> Result<(Graph, RefreshResult), Box<dyn std::error::Error>> {
    load_standalone_in(bundle, &cache_root()?)
}

/// A stable point-in-time graph and the body text of its visible concepts.
/// Its scope lease remains held until this value is dropped, serializing the
/// scan and any derived search-index publication across OKF processes.
pub struct StandaloneView {
    pub graph: Graph,
    pub refresh: RefreshResult,
    pub bodies: BTreeMap<String, String>,
    root: PathBuf,
    digest: String,
    _guard: ScopeGuard,
}

impl StandaloneView {
    /// Check the source inventory before publishing derived search state.
    pub fn verify_source(&self) -> io::Result<()> {
        if inventory_digest(&self.root)? == self.digest {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "bundle changed during search indexing",
            ))
        }
    }
}

/// Capture source content and hold the scan lease for a derived search build.
pub fn load_standalone_view(bundle: &Path) -> Result<StandaloneView, Box<dyn std::error::Error>> {
    load_standalone_view_in(bundle, &cache_root()?, true)
}

fn load_standalone_in(
    bundle: &Path,
    cache_root: &Path,
) -> Result<(Graph, RefreshResult), Box<dyn std::error::Error>> {
    let view = load_standalone_view_in(bundle, cache_root, false)?;
    Ok((view.graph, view.refresh))
}

pub(crate) fn load_standalone_view_in(
    bundle: &Path,
    cache_root: &Path,
    capture_bodies: bool,
) -> Result<StandaloneView, Box<dyn std::error::Error>> {
    let root = bundle.canonicalize()?;
    if !root.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "bundle root is not a directory",
        )
        .into());
    }
    let mut identity = Sha256::new();
    identity.update(b"standalone-v1\0");
    identity.update(root.as_os_str().as_encoded_bytes());
    let scope = format!("standalone:{:x}", identity.finalize());
    let guard = ScopeGuard::lock_in(&scope, cache_root)?;
    let cache_path = guard.directory.join("parsed-v1.json");
    let mut parse_cache: ParseCache = match std::fs::read(&cache_path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => ParseCache::default(),
        Err(error) => return Err(error.into()),
    };
    for _ in 0..3 {
        let before = match inventory_digest(&root) {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let (graph, parsed) = match Graph::load_incremental(&root, &mut parse_cache) {
            Ok(result) => result,
            Err(okf_engine::graph::GraphError::Io { source, .. })
                if source.kind() == io::ErrorKind::NotFound =>
            {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let mut bodies = BTreeMap::new();
        if capture_bodies {
            for node in graph.nodes.iter().filter(|node| node.kind == "concept") {
                let raw = match std::fs::read_to_string(root.join(&node.path)) {
                    Ok(raw) => raw,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        bodies.clear();
                        break;
                    }
                    Err(error) => return Err(error.into()),
                };
                if !parse_cache.content_matches(&node.path, &raw) {
                    bodies.clear();
                    break;
                }
                let start = parse_cache.body_start(&node.path).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "missing parsed document")
                })?;
                let body = raw.get(start..).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid cached body offset")
                })?;
                bodies.insert(node.path.clone(), body.to_owned());
            }
            if bodies.len()
                != graph
                    .nodes
                    .iter()
                    .filter(|node| node.kind == "concept")
                    .count()
            {
                continue;
            }
        }
        let after = match inventory_digest(&root) {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if before == after && parse_cache.scanned_digest() == Some(after.as_str()) {
            let mut result = guard.refresh(&graph, &after)?;
            let mut output = tempfile::NamedTempFile::new_in(&guard.directory)?;
            serde_json::to_writer(&mut output, &parse_cache)?;
            output.flush()?;
            output.as_file().sync_all()?;
            output.persist(&cache_path).map_err(|error| error.error)?;
            #[cfg(unix)]
            File::open(&guard.directory)?.sync_all()?;
            result.parsed_documents = parsed;
            return Ok(StandaloneView {
                graph,
                refresh: result,
                bodies,
                root,
                digest: after,
                _guard: guard,
            });
        }
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "bundle changed during all three scan attempts",
    )
    .into())
}

fn inventory_digest(root: &Path) -> io::Result<String> {
    let mut pending = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                files.push((
                    root.to_owned(),
                    path.strip_prefix(root)
                        .expect("inventory is rooted")
                        .to_owned(),
                ));
            }
        }
    }
    digest_files(&files)
}

/// Hash a caller-selected inventory of `(mount root, relative path)` files.
/// The caller chooses only files visible in this view. Paths with symlinks,
/// traversal components, or files outside the named mount are rejected.
pub fn digest_files(files: &[(PathBuf, PathBuf)]) -> io::Result<String> {
    digest_files_from(files, None)
}

fn digest_files_from(
    files: &[(PathBuf, PathBuf)],
    secure: Option<&okf_engine::safe_fs::SecureRoot>,
) -> io::Result<String> {
    let mut files = files.to_vec();
    files.sort();
    let mut digest = Sha256::new();
    for (root, relative) in files {
        if relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid relative inventory path",
            ));
        }
        let root = if secure.is_some() {
            root
        } else {
            root.canonicalize()?
        };
        let mut path = root.clone();
        if secure.is_none() {
            for part in relative.components() {
                path.push(part);
                if std::fs::symlink_metadata(&path)?.file_type().is_symlink() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "symlink in inventory",
                    ));
                }
            }
        }
        for name in [root.to_string_lossy(), relative.to_string_lossy()] {
            digest.update((name.len() as u64).to_le_bytes());
            digest.update(name.as_bytes());
        }
        let mut file = if let Some(root) = secure {
            root.open_file(&relative)?
        } else {
            File::open(path)?
        };
        let mut bytes = [0; 64 * 1024];
        let mut contents = Sha256::new();
        loop {
            let size = file.read(&mut bytes)?;
            if size == 0 {
                break;
            }
            contents.update(&bytes[..size]);
        }
        digest.update(contents.finalize());
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn cache_root() -> io::Result<PathBuf> {
    if let Some(path) = std::env::var_os("XDG_CACHE_HOME").filter(|path| !path.is_empty()) {
        let path = PathBuf::from(path);
        if path.is_absolute() {
            return Ok(path);
        }
    }
    let home = std::env::var_os("HOME")
        .filter(|path| !path.is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
    Ok(PathBuf::from(home).join(".cache"))
}

fn snapshot(
    graph: &Graph,
    content_digest: &str,
) -> Result<GraphSnapshot, Box<dyn std::error::Error>> {
    let existing: HashSet<&str> = graph.nodes.iter().map(|node| node.path.as_str()).collect();
    let mut nodes = Vec::with_capacity(graph.nodes.len() + 1);
    nodes.push(GraphNode {
        key: "meta".into(),
        kind: "graph_metadata".into(),
        payload: serde_json::to_string(&serde_json::json!({
            "schema": "okf.graph-cache.v1",
            "content_digest": content_digest,
            "root": graph.root,
            "findings": graph.findings,
            "metrics": graph.metrics,
        }))?,
    });
    for node in &graph.nodes {
        nodes.push(GraphNode {
            key: format!("node:{}", node.path),
            kind: node.kind.clone(),
            payload: serde_json::to_string(node)?,
        });
    }
    nodes.sort_by(|left, right| left.key.cmp(&right.key));
    let mut references = Vec::with_capacity(graph.references.len());
    let mut occurrences = BTreeMap::new();
    for reference in &graph.references {
        let identity = (
            reference.source.as_str(),
            reference.kind.as_str(),
            reference.span.byte_start,
            reference.span.byte_end,
            reference.raw.as_str(),
        );
        let ordinal = occurrences.entry(identity).or_insert(0usize);
        let key = serde_json::to_string(&(identity, *ordinal))?;
        *ordinal += 1;
        references.push(GraphReference {
            key,
            source: format!("node:{}", reference.source),
            target: reference
                .target
                .as_deref()
                .filter(|target| existing.contains(target))
                .map(|target| format!("node:{target}")),
            kind: reference.kind.clone(),
            raw: reference.raw.clone(),
            line: i64::try_from(reference.span.start_line)?,
            payload: serde_json::to_string(reference)?,
        });
    }
    Ok(GraphSnapshot { nodes, references })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_loader_rebuilds_on_body_addition_and_deletion() {
        let bundle = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        std::fs::write(bundle.path().join("a.md"), "---\ntype: Table\n---\nA\n").unwrap();
        std::fs::write(bundle.path().join(".hidden"), "ignored").unwrap();
        std::fs::create_dir(bundle.path().join("références")).unwrap();
        std::fs::write(
            bundle.path().join("références").join("plan.sql"),
            "select 1",
        )
        .unwrap();
        let (graph, first) = load_standalone_in(bundle.path(), cache.path()).unwrap();
        assert_eq!(graph.metrics.concepts, 1);
        assert!(first.changed);
        assert_eq!(first.parsed_documents, 1);
        let (_, again) = load_standalone_in(bundle.path(), cache.path()).unwrap();
        assert!(!again.changed);
        assert_eq!(again.parsed_documents, 0);
        assert_eq!(first.generation, again.generation);
        std::fs::write(
            bundle.path().join("a.md"),
            "---\ntype: Table\n---\nChanged body\n",
        )
        .unwrap();
        let (_, body_edit) = load_standalone_in(bundle.path(), cache.path()).unwrap();
        assert!(body_edit.changed);
        assert_eq!(body_edit.parsed_documents, 1);
        std::fs::write(bundle.path().join("b.md"), "---\ntype: Table\n---\nB\n").unwrap();
        let (graph, added) = load_standalone_in(bundle.path(), cache.path()).unwrap();
        assert!(added.changed);
        assert_eq!(added.parsed_documents, 1);
        assert_eq!(graph.metrics.concepts, 2);
        std::fs::rename(bundle.path().join("b.md"), bundle.path().join("c.md")).unwrap();
        let (graph, renamed) = load_standalone_in(bundle.path(), cache.path()).unwrap();
        assert_eq!(renamed.parsed_documents, 1);
        assert!(graph.nodes.iter().any(|node| node.path == "c.md"));
        assert!(!graph.nodes.iter().any(|node| node.path == "b.md"));
        std::fs::remove_file(bundle.path().join("c.md")).unwrap();
        let (graph, deleted) = load_standalone_in(bundle.path(), cache.path()).unwrap();
        assert!(deleted.changed);
        assert_eq!(deleted.parsed_documents, 0);
        assert_eq!(graph.metrics.concepts, 1);
        std::fs::write(bundle.path().join(".hidden"), "still ignored").unwrap();
        let (_, hidden_edit) = load_standalone_in(bundle.path(), cache.path()).unwrap();
        assert!(!hidden_edit.changed);
        let cached = SnapshotStore::new(deleted.directory)
            .current()
            .unwrap()
            .snapshot()
            .unwrap();
        assert!(cached.nodes.iter().any(|node| node.key == "node:a.md"));
        assert!(!cached
            .nodes
            .iter()
            .any(|node| node.key == "node:b.md" || node.key == "node:c.md"));
    }

    #[test]
    fn captured_view_detects_concurrent_source_edits_and_ignores_corrupt_cache() {
        let bundle = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        std::fs::write(bundle.path().join("a.md"), "---\ntype: Table\n---\nBody\n").unwrap();
        let view = load_standalone_view_in(bundle.path(), cache.path(), true).unwrap();
        assert_eq!(view.bodies["a.md"], "Body\n");
        assert!(view.verify_source().is_ok());
        let cache_path = view.refresh.directory.join("parsed-v1.json");
        std::fs::write(
            bundle.path().join("a.md"),
            "---\ntype: Table\n---\nUpdated\n",
        )
        .unwrap();
        assert_eq!(
            view.verify_source().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(view);
        std::fs::write(cache_path, "invalid JSON").unwrap();
        let view = load_standalone_view_in(bundle.path(), cache.path(), true).unwrap();
        assert_eq!(view.bodies["a.md"], "Updated\n");
        assert_eq!(view.refresh.parsed_documents, 1);
        let cache_path = view.refresh.directory.join("parsed-v1.json");
        drop(view);
        let mut corrupted: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&cache_path).unwrap()).unwrap();
        corrupted["entries"]["a.md"]["document"]["body_start"] = serde_json::json!(0);
        std::fs::write(&cache_path, serde_json::to_vec(&corrupted).unwrap()).unwrap();
        let view = load_standalone_view_in(bundle.path(), cache.path(), true).unwrap();
        assert_eq!(view.bodies["a.md"], "Updated\n");
        assert_eq!(view.refresh.parsed_documents, 1);
    }

    #[test]
    fn repeated_alias_occurrences_receive_distinct_stable_keys() {
        let bundle = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        std::fs::write(bundle.path().join("a.md"), "---\ntype: Table\nx-demo-sources: &s\n  - resource: /b.md\n  - resource: /b.md\nsources: *s\n---\n").unwrap();
        std::fs::write(bundle.path().join("b.md"), "---\ntype: Table\n---\n").unwrap();
        let (graph, result) = load_standalone_in(bundle.path(), cache.path()).unwrap();
        assert_eq!(graph.references.len(), 2);
        assert_eq!(graph.references[0].span, graph.references[1].span);
        let saved = SnapshotStore::new(result.directory)
            .current()
            .unwrap()
            .snapshot()
            .unwrap();
        assert_eq!(saved.references.len(), 2);
        assert_ne!(saved.references[0].key, saved.references[1].key);
    }

    #[test]
    fn stores_positioned_edges_and_refreshes_only_when_graph_changes() {
        let bundle = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        std::fs::write(
            bundle.path().join("a.md"),
            "---\ntype: Table\n---\n\n[b](b.md)\n[missing](missing.md)\n",
        )
        .unwrap();
        std::fs::write(bundle.path().join("b.md"), "---\ntype: Table\n---\n").unwrap();
        let graph = Graph::load(bundle.path()).unwrap();
        let guard = ScopeGuard::lock_in("bundle:a", cache.path()).unwrap();
        let files = vec![
            (bundle.path().to_owned(), PathBuf::from("a.md")),
            (bundle.path().to_owned(), PathBuf::from("b.md")),
        ];
        let digest = digest_files(&files).unwrap();
        let first = guard.refresh(&graph, &digest).unwrap();
        assert!(first.changed);
        let stored = SnapshotStore::new(&first.directory)
            .current()
            .unwrap()
            .snapshot()
            .unwrap();
        assert_eq!(stored.references.len(), 2);
        assert_eq!(stored.references[0].source, "node:a.md");
        assert_eq!(stored.references[0].target.as_deref(), Some("node:b.md"));
        assert_eq!(stored.references[0].line, 5);
        assert_eq!(stored.references[1].target, None);
        let again = guard.refresh(&graph, &digest).unwrap();
        assert!(!again.changed);
        assert_eq!(again.generation, first.generation);
        std::fs::write(bundle.path().join("b.md"), "---\ntype: View\n---\n").unwrap();
        let updated = guard
            .refresh(
                &Graph::load(bundle.path()).unwrap(),
                &digest_files(&files).unwrap(),
            )
            .unwrap();
        assert!(updated.changed);
        assert_ne!(updated.generation, first.generation);
        let body_before = digest_files(&files).unwrap();
        std::fs::write(
            bundle.path().join("b.md"),
            "---\ntype: View\n---\nA body-only edit.\n",
        )
        .unwrap();
        let body_after = digest_files(&files).unwrap();
        assert_ne!(body_before, body_after);
        let body_update = guard
            .refresh(&Graph::load(bundle.path()).unwrap(), &body_after)
            .unwrap();
        assert!(body_update.changed);
        assert_ne!(body_update.generation, updated.generation);
        let contender = OpenOptions::new()
            .read(true)
            .write(true)
            .open(guard.directory.join("scan.lock"))
            .unwrap();
        assert!(matches!(
            contender.try_lock(),
            Err(TryLockError::WouldBlock)
        ));
        assert_ne!(
            ScopeGuard::lock_in("bundle:b", cache.path())
                .unwrap()
                .refresh(&graph, &digest)
                .unwrap()
                .directory,
            first.directory
        );
    }
}

/// Common interface for a selected source view. Holding the view also holds the
/// scan lease through publication of derived full-text and vector indexes.
pub trait SearchView {
    fn graph(&self) -> &Graph;
    fn bodies(&self) -> &BTreeMap<String, String>;
    fn refresh(&self) -> &RefreshResult;
    fn verify_source(&self) -> io::Result<()>;
}

impl SearchView for StandaloneView {
    fn graph(&self) -> &Graph {
        &self.graph
    }
    fn bodies(&self) -> &BTreeMap<String, String> {
        &self.bodies
    }
    fn refresh(&self) -> &RefreshResult {
        &self.refresh
    }
    fn verify_source(&self) -> io::Result<()> {
        StandaloneView::verify_source(self)
    }
}

/// A visibility-scoped OpenLore snapshot. Raw documents are captured during the
/// same scan as the graph; consumers never reopen a path through an alias.
pub struct LoreView {
    pub graph: Graph,
    pub refresh: RefreshResult,
    pub bodies: BTreeMap<String, String>,
    pub documents: BTreeMap<String, String>,
    pub lore: okf_engine::lore::Lore,
    pub roots: Vec<String>,
    manifest: PathBuf,
    manifest_digest: String,
    inventories: BTreeMap<String, String>,
    _guard: ScopeGuard,
}

/// Checks that a served snapshot's selected manifest and visible inventory have
/// not changed, without retaining the graph-index writer lock.
pub struct LoreVerifier {
    manifest: PathBuf,
    manifest_digest: String,
    inventories: BTreeMap<String, String>,
    lore: okf_engine::lore::Lore,
    roots: Vec<String>,
}

impl LoreVerifier {
    pub fn verify(&self) -> io::Result<()> {
        let manifest_digest = format!("{:x}", Sha256::digest(std::fs::read(&self.manifest)?));
        if manifest_digest != self.manifest_digest
            || lore_inventories(&self.lore, &self.roots)? != self.inventories
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "OpenLore source changed during serving",
            ));
        }
        Ok(())
    }
}

impl LoreView {
    pub fn into_served_snapshot(self) -> (Graph, BTreeMap<String, String>, LoreVerifier) {
        let Self {
            graph,
            documents,
            manifest,
            manifest_digest,
            inventories,
            lore,
            roots,
            ..
        } = self;
        (
            graph,
            documents,
            LoreVerifier {
                manifest,
                manifest_digest,
                inventories,
                lore,
                roots,
            },
        )
    }
    /// Resolve aliases without widening the selected visibility scope.
    pub fn canonical_target(&self, target: &str) -> io::Result<String> {
        let display = target.strip_prefix("lore:").unwrap_or(target);
        if !display.starts_with('/')
            || display.starts_with("//")
            || display.contains('\\')
            || display.split('/').any(|part| part == "." || part == "..")
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid OpenLore target",
            ));
        }
        let canonical = self.lore.canonical_display(display);
        if !self
            .lore
            .owner_root(&canonical)
            .is_some_and(|root| self.roots.iter().any(|selected| selected == root))
        {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "OpenLore target unavailable",
            ));
        }
        let path = format!("lore:{canonical}");
        if !self.documents.contains_key(&path) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "OpenLore target unavailable",
            ));
        }
        Ok(path)
    }

    pub fn verify_source(&self) -> io::Result<()> {
        let manifest_digest = format!("{:x}", Sha256::digest(std::fs::read(&self.manifest)?));
        if manifest_digest != self.manifest_digest
            || lore_inventories(&self.lore, &self.roots)? != self.inventories
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "OpenLore source changed during indexing",
            ));
        }
        Ok(())
    }
}

impl SearchView for LoreView {
    fn graph(&self) -> &Graph {
        &self.graph
    }
    fn bodies(&self) -> &BTreeMap<String, String> {
        &self.bodies
    }
    fn refresh(&self) -> &RefreshResult {
        &self.refresh
    }
    fn verify_source(&self) -> io::Result<()> {
        LoreView::verify_source(self)
    }
}

fn lore_inventories(
    lore: &okf_engine::lore::Lore,
    roots: &[String],
) -> io::Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    for root in roots {
        let mount = lore.resolve(root).map_err(io::Error::other)?;
        let secure = lore.secure_root(mount)?;
        let files = lore
            .files(mount)
            .map_err(io::Error::other)?
            .into_iter()
            .map(|path| (mount.source.clone(), path))
            .collect::<Vec<_>>();
        result.insert(root.clone(), digest_files_from(&files, secure.as_ref())?);
    }
    Ok(result)
}

pub fn load_lore_view(
    manifest: &Path,
    source_root: Option<&Path>,
    visible: Option<std::collections::BTreeSet<String>>,
    selectors: &[&str],
    git_stores: &BTreeMap<String, PathBuf>,
) -> Result<LoreView, Box<dyn std::error::Error>> {
    load_lore_view_in(
        manifest,
        source_root,
        visible,
        selectors,
        git_stores,
        &cache_root()?,
    )
}

pub(crate) fn load_lore_view_in(
    manifest: &Path,
    source_root: Option<&Path>,
    visible: Option<std::collections::BTreeSet<String>>,
    selectors: &[&str],
    git_stores: &BTreeMap<String, PathBuf>,
    cache_root: &Path,
) -> Result<LoreView, Box<dyn std::error::Error>> {
    let manifest = manifest.canonicalize()?;
    let manifest_bytes = std::fs::read(&manifest)?;
    let manifest_digest = format!("{:x}", Sha256::digest(&manifest_bytes));
    let lore =
        okf_engine::lore::Lore::load_with_git_stores(&manifest, source_root, visible, git_stores)?;
    if selectors.is_empty() && !lore.diagnostics.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "unavailable projected docset {}",
                lore.diagnostics[0].display
            ),
        )
        .into());
    }
    if std::fs::read(&manifest)? != manifest_bytes {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "OpenLore manifest changed while loading",
        )
        .into());
    }
    let mut roots = if selectors.is_empty() {
        lore.visible_mounts()
            .map(|m| m.display.clone())
            .collect::<Vec<_>>()
    } else {
        selectors
            .iter()
            .map(|selector| lore.resolve(selector).map(|m| m.display.clone()))
            .collect::<Result<Vec<_>, _>>()?
    };
    roots.sort();
    roots.dedup();
    let mut identity = Sha256::new();
    identity.update(b"lore-view-v1\0");
    identity.update(manifest.as_os_str().as_encoded_bytes());
    identity.update(&manifest_bytes);
    for root in &roots {
        let mount = lore.resolve(root)?;
        identity.update((root.len() as u64).to_le_bytes());
        identity.update(root.as_bytes());
        identity.update(mount.source.as_os_str().as_encoded_bytes());
    }
    let guard = ScopeGuard::lock_in(&format!("lore:{:x}", identity.finalize()), cache_root)?;
    let cache_path = guard.directory.join("parsed-lore-v1.json");
    let mut caches: BTreeMap<String, ParseCache> = match std::fs::read(&cache_path) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
        Err(error) => return Err(error.into()),
    };
    let refs = roots.iter().map(String::as_str).collect::<Vec<_>>();
    // An empty selection must remain empty, rather than allowing Graph's empty
    // selector convention to include mounts which may become visible later.
    for _ in 0..3 {
        if format!("{:x}", Sha256::digest(std::fs::read(&manifest)?)) != manifest_digest {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "OpenLore manifest changed while scanning",
            )
            .into());
        }
        let before = lore_inventories(&lore, &roots)?;
        let (graph, parsed) = Graph::load_lore_incremental(&lore, &refs, &mut caches)?;
        let mut bodies = BTreeMap::new();
        let mut documents = BTreeMap::new();
        let mut coherent = true;
        for root in &roots {
            let mount = lore.resolve(root)?;
            let secure = lore.secure_root(mount)?;
            for relative in lore.files(mount)? {
                if relative
                    .extension()
                    .and_then(|extension| extension.to_str())
                    != Some("md")
                {
                    continue;
                }
                let path = format!(
                    "lore:{}/{}",
                    root.trim_end_matches('/'),
                    relative.to_string_lossy().replace('\\', "/")
                );
                if !graph.nodes.iter().any(|node| node.path == path) {
                    continue;
                }
                let raw = if let Some(root) = secure.as_ref() {
                    let mut raw = String::new();
                    root.open_file(&relative)?.read_to_string(&mut raw)?;
                    raw
                } else {
                    std::fs::read_to_string(mount.source.join(&relative))?
                };
                let key = relative.to_string_lossy().replace('\\', "/");
                let cache = &caches[root];
                if !cache.content_matches(&key, &raw) {
                    coherent = false;
                    break;
                }
                if graph
                    .nodes
                    .iter()
                    .any(|node| node.path == path && node.kind == "concept")
                {
                    let start = cache
                        .body_start(&key)
                        .ok_or_else(|| io::Error::other("missing parsed document"))?;
                    bodies.insert(
                        path.clone(),
                        raw.get(start..)
                            .ok_or_else(|| io::Error::other("invalid body offset"))?
                            .to_owned(),
                    );
                }
                documents.insert(path, raw);
            }
        }
        let after = lore_inventories(&lore, &roots)?;
        if coherent
            && before == after
            && format!("{:x}", Sha256::digest(std::fs::read(&manifest)?)) == manifest_digest
            && roots.iter().all(|root| {
                caches.get(root).and_then(ParseCache::scanned_digest)
                    == after.get(root).map(String::as_str)
            })
        {
            let mut digest = Sha256::new();
            digest.update(manifest_digest.as_bytes());
            for (root, value) in &after {
                digest.update((root.len() as u64).to_le_bytes());
                digest.update(root.as_bytes());
                digest.update(value.as_bytes());
            }
            let mut refresh = guard.refresh(&graph, &format!("{:x}", digest.finalize()))?;
            let mut output = tempfile::NamedTempFile::new_in(&guard.directory)?;
            serde_json::to_writer(&mut output, &caches)?;
            output.flush()?;
            output.as_file().sync_all()?;
            output.persist(&cache_path).map_err(|error| error.error)?;
            #[cfg(unix)]
            File::open(&guard.directory)?.sync_all()?;
            refresh.parsed_documents = parsed;
            return Ok(LoreView {
                graph,
                refresh,
                bodies,
                documents,
                lore,
                roots,
                manifest,
                manifest_digest,
                inventories: after,
                _guard: guard,
            });
        }
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "OpenLore source changed during all three scan attempts",
    )
    .into())
}

#[cfg(test)]
mod lore_view_tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn scoped_lore_views_capture_only_visible_documents_and_incrementally_refresh() {
        let source = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let root = source.path();
        std::fs::create_dir_all(root.join("handbook/private")).unwrap();
        std::fs::create_dir_all(root.join("secret")).unwrap();
        std::fs::write(
            root.join("handbook/main.md"),
            "---\ntype: Table\n---\nPublic body\n",
        )
        .unwrap();
        std::fs::write(
            root.join("handbook/private/leak.md"),
            "---\ntype: Hidden\n---\nLeak\n",
        )
        .unwrap();
        std::fs::write(
            root.join("secret/secret.md"),
            "---\ntype: Hidden\n---\nSecret\n",
        )
        .unwrap();
        std::fs::write(root.join("handbook/data.bin"), [0xff, 0]).unwrap();
        let manifest = root.join("lore.json");
        std::fs::write(
            &manifest,
            serde_json::json!({"docsets": {
                "docs": {"paths": [{"handbook": "/docs"}], "aliases": ["/manual"]},
                "private": {"paths": [{"secret": "/docs/private"}]}
            }})
            .to_string(),
        )
        .unwrap();
        let visible = Some(BTreeSet::from(["docs".to_owned()]));
        let open = || {
            load_lore_view_in(
                &manifest,
                None,
                visible.clone(),
                &["/manual"],
                &BTreeMap::new(),
                cache.path(),
            )
            .unwrap()
        };
        let first = open();
        assert_eq!(first.graph.metrics.concepts, 1);
        assert_eq!(first.bodies["lore:/docs/main.md"], "Public body\n");
        assert_eq!(
            first.canonical_target("lore:/manual/main.md").unwrap(),
            "lore:/docs/main.md"
        );
        assert!(first.canonical_target("/docs/private/secret.md").is_err());
        assert!(first.canonical_target("/docs/private/leak.md").is_err());
        assert_eq!(first.refresh.parsed_documents, 1);
        let scope = first.refresh.directory.clone();
        drop(first);
        let again = open();
        assert!(!again.refresh.changed);
        assert_eq!(again.refresh.parsed_documents, 0);
        std::fs::write(root.join("secret/secret.md"), "changed secret").unwrap();
        assert!(again.verify_source().is_ok());
        std::fs::write(
            root.join("handbook/main.md"),
            "---\ntype: Table\n---\nEdited\n",
        )
        .unwrap();
        assert_eq!(
            again.verify_source().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(again);
        let edited = open();
        assert_eq!(edited.refresh.directory, scope);
        assert_eq!(edited.refresh.parsed_documents, 1);
        assert_eq!(edited.bodies["lore:/docs/main.md"], "Edited\n");
        drop(edited);
        let all =
            load_lore_view_in(&manifest, None, None, &[], &BTreeMap::new(), cache.path()).unwrap();
        assert_ne!(all.refresh.directory, scope);
        assert_eq!(
            all.documents["lore:/docs/private/secret.md"],
            "changed secret"
        );
    }
}
