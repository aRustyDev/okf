use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use figment::{Figment, providers::Serialized};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("{path}: {message}")]
    Invalid { path: PathBuf, message: String },
    #[error("configuration: {0}")]
    Merge(String),
}

#[derive(Debug, Default, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct LoreSettings {
    pub file: Option<PathBuf>,
    pub source_root: Option<PathBuf>,
    pub visible_docsets: Option<Vec<String>>,
    /// Explicit local checkout roots keyed by OpenLore Git store name.
    #[serde(default)]
    pub git_stores: BTreeMap<String, PathBuf>,
}

#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct Settings {
    pub context: Option<String>,
    #[serde(default)]
    pub bundles: BTreeMap<String, String>,
    #[serde(default)]
    pub lore: LoreSettings,
    #[serde(default)]
    pub lint: BTreeMap<String, Value>,
    #[serde(default)]
    pub serve: BTreeMap<String, Value>,
    #[serde(default)]
    pub model: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Origin {
    pub source: String,
    pub value: Value,
}

#[derive(Debug, Clone)]
pub struct EffectiveConfig {
    pub settings: Settings,
    pub workspace: Option<PathBuf>,
    pub git_root: Option<PathBuf>,
    /// Values are ordered from lowest to highest priority.
    pub origins: BTreeMap<String, Vec<Origin>>,
}

fn git_root(start: &Path) -> Option<PathBuf> {
    let output = Command::new("git")
        .arg("-C")
        .arg(start)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(PathBuf::from(String::from_utf8(output.stdout).ok()?.trim()))
}

fn workspace_root(start: &Path, git_root: Option<&Path>) -> Option<PathBuf> {
    for directory in start.ancestors() {
        if [
            ".okf.toml",
            ".config/okf.toml",
            ".agents/knowledge/config.toml",
            "lore.json",
        ]
        .iter()
        .any(|name| directory.join(name).is_file())
        {
            return Some(directory.to_path_buf());
        }
        if Some(directory) == git_root {
            break;
        }
    }
    git_root.map(Path::to_path_buf)
}

fn record(origins: &mut BTreeMap<String, Vec<Origin>>, prefix: &str, value: &Value, source: &str) {
    if let Value::Object(map) = value {
        for (key, value) in map {
            let key = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            record(origins, &key, value, source);
        }
    } else {
        origins.entry(prefix.to_owned()).or_default().push(Origin {
            source: source.to_owned(),
            value: value.clone(),
        });
    }
}

fn anchor_path(value: &mut Value, key: &str, anchor: &Path) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    let Some(Value::String(path)) = object.get_mut(key) else {
        return;
    };
    if !path.starts_with("lore:") && !path.starts_with('@') && Path::new(path).is_relative() {
        *path = anchor.join(&*path).to_string_lossy().into_owned();
    }
}

fn anchor_values(value: &mut Value, anchor: &Path) {
    anchor_path(value, "context", anchor);
    if let Some(lore) = value.get_mut("lore") {
        anchor_path(lore, "file", anchor);
        anchor_path(lore, "source_root", anchor);
        if let Some(Value::Object(stores)) = lore.get_mut("git_stores") {
            for path in stores.values_mut() {
                if let Value::String(path) = path
                    && Path::new(path).is_relative()
                {
                    *path = anchor.join(&*path).to_string_lossy().into_owned();
                }
            }
        }
    }
    if let Some(model) = value.get_mut("model") {
        anchor_path(model, "path", anchor);
        anchor_path(model, "extensions_dir", anchor);
    }
    if let Some(Value::Object(bundles)) = value.get_mut("bundles") {
        for value in bundles.values_mut() {
            if let Value::String(path) = value
                && Path::new(path).is_relative()
                && !path.starts_with("lore:")
            {
                *path = anchor.join(&*path).to_string_lossy().into_owned();
            }
        }
    }
}

fn read_toml(path: &Path, anchor: &Path) -> Result<Option<Value>, ConfigError> {
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(path).map_err(|e| ConfigError::Invalid {
        path: path.into(),
        message: e.to_string(),
    })?;
    let parsed: toml::Value = toml::from_str(&content).map_err(|e| ConfigError::Invalid {
        path: path.into(),
        message: e.to_string(),
    })?;
    let mut value = serde_json::to_value(parsed).map_err(|e| ConfigError::Invalid {
        path: path.into(),
        message: e.to_string(),
    })?;
    anchor_values(&mut value, anchor);
    Ok(Some(value))
}

