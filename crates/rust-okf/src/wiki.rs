//! Read-only bridge between Git source paths and provenance in an OKF wiki.
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use okf_engine::graph::{Graph, Reference};
use serde_json::{json, Value};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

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

/// Translate the remote shapes Roteiro renders to its credential-free web root.
pub(crate) fn web_root(remote: &str) -> Option<String> {
    let remote = remote.trim();
    let hostpath = if let Some(rest) = remote.strip_prefix("git@") {
        rest.replacen(':', "/", 1)
    } else {
        let rest = remote
            .strip_prefix("ssh://")
            .or_else(|| remote.strip_prefix("https://"))
            .or_else(|| remote.strip_prefix("http://"))?;
        rest.rsplit_once('@').map_or(rest, |(_, r)| r).to_string()
    };
    let hostpath = hostpath.trim_end_matches('/');
    let hostpath = hostpath.strip_suffix(".git").unwrap_or(hostpath);
    if hostpath.split('/').filter(|s| !s.is_empty()).count() < 2
        || hostpath.contains(['?', '#', '\\'])
    {
        return None;
    }
    Some(format!("https://{hostpath}"))
}

fn safe_path(path: &str) -> Result<&str> {
    if path.is_empty()
        || path.contains('\\')
        || Path::new(path)
            .components()
            .any(|p| !matches!(p, Component::Normal(_)))
    {
        return Err(format!("expected a repository-relative path: {path}").into());
    }
    Ok(path)
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

fn source_path(reference: &Reference, root: Option<&str>) -> Option<(String, Option<String>)> {
    let raw = reference.raw.as_str();
    let url = root.and_then(|root| {
        let rest = raw.strip_prefix(root)?;
        let rest = rest
            .strip_prefix("/-/blob/")
            .or_else(|| rest.strip_prefix("/blob/"))?;
        let (commit, url_path) = rest.split_once('/')?;
        if !commit.is_empty() && commit.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some((percent_decode(url_path)?, Some(commit.to_owned())));
        }
        None
    });
    // Legacy Roteiro links used repository-root paths; never reinterpret a link
    // that resolved to an actual bundle file.
    url.or_else(|| {
        (reference.resolution == "unresolved")
            .then(|| percent_decode(raw.trim_start_matches('/')).map(|path| (path, None)))
            .flatten()
    })
}

fn remote_root(repo: &Path, override_remote: Option<&str>) -> Result<Option<String>> {
    if let Some(remote) = override_remote {
        return web_root(remote)
            .map(Some)
            .ok_or_else(|| "invalid Git web remote".into());
    }
    let remotes = git(repo, &["remote"])?;
    if !std::str::from_utf8(&remotes)?
        .lines()
        .any(|name| name == "origin")
    {
        return Ok(None);
    }
    let url = git(repo, &["remote", "get-url", "origin"])?;
    Ok(web_root(std::str::from_utf8(&url)?))
}

fn repository_root(repo: &Path) -> Result<std::path::PathBuf> {
    let root = git(repo, &["rev-parse", "--show-toplevel"])?;
    Ok(Path::new(std::str::from_utf8(&root)?.trim_end_matches(['\r', '\n'])).canonicalize()?)
}

type SourceOccurrences<'a> = BTreeMap<&'a str, Vec<(&'a Reference, Option<String>)>>;
type Incoming<'a> = BTreeMap<&'a str, BTreeMap<&'a str, Vec<&'a Reference>>>;

/// Build the source and reverse-edge lookups once for all paths in a query.
struct Prepared<'a> {
    repo: PathBuf,
    head: String,
    remote: Option<String>,
    sources: BTreeMap<String, SourceOccurrences<'a>>,
    incoming: Incoming<'a>,
}

impl<'a> Prepared<'a> {
    fn new(graph: &'a Graph, repo: PathBuf, remote: Option<&str>) -> Result<Self> {
        let head = String::from_utf8(git(&repo, &["rev-parse", "--verify", "HEAD^{commit}"])?)?
            .trim()
            .to_owned();
        let remote = remote_root(&repo, remote)?;
        let concepts: BTreeSet<&str> = graph
            .nodes
            .iter()
            .filter(|n| n.kind == "concept")
            .map(|n| n.path.as_str())
            .collect();
        let mut sources = BTreeMap::<String, SourceOccurrences<'a>>::new();
        let mut incoming = Incoming::new();
        for reference in &graph.references {
            if !concepts.contains(reference.source.as_str()) {
                continue;
            }
            if reference.kind == "source" || reference.kind == "resource" {
                if let Some((path, commit)) = source_path(reference, remote.as_deref()) {
                    sources
                        .entry(path)
                        .or_default()
                        .entry(&reference.source)
                        .or_default()
                        .push((reference, commit));
                }
            }
            if let Some(target) = reference.target.as_deref().filter(|t| concepts.contains(t)) {
                incoming
                    .entry(target)
                    .or_default()
                    .entry(&reference.source)
                    .or_default()
                    .push(reference);
            }
        }
        Ok(Self {
            repo,
            head,
            remote,
            sources,
            incoming,
        })
    }

