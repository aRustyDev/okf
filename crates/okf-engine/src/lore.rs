use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LoreError {
    #[error("{0}")]
    Invalid(String),
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("unknown or unavailable docset root {0}")]
    Unavailable(String),
    #[error("unsupported projected docset {0}")]
    UnsupportedProjection(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Mount {
    pub docset: String,
    pub source: PathBuf,
    pub display: String,
    /// Pinned source identity for projected Git views.
    #[serde(skip)]
    pub(crate) secure_identity: Option<crate::safe_fs::Identity>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Diagnostic {
    pub kind: String,
    pub docset: String,
    pub display: String,
}

/// All boundaries are retained even when a docset is unavailable to the caller.
#[derive(Debug, Clone)]
pub struct Lore {
    pub mounts: Vec<Mount>,
    pub diagnostics: Vec<Diagnostic>,
    aliases: BTreeMap<String, String>,
    boundaries: BTreeMap<String, String>,
    projections: BTreeSet<String>,
    filters: BTreeMap<String, ProjectionFilter>,
    visible: Option<BTreeSet<String>>,
}

#[derive(Debug, Clone)]
struct ProjectionFilter {
    include: Vec<String>,
    exclude: Vec<String>,
}

fn patterns(value: Option<&Value>, field: &str) -> Result<Vec<String>, LoreError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let values = value
        .as_array()
        .ok_or_else(|| LoreError::Invalid(format!("projection {field} must be an array")))?;
    values
        .iter()
        .map(|value| {
            let pattern = value.as_str().ok_or_else(|| {
                LoreError::Invalid(format!("projection {field} must contain strings"))
            })?;
            // Only well-defined recursive and simple globs are supported. Rejecting
            // other syntax prevents a filter from accidentally exposing extra files.
            if pattern.is_empty()
                || pattern.starts_with('/')
                || pattern.contains('\\')
                || pattern.contains(['[', ']', '{', '}'])
                || pattern.split('/').any(|part| {
                    part == "."
                        || part == ".."
                        || part.is_empty()
                        || (part.contains("**") && part != "**")
                })
            {
                return Err(LoreError::Invalid(format!(
                    "unsupported projection glob {pattern:?}"
                )));
            }
            Ok(pattern.to_owned())
        })
        .collect()
}

/// Glob over a slash-separated, UTF-8 relative path. `**/` also matches zero
/// directories, and other wildcards never cross a slash.
fn matches_glob(pattern: &str, path: &str) -> bool {
    fn segment(pattern: &str, path: &str) -> bool {
        let p: Vec<char> = pattern.chars().collect();
        let s: Vec<char> = path.chars().collect();
        let mut dp = vec![vec![false; s.len() + 1]; p.len() + 1];
        dp[p.len()][s.len()] = true;
        for i in (0..p.len()).rev() {
            for j in (0..=s.len()).rev() {
                dp[i][j] = if p[i] == '*' {
                    dp[i + 1][j] || (j < s.len() && dp[i][j + 1])
                } else {
                    j < s.len() && (p[i] == '?' || p[i] == s[j]) && dp[i + 1][j + 1]
                };
            }
        }
        dp[0][0]
    }
    let p: Vec<&str> = pattern.split('/').collect();
    let s: Vec<&str> = path.split('/').collect();
    let mut dp = vec![vec![false; s.len() + 1]; p.len() + 1];
    dp[p.len()][s.len()] = true;
    for i in (0..p.len()).rev() {
        for j in (0..=s.len()).rev() {
            dp[i][j] = if p[i] == "**" {
                dp[i + 1][j] || (j < s.len() && dp[i][j + 1])
            } else {
                j < s.len() && segment(p[i], s[j]) && dp[i + 1][j + 1]
            };
        }
    }
    dp[0][0]
}

/// Apply the same validated projection filter used by local Git views.
pub fn projection_includes(
    spec: &serde_json::Map<String, Value>,
    path: &str,
) -> Result<bool, LoreError> {
    let include = patterns(spec.get("include"), "include")?;
    let exclude = patterns(spec.get("exclude"), "exclude")?;
    Ok(
        (include.is_empty() || include.iter().any(|p| matches_glob(p, path)))
            && !exclude.iter().any(|p| matches_glob(p, path)),
    )
}

fn git_checkout(path: &Path) -> Result<PathBuf, LoreError> {
    let root = fs::canonicalize(path).map_err(|source| LoreError::Io {
        path: path.to_owned(),
        source,
    })?;
    let output = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["rev-parse", "--show-toplevel"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|source| LoreError::Io {
            path: root.clone(),
            source,
        })?;
    let reported = std::str::from_utf8(&output.stdout)
        .ok()
        .map(str::trim)
        .map(PathBuf::from)
        .and_then(|path| fs::canonicalize(path).ok());
    if !output.status.success() || reported.as_ref() != Some(&root) {
        return Err(LoreError::Invalid(format!(
            "projected Git store is not a checkout root: {}",
            root.display()
        )));
    }
    Ok(root)
}

fn display_path(value: &str) -> Result<String, LoreError> {
    if !value.starts_with('/')
        || value.contains('\\')
        || value.contains("//")
        || (value != "/" && value.ends_with('/'))
        || value.split('/').any(|part| part == "." || part == "..")
    {
        return Err(LoreError::Invalid(format!(
            "invalid display path {value:?}"
        )));
    }
    Ok(value.to_owned())
}

fn contains(root: &str, path: &str) -> bool {
    root == "/"
        || path == root
        || path
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn local_source(root: &Path, source: &str) -> Result<PathBuf, LoreError> {
    if source.is_empty() || source.contains('\\') {
        return Err(LoreError::Invalid(format!(
            "invalid source path {source:?}"
        )));
    }
    let mut result = root.to_path_buf();
    for part in Path::new(source.trim_start_matches('/')).components() {
        match part {
            Component::Normal(name) => {
                result.push(name);
                let metadata = fs::symlink_metadata(&result).map_err(|source| LoreError::Io {
                    path: result.clone(),
                    source,
                })?;
                if metadata.file_type().is_symlink() {
                    return Err(LoreError::Invalid(format!(
                        "source traverses symlink {}",
                        result.display()
                    )));
                }
            }
            Component::CurDir => {}
            _ => return Err(LoreError::Invalid(format!("source leaves root: {source}"))),
        }
    }
    if !result.is_dir() {
        return Err(LoreError::Invalid(format!(
            "source is not a directory: {}",
            result.display()
        )));
    }
    Ok(result)
}

fn claim(map: &mut BTreeMap<String, String>, path: String, owner: &str) -> Result<(), LoreError> {
    if let Some(existing) = map.get(&path) {
        return Err(LoreError::Invalid(format!(
            "display root {path:?} belongs to both {existing} and {owner}"
        )));
    }
    map.insert(path, owner.to_owned());
    Ok(())
}

impl Lore {
    pub fn load(
        path: &Path,
        source_root: Option<&Path>,
        visible: Option<BTreeSet<String>>,
    ) -> Result<Self, LoreError> {
        Self::load_with_git_stores(path, source_root, visible, &BTreeMap::new())
    }

    /// Load explicitly mapped Git checkouts without network or OpenLore sync.
    pub fn load_with_git_stores(
        path: &Path,
        source_root: Option<&Path>,
        visible: Option<BTreeSet<String>>,
        git_stores: &BTreeMap<String, PathBuf>,
    ) -> Result<Self, LoreError> {
        let bytes = fs::read(path).map_err(|source| LoreError::Io {
            path: path.into(),
            source,
        })?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|e| LoreError::Invalid(format!("{}: {e}", path.display())))?;
        let docsets = value
            .get("docsets")
            .and_then(Value::as_object)
            .ok_or_else(|| LoreError::Invalid("lore.json must contain a docsets object".into()))?;
        let visible =
            crate::access::guest_scope(&value, docsets, visible).map_err(LoreError::Invalid)?;
        let default_root = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let requested_root = source_root.unwrap_or(default_root);
        let root = fs::canonicalize(requested_root).map_err(|source| LoreError::Io {
            path: requested_root.into(),
            source,
        })?;
        let mut mounts = Vec::new();
        let mut aliases = BTreeMap::new();
        let mut boundaries = BTreeMap::new();
        let mut projections = BTreeSet::new();
        let mut filters = BTreeMap::new();
        let mut diagnostics = Vec::new();
        for (name, raw) in docsets {
            let spec = raw
                .as_object()
                .ok_or_else(|| LoreError::Invalid(format!("docset {name} must be an object")))?;
            let projection = spec.get("projection").is_some_and(|value| !value.is_null());
            let configured = if let Some(proj) = spec.get("projection").and_then(Value::as_object) {
                let store = proj.get("store").and_then(Value::as_str);
                let allowed = visible.as_ref().is_none_or(|v| v.contains(name));
                match store.and_then(|s| git_stores.get(s).map(|path| (s, path))) {
                    Some((store, path)) if allowed => {
                        if !store.starts_with("git/")
                            || store
                                .split('/')
                                .any(|part| part.is_empty() || part == "." || part == "..")
                            || store.contains('\\')
                        {
                            return Err(LoreError::Invalid(format!(
                                "invalid projected Git store {store:?}"
                            )));
                        }
                        if proj.keys().any(|key| {
                            !["store", "subpath", "include", "exclude"].contains(&key.as_str())
                        }) {
                            return Err(LoreError::Invalid(format!(
                                "unsupported projection option in {name}"
                            )));
                        }
                        let root = git_checkout(path)?;
                        let source = match proj.get("subpath") {
                            None => root,
                            Some(Value::String(subpath)) if !Path::new(subpath).is_absolute() => {
                                local_source(&root, subpath)?
                            }
                            _ => {
                                return Err(LoreError::Invalid(format!(
                                    "invalid projection subpath in {name}"
                                )));
                            }
                        };
                        Some((
                            source,
                            ProjectionFilter {
                                include: patterns(proj.get("include"), "include")?,
                                exclude: patterns(proj.get("exclude"), "exclude")?,
                            },
                        ))
                    }
                    _ => None,
                }
            } else {
                None
            };
            let paths = match spec.get("paths") {
                Some(Value::Array(paths)) if !paths.is_empty() => paths.clone(),
                None if projection => vec![Value::String(format!("/{name}"))],
                Some(Value::Array(paths)) if projection && paths.is_empty() => {
                    vec![Value::String(format!("/{name}"))]
                }
                _ => return Err(LoreError::Invalid(format!("docset {name} requires paths"))),
            };
            let mut first = None;
            if projection && configured.is_some() && paths.len() != 1 {
                return Err(LoreError::Invalid(format!(
                    "projected docset {name} must have exactly one display path"
                )));
            }
            for entry in paths {
                let (source, display) = match entry {
                    Value::String(value) => (value.clone(), value),
                    Value::Object(_) if projection && configured.is_some() => {
                        return Err(LoreError::Invalid(format!(
                            "projected docset {name} cannot use a mapped path"
                        )));
                    }
                    Value::Object(map) if map.len() == 1 => {
                        let (key, value) = map.into_iter().next().unwrap();
                        let value = value
                            .as_str()
                            .ok_or_else(|| {
                                LoreError::Invalid(format!("invalid mapping for {name}"))
                            })?
                            .to_owned();
                        (key, value)
                    }
                    _ => return Err(LoreError::Invalid(format!("invalid path entry for {name}"))),
                };
                let display = display_path(&display)?;
                claim(&mut boundaries, display.clone(), name)?;
                first.get_or_insert_with(|| display.clone());
                if let Some((source, filter)) = &configured {
                    filters.insert(display.clone(), filter.clone());
                    mounts.push(Mount {
                        docset: name.clone(),
                        source: source.clone(),
                        display,
                        secure_identity: Some(
                            crate::safe_fs::SecureRoot::open(source, None)
                                .and_then(|root| root.identity())
                                .map_err(|source_error| LoreError::Io {
                                    path: source.clone(),
                                    source: source_error,
                                })?,
                        ),
                    });
                } else if projection {
                    projections.insert(display);
                } else if visible.as_ref().is_none_or(|set| set.contains(name)) {
                    mounts.push(Mount {
                        docset: name.clone(),
                        source: local_source(&root, &source)?,
                        display,
                        secure_identity: None,
                    });
                }
            }
            let first = first.expect("nonempty paths");
            if projection
                && configured.is_none()
                && visible
                    .as_ref()
                    .is_none_or(|allowed| allowed.contains(name))
            {
                diagnostics.push(Diagnostic {
                    kind: "unsupported_projection".into(),
                    docset: name.clone(),
                    display: first.clone(),
                });
            }
            if let Some(entries) = spec.get("aliases") {
                let entries = entries.as_array().ok_or_else(|| {
                    LoreError::Invalid(format!("aliases for {name} must be an array"))
                })?;
                for entry in entries {
                    let alias =
                        display_path(entry.as_str().ok_or_else(|| {
                            LoreError::Invalid(format!("invalid alias for {name}"))
                        })?)?;
                    claim(&mut boundaries, alias.clone(), name)?;
                    aliases.insert(alias, first.clone());
                }
            }
        }
        // An alias may be nested in a broader mount, but must not cover any root or alias.
        for alias in aliases.keys() {
            if boundaries
                .keys()
                .any(|path| path != alias && contains(alias, path))
            {
                return Err(LoreError::Invalid(format!(
                    "alias {alias} overlaps another root"
                )));
            }
        }
        mounts.sort_by(|a, b| a.display.cmp(&b.display));
        Ok(Self {
            mounts,
            diagnostics,
            aliases,
            boundaries,
            projections,
            filters,
            visible,
        })
    }

    pub fn canonical_display(&self, path: &str) -> String {
        let alias = self
            .aliases
            .iter()
            .filter(|(alias, _)| contains(alias, path))
            .max_by_key(|(alias, _)| alias.len());
        match alias {
            Some((alias, root)) => {
                let suffix = &path[alias.len()..];
                if root == "/" && suffix.is_empty() {
                    "/".into()
                } else {
                    format!("{}{}", root.trim_end_matches('/'), suffix)
                }
            }
            None => path.to_owned(),
        }
    }

    fn owning_boundary(&self, path: &str) -> Option<(&str, &str)> {
        let path = self.canonical_display(path);
        self.boundaries
            .iter()
            .filter(|(root, _)| !self.aliases.contains_key(*root) && contains(root, &path))
            .max_by_key(|(root, _)| root.len())
            .map(|(root, name)| (root.as_str(), name.as_str()))
    }

    pub fn owner(&self, path: &str) -> Option<&str> {
        self.owning_boundary(path).map(|(_, name)| name)
    }

    /// Return the most specific canonical root, including hidden boundaries.
    pub fn owner_root(&self, path: &str) -> Option<&str> {
        self.owning_boundary(path).map(|(root, _)| root)
    }

    pub fn resolve(&self, selector: &str) -> Result<&Mount, LoreError> {
        let display = self.canonical_display(selector.strip_prefix("lore:").unwrap_or(selector));
        if self.projections.contains(&display) {
            if self.visible.as_ref().is_some_and(|visible| {
                self.boundaries
                    .get(&display)
                    .is_none_or(|owner| !visible.contains(owner))
            }) {
                return Err(LoreError::Unavailable(selector.to_owned()));
            }
            return Err(LoreError::UnsupportedProjection(selector.to_owned()));
        }
        self.mounts
            .iter()
            .find(|mount| {
                mount.display == display
                    && self
                        .visible
                        .as_ref()
                        .is_none_or(|v| v.contains(&mount.docset))
            })
            .ok_or_else(|| LoreError::Unavailable(selector.to_owned()))
    }

    pub fn visible_mounts(&self) -> impl Iterator<Item = &Mount> {
        self.mounts.iter().filter(|mount| {
            self.visible
                .as_ref()
                .is_none_or(|v| v.contains(&mount.docset))
        })
    }

    /// Open a pinned projected mount without following any path symlinks.
    pub fn secure_root(
        &self,
        mount: &Mount,
    ) -> std::io::Result<Option<crate::safe_fs::SecureRoot>> {
        mount
            .secure_identity
            .map(|identity| crate::safe_fs::SecureRoot::open(&mount.source, Some(identity)))
            .transpose()
    }

    /// Return eligible paths without following symlinks or crossing ownership boundaries.
    pub fn files(&self, mount: &Mount) -> Result<Vec<PathBuf>, LoreError> {
        if !self.visible_mounts().any(|candidate| candidate == mount) {
            return Err(LoreError::Unavailable(mount.display.clone()));
        }
        if let Some(root) = self.secure_root(mount).map_err(|source| LoreError::Io {
            path: mount.source.clone(),
            source,
        })? {
            let files = root
                .walk(|relative| {
                    let display = format!(
                        "{}/{}",
                        mount.display.trim_end_matches('/'),
                        relative.to_string_lossy().replace('\\', "/")
                    );
                    !self.aliases.keys().any(|alias| contains(alias, &display))
                        && self.owning_boundary(&display).map(|(root, _)| root)
                            == Some(mount.display.as_str())
                })
                .map_err(|source| LoreError::Io {
                    path: mount.source.clone(),
                    source,
                })?;
            let filter = self
                .filters
                .get(&mount.display)
                .expect("projected mount filter");
            let mut selected = Vec::new();
            for relative in files {
                let path = relative
                    .to_str()
                    .ok_or_else(|| {
                        LoreError::Invalid(format!(
                            "non-UTF-8 projected path {}",
                            relative.display()
                        ))
                    })?
                    .replace('\\', "/");
                if (filter.include.is_empty()
                    || filter.include.iter().any(|p| matches_glob(p, &path)))
                    && !filter.exclude.iter().any(|p| matches_glob(p, &path))
                {
                    selected.push(relative);
                }
            }
            return Ok(selected);
        }
        let mut result = Vec::new();
        let mut pending = vec![mount.source.clone()];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(&dir).map_err(|source| LoreError::Io {
                path: dir.clone(),
                source,
            })? {
                let entry = entry.map_err(|source| LoreError::Io {
                    path: dir.clone(),
                    source,
                })?;
                let name = entry.file_name();
                if name.to_string_lossy().starts_with('.') {
                    continue;
                }
                let path = entry.path();
                let kind = entry.file_type().map_err(|source| LoreError::Io {
                    path: path.clone(),
                    source,
                })?;
                if kind.is_symlink() {
                    continue;
                }
                let relative = path.strip_prefix(&mount.source).expect("walk inside mount");
                let display = format!(
                    "{}/{}",
                    mount.display.trim_end_matches('/'),
                    relative.to_string_lossy().replace('\\', "/")
                );
                if self.aliases.keys().any(|alias| contains(alias, &display))
                    || self.owning_boundary(&display).map(|(root, _)| root)
                        != Some(mount.display.as_str())
                {
                    continue;
                }
                if kind.is_dir() {
                    pending.push(path);
                } else if kind.is_file() {
                    let allowed = if let Some(filter) = self.filters.get(&mount.display) {
                        let relative_string = relative
                            .to_str()
                            .ok_or_else(|| {
                                LoreError::Invalid(format!(
                                    "non-UTF-8 projected path {}",
                                    relative.display()
                                ))
                            })?
                            .replace('\\', "/");
                        (filter.include.is_empty()
                            || filter
                                .include
                                .iter()
                                .any(|p| matches_glob(p, &relative_string)))
                            && !filter
                                .exclude
                                .iter()
                                .any(|p| matches_glob(p, &relative_string))
                    } else {
                        true
                    };
                    if allowed {
                        result.push(relative.to_path_buf());
                    }
                }
            }
        }
        result.sort();
        Ok(result)
    }
}
