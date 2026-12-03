//! Read-only catalog, map, schema and reverse dependency operations.
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path};

use okf_engine::graph::{Graph, Node, Reference};
use serde_json::{json, Value};

fn metadata(node: &Node, key: &str) -> Value {
    node.metadata
        .as_ref()
        .and_then(|m| m.get(key))
        .cloned()
        .unwrap_or(Value::Null)
}

fn status(node: &Node) -> &str {
    match node.metadata.as_ref().and_then(|m| m.get("status")) {
        None | Some(Value::Null) => "stable",
        Some(Value::String(s)) if s.is_empty() => "stable",
        Some(Value::Array(a)) if a.is_empty() => "stable",
        Some(Value::String(s)) if matches!(s.as_str(), "stable" | "draft" | "deprecated") => s,
        _ => "unknown",
    }
}

/// A catalog uses concept-pair degrees, matching graph and stats.
pub fn catalog(graph: &Graph) -> Value {
    catalog_scoped(graph, &[])
}

/// Use selected OpenLore roots to preserve nested ownership and versioning.
pub fn catalog_scoped(graph: &Graph, roots: &[String]) -> Value {
    let degrees = graph.degrees();
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for node in graph.nodes.iter().filter(|n| n.kind == "concept") {
        let prefix = roots
            .iter()
            .map(|root| format!("lore:{}", root.trim_end_matches('/')))
            .filter(|prefix| {
                node.path
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
            })
            .max_by_key(|prefix| prefix.len());
        let relative = prefix
            .as_ref()
            .and_then(|p| node.path.strip_prefix(p))
            .map(|p| p.trim_start_matches('/'))
            .unwrap_or(&node.path);
        let local_group = relative.split_once('/').map(|(d, _)| d).unwrap_or(".");
        let directory = match prefix.as_deref() {
            Some(p) if local_group == "." => p.to_owned(),
            Some(p) => format!("{p}/{local_group}"),
            None => local_group.to_owned(),
        };
        let index = prefix
            .map(|p| format!("{p}/index.md"))
            .unwrap_or_else(|| "index.md".to_string());
        let version = graph
            .nodes
            .iter()
            .find(|n| n.path == index)
            .and_then(|n| n.metadata.as_ref())
            .and_then(|m| m.get("okf_version"))
            .and_then(Value::as_str);
        let legacy = version.is_none_or(|v| v == "0.1" || v == "0.2");
        let generated = metadata(node, "generated");
        let at = generated.get("at").cloned().unwrap_or(Value::Null);
        let (timestamp, timestamp_source) = if !at.is_null() {
            (at, Some("generated.at"))
        } else if generated.is_null() && legacy && !metadata(node, "timestamp").is_null() {
            (metadata(node, "timestamp"), Some("timestamp"))
        } else {
            (Value::Null, None)
        };
        let tags = match metadata(node, "tags") {
            Value::String(s) => vec![Value::String(s)],
            Value::Array(a) => a,
            _ => vec![],
        };
        let (incoming, outgoing) = degrees.get(&node.path).copied().unwrap_or_default();
        groups.entry(directory).or_default().push(json!({
            "path": node.path, "concept_id": node.concept_id, "title": node.title,
            "type": node.concept_type, "status": status(node), "raw_status": metadata(node, "status"), "tags": tags,
            "timestamp": timestamp, "timestamp_source": timestamp_source,
            "incoming": incoming, "outgoing": outgoing, "description": metadata(node, "description")
        }));
    }
    json!({"groups": groups})
}

/// Return authored index bodies alongside a synthesized list where no index exists.
pub fn map(graph: &Graph) -> Result<Value, String> {
    if graph.root == Path::new("lore:") {
        return Err("map currently requires a standalone bundle".into());
    }
    let mut dirs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    dirs.insert(".".into(), Vec::new());
    for n in &graph.nodes {
        if n.kind != "concept" && !n.path.ends_with("index.md") {
            continue;
        }
        let path = Path::new(&n.path);
        if path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(format!("invalid bundle path: {}", n.path));
        }
        let mut parent = path.parent();
        while let Some(dir) = parent {
            let key = if dir.as_os_str().is_empty() {
                ".".to_string()
            } else {
                dir.to_string_lossy().into_owned()
            };
            dirs.entry(key).or_default();
            parent = dir.parent();
        }
        if n.kind == "concept" {
            let p = path.parent().unwrap_or(Path::new(""));
            let key = if p.as_os_str().is_empty() {
                ".".to_string()
            } else {
                p.to_string_lossy().into_owned()
            };
            dirs.entry(key).or_default().push(n.path.clone());
        }
    }
    let mut result = Vec::new();
    for (directory, concepts) in dirs {
        let rel = if directory == "." {
            "index.md".into()
        } else {
            format!("{directory}/index.md")
        };
        let exists = graph.nodes.iter().any(|n| n.path == rel);
        let body = if exists {
            let mut full = graph.root.clone();
            for component in Path::new(&rel).components() {
                full.push(component.as_os_str());
                let meta = std::fs::symlink_metadata(&full)
                    .map_err(|e| format!("{}: {e}", full.display()))?;
                if meta.file_type().is_symlink() {
                    return Err(format!("symlink in index path: {}", full.display()));
                }
            }
            let text =
                std::fs::read_to_string(&full).map_err(|e| format!("{}: {e}", full.display()))?;
            let document = okf_format::parse_document(&text)
                .map_err(|e| format!("{}: {e}", full.display()))?;
            Some(text[document.body_start..].to_string())
        } else {
            None
        };
        result.push(
            json!({"path": directory, "index": if exists { Some(rel) } else { None },
            "body": body, "synthesized": !exists, "concepts": concepts}),
        );
    }
    Ok(json!({"directories": result}))
}

