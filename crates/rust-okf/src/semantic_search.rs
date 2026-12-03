//! Immutable Ladybug search generations for one explicitly selected graph view.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use okf_engine::graph::Graph;
use okf_engine::search::{self, SearchFilters, SearchHit};
use okf_store::search::{self as native, EmbeddingModel, ExtensionPaths, SearchDocument};
use pulldown_cmark::{Event, Options, Parser};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use crate::embedding::{Embedder, DIMENSIONS, MODEL_ID};
use crate::store::SearchView;

const RECIPE: &str = "minilm-title-description-body-v1-256-mean-l2";
const REVISION: &str = "1110a243fdf4706b3f48f1d95db1a4f5529b4d41";
const MODEL: &str = "sentence-transformers/all-MiniLM-L6-v2";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Search one already-selected immutable graph and its visible document bodies.
pub enum Mode<'a> {
    FullText(&'a str),
    Semantic { query: &'a str, model_dir: &'a Path },
}

/// The view retains its scope lease and checks the authoritative source.
pub fn run(
    view: &impl SearchView,
    filters: &SearchFilters,
    at: OffsetDateTime,
    extensions: &ExtensionPaths,
    mode: Mode<'_>,
) -> Result<Value> {
    let graph = view.graph();
    let bodies = view.bodies();
    let cache_path = view.refresh().directory.join("search");
    let cache = cache_path.as_path();
    let limit = filters.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "search limit must be between 1 and 200",
        )
        .into());
    }
    let query = match &mode {
        Mode::FullText(query) => *query,
        Mode::Semantic { query, .. } => *query,
    };
    if query.trim().is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "search query is empty").into());
    }
    if filters.text.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "literal text cannot be combined with full-text or semantic search",
        )
        .into());
    }
    fs::create_dir_all(cache)?;
    let _lock = lock(&cache.join("search.lock"))?;
    for entry in fs::read_dir(cache)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(".search-stage-")
            && entry.file_type()?.is_dir()
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    let vector = matches!(mode, Mode::Semantic { .. });
    let source_dir = extensions.fts.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "extension path has no parent")
    })?;
    if vector && extensions.vector.as_ref().and_then(|path| path.parent()) != Some(source_dir) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "extensions must share a directory",
        )
        .into());
    }
    // Copy only known official binaries after their SHA-256 checks pass.
    let checked_extensions =
        native::provision_extensions(source_dir, &cache.join("extensions"), vector)?;
    let eligible = eligible(graph, bodies, filters, at)?;
    let has_filters = !filters.types.is_empty()
        || !filters.tags.is_empty()
        || !filters.statuses.is_empty()
        || filters.freshness.is_some();
    let model = if vector {
        Some(EmbeddingModel {
            name: MODEL.into(),
            revision: REVISION.into(),
            dimension: DIMENSIONS,
            recipe: RECIPE.into(),
        })
    } else {
        None
    };
    let embedder = match &mode {
        Mode::Semantic { model_dir, .. } => Some(Embedder::load(model_dir)?),
        Mode::FullText(_) => None,
    };
    let documents = documents(graph, bodies, embedder.as_ref(), &cache.join("embeddings"))?;
    let generation = generation_id(&documents, model.as_ref(), &checked_extensions)?;
    let directory = cache.join(format!("search-{generation}"));
    let database = directory.join("search.lbdb");
    let pointer = cache.join(if vector {
        "CURRENT_VECTOR"
    } else {
        "CURRENT_FTS"
    });
    if !database.is_file() {
        if directory.exists() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "incomplete published search generation",
            )
            .into());
        }
        let stage = tempfile::Builder::new()
            .prefix(".search-stage-")
            .tempdir_in(cache)?;
        let destination = stage.path().join("search.lbdb");
        match previous_generation(&pointer, cache)? {
            Some(previous) => native::update_search_index(
                &previous,
                &destination,
                &checked_extensions,
                &documents,
                model.as_ref(),
            )?,
            None => native::build_search_index(
                &destination,
                &checked_extensions,
                &documents,
                model.as_ref(),
            )?,
        }
        File::open(stage.path().join("search.lbdb"))?.sync_all()?;
        File::open(stage.path())?.sync_all()?;
        view.verify_source()?;
        let staged = stage.keep();
        fs::rename(&staged, &directory)?;
        File::open(cache)?.sync_all()?;
    }
    view.verify_source()?;
    let mut current = tempfile::NamedTempFile::new_in(cache)?;
    writeln!(current, "search-{generation}")?;
    current.as_file().sync_all()?;
    current.persist(&pointer).map_err(|error| error.error)?;
    File::open(cache)?.sync_all()?;
    let (hits, score_kind, window) = match mode {
        Mode::FullText(query) => (
            native::query_fts(&database, &checked_extensions, query)?,
            "bm25",
            None,
        ),
        Mode::Semantic { query, .. } => {
            let query = embedder
                .as_ref()
                .expect("semantic mode has an embedder")
                .embed(query)?;
            let allowed = has_filters.then(|| eligible.keys().cloned().collect::<BTreeSet<_>>());
            let hits = native::query_vector(
                &database,
                &checked_extensions,
                model.as_ref().unwrap(),
                &query,
                allowed.as_ref(),
                1000,
            )?;
            (
                hits,
                "cosine_distance",
                if has_filters { None } else { Some(1000) },
            )
        }
    };
    let hits: Vec<_> = hits
        .into_iter()
        .filter_map(|hit| eligible.get(&hit.id).map(|concept| (hit, concept)))
        .collect();
    let total = hits.len();
    let items: Vec<_> = hits.into_iter().skip(filters.offset).take(limit).map(|(hit, concept)| {
        json!({"concept": concept, "score": hit.score, "score_kind": score_kind})
    }).collect();
    view.verify_source()?;
    let evaluated_at = at.format(&time::format_description::well_known::Rfc3339)?;
    Ok(
        json!({"generation":format!("search-{generation}"), "evaluated_at":evaluated_at, "mode": if vector { "semantic" } else { "fts" }, "total":total, "limit":limit, "offset":filters.offset, "candidate_window":window, "items":items}),
    )
}

