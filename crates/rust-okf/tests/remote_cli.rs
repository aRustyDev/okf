use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::Duration;

struct Server {
    url: String,
    stop: Arc<AtomicBool>,
    commands: Arc<Mutex<Vec<String>>>,
    task: Option<thread::JoinHandle<()>>,
}

impl Server {
    fn start(granted: bool, revoke_at: usize, mismatch_at: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let commands = Arc::new(Mutex::new(Vec::new()));
        let end = stop.clone();
        let captured = commands.clone();
        let task = thread::spawn(move || {
            let public = b"---\ntype: T\ntitle: Visible\ntags: [auth]\n---\n\npublic needle\n";
            let secret = b"---\ntype: T\ntitle: Secret\n---\n\nprivate needle\n";
            let hash_public = format!("{:x}", Sha256::digest(public));
            let hash_secret = format!("{:x}", Sha256::digest(secret));
            let view = serde_json::json!({"store":"git/example/team/repo","owner":"owner", "projections":["docs"], "latest":{"snapshot":"a".repeat(64),"files":{
                "source/public.md":{"sha256":hash_public,"size":public.len(),"mode":420},
                "source/private/secret.md":{"sha256":hash_secret,"size":secret.len(),"mode":420}
            }}});
            let mut table_count = 0;
            let mut hash_count = 0;
            while !end.load(Ordering::SeqCst) {
                let (mut socket, _) = match listener.accept() {
                    Ok(value) => value,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(e) => panic!("accept: {e}"),
                };
                // Darwin inherits O_NONBLOCK from the listener; Linux does not.
                // An early accept must wait for the client's request bytes.
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut raw = Vec::new();
                while !raw.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    if socket.read_exact(&mut byte).is_err() {
                        break;
                    }
                    raw.push(byte[0]);
                }
                let head = String::from_utf8(raw).unwrap();
                let Some(first) = head.lines().next() else {
                    continue;
                };
                assert!(head
                    .lines()
                    .any(|line| line.eq_ignore_ascii_case("authorization: Bearer test-token")));
                let size = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|n| n.trim().parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                let mut body = vec![0; size];
                socket.read_exact(&mut body).unwrap();
                let (status, data) = if first.starts_with("GET /api/docstore/identity ") {
                    ("200 OK", br#"{"identity":"owner"}"#.to_vec())
                } else if first.contains("?file=source%2Fpublic.md") {
                    ("200 OK", public.to_vec())
                } else if first.contains("?file=source%2Fprivate%2Fsecret.md") {
                    ("200 OK", secret.to_vec())
                } else if first.starts_with("GET /api/docstore/git/example/team/repo ") {
                    ("200 OK", serde_json::to_vec(&view).unwrap())
                } else if first.starts_with("POST /api/shell ") {
                    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    let command = value["command"].as_str().unwrap().to_owned();
                    captured.lock().unwrap().push(command.clone());
                    let stdout = if command == "lore docsets" {
                        table_count += 1;
                        if granted && table_count < revoke_at {
                            "DOCSET GRANTS ATTRIBUTES PATH TARGET\ndocs ro - /docs -\n".to_owned()
                        } else {
                            "DOCSET GRANTS ATTRIBUTES PATH TARGET\n".to_owned()
                        }
                    } else {
                        assert_eq!(command, "sha256sum /docs/public.md");
                        hash_count += 1;
                        let hash = if hash_count >= mismatch_at {
                            "0".repeat(64)
                        } else {
                            hash_public.clone()
                        };
                        format!("{hash}  /docs/public.md\n")
                    };
                    ("200 OK", serde_json::to_vec(&serde_json::json!({"is_error":false,"exit_code":0,"stderr":"","stdout":stdout})).unwrap())
                } else {
                    panic!("unexpected request {first}");
                };
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    data.len()
                )
                .unwrap();
                socket.write_all(&data).unwrap();
            }
        });
        Self {
            url,
            stop,
            commands,
            task: Some(task),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.task.take().unwrap().join().unwrap();
    }
}

#[test]
fn test_server_waits_for_a_delayed_request() {
    let server = Server::start(true, usize::MAX, usize::MAX);
    let address = server.url.strip_prefix("http://").unwrap();
    let mut socket = TcpStream::connect(address).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    thread::sleep(Duration::from_millis(50));
    write!(socket, "GET /api/docstore/identity HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer test-token\r\nConnection: close\r\n\r\n").unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(response.contains("\"identity\":\"owner\""), "{response}");
}

