use std::error::Error;

use okf_store::{GraphNode, GraphReference, GraphSnapshot, SnapshotStore};

fn fixture() -> GraphSnapshot {
    GraphSnapshot {
        nodes: vec![
            GraphNode {
                key: "users".into(),
                kind: "concept".into(),
                payload: "{\"type\":\"Table\"}".into(),
            },
            GraphNode {
                key: "orders".into(),
                kind: "concept".into(),
                payload: "{}".into(),
            },
        ],
        references: vec![
            GraphReference {
                key: "one".into(),
                source: "orders".into(),
                target: Some("users".into()),
                kind: "body".into(),
                raw: "users.md".into(),
                line: 4,
                payload: "{}".into(),
            },
            GraphReference {
                key: "two".into(),
                source: "orders".into(),
                target: None,
                kind: "source".into(),
                raw: "missing.md".into(),
                line: 8,
                payload: "{}".into(),
            },
        ],
    }
}

#[test]
fn publish_preserves_old_readers_and_reopens_current_generation() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let store = SnapshotStore::new(directory.path());
    let first = store.publish(&fixture())?;
    let old = store.current()?;
    assert_eq!(old.generation, first);
    let mut expected = fixture();
    expected.nodes.sort_by(|a, b| a.key.cmp(&b.key));
    assert_eq!(old.snapshot()?, expected);
    let mut edited = fixture();
    edited.nodes[0].payload = "{\"type\":\"User\"}".into();
    let second = store.publish(&edited)?;
    assert_ne!(first, second);
    assert_eq!(old.snapshot()?, expected);
    edited.nodes.sort_by(|a, b| a.key.cmp(&b.key));
    let current = SnapshotStore::new(directory.path()).current()?;
    assert_eq!(current.generation, second);
    assert_eq!(current.snapshot()?, edited);
    Ok(())
}

#[test]
fn invalid_snapshot_and_incomplete_generation_leave_current_unchanged() -> Result<(), Box<dyn Error>>
{
    let directory = tempfile::tempdir()?;
    let store = SnapshotStore::new(directory.path());
    let first = store.publish(&fixture())?;
    let mut invalid = fixture();
    invalid.references[0].target = Some("nonexistent".into());
    assert!(store.publish(&invalid).is_err());
    let stale = directory.path().join(".staging-interrupted");
    std::fs::create_dir(&stale)?;
    std::fs::write(stale.join("graph.lbdb"), "partial")?;
    assert_eq!(store.current()?.generation, first);
    let second = store.publish(&fixture())?;
    assert!(!stale.exists());
    assert_eq!(store.current()?.generation, second);
    std::fs::write(directory.path().join("CURRENT"), "../escape\n")?;
    assert!(store.current().is_err());
    Ok(())
}

#[test]
fn incremental_updates_match_clean_rebuild_after_renames_and_deletions()
-> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let store = SnapshotStore::new(directory.path().join("incremental"));
    store.publish(&fixture())?;
    let old = store.current()?;

    let mut changed = fixture();
    changed.nodes.retain(|node| node.key != "users");
    changed.nodes.push(GraphNode {
        key: "accounts".into(),
        kind: "concept".into(),
        payload: "{\"type\":\"Table\"}".into(),
    });
    changed.nodes.push(GraphNode {
        key: "events".into(),
        kind: "artifact".into(),
        payload: "{}".into(),
    });
    changed.references[0].target = Some("accounts".into());
    changed.references[0].raw = "accounts.md".into();
    changed.references[1].target = Some("events".into());
    changed.references[1].raw = "events".into();
    changed.references.push(GraphReference {
        key: "new".into(),
        source: "accounts".into(),
        target: Some("orders".into()),
        kind: "body".into(),
        raw: "orders.md".into(),
        line: 2,
        payload: "{}".into(),
    });
    store.publish(&changed)?;

    let clean = SnapshotStore::new(directory.path().join("clean"));
    clean.publish(&changed)?;
    assert_eq!(store.current()?.snapshot()?, clean.current()?.snapshot()?);
    let mut before = fixture();
    before.nodes.sort_by(|left, right| left.key.cmp(&right.key));
    assert_eq!(old.snapshot()?, before);

    changed.references.clear();
    changed.nodes.retain(|node| node.key == "accounts");
    store.publish(&changed)?;
    let actual = store.current()?.snapshot()?;
    assert_eq!(actual, changed);
    Ok(())
}
