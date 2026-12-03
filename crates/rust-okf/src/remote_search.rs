//! In-memory full-text and vector search for already-authorized remote views.
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

use okf_engine::{graph::Graph, search::SearchFilters};
use okf_store::search::{self, EmbeddingModel, ExtensionPaths, MemoryQuery, SearchDocument};
use serde_json::{json, Value};
use time::OffsetDateTime;

use crate::{
    embedding::{Embedder, DIMENSIONS},
    semantic_search::{self, Mode},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Does not verify authorization; the caller must revalidate the entire remote
/// view immediately before it writes the returned result to any output.
pub fn run(
    graph: &Graph,
    bodies: &BTreeMap<String, String>,
    snapshot: &str,
    filters: &SearchFilters,
    at: OffsetDateTime,
    extensions_dir: &Path,
    mode: Mode<'_>,
) -> Result<Value> {
    let limit = filters.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "search limit must be between 1 and 200",
        )
        .into());
    }
    if filters.text.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "literal text cannot be combined with full-text or semantic search",
        )
        .into());
    }
    let query = match &mode {
        Mode::FullText(query) | Mode::Semantic { query, .. } => *query,
    };
    if query.trim().is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "search query is empty").into());
    }
    let vector = matches!(mode, Mode::Semantic { .. });
    let selected = semantic_search::eligible(graph, bodies, filters, at)?;
    let has_filters = !filters.types.is_empty()
        || !filters.tags.is_empty()
        || !filters.statuses.is_empty()
        || filters.freshness.is_some();
    let embedder = match &mode {
        Mode::Semantic { model_dir, .. } => Some(Embedder::load(model_dir)?),
        Mode::FullText(_) => None,
    };
    let mut nodes = graph
        .nodes
        .iter()
        .filter(|node| node.kind == "concept")
        .collect::<Vec<_>>();
    nodes.sort_by(|a, b| a.path.cmp(&b.path));
    let mut documents = Vec::with_capacity(nodes.len());
    for node in nodes {
        let body = bodies.get(&node.path).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "captured concept body is missing",
            )
        })?;
        let title = node.title.clone().unwrap_or_default();
        let description = node
            .metadata
            .as_ref()
            .and_then(|m| m.get("description"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let body = semantic_search::plain_markdown(body);
        let embedding = embedder
            .as_ref()
            .map(|model| model.embed(&format!("{title}\n{description}\n{body}")))
            .transpose()?;
        documents.push(SearchDocument {
            id: node.path.clone(),
            title,
            description,
            body,
            embedding,
        });
    }
    // The private staging directory contains only public, checksum-verified
    // extension binaries. Source bytes are hashed before being copied, so
    // replacing the source after verification cannot change the loaded file.
    let staging = tempfile::Builder::new().prefix("okf-native-").tempdir()?;
    let checked: ExtensionPaths =
        search::provision_extensions(extensions_dir, staging.path(), vector)?;
    let model = vector.then(|| EmbeddingModel {
        name: "sentence-transformers/all-MiniLM-L6-v2".into(),
        revision: "1110a243fdf4706b3f48f1d95db1a4f5529b4d41".into(),
        dimension: DIMENSIONS,
        recipe: "minilm-title-description-body-v1-256-mean-l2".into(),
    });
    let (hits, score_kind, window) = match mode {
        Mode::FullText(query) => (
            search::query_memory(&checked, &documents, None, MemoryQuery::FullText(query))?,
            "bm25",
            None,
        ),
        Mode::Semantic { query, .. } => {
            let query = embedder
                .as_ref()
                .expect("semantic model loaded")
                .embed(query)?;
            let allowed = has_filters.then(|| selected.keys().cloned().collect::<BTreeSet<_>>());
            (
                search::query_memory(
                    &checked,
                    &documents,
                    model.as_ref(),
                    MemoryQuery::Vector {
                        query: &query,
                        allowed: allowed.as_ref(),
                        k: 1000,
                    },
                )?,
                "cosine_distance",
                if has_filters { None } else { Some(1000) },
            )
        }
    };
    let hits = hits
        .into_iter()
        .filter_map(|hit| selected.get(&hit.id).map(|concept| (hit, concept)))
        .collect::<Vec<_>>();
    let total = hits.len();
    let items = hits
        .into_iter()
        .skip(filters.offset)
        .take(limit)
        .map(|(hit, concept)| json!({"concept":concept,"score":hit.score,"score_kind":score_kind}))
        .collect::<Vec<_>>();
    Ok(
        json!({"snapshot":snapshot,"evaluated_at":at.format(&time::format_description::well_known::Rfc3339)?,"mode":if vector {"semantic"} else {"fts"},"total":total,"limit":limit,"offset":filters.offset,"candidate_window":window,"items":items}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fulltext_facets_page_across_more_than_200_authorized_concepts() {
        let Some(extensions) = std::env::var_os("OKF_TEST_EXTENSIONS") else {
            return;
        };
        let mut files = BTreeMap::new();
        let mut bodies = BTreeMap::new();
        for n in 0..205 {
            let path = format!("d{n:03}.md");
            files.insert(
                path.clone(),
                b"---\ntype: Table\ntags: [auth]\n---\nneedle\n".to_vec(),
            );
            bodies.insert(format!("lore:/docs/{path}"), "needle\n".to_owned());
        }
        let graph = Graph::load_projected_memory("/docs", &files).unwrap();
        let filters = SearchFilters {
            types: vec!["Table".into()],
            tags: vec!["auth".into()],
            limit: Some(200),
            ..Default::default()
        };
        let data = run(
            &graph,
            &bodies,
            "snapshot",
            &filters,
            OffsetDateTime::UNIX_EPOCH,
            Path::new(&extensions),
            Mode::FullText("needle"),
        )
        .unwrap();
        assert_eq!(data["total"], 205);
        assert_eq!(data["items"].as_array().unwrap().len(), 200);
    }
}
