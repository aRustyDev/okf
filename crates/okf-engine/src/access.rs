//! Local OpenLore guest scoping. This is not identity authentication.
use std::collections::BTreeSet;

use serde_json::{Map, Value};

/// An ACL-bearing manifest is interpreted as a guest view; `requested` can
/// only narrow it. Legacy manifests without authorization fields keep their
/// established local, trusted-writer behavior.
pub(crate) fn guest_scope(
    manifest: &Value,
    docsets: &Map<String, Value>,
    requested: Option<BTreeSet<String>>,
) -> Result<Option<BTreeSet<String>>, String> {
    let has_policy = [
        "roles",
        "identities",
        "default",
        "allow_keyless",
        "unknown_identity",
    ]
    .iter()
    .any(|key| manifest.get(*key).is_some())
        || docsets.values().any(|d| d.get("access").is_some());
    if !has_policy {
        return Ok(requested);
    }
    let mut visible = BTreeSet::new();
    for (name, spec) in docsets {
        let spec = spec
            .as_object()
            .ok_or_else(|| format!("docset {name} must be an object"))?;
        let Some(access) = spec.get("access").filter(|value| !value.is_null()) else {
            continue;
        };
        let access = access
            .as_object()
            .ok_or_else(|| format!("access for {name} must be an object"))?;
        let mut denied = false;
        if let Some(deny) = access.get("deny").filter(|value| !value.is_null()) {
            let deny = deny
                .as_array()
                .ok_or_else(|| format!("access.deny for {name} must be an array"))?;
            for role in deny {
                let role = role
                    .as_str()
                    .filter(|role| !role.is_empty() && role.trim() == *role)
                    .ok_or_else(|| format!("access.deny for {name} contains an invalid role"))?;
                denied |= role == "guest";
            }
        }
        let mut guest_read = false;
        if let Some(allow) = access.get("allow").filter(|value| !value.is_null()) {
            let allow = allow
                .as_object()
                .ok_or_else(|| format!("access.allow for {name} must be an object"))?;
            for (role, grant) in allow {
                if role.is_empty() || role.trim() != role {
                    return Err(format!("access.allow for {name} contains an invalid role"));
                }
                let grant = grant
                    .as_str()
                    .ok_or_else(|| format!("grant for {name} must be a string"))?;
                if !matches!(grant, "ro" | "rw" | "publish") {
                    return Err(format!("unsupported grant {grant:?} for {name}"));
                }
                if role == "guest" {
                    if grant != "ro" {
                        return Err(format!("guest grant for {name} must be read-only"));
                    }
                    guest_read = true;
                }
            }
        }
        if !denied && guest_read && requested.as_ref().is_none_or(|set| set.contains(name)) {
            visible.insert(name.clone());
        }
    }
    Ok(Some(visible))
}
