use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn write(root: &Path, path: &str, content: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

#[test]
fn projected_serve_exposes_only_the_selected_snapshot_and_fails_closed() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream;
    use std::process::{Child, Stdio};
    struct Server(Child);
    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let checkout = root.join("checkout");
    fs::create_dir_all(checkout.join("docs")).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .arg(&checkout)
        .status()
        .unwrap()
        .success());
    write(
        root,
        "lore.json",
        r#"{"docsets":{"public":{"projection":{"store":"git/example/team/repo","subpath":"docs","exclude":["secret.md"]}}}}"#,
    );
    write(root, ".okf.toml", "[lore]\nvisible_docsets=['public']\n[lore.git_stores]\n\"git/example/team/repo\"='checkout'\n");
    write(
        root,
        "checkout/docs/public.md",
        "---\ntype: Table\n---\npublic",
    );
    write(
        root,
        "checkout/docs/secret.md",
        "---\ntype: Secret\n---\nsecret",
    );
    let child = Command::new(env!("CARGO_BIN_EXE_okf"))
        .current_dir(root)
        .env("HOME", root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(["--lore", "lore.json", "serve", "/public", "--port", "0"])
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
        stream
            .write_all(
                format!(
                    "GET {path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\n\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    };
    let public = request("/api/v1/read?path=lore%3A%2Fpublic%2Fpublic.md");
    assert!(public.starts_with("HTTP/1.1 200"));
    assert!(request("/api/v1/read?path=lore%3A%2Fpublic%2Fsecret.md").starts_with("HTTP/1.1 404"));
    write(root, "checkout/docs/public.md", "changed");
    assert!(request("/api/v1/graph").starts_with("HTTP/1.1 503"));
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_okf"))
        .current_dir(root)
        .env("HOME", root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn mapped_checkout_supports_context_search_and_incremental_refresh() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("checkout")).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .arg(root.join("checkout"))
        .status()
        .unwrap()
        .success());
    write(
        root,
        "lore.json",
        r#"{"docsets":{"public":{"aliases":["/manual"],"projection":{"store":"git/example/repo/docs","subpath":"docs","include":["**/*.md"],"exclude":["private/**"]}}}}"#,
    );
    write(root, ".okf.toml", "[lore]\nvisible_docsets = ['public']\n[lore.git_stores]\n\"git/example/repo/docs\" = 'checkout'\n");
    write(
        root,
        "checkout/docs/index.md",
        "---\nokf_version: '0.3'\n---\n",
    );
    write(
        root,
        "checkout/docs/a.md",
        "---\ntype: Table\ntitle: Public\n---\npublicneedle\n",
    );
    write(
        root,
        "checkout/docs/private/x.md",
        "---\ntype: Secret\n---\nsecretneedle\n",
    );
    let initial = run(root, &["--lore", "lore.json", "graph", "/manual"]);
    assert!(
        initial.status.success(),
        "{}",
        String::from_utf8_lossy(&initial.stderr)
    );
    let initial_data: serde_json::Value = serde_json::from_slice(&initial.stdout).unwrap();
    assert_eq!(initial_data["data"]["metrics"]["concepts"], 1);
    assert!(!String::from_utf8_lossy(&initial.stdout).contains("secret"));
    let selected = run(root, &["config", "set", "context", "lore:/manual"]);
    assert!(
        selected.status.success(),
        "{}",
        String::from_utf8_lossy(&selected.stderr)
    );
    let search = run(
        root,
        &[
            "--lore",
            "lore.json",
            "search",
            "/manual",
            "--text",
            "secretneedle",
        ],
    );
    assert!(
        search.status.success(),
        "{}",
        String::from_utf8_lossy(&search.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&search.stdout).unwrap();
    assert_eq!(data["data"]["total"], 0);
    if let Ok(extensions) = std::env::var("OKF_TEST_EXTENSIONS") {
        let search = run(
            root,
            &[
                "--lore",
                "lore.json",
                "search",
                "/manual",
                "--fts",
                "publicneedle",
                "--extensions-dir",
                &extensions,
            ],
        );
        assert!(
            search.status.success(),
            "{}",
            String::from_utf8_lossy(&search.stderr)
        );
        let data: serde_json::Value = serde_json::from_slice(&search.stdout).unwrap();
        assert_eq!(data["data"]["total"], 1);
    }
    write(
        root,
        "checkout/docs/a.md",
        "---\ntype: Table\ntitle: Public\n---\nnew content\n",
    );
    let updated = run(root, &["--lore", "lore.json", "graph", "/manual"]);
    assert!(
        updated.status.success(),
        "{}",
        String::from_utf8_lossy(&updated.stderr)
    );
    let data: serde_json::Value = serde_json::from_slice(&updated.stdout).unwrap();
    assert_eq!(data["generation"]["parsed_documents"], 1);
}

#[test]
fn visible_unavailable_projection_fails_all_and_implicit_but_not_explicit_selection() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        root,
        "lore.json",
        r#"{"docsets":{"docs":{"paths":["/docs"]},"remote":{"projection":{"store":"git/example/unmapped"}}}}"#,
    );
    write(root, "docs/a.md", "---\ntype: Table\n---\n");
    for args in [
        &["--lore", "lore.json", "--all", "graph"][..],
        &["--lore", "lore.json", "graph"][..],
    ] {
        let output = run(root, args);
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("unavailable projected docset"));
    }
    let explicit = run(root, &["--lore", "lore.json", "graph", "/docs"]);
    assert!(
        explicit.status.success(),
        "{}",
        String::from_utf8_lossy(&explicit.stderr)
    );
    write(root, ".okf.toml", "[lore]\nvisible_docsets=['docs']\n");
    let hidden = run(root, &["--lore", "lore.json", "--all", "graph"]);
    assert!(
        hidden.status.success(),
        "{}",
        String::from_utf8_lossy(&hidden.stderr)
    );
}
