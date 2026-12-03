//! Authenticated, in-memory view of one server-authorized OpenLore projection.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use okf_engine::graph::Graph;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::lore_sync::{self, Options, PulledSnapshot};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn safe_relative(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
        && value
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.starts_with('.'))
}

fn safe_root(value: &str) -> bool {
    value.strip_prefix('/').is_some_and(safe_relative)
}

fn within(root: &str, path: &str) -> bool {
    root == "/" || root == path || path.strip_prefix(root).is_some_and(|s| s.starts_with('/'))
}

/// Parse the server's human-readable table conservatively; ambiguous output
/// cannot grant access. Names and paths are deliberately ASCII-only.
fn grants_and_boundaries(table: &str, name: &str, root: &str) -> Result<(bool, Vec<String>)> {
    let mut lines = table.lines();
    let header: Vec<_> = lines
        .next()
        .ok_or_else(|| invalid("empty server docset table"))?
        .split_whitespace()
        .collect();
    if header != ["DOCSET", "GRANTS", "ATTRIBUTES", "PATH", "TARGET"] {
        return Err(invalid("invalid server docset table").into());
    }
    let mut matched = false;
    let mut rows = BTreeSet::new();
    let mut owned_paths = BTreeSet::new();
    let mut boundaries = Vec::new();
    for line in lines {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 5
            || !safe_relative(fields[0])
            || fields[1] == "-"
            || !fields[1].split(',').all(safe_relative)
            || (fields[2] != "-"
                && !fields[2]
                    .split(',')
                    .all(|a| matches!(a, "home" | "inbox" | "agent-skills" | "alias" | "absent")))
            || (fields[3] != "/" && !safe_root(fields[3]))
            || (fields[4] != "-" && fields[4] != "/" && !safe_root(fields[4]))
            || !rows.insert((fields[0], fields[3]))
            || !owned_paths.insert(fields[3])
        {
            return Err(invalid("ambiguous server docset table").into());
        }
        if fields[0] == name
            && fields[3] == root
            && fields[4] == "-"
            && !fields[2].split(',').any(|a| a == "alias" || a == "absent")
        {
            matched = true;
        }
        if fields[3] != root && within(root, fields[3]) {
            boundaries.push(fields[3].to_owned());
        }
    }
    Ok((matched, boundaries))
}

#[derive(Debug)]
struct Projection {
    name: String,
    root: String,
    store: String,
    subpath: String,
    spec: serde_json::Map<String, Value>,
    boundaries: Vec<String>,
}

