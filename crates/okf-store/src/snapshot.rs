use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use lbug::{LogicalType, Value};

use crate::{LeasedDatabase, OpenError, connect, open_with_timeout};

/// A source document or artifact in a graph generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphNode {
    pub key: String,
    pub kind: String,
    /// Opaque serialized metadata supplied by the graph engine.
    pub payload: String,
}

/// One reference occurrence, including unresolved references.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphReference {
    pub key: String,
    pub source: String,
    pub target: Option<String>,
    pub kind: String,
    pub raw: String,
    pub line: i64,
    /// Opaque serialized position and resolution metadata supplied by the engine.
    pub payload: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GraphSnapshot {
    pub nodes: Vec<GraphNode>,
    pub references: Vec<GraphReference>,
}

#[derive(Debug)]
pub enum SnapshotError {
    Io(io::Error),
    Open(OpenError),
    Database(lbug::Error),
    Conversion(lbug::ConversionError),
    Invalid(String),
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "snapshot filesystem: {error}"),
            Self::Open(error) => write!(f, "{error}"),
            Self::Database(error) => write!(f, "snapshot database: {error}"),
            Self::Conversion(error) => write!(f, "snapshot value: {error}"),
            Self::Invalid(error) => write!(f, "invalid snapshot: {error}"),
        }
    }
}
impl std::error::Error for SnapshotError {}
impl From<io::Error> for SnapshotError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}
impl From<OpenError> for SnapshotError {
    fn from(value: OpenError) -> Self {
        Self::Open(value)
    }
}
impl From<lbug::Error> for SnapshotError {
    fn from(value: lbug::Error) -> Self {
        Self::Database(value)
    }
}
impl From<lbug::ConversionError> for SnapshotError {
    fn from(value: lbug::ConversionError) -> Self {
        Self::Conversion(value)
    }
}

/// Rebuildable generations for one cache scope.
pub struct SnapshotStore {
    root: PathBuf,
    timeout: Duration,
}

/// A stable generation. The lease is retained for this value's lifetime.
pub struct PublishedGraph {
    pub generation: String,
    database: LeasedDatabase,
}