/// Traverse incoming concept edges and return a shortest, reproducible explanation.
pub fn dependents(
    graph: &Graph,
    target: &str,
    transitive: bool,
    depth: Option<usize>,
) -> Result<Value, String> {
    if depth == Some(0) {
        return Err("depth must be greater than zero".into());
    }
    let concepts: BTreeMap<&str, &Node> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == "concept")
        .map(|n| (n.path.as_str(), n))
        .collect();
    let target_path = concepts
        .values()
        .find(|n| n.path == target || n.concept_id.as_deref() == Some(target))
        .map(|n| n.path.clone())
        .ok_or_else(|| format!("concept not found: {target}"))?;
    let mut incoming: BTreeMap<&str, Vec<&Reference>> = BTreeMap::new();
    for r in &graph.references {
        if concepts.contains_key(r.source.as_str()) {
            if let Some(t) = r.target.as_deref().filter(|t| concepts.contains_key(t)) {
                incoming.entry(t).or_default().push(r);
            }
        }
    }
    for refs in incoming.values_mut() {
        refs.sort_by(|a, b| {
            (&a.source, a.span.byte_start, &a.kind, &a.raw).cmp(&(
                &b.source,
                b.span.byte_start,
                &b.kind,
                &b.raw,
            ))
        });
    }
    let max_depth = depth.unwrap_or(if transitive { usize::MAX } else { 1 });
    let mut visited = BTreeSet::from([target_path.clone()]);
    let mut queue = VecDeque::from([(target_path.clone(), Vec::<Reference>::new())]);
    let mut results = Vec::new();
    while let Some((current, witness)) = queue.pop_front() {
        if witness.len() >= max_depth {
            continue;
        }
        for r in incoming.get(current.as_str()).into_iter().flatten() {
            if !visited.insert(r.source.clone()) {
                continue;
            }
            let mut chain = vec![(*r).clone()];
            chain.extend(witness.clone());
            let occurrences: Vec<&Reference> = incoming
                .get(current.as_str())
                .into_iter()
                .flatten()
                .copied()
                .filter(|other| other.source == r.source)
                .collect();
            results.push(
                json!({"path": r.source, "concept_id": concepts[r.source.as_str()].concept_id,
                "distance": chain.len(), "witness": chain, "occurrences": occurrences}),
            );
            queue.push_back((r.source.clone(), chain));
        }
    }
    Ok(
        json!({"target": target_path, "transitive": transitive || depth.is_some(), "max_depth": depth,
        "dependents": results}),
    )
}

fn command_schema(command: &clap::Command) -> Value {
    let args: Vec<Value> = command.get_arguments().map(|arg| json!({
        "id": arg.get_id().as_str(), "long": arg.get_long(), "short": arg.get_short().map(|c| c.to_string()),
        "required": arg.is_required_set(), "action": format!("{:?}", arg.get_action()),
        "value_count": arg.get_num_args().map(|n| format!("{n:?}")),
        "default": arg.get_default_values().iter().map(|s| s.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        "possible_values": arg.get_possible_values().iter().map(|v| v.get_name().to_string()).collect::<Vec<_>>(),
        "help": arg.get_help().map(|h| h.to_string())
    })).collect();
    json!({"name": command.get_name(), "about": command.get_about().map(|a| a.to_string()),
        "arguments": args, "subcommands": command.get_subcommands().map(command_schema).collect::<Vec<_>>()})
}

pub fn schema(mut command: clap::Command, requested: Option<&str>) -> Result<Value, String> {
    command.build();
    let selected = if let Some(name) = requested {
        command
            .get_subcommands()
            .find(|c| c.get_name() == name)
            .ok_or_else(|| format!("unknown command: {name}"))?
    } else {
        &command
    };
    Ok(
        json!({"schema_version": 1, "command": command_schema(selected), "exit_codes": {
        "0": "success", "1": "findings or requested result absent", "2": "usage or operational error", "3": "serialization error", "4": "configuration or context error"}}),
    )
}
