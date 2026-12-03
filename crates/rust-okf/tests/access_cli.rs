use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_okf"))
        .args(args)
        .current_dir(root)
        .env("HOME", root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .output()
        .unwrap()
}

fn fixture(root: &Path) {
    write(
        root,
        "lore.json",
        r#"{"roles":{"staff":{}},"identities":[{"name":"staffer","roles":["staff"]}],"docsets":{"public":{"paths":["/docs"],"aliases":["/manual"],"access":{"allow":{"guest":"ro"}}},"private":{"paths":["/docs/private"],"aliases":["/vault"],"access":{"allow":{"staff":"rw"}}}}}"#,
    );
    write(
        root,
        ".okf.toml",
        "[lore]\nvisible_docsets=['public','private']\n",
    );
    write(root, "docs/a.md", "---\ntype: T\n---\npublic needle\n");
    write(
        root,
        "docs/private/secret.md",
        "---\ntype: T\n---\nprivate needle\n",
    );
}

#[test]
fn local_cli_cannot_widen_guest_grants_through_config_or_aliases() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root);
    let graph = run(root, &["--lore", "lore.json", "--all", "graph"]);
    assert!(
        graph.status.success(),
        "{}",
        String::from_utf8_lossy(&graph.stderr)
    );
    let output = String::from_utf8(graph.stdout).unwrap();
    assert!(output.contains("lore:/docs/a.md"));
    assert!(!output.contains("secret.md"));
    let hidden = run(root, &["--lore", "lore.json", "graph", "/docs/private"]);
    assert!(!hidden.status.success());
    let hidden_alias = run(root, &["--lore", "lore.json", "graph", "/vault"]);
    assert!(!hidden_alias.status.success());
    let hidden_read = run(
        root,
        &["--lore", "lore.json", "read", "/manual", "private/secret"],
    );
    assert!(!hidden_read.status.success());
    assert!(!String::from_utf8_lossy(&hidden_read.stdout).contains("private needle"));
    let search = run(
        root,
        &[
            "--lore",
            "lore.json",
            "search",
            "/manual",
            "--text",
            "needle",
        ],
    );
    assert!(
        search.status.success(),
        "{}",
        String::from_utf8_lossy(&search.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&search.stdout).unwrap();
    assert_eq!(data["data"]["total"], 1);
    if let Ok(extensions) = std::env::var("OKF_TEST_EXTENSIONS") {
        let fts = run(
            root,
            &[
                "--lore",
                "lore.json",
                "search",
                "/manual",
                "--fts",
                "needle",
                "--extensions-dir",
                &extensions,
            ],
        );
        assert!(
            fts.status.success(),
            "{}",
            String::from_utf8_lossy(&fts.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fts.stdout).unwrap()["data"]["total"],
            1
        );
    }
}

#[test]
fn served_guest_view_refuses_hidden_paths_and_stales_on_grant_change() {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpStream,
        process::{Child, Stdio},
    };
    struct Server(Child);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root);
    let child = Command::new(env!("CARGO_BIN_EXE_okf"))
        .current_dir(root)
        .env("HOME", root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(["--lore", "lore.json", "serve", "/manual", "--port", "0"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut server = Server(child);
    let mut output = BufReader::new(server.0.stdout.take().unwrap());
    let mut url = String::new();
    assert!(output.read_line(&mut url).unwrap() > 0);
    let (host, token) = url
        .trim()
        .strip_prefix("http://")
        .unwrap()
        .split_once("/#")
        .unwrap();
    let request = |path: &str| {
        let mut stream = TcpStream::connect(host).unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    };
    assert!(request("/api/v1/read?path=lore%3A%2Fdocs%2Fa.md").starts_with("HTTP/1.1 200"));
    assert!(
        request("/api/v1/read?path=lore%3A%2Fdocs%2Fprivate%2Fsecret.md")
            .starts_with("HTTP/1.1 404")
    );
    write(
        root,
        "lore.json",
        r#"{"roles":{"staff":{}},"docsets":{"public":{"paths":["/docs"],"access":{"allow":{"staff":"ro"}}},"private":{"paths":["/docs/private"],"access":{"allow":{"staff":"rw"}}}}}"#,
    );
    assert!(request("/api/v1/graph").starts_with("HTTP/1.1 503"));
}
