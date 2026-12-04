//! Explicit OpenLore docstore operations, based on upstream d59ebead.
//! Credentials are provided on curl's stdin, never in argv or error output.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path};
use std::process::{Command, Stdio};

const MAX_FILE: u64 = 8 * 1024 * 1024;
const MAX_TOTAL: u64 = 128 * 1024 * 1024;
const MAX_MANIFEST: u64 = 4 * 1024 * 1024;
const MAX_FILES: usize = 10_000;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

#[derive(Clone)]
pub struct Options {
    pub server: String,
    pub api_path: String,
    pub store: String,
}

fn path_valid(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', '\0'])
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}
fn encode(raw: &str, slash: bool) -> String {
    let mut out = String::new();
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) || (slash && b == b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
fn base(options: &Options) -> Result<String> {
    if !path_valid(&options.store) || options.store.split('/').next_back() == Some("snapshots") {
        return Err(invalid("invalid docstore path").into());
    }
    let api = options.api_path.trim_matches('/');
    if !path_valid(api) {
        return Err(invalid("invalid OpenLore API path").into());
    }
    let server = options.server.trim_end_matches('/');
    let authority = if let Some(rest) = server.strip_prefix("https://") {
        rest
    } else if let Some(rest) = server.strip_prefix("http://") {
        let host = rest.split('/').next().unwrap_or("");
        if !(host == "localhost"
            || host.starts_with("localhost:")
            || host == "127.0.0.1"
            || host.starts_with("127.0.0.1:")
            || host == "[::1]"
            || host.starts_with("[::1]:"))
        {
            return Err(invalid("HTTP is allowed only on loopback").into());
        }
        rest
    } else {
        return Err(invalid("server must use HTTPS, or HTTP on loopback").into());
    };
    if authority.is_empty()
        || authority.starts_with('/')
        || authority.contains(['@', '?', '#', '\\'])
        || authority.chars().any(char::is_whitespace)
    {
        return Err(invalid("invalid server URL").into());
    }
    Ok(format!("{server}/{}/docstore/", encode(api, true)))
}
fn endpoint(options: &Options) -> Result<String> {
    Ok(format!(
        "{}{}",
        base(options)?,
        encode(&options.store, true)
    ))
}
fn request(method: &str, url: &str, token: &str, body: Option<&[u8]>, max: u64) -> Result<Vec<u8>> {
    if token.is_empty()
        || token
            .chars()
            .any(|c| c.is_control() || c == '"' || c == '\\')
    {
        return Err(invalid("invalid bearer token").into());
    }
    // JSON POSTs go through curl's private config pipe. Only arbitrary binary
    // PUT bodies require a private temporary file.
    let temp = if method == "PUT" && body.is_some() {
        Some(tempfile::tempdir()?)
    } else {
        None
    };
    let body_path = temp.as_ref().map(|dir| dir.path().join("request"));
    if let (Some(bytes), Some(path)) = (body, body_path.as_ref()) {
        let mut f = tempfile::NamedTempFile::new_in(temp.as_ref().unwrap().path())?;
        f.write_all(bytes)?;
        f.persist(path).map_err(|e| e.error)?;
    }
    let mut command = Command::new("curl");
    command
        .args([
            "--disable",
            "--silent",
            "--show-error",
            "--proto",
            "=https,http",
            "--connect-timeout",
            "10",
            "--max-time",
            "60",
            "--max-filesize",
        ])
        .arg(max.to_string())
        .args([
            "--write-out",
            "%{http_code}",
            "--request",
            method,
            "--header",
            "Content-Type: application/json",
            "--config",
            "-",
        ]);
    if let Some(path) = &body_path {
        command
            .arg("--data-binary")
            .arg(format!("@{}", path.display()));
    }
    command
        .arg(url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn()?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("curl stdin unavailable"))?;
    writeln!(stdin, "header = \"Authorization: Bearer {token}\"")?;
    if method == "POST" {
        if let Some(bytes) = body {
            let json = std::str::from_utf8(bytes)?;
            let escaped = json.replace('\\', "\\\\").replace('"', "\\\"");
            writeln!(stdin, "data-binary = \"{escaped}\"")?;
        }
    }
    drop(stdin);
    // Curl appends the three-byte status after the response. Enforce the cap
    // while reading, including when the server uses chunked transfer and older
    // curl versions cannot enforce --max-filesize without Content-Length.
    let limit = usize::try_from(max)?
        .checked_add(3)
        .ok_or_else(|| invalid("response limit overflow"))?;
    let mut pipe = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("curl stdout unavailable"))?;
    let mut data = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let count = match pipe.read(&mut buffer) {
            Ok(count) => count,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        };
        if count == 0 {
            break;
        }
        if count > limit.saturating_sub(data.len()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("OpenLore response exceeds size limit").into());
        }
        data.extend_from_slice(&buffer[..count]);
    }
    let exit = child.wait()?;
    let status = if data.len() >= 3 {
        data.split_off(data.len() - 3)
    } else {
        Vec::new()
    };
    let status = std::str::from_utf8(&status).unwrap_or("");
    if !exit.success() || !matches!(status, "200" | "201" | "204") {
        return Err(io::Error::other(format!(
            "OpenLore request failed (HTTP {}, curl exit {})",
            if status.is_empty() {
                "unavailable"
            } else {
                status
            },
            exit.code()
                .map_or_else(|| "signal".to_owned(), |code| code.to_string())
        ))
        .into());
    }
    if data.len() as u64 > max {
        return Err(io::Error::other("OpenLore response exceeds size limit").into());
    }
    Ok(data)
}
fn json_request(method: &str, url: &str, token: &str, body: Option<&Value>) -> Result<Value> {
    let bytes = body.map(serde_json::to_vec).transpose()?;
    Ok(serde_json::from_slice(&request(
        method,
        url,
        token,
        bytes.as_deref(),
        MAX_MANIFEST,
    )?)?)
}