impl SnapshotStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            timeout: Duration::from_secs(5),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Publish a new generation by applying the difference from the current
    /// checkpointed generation to a private copy. Failed builds leave CURRENT
    /// and every existing reader unchanged.
    pub fn publish(&self, snapshot: &GraphSnapshot) -> Result<String, SnapshotError> {
        validate(snapshot)?;
        fs::create_dir_all(&self.root)?;
        let _writer = lock(&self.root.join("writer.lock"), false, self.timeout)?;
        // A process may have died before its temporary directory was removed.
        // Only the current writer can create staging directories in this scope.
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(".staging-")
                && entry.file_type()?.is_dir()
            {
                fs::remove_dir_all(entry.path())?;
            }
        }
        let staging = tempfile::Builder::new()
            .prefix(".staging-")
            .tempdir_in(&self.root)?;
        let suffix = staging
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .strip_prefix(".staging-")
            .expect("staging prefix")
            .to_owned();
        let generation = format!("gen-{suffix}");
        let path = staging.path().join("graph.lbdb");
        let previous = match self.current() {
            Ok(previous) => match previous.snapshot() {
                Ok(old) => {
                    fs::copy(
                        self.root.join(&previous.generation).join("graph.lbdb"),
                        &path,
                    )?;
                    Some(old)
                }
                Err(SnapshotError::Database(_))
                | Err(SnapshotError::Invalid(_))
                | Err(SnapshotError::Conversion(_)) => None,
                Err(error) => return Err(error),
            },
            Err(SnapshotError::Io(error)) if error.kind() == io::ErrorKind::NotFound => None,
            Err(SnapshotError::Invalid(_)) | Err(SnapshotError::Open(OpenError::Database(_))) => {
                None
            }
            Err(error) => return Err(error),
        };
        {
            let database = open_with_timeout(&path, false, self.timeout)?;
            let connection = connect(&database)?;
            if previous.is_none() {
                connection.query(
                "CREATE NODE TABLE File(key STRING, kind STRING, payload STRING, PRIMARY KEY(key))",
                )?;
                connection.query("CREATE NODE TABLE Reference(key STRING, source STRING, target STRING, kind STRING, raw STRING, line INT64, payload STRING, PRIMARY KEY(key))")?;
                connection.query("CREATE REL TABLE Contains(FROM File TO Reference)")?;
                connection.query("CREATE REL TABLE ResolvesTo(FROM Reference TO File)")?;
            }
            connection.query("BEGIN TRANSACTION")?;
            let empty = GraphSnapshot::default();
            let previous = previous.as_ref().unwrap_or(&empty);
            let previous_nodes: HashMap<_, _> = previous
                .nodes
                .iter()
                .map(|value| (&value.key, value))
                .collect();
            let current_nodes: HashMap<_, _> = snapshot
                .nodes
                .iter()
                .map(|value| (&value.key, value))
                .collect();
            let previous_refs: HashMap<_, _> = previous
                .references
                .iter()
                .map(|value| (&value.key, value))
                .collect();
            let current_refs: HashMap<_, _> = snapshot
                .references
                .iter()
                .map(|value| (&value.key, value))
                .collect();

            // Delete changed references first so that their relationships do
            // not prevent a removed or renamed target from being deleted.
            let mut remove_ref =
                connection.prepare("MATCH (r:Reference {key: $key}) DETACH DELETE r")?;
            for (key, old) in &previous_refs {
                if current_refs.get(key) != Some(old) {
                    connection.execute(
                        &mut remove_ref,
                        vec![("key", Value::String((*key).clone()))],
                    )?;
                }
            }
            let mut remove_node =
                connection.prepare("MATCH (n:File {key: $key}) DETACH DELETE n")?;
            for key in previous_nodes.keys() {
                if !current_nodes.contains_key(key) {
                    connection.execute(
                        &mut remove_node,
                        vec![("key", Value::String((*key).clone()))],
                    )?;
                }
            }
            let mut node =
                connection.prepare("CREATE (:File {key: $key, kind: $kind, payload: $payload})")?;
            let mut update_node = connection
                .prepare("MATCH (n:File {key: $key}) SET n.kind = $kind, n.payload = $payload")?;
            for value in &snapshot.nodes {
                let statement = match previous_nodes.get(&value.key) {
                    Some(old) if *old == value => continue,
                    Some(_) => &mut update_node,
                    None => &mut node,
                };
                connection.execute(
                    statement,
                    vec![
                        ("key", Value::String(value.key.clone())),
                        ("kind", Value::String(value.kind.clone())),
                        ("payload", Value::String(value.payload.clone())),
                    ],
                )?;
            }
            let mut reference = connection.prepare("CREATE (:Reference {key: $key, source: $source, target: $target, kind: $kind, raw: $raw, line: $line, payload: $payload})")?;
            let mut contains = connection.prepare("MATCH (f:File {key: $source}), (r:Reference {key: $key}) CREATE (f)-[:Contains]->(r)")?;
            let mut resolves = connection.prepare("MATCH (r:Reference {key: $key}), (f:File {key: $target}) CREATE (r)-[:ResolvesTo]->(f)")?;
            for value in &snapshot.references {
                if previous_refs.get(&value.key) == Some(&value) {
                    continue;
                }
                connection.execute(
                    &mut reference,
                    vec![
                        ("key", Value::String(value.key.clone())),
                        ("source", Value::String(value.source.clone())),
                        (
                            "target",
                            value
                                .target
                                .clone()
                                .map_or(Value::Null(LogicalType::String), Value::String),
                        ),
                        ("kind", Value::String(value.kind.clone())),
                        ("raw", Value::String(value.raw.clone())),
                        ("line", Value::Int64(value.line)),
                        ("payload", Value::String(value.payload.clone())),
                    ],
                )?;
                connection.execute(
                    &mut contains,
                    vec![
                        ("source", Value::String(value.source.clone())),
                        ("key", Value::String(value.key.clone())),
                    ],
                )?;
                if let Some(target) = &value.target {
                    connection.execute(
                        &mut resolves,
                        vec![
                            ("target", Value::String(target.clone())),
                            ("key", Value::String(value.key.clone())),
                        ],
                    )?;
                }
            }
            connection.query("COMMIT")?;
            connection.query("CHECKPOINT")?;
        }
        // The committed generation must survive until after CURRENT is durable.
        File::open(&path)?.sync_all()?;
        let path = staging.keep();
        sync_directory(&path)?;
        fs::rename(&path, self.root.join(&generation))?;
        sync_directory(&self.root)?;
        let _catalog = lock(&self.root.join("catalog.lock"), false, self.timeout)?;
        let mut pointer = tempfile::NamedTempFile::new_in(&self.root)?;
        writeln!(pointer, "{generation}")?;
        pointer.as_file().sync_all()?;
        pointer
            .persist(self.root.join("CURRENT"))
            .map_err(|error| error.error)?;
        sync_directory(&self.root)?;
        Ok(generation)
    }

    /// Acquire a read lease on the current published generation.
    pub fn current(&self) -> Result<PublishedGraph, SnapshotError> {
        let _catalog = lock(&self.root.join("catalog.lock"), true, self.timeout)?;
        let mut generation = String::new();
        File::open(self.root.join("CURRENT"))?.read_to_string(&mut generation)?;
        let generation = generation.trim_end_matches('\n');
        if !generation.starts_with("gen-")
            || generation.len() <= 4
            || !generation[4..]
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric())
        {
            return Err(SnapshotError::Invalid(
                "malformed CURRENT generation".into(),
            ));
        }
        let database = open_with_timeout(
            self.root.join(generation).join("graph.lbdb"),
            true,
            self.timeout,
        )?;
        Ok(PublishedGraph {
            generation: generation.to_owned(),
            database,
        })
    }
}

