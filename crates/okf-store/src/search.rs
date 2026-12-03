//! Ladybug indexes for full-text and embedding search.
use crate::{SnapshotError, connect, open};
use lbug::{Connection, Database, LogicalType, SystemConfig, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const EXTENSION_VERSION: &str = "0.23.0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionArtifact {
    pub name: &'static str,
    pub url: String,
    pub sha256: &'static str,
}

/// Official extension URLs and checksums for the current platform.
pub fn official_artifacts() -> Result<Vec<ExtensionArtifact>, SnapshotError> {
    let (os, arch) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => ("osx", "arm64"),
        ("macos", "x86_64") => ("osx", "amd64"),
        ("linux", "x86_64") => ("linux", "amd64"),
        ("linux", "aarch64") => ("linux", "arm64"),
        _ => {
            return Err(invalid(
                "no verified official extension artifacts for this platform",
            ));
        }
    };
    let (fts, vector) = checksums()?;
    Ok([("fts", fts), ("vector", vector)].into_iter().map(|(name, sha256)| ExtensionArtifact {
        name,
        url: format!("https://extension.ladybugdb.com/v{EXTENSION_VERSION}/{os}_{arch}/{name}/lib{name}.lbug_extension"),
        sha256,
    }).collect())
}
#[derive(Clone, Debug)]
pub struct ExtensionPaths {
    pub fts: PathBuf,
    pub vector: Option<PathBuf>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct SearchDocument {
    pub id: String,
    pub title: String,
    pub description: String,
    pub body: String,
    pub embedding: Option<Vec<f32>>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmbeddingModel {
    pub name: String,
    pub revision: String,
    pub dimension: usize,
    pub recipe: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct SearchHit {
    pub id: String,
    pub score: f64,
}

/// A search that exists only for the lifetime of the current database handle.
pub enum MemoryQuery<'a> {
    FullText(&'a str),
    Vector {
        query: &'a [f32],
        allowed: Option<&'a BTreeSet<String>>,
        k: usize,
    },
}
fn invalid(message: impl Into<String>) -> SnapshotError {
    SnapshotError::Invalid(message.into())
}

fn checksums() -> Result<(&'static str, &'static str), SnapshotError> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok((
            "167d2989ac9365756650a4fefd637955850332fec9b7fde538b4f03a2451896f",
            "a069cdccc1846a6942a1827d4798332c5063999ae3236c008f98233a4db913d5",
        )),
        ("macos", "x86_64") => Ok((
            "c94dadaa744d00804e4db6daa51207363a7597540aec82a0a92a74f652fdb6b4",
            "911c9bb10c6986902cd3d01ee0d71d8faa1339f3936f692492681c5b82578448",
        )),
        ("linux", "x86_64") => Ok((
            "a877c7c48f8402f0f1120c9d03b1590de5f06eb42ef1fd2a154dd00f3d964b2d",
            "98bd6fba57c042295f41560c9a6b551db463e4287d881b7cc6f06f2311b5803b",
        )),
        ("linux", "aarch64") => Ok((
            "57ba0de90e522c9ad14781f60ff036b69d9389925015009cb25cd5e4139eb0cd",
            "5620551a09f5941a62fdfece02a42dca5c4c190962e25a6e5592dcfb384432a9",
        )),
        _ => Err(invalid(
            "no verified official extension artifacts for this platform",
        )),
    }
}

/// Install previously downloaded official artifacts after verifying checksums.
/// With `vector` false only FTS is installed. This never accesses the network.
pub fn provision_extensions(
    source: &Path,
    destination: &Path,
    vector: bool,
) -> Result<ExtensionPaths, SnapshotError> {
    let (fts_hash, vector_hash) = checksums()?;
    let mut artifacts = vec![("libfts.lbug_extension", fts_hash)];
    if vector {
        artifacts.push(("libvector.lbug_extension", vector_hash));
    }
    let mut verified = Vec::new();
    for (name, expected) in artifacts {
        let bytes = fs::read(source.join(name))?;
        if format!("{:x}", Sha256::digest(&bytes)) != expected {
            return Err(invalid(format!("extension checksum mismatch: {name}")));
        }
        verified.push((name, bytes));
    }
    fs::create_dir_all(destination)?;
    for (name, bytes) in verified {
        let mut temp = tempfile::NamedTempFile::new_in(destination)?;
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        temp.persist(destination.join(name)).map_err(|e| e.error)?;
    }
    Ok(ExtensionPaths {
        fts: destination.join("libfts.lbug_extension"),
        vector: vector.then(|| destination.join("libvector.lbug_extension")),
    })
}
fn load(conn: &Connection<'_>, path: &Path) -> Result<(), SnapshotError> {
    let path = fs::canonicalize(path)?;
    let text = path
        .to_str()
        .ok_or_else(|| invalid("extension path is not UTF-8"))?;
    if text.contains(['\'', '\\', '\n', '\r']) {
        return Err(invalid("extension path contains unsupported characters"));
    }
    conn.query(&format!("LOAD EXTENSION '{text}'"))?;
    Ok(())
}
fn validate(
    documents: &[SearchDocument],
    model: Option<&EmbeddingModel>,
) -> Result<(), SnapshotError> {
    let mut ids = HashSet::new();
    if let Some(m) = model
        && (m.name.is_empty()
            || m.revision.is_empty()
            || m.recipe.is_empty()
            || m.dimension == 0
            || m.dimension > 65536)
    {
        return Err(invalid("invalid model fingerprint or dimension"));
    }
    for doc in documents {
        if doc.id.is_empty() || !ids.insert(&doc.id) {
            return Err(invalid("empty or duplicate document ID"));
        }
        if let Some(vector) = &doc.embedding {
            let model = model.ok_or_else(|| invalid("embeddings require a model fingerprint"))?;
            if vector.len() != model.dimension
                || vector.iter().any(|n| !n.is_finite())
                || vector.iter().all(|n| *n == 0.0)
            {
                return Err(invalid(format!("invalid embedding for {}", doc.id)));
            }
        }
    }
    Ok(())
}

/// Build a fresh derived database. Discard the staged file after any failure.
pub fn build_search_index(
    path: &Path,
    extensions: &ExtensionPaths,
    documents: &[SearchDocument],
    model: Option<&EmbeddingModel>,
) -> Result<(), SnapshotError> {
    validate(documents, model)?;
    if path.exists() {
        return Err(invalid("search database already exists"));
    }
    let database = open(path, false)?;
    let conn = connect(&database)?;
    load(&conn, &extensions.fts)?;
    if model.is_some() {
        load(
            &conn,
            extensions
                .vector
                .as_deref()
                .ok_or_else(|| invalid("vector extension is not configured"))?,
        )?;
    }
    conn.query("CREATE NODE TABLE SearchDocument(id STRING, title STRING, description STRING, body STRING, PRIMARY KEY(id))")?;
    conn.query("CREATE NODE TABLE SearchMetadata(id STRING, model STRING, revision STRING, recipe STRING, dimension INT64, PRIMARY KEY(id))")?;
    let mut insert = conn.prepare(
        "CREATE (:SearchDocument {id: $id, title: $title, description: $description, body: $body})",
    )?;
    for doc in documents {
        conn.execute(
            &mut insert,
            vec![
                ("id", Value::String(doc.id.clone())),
                ("title", Value::String(doc.title.clone())),
                ("description", Value::String(doc.description.clone())),
                ("body", Value::String(doc.body.clone())),
            ],
        )?;
    }
    conn.query("CREATE NODE TABLE SearchStopword(word STRING, PRIMARY KEY(word))")?;
    conn.query("CALL CREATE_FTS_INDEX('SearchDocument', 'okf_fts', ['title','description','body'], stemmer := 'none', stopwords := 'SearchStopword')")?;
    if let Some(model) = model {
        conn.query(&format!(
            "CREATE NODE TABLE SearchEmbedding(id STRING, vector FLOAT[{}], PRIMARY KEY(id))",
            model.dimension
        ))?;
        let mut meta = conn.prepare("CREATE (:SearchMetadata {id:'model', model:$model, revision:$revision, recipe:$recipe, dimension:$dimension})")?;
        conn.execute(
            &mut meta,
            vec![
                ("model", Value::String(model.name.clone())),
                ("revision", Value::String(model.revision.clone())),
                ("recipe", Value::String(model.recipe.clone())),
                ("dimension", Value::Int64(model.dimension as i64)),
            ],
        )?;
        let mut insert = conn.prepare("CREATE (:SearchEmbedding {id:$id, vector:$vector})")?;
        for doc in documents {
            if let Some(vector) = &doc.embedding {
                conn.execute(
                    &mut insert,
                    vec![
                        ("id", Value::String(doc.id.clone())),
                        (
                            "vector",
                            Value::Array(
                                LogicalType::Float,
                                vector.iter().copied().map(Value::Float).collect(),
                            ),
                        ),
                    ],
                )?;
            }
        }
        conn.query("CALL CREATE_VECTOR_INDEX('SearchEmbedding', 'okf_vector', 'vector', metric := 'cosine')")?;
    }
    conn.query("CHECKPOINT")?;
    Ok(())
}

/// Update a private clone of a checkpointed search database. The old generation
/// remains readable throughout. The caller publishes the new path only after
/// this function succeeds and must discard the staged file on any error.
///
/// A changed model fingerprint rebuilds the search database using the supplied
/// embeddings, which must have been produced by that model.
pub fn update_search_index(
    previous: &Path,
    destination: &Path,
    extensions: &ExtensionPaths,
    documents: &[SearchDocument],
    model: Option<&EmbeddingModel>,
) -> Result<(), SnapshotError> {
    validate(documents, model)?;
    if destination.exists() {
        return Err(invalid("search database already exists"));
    }
    let previous_db = open(previous, true)?;
    let previous_conn = connect(&previous_db)?;
    let mut metadata = previous_conn.query(
        "MATCH (m:SearchMetadata {id:'model'}) RETURN m.model,m.revision,m.recipe,m.dimension",
    )?;
    let old_model = match metadata.next().transpose()? {
        None => None,
        Some(row) => match row.as_slice() {
            [
                Value::String(name),
                Value::String(revision),
                Value::String(recipe),
                Value::Int64(dimension),
            ] if *dimension > 0 => Some(EmbeddingModel {
                name: name.clone(),
                revision: revision.clone(),
                recipe: recipe.clone(),
                dimension: *dimension as usize,
            }),
            _ => return Err(invalid("invalid embedding model metadata")),
        },
    };
    drop(metadata);
    drop(previous_conn);
    if old_model.as_ref() != model {
        drop(previous_db);
        return build_search_index(destination, extensions, documents, model);
    }
    fs::copy(previous, destination)?;
    drop(previous_db);

    let database = open(destination, false)?;
    let conn = connect(&database)?;
    load(&conn, &extensions.fts)?;
    if model.is_some() {
        load(
            &conn,
            extensions
                .vector
                .as_deref()
                .ok_or_else(|| invalid("vector extension is not configured"))?,
        )?;
    }
    let mut before = BTreeMap::<String, SearchDocument>::new();
    for row in conn.query("MATCH (d:SearchDocument) RETURN d.id,d.title,d.description,d.body")? {
        match row?.as_slice() {
            [
                Value::String(id),
                Value::String(title),
                Value::String(description),
                Value::String(body),
            ] => {
                before.insert(
                    id.clone(),
                    SearchDocument {
                        id: id.clone(),
                        title: title.clone(),
                        description: description.clone(),
                        body: body.clone(),
                        embedding: None,
                    },
                );
            }
            _ => return Err(invalid("unexpected search document result shape")),
        }
    }
    if model.is_some() {
        for row in conn.query("MATCH (e:SearchEmbedding) RETURN e.id,e.vector")? {
            match row?.as_slice() {
                [Value::String(id), Value::Array(_, values)] => {
                    let vector: Option<Vec<f32>> = values
                        .iter()
                        .map(|value| match value {
                            Value::Float(value) => Some(*value),
                            _ => None,
                        })
                        .collect();
                    let doc = before
                        .get_mut(id)
                        .ok_or_else(|| invalid("embedding has no corresponding document"))?;
                    doc.embedding =
                        Some(vector.ok_or_else(|| invalid("invalid stored embedding"))?);
                }
                _ => return Err(invalid("unexpected embedding result shape")),
            }
        }
    }
    let after: BTreeMap<_, _> = documents.iter().map(|doc| (doc.id.as_str(), doc)).collect();
    conn.query("BEGIN TRANSACTION")?;
    let mut delete_document = conn.prepare("MATCH (d:SearchDocument {id:$id}) DELETE d")?;
    let mut insert_document = conn.prepare(
        "CREATE (:SearchDocument {id:$id,title:$title,description:$description,body:$body})",
    )?;
    let mut update_document = conn.prepare("MATCH (d:SearchDocument {id:$id}) SET d.title=$title,d.description=$description,d.body=$body")?;
    for id in before.keys().filter(|id| !after.contains_key(id.as_str())) {
        conn.execute(
            &mut delete_document,
            vec![("id", Value::String(id.clone()))],
        )?;
    }
    for doc in documents {
        let previous = before.get(&doc.id);
        if previous.is_some_and(|old| {
            old.title == doc.title && old.description == doc.description && old.body == doc.body
        }) {
            continue;
        }
        let statement = if previous.is_some() {
            &mut update_document
        } else {
            &mut insert_document
        };
        conn.execute(
            statement,
            vec![
                ("id", Value::String(doc.id.clone())),
                ("title", Value::String(doc.title.clone())),
                ("description", Value::String(doc.description.clone())),
                ("body", Value::String(doc.body.clone())),
            ],
        )?;
    }
    if model.is_some() {
        let mut delete_embedding = conn.prepare("MATCH (e:SearchEmbedding {id:$id}) DELETE e")?;
        let mut insert_embedding =
            conn.prepare("CREATE (:SearchEmbedding {id:$id,vector:$vector})")?;
        for (id, old) in &before {
            let next = after
                .get(id.as_str())
                .and_then(|doc| doc.embedding.as_ref());
            if old.embedding.is_some() && old.embedding.as_ref() != next {
                conn.execute(
                    &mut delete_embedding,
                    vec![("id", Value::String(id.clone()))],
                )?;
            }
        }
        for doc in documents {
            if let Some(vector) = &doc.embedding {
                if before.get(&doc.id).and_then(|old| old.embedding.as_ref()) == Some(vector) {
                    continue;
                }
                conn.execute(
                    &mut insert_embedding,
                    vec![
                        ("id", Value::String(doc.id.clone())),
                        (
                            "vector",
                            Value::Array(
                                LogicalType::Float,
                                vector.iter().copied().map(Value::Float).collect(),
                            ),
                        ),
                    ],
                )?;
            }
        }
    }
    conn.query("COMMIT")?;
    conn.query("CHECKPOINT")?;
    Ok(())
}

/// Return all matches before callers apply metadata filters and pagination.
pub fn query_fts(
    path: &Path,
    extensions: &ExtensionPaths,
    query: &str,
) -> Result<Vec<SearchHit>, SnapshotError> {
    let database = open(path, true)?;
    let conn = connect(&database)?;
    load(&conn, &extensions.fts)?;
    let mut statement = conn.prepare("CALL QUERY_FTS_INDEX('SearchDocument', 'okf_fts', $query, conjunctive := true) RETURN node.id, score")?;
    let rows = conn.execute(
        &mut statement,
        vec![("query", Value::String(query.to_owned()))],
    )?;
    let mut hits = Vec::new();
    for row in rows {
        match row?.as_slice() {
            [Value::String(id), Value::Double(score)] => hits.push(SearchHit {
                id: id.clone(),
                score: *score,
            }),
            _ => return Err(invalid("unexpected full-text result shape")),
        }
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
    Ok(hits)
}

/// Query up to `k` vector-index candidates, or score every eligible ID exactly.
pub fn query_vector(
    path: &Path,
    extensions: &ExtensionPaths,
    model: &EmbeddingModel,
    query: &[f32],
    allowed: Option<&BTreeSet<String>>,
    k: usize,
) -> Result<Vec<SearchHit>, SnapshotError> {
    if k == 0
        || k > 1000
        || query.len() != model.dimension
        || query.iter().any(|v| !v.is_finite())
        || query.iter().all(|v| *v == 0.0)
    {
        return Err(invalid("invalid vector query or candidate window"));
    }
    let database = open(path, true)?;
    let conn = connect(&database)?;
    load(
        &conn,
        extensions
            .vector
            .as_deref()
            .ok_or_else(|| invalid("vector extension is not configured"))?,
    )?;
    let mut metadata = conn.query(
        "MATCH (m:SearchMetadata {id:'model'}) RETURN m.model,m.revision,m.recipe,m.dimension",
    )?;
    let row = metadata
        .next()
        .transpose()?
        .ok_or_else(|| invalid("embedding model metadata is missing"))?;
    if !matches!(row.as_slice(), [Value::String(name),Value::String(revision),Value::String(recipe),Value::Int64(dimension)] if name == &model.name && revision == &model.revision && recipe == &model.recipe && *dimension == model.dimension as i64)
    {
        return Err(invalid(
            "embedding model fingerprint mismatch; re-embedding is required",
        ));
    }
    let mut hits = Vec::new();
    if let Some(allowed) = allowed {
        let rows = conn.query("MATCH (n:SearchEmbedding) RETURN n.id,n.vector")?;
        for row in rows {
            let row = row?;
            if let [Value::String(id), Value::Array(_, vector)] = row.as_slice() {
                if !allowed.contains(id) {
                    continue;
                }
                let values: Option<Vec<f32>> = vector
                    .iter()
                    .map(|v| match v {
                        Value::Float(f) => Some(*f),
                        _ => None,
                    })
                    .collect();
                let values = values.ok_or_else(|| invalid("invalid stored embedding"))?;
                let dot: f64 = values
                    .iter()
                    .zip(query)
                    .map(|(a, b)| *a as f64 * *b as f64)
                    .sum();
                let norm_a: f64 = values
                    .iter()
                    .map(|v| (*v as f64).powi(2))
                    .sum::<f64>()
                    .sqrt();
                let norm_b: f64 = query
                    .iter()
                    .map(|v| (*v as f64).powi(2))
                    .sum::<f64>()
                    .sqrt();
                hits.push(SearchHit {
                    id: id.clone(),
                    score: 1.0 - dot / (norm_a * norm_b),
                });
            } else {
                return Err(invalid("unexpected embedding result shape"));
            }
        }
    } else {
        let mut statement = conn.prepare("CALL QUERY_VECTOR_INDEX('SearchEmbedding', 'okf_vector', $vector, $k) RETURN node.id, distance")?;
        let rows = conn.execute(
            &mut statement,
            vec![
                (
                    "vector",
                    Value::List(
                        LogicalType::Float,
                        query.iter().copied().map(Value::Float).collect(),
                    ),
                ),
                ("k", Value::Int64(k as i64)),
            ],
        )?;
        for row in rows {
            match row?.as_slice() {
                [Value::String(id), Value::Double(distance)] => hits.push(SearchHit {
                    id: id.clone(),
                    score: *distance,
                }),
                _ => return Err(invalid("unexpected vector result shape")),
            }
        }
    }
    hits.sort_by(|a, b| a.score.total_cmp(&b.score).then_with(|| a.id.cmp(&b.id)));
    if allowed.is_none() {
        hits.truncate(k);
    }
    Ok(hits)
}

/// Build and query a transient index. The caller must provide trusted,
/// checksum-verified extension binaries; no database or embedding cache is
/// created on disk. The database is dropped before the results are returned.
pub fn query_memory(
    extensions: &ExtensionPaths,
    documents: &[SearchDocument],
    model: Option<&EmbeddingModel>,
    query: MemoryQuery<'_>,
) -> Result<Vec<SearchHit>, SnapshotError> {
    validate(documents, model)?;
    if let MemoryQuery::Vector { query, k, .. } = &query {
        let model = model.ok_or_else(|| invalid("vector search requires a model"))?;
        if *k == 0
            || *k > 1000
            || query.len() != model.dimension
            || query.iter().any(|n| !n.is_finite())
            || query.iter().all(|n| *n == 0.0)
        {
            return Err(invalid("invalid vector query or candidate window"));
        }
    }
    let database = Database::in_memory(SystemConfig::default())
        .map_err(|error| SnapshotError::Invalid(error.to_string()))?;
    let conn = Connection::new(&database)?;
    load(&conn, &extensions.fts)?;
    conn.query("CREATE NODE TABLE SearchDocument(id STRING, title STRING, description STRING, body STRING, PRIMARY KEY(id))")?;
    let mut insert = conn.prepare(
        "CREATE (:SearchDocument {id:$id,title:$title,description:$description,body:$body})",
    )?;
    for doc in documents {
        conn.execute(
            &mut insert,
            vec![
                ("id", Value::String(doc.id.clone())),
                ("title", Value::String(doc.title.clone())),
                ("description", Value::String(doc.description.clone())),
                ("body", Value::String(doc.body.clone())),
            ],
        )?;
    }
    match query {
        MemoryQuery::FullText(query) => {
            conn.query("CREATE NODE TABLE SearchStopword(word STRING, PRIMARY KEY(word))")?;
            conn.query("CALL CREATE_FTS_INDEX('SearchDocument', 'okf_fts', ['title','description','body'], stemmer := 'none', stopwords := 'SearchStopword')")?;
            let mut stmt = conn.prepare("CALL QUERY_FTS_INDEX('SearchDocument', 'okf_fts', $query, conjunctive := true) RETURN node.id, score")?;
            let mut hits = Vec::new();
            for row in conn.execute(&mut stmt, vec![("query", Value::String(query.to_owned()))])? {
                match row?.as_slice() {
                    [Value::String(id), Value::Double(score)] => hits.push(SearchHit {
                        id: id.clone(),
                        score: *score,
                    }),
                    _ => return Err(invalid("unexpected full-text result shape")),
                }
            }
            hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
            Ok(hits)
        }
        MemoryQuery::Vector { query, allowed, k } => {
            let model = model.expect("vector model checked");
            load(
                &conn,
                extensions
                    .vector
                    .as_deref()
                    .ok_or_else(|| invalid("vector extension is not configured"))?,
            )?;
            conn.query(&format!(
                "CREATE NODE TABLE SearchEmbedding(id STRING, vector FLOAT[{}], PRIMARY KEY(id))",
                model.dimension
            ))?;
            let mut insert = conn.prepare("CREATE (:SearchEmbedding {id:$id,vector:$vector})")?;
            for doc in documents {
                if let Some(vector) = &doc.embedding {
                    conn.execute(
                        &mut insert,
                        vec![
                            ("id", Value::String(doc.id.clone())),
                            (
                                "vector",
                                Value::Array(
                                    LogicalType::Float,
                                    vector.iter().copied().map(Value::Float).collect(),
                                ),
                            ),
                        ],
                    )?;
                }
            }
            conn.query("CALL CREATE_VECTOR_INDEX('SearchEmbedding', 'okf_vector', 'vector', metric := 'cosine')")?;
            let mut hits = Vec::new();
            if let Some(allowed) = allowed {
                for doc in documents.iter().filter(|doc| allowed.contains(&doc.id)) {
                    if let Some(vector) = &doc.embedding {
                        let dot: f64 = vector
                            .iter()
                            .zip(query)
                            .map(|(a, b)| *a as f64 * *b as f64)
                            .sum();
                        let norm_a: f64 = vector
                            .iter()
                            .map(|v| (*v as f64).powi(2))
                            .sum::<f64>()
                            .sqrt();
                        let norm_b: f64 = query
                            .iter()
                            .map(|v| (*v as f64).powi(2))
                            .sum::<f64>()
                            .sqrt();
                        hits.push(SearchHit {
                            id: doc.id.clone(),
                            score: 1.0 - dot / (norm_a * norm_b),
                        });
                    }
                }
            } else {
                let mut stmt = conn.prepare("CALL QUERY_VECTOR_INDEX('SearchEmbedding', 'okf_vector', $vector, $k) RETURN node.id, distance")?;
                for row in conn.execute(
                    &mut stmt,
                    vec![
                        (
                            "vector",
                            Value::List(
                                LogicalType::Float,
                                query.iter().copied().map(Value::Float).collect(),
                            ),
                        ),
                        ("k", Value::Int64(k as i64)),
                    ],
                )? {
                    match row?.as_slice() {
                        [Value::String(id), Value::Double(distance)] => hits.push(SearchHit {
                            id: id.clone(),
                            score: *distance,
                        }),
                        _ => return Err(invalid("unexpected vector result shape")),
                    }
                }
            }
            hits.sort_by(|a, b| a.score.total_cmp(&b.score).then_with(|| a.id.cmp(&b.id)));
            if allowed.is_none() {
                hits.truncate(k);
            }
            Ok(hits)
        }
    }
}
