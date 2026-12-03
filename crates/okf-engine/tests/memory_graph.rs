use okf_engine::graph::Graph;
use std::collections::BTreeMap;

#[test]
fn projected_memory_resolves_only_visible_single_root_and_diagnoses_ids() {
    let id = "c421967e-cdb5-4265-bf61-54accc8d3090";
    let files = BTreeMap::from([
        ("index.md".to_owned(), b"---\nokf_version: '0.3'\n---\n# Index\n".to_vec()),
        ("a.md".to_owned(), format!("---\ntype: T\nid: {id}\n---\n[relative](b.md) [absolute](/b.md) [lore](lore:/docs/b.md) [hidden](lore:/docs/private/secret.md) [other](lore:/other/x.md)\n").into_bytes()),
        ("b.md".to_owned(), format!("---\ntype: T\nid: {id}\n---\n").into_bytes()),
    ]);
    let graph = Graph::load_projected_memory("/docs", &files).unwrap();
    assert_eq!(graph.metrics.concepts, 2);
    let refs = &graph.references;
    assert_eq!(refs.len(), 5);
    assert!(
        refs[..3]
            .iter()
            .all(|r| r.target.as_deref() == Some("lore:/docs/b.md") && r.resolution == "resolved")
    );
    assert!(
        refs[3..]
            .iter()
            .all(|r| r.target.is_none() && r.resolution == "unavailable")
    );
    assert_eq!(
        graph
            .findings
            .iter()
            .filter(|f| f.rule_id == "okf/id/duplicate")
            .count(),
        2
    );
    assert!(graph.nodes.iter().all(|n| n.uuid.is_none()));
}

#[test]
fn projected_memory_rejects_unsafe_paths() {
    for key in [
        "../escape.md",
        "/absolute.md",
        "a/../b.md",
        ".hidden/x.md",
        "x\\y.md",
    ] {
        assert!(
            Graph::load_projected_memory("/docs", &BTreeMap::from([(key.into(), Vec::new())]))
                .is_err(),
            "{key}"
        );
    }
    assert!(Graph::load_projected_memory("/docs/../secret", &BTreeMap::new()).is_err());
}
