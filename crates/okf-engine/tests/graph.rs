use okf_engine::graph::Graph;
use std::{fs, path::Path};

fn write(root: &Path, path: &str, data: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

#[test]
fn poc_graph_counts_occurrences_backlinks_and_legacy_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "index.md",
        "---\nokf_version: '0.2'\n---\n\n# Index\n",
    );
    write(
        root,
        "main.md",
        "---\ntype: Attested Computation\nsources:\n  - resource: /b.md\ncomputation: /logic.sql\nexecutor:\n  resource: /run.md\nattester:\n  resource: /verify.py\n---\n\n[B](/b.md) and [ref][ref] and [missing](/missing.md).\n\n[ref]: /ref.md\n",
    );
    for path in ["b.md", "ref.md", "run.md", "loose.md"] {
        write(root, path, "---\ntype: Concept\n---\n");
    }
    write(root, "logic.sql", "select 1");
    write(root, "verify.py", "pass");
    let graph = Graph::load(root).unwrap();
    assert_eq!(graph.metrics.concepts, 5);
    assert_eq!(graph.metrics.referenced_artifacts, 2);
    assert_eq!(graph.metrics.concept_pairs, 3);
    assert_eq!(graph.metrics.density, 0.15);
    assert_eq!(graph.metrics.isolated, 1);
    assert_eq!(graph.metrics.no_inbound, 2);
    assert_eq!(graph.backlinks("b.md").len(), 2);
    assert_eq!(graph.backlinks("verify.py")[0].span.start_line, 9);
    assert_eq!(graph.metrics.unresolved, 1);
    write(
        root,
        "nested/fallback.md",
        "---\ntype: Attested Computation\nruntime: sql\ncomputation: logic.sql\n---\n",
    );
    let graph = Graph::load(root).unwrap();
    let fallback = graph
        .references
        .iter()
        .find(|edge| edge.source == "nested/fallback.md")
        .unwrap();
    assert_eq!(fallback.target.as_deref(), Some("logic.sql"));
    assert_eq!(fallback.resolution, "legacy_root");
    write(
        root,
        "index.md",
        "---\nokf_version: '0.3'\n---\n\n# Index\n",
    );
    let graph = Graph::load(root).unwrap();
    assert_eq!(
        graph
            .references
            .iter()
            .find(|edge| edge.source == "nested/fallback.md")
            .unwrap()
            .resolution,
        "unresolved"
    );
}

#[test]
fn audit_follows_only_markdown_and_explicit_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "SKILL.md", "[A](a.md)\n[Index](index.md)\n");
    write(root, "index.md", "[B](b.md)\n");
    write(
        root,
        "a.md",
        "---\ntype: Thing\nsources:\n  - resource: /b.md\n---\n",
    );
    write(root, "b.md", "---\ntype: Thing\n---\n");
    let graph = Graph::load(root).unwrap();
    let audit = graph.audit("SKILL.md");
    assert_eq!(audit.distances["a.md"], Some(1));
    assert_eq!(audit.distances["b.md"], Some(2));
    assert!(!audit.passed);
    write(root, "index.md", "# Index\n");
    let audit = Graph::load(root).unwrap().audit("SKILL.md");
    assert_eq!(audit.unreachable, ["b.md"]);
}

#[test]
fn incremental_reuses_unchanged_documents_and_reresolves_references() {
    use okf_engine::graph::ParseCache;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "a.md", "---\ntype: Concept\n---\n[B](b.md)\n");
    write(root, "c.md", "---\ntype: Concept\n---\n");
    let mut cache = ParseCache::default();
    let (graph, parsed) = Graph::load_incremental(root, &mut cache).unwrap();
    assert_eq!(parsed, 2);
    assert_eq!(graph.references[0].resolution, "unresolved");
    assert_eq!(Graph::load_incremental(root, &mut cache).unwrap().1, 0);

    write(root, "b.md", "---\ntype: Concept\n---\n");
    let (graph, parsed) = Graph::load_incremental(root, &mut cache).unwrap();
    assert_eq!(parsed, 1);
    assert_eq!(graph.references[0].target.as_deref(), Some("b.md"));

    write(root, "a.md", "---\ntype: Concept\n---\n[B](b.md) changed\n");
    assert_eq!(Graph::load_incremental(root, &mut cache).unwrap().1, 1);
    std::fs::rename(root.join("b.md"), root.join("renamed.md")).unwrap();
    let (graph, parsed) = Graph::load_incremental(root, &mut cache).unwrap();
    assert_eq!(parsed, 1);
    assert_eq!(graph.references[0].resolution, "unresolved");
    std::fs::remove_file(root.join("c.md")).unwrap();
    let (graph, parsed) = Graph::load_incremental(root, &mut cache).unwrap();
    assert_eq!(parsed, 0);
    assert_eq!(
        serde_json::to_value(graph).unwrap(),
        serde_json::to_value(Graph::load(root).unwrap()).unwrap()
    );
}

#[test]
fn openlore_graph_respects_nested_ownership_and_cross_root_visibility() {
    use okf_engine::lore::Lore;
    use serde_json::json;
    use std::collections::BTreeSet;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "handbook/index.md",
        "---\nokf_version: '0.3'\n---\n\n# Docs\n",
    );
    write(root, "handbook/private/leak.md", "---\ntype: Hidden\n---\n");
    write(
        root,
        "handbook/main.md",
        "---\nid: 19284015-390b-42b7-8c67-156e62e370aa\ntype: Thing\nsources:\n  - resource: lore:/elsewhere/other.md\n---\n\n[Other](lore:/other/other.md) [Secret](lore:/docs/private/secret.md)\n",
    );
    write(
        root,
        "other/other.md",
        "---\nid: 19284015-390b-42b7-8c67-156e62e370aa\ntype: Thing\n---\n\nOther\n",
    );
    write(root, "secret/secret.md", "---\ntype: Secret\n---\n");
    let manifest = root.join("lore.json");
    fs::write(
        &manifest,
        json!({"docsets": {
            "docs": {"paths": [{"handbook": "/docs"}], "aliases": ["/manual"]},
            "other": {"paths": ["/other"], "aliases": ["/elsewhere"]},
            "private": {"paths": [{"secret": "/docs/private"}]},
            "remote": {"projection": {"store":"git/example"}}
        }})
        .to_string(),
    )
    .unwrap();
    let visibility = BTreeSet::from(["docs".to_string(), "other".to_string()]);
    let lore = Lore::load(&manifest, None, Some(visibility)).unwrap();
    let graph = Graph::load_lore(&lore, &[]).unwrap();
    assert_eq!(graph.metrics.concepts, 2);
    assert!(
        !graph
            .nodes
            .iter()
            .any(|node| node.path.contains("secret") || node.path.contains("leak"))
    );
    assert_eq!(graph.backlinks("lore:/other/other.md").len(), 2);
    assert_eq!(graph.metrics.concept_pairs, 1);
    let secret = graph
        .references
        .iter()
        .find(|edge| edge.raw.contains("secret"))
        .unwrap();
    assert_eq!(secret.resolution, "unavailable");
    assert!(secret.target.is_none());
    assert!(
        !graph
            .findings
            .iter()
            .any(|f| f.rule_id == "okf/id/duplicate")
    );
    let selected = Graph::load_lore(&lore, &["/manual"]).unwrap();
    assert_eq!(selected.metrics.concepts, 1);
    assert_eq!(
        selected
            .references
            .iter()
            .find(|edge| edge.raw == "lore:/other/other.md")
            .unwrap()
            .resolution,
        "unavailable"
    );
    assert!(Graph::load_lore(&lore, &["/docs/private"]).is_err());
}