fn git_values(root: &Path) -> Result<Vec<(String, Value)>, ConfigError> {
    let mut values = Vec::new();
    for (git_key, section, key) in [
        ("okf.context", "", "context"),
        ("okf.lorefile", "lore", "file"),
        ("okf.sourceroot", "lore", "source_root"),
    ] {
        let output = Command::new("git")
            .arg("-C")
            .arg(root)
            .args([
                "config",
                "--local",
                "--includes",
                "--show-origin",
                "--null",
                "--get",
                git_key,
            ])
            .output()
            .map_err(|e| ConfigError::Invalid {
                path: root.into(),
                message: e.to_string(),
            })?;
        if output.status.code() == Some(1) {
            continue;
        }
        if !output.status.success() {
            return Err(ConfigError::Invalid {
                path: root.into(),
                message: String::from_utf8_lossy(&output.stderr).into_owned(),
            });
        }
        let parts: Vec<_> = output.stdout.split(|byte| *byte == 0).collect();
        if parts.len() < 2 {
            return Err(ConfigError::Invalid {
                path: root.into(),
                message: "invalid git config output".into(),
            });
        }
        let source = String::from_utf8_lossy(parts[0]).into_owned();
        let raw = String::from_utf8_lossy(parts[1]).into_owned();
        let mut value = if section.is_empty() {
            json!({key: raw})
        } else {
            json!({section: {key: raw}})
        };
        anchor_values(&mut value, root);
        values.push((source, value));
    }
    Ok(values)
}

fn same_file(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(left), Ok(right)) = (fs::metadata(left), fs::metadata(right)) {
            return left.dev() == right.dev() && left.ino() == right.ino();
        }
    }
    false
}

/// Load values from all discovered layers. Explicit CLI settings are highest priority.
pub fn load(
    start: &Path,
    home: &Path,
    explicit: Option<Value>,
) -> Result<EffectiveConfig, ConfigError> {
    let start = fs::canonicalize(start).map_err(|e| ConfigError::Invalid {
        path: start.into(),
        message: e.to_string(),
    })?;
    let git = git_root(&start);
    let workspace = workspace_root(&start, git.as_deref());
    // Retain only the highest-precedence occurrence of each TOML file. The
    // workspace can be the home directory, including through a path alias.
    let mut layers: Vec<(String, Value, Option<PathBuf>)> = Vec::new();
    let home_config = home.join(".config/okf.toml");
    if let Some(value) = read_toml(&home_config, home)? {
        let identity = fs::canonicalize(&home_config).map_err(|e| ConfigError::Invalid {
            path: home_config.clone(),
            message: e.to_string(),
        })?;
        layers.push((home_config.display().to_string(), value, Some(identity)));
    }
    if let Some(root) = git.as_deref() {
        layers.extend(
            git_values(root)?
                .into_iter()
                .map(|(source, value)| (source, value, None)),
        );
    }
    if let Some(root) = workspace.as_deref() {
        for name in [
            ".agents/knowledge/config.toml",
            ".config/okf.toml",
            ".okf.toml",
        ] {
            let path = root.join(name);
            if let Some(value) = read_toml(&path, root)? {
                let identity = fs::canonicalize(&path).map_err(|e| ConfigError::Invalid {
                    path: path.clone(),
                    message: e.to_string(),
                })?;
                layers.retain(|(_, _, existing)| {
                    existing
                        .as_ref()
                        .is_none_or(|previous| !same_file(previous, &identity))
                });
                layers.push((path.display().to_string(), value, Some(identity)));
            }
        }
    }
    if let Some(mut value) = explicit {
        anchor_values(&mut value, &start);
        layers.push(("command line".into(), value, None));
    }
    let mut figment = Figment::from(Serialized::defaults(Settings::default()));
    let mut origins = BTreeMap::new();
    for (source, value, _) in layers {
        record(&mut origins, "", &value, &source);
        figment = figment.merge(Serialized::defaults(value));
    }
    let settings = figment
        .extract()
        .map_err(|e: figment::Error| ConfigError::Merge(e.to_string()))?;
    Ok(EffectiveConfig {
        settings,
        workspace,
        git_root: git,
        origins,
    })
}
