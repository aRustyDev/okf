use okf_engine::{
    graph::Graph,
    index::{IndexError, plan_index},
};
use std::{fs, path::Path};

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

#[test]
fn preserves_authored_content_and_is_idempotent() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let original = "---\nokf_version: '0.3'\ntitle: My bundle\n---\n\n# Authored\n\nKeep this.\n";
    write(root, "index.md", original);
    write(
        root,
        "tables/a.md",
        "---\ntype: Table\ntitle: Alpha\ndescription: A table\n---\n\n[missing](/future.md)\n",
    );
    let graph = Graph::load(root).unwrap();
    assert!(matches!(
        plan_index(&graph, true),
        Err(IndexError::StructuralFindings)
    ));
    let plan = plan_index(&graph, false).unwrap();
    assert_eq!(
        plan.changed_paths().collect::<Vec<_>>(),
        [Path::new("index.md"), Path::new("tables/index.md")]
    );
    assert_eq!(fs::read_to_string(root.join("index.md")).unwrap(), original);
    plan.apply().unwrap();
    let root_index = fs::read_to_string(root.join("index.md")).unwrap();
    assert!(root_index.starts_with(original));
    assert!(root_index.contains("[tables](tables/index.md)"));
    let index = fs::read_to_string(root.join("tables/index.md")).unwrap();
    assert!(index.contains("[Alpha](a.md) - A table"));
    let plan = plan_index(&Graph::load(root).unwrap(), false).unwrap();
    assert!(plan.is_empty());
}

#[test]
fn conflicts_abort_before_other_files_are_changed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "index.md", "# Original\n");
    write(root, "tables/a.md", "---\ntype: Table\n---\n");
    let plan = plan_index(&Graph::load(root).unwrap(), false).unwrap();
    write(root, "index.md", "# Edited since planning\n");
    assert!(matches!(plan.apply(), Err(IndexError::Conflict(_))));
    assert_eq!(
        fs::read_to_string(root.join("index.md")).unwrap(),
        "# Edited since planning\n"
    );
    assert!(!root.join("tables/index.md").exists());
}

#[test]
fn rejects_ambiguous_markers_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "index.md", "<!-- okf:contents:start -->\n");
    write(root, "a.md", "---\ntype: Table\n---\n");
    assert!(matches!(
        plan_index(&Graph::load(root).unwrap(), false),
        Err(IndexError::InvalidMarkers(_))
    ));
    assert_eq!(
        fs::read_to_string(root.join("index.md")).unwrap(),
        "<!-- okf:contents:start -->\n"
    );
}
