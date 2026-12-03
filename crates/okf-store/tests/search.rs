use okf_store::search::{self, EmbeddingModel, ExtensionPaths, SearchDocument};
use std::collections::BTreeSet;
use std::path::PathBuf;

fn extensions() -> Option<ExtensionPaths> {
    let directory = PathBuf::from(std::env::var_os("OKF_TEST_EXTENSIONS")?);
    Some(ExtensionPaths {
        fts: directory.join("libfts.lbug_extension"),
        vector: Some(directory.join("libvector.lbug_extension")),
    })
}

fn doc(id: &str, body: &str, embedding: Option<Vec<f32>>) -> SearchDocument {
    SearchDocument {
        id: id.into(),
        title: id.into(),
        description: String::new(),
        body: body.into(),
        embedding,
    }
}

#[test]
fn in_memory_search_uses_real_extensions_and_preserves_filters() {
    let Some(paths) = extensions() else { return };
    let model = EmbeddingModel {
        name: "test".into(),
        revision: "1".into(),
        dimension: 3,
        recipe: "v1".into(),
    };
    let documents = vec![
        doc("a", "banana orchard", Some(vec![1., 0., 0.])),
        doc("b", "banana ocean", Some(vec![0., 1., 0.])),
    ];
    let hits = search::query_memory(
        &paths,
        &documents,
        Some(&model),
        search::MemoryQuery::FullText("banana"),
    )
    .unwrap();
    assert_eq!(hits.len(), 2);
    let hits = search::query_memory(
        &paths,
        &documents,
        Some(&model),
        search::MemoryQuery::Vector {
            query: &[1., 0., 0.],
            allowed: None,
            k: 2,
        },
    )
    .unwrap();
    assert_eq!(hits[0].id, "a");
    let allowed = BTreeSet::from(["b".to_owned()]);
    let hits = search::query_memory(
        &paths,
        &documents,
        Some(&model),
        search::MemoryQuery::Vector {
            query: &[1., 0., 0.],
            allowed: Some(&allowed),
            k: 1,
        },
    )
    .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "b");
}

#[test]
fn in_memory_filtered_vector_search_scores_every_eligible_document() {
    let Some(paths) = extensions() else { return };
    let model = EmbeddingModel {
        name: "test".into(),
        revision: "1".into(),
        dimension: 3,
        recipe: "v1".into(),
    };
    let documents = (0..205)
        .map(|n| {
            doc(
                &format!("d{n:03}"),
                "body",
                Some(vec![1., n as f32 + 1., 0.]),
            )
        })
        .collect::<Vec<_>>();
    let allowed = documents
        .iter()
        .map(|d| d.id.clone())
        .collect::<BTreeSet<_>>();
    let hits = search::query_memory(
        &paths,
        &documents,
        Some(&model),
        search::MemoryQuery::Vector {
            query: &[1., 1., 0.],
            allowed: Some(&allowed),
            k: 1,
        },
    )
    .unwrap();
    assert_eq!(hits.len(), 205);
    assert_eq!(hits[0].id, "d000");
    assert!(hits.windows(2).all(|pair| pair[0].score <= pair[1].score));
}

#[test]
fn native_search_indexes_and_checks_model_fingerprint() {
    let Some(paths) = extensions() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("search.lbdb");
    let model = EmbeddingModel {
        name: "test".into(),
        revision: "a".into(),
        dimension: 3,
        recipe: "v1".into(),
    };
    let docs = vec![
        doc("a", "banana orchard", Some(vec![1.0, 0.0, 0.0])),
        doc("b", "ocean", Some(vec![0.0, 1.0, 0.0])),
        doc("c", "orchard", None),
    ];
    search::build_search_index(&index, &paths, &docs, Some(&model)).unwrap();
    let hits = search::query_fts(&index, &paths, "banana").unwrap();
    assert_eq!(
        hits.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
        ["a"]
    );
    let hits = search::query_vector(&index, &paths, &model, &[1.0, 0.0, 0.0], None, 2).unwrap();
    assert_eq!(hits[0].id, "a");
    let allowed = BTreeSet::from(["b".to_owned()]);
    let hits =
        search::query_vector(&index, &paths, &model, &[1.0, 0.0, 0.0], Some(&allowed), 2).unwrap();
    assert_eq!(
        hits.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
        ["b"]
    );
    let allowed = BTreeSet::from(["a".to_owned(), "b".to_owned()]);
    let hits =
        search::query_vector(&index, &paths, &model, &[1.0, 0.0, 0.0], Some(&allowed), 1).unwrap();
    assert_eq!(
        hits.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    let mut mismatch = model.clone();
    mismatch.revision = "b".into();
    assert!(search::query_vector(&index, &paths, &mismatch, &[1.0, 0.0, 0.0], None, 2).is_err());
}

#[test]
fn rejects_mixed_dimensions_before_writing() {
    let paths = ExtensionPaths {
        fts: "unused".into(),
        vector: None,
    };
    let model = EmbeddingModel {
        name: "test".into(),
        revision: "a".into(),
        dimension: 3,
        recipe: "v1".into(),
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("search.lbdb");
    assert!(
        search::build_search_index(
            &path,
            &paths,
            &[doc("a", "text", Some(vec![1.0]))],
            Some(&model)
        )
        .is_err()
    );
    assert!(!path.exists());
}

#[test]
fn empty_and_fts_only_indexes_are_queryable() {
    let Some(mut paths) = extensions() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("empty.lbdb");
    paths.vector = None;
    search::build_search_index(&path, &paths, &[], None).unwrap();
    assert!(
        search::query_fts(&path, &paths, "banana")
            .unwrap()
            .is_empty()
    );
    let path = temp.path().join("changed.lbdb");
    search::build_search_index(&path, &paths, &[doc("b", "hello world", None)], None).unwrap();
    assert_eq!(
        search::query_fts(&path, &paths, "hello").unwrap()[0].id,
        "b"
    );
}

#[test]
fn provisioning_checks_integrity_before_writing() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let destination = temp.path().join("destination");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("libfts.lbug_extension"), b"modified").unwrap();
    assert!(search::provision_extensions(&source, &destination, false).is_err());
    assert!(!destination.exists());
    if let Some(paths) = extensions() {
        let parent = paths.fts.parent().unwrap();
        let installed = search::provision_extensions(parent, &destination, true).unwrap();
        assert!(installed.fts.is_file());
        assert!(installed.vector.unwrap().is_file());
    }
}