fn checked_shell(options: &Options, token: &str, command: &str) -> Result<String> {
    let root = base(options)?;
    let prefix = root
        .strip_suffix("docstore/")
        .ok_or_else(|| invalid("invalid API prefix"))?;
    let result = json_request(
        "POST",
        &format!("{prefix}shell"),
        token,
        Some(&json!({"command":command})),
    )?;
    if result.get("is_error").and_then(Value::as_bool) != Some(false)
        || result.get("exit_code").and_then(Value::as_i64) != Some(0)
        || result.get("stderr").and_then(Value::as_str) != Some("")
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "OpenLore scoped read failed",
        )
        .into());
    }
    Ok(result
        .get("stdout")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("invalid shell response"))?
        .to_owned())
}

/// Ask the authenticated server for its current accessible docset table.
pub(crate) fn authorized_docsets(options: &Options, token: &str) -> Result<String> {
    checked_shell(options, token, "lore docsets")
}

/// Read only checksums of canonical ASCII VFS paths; arbitrary shell input is
/// deliberately rejected. Any missing, duplicate, or unexpected row fails.
pub(crate) fn authorized_hashes(
    options: &Options,
    token: &str,
    paths: &[String],
) -> Result<BTreeMap<String, String>> {
    if paths.len() > 100 {
        return Err(invalid("too many scoped paths").into());
    }
    if paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut expected = BTreeSet::new();
    let mut command = String::from("sha256sum");
    for path in paths {
        let relative = path
            .strip_prefix('/')
            .ok_or_else(|| invalid("expected absolute VFS path"))?;
        if !path_valid(relative)
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
            || !expected.insert(path.as_str())
        {
            return Err(invalid("invalid or duplicate VFS path").into());
        }
        command.push(' ');
        command.push_str(path);
        if command.len() > 16_384 {
            return Err(invalid("scoped path batch too large").into());
        }
    }
    let output = checked_shell(options, token, &command)?;
    if !output.ends_with('\n') {
        return Err(invalid("invalid checksum output").into());
    }
    let mut result = BTreeMap::new();
    for row in output.lines() {
        let (hash, path) = row
            .split_once("  ")
            .ok_or_else(|| invalid("invalid checksum row"))?;
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !expected.contains(path)
            || result.insert(path.to_owned(), hash.to_owned()).is_some()
        {
            return Err(invalid("unexpected checksum row").into());
        }
    }
    if result.len() != expected.len() {
        return Err(invalid("missing checksum row").into());
    }
    Ok(result)
}
fn identity(options: &Options, token: &str) -> Result<String> {
    let result = json_request("GET", &format!("{}identity", base(options)?), token, None)?;
    let who = result
        .get("identity")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != "anonymous" && *s != "guest")
        .ok_or_else(|| invalid("server did not return a named identity"))?;
    Ok(who.to_owned())
}
fn manifest(options: &Options, token: &str) -> Result<Value> {
    let view = json_request("GET", &endpoint(options)?, token, None)?;
    if view.get("store").and_then(Value::as_str) != Some(options.store.as_str()) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "server did not expose requested store",
        )
        .into());
    }
    let latest = view
        .get("latest")
        .ok_or_else(|| invalid("missing latest snapshot"))?;
    if latest
        .get("snapshot")
        .and_then(Value::as_str)
        .is_none_or(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(invalid("invalid snapshot ID").into());
    }
    let files = latest
        .get("files")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("invalid snapshot manifest"))?;
    if files.len() > MAX_FILES {
        return Err(invalid("snapshot has too many files").into());
    }
    let mut total = 0u64;
    for (name, item) in files {
        if !path_valid(name) {
            return Err(invalid("invalid snapshot filename").into());
        }
        let hash = item
            .get("sha256")
            .and_then(Value::as_str)
            .filter(|h| {
                h.len() == 64
                    && h.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
            .ok_or_else(|| invalid("invalid blob hash"))?;
        let _ = hash;
        let size = item
            .get("size")
            .and_then(Value::as_u64)
            .filter(|s| *s <= MAX_FILE)
            .ok_or_else(|| invalid("invalid blob size"))?;
        let _mode = item
            .get("mode")
            .and_then(Value::as_u64)
            .filter(|m| *m <= 0o777)
            .ok_or_else(|| invalid("invalid file mode"))?;
        total = total
            .checked_add(size)
            .ok_or_else(|| invalid("snapshot size overflow"))?;
        if total > MAX_TOTAL {
            return Err(invalid("snapshot exceeds size limit").into());
        }
        let mut parent = Path::new(name).parent();
        while let Some(p) = parent {
            if !p.as_os_str().is_empty()
                && files.contains_key(p.to_str().ok_or_else(|| invalid("invalid path"))?)
            {
                return Err(invalid("snapshot file/directory collision").into());
            }
            parent = p.parent();
        }
    }
    // Retain the whole server-authorized view: `projections` and `owner` can
    // change even when the snapshot and visible file set remain identical.
    Ok(view)
}

/// A captured server-authorized view, in memory only. Call verify again before
/// returning or publishing any derived data; a revoked token or changed grant fails.
pub struct PulledSnapshot {
    pub identity: String,
    pub snapshot: String,
    pub files: BTreeMap<String, Vec<u8>>,
    latest: Value,
}
impl PulledSnapshot {
    pub fn verify(&self, options: &Options, token: &str) -> Result<()> {
        if identity(options, token)? != self.identity || manifest(options, token)? != self.latest {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "OpenLore identity, snapshot or visible files changed",
            )
            .into());
        }
        Ok(())
    }
}
pub fn pull(options: &Options, token: &str) -> Result<PulledSnapshot> {
    let who = identity(options, token)?;
    let latest = manifest(options, token)?;
    let id = latest["latest"]["snapshot"].as_str().unwrap().to_owned();
    let mut result = PulledSnapshot {
        identity: who,
        snapshot: id,
        files: BTreeMap::new(),
        latest,
    };
    for (path, item) in result.latest["latest"]["files"].as_object().unwrap() {
        let raw = request(
            "GET",
            &format!("{}?file={}", endpoint(options)?, encode(path, false)),
            token,
            None,
            MAX_FILE,
        )?;
        let actual = format!("{:x}", Sha256::digest(&raw));
        if raw.len() as u64 != item["size"].as_u64().unwrap()
            || actual != item["sha256"].as_str().unwrap()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "OpenLore file did not match snapshot manifest",
            )
            .into());
        }
        result.files.insert(path.clone(), raw);
    }
    result.verify(options, token)?;
    Ok(result)
}

