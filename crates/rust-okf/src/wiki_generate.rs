//! Generate a deterministic, read-only wiki from a Git commit.
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const MAX_FILES: usize = 10_000;
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
const MAX_TOTAL_BYTES: usize = 100 * 1024 * 1024;

#[derive(Debug)]
struct Blob {
    path: String,
    oid: String,
    size: usize,
}

fn git(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(output.stdout)
}

fn supported(path: &str) -> bool {
    let path = Path::new(path);
    if path
        .components()
        .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
    {
        return false;
    }
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some(
            "rs" | "py"
                | "js"
                | "jsx"
                | "ts"
                | "tsx"
                | "go"
                | "java"
                | "c"
                | "h"
                | "cc"
                | "cpp"
                | "hpp"
                | "sh"
                | "sql"
                | "tf"
                | "md"
                | "toml"
                | "yaml"
                | "yml"
                | "json"
        )
    )
}

fn escaped(text: &str) -> String {
    let mut output = String::new();
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '`'
                | '*'
                | '_'
                | '{'
                | '}'
                | '['
                | ']'
                | '<'
                | '>'
                | '('
                | ')'
                | '#'
                | '!'
                | '|'
                | '&'
        ) {
            output.push('\\');
        }
        output.push(ch);
    }
    output
}

fn url_path(path: &str) -> String {
    let mut output = String::new();
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
            output.push(char::from(byte));
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

fn tree(repo: &Path, commit: &str) -> Result<(Vec<Blob>, usize)> {
    let output = git(repo, &["ls-tree", "-r", "-l", "-z", "--full-tree", commit])?;
    let mut blobs = Vec::new();
    let mut skipped = 0;
    let mut total = 0usize;
    for entry in output
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let tab = entry
            .iter()
            .position(|b| *b == b'\t')
            .ok_or("invalid Git tree entry")?;
        let header = std::str::from_utf8(&entry[..tab])?;
        let path = std::str::from_utf8(&entry[tab + 1..])?;
        if path.chars().any(char::is_control) {
            return Err("repository path contains a control character".into());
        }
        let mut fields = header.split_whitespace();
        let mode = fields.next().ok_or("missing Git mode")?;
        let kind = fields.next().ok_or("missing Git kind")?;
        let oid = fields.next().ok_or("missing Git object")?;
        let size = fields.next().unwrap_or("-");
        if kind != "blob" || !matches!(mode, "100644" | "100755") || !supported(path) {
            continue;
        }
        let size: usize = size.parse()?;
        if size > MAX_FILE_BYTES {
            skipped += 1;
            continue;
        }
        total = total.checked_add(size).ok_or("repository size overflow")?;
        if blobs.len() >= MAX_FILES || total > MAX_TOTAL_BYTES {
            return Err("repository exceeds wiki generation limits".into());
        }
        blobs.push(Blob {
            path: path.to_owned(),
            oid: oid.to_owned(),
            size,
        });
    }
    Ok((blobs, skipped))
}

