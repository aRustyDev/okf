//! An in-memory, location-aware graph over a standalone OKF bundle.
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use okf_format::{Document, Span, parse_document};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::{Uuid, Version};

use crate::lore::{Lore, LoreError};

#[derive(Debug, Error)]
pub enum GraphError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("bundle root is not a directory: {0}")]
    InvalidRoot(PathBuf),
    #[error("invalid in-memory snapshot path: {0}")]
    InvalidMemoryPath(String),
    #[error(transparent)]
    Lore(#[from] LoreError),
}

#[derive(Debug, Clone, Serialize)]
pub struct Node {
    pub path: String,
    pub kind: String,
    pub concept_id: Option<String>,
    pub title: Option<String>,
    #[serde(rename = "type")]
    pub concept_type: Option<String>,
    pub metadata: Option<Value>,
    pub uuid: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub rule_id: String,
    pub severity: String,
    pub message: String,
    pub path: String,
    pub span: Option<Span>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Reference {
    pub source: String,
    pub target: Option<String>,
    pub kind: String,
    pub raw: String,
    pub resolution: String,
    pub span: Span,
    pub location: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Metrics {
    pub concepts: usize,
    pub asset_files: usize,
    pub referenced_artifacts: usize,
    pub concept_pairs: usize,
    pub density: f64,
    pub isolated: usize,
    pub no_inbound: usize,
    pub unresolved: usize,
    pub occurrences_by_kind: BTreeMap<String, usize>,
    pub edges_by_kind: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Audit {
    pub entry: String,
    pub concept_count: usize,
    pub one_hop_count: usize,
    pub one_hop_coverage: f64,
    pub max_distance: Option<usize>,
    pub distances: BTreeMap<String, Option<usize>>,
    pub beyond_two: Vec<String>,
    pub unreachable: Vec<String>,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Graph {
    pub root: PathBuf,
    pub nodes: Vec<Node>,
    pub references: Vec<Reference>,
    pub findings: Vec<Finding>,
    pub metrics: Metrics,
}

/// Versioned, rebuildable parser cache. Every entry is validated against the
/// current file's digest before use; resolution is performed again each scan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParseCache {
    version: u32,
    entries: BTreeMap<String, CachedDocument>,
    #[serde(skip)]
    scanned_digest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedDocument {
    digest: String,
    document: Document,
    checksum: String,
}

fn document_checksum(document: &Document) -> String {
    let bytes = serde_json::to_vec(document).expect("document serialization cannot fail");
    format!("{:x}", Sha256::digest(bytes))
}

impl Default for ParseCache {
    fn default() -> Self {
        Self {
            version: 1,
            entries: BTreeMap::new(),
            scanned_digest: None,
        }
    }
}

impl ParseCache {
    /// Byte offset of the body for a successfully parsed current document.
    pub fn body_start(&self, path: &str) -> Option<usize> {
        self.entries
            .get(path)
            .map(|entry| entry.document.body_start)
    }

    pub fn content_matches(&self, path: &str, content: &str) -> bool {
        self.entries.get(path).is_some_and(|entry| {
            entry.digest == format!("{:x}", Sha256::digest(content.as_bytes()))
        })
    }

    pub fn scanned_digest(&self) -> Option<&str> {
        self.scanned_digest.as_deref()
    }
}

fn read_dir(root: &Path) -> Result<Vec<PathBuf>, GraphError> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let entries = fs::read_dir(&directory).map_err(|source| GraphError::Io {
            path: directory.clone(),
            source,
        })?;
        for item in entries {
            let item = item.map_err(|source| GraphError::Io {
                path: directory.clone(),
                source,
            })?;
            if item.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = item.path();
            let kind = item.file_type().map_err(|source| GraphError::Io {
                path: path.clone(),
                source,
            })?;
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                files.push(path.strip_prefix(root).unwrap().to_path_buf());
            }
        }
    }
    files.sort();
    Ok(files)
}

fn name(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
fn field<'a>(doc: &'a Document, key: &str) -> Option<&'a Value> {
    doc.frontmatter.as_ref()?.get(key).map(|x| &x.value)
}
fn string<'a>(doc: &'a Document, key: &str) -> Option<&'a str> {
    field(doc, key)?
        .as_str()
        .filter(|value| !value.trim().is_empty())
}
fn is_reserved(path: &str) -> bool {
    matches!(path.rsplit('/').next(), Some("index.md" | "log.md"))
}
fn finding(
    path: &str,
    id: &str,
    severity: &str,
    message: impl Into<String>,
    span: Option<Span>,
) -> Finding {
    Finding {
        path: path.into(),
        rule_id: id.into(),
        severity: severity.into(),
        message: message.into(),
        span,
    }
}

