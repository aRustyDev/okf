//! Git changes and reverse dependencies, compared against both source snapshots.
use okf_engine::graph::{Graph, Reference};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
#[derive(Debug, Clone)]
struct Change {
    status: String,
    old: Option<String>,
    new: Option<String>,
}
fn git(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        )
        .into());
    }
    Ok(out.stdout)
}
fn text(bytes: &[u8]) -> Result<&str> {
    Ok(std::str::from_utf8(bytes).map_err(|_| "Git paths must be UTF-8")?)
}
fn safe_relative(path: &str) -> Result<&Path> {
    let path = Path::new(path);
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("unsafe Git path".into());
    }
    Ok(path)
}
fn relative(path: &str, prefix: &str) -> Option<String> {
    if prefix.is_empty() {
        return Some(path.to_owned());
    }
    path.strip_prefix(prefix)?
        .strip_prefix('/')
        .map(str::to_owned)
}
fn changes(repo: &Path, prefix: &str, base: &str) -> Result<Vec<Change>> {
    let pathspec = if prefix.is_empty() { "." } else { prefix };
    let diff = git(
        repo,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--name-status",
            "-z",
            "--find-renames",
            base,
            "--",
            pathspec,
        ],
    )?;
    let mut tokens = diff
        .split(|byte| *byte == 0)
        .filter(|token| !token.is_empty());
    let mut result = Vec::new();
    while let Some(status) = tokens.next() {
        let status = text(status)?;
        let first = text(tokens.next().ok_or("truncated Git diff")?)?;
        let is_pair = status.starts_with('R') || status.starts_with('C');
        let second = if is_pair {
            Some(text(tokens.next().ok_or("truncated Git diff")?)?)
        } else {
            None
        };
        let first = relative(first, prefix);
        let second = second.and_then(|path| relative(path, prefix));
        let (old, new) = if is_pair {
            (first, second)
        } else if status.starts_with('A') {
            (None, first)
        } else if status.starts_with('D') {
            (first, None)
        } else {
            (first.clone(), first)
        };
        if old.is_some() || new.is_some() {
            result.push(Change {
                status: status.to_owned(),
                old,
                new,
            });
        }
    }
    let untracked = git(
        repo,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            pathspec,
        ],
    )?;
    for path in untracked
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        if let Some(path) = relative(text(path)?, prefix) {
            result.push(Change {
                status: "untracked".into(),
                old: None,
                new: Some(path),
            });
        }
    }
    result.sort_by(|a, b| (&a.old, &a.new, &a.status).cmp(&(&b.old, &b.new, &b.status)));
    Ok(result)
}
fn load_base(repo: &Path, prefix: &str, base: &str, directory: &Path) -> Result<Graph> {
    let pathspec = if prefix.is_empty() { "." } else { prefix };
    let tree = git(
        repo,
        &["ls-tree", "-r", "-z", "--full-tree", base, "--", pathspec],
    )?;
    for record in tree
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        let separator = record
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or("invalid Git tree entry")?;
        let (header, name) = record.split_at(separator);
        let name = &name[1..];
        let mut parts = text(header)?.split_whitespace();
        let mode = parts.next().ok_or("missing Git mode")?;
        let kind = parts.next().ok_or("missing Git kind")?;
        let oid = parts.next().ok_or("missing Git object")?;
        if kind != "blob" || !matches!(mode, "100644" | "100755") {
            continue;
        }
        let Some(path) = relative(text(name)?, prefix) else {
            continue;
        };
        let path = safe_relative(&path)?;
        if path
            .components()
            .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
        {
            continue;
        }
        let destination = directory.join(path);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(destination, git(repo, &["cat-file", "blob", oid])?)?;
    }
    Ok(Graph::load(directory)?)
}
/// Analyze tracked and untracked changes from a commit to the working tree.
/// Witnesses retain their snapshot and original reference occurrences.
pub fn affected(bundle: &Path, revision: &str) -> Result<Value> {
    let bundle = fs::canonicalize(bundle)?;
    let repo = PathBuf::from(text(&git(&bundle, &["rev-parse", "--show-toplevel"])?)?.trim());
    let repo = fs::canonicalize(repo)?;
    let prefix = bundle
        .strip_prefix(&repo)
        .map_err(|_| "bundle is outside the Git repository")?
        .to_str()
        .ok_or("bundle path must be UTF-8")?
        .replace('\\', "/");
    let commit = text(&git(
        &repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ],
    )?)?
    .trim()
    .to_owned();
    let changed = changes(&repo, &prefix, &commit)?;
    let temporary = tempfile::tempdir()?;
    let base_graph = load_base(&repo, &prefix, &commit, temporary.path())?;
    let work_graph = Graph::load(&bundle)?;
    let renames: BTreeMap<String, String> = changed
        .iter()
        .filter(|c| c.status.starts_with('R'))
        .filter_map(|c| Some((c.old.clone()?, c.new.clone()?)))
        .collect();
    let work_concepts: BTreeSet<&str> = work_graph
        .nodes
        .iter()
        .filter(|n| n.kind == "concept")
        .map(|n| n.path.as_str())
        .collect();
    let mut results: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (index, change) in changed.iter().enumerate() {
        for (side, graph, target) in [
            ("base", &base_graph, change.old.as_deref()),
            ("working", &work_graph, change.new.as_deref()),
        ] {
            let Some(target) = target else {
                continue;
            };
            let concepts: BTreeSet<&str> = graph
                .nodes
                .iter()
                .filter(|n| n.kind == "concept")
                .map(|n| n.path.as_str())
                .collect();
            let mut visited = BTreeSet::new();
            let mut queue = VecDeque::from([(target.to_owned(), Vec::<Value>::new())]);
            while let Some((path, witness)) = queue.pop_front() {
                if !visited.insert(path.clone()) {
                    continue;
                }
                if concepts.contains(path.as_str()) {
                    let report_path = if side == "base" {
                        renames.get(&path).cloned().unwrap_or_else(|| path.clone())
                    } else {
                        path.clone()
                    };
                    results.entry(report_path).or_default().push(json!({"change":index, "snapshot":side, "changed_path":target, "distance":witness.len(), "witness":witness}));
                }
                let mut incoming: BTreeMap<&str, Vec<&Reference>> = BTreeMap::new();
                for edge in graph.references.iter().filter(|edge| {
                    edge.target.as_deref() == Some(path.as_str())
                        && concepts.contains(edge.source.as_str())
                }) {
                    incoming.entry(&edge.source).or_default().push(edge);
                }
                for (source, occurrences) in incoming {
                    if visited.contains(source) {
                        continue;
                    }
                    let mut steps = witness.clone();
                    steps.push(
                        json!({"source": source, "target": path, "occurrences": occurrences}),
                    );
                    queue.push_back((source.to_owned(), steps));
                }
            }
        }
    }
    let impacted: Vec<Value> = results.into_iter().map(|(path, reasons)| json!({"exists_in_worktree":work_concepts.contains(path.as_str()), "path":path, "reasons":reasons})).collect();
    let changed: Vec<Value> = changed
        .into_iter()
        .map(|change| json!({"status":change.status,"old_path":change.old,"new_path":change.new}))
        .collect();
    Ok(json!({"base_commit":commit, "changes":changed, "affected":impacted}))
}