/// Push an explicit point-in-time copy of a local tree, never fetching Git.
pub fn push(options: &Options, token: &str, source: &Path, dry_run: bool) -> Result<Value> {
    let kind = options
        .store
        .split('/')
        .next()
        .filter(|kind| matches!(*kind, "git" | "folder" | "claude"))
        .ok_or_else(|| invalid("push requires a git, folder or claude docstore"))?;
    let who = identity(options, token)?;
    let root = fs::canonicalize(source)?;
    let secure = okf_engine::safe_fs::SecureRoot::open(&root, None)?;
    let paths = secure.walk(|_| true)?;
    if paths.len() > MAX_FILES {
        return Err(invalid("source has too many files").into());
    }
    let mut files = serde_json::Map::new();
    let mut blobs = BTreeMap::<String, Vec<u8>>::new();
    let mut total = 0u64;
    for path in paths {
        if path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(invalid("invalid source filename").into());
        }
        let key = path
            .to_str()
            .ok_or_else(|| invalid("source filename is not UTF-8"))?
            .replace('\\', "/");
        if !path_valid(&key) {
            return Err(invalid("invalid source filename").into());
        }
        let mut file = secure.open_file(&path)?;
        let meta = file.metadata()?;
        let mut data = Vec::new();
        Read::by_ref(&mut file)
            .take(MAX_FILE + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 > MAX_FILE {
            return Err(invalid("source file exceeds 8 MiB").into());
        }
        total = total
            .checked_add(data.len() as u64)
            .ok_or_else(|| invalid("source size overflow"))?;
        if total > MAX_TOTAL {
            return Err(invalid("source exceeds 128 MiB").into());
        }
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode() & 0o777
        };
        #[cfg(not(unix))]
        let mode = {
            let _ = meta;
            0o644
        };
        let hash = format!("{:x}", Sha256::digest(&data));
        files.insert(key, json!({"sha256":hash,"size":data.len(),"mode":mode}));
        blobs.entry(hash).or_insert(data);
    }
    let stores = json_request("GET", &base(options)?, token, None)?;
    let stores = stores
        .as_array()
        .ok_or_else(|| invalid("invalid store listing"))?;
    let previous = stores
        .iter()
        .find(|v| v["store"].as_str() == Some(options.store.as_str()));
    if previous.is_some_and(|v| v["owner"].as_str() != Some(who.as_str())) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "server identifies another owner for this store",
        )
        .into());
    }
    let previous_files = previous.and_then(|v| v["latest"]["files"].as_object());
    let added = files
        .keys()
        .filter(|path| previous_files.is_none_or(|p| !p.contains_key(*path)))
        .count();
    let changed = files
        .iter()
        .filter(|(path, value)| {
            previous_files
                .and_then(|p| p.get(*path))
                .is_some_and(|old| old != *value)
        })
        .count();
    let removed = previous_files.map_or(0, |p| {
        p.keys().filter(|path| !files.contains_key(*path)).count()
    });
    let parent = previous
        .and_then(|v| v["latest"]["snapshot"].as_str())
        .unwrap_or("");
    let req = json!({"files":files,"parent":parent,"meta":{"name":"okf","type":kind}});
    let suffix = if dry_run { "?dry_run=true" } else { "" };
    let pending = json_request(
        "POST",
        &format!("{}/snapshots{suffix}", endpoint(options)?),
        token,
        Some(&req),
    )?;
    let snapshot = pending["snapshot"]
        .as_str()
        .filter(|id| {
            id.len() == 64
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .ok_or_else(|| invalid("invalid pending snapshot"))?;
    let missing = pending["missing"]
        .as_array()
        .ok_or_else(|| invalid("invalid missing blob list"))?;
    let mut seen = BTreeSet::new();
    for hash in missing {
        let hash = hash
            .as_str()
            .ok_or_else(|| invalid("invalid requested blob"))?;
        if !seen.insert(hash) {
            return Err(invalid("server requested a duplicate blob").into());
        }
        let data = blobs
            .get(hash)
            .ok_or_else(|| invalid("server requested an unknown blob"))?;
        if !dry_run {
            request(
                "PUT",
                &format!("{}blobs/{hash}", base(options)?),
                token,
                Some(data),
                MAX_MANIFEST,
            )?;
        }
    }
    if !dry_run {
        let committed = json_request(
            "POST",
            &format!("{}/snapshots/{snapshot}/commit", endpoint(options)?),
            token,
            None,
        )?;
        if committed["snapshot"].as_str() != Some(snapshot) {
            return Err(invalid("server committed an unexpected snapshot").into());
        }
    }
    Ok(
        json!({"identity":who,"store":options.store,"snapshot":snapshot,"files":files.len(),"added":added,"changed":changed,"removed":removed,"missing":missing.len(),"dry_run":dry_run}),
    )
}