fn render(
    repo: &Path,
    commit: &str,
    root: &str,
    style: &str,
) -> Result<(BTreeMap<PathBuf, Vec<u8>>, usize)> {
    let (blobs, mut skipped) = tree(repo, commit)?;
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repo)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("missing git stdin")?;
    let mut stdout = BufReader::new(child.stdout.take().ok_or("missing git stdout")?);
    let mut files = BTreeMap::new();
    let mut links = String::new();
    for blob in blobs {
        writeln!(stdin, "{}", blob.oid)?;
        stdin.flush()?;
        let mut header = String::new();
        stdout.read_line(&mut header)?;
        let expected = format!("{} blob {}\n", blob.oid, blob.size);
        if header != expected {
            return Err("unexpected Git blob response".into());
        }
        let mut bytes = vec![0; blob.size];
        stdout.read_exact(&mut bytes)?;
        let mut separator = [0u8];
        stdout.read_exact(&mut separator)?;
        if separator != *b"\n" {
            return Err("invalid Git blob separator".into());
        }
        if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() {
            skipped += 1;
            continue;
        }
        let lines = if bytes.is_empty() {
            0
        } else {
            bytes.iter().filter(|b| **b == b'\n').count() + usize::from(!bytes.ends_with(b"\n"))
        };
        let filename = format!("files/{:x}.md", Sha256::digest(blob.path.as_bytes()));
        let marker = if style == "gitlab" {
            "/-/blob/"
        } else {
            "/blob/"
        };
        let url = format!("{root}{marker}{commit}/{}", url_path(&blob.path));
        let title = serde_json::to_string(&blob.path)?;
        let resource = serde_json::to_string(&url)?;
        let label = escaped(&blob.path);
        let page = format!("---\ntype: CodeFile\ntitle: {title}\ndescription: \"Tracked repository file at a pinned Git commit\"\ngenerated:\n  by: okf wiki generate\nsources:\n  - resource: {resource}\n---\n\n# {label}\n\n- Commit: `{commit}`\n- Git blob: `{}`\n- Size: {} bytes\n- Lines: {lines}\n- [View source]({url})\n", blob.oid, blob.size);
        files.insert(PathBuf::from(&filename), page.into_bytes());
        links.push_str(&format!("- [{label}]({filename})\n"));
    }
    drop(stdin);
    if !child.wait()?.success() {
        return Err("git cat-file failed".into());
    }
    let index = format!("---\nokf_version: \"0.3\"\ntitle: \"Repository wiki\"\n---\n\n# Repository wiki\n\nSource snapshot `{commit}`.\n\n{links}");
    let navigation = format!("# Repository navigation\n\nSource snapshot `{commit}`.\n\n{links}");
    files.insert(PathBuf::from("index.md"), index.into_bytes());
    files.insert(PathBuf::from("SKILL.md"), navigation.into_bytes());
    Ok((files, skipped))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn publish(parent: &Path, stage: &Path, output: &Path) -> io::Result<()> {
    use rustix::fs::{renameat_with, RenameFlags, CWD};
    renameat_with(CWD, stage, CWD, output, RenameFlags::NOREPLACE).map_err(io::Error::from)?;
    File::open(parent)?.sync_all()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn publish(_: &Path, _: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic wiki publication requires macOS or Linux",
    ))
}

/// Generate an immutable wiki bundle; existing files are never replaced.
pub fn generate(
    repo: &Path,
    output: &Path,
    revision: &str,
    remote: Option<&str>,
    style: &str,
    check: bool,
) -> Result<Value> {
    if !matches!(style, "github" | "gitlab") {
        return Err("unsupported remote style".into());
    }
    let repo = fs::canonicalize(repo)?;
    let repo = PathBuf::from(
        std::str::from_utf8(&git(&repo, &["rev-parse", "--show-toplevel"])?)?
            .trim_end_matches('\n'),
    );
    let commit = String::from_utf8(git(
        &repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ],
    )?)?
    .trim()
    .to_owned();
    let remote = match remote {
        Some(remote) => remote.to_owned(),
        None => String::from_utf8(git(&repo, &["config", "--get", "remote.origin.url"])?)?
            .trim()
            .to_owned(),
    };
    let remote =
        crate::wiki::web_root(&remote).ok_or("a GitHub- or GitLab-style remote URL is required")?;
    if remote
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err("remote URL must not contain whitespace or control characters".into());
    }
    let (files, skipped) = render(&repo, &commit, &remote, style)?;
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = fs::canonicalize(parent)?;
    let name = output.file_name().ok_or("output needs a directory name")?;
    let output = parent.join(name);
    let mut state = "missing";
    match fs::symlink_metadata(&output) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
            for (path, expected) in &files {
                let mut current = output.clone();
                for component in path.components() {
                    current.push(component.as_os_str());
                    let meta = fs::symlink_metadata(&current)?;
                    if meta.file_type().is_symlink() {
                        return Err(format!("symlink in output: {}", current.display()).into());
                    }
                }
                if fs::read(&current)? != *expected {
                    return Err(format!("existing wiki differs: {}", current.display()).into());
                }
            }
            state = "unchanged";
        }
        Ok(_) => return Err("wiki output exists and is not a directory".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if state == "missing" && !check {
        let stage = tempfile::Builder::new()
            .prefix(".okf-wiki-")
            .tempdir_in(&parent)?;
        for (path, contents) in &files {
            let destination = stage.path().join(path);
            if let Some(dir) = destination.parent() {
                fs::create_dir_all(dir)?;
            }
            let mut file = File::create(&destination)?;
            file.write_all(contents)?;
            file.sync_all()?;
        }
        if stage.path().join("files").is_dir() {
            File::open(stage.path().join("files"))?.sync_all()?;
        }
        File::open(stage.path())?.sync_all()?;
        publish(&parent, stage.path(), &output)?;
        state = "created";
    }
    Ok(
        json!({"commit":commit,"repo":repo,"output":output,"remote":remote,"style":style,"concepts":files.len()-2,"skipped":skipped,"files":files.keys().collect::<Vec<_>>(),"state":state,"check":check}),
    )
}