fn setup(root: &Path) {
    std::fs::create_dir(root.join("tmp")).unwrap();
    std::fs::write(root.join("lore.json"), r#"{"roles":{"owner":{}},"docsets":{"docs":{"projection":{"store":"git/example/team/repo","subpath":"source"},"access":{"allow":{"owner":"ro"}}},"hidden":{"paths":["/docs/private"],"access":{"deny":["owner"]}}}}"#).unwrap();
}

fn run(root: &Path, server: &Server, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_okf"))
        .current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root.join("tmp"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("OKF_OPENLORE_TOKEN", "test-token")
        .args(["--lore", "lore.json", "--lore-server", &server.url])
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn authenticated_graph_and_literal_search_exclude_nested_denied_files() {
    let temp = tempfile::tempdir().unwrap();
    setup(temp.path());
    let server = Server::start(true, usize::MAX, usize::MAX);
    let graph = run(temp.path(), &server, &["graph", "/docs"]);
    assert!(
        graph.status.success(),
        "{}",
        String::from_utf8_lossy(&graph.stderr)
    );
    let output = String::from_utf8(graph.stdout).unwrap();
    assert!(output.contains("public.md"));
    assert!(!output.contains("secret.md"));
    let search = run(
        temp.path(),
        &server,
        &["search", "/docs", "--text", "needle"],
    );
    assert!(
        search.status.success(),
        "{}",
        String::from_utf8_lossy(&search.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&search.stdout).unwrap();
    assert_eq!(data["data"]["total"], 1);
    assert!(!String::from_utf8_lossy(&search.stdout).contains("secret.md"));
    assert!(!temp.path().join("cache").exists());
    assert_eq!(
        std::fs::read_dir(temp.path().join("tmp")).unwrap().count(),
        0
    );
    assert!(server
        .commands
        .lock()
        .unwrap()
        .iter()
        .all(|cmd| !cmd.contains("secret.md")));
}

#[test]
fn owner_cannot_use_denied_docset_or_stale_grant() {
    for (granted, revoke_at) in [(false, usize::MAX), (true, 3)] {
        let temp = tempfile::tempdir().unwrap();
        setup(temp.path());
        let server = Server::start(granted, revoke_at, usize::MAX);
        let output = run(temp.path(), &server, &["graph", "/docs"]);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn changed_server_mapping_hash_suppresses_output() {
    let temp = tempfile::tempdir().unwrap();
    setup(temp.path());
    let server = Server::start(true, usize::MAX, 2);
    let output = run(temp.path(), &server, &["graph", "/docs"]);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("secret.md"));
}

#[test]
fn authenticated_fulltext_and_vector_search_stay_in_memory() {
    let Some(extensions) = std::env::var_os("OKF_TEST_EXTENSIONS") else {
        return;
    };
    let extensions = extensions.to_str().unwrap();
    let temp = tempfile::tempdir().unwrap();
    setup(temp.path());
    let server = Server::start(true, usize::MAX, usize::MAX);
    let output = run(
        temp.path(),
        &server,
        &[
            "search",
            "/docs",
            "--fts",
            "needle",
            "--type",
            "T",
            "--tag",
            "auth",
            "--status",
            "stable",
            "--extensions-dir",
            extensions,
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(data["data"]["total"], 1);
    assert_eq!(data["data"]["mode"], "fts");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("secret.md"));
    if let Ok(model) = std::env::var("OKF_TEST_MODEL_DIR") {
        let output = run(
            temp.path(),
            &server,
            &[
                "search",
                "/docs",
                "--semantic",
                "needle",
                "--type",
                "T",
                "--tag",
                "auth",
                "--extensions-dir",
                extensions,
                "--model-dir",
                &model,
            ],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let data: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(data["data"]["total"], 1);
        assert_eq!(data["data"]["mode"], "semantic");
        assert!(data["data"]["candidate_window"].is_null());
        assert!(!String::from_utf8_lossy(&output.stdout).contains("secret.md"));
    }
    assert!(!temp.path().join("cache").exists());
    assert_eq!(
        std::fs::read_dir(temp.path().join("tmp")).unwrap().count(),
        0
    );
    assert!(server
        .commands
        .lock()
        .unwrap()
        .iter()
        .all(|cmd| !cmd.contains("secret.md")));
}

#[test]
fn authenticated_search_suppresses_output_when_grant_is_revoked() {
    let Some(extensions) = std::env::var_os("OKF_TEST_EXTENSIONS") else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    setup(temp.path());
    let server = Server::start(true, 3, usize::MAX);
    let output = run(
        temp.path(),
        &server,
        &[
            "search",
            "/docs",
            "--fts",
            "needle",
            "--extensions-dir",
            extensions.to_str().unwrap(),
        ],
    );
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!temp.path().join("cache").exists());
    assert_eq!(
        std::fs::read_dir(temp.path().join("tmp")).unwrap().count(),
        0
    );
}

#[test]
fn authenticated_search_rejects_modified_extension_without_leaking_data() {
    let temp = tempfile::tempdir().unwrap();
    setup(temp.path());
    std::fs::create_dir(temp.path().join("bad-extensions")).unwrap();
    std::fs::write(
        temp.path().join("bad-extensions/libfts.lbug_extension"),
        b"tampered",
    )
    .unwrap();
    let server = Server::start(true, usize::MAX, usize::MAX);
    let output = run(
        temp.path(),
        &server,
        &[
            "search",
            "/docs",
            "--fts",
            "needle",
            "--extensions-dir",
            "bad-extensions",
        ],
    );
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("checksum mismatch"));
    assert!(!temp.path().join("cache").exists());
    assert_eq!(
        std::fs::read_dir(temp.path().join("tmp")).unwrap().count(),
        0
    );
}

#[test]
fn rejects_unsafe_remote_modes_without_contacting_server() {
    let temp = tempfile::tempdir().unwrap();
    setup(temp.path());
    let server = Server::start(true, usize::MAX, usize::MAX);
    for args in [
        &["list", "/docs"][..],
        &["graph", "/docs", "--all"][..],
        &["graph", "/docs;echo"][..],
    ] {
        let result = run(temp.path(), &server, args);
        assert!(
            !result.status.success(),
            "unexpected success for {args:?}: {}",
            String::from_utf8_lossy(&result.stdout)
        );
        assert!(result.stdout.is_empty());
    }
    assert!(server.commands.lock().unwrap().is_empty());
}
