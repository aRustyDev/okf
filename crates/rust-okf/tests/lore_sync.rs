#[path = "../src/lore_sync.rs"]
mod lore_sync;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

fn server(replies: Vec<(&'static str, Vec<u8>)>) -> (String, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let mut requests = Vec::new();
        for (status, response) in replies {
            let (mut s, _) = listener.accept().unwrap();
            let mut raw = Vec::new();
            let head_end = loop {
                let mut byte = [0];
                s.read_exact(&mut byte).unwrap();
                raw.push(byte[0]);
                if raw.ends_with(b"\r\n\r\n") {
                    break raw.len();
                }
            };
            let head = String::from_utf8_lossy(&raw);
            let length: usize = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(str::trim)
                        .and_then(|n| n.parse().ok())
                })
                .unwrap_or(0);
            let mut body = vec![0; length];
            s.read_exact(&mut body).unwrap();
            requests.push(format!(
                "{}\n{}",
                String::from_utf8_lossy(&raw[..head_end]),
                String::from_utf8_lossy(&body)
            ));
            write!(
                s,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response.len()
            )
            .unwrap();
            s.write_all(&response).unwrap();
        }
        requests
    });
    (format!("http://{addr}"), handle)
}
fn opts(url: String) -> lore_sync::Options {
    lore_sync::Options {
        server: url,
        api_path: "api".into(),
        store: "git/example/team/repo".into(),
    }
}
fn view(bytes: &[u8], id: &str) -> Vec<u8> {
    let hash = format!("{:x}", Sha256::digest(bytes));
    serde_json::to_vec(&serde_json::json!({"store":"git/example/team/repo", "latest":{"snapshot":id, "files":{"docs/a.md":{"sha256":hash,"size":bytes.len(),"mode":420}}}})).unwrap()
}
#[test]
fn captures_authenticated_scoped_snapshot_and_rechecks_it() {
    let id = "a".repeat(64);
    let payload = b"Hello";
    let v = view(payload, &id);
    let (url, task) = server(vec![
        ("200 OK", br#"{"identity":"alice"}"#.to_vec()),
        ("200 OK", v.clone()),
        ("200 OK", payload.to_vec()),
        ("200 OK", br#"{"identity":"alice"}"#.to_vec()),
        ("200 OK", v),
    ]);
    let snap = lore_sync::pull(&opts(url), "test-secret").unwrap();
    assert_eq!(snap.identity, "alice");
    assert_eq!(snap.snapshot, id);
    assert_eq!(snap.files["docs/a.md"], payload);
    let requests = task.join().unwrap();
    assert!(requests
        .iter()
        .all(|r| r.contains("Authorization: Bearer test-secret")));
    assert!(requests[2].starts_with("GET /api/docstore/git/example/team/repo?file=docs%2Fa.md"));
}
#[test]
fn rejects_changed_grants_or_wrong_file_bytes() {
    let id = "a".repeat(64);
    let v = view(b"Hello", &id);
    let (url, task) = server(vec![
        ("200 OK", br#"{"identity":"alice"}"#.to_vec()),
        ("200 OK", v),
        ("200 OK", b"Wrong".to_vec()),
    ]);
    assert!(lore_sync::pull(&opts(url), "token").is_err());
    task.join().unwrap();
    let v = view(b"Hello", &id);
    let (url, task) = server(vec![
        ("200 OK", br#"{"identity":"alice"}"#.to_vec()),
        ("200 OK", v),
        ("200 OK", b"Hello".to_vec()),
        ("403 Forbidden", b"denied".to_vec()),
    ]);
    assert!(lore_sync::pull(&opts(url), "token").is_err());
    task.join().unwrap();
}
#[test]
fn explicit_push_prepares_only_requested_blobs_and_commits() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("a.md"), "Hello").unwrap();
    let hash = format!("{:x}", Sha256::digest(b"Hello"));
    let snapshot = "b".repeat(64);
    let pending =
        serde_json::to_vec(&serde_json::json!({"snapshot":snapshot,"missing":[hash]})).unwrap();
    let commit = serde_json::to_vec(&serde_json::json!({"snapshot":snapshot})).unwrap();
    let (url, task) = server(vec![
        ("200 OK", br#"{"identity":"alice"}"#.to_vec()),
        ("200 OK", b"[]".to_vec()),
        ("200 OK", pending),
        ("200 OK", b"{}".to_vec()),
        ("200 OK", commit),
    ]);
    let result = lore_sync::push(&opts(url), "token", temp.path(), false).unwrap();
    assert_eq!(result["files"], 1);
    let requests = task.join().unwrap();
    assert!(requests[2].starts_with("POST /api/docstore/git/example/team/repo/snapshots"));
    assert!(requests[2].contains("\"type\":\"git\""));
    assert!(requests[3].contains("Hello"));
    assert!(requests[4].starts_with("POST /api/docstore/git/example/team/repo/snapshots/"));
}
#[test]
fn rejects_unsafe_server_and_store_before_connecting() {
    let mut o = opts("http://example.com".into());
    assert!(lore_sync::pull(&o, "token").is_err());
    o.server = "https://example.com".into();
    o.store = "../escape".into();
    assert!(lore_sync::pull(&o, "token").is_err());
}
#[test]
fn cli_pulls_scoped_graph_and_streams_file_without_cache() {
    let id = "c".repeat(64);
    let body = b"---\ntype: Table\ntitle: Server concept\n---\n\nBody\n";
    let v = view(body, &id);
    let who = br#"{"identity":"alice"}"#.to_vec();
    let (url, task) = server(vec![
        ("200 OK", who.clone()),
        ("200 OK", v.clone()),
        ("200 OK", body.to_vec()),
        ("200 OK", who.clone()),
        ("200 OK", v.clone()),
        ("200 OK", who),
        ("200 OK", v),
    ]);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_okf"))
        .env("OKF_OPENLORE_TOKEN", "secret")
        .args([
            "lore",
            "pull",
            "--server",
            &url,
            "--store",
            "git/example/team/repo",
            "--graph",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["schema"], "okf.lore.pull.v1");
    assert_eq!(value["snapshot"], id);
    assert_eq!(value["data"]["metrics"]["concepts"], 1);
    assert_eq!(value["data"]["root"], "openlore:");
    task.join().unwrap();
}
#[test]
fn dry_run_never_uploads_or_commits() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("a.md"), "Hello").unwrap();
    let hash = format!("{:x}", Sha256::digest(b"Hello"));
    let id = "d".repeat(64);
    let pending = serde_json::to_vec(&serde_json::json!({"snapshot":id,"missing":[hash]})).unwrap();
    let (url, task) = server(vec![
        ("200 OK", br#"{"identity":"alice"}"#.to_vec()),
        ("200 OK", b"[]".to_vec()),
        ("200 OK", pending),
    ]);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_okf"))
        .env("OKF_OPENLORE_TOKEN", "secret")
        .args([
            "lore",
            "push",
            "--server",
            &url,
            "--store",
            "git/example/team/repo",
            "--source",
            temp.path().to_str().unwrap(),
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["data"]["dry_run"], true);
    let requests = task.join().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests[2].starts_with("POST /api/docstore/git/example/team/repo/snapshots?dry_run=true")
    );
}
#[test]
fn cli_never_emits_file_when_grant_is_revoked_before_output() {
    let id = "a".repeat(64);
    let v = view(b"private", &id);
    let who = br#"{"identity":"alice"}"#.to_vec();
    let (url, task) = server(vec![
        ("200 OK", who.clone()),
        ("200 OK", v.clone()),
        ("200 OK", b"private".to_vec()),
        ("200 OK", who),
        ("200 OK", v),
        ("403 Forbidden", b"revoked".to_vec()),
    ]);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_okf"))
        .env("OKF_OPENLORE_TOKEN", "secret")
        .args([
            "lore",
            "pull",
            "--server",
            &url,
            "--store",
            "git/example/team/repo",
            "--file",
            "docs/a.md",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    task.join().unwrap();
}
#[test]
fn rejects_oversized_or_traversing_manifest_entries_before_fetch() {
    for (name, size) in [("safe.md", 8_388_609u64), ("../escape", 3)] {
        let id = "e".repeat(64);
        let hash = "a".repeat(64);
        let v = serde_json::to_vec(&serde_json::json!({"store":"git/example/team/repo", "latest":{"snapshot":id, "files":{name:{"sha256":hash,"size":size,"mode":420}}}})).unwrap();
        let (url, task) = server(vec![
            ("200 OK", br#"{"identity":"alice"}"#.to_vec()),
            ("200 OK", v),
        ]);
        assert!(lore_sync::pull(&opts(url), "secret").is_err());
        task.join().unwrap();
    }
}
#[test]
fn stops_stream_without_content_length_at_the_response_limit() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let task = thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut raw = Vec::new();
        loop {
            let mut byte = [0];
            s.read_exact(&mut byte).unwrap();
            raw.push(byte[0]);
            if raw.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
            .unwrap();
        let block = [b'x'; 16384];
        for _ in 0..300 {
            if s.write_all(&block).is_err() {
                break;
            }
        }
    });
    let error = match lore_sync::pull(&opts(format!("http://{addr}")), "secret") {
        Ok(_) => panic!("oversized response accepted"),
        Err(e) => e,
    };
    assert!(error.to_string().contains("exceeds") || error.to_string().contains("request failed"));
    task.join().unwrap();
}
#[test]
fn rejects_changed_projection_grants_even_if_the_manifest_is_unchanged() {
    let id = "a".repeat(64);
    let mut initial: serde_json::Value = serde_json::from_slice(&view(b"hello", &id)).unwrap();
    initial["owner"] = serde_json::json!("owner");
    initial["projections"] = serde_json::json!(["team", "personal"]);
    let mut updated = initial.clone();
    updated["projections"] = serde_json::json!(["personal"]);
    let (url, task) = server(vec![
        ("200 OK", br#"{"identity":"alice"}"#.to_vec()),
        ("200 OK", serde_json::to_vec(&initial).unwrap()),
        ("200 OK", b"hello".to_vec()),
        ("200 OK", br#"{"identity":"alice"}"#.to_vec()),
        ("200 OK", serde_json::to_vec(&updated).unwrap()),
    ]);
    assert!(lore_sync::pull(&opts(url), "secret").is_err());
    task.join().unwrap();
}
#[test]
fn scope_probes_allow_only_bounded_safe_paths_and_exact_rows() {
    let digest = "a".repeat(64);
    let reply = serde_json::to_vec(&serde_json::json!({"exit_code":0,"is_error":false,"stderr":"","stdout":format!("{digest}  /docs/a.md\n")})).unwrap();
    let (url, task) = server(vec![("200 OK", reply)]);
    let found = lore_sync::authorized_hashes(&opts(url), "token", &["/docs/a.md".into()]).unwrap();
    assert_eq!(found["/docs/a.md"], digest);
    let request = task.join().unwrap();
    assert!(request[0].contains("sha256sum /docs/a.md"));
    let invalid_options = opts("http://127.0.0.1:1".into());
    for path in [
        "/docs/../secret",
        "/docs/a;cat",
        "/docs/hi there",
        "/docs/$(x)",
    ] {
        assert!(lore_sync::authorized_hashes(&invalid_options, "token", &[path.into()]).is_err());
    }
    let reply = serde_json::to_vec(&serde_json::json!({"exit_code":0,"is_error":false,"stderr":"","stdout":"DOCSET GRANTS ATTRIBUTES PATH TARGET\n"})).unwrap();
    let (url, task) = server(vec![("200 OK", reply)]);
    assert!(lore_sync::authorized_docsets(&opts(url), "token")
        .unwrap()
        .starts_with("DOCSET"));
    assert!(task.join().unwrap()[0].contains("lore docsets"));
}