fn previous_generation(pointer: &Path, cache: &Path) -> io::Result<Option<PathBuf>> {
    let value = match fs::read_to_string(pointer) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let name = value.trim_end_matches('\n');
    let digest = name.strip_prefix("search-").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid search generation pointer",
        )
    })?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid search generation pointer",
        ));
    }
    let database = cache.join(name).join("search.lbdb");
    if !database.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "search generation pointer refers to a missing database",
        ));
    }
    Ok(Some(database))
}

pub(crate) fn eligible(
    graph: &Graph,
    bodies: &BTreeMap<String, String>,
    filters: &SearchFilters,
    at: OffsetDateTime,
) -> Result<BTreeMap<String, SearchHit>> {
    let mut filter = filters.clone();
    filter.text = None;
    filter.offset = 0;
    filter.limit = Some(200);
    let mut result = BTreeMap::new();
    loop {
        let page = search::literal(graph, bodies, &filter, at)?;
        for hit in page.items {
            result.insert(hit.path.clone(), hit);
        }
        filter.offset += 200;
        if filter.offset >= page.total {
            break;
        }
    }
    Ok(result)
}

pub(crate) fn plain_markdown(body: &str) -> String {
    let mut result = String::new();
    for event in Parser::new_ext(body, Options::ENABLE_TABLES | Options::ENABLE_FOOTNOTES) {
        match event {
            Event::Text(text) | Event::Code(text) => {
                result.push_str(&text);
                result.push(' ');
            }
            Event::SoftBreak | Event::HardBreak => result.push('\n'),
            Event::End(_) => result.push(' '),
            _ => {}
        }
    }
    result
}

fn documents(
    graph: &Graph,
    bodies: &BTreeMap<String, String>,
    embedder: Option<&Embedder>,
    cache: &Path,
) -> Result<Vec<SearchDocument>> {
    let mut nodes: Vec<_> = graph
        .nodes
        .iter()
        .filter(|node| node.kind == "concept")
        .collect();
    nodes.sort_by(|a, b| a.path.cmp(&b.path));
    let mut output = Vec::with_capacity(nodes.len());
    for node in nodes {
        let body = bodies.get(&node.path).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("body not supplied for {}", node.path),
            )
        })?;
        let title = node.title.clone().unwrap_or_default();
        let description = node
            .metadata
            .as_ref()
            .and_then(|value| value.get("description"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let body = plain_markdown(body);
        let input = format!("{title}\n{description}\n{body}");
        let embedding = match embedder {
            Some(model) => Some(cached_embedding(model, &input, cache)?),
            None => None,
        };
        output.push(SearchDocument {
            id: node.path.clone(),
            title,
            description,
            body,
            embedding,
        });
    }
    Ok(output)
}

