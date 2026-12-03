use std::{collections::BTreeSet, fs, path::Path};

use okf_engine::{graph::Graph, lore::Lore};

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn guest_acl_hides_nested_boundaries_and_cannot_be_widened() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "lore.json",
        r#"{
        "roles":{"staff":{}},
        "identities":[{"name":"agent","roles":["staff"]}],
        "docsets":{
          "public":{"paths":["/docs"],"aliases":["/manual"],"access":{"allow":{"guest":"ro"}}},
          "secret":{"paths":["/docs/private"],"aliases":["/vault"],"access":{"allow":{"staff":"rw"}}},
          "denied":{"paths":["/denied"],"access":{"allow":{"guest":"ro"},"deny":["guest"]}}
        }}"#,
    );
    write(root, "docs/a.md", "---\ntype: Table\n---\npublic\n");
    write(
        root,
        "docs/private/secret.md",
        "---\ntype: Table\n---\nsecret\n",
    );
    // The denied source is deliberately absent: a denied mount is never opened.
    let request = BTreeSet::from(["public".into(), "secret".into(), "denied".into()]);
    let lore = Lore::load(&root.join("lore.json"), None, Some(request)).unwrap();
    assert_eq!(lore.visible_mounts().count(), 1);
    assert!(lore.resolve("/manual").is_ok());
    assert!(lore.resolve("/docs/private").is_err());
    assert!(lore.resolve("/vault").is_err());
    assert!(lore.resolve("/denied").is_err());
    assert_eq!(lore.owner("/docs/private/secret.md"), Some("secret"));
    let graph = Graph::load_lore(&lore, &["/manual"]).unwrap();
    assert!(graph.nodes.iter().any(|node| node.path.ends_with("/a.md")));
    assert!(
        !graph
            .nodes
            .iter()
            .any(|node| node.path.contains("secret.md"))
    );
}

#[test]
fn visible_child_is_not_denied_by_ungranted_parent() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "docs/private/page.md", "---\ntype: T\n---\n");
    write(root, "docs/secret.md", "---\ntype: T\n---\n");
    write(
        root,
        "lore.json",
        r#"{"docsets":{
        "parent":{"paths":["/docs"]},
        "child":{"paths":["/docs/private"],"access":{"allow":{"guest":"ro"}}}
    }}"#,
    );
    let lore = Lore::load(&root.join("lore.json"), None, None).unwrap();
    assert!(lore.resolve("/docs").is_err());
    assert!(lore.resolve("/docs/private").is_ok());
    let graph = Graph::load_lore(&lore, &["/docs/private"]).unwrap();
    assert_eq!(graph.metrics.concepts, 1);
    assert!(
        !graph
            .nodes
            .iter()
            .any(|node| node.path.ends_with("secret.md"))
    );
}

#[test]
fn malformed_or_unsupported_grants_fail_closed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for access in [
        r#"{"allow":{"guest":"rw"}}"#,
        r#"{"allow":{"guest":"publish"}}"#,
        r#"{"allow":{"staff":"plugin-grant"}}"#,
        r#"{"allow":{"guest":17}}"#,
        r#"{"deny":"guest","allow":{"guest":"ro"}}"#,
    ] {
        write(
            root,
            "lore.json",
            &format!(r#"{{"docsets":{{"a":{{"paths":["/a"],"access":{access}}}}}}}"#),
        );
        assert!(
            Lore::load(&root.join("lore.json"), None, None).is_err(),
            "{access}"
        );
    }
}

#[test]
fn auth_fields_without_guest_grant_deny_and_legacy_manifests_keep_their_view() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(root, "a/page.md", "---\ntype: T\n---\n");
    write(
        root,
        "lore.json",
        r#"{"identities":[{"name":"owner","home":"a"}],"default":{"a":"ro"},"docsets":{"a":{"paths":["/a"]}}}"#,
    );
    let guest = Lore::load(&root.join("lore.json"), None, None).unwrap();
    assert_eq!(guest.visible_mounts().count(), 0);
    assert!(guest.resolve("/a").is_err());
    write(root, "lore.json", r#"{"docsets":{"a":{"paths":["/a"]}}}"#);
    let legacy = Lore::load(&root.join("lore.json"), None, None).unwrap();
    assert_eq!(legacy.visible_mounts().count(), 1);
}