#[test]
fn empty_vector_index_can_be_built() {
    let Some(paths) = extensions() else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let index = temp.path().join("empty.lbdb");
    let model = EmbeddingModel {
        name: "test".into(),
        revision: "a".into(),
        dimension: 3,
        recipe: "v1".into(),
    };
    search::build_search_index(&index, &paths, &[], Some(&model)).unwrap();
    assert!(
        search::query_vector(&index, &paths, &model, &[1.0, 0.0, 0.0], None, 10)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn incremental_search_matches_clean_rebuild_across_changes() {
    let Some(paths) = extensions() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let initial = dir.path().join("initial.lbdb");
    let updated = dir.path().join("updated.lbdb");
    let rebuilt = dir.path().join("rebuilt.lbdb");
    let model = EmbeddingModel {
        name: "test".into(),
        revision: "a".into(),
        dimension: 3,
        recipe: "v1".into(),
    };
    let original = vec![
        doc("a", "oldtext apple", Some(vec![1.0, 0.0, 0.0])),
        doc("b", "removed banana", Some(vec![0.0, 1.0, 0.0])),
        doc("c", "carrot", None),
    ];
    search::build_search_index(&initial, &paths, &original, Some(&model)).unwrap();
    let next = vec![
        doc("a", "newtext apple", Some(vec![0.0, 1.0, 0.0])),
        doc("c", "carrot", None),
        doc("d", "newtext added", Some(vec![1.0, 0.0, 0.0])),
    ];
    search::update_search_index(&initial, &updated, &paths, &next, Some(&model)).unwrap();
    search::build_search_index(&rebuilt, &paths, &next, Some(&model)).unwrap();
    for term in ["oldtext", "removed", "newtext", "carrot"] {
        let incremental = search::query_fts(&updated, &paths, term).unwrap();
        let full = search::query_fts(&rebuilt, &paths, term).unwrap();
        assert_eq!(
            incremental.iter().map(|v| &v.id).collect::<Vec<_>>(),
            full.iter().map(|v| &v.id).collect::<Vec<_>>()
        );
        for (a, b) in incremental.iter().zip(full.iter()) {
            assert!((a.score - b.score).abs() < 1e-10);
        }
    }
    let permitted = BTreeSet::from(["a".to_owned(), "d".to_owned()]);
    let incremental = search::query_vector(
        &updated,
        &paths,
        &model,
        &[1.0, 0.0, 0.0],
        Some(&permitted),
        2,
    )
    .unwrap();
    let full = search::query_vector(
        &rebuilt,
        &paths,
        &model,
        &[1.0, 0.0, 0.0],
        Some(&permitted),
        2,
    )
    .unwrap();
    assert_eq!(incremental, full);
    let incremental =
        search::query_vector(&updated, &paths, &model, &[1.0, 0.0, 0.0], None, 3).unwrap();
    let full = search::query_vector(&rebuilt, &paths, &model, &[1.0, 0.0, 0.0], None, 3).unwrap();
    assert_eq!(incremental, full);
    assert_eq!(
        search::query_fts(&initial, &paths, "removed").unwrap()[0].id,
        "b"
    );
    let mut changed_model = model.clone();
    changed_model.revision = "b".into();
    let migrated = dir.path().join("migrated.lbdb");
    search::update_search_index(&updated, &migrated, &paths, &next, Some(&changed_model)).unwrap();
    assert!(search::query_vector(&migrated, &paths, &model, &[1.0, 0.0, 0.0], None, 2).is_err());
    assert!(
        search::query_vector(&migrated, &paths, &changed_model, &[1.0, 0.0, 0.0], None, 2).is_ok()
    );
    changed_model.dimension = 2;
    let resized = dir.path().join("resized.lbdb");
    let resized_docs = vec![doc("a", "newtext", Some(vec![1.0, 0.0]))];
    search::update_search_index(
        &migrated,
        &resized,
        &paths,
        &resized_docs,
        Some(&changed_model),
    )
    .unwrap();
    assert_eq!(
        search::query_vector(&resized, &paths, &changed_model, &[1.0, 0.0], None, 2).unwrap()[0].id,
        "a"
    );
}

#[test]
fn incremental_fts_only_handles_additions_and_removals() {
    let Some(mut paths) = extensions() else {
        return;
    };
    paths.vector = None;
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("before.lbdb");
    let updated = dir.path().join("after.lbdb");
    search::build_search_index(&original, &paths, &[doc("a", "apple", None)], None).unwrap();
    search::update_search_index(
        &original,
        &updated,
        &paths,
        &[doc("b", "banana", None)],
        None,
    )
    .unwrap();
    assert!(
        search::query_fts(&updated, &paths, "apple")
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        search::query_fts(&updated, &paths, "banana").unwrap()[0].id,
        "b"
    );
}