fn decode_path(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            let value = u8::from_str_radix(hex, 16).ok()?;
            if value == b'/' || value == b'\\' || value == 0 {
                return None;
            }
            out.push(value);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn normalize(base: &Path, raw: &str) -> Option<String> {
    let mut path = if raw.starts_with('/') {
        PathBuf::new()
    } else {
        base.to_path_buf()
    };
    let decoded = decode_path(raw.trim_start_matches('/'))?;
    for component in Path::new(&decoded).components() {
        match component {
            Component::Normal(value) => path.push(value),
            Component::CurDir => {}
            Component::ParentDir => {
                if !path.pop() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(name(&path))
}

fn has_scheme(raw: &str) -> bool {
    raw.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme.chars().next().unwrap().is_ascii_alphabetic()
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    })
}

fn resolve(
    source: &str,
    kind: &str,
    raw: &str,
    files: &BTreeSet<String>,
    dirs: &BTreeSet<String>,
    legacy: bool,
) -> (Option<String>, &'static str) {
    if raw.starts_with('#') {
        return (None, "fragment");
    }
    if has_scheme(raw) || raw.starts_with("//") {
        return (None, "external");
    }
    let path = raw.split(['?', '#']).next().unwrap_or("");
    if path.is_empty() {
        return (None, "fragment");
    }
    if kind == "source" && path.contains(' ') {
        return (None, "scope");
    }
    let source_dir = Path::new(source).parent().unwrap_or(Path::new(""));
    let Some(candidate) = normalize(source_dir, path) else {
        return (None, "external");
    };
    if files.contains(&candidate) {
        return (
            Some(candidate.clone()),
            if candidate == source {
                "self"
            } else {
                "resolved"
            },
        );
    }
    if dirs.contains(&candidate) {
        return (Some(candidate), "directory");
    }
    if legacy
        && kind != "body"
        && !path.starts_with('/')
        && let Some(root_candidate) = normalize(Path::new(""), path)
        && files.contains(&root_candidate)
    {
        return (Some(root_candidate), "legacy_root");
    }
    (None, "unresolved")
}

fn uuid_for(doc: &Document) -> Option<Uuid> {
    let legacy = string(doc, "id");
    let extension = string(doc, "x-okf-id");
    if legacy.is_some() && extension.is_some() && legacy != extension {
        return None;
    }
    let raw = extension.or(legacy)?;
    let uuid = Uuid::parse_str(raw).ok()?;
    (uuid.get_version() == Some(Version::Random)
        && uuid.hyphenated().to_string() == raw.to_ascii_lowercase())
    .then_some(uuid)
}

impl Graph {
    /// Parse a store snapshot without materializing content or cache on disk.
    /// Hidden entries are ignored, matching standalone bundle traversal.
    pub fn load_memory(files: &BTreeMap<String, Vec<u8>>) -> Result<Self, GraphError> {
        let mut paths = Vec::with_capacity(files.len());
        for key in files.keys() {
            let path = Path::new(key);
            if key.is_empty()
                || key.contains('\\')
                || path
                    .components()
                    .any(|p| !matches!(p, Component::Normal(_)))
            {
                return Err(GraphError::InvalidMemoryPath(key.clone()));
            }
            if path
                .components()
                .any(|p| p.as_os_str().to_string_lossy().starts_with('.'))
            {
                continue;
            }
            paths.push(path.to_path_buf());
        }
        let mut cache = ParseCache::default();
        Self::load_paths_cached(
            PathBuf::from("openlore:"),
            paths,
            &mut cache,
            false,
            None,
            Some(files),
        )
        .map(|(graph, _)| graph)
    }

    /// Parse a caller-authorized, single-root snapshot without writing its bytes.
    /// The caller is responsible for authenticating and revalidating visibility.
    pub fn load_projected_memory(
        root: &str,
        files: &BTreeMap<String, Vec<u8>>,
    ) -> Result<Self, GraphError> {
        if !root.starts_with('/')
            || root.starts_with("//")
            || root == "/"
            || root.ends_with('/')
            || root
                .split('/')
                .skip(1)
                .any(|p| p.is_empty() || p == "." || p == "..")
        {
            return Err(GraphError::InvalidMemoryPath(root.into()));
        }
        for key in files.keys() {
            let path = Path::new(key);
            if key.is_empty()
                || key.contains('\\')
                || path
                    .components()
                    .any(|p| !matches!(p, Component::Normal(_)))
                || path
                    .components()
                    .any(|p| p.as_os_str().to_string_lossy().starts_with('.'))
            {
                return Err(GraphError::InvalidMemoryPath(key.clone()));
            }
        }
        let mut graph = Self::load_memory(files)?;
        graph.root = PathBuf::from("lore:");
        let prefix = format!("lore:{root}/");
        let qualify = |path: &str| format!("{prefix}{path}");
        for node in &mut graph.nodes {
            node.path = qualify(&node.path);
            node.concept_id = node.concept_id.as_ref().map(|id| qualify(id));
        }
        let visible: BTreeSet<String> = graph.nodes.iter().map(|n| n.path.clone()).collect();
        for edge in &mut graph.references {
            edge.source = qualify(&edge.source);
            edge.target = edge.target.as_ref().map(|path| qualify(path));
            if let Some(raw) = edge.raw.strip_prefix("lore:") {
                let raw = raw.split(['?', '#']).next().unwrap_or("");
                let candidate = format!("lore:{raw}");
                if raw.starts_with(&format!("{root}/")) && visible.contains(&candidate) {
                    edge.target = Some(candidate.clone());
                    edge.resolution = if candidate == edge.source {
                        "self"
                    } else {
                        "resolved"
                    }
                    .into();
                } else {
                    edge.target = None;
                    edge.resolution = "unavailable".into();
                }
            }
        }
        for finding in &mut graph.findings {
            finding.path = qualify(&finding.path);
        }
        graph.metrics = calculate_metrics(&graph.nodes, &graph.references);
        Ok(graph)
    }

    pub fn load(path: &Path) -> Result<Self, GraphError> {
        let root = fs::canonicalize(path).map_err(|source| GraphError::Io {
            path: path.into(),
            source,
        })?;
        if !root.is_dir() {
            return Err(GraphError::InvalidRoot(root));
        }
        let paths = read_dir(&root)?;
        Self::load_paths(root, paths)
    }

    /// Reuse unchanged parsed Markdown while re-resolving every reference
    /// against the current inventory. Returns the number of files parsed.
    pub fn load_incremental(
        path: &Path,
        cache: &mut ParseCache,
    ) -> Result<(Self, usize), GraphError> {
        let root = fs::canonicalize(path).map_err(|source| GraphError::Io {
            path: path.into(),
            source,
        })?;
        if !root.is_dir() {
            return Err(GraphError::InvalidRoot(root));
        }
        if cache.version != 1 {
            *cache = ParseCache::default();
        }
        let paths = read_dir(&root)?;
        Self::load_paths_cached(root, paths, cache, true, None, None)
    }

    fn load_paths(root: PathBuf, paths: Vec<PathBuf>) -> Result<Self, GraphError> {
        let mut cache = ParseCache::default();
        Self::load_paths_cached(root, paths, &mut cache, false, None, None).map(|(graph, _)| graph)
    }

    fn load_paths_cached(
        root: PathBuf,
        paths: Vec<PathBuf>,
        cache: &mut ParseCache,
        fingerprint: bool,
        secure: Option<&crate::safe_fs::SecureRoot>,
        memory: Option<&BTreeMap<String, Vec<u8>>>,
    ) -> Result<(Self, usize), GraphError> {
        let file_set: BTreeSet<String> = paths.iter().map(|p| name(p)).collect();
        cache.entries.retain(|path, _| file_set.contains(path));
        let mut dirs = BTreeSet::new();
        for path in &paths {
            let mut parent = path.parent();
            while let Some(path) = parent {
                if !path.as_os_str().is_empty() {
                    dirs.insert(name(path));
                }
                parent = path.parent();
            }
        }
        let mut docs = BTreeMap::new();
        let mut findings = Vec::new();
        let mut parsed = 0;
        let mut scanned = Sha256::new();
        for path in &paths {
            if fingerprint {
                for component in [root.to_string_lossy(), path.to_string_lossy()] {
                    scanned.update((component.len() as u64).to_le_bytes());
                    scanned.update(component.as_bytes());
                }
            }
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                if !fingerprint {
                    continue;
                }
                let absolute = root.join(path);
                let mut file = match secure {
                    Some(root) => root.open_file(path),
                    None => fs::File::open(&absolute),
                }
                .map_err(|source| GraphError::Io {
                    path: absolute.clone(),
                    source,
                })?;
                let mut bytes = [0; 64 * 1024];
                let mut digest = Sha256::new();
                loop {
                    let count = file.read(&mut bytes).map_err(|source| GraphError::Io {
                        path: absolute.clone(),
                        source,
                    })?;
                    if count == 0 {
                        break;
                    }
                    digest.update(&bytes[..count]);
                }
                scanned.update(digest.finalize());
                continue;
            }
            let absolute = root.join(path);
            let path = name(path);
            let bytes = if let Some(memory) = memory {
                memory.get(&path).cloned().ok_or_else(|| GraphError::Io {
                    path: absolute.clone(),
                    source: std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "memory snapshot entry missing",
                    ),
                })?
            } else if let Some(root) = secure {
                let mut bytes = Vec::new();
                root.open_file(Path::new(&path))
                    .and_then(|mut file| file.read_to_end(&mut bytes))
                    .map_err(|source| GraphError::Io {
                        path: absolute.clone(),
                        source,
                    })?;
                bytes
            } else {
                fs::read(&absolute).map_err(|source| GraphError::Io {
                    path: absolute,
                    source,
                })?
            };
            if fingerprint {
                scanned.update(Sha256::digest(&bytes));
            }
            let text = match String::from_utf8(bytes) {
                Ok(value) => value,
                Err(_) => {
                    cache.entries.remove(&path);
                    findings.push(finding(
                        &path,
                        "okf/document/invalid-utf8",
                        "error",
                        "Markdown is not UTF-8",
                        None,
                    ));
                    continue;
                }
            };
            let digest = format!("{:x}", Sha256::digest(text.as_bytes()));
            let cached = cache
                .entries
                .get(&path)
                .filter(|entry| {
                    entry.digest == digest
                        && entry.checksum == document_checksum(&entry.document)
                        && entry.document.body_start <= text.len()
                        && text.is_char_boundary(entry.document.body_start)
                })
                .map(|entry| entry.document.clone());
            let result = match cached {
                Some(document) => Ok(document),
                None => {
                    parsed += 1;
                    parse_document(&text)
                }
            };
            match result {
                Ok(doc) => {
                    cache.entries.insert(
                        path.clone(),
                        CachedDocument {
                            digest,
                            checksum: document_checksum(&doc),
                            document: doc.clone(),
                        },
                    );
                    let reserved_log = path.rsplit('/').next() == Some("log.md");
                    let nested_index =
                        path != "index.md" && path.rsplit('/').next() == Some("index.md");
                    if doc.frontmatter.is_some() && (reserved_log || nested_index) {
                        findings.push(finding(
                            &path,
                            "okf/reserved/frontmatter",
                            "error",
                            "reserved page cannot have frontmatter",
                            doc.frontmatter.as_ref().map(|node| node.span.clone()),
                        ));
                    }
                    docs.insert(path, (text, doc));
                }
                Err(error) => {
                    cache.entries.remove(&path);
                    findings.push(finding(
                        &path,
                        "okf/frontmatter/invalid",
                        "error",
                        error.message,
                        Some(error.span),
                    ));
                }
            }
        }
        cache.scanned_digest = fingerprint.then(|| format!("{:x}", scanned.finalize()));
        let legacy = docs
            .get("index.md")
            .and_then(|(_, doc)| string(doc, "okf_version"))
            .is_none_or(|version| version == "0.1" || version == "0.2");
        let mut uuid_paths: BTreeMap<Uuid, Vec<String>> = BTreeMap::new();
        for (path, (_, doc)) in &docs {
            if let Some(uuid) = uuid_for(doc) {
                uuid_paths.entry(uuid).or_default().push(path.clone());
            }
        }
        let mut nodes = Vec::new();
        for path in &paths {
            let path = name(path);
            let Some((_, doc)) = docs.get(&path) else {
                if !path.ends_with(".md") {
                    nodes.push(Node {
                        path,
                        kind: "artifact".into(),
                        concept_id: None,
                        title: None,
                        concept_type: None,
                        metadata: None,
                        uuid: None,
                    });
                }
                continue;
            };
            let concept_type = string(doc, "type")
                .filter(|_| !is_reserved(&path))
                .map(str::to_owned);
            let kind = if concept_type.is_some() {
                "concept"
            } else if is_reserved(&path) {
                "navigation"
            } else {
                "page"
            };
            let id = uuid_for(doc)
                .filter(|uuid| uuid_paths.get(uuid).is_some_and(|paths| paths.len() == 1));
            nodes.push(Node {
                concept_id: concept_type
                    .as_ref()
                    .map(|_| path.strip_suffix(".md").unwrap().to_owned()),
                title: string(doc, "title").map(str::to_owned),
                metadata: doc.frontmatter.as_ref().map(|root| root.value.clone()),
                uuid: id.map(|uuid| uuid.to_string()),
                path,
                kind: kind.into(),
                concept_type,
            });
        }
        let mut references = Vec::new();
        for (path, (_, doc)) in &docs {
            let uuid = uuid_for(doc);
            let valid_id =
                uuid.filter(|uuid| uuid_paths.get(uuid).is_some_and(|paths| paths.len() == 1));
            if (field(doc, "id").is_some() || field(doc, "x-okf-id").is_some())
                && valid_id.is_none()
            {
                let rule = if uuid.is_some() {
                    "okf/id/duplicate"
                } else {
                    "okf/id/invalid"
                };
                findings.push(finding(
                    path,
                    rule,
                    "warning",
                    "UUIDv4 is invalid or duplicated",
                    None,
                ));
            }
            if field(doc, "id").is_none()
                && field(doc, "x-okf-id").is_none()
                && !doc.occurrences.is_empty()
            {
                findings.push(finding(
                    path,
                    "okf/id/missing",
                    "warning",
                    "missing UUIDv4 id",
                    None,
                ));
            }
            for occ in &doc.occurrences {
                let (target, resolution) =
                    resolve(path, &occ.kind, &occ.raw, &file_set, &dirs, legacy);
                if resolution == "unresolved" {
                    findings.push(finding(
                        path,
                        "okf/links/broken",
                        "warning",
                        format!("unresolved reference {}", occ.raw),
                        Some(occ.span.clone()),
                    ));
                } else if resolution == "legacy_root" {
                    findings.push(finding(
                        path,
                        "okf/links/legacy-root",
                        "warning",
                        format!("legacy root fallback for {}", occ.raw),
                        Some(occ.span.clone()),
                    ));
                }
                references.push(Reference {
                    source: path.clone(),
                    target,
                    kind: occ.kind.clone(),
                    raw: occ.raw.clone(),
                    resolution: resolution.into(),
                    span: occ.span.clone(),
                    location: valid_id.map(|id| format!("{id}:{}", occ.span.start_line)),
                });
            }
        }
        let metrics = calculate_metrics(&nodes, &references);
        Ok((
            Self {
                root,
                nodes,
                references,
                findings,
                metrics,
            },
            parsed,
        ))
    }

    /// Load selected canonical roots from a local OpenLore view. An empty selector
    /// list loads all visible local mounts. Paths are qualified as `lore:/root/file`.
    pub fn load_lore(lore: &Lore, selectors: &[&str]) -> Result<Self, GraphError> {
        let mut caches = BTreeMap::new();
        Self::load_lore_incremental(lore, selectors, &mut caches).map(|(graph, _)| graph)
    }

    /// Reuse parsed documents independently per selected mount. Cross-root
    /// references are always resolved against the current selected view.
    pub fn load_lore_incremental(
        lore: &Lore,
        selectors: &[&str],
        caches: &mut BTreeMap<String, ParseCache>,
    ) -> Result<(Self, usize), GraphError> {
        if selectors.is_empty() && !lore.diagnostics.is_empty() {
            return Err(
                LoreError::UnsupportedProjection(lore.diagnostics[0].display.clone()).into(),
            );
        }
        let mounts = if selectors.is_empty() {
            lore.visible_mounts().collect::<Vec<_>>()
        } else {
            let mut selected = BTreeMap::new();
            for selector in selectors {
                let mount = lore.resolve(selector)?;
                selected.insert(mount.display.clone(), mount);
            }
            selected.into_values().collect::<Vec<_>>()
        };
        let selected_roots: BTreeSet<String> =
            mounts.iter().map(|mount| mount.display.clone()).collect();
        let mut nodes = Vec::new();
        let mut references = Vec::new();
        let mut findings = Vec::new();
        let mut parsed_documents = 0;
        caches.retain(|root, _| selected_roots.contains(root));
        for mount in mounts {
            let paths = lore.files(mount)?;
            let cache = caches.entry(mount.display.clone()).or_default();
            if cache.version != 1 {
                *cache = ParseCache::default();
            }
            let secure = lore.secure_root(mount).map_err(|source| GraphError::Io {
                path: mount.source.clone(),
                source,
            })?;
            let (graph, parsed) = Self::load_paths_cached(
                mount.source.clone(),
                paths,
                cache,
                true,
                secure.as_ref(),
                None,
            )?;
            parsed_documents += parsed;
            let prefix = format!("lore:{}", mount.display.trim_end_matches('/'));
            let qualify = |path: &str| format!("{prefix}/{path}");
            for mut node in graph.nodes {
                node.path = qualify(&node.path);
                node.concept_id = node.concept_id.map(|id| qualify(&id));
                nodes.push(node);
            }
            for mut edge in graph.references {
                edge.source = qualify(&edge.source);
                edge.target = edge.target.map(|target| qualify(&target));
                references.push(edge);
            }
            for mut item in graph.findings {
                item.path = qualify(&item.path);
                findings.push(item);
            }
        }
        let file_set: BTreeSet<_> = nodes.iter().map(|node| node.path.clone()).collect();
        let mut directory_set = BTreeSet::new();
        for path in &file_set {
            let mut parent = path.as_str();
            while let Some((prefix, _)) = parent.rsplit_once('/') {
                if prefix == "lore:" {
                    break;
                }
                directory_set.insert(prefix.to_owned());
                parent = prefix;
            }
        }
        for edge in &mut references {
            if let Some(raw) = edge.raw.strip_prefix("lore:") {
                let raw = raw.split(['?', '#']).next().unwrap_or("");
                if !raw.starts_with('/') || raw.starts_with("//") {
                    edge.resolution = "unavailable".into();
                    continue;
                }
                let Some(normalized) = normalize(Path::new(""), raw) else {
                    edge.resolution = "external".into();
                    continue;
                };
                let canonical = lore.canonical_display(&format!("/{normalized}"));
                let permitted = lore
                    .owner_root(&canonical)
                    .is_some_and(|root| selected_roots.contains(root));
                if !permitted {
                    edge.target = None;
                    edge.resolution = "unavailable".into();
                    continue;
                }
                let target = format!("lore:{canonical}");
                if file_set.contains(&target) {
                    edge.target = Some(target.clone());
                    edge.resolution = if target == edge.source {
                        "self"
                    } else {
                        "resolved"
                    }
                    .into();
                } else if directory_set.contains(&target) {
                    edge.target = Some(target);
                    edge.resolution = "directory".into();
                } else {
                    edge.target = None;
                    edge.resolution = "unresolved".into();
                    findings.push(finding(
                        &edge.source,
                        "okf/links/broken",
                        "warning",
                        "unresolved OpenLore reference",
                        Some(edge.span.clone()),
                    ));
                }
            }
        }
        nodes.sort_by(|a, b| a.path.cmp(&b.path));
        references
            .sort_by(|a, b| (&a.source, a.span.byte_start).cmp(&(&b.source, b.span.byte_start)));
        let metrics = calculate_metrics(&nodes, &references);
        Ok((
            Self {
                root: PathBuf::from("lore:"),
                nodes,
                references,
                findings,
                metrics,
            },
            parsed_documents,
        ))
    }

    pub fn degrees(&self) -> BTreeMap<String, (usize, usize)> {
        degrees(&self.nodes, &self.references)
    }
    pub fn backlinks(&self, target: &str) -> Vec<&Reference> {
        self.references
            .iter()
            .filter(|reference| reference.target.as_deref() == Some(target))
            .collect()
    }
    pub fn audit(&self, entry: &str) -> Audit {
        let mut distance = BTreeMap::new();
        let exists = self.nodes.iter().any(|node| node.path == entry);
        let mut queue = VecDeque::new();
        if exists {
            distance.insert(entry.to_owned(), 0usize);
            queue.push_back(entry.to_owned());
        }
        while let Some(path) = queue.pop_front() {
            let next_distance = distance[&path] + 1;
            for edge in self
                .references
                .iter()
                .filter(|edge| edge.source == path && edge.kind == "body")
            {
                if let Some(target) = &edge.target
                    && self
                        .nodes
                        .iter()
                        .any(|node| node.path == *target && node.path.ends_with(".md"))
                    && !distance.contains_key(target)
                {
                    distance.insert(target.clone(), next_distance);
                    queue.push_back(target.clone());
                }
            }
        }
        let distances: BTreeMap<_, _> = self
            .nodes
            .iter()
            .filter(|node| node.kind == "concept" && node.path != entry)
            .map(|node| (node.path.clone(), distance.get(&node.path).copied()))
            .collect();
        let concept_count = distances.len();
        let one_hop_count = distances
            .values()
            .filter(|value| **value == Some(1))
            .count();
        let one_hop_coverage = if concept_count == 0 {
            0.0
        } else {
            one_hop_count as f64 / concept_count as f64
        };
        let max_distance = distances.values().flatten().copied().max();
        let unreachable = distances
            .iter()
            .filter(|(_, value)| value.is_none())
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        let beyond_two = distances
            .iter()
            .filter(|(_, value)| value.is_some_and(|n| n > 2))
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        let passed = exists
            && concept_count > 0
            && one_hop_coverage >= 0.95
            && unreachable.is_empty()
            && beyond_two.is_empty();
        Audit {
            entry: entry.into(),
            concept_count,
            one_hop_count,
            one_hop_coverage,
            max_distance,
            distances,
            beyond_two,
            unreachable,
            passed,
        }
    }
}