fn projection(manifest: &[u8], selector: &str, visible: Option<&[String]>) -> Result<Projection> {
    let root = selector.strip_prefix("lore:").unwrap_or(selector);
    if !safe_root(root) {
        return Err(invalid("remote projection requires a canonical ASCII root").into());
    }
    let value: Value = serde_json::from_slice(manifest)?;
    let docsets = value
        .get("docsets")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("missing docsets"))?;
    let mut found = None;
    let mut boundaries = BTreeSet::new();
    for (name, spec) in docsets {
        let spec = spec.as_object().ok_or_else(|| invalid("invalid docset"))?;
        let projection = spec.get("projection").filter(|v| !v.is_null());
        let paths = match spec.get("paths") {
            Some(Value::Array(paths)) if !paths.is_empty() => paths.clone(),
            None | Some(Value::Array(_)) if projection.is_some() => {
                vec![Value::String(format!("/{name}"))]
            }
            _ => return Err(invalid("invalid docset paths").into()),
        };
        for path in paths {
            let display = match path {
                Value::String(path) => path,
                Value::Object(map) if map.len() == 1 => map
                    .values()
                    .next()
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid("invalid display path"))?
                    .to_owned(),
                _ => return Err(invalid("invalid display path").into()),
            };
            if display != "/" && !safe_root(&display) {
                return Err(invalid("unsupported display path").into());
            }
            if !boundaries.insert(display.clone()) {
                return Err(invalid("duplicate docset boundary").into());
            }
            if display == root {
                if !safe_relative(name)
                    || name.contains('/')
                    || visible.is_some_and(|v| !v.iter().any(|n| n == name))
                {
                    return Err(invalid("projection is not locally selected").into());
                }
                let projected = projection
                    .and_then(Value::as_object)
                    .ok_or_else(|| invalid("selected root is not a projection"))?;
                if projected
                    .keys()
                    .any(|key| !["store", "subpath", "include", "exclude"].contains(&key.as_str()))
                {
                    return Err(invalid("unsupported projection option").into());
                }
                for field in ["include", "exclude"] {
                    if let Some(value) = projected.get(field) {
                        let patterns = value
                            .as_array()
                            .ok_or_else(|| invalid("invalid projection filter"))?;
                        if patterns.len() > 16
                            || patterns
                                .iter()
                                .any(|p| p.as_str().is_none_or(|s| s.len() > 128))
                        {
                            return Err(invalid("projection filters exceed limits").into());
                        }
                    }
                }
                let store = projected
                    .get("store")
                    .and_then(Value::as_str)
                    .filter(|v| v.starts_with("git/") && safe_relative(v))
                    .ok_or_else(|| invalid("invalid projected store"))?;
                let subpath = match projected.get("subpath") {
                    None => String::new(),
                    Some(Value::String(value)) if safe_relative(value) => value.clone(),
                    _ => return Err(invalid("invalid projection subpath").into()),
                };
                okf_engine::lore::projection_includes(projected, "probe.md")?;
                found = Some(Projection {
                    name: name.clone(),
                    root: root.to_owned(),
                    store: store.to_owned(),
                    subpath,
                    spec: projected.clone(),
                    boundaries: Vec::new(),
                });
            }
        }
        if let Some(aliases) = spec.get("aliases") {
            for alias in aliases
                .as_array()
                .ok_or_else(|| invalid("invalid aliases"))?
            {
                let alias = alias
                    .as_str()
                    .filter(|a| safe_root(a))
                    .ok_or_else(|| invalid("invalid alias"))?;
                if !boundaries.insert(alias.to_owned()) {
                    return Err(invalid("duplicate alias boundary").into());
                }
            }
        }
    }
    let mut found = found.ok_or_else(|| invalid("select one canonical projected root"))?;
    found.boundaries = boundaries
        .into_iter()
        .filter(|b| b != root && within(root, b))
        .collect();
    Ok(found)
}

pub struct RemoteView {
    pub graph: Graph,
    pub bodies: BTreeMap<String, String>,
    /// Original UTF-8 Markdown from only this projection's selected paths.
    pub documents: BTreeMap<String, String>,
    pub snapshot_id: String,
    manifest: PathBuf,
    manifest_bytes: Vec<u8>,
    cwd: PathBuf,
    home: PathBuf,
    visible: Option<Vec<String>>,
    projection: Projection,
    options: Options,
    token: String,
    snapshot: PulledSnapshot,
    table: String,
    hashes: BTreeMap<String, String>,
}

fn read_manifest(path: &Path) -> io::Result<Vec<u8>> {
    const MAX: u64 = 4 * 1024 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX {
        return Err(invalid("manifest exceeds size limit"));
    }
    Ok(bytes)
}

