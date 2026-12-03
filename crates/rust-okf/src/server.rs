//! Loopback-only, read-only bundle browser.
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use okf_engine::graph::Graph;
use serde_json::{json, Value};

const PAGE: &str = r##"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>OKF browser</title>
<style>body{font:16px system-ui,sans-serif;max-width:1100px;margin:2rem auto;padding:0 1rem;color:#17222f}header{display:flex;gap:1rem;align-items:center}input{padding:.6rem;width:22rem;max-width:70%}main{display:grid;grid-template-columns:minmax(200px,1fr) 3fr;gap:2rem}button{border:0;background:none;cursor:pointer;color:#205389;text-align:left}li{margin:.5rem 0}pre{white-space:pre-wrap;overflow-wrap:anywhere;background:#f3f5f7;padding:1rem;line-height:1.5}@media(max-width:600px){main{display:block}}</style></head>
<body><header><h1>Knowledge browser</h1><input id="query" placeholder="Search" aria-label="Search concepts"></header><main><nav><ul id="list"></ul></nav><article><h2 id="title">Select a concept</h2><div id="content"></div><h3>Incoming references</h3><ul id="backlinks"></ul></article></main>
<script>
const token=location.hash.slice(1); const headers={Authorization:'Bearer '+token};
async function api(path){let r=await fetch(path,{headers}); if(!r.ok) throw Error(await r.text()); return r.json()}
function render(text){const root=document.querySelector('#content');root.replaceChildren();let code=null;for(const line of text.split('\n')){if(line.startsWith('```')){if(code){root.append(code);code=null}else{code=document.createElement('pre')}continue}if(code){code.textContent+=line+'\n';continue}const heading=line.match(/^(#{1,6})\s+(.*)$/);let node=document.createElement(heading?'h'+heading[1].length:'p');node.textContent=heading?heading[2]:line;root.append(node)}if(code)root.append(code)}
async function show(path){let doc=await api('/api/v1/read?path='+encodeURIComponent(path));document.querySelector('#title').textContent=path;render(doc.content);let b=await api('/api/v1/backlinks?path='+encodeURIComponent(path));let list=document.querySelector('#backlinks');list.replaceChildren();for(let x of b.backlinks){let li=document.createElement('li');let button=document.createElement('button');button.textContent=x.source+':'+x.span.start_line;button.onclick=()=>show(x.source);li.append(button);list.append(li)}}
async function load(){let q=document.querySelector('#query').value;let data=await api('/api/v1/search?text='+encodeURIComponent(q));let list=document.querySelector('#list');list.replaceChildren();for(let node of data.concepts){let li=document.createElement('li');let button=document.createElement('button');button.textContent=node.title||node.path;button.onclick=()=>show(node.path);li.append(button);list.append(li)}}
document.querySelector('#query').addEventListener('input',()=>load().catch(e=>document.querySelector('#content').textContent=e.message));load().catch(e=>document.querySelector('#content').textContent=e.message);
</script></body></html>"##;

struct Response {
    code: u16,
    content_type: &'static str,
    body: Vec<u8>,
}
fn response(code: u16, content_type: &'static str, body: impl Into<Vec<u8>>) -> Response {
    Response {
        code,
        content_type,
        body: body.into(),
    }
}
fn json_response(value: Value) -> Response {
    response(200, "application/json; charset=utf-8", value.to_string())
}

fn decode(value: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(value.len());
    let value = value.as_bytes();
    let mut i = 0;
    while i < value.len() {
        match value[i] {
            b'%' => {
                let digits = std::str::from_utf8(value.get(i + 1..i + 3)?).ok()?;
                bytes.push(u8::from_str_radix(digits, 16).ok()?);
                i += 3;
            }
            b'+' => {
                bytes.push(b' ');
                i += 1;
            }
            byte => {
                bytes.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(bytes).ok()
}
fn query(target: &str, key: &str) -> Option<String> {
    let query = target.split_once('?')?.1;
    for part in query.split('&') {
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        if decode(name).as_deref() == Some(key) {
            return decode(value);
        }
    }
    None
}
fn read_page(graph: &Graph, path: &str) -> Option<String> {
    if !graph
        .nodes
        .iter()
        .any(|node| node.path == path && path.ends_with(".md"))
    {
        return None;
    }
    let target = graph.root.join(path);
    // Check each component so an existing symlink cannot redirect a visible path.
    let mut current = graph.root.clone();
    for part in Path::new(path).components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return None;
        }
        current.push(part);
        if std::fs::symlink_metadata(&current)
            .ok()?
            .file_type()
            .is_symlink()
        {
            return None;
        }
    }
    std::fs::read_to_string(target).ok()
}
struct Snapshot {
    graph: Graph,
    pages: BTreeMap<String, String>,
    current: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

impl Snapshot {
    fn new(graph: Graph) -> Self {
        let pages = graph
            .nodes
            .iter()
            .filter_map(|node| {
                read_page(&graph, &node.path).map(|content| (node.path.clone(), content))
            })
            .collect();
        Self {
            graph,
            pages,
            current: None,
        }
    }
}

fn endpoint(snapshot: &Snapshot, target: &str) -> Response {
    let graph = &snapshot.graph;
    let path = target.split('?').next().unwrap_or("");
    match path {
        "/api/v1/graph" => json_response(json!({"schema":"okf.graph.v1", "data": graph})),
        "/api/v1/catalog" => json_response(
            json!({"schema":"okf.catalog.v1", "concepts": graph.nodes.iter().filter(|node| node.kind == "concept").collect::<Vec<_>>() }),
        ),
        "/api/v1/read" => {
            let Some(path) = query(target, "path") else {
                return response(400, "text/plain", "missing path");
            };
            match snapshot.pages.get(&path) {
                Some(content) => {
                    json_response(json!({"schema":"okf.read.v1", "path":path, "content":content}))
                }
                None => response(404, "text/plain", "page not found"),
            }
        }
        "/api/v1/backlinks" => {
            let Some(path) = query(target, "path") else {
                return response(400, "text/plain", "missing path");
            };
            if !graph.nodes.iter().any(|node| node.path == path) {
                return response(404, "text/plain", "page not found");
            }
            json_response(
                json!({"schema":"okf.backlinks.v1", "path": path, "backlinks": graph.backlinks(&path)}),
            )
        }
        "/api/v1/search" => {
            let search = query(target, "text").unwrap_or_default().to_lowercase();
            let concepts: Vec<_> = graph
                .nodes
                .iter()
                .filter(|node| {
                    if node.kind != "concept" {
                        return false;
                    }
                    if search.is_empty() {
                        return true;
                    }
                    node.path.to_lowercase().contains(&search)
                        || node.metadata.as_ref().is_some_and(|metadata| {
                            metadata.to_string().to_lowercase().contains(&search)
                        })
                        || snapshot
                            .pages
                            .get(&node.path)
                            .is_some_and(|content| content.to_lowercase().contains(&search))
                })
                .collect();
            json_response(json!({"schema":"okf.search.v1", "concepts": concepts}))
        }
        _ => response(404, "text/plain", "not found"),
    }
}

fn handle_request(request: &str, host: &str, token: &str, snapshot: &Snapshot) -> Response {
    let mut lines = request.split("\r\n");
    let Some(first) = lines.next() else {
        return response(400, "text/plain", "bad request");
    };
    let mut request_line = first.split_whitespace();
    let (Some(method), Some(target), Some(version), None) = (
        request_line.next(),
        request_line.next(),
        request_line.next(),
        request_line.next(),
    ) else {
        return response(400, "text/plain", "bad request");
    };
    if method != "GET" {
        return response(405, "text/plain", "method not allowed");
    }
    if version != "HTTP/1.1" || !target.starts_with('/') {
        return response(400, "text/plain", "bad request");
    }
    let mut request_host = None;
    let mut origin = None;
    let mut authorization = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            return response(400, "text/plain", "bad header");
        };
        let value = value.trim();
        let slot = if name.eq_ignore_ascii_case("host") {
            Some(&mut request_host)
        } else if name.eq_ignore_ascii_case("origin") {
            Some(&mut origin)
        } else if name.eq_ignore_ascii_case("authorization") {
            Some(&mut authorization)
        } else {
            None
        };
        if let Some(slot) = slot {
            if slot.replace(value).is_some() {
                return response(400, "text/plain", "duplicate header");
            }
        }
    }
    if request_host != Some(host) || origin.is_some_and(|value| value != format!("http://{host}")) {
        return response(403, "text/plain", "invalid origin");
    }
    if target == "/" {
        return response(200, "text/html; charset=utf-8", PAGE);
    }
    if authorization != Some(format!("Bearer {token}").as_str()) {
        return response(401, "text/plain", "unauthorized");
    }
    if snapshot.current.as_ref().is_some_and(|current| !current()) {
        return response(
            503,
            "text/plain",
            "selected OpenLore view changed; restart the server",
        );
    }
    let answer = endpoint(snapshot, target);
    if snapshot.current.as_ref().is_some_and(|current| !current()) {
        return response(
            503,
            "text/plain",
            "selected OpenLore view changed; restart the server",
        );
    }
    answer
}

fn serve_request(
    mut stream: TcpStream,
    host: &str,
    token: &str,
    snapshot: &Snapshot,
) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut bytes = Vec::new();
    let mut buffer = [0; 2048];
    loop {
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            return Ok(());
        }
        bytes.extend_from_slice(&buffer[..count]);
        if bytes.len() > 16384 {
            return Ok(());
        }
        if bytes.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    let answer = match std::str::from_utf8(&bytes) {
        Ok(request) => handle_request(request, host, token, snapshot),
        Err(_) => response(400, "text/plain", "bad request"),
    };
    let reason = match answer.code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        _ => "Error",
    };
    write!(
        stream,
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'\r\nConnection: close\r\n\r\n",
        answer.code,
        reason,
        answer.content_type,
        answer.body.len()
    )?;
    stream.write_all(&answer.body)
}

pub(crate) fn run(bundle: &Path, bind: &str, port: u16) -> ExitCode {
    let graph = match Graph::load(bundle) {
        Ok(graph) => graph,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    };
    serve(Snapshot::new(graph), bind, port)
}

pub(crate) fn run_lore(
    view: crate::store::LoreView,
    start: std::path::PathBuf,
    home: std::path::PathBuf,
    expected: okf_engine::config::LoreSettings,
    bind: &str,
    port: u16,
) -> ExitCode {
    if let Err(error) = view.verify_source() {
        eprintln!("error: {error}");
        return ExitCode::from(2);
    }
    serve(lore_snapshot(view, start, home, expected), bind, port)
}

/// Serve a single authenticated remote projection entirely from captured memory.
pub(crate) fn run_remote(view: crate::remote_view::RemoteView, bind: &str, port: u16) -> ExitCode {
    if let Err(error) = view.verify() {
        eprintln!("error: {error}");
        return ExitCode::from(2);
    }
    serve(remote_snapshot(view), bind, port)
}

fn remote_snapshot(view: crate::remote_view::RemoteView) -> Snapshot {
    let graph = view.graph.clone();
    let pages = view.documents.clone();
    let current = move || view.verify().is_ok();
    Snapshot {
        graph,
        pages,
        current: Some(Box::new(current)),
    }
}

fn lore_snapshot(
    view: crate::store::LoreView,
    start: std::path::PathBuf,
    home: std::path::PathBuf,
    expected: okf_engine::config::LoreSettings,
) -> Snapshot {
    let roots = expected
        .git_stores
        .iter()
        .map(|(key, value)| (key.clone(), std::fs::canonicalize(value).ok()))
        .collect::<BTreeMap<_, _>>();
    let (graph, pages, verifier) = view.into_served_snapshot();
    let current = move || {
        verifier.verify().is_ok()
            && okf_engine::config::load(&start, &home, None).is_ok_and(|settings| {
                let lore = settings.settings.lore;
                lore == expected
                    && lore
                        .git_stores
                        .iter()
                        .all(|(key, value)| std::fs::canonicalize(value).ok() == roots[key])
            })
    };
    Snapshot {
        graph,
        pages,
        current: Some(Box::new(current)),
    }
}

fn serve(snapshot: Snapshot, bind: &str, port: u16) -> ExitCode {
    let address: IpAddr = match bind.parse() {
        Ok(address) if IpAddr::is_loopback(&address) => address,
        _ => {
            eprintln!("error: serve requires a numeric loopback address");
            return ExitCode::from(4);
        }
    };
    let mut random = [0u8; 32];
    if let Err(error) =
        std::fs::File::open("/dev/urandom").and_then(|mut file| file.read_exact(&mut random))
    {
        eprintln!("error: cannot generate session token: {error}");
        return ExitCode::from(2);
    }
    let token: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let listener = match TcpListener::bind(SocketAddr::new(address, port)) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    };
    let socket = match listener.local_addr() {
        Ok(socket) => socket,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    };
    println!("http://{socket}/#{token}");
    let _ = io::stdout().flush();
    for connection in listener.incoming() {
        match connection {
            Ok(stream) => {
                let _ = serve_request(stream, &socket.to_string(), &token, &snapshot);
            }
            Err(error) => {
                eprintln!("error: {error}");
                return ExitCode::from(2);
            }
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_remote_view_is_rechecked_after_rendering_before_output() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("secret.md"),
            "---\ntype: Note\n---\nprivate content\n",
        )
        .unwrap();
        let mut snapshot = Snapshot::new(Graph::load(dir.path()).unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        snapshot.current = Some(Box::new(move || {
            counter.fetch_add(1, Ordering::SeqCst) == 0
        }));
        let request = "GET /api/v1/read?path=secret.md HTTP/1.1\r\nHost: 127.0.0.1:1234\r\nAuthorization: Bearer token\r\n\r\n";
        let answer = handle_request(request, "127.0.0.1:1234", "token", &snapshot);
        assert_eq!(answer.code, 503);
        assert!(!String::from_utf8_lossy(&answer.body).contains("private content"));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn scoped_lore_server_rejects_hidden_and_stale_views() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let checkout = root.join("checkout");
        std::fs::create_dir_all(checkout.join("docs/private")).unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&checkout)
            .status()
            .unwrap()
            .success());
        std::fs::write(
            checkout.join("docs/public.md"),
            "---\ntype: Table\n---\npublic",
        )
        .unwrap();
        std::fs::write(
            checkout.join("docs/private/secret.md"),
            "---\ntype: Secret\n---\nsecret",
        )
        .unwrap();
        std::fs::write(root.join("lore.json"), r#"{"docsets":{"docs":{"projection":{"store":"git/example/team/repo","subpath":"docs","exclude":["private/**"]}}}}"#).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&checkout, root.join("mapped-checkout")).unwrap();
        #[cfg(not(unix))]
        std::fs::create_dir_all(root.join("mapped-checkout")).unwrap();
        #[cfg(unix)]
        let mapped = "mapped-checkout";
        #[cfg(not(unix))]
        let mapped = "checkout";
        let original = format!("[lore]\nvisible_docsets=['docs']\n[lore.git_stores]\n\"git/example/team/repo\"='{mapped}'\n");
        std::fs::write(root.join(".okf.toml"), &original).unwrap();
        let config = okf_engine::config::load(root, root, None)
            .unwrap()
            .settings
            .lore;
        let view = crate::store::load_lore_view_in(
            &root.join("lore.json"),
            None,
            Some(["docs".to_owned()].into_iter().collect()),
            &["/docs"],
            &config.git_stores,
            &root.join("cache"),
        )
        .unwrap();
        let snapshot = lore_snapshot(view, root.to_path_buf(), root.to_path_buf(), config);
        let request = |path: &str| {
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer token\r\n\r\n")
        };
        assert_eq!(
            handle_request(
                &request("/api/v1/read?path=lore%3A%2Fdocs%2Fpublic.md"),
                "localhost",
                "token",
                &snapshot
            )
            .code,
            200
        );
        assert_eq!(
            handle_request(
                &request("/api/v1/read?path=lore%3A%2Fdocs%2Fprivate%2Fsecret.md"),
                "localhost",
                "token",
                &snapshot
            )
            .code,
            404
        );
        std::fs::write(root.join(".okf.toml"), original.replace("['docs']", "[]")).unwrap();
        assert_eq!(
            handle_request(&request("/api/v1/graph"), "localhost", "token", &snapshot).code,
            503
        );
        std::fs::write(root.join(".okf.toml"), &original).unwrap();
        std::fs::write(checkout.join("docs/public.md"), "edited").unwrap();
        assert_eq!(
            handle_request(&request("/api/v1/graph"), "localhost", "token", &snapshot).code,
            503
        );
        #[cfg(unix)]
        {
            std::fs::write(
                checkout.join("docs/public.md"),
                "---\ntype: Table\n---\npublic",
            )
            .unwrap();
            let other = root.join("other-checkout");
            std::fs::create_dir(&other).unwrap();
            std::fs::remove_file(root.join("mapped-checkout")).unwrap();
            std::os::unix::fs::symlink(other, root.join("mapped-checkout")).unwrap();
            assert_eq!(
                handle_request(&request("/api/v1/graph"), "localhost", "token", &snapshot).code,
                503
            );
        }
    }

    #[test]
    fn content_routes_require_token_and_valid_origin() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("index.md"),
            "---\nokf_version: '0.3'\n---\n# Index\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("one.md"),
            "---\ntype: Concept\n---\n# One\n",
        )
        .unwrap();
        let snapshot = Snapshot::new(Graph::load(dir.path()).unwrap());
        // Serving stays on the selected snapshot when the authored file changes later.
        std::fs::write(dir.path().join("one.md"), "changed after snapshot").unwrap();
        let host = "127.0.0.1:1234";
        assert_eq!(
            handle_request(
                "GET /api/v1/read?path=one.md HTTP/1.1\r\nHost: 127.0.0.1:1234\r\n\r\n",
                host,
                "token",
                &snapshot
            )
            .code,
            401
        );
        assert_eq!(handle_request("GET /api/v1/read?path=one.md HTTP/1.1\r\nHost: bad.test\r\nAuthorization: Bearer token\r\n\r\n", host, "token", &snapshot).code, 403);
        assert_eq!(handle_request("GET /api/v1/read?path=one.md HTTP/1.1\r\nHost: 127.0.0.1:1234\r\nOrigin: http://bad.test\r\nAuthorization: Bearer token\r\n\r\n", host, "token", &snapshot).code, 403);
        let result = handle_request(
            "GET /api/v1/read?path=one.md HTTP/1.1\r\nHost: 127.0.0.1:1234\r\nAuthorization: Bearer token\r\n\r\n",
            host,
            "token",
            &snapshot,
        );
        assert_eq!(result.code, 200);
        assert!(String::from_utf8(result.body).unwrap().contains("# One"));
        assert_eq!(handle_request("GET /api/v1/read?path=..%2Fsecret HTTP/1.1\r\nHost: 127.0.0.1:1234\r\nAuthorization: Bearer token\r\n\r\n", host, "token", &snapshot).code, 404);
    }
    #[test]
    fn tcp_response_rejects_external_origin_and_serves_selected_document() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("one.md"),
            "---\ntype: Concept\n---\n# One\n",
        )
        .unwrap();
        let snapshot = Snapshot::new(Graph::load(dir.path()).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let socket = listener.local_addr().unwrap();
        let host = socket.to_string();
        let worker_host = host.clone();
        let worker = std::thread::spawn(move || {
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                serve_request(stream, &worker_host, "token", &snapshot).unwrap();
            }
        });
        let request = |origin: &str| {
            let mut client = TcpStream::connect(socket).unwrap();
            write!(client, "GET /api/v1/read?path=one.md HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nAuthorization: Bearer token\r\n\r\n").unwrap();
            let mut answer = String::new();
            client.read_to_string(&mut answer).unwrap();
            answer
        };
        assert!(request("http://outside.test").starts_with("HTTP/1.1 403"));
        let answer = request(&format!("http://{host}"));
        assert!(answer.starts_with("HTTP/1.1 200"));
        assert!(answer.contains("# One"));
        worker.join().unwrap();
    }
}