fn cached_embedding(model: &Embedder, input: &str, cache: &Path) -> Result<Vec<f32>> {
    fs::create_dir_all(cache)?;
    let mut digest = Sha256::new();
    hash_part(&mut digest, MODEL_ID.as_bytes());
    hash_part(&mut digest, RECIPE.as_bytes());
    hash_part(&mut digest, input.as_bytes());
    let path = cache.join(format!("{:x}.json", digest.finalize()));
    if let Ok(bytes) = fs::read(&path) {
        if let Ok(vector) = serde_json::from_slice::<Vec<f32>>(&bytes) {
            if vector.len() == DIMENSIONS
                && vector.iter().all(|v| v.is_finite())
                && vector.iter().any(|v| *v != 0.0)
            {
                return Ok(vector);
            }
        }
    }
    let vector = model.embed(input)?;
    let mut file = tempfile::NamedTempFile::new_in(cache)?;
    serde_json::to_writer(&mut file, &vector)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(&path).map_err(|error| error.error)?;
    Ok(vector)
}

fn hash_part(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

fn generation_id(
    documents: &[SearchDocument],
    model: Option<&EmbeddingModel>,
    extensions: &ExtensionPaths,
) -> Result<String> {
    let mut hash = Sha256::new();
    hash_part(&mut hash, b"okf-search-schema-v1");
    hash_part(&mut hash, &fs::read(&extensions.fts)?);
    if let Some(model) = model {
        hash_part(&mut hash, model.name.as_bytes());
        hash_part(&mut hash, model.revision.as_bytes());
        hash_part(&mut hash, model.recipe.as_bytes());
        hash_part(&mut hash, &(model.dimension as u64).to_le_bytes());
        let vector = extensions
            .vector
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "vector extension missing"))?;
        hash_part(&mut hash, &fs::read(vector)?);
    }
    for doc in documents {
        for part in [&doc.id, &doc.title, &doc.description, &doc.body] {
            hash_part(&mut hash, part.as_bytes());
        }
        if let Some(vector) = &doc.embedding {
            for value in vector {
                hash.update(value.to_le_bytes());
            }
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn lock(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if started.elapsed() < Duration::from_secs(5) => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "timed out acquiring search generation lock",
                ));
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Graph, BTreeMap<String, String>) {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("a.md"),
            "---\ntype: Table\ntitle: Banana\ntags: [auth]\n---\n# Orchard\nbanana tree",
        )
        .unwrap();
        fs::write(
            dir.path().join("b.md"),
            "---\ntype: View\ntags: [other]\n---\nbanana tree",
        )
        .unwrap();
        let graph = Graph::load(dir.path()).unwrap();
        let bodies = BTreeMap::from([
            ("a.md".into(), "# Orchard\nbanana tree".into()),
            ("b.md".into(), "banana tree".into()),
        ]);
        (dir, graph, bodies)
    }
    fn extensions() -> Option<ExtensionPaths> {
        let path = PathBuf::from(std::env::var_os("OKF_TEST_EXTENSIONS")?);
        Some(ExtensionPaths {
            fts: path.join("libfts.lbug_extension"),
            vector: Some(path.join("libvector.lbug_extension")),
        })
    }
    #[test]
    fn plain_markdown_and_complete_filter_pages() {
        let (_dir, graph, bodies) = fixture();
        let filter = SearchFilters {
            tags: vec!["auth".into()],
            ..Default::default()
        };
        let visible = eligible(&graph, &bodies, &filter, OffsetDateTime::now_utc()).unwrap();
        assert_eq!(visible.keys().collect::<Vec<_>>(), vec!["a.md"]);
        assert!(plain_markdown("# Title\n[link](file.md) `code`").contains("Title"));
        assert!(!plain_markdown("[link](file.md)").contains("file.md"));
    }
    #[test]
    fn filter_collects_more_than_one_page() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..250 {
            fs::write(
                dir.path().join(format!("{index:03}.md")),
                "---\ntype: Table\ntags: [auth]\n---\n",
            )
            .unwrap();
        }
        let graph = Graph::load(dir.path()).unwrap();
        let filters = SearchFilters {
            tags: vec!["auth".into()],
            ..Default::default()
        };
        assert_eq!(
            eligible(
                &graph,
                &BTreeMap::new(),
                &filters,
                OffsetDateTime::now_utc()
            )
            .unwrap()
            .len(),
            250
        );
    }
    #[test]
    fn rejects_a_search_pointer_that_escapes_the_cache() {
        let cache = tempfile::tempdir().unwrap();
        let pointer = cache.path().join("CURRENT_FTS");
        fs::write(&pointer, "search-../../outside\n").unwrap();
        assert_eq!(
            previous_generation(&pointer, cache.path())
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }
    #[test]
    fn fts_builds_reuses_and_filters_generations() {
        let Some(extensions) = extensions() else {
            return;
        };
        let (dir, _graph, _bodies) = fixture();
        let cache = tempfile::tempdir().unwrap();
        let view = crate::store::load_standalone_view_in(dir.path(), cache.path(), true).unwrap();
        let filters = SearchFilters {
            types: vec!["Table".into()],
            ..Default::default()
        };
        let first = run(
            &view,
            &filters,
            OffsetDateTime::now_utc(),
            &extensions,
            Mode::FullText("banana"),
        )
        .unwrap();
        let second = run(
            &view,
            &filters,
            OffsetDateTime::now_utc(),
            &extensions,
            Mode::FullText("banana"),
        )
        .unwrap();
        assert_eq!(first["generation"], second["generation"]);
        assert_eq!(first["total"], 1);
        assert_eq!(first["items"][0]["concept"]["path"], "a.md");
        let search_cache = view.refresh.directory.join("search");
        let old_db = search_cache
            .join(first["generation"].as_str().unwrap())
            .join("search.lbdb");
        drop(view);
        fs::write(
            dir.path().join("a.md"),
            "---\ntype: Table\ntags: [auth]\n---\nchanged content",
        )
        .unwrap();
        let view = crate::store::load_standalone_view_in(dir.path(), cache.path(), true).unwrap();
        let third = run(
            &view,
            &filters,
            OffsetDateTime::now_utc(),
            &extensions,
            Mode::FullText("banana"),
        )
        .unwrap();
        assert_ne!(first["generation"], third["generation"]);
        assert_eq!(third["total"], 0);
        let paths = ExtensionPaths {
            fts: search_cache.join("extensions/libfts.lbug_extension"),
            vector: None,
        };
        assert!(native::query_fts(&old_db, &paths, "banana")
            .unwrap()
            .iter()
            .any(|hit| hit.id == "a.md"));
    }
    #[test]
    fn stale_view_does_not_publish_a_search_generation() {
        let Some(extensions) = extensions() else {
            return;
        };
        let (dir, _, _) = fixture();
        let cache = tempfile::tempdir().unwrap();
        let view = crate::store::load_standalone_view_in(dir.path(), cache.path(), true).unwrap();
        fs::write(dir.path().join("a.md"), "---\ntype: Table\n---\nnew text").unwrap();
        let search_cache = view.refresh.directory.join("search");
        let result = run(
            &view,
            &SearchFilters::default(),
            OffsetDateTime::now_utc(),
            &extensions,
            Mode::FullText("banana"),
        );
        assert!(result.is_err());
        assert!(!search_cache.join("CURRENT_FTS").exists());
        assert!(!fs::read_dir(search_cache)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .any(|entry| entry.file_name().to_string_lossy().starts_with("search-")));
    }
    #[test]
    fn semantic_respects_filters_and_reuses_embeddings() {
        let (Some(extensions), Some(model_dir)) =
            (extensions(), std::env::var_os("OKF_TEST_MODEL_DIR"))
        else {
            return;
        };
        let (dir, _graph, _bodies) = fixture();
        let cache = tempfile::tempdir().unwrap();
        let view = crate::store::load_standalone_view_in(dir.path(), cache.path(), true).unwrap();
        let filters = SearchFilters {
            tags: vec!["auth".into()],
            ..Default::default()
        };
        let query = || Mode::Semantic {
            query: "banana orchard",
            model_dir: Path::new(&model_dir),
        };
        let first = run(
            &view,
            &filters,
            OffsetDateTime::now_utc(),
            &extensions,
            query(),
        )
        .unwrap();
        let second = run(
            &view,
            &filters,
            OffsetDateTime::now_utc(),
            &extensions,
            query(),
        )
        .unwrap();
        assert_eq!(first["generation"], second["generation"]);
        assert_eq!(first["total"], 1);
        assert_eq!(first["items"][0]["concept"]["path"], "a.md");
        let embedding_dir = view.refresh.directory.join("search/embeddings");
        assert_eq!(fs::read_dir(&embedding_dir).unwrap().count(), 2);
        drop(view);
        fs::write(
            dir.path().join("a.md"),
            "---\ntype: Table\ntags: [auth]\n---\nAn apple orchard",
        )
        .unwrap();
        let view = crate::store::load_standalone_view_in(dir.path(), cache.path(), true).unwrap();
        let updated = run(
            &view,
            &filters,
            OffsetDateTime::now_utc(),
            &extensions,
            query(),
        )
        .unwrap();
        assert_ne!(first["generation"], updated["generation"]);
        assert_eq!(updated["total"], 1);
        assert_eq!(fs::read_dir(embedding_dir).unwrap().count(), 3);
    }
}
