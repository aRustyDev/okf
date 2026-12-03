//! Instantiate an authored type-specific scaffold without modifying the template.
use std::io;
use std::path::{Component, Path, PathBuf};

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

/// Copy `.okf/templates/<type>.template.md` to a new concept path.
/// The template is validated before creating a destination, and published
/// without replacing an existing file. Parents must already exist.
pub fn create(
    root: &Path,
    target: &str,
    kind: &str,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    if kind.trim().is_empty()
        || kind.trim() != kind
        || kind.starts_with('.')
        || kind.contains(['/', '\\', '\0'])
    {
        return Err(invalid("type must be a nonempty filename component without slashes").into());
    }
    let mut relative = PathBuf::from(target);
    if target.contains('\\')
        || relative.as_os_str().is_empty()
        || relative.components().any(|part| match part {
            Component::Normal(name) => name.to_string_lossy().starts_with('.'),
            _ => true,
        })
    {
        return Err(invalid("target must be a non-hidden, bundle-relative path").into());
    }
    match relative.extension().and_then(|x| x.to_str()) {
        None => {
            relative.set_extension("md");
        }
        Some("md") => {}
        _ => return Err(invalid("target must have a .md extension").into()),
    }
    let name = relative
        .file_name()
        .and_then(|x| x.to_str())
        .ok_or_else(|| invalid("target filename must be UTF-8"))?;
    if matches!(name, "index.md" | "log.md") {
        return Err(invalid("reserved navigation filenames cannot be concepts").into());
    }
    let template_name = format!("{kind}.template.md");
    create_secure(root, &relative, &template_name, kind)?;
    Ok(
        serde_json::json!({"path": relative, "type": kind, "template": Path::new(".okf").join("templates").join(template_name)}),
    )
}

#[cfg(unix)]
fn create_secure(
    root: &Path,
    relative: &Path,
    template_name: &str,
    kind: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    use rustix::fs::{linkat, open, openat, unlinkat, AtFlags, Mode, OFlags};
    use std::fs::File;
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicU64, Ordering};

    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let root = std::fs::canonicalize(root)?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let root: File = open(&root, flags, Mode::empty())?.into();
    let open_directory = |dir: &File, component: &std::ffi::OsStr| -> io::Result<File> {
        Ok(openat(dir, component, flags, Mode::empty())
            .map_err(io::Error::from)?
            .into())
    };
    let mut parent = root.try_clone()?;
    for part in relative.parent().unwrap_or(Path::new("")).components() {
        parent = open_directory(&parent, part.as_os_str())?;
    }
    let dot_okf = open_directory(&root, std::ffi::OsStr::new(".okf"))?;
    let templates = open_directory(&dot_okf, std::ffi::OsStr::new("templates"))?;
    let mut input: File = openat(
        &templates,
        template_name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into();
    if !input.metadata()?.is_file() {
        return Err(invalid("template must be a regular file, not a symlink").into());
    }
    let mut source = String::new();
    input.read_to_string(&mut source)?;
    let report = okf_format::diagnostics::validate(&relative.to_string_lossy(), &source);
    if !report.valid {
        return Err(invalid(format!(
            "template is invalid: {}",
            report
                .findings
                .iter()
                .filter(|f| f.severity == okf_format::diagnostics::Severity::Error)
                .map(|f| f.message.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        ))
        .into());
    }
    let doc = okf_format::parse_document(&source)?;
    let frontmatter = doc
        .frontmatter
        .as_ref()
        .ok_or_else(|| invalid("template must have frontmatter"))?;
    if frontmatter.get("type").and_then(|n| n.value.as_str()) != Some(kind) {
        return Err(invalid("template type must exactly match --type").into());
    }
    if frontmatter.get("id").is_some() || frontmatter.get("x-okf-id").is_some() {
        return Err(invalid(
            "template must not contain an id or x-okf-id: each concept needs its own identity",
        )
        .into());
    }
    let (temporary, mut file) = loop {
        let name = format!(
            ".okf-new-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        );
        match openat(
            &parent,
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::ROTH,
        ) {
            Ok(fd) => break (name, File::from(fd)),
            Err(error) if io::Error::from(error).kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    };
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        file.write_all(source.as_bytes())?;
        file.sync_all()?;
        linkat(
            &parent,
            temporary.as_str(),
            &parent,
            relative.file_name().expect("validated filename"),
            AtFlags::empty(),
        )?;
        Ok(())
    })();
    let cleanup = unlinkat(&parent, temporary.as_str(), AtFlags::empty());
    result?;
    cleanup?;
    parent.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn create_secure(
    _root: &Path,
    _relative: &Path,
    _template_name: &str,
    _kind: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "secure template creation is unavailable on this platform",
    )
    .into())
}