fn degrees(nodes: &[Node], refs: &[Reference]) -> BTreeMap<String, (usize, usize)> {
    let mut result: BTreeMap<String, (usize, usize)> = nodes
        .iter()
        .filter(|node| node.kind == "concept")
        .map(|node| (node.path.clone(), (0, 0)))
        .collect();
    let pairs: BTreeSet<_> = refs
        .iter()
        .filter_map(|edge| {
            let target = edge.target.as_ref()?;
            if result.contains_key(&edge.source)
                && result.contains_key(target)
                && edge.source != *target
            {
                Some((edge.source.clone(), target.clone()))
            } else {
                None
            }
        })
        .collect();
    for (source, target) in pairs {
        result.get_mut(&source).unwrap().1 += 1;
        result.get_mut(&target).unwrap().0 += 1;
    }
    result
}

fn calculate_metrics(nodes: &[Node], refs: &[Reference]) -> Metrics {
    let degree = degrees(nodes, refs);
    let concepts = degree.len();
    let concept_pairs = degree.values().map(|(_, out)| out).sum();
    let artifacts: BTreeSet<_> = nodes
        .iter()
        .filter(|node| node.kind == "artifact")
        .map(|node| &node.path)
        .collect();
    let mut occurrences_by_kind = BTreeMap::new();
    let mut edges = BTreeSet::new();
    let mut referenced = BTreeSet::new();
    for edge in refs {
        if let Some(target) = &edge.target
            && degree.contains_key(&edge.source)
            && (degree.contains_key(target) || artifacts.contains(target))
            && edge.source != *target
        {
            *occurrences_by_kind.entry(edge.kind.clone()).or_insert(0) += 1;
            edges.insert((edge.kind.clone(), edge.source.clone(), target.clone()));
            if artifacts.contains(target) {
                referenced.insert(target);
            }
        }
    }
    let mut edges_by_kind = BTreeMap::new();
    for (kind, _, _) in edges {
        *edges_by_kind.entry(kind).or_insert(0) += 1;
    }
    Metrics {
        concepts,
        asset_files: artifacts.len(),
        referenced_artifacts: referenced.len(),
        concept_pairs,
        density: if concepts < 2 {
            0.0
        } else {
            concept_pairs as f64 / (concepts * (concepts - 1)) as f64
        },
        isolated: degree
            .values()
            .filter(|(incoming, outgoing)| *incoming == 0 && *outgoing == 0)
            .count(),
        no_inbound: degree
            .values()
            .filter(|(incoming, _)| *incoming == 0)
            .count(),
        unresolved: refs
            .iter()
            .filter(|edge| edge.resolution == "unresolved")
            .count(),
        occurrences_by_kind,
        edges_by_kind,
    }
}