    fn report(&self, path: &str, transitive: bool) -> Value {
        let matches = self.sources.get(path);
        let direct = matches.into_iter().flat_map(|matches| matches.iter()).map(|(concept, occurrences)| {
            let occurrences = occurrences.iter().map(|(reference, commit)| {
                let at_head = commit.as_ref().map(|c| c == &self.head);
                json!({"kind": reference.kind, "resource": reference.raw, "span": reference.span, "commit":commit, "at_head":at_head})
            }).collect::<Vec<_>>();
            json!({"concept":concept,"occurrences":occurrences})
        }).collect::<Vec<_>>();
        let mut visited = matches
            .into_iter()
            .flat_map(|m| m.keys())
            .map(|p| (*p).to_owned())
            .collect::<BTreeSet<_>>();
        let mut queue = visited
            .iter()
            .map(|key| (key.clone(), Vec::<Value>::new()))
            .collect::<VecDeque<_>>();
        let mut dependents = Vec::new();
        while let Some((target, witness)) = queue.pop_front() {
            if !transitive && !witness.is_empty() {
                continue;
            }
            for (source, occurrences) in self.incoming.get(target.as_str()).into_iter().flatten() {
                if !visited.insert((*source).to_owned()) {
                    continue;
                }
                let mut next =
                    vec![json!({"source":source,"target":target,"occurrences":occurrences})];
                next.extend(witness.clone());
                dependents.push(json!({"concept":source,"distance":next.len(),"witness":next}));
                queue.push_back(((*source).to_owned(), next));
            }
        }
        json!({"repository":self.repo,"source_path":path,"remote":self.remote,"head":self.head,"direct":direct,"dependents":dependents,"transitive":transitive})
    }
}

/// Find explicit provenance claims for a source path and optionally traverse
/// incoming concept references. No file, symbol, or dependency is inferred.
pub fn source(
    graph: &Graph,
    repo: &Path,
    path: &str,
    remote: Option<&str>,
    transitive: bool,
) -> Result<Value> {
    let path = safe_path(path)?;
    Ok(Prepared::new(graph, repository_root(repo)?, remote)?.report(path, transitive))
}

/// Map Git changes to explicit wiki provenance. Deletions and renames query
/// both old and new paths; the report does not infer matches for missing claims.
pub fn changed(
    graph: &Graph,
    repo: &Path,
    base: &str,
    remote: Option<&str>,
    transitive: bool,
) -> Result<Value> {
    let repo = repository_root(repo)?;
    let commit = String::from_utf8(git(
        &repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ],
    )?)?
    .trim()
    .to_owned();
    let diff = git(
        &repo,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--name-status",
            "-z",
            "--find-renames",
            &commit,
            "--",
            ".",
        ],
    )?;
    let mut fields = diff.split(|b| *b == 0).filter(|b| !b.is_empty());
    let mut changes = Vec::<(String, Option<String>, Option<String>)>::new();
    while let Some(status) = fields.next() {
        let status = std::str::from_utf8(status)?.to_owned();
        let first = std::str::from_utf8(fields.next().ok_or("truncated Git diff")?)?.to_owned();
        safe_path(&first)?;
        let (old, new) = if status.starts_with('R') || status.starts_with('C') {
            let second =
                std::str::from_utf8(fields.next().ok_or("truncated Git diff")?)?.to_owned();
            safe_path(&second)?;
            (Some(first), Some(second))
        } else if status.starts_with('A') {
            (None, Some(first))
        } else if status.starts_with('D') {
            (Some(first), None)
        } else {
            (Some(first.clone()), Some(first))
        };
        changes.push((status, old, new));
    }
    let untracked = git(
        &repo,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            ".",
        ],
    )?;
    for path in untracked.split(|b| *b == 0).filter(|b| !b.is_empty()) {
        let path = std::str::from_utf8(path)?.to_owned();
        safe_path(&path)?;
        changes.push(("untracked".into(), None, Some(path)));
    }
    changes.sort();
    let paths = changes
        .iter()
        .flat_map(|(_, old, new)| old.iter().chain(new.iter()))
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut results = Vec::new();
    if !paths.is_empty() {
        let prepared = Prepared::new(graph, repo, remote)?;
        for path in paths {
            results.push(prepared.report(&path, transitive));
        }
    }
    Ok(
        json!({"base_commit":commit,"changes":changes.into_iter().map(|(status,old,new)| json!({"status":status,"old_path":old,"new_path":new})).collect::<Vec<_>>(),"sources":results}),
    )
}
