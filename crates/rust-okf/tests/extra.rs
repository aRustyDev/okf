#[path = "../src/extra.rs"]
mod extra;

use okf_engine::graph::Graph;
use std::{fs, path::Path};

fn write(root: &Path, path: &str, data: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

#[test]
fn catalog_and_map_use_graph_counts_and_preserve_authored_index() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "index.md",
        "---\nokf_version: '0.3'\n---\n\n# Index\n\nAuthored introduction.\n",
    );
    write(
        root,
        "tables/a.md",
        "---\ntype: Table\ntitle: A\ntags: [auth]\ndescription: Test\ngenerated:\n  at: 2025-01-01\n---\n\n[B](/tables/b.md) [B](/tables/b.md)\n",
    );
    write(
        root,
        "tables/b.md",
        "---\ntype: Table\ntimestamp: obsolete\n---\n",
    );
    let graph = Graph::load(root).unwrap();
    let catalog = extra::catalog(&graph);
    let group = catalog["groups"]["tables"].as_array().unwrap();
    assert_eq!(group.len(), 2);
    assert_eq!(group[0]["outgoing"], 1);
    assert_eq!(group[1]["incoming"], 1);
    assert_eq!(group[0]["status"], "stable");
    assert_eq!(group[0]["tags"][0], "auth");
    assert_eq!(group[0]["timestamp_source"], "generated.at");
    assert!(group[1]["timestamp"].is_null());
    let map = extra::map(&graph).unwrap();
    let dirs = map["directories"].as_array().unwrap();
    assert_eq!(dirs[0]["path"], ".");
    assert!(dirs[0]["body"]
        .as_str()
        .unwrap()
        .contains("Authored introduction."));
    assert_eq!(dirs[1]["path"], "tables");
    assert_eq!(dirs[1]["synthesized"], true);
    assert_eq!(dirs[1]["concepts"].as_array().unwrap().len(), 2);
}

#[test]
fn dependents_preserve_occurrences_and_explain_transitive_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "index.md", "---\nokf_version: '0.3'\n---\n");
    write(
        root,
        "a.md",
        "---\ntype: T\n---\n[B](b.md) [B again](b.md)\n",
    );
    write(root, "b.md", "---\ntype: T\n---\n[C](c.md)\n");
    write(root, "c.md", "---\ntype: T\n---\n[A](a.md)\n");
    let graph = Graph::load(root).unwrap();
    let direct = extra::dependents(&graph, "b", false, None).unwrap();
    let found = direct["dependents"].as_array().unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["path"], "a.md");
    assert_eq!(found[0]["occurrences"].as_array().unwrap().len(), 2);
    let transitive = extra::dependents(&graph, "b.md", true, None).unwrap();
    let found = transitive["dependents"].as_array().unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(found[1]["path"], "c.md");
    assert_eq!(found[1]["distance"], 2);
    assert_eq!(found[1]["witness"].as_array().unwrap().len(), 2);
    let depth_one = extra::dependents(&graph, "b", true, Some(1)).unwrap();
    assert_eq!(depth_one["dependents"].as_array().unwrap().len(), 1);
    assert!(extra::dependents(&graph, "b", true, Some(0)).is_err());
}

#[test]
fn catalog_scopes_nested_lore_roots_and_their_own_versions() {
    use okf_engine::lore::Lore;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "handbook/index.md", "---\nokf_version: '0.3'\n---\n");
    write(
        root,
        "handbook/table/a.md",
        "---\ntype: T\ntimestamp: obsolete\n---\n",
    );
    write(root, "private/index.md", "---\nokf_version: '0.2'\n---\n");
    write(
        root,
        "private/table/b.md",
        "---\ntype: T\ntimestamp: legacy\n---\n",
    );
    write(
        root,
        "lore.json",
        &serde_json::json!({"docsets": {
            "docs": {"paths": [{"handbook": "/docs"}]},
            "private": {"paths": [{"private": "/docs/private"}]}
        }})
        .to_string(),
    );
    let lore = Lore::load(&root.join("lore.json"), None, None).unwrap();
    let graph = Graph::load_lore(&lore, &[]).unwrap();
    let data = extra::catalog_scoped(&graph, &["/docs".into(), "/docs/private".into()]);
    assert!(data["groups"]["lore:/docs/table"][0]["timestamp"].is_null());
    assert_eq!(
        data["groups"]["lore:/docs/private/table"][0]["timestamp"],
        "legacy"
    );
}

#[test]
fn schema_reports_clap_arguments_and_rejects_unknown_commands() {
    let command = clap::Command::new("okf")
        .subcommand(clap::Command::new("read").arg(clap::Arg::new("target").required(true)));
    let schema = extra::schema(command.clone(), Some("read")).unwrap();
    assert_eq!(schema["schema_version"], 1);
    assert_eq!(schema["command"]["arguments"][0]["id"], "target");
    assert_eq!(schema["command"]["arguments"][0]["required"], true);
    assert!(extra::schema(command, Some("no-such-command")).is_err());
}