impl RemoteView {
    pub fn load(manifest: &Path, selector: &str, server: &str, api_path: &str) -> Result<Self> {
        let cwd = std::env::current_dir()?;
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?);
        let visible = okf_engine::config::load(&cwd, &home, None)?
            .settings
            .lore
            .visible_docsets;
        let manifest = fs::canonicalize(manifest)?;
        let manifest_bytes = read_manifest(&manifest)?;
        let projection = projection(&manifest_bytes, selector, visible.as_deref())?;
        let options = Options {
            server: server.to_owned(),
            api_path: api_path.to_owned(),
            store: projection.store.clone(),
        };
        let token = std::env::var("OKF_OPENLORE_TOKEN")
            .map_err(|_| invalid("OKF_OPENLORE_TOKEN is required"))?;
        let snapshot = lore_sync::pull(&options, &token)?;
        let table = lore_sync::authorized_docsets(&options, &token)?;
        let (granted, server_boundaries) =
            grants_and_boundaries(&table, &projection.name, &projection.root)?;
        if !granted {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "server did not grant selected docset",
            )
            .into());
        }
        let mut files = BTreeMap::new();
        let mut hashes = BTreeMap::new();
        for (path, bytes) in &snapshot.files {
            let relative = if projection.subpath.is_empty() {
                path.as_str()
            } else {
                let Some(path) = path.strip_prefix(&format!("{}/", projection.subpath)) else {
                    continue;
                };
                path
            };
            if !okf_engine::lore::projection_includes(&projection.spec, relative)? {
                continue;
            }
            if !safe_relative(relative) {
                return Err(invalid("remote snapshot contains unsupported path").into());
            }
            let display = format!("{}/{}", projection.root, relative);
            if projection
                .boundaries
                .iter()
                .chain(&server_boundaries)
                .any(|b| within(b, &display))
            {
                continue;
            }
            hashes.insert(display, format!("{:x}", Sha256::digest(bytes)));
            files.insert(relative.to_owned(), bytes.clone());
        }
        let graph = Graph::load_projected_memory(&projection.root, &files)?;
        let mut bodies = BTreeMap::new();
        let mut documents = BTreeMap::new();
        for node in graph.nodes.iter().filter(|n| n.path.ends_with(".md")) {
            let path = node
                .path
                .strip_prefix(&format!("lore:{}/", projection.root))
                .ok_or("invalid graph path")?;
            if let Some(text) = files
                .get(path)
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
            {
                documents.insert(node.path.clone(), text.to_owned());
            }
        }
        for node in graph.nodes.iter().filter(|n| n.kind == "concept") {
            let path = node
                .path
                .strip_prefix(&format!("lore:{}/", projection.root))
                .ok_or("invalid graph path")?;
            let text = std::str::from_utf8(files.get(path).ok_or("missing captured content")?)?;
            let document = okf_format::parse_document(text)?;
            bodies.insert(node.path.clone(), text[document.body_start..].to_owned());
        }
        let snapshot_id = snapshot.snapshot.clone();
        let view = Self {
            graph,
            bodies,
            documents,
            snapshot_id,
            manifest,
            manifest_bytes,
            cwd,
            home,
            visible,
            projection,
            options,
            token,
            snapshot,
            table,
            hashes,
        };
        view.verify()?;
        Ok(view)
    }

    /// Recheck source, server identity, grant table and every disclosed file.
    pub fn verify(&self) -> Result<()> {
        if read_manifest(&self.manifest)? != self.manifest_bytes
            || okf_engine::config::load(&self.cwd, &self.home, None)?
                .settings
                .lore
                .visible_docsets
                != self.visible
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "local view configuration changed",
            )
            .into());
        }
        self.snapshot.verify(&self.options, &self.token)?;
        let table = lore_sync::authorized_docsets(&self.options, &self.token)?;
        if table != self.table
            || !grants_and_boundaries(&table, &self.projection.name, &self.projection.root)?.0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "server docset grants changed",
            )
            .into());
        }
        let paths: Vec<String> = self.hashes.keys().cloned().collect();
        for batch in paths.chunks(10) {
            let actual = lore_sync::authorized_hashes(&self.options, &self.token, batch)?;
            if batch.iter().any(|p| actual.get(p) != self.hashes.get(p)) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "server scoped content changed",
                )
                .into());
            }
        }
        self.snapshot.verify(&self.options, &self.token)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_table_retains_nested_and_alias_boundaries() {
        let table = "DOCSET GRANTS ATTRIBUTES PATH TARGET\ndocs ro - /docs -\nchild ro - /docs/child -\nalias ro alias /docs/alias /docs/child\n";
        let (allowed, boundaries) = grants_and_boundaries(table, "docs", "/docs").unwrap();
        assert!(allowed);
        assert_eq!(boundaries, ["/docs/child", "/docs/alias"]);
        assert!(!grants_and_boundaries(table, "unlisted", "/docs").unwrap().0);
        assert!(grants_and_boundaries("unexpected data", "docs", "/docs").is_err());
        assert!(grants_and_boundaries(
            "DOCSET GRANTS ATTRIBUTES PATH TARGET\ndocs ro - /docs -\nother ro - /docs -\n",
            "docs",
            "/docs"
        )
        .is_err());
        assert!(grants_and_boundaries(
            "DOCSET GRANTS ATTRIBUTES PATH TARGET\ndocs - - /docs -\n",
            "docs",
            "/docs"
        )
        .is_err());
        assert!(grants_and_boundaries(
            "DOCSET GRANTS ATTRIBUTES PATH TARGET\ndocs ro unrecognized /docs -\n",
            "docs",
            "/docs"
        )
        .is_err());
    }

    #[test]
    fn rejects_unbounded_paths_and_filters() {
        assert!(!safe_relative(&"x".repeat(513)));
        let manifest = serde_json::json!({"docsets":{"docs":{"projection":{"store":"git/example/team/repo", "include":["x".repeat(129)]}}}});
        assert!(projection(&serde_json::to_vec(&manifest).unwrap(), "/docs", None).is_err());
    }
}
