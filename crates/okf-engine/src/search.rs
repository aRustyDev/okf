//! Local, deterministic concept search over a visible graph and supplied bodies.

use std::collections::BTreeMap;

use serde::Serialize;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;
use time::{Date, OffsetDateTime};

use crate::graph::{Graph, Node};

#[derive(Clone, Debug, Default)]
pub struct SearchFilters {
    /// OR within types; comparison is case-insensitive.
    pub types: Vec<String>,
    /// AND across tags; scalar tags remain a single tag.
    pub tags: Vec<String>,
    /// OR within lifecycle statuses, including `unknown`.
    pub statuses: Vec<String>,
    pub freshness: Option<Freshness>,
    pub text: Option<String>,
    pub offset: usize,
    pub limit: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Freshness {
    Fresh,
    Stale,
    Unset,
    Invalid,
}

#[derive(Clone, Debug, Serialize)]
pub struct SearchHit {
    pub path: String,
    pub concept_id: Option<String>,
    pub title: Option<String>,
    #[serde(rename = "type")]
    pub concept_type: Option<String>,
    pub status: String,
    pub freshness: Freshness,
    pub matched_fields: Vec<String>,
    pub snippet: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SearchPage {
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub items: Vec<SearchHit>,
}

#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error("search limit must be between 1 and 200")]
    InvalidLimit,
    #[error("body for visible concept {0} was not supplied")]
    MissingBody(String),
    #[error("{0} search is unavailable without a configured Ladybug extension and index")]
    CapabilityUnavailable(&'static str),
}

/// Search body text supplied by the caller for each visible concept. Bodies
/// are required when text is specified to avoid returning incomplete results.
pub fn literal(
    graph: &Graph,
    bodies: &BTreeMap<String, String>,
    filters: &SearchFilters,
    at: OffsetDateTime,
) -> Result<SearchPage, SearchError> {
    let limit = filters.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(SearchError::InvalidLimit);
    }
    let query = filters.text.as_ref().map(|text| text.to_lowercase());
    let mut hits = Vec::new();
    for node in graph.nodes.iter().filter(|node| node.kind == "concept") {
        let metadata = node.metadata.as_ref();
        let status = match metadata.and_then(|value| value.get("status")) {
            None | Some(serde_json::Value::Null) => "stable",
            Some(serde_json::Value::String(value)) if value.is_empty() => "stable",
            Some(serde_json::Value::Array(value)) if value.is_empty() => "stable",
            Some(serde_json::Value::String(value)) if value == "draft" => "draft",
            Some(serde_json::Value::String(value)) if value == "stable" => "stable",
            Some(serde_json::Value::String(value)) if value == "deprecated" => "deprecated",
            Some(_) => "unknown",
        };
        let freshness = freshness(metadata.and_then(|value| value.get("stale_after")), at);
        let type_matches = filters.types.is_empty()
            || node
                .concept_type
                .as_ref()
                .is_some_and(|kind| filters.types.iter().any(|value| equal(kind, value)));
        let status_matches = filters.statuses.is_empty()
            || filters.statuses.iter().any(|value| equal(status, value));
        let tag_values: Vec<&str> = match metadata.and_then(|value| value.get("tags")) {
            Some(serde_json::Value::String(tag)) => vec![tag],
            Some(serde_json::Value::Array(tags)) => {
                tags.iter().filter_map(|value| value.as_str()).collect()
            }
            _ => Vec::new(),
        };
        let tags_match = filters
            .tags
            .iter()
            .all(|tag| tag_values.iter().any(|value| equal(tag, value)));
        if !type_matches
            || !status_matches
            || !tags_match
            || filters.freshness.is_some_and(|value| value != freshness)
        {
            continue;
        }
        let mut matched_fields = Vec::new();
        let mut snippet = None;
        if let Some(query) = &query {
            let body = bodies
                .get(&node.path)
                .ok_or_else(|| SearchError::MissingBody(node.path.clone()))?;
            let fields = [
                ("title", node.title.as_deref().unwrap_or("")),
                (
                    "description",
                    metadata
                        .and_then(|value| value.get("description"))
                        .and_then(|value| value.as_str())
                        .unwrap_or(""),
                ),
                ("body", body.as_str()),
            ];
            for (name, content) in fields {
                if content.to_lowercase().contains(query) {
                    matched_fields.push(name.to_owned());
                    if snippet.is_none() {
                        snippet = Some(content.chars().take(160).collect());
                    }
                }
            }
            if matched_fields.is_empty() {
                continue;
            }
        }
        let rank = match matched_fields.first().map(String::as_str) {
            Some("title") => 0,
            Some("description") => 1,
            Some("body") => 2,
            _ => 0,
        };
        hits.push((rank, hit(node, status, freshness, matched_fields, snippet)));
    }
    hits.sort_by(|left, right| (left.0, &left.1.path).cmp(&(right.0, &right.1.path)));
    let total = hits.len();
    Ok(SearchPage {
        total,
        limit,
        offset: filters.offset,
        items: hits
            .into_iter()
            .skip(filters.offset)
            .take(limit)
            .map(|(_, hit)| hit)
            .collect(),
    })
}

fn hit(
    node: &Node,
    status: &str,
    freshness: Freshness,
    matched_fields: Vec<String>,
    snippet: Option<String>,
) -> SearchHit {
    SearchHit {
        path: node.path.clone(),
        concept_id: node.concept_id.clone(),
        title: node.title.clone(),
        concept_type: node.concept_type.clone(),
        status: status.into(),
        freshness,
        matched_fields,
        snippet,
    }
}

fn equal(left: &str, right: &str) -> bool {
    left.to_lowercase() == right.to_lowercase()
}

fn freshness(value: Option<&serde_json::Value>, at: OffsetDateTime) -> Freshness {
    let value = match value {
        None | Some(serde_json::Value::Null) => return Freshness::Unset,
        Some(serde_json::Value::String(value)) if value.is_empty() => return Freshness::Unset,
        Some(serde_json::Value::Array(value)) if value.is_empty() => return Freshness::Unset,
        Some(serde_json::Value::String(value)) => value,
        _ => return Freshness::Invalid,
    };
    let parsed = OffsetDateTime::parse(value, &Rfc3339).ok().or_else(|| {
        Date::parse(value, format_description!("[year]-[month]-[day]"))
            .ok()
            .map(|date| date.midnight().assume_utc())
    });
    match parsed {
        Some(instant) if at >= instant => Freshness::Stale,
        Some(_) => Freshness::Fresh,
        None => Freshness::Invalid,
    }
}

/// Explicit capability errors avoid returning misleading empty results while
/// the separately provisioned Ladybug extensions are unavailable.
pub fn full_text_unavailable() -> SearchError {
    SearchError::CapabilityUnavailable("full-text")
}
pub fn vector_unavailable() -> SearchError {
    SearchError::CapabilityUnavailable("vector")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_ranks_and_pages_visible_concepts() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.md"), "---\ntype: Table\ntitle: Deprecated fields\ntags: [auth, data]\nstatus: stable\nstale_after: 2026-12-03\n---\n\nContent.\n").unwrap();
        std::fs::write(dir.path().join("b.md"), "---\ntype: Table\ntitle: Users\ndescription: Deprecated users\ntags: [auth, data]\nstatus: deprecated\n---\n\nContent.\n").unwrap();
        std::fs::write(dir.path().join("c.md"), "---\ntype: View\ntitle: Users\ntags: auth, data\nstatus: other\nstale_after: wrong\n---\n\nThe deprecated field.\n").unwrap();
        let graph = Graph::load(dir.path()).unwrap();
        let bodies = BTreeMap::from([
            ("a.md".into(), "Content.".into()),
            ("b.md".into(), "Content.".into()),
            ("c.md".into(), "The deprecated field.".into()),
        ]);
        let at = OffsetDateTime::parse("2026-12-03T00:00:00Z", &Rfc3339).unwrap();
        let query = SearchFilters {
            text: Some("deprecated".into()),
            ..Default::default()
        };
        let page = literal(&graph, &bodies, &query, at).unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|item| item.path.as_str())
                .collect::<Vec<_>>(),
            vec!["a.md", "b.md", "c.md"]
        );
        assert_eq!(page.items[0].status, "stable");
        assert_eq!(page.items[0].freshness, Freshness::Stale);
        assert_eq!(page.items[2].freshness, Freshness::Invalid);
        let query = SearchFilters {
            types: vec!["TABLE".into()],
            tags: vec!["AUTH".into(), "data".into()],
            statuses: vec!["deprecated".into()],
            text: Some("deprecated".into()),
            ..Default::default()
        };
        let page = literal(&graph, &bodies, &query, at).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].path, "b.md");
        let query = SearchFilters {
            text: Some("deprecated".into()),
            offset: 1,
            limit: Some(1),
            ..Default::default()
        };
        let page = literal(&graph, &bodies, &query, at).unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(page.items[0].path, "b.md");
        assert!(matches!(
            literal(&graph, &BTreeMap::new(), &query, at),
            Err(SearchError::MissingBody(_))
        ));
    }
}