impl PublishedGraph {
    /// Read a deterministic view from the leased generation.
    pub fn snapshot(&self) -> Result<GraphSnapshot, SnapshotError> {
        let connection = connect(&self.database)?;
        let mut nodes = Vec::new();
        for row in
            connection.query("MATCH (n:File) RETURN n.key, n.kind, n.payload ORDER BY n.key")?
        {
            let mut row = row?.into_iter();
            nodes.push(GraphNode {
                key: string(row.next())?,
                kind: string(row.next())?,
                payload: string(row.next())?,
            });
        }
        let mut references = Vec::new();
        for row in connection.query("MATCH (r:Reference) RETURN r.key, r.source, r.target, r.kind, r.raw, r.line, r.payload ORDER BY r.key")? {
            let mut row = row?.into_iter();
            let key = string(row.next())?;
            let source = string(row.next())?;
            let target = match row.next() { Some(Value::Null(_)) => None, Some(Value::String(value)) => Some(value), _ => return Err(SnapshotError::Invalid("invalid target in database".into())) };
            let kind = string(row.next())?;
            let raw = string(row.next())?;
            let line = match row.next() { Some(Value::Int64(value)) => value, _ => return Err(SnapshotError::Invalid("invalid line in database".into())) };
            let payload = string(row.next())?;
            references.push(GraphReference { key, source, target, kind, raw, line, payload });
        }
        Ok(GraphSnapshot { nodes, references })
    }
}

fn string(value: Option<Value>) -> Result<String, SnapshotError> {
    match value {
        Some(Value::String(value)) => Ok(value),
        _ => Err(SnapshotError::Invalid("invalid string in database".into())),
    }
}

fn validate(snapshot: &GraphSnapshot) -> Result<(), SnapshotError> {
    let mut nodes = HashSet::new();
    for node in &snapshot.nodes {
        if node.key.is_empty() || !nodes.insert(&node.key) {
            return Err(SnapshotError::Invalid("empty or duplicate node key".into()));
        }
    }
    let mut refs = HashSet::new();
    for reference in &snapshot.references {
        if reference.key.is_empty()
            || !refs.insert(&reference.key)
            || !nodes.contains(&reference.source)
            || reference
                .target
                .as_ref()
                .is_some_and(|target| !nodes.contains(target))
            || reference.line < 1
        {
            return Err(SnapshotError::Invalid(format!(
                "invalid reference {}",
                reference.key
            )));
        }
    }
    Ok(())
}

fn lock(path: &Path, shared: bool, timeout: Duration) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    let start = Instant::now();
    loop {
        let result = if shared {
            file.try_lock_shared()
        } else {
            file.try_lock()
        };
        match result {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if start.elapsed() < timeout => thread::sleep(
                Duration::from_millis(10).min(timeout.saturating_sub(start.elapsed())),
            ),
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!("timed out acquiring {}", path.display()),
                ));
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

#[cfg(unix)]
fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}
#[cfg(not(unix))]
fn sync_directory(_path: &Path) -> io::Result<()> {
    Ok(())
}
