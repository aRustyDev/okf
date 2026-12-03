//! Explicit, checksum-verified downloads for search capabilities.
//!
//! No download runs during ordinary queries. The caller chooses an installation
//! directory and must invoke these functions explicitly.
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use okf_store::search::{self, ExtensionPaths};
use sha2::{Digest, Sha256};

const MODEL_REVISION: &str = "1110a243fdf4706b3f48f1d95db1a4f5529b4d41";
const MODEL_BASE: &str = "https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2/resolve";
const EXTENSION_LIMIT: u64 = 32 * 1024 * 1024;
const MODEL_LIMIT: u64 = 128 * 1024 * 1024;
const METADATA_LIMIT: u64 = 8 * 1024 * 1024;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Artifact {
    name: &'static str,
    url: String,
    hash: &'static str,
    limit: u64,
}

fn model_artifacts() -> Vec<Artifact> {
    [
        (
            "config.json",
            "953f9c0d463486b10a6871cc2fd59f223b2c70184f49815e7efbcab5d8908b41",
            METADATA_LIMIT,
        ),
        (
            "tokenizer.json",
            "be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037",
            METADATA_LIMIT,
        ),
        (
            "model.safetensors",
            "53aa51172d142c89d9012cce15ae4d6cc0ca6895895114379cacb4fab128d9db",
            MODEL_LIMIT,
        ),
    ]
    .into_iter()
    .map(|(name, hash, limit)| Artifact {
        name,
        url: format!("{MODEL_BASE}/{MODEL_REVISION}/{name}"),
        hash,
        limit,
    })
    .collect()
}

fn hash_file(path: &Path, limit: u64) -> Result<String> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file() {
        return Err(
            io::Error::new(io::ErrorKind::InvalidData, "artifact is not a regular file").into(),
        );
    }
    let mut file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(
            io::Error::new(io::ErrorKind::InvalidData, "artifact is not a regular file").into(),
        );
    }
    let mut hash = Sha256::new();
    let mut size = 0_u64;
    let mut buffer = [0_u8; 65536];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        size += read as u64;
        if size > limit {
            return Err(
                io::Error::new(io::ErrorKind::InvalidData, "artifact exceeds size limit").into(),
            );
        }
        hash.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn target_exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("destination is not a regular file: {}", path.display()),
        )
        .into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn verify(path: &Path, artifact: &Artifact) -> Result<()> {
    let hash = hash_file(path, artifact.limit)?;
    if hash != artifact.hash {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("checksum mismatch for {}", artifact.name),
        )
        .into());
    }
    Ok(())
}

fn fetch(artifact: &Artifact, destination: &Path) -> Result<()> {
    let mut file = File::create(destination)?;
    // `--disable` is first so local curl configuration cannot alter the
    // protocol, destination, redirect policy, or timeout.
    let mut child = Command::new("curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--max-redirs",
            "5",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "15",
            "--max-time",
            "600",
            "--max-filesize",
        ])
        .arg(artifact.limit.to_string())
        .arg("--")
        .arg(&artifact.url)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("curl stdout unavailable"))?;
    let mut size = 0_u64;
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 65536];
    let copy = (|| -> Result<()> {
        loop {
            let read = stdout.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            size += read as u64;
            if size > artifact.limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "download exceeded size limit",
                )
                .into());
            }
            hash.update(&buffer[..read]);
            file.write_all(&buffer[..read])?;
        }
        Ok(())
    })();
    if let Err(error) = copy {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(
            io::Error::other(format!("download failed for {}: {status}", artifact.name)).into(),
        );
    }
    if format!("{:x}", hash.finalize()) != artifact.hash {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("checksum mismatch for {}", artifact.name),
        )
        .into());
    }
    file.sync_all()?;
    Ok(())
}

fn install_files(source: &Path, destination: &Path, artifacts: &[Artifact]) -> Result<()> {
    // Verify every input and every existing destination before publishing any file.
    for artifact in artifacts {
        verify(&source.join(artifact.name), artifact)?;
        let target = destination.join(artifact.name);
        if target_exists(&target)? {
            verify(&target, artifact)?;
        }
    }
    fs::create_dir_all(destination)?;
    for artifact in artifacts {
        let target = destination.join(artifact.name);
        if target_exists(&target)? {
            continue;
        }
        let mut temp = tempfile::NamedTempFile::new_in(destination)?;
        io::copy(&mut File::open(source.join(artifact.name))?, &mut temp)?;
        temp.as_file().sync_all()?;
        verify(temp.path(), artifact)?;
        match temp.persist_noclobber(&target) {
            Ok(_) => {}
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                verify(&target, artifact)?
            }
            Err(error) => return Err(error.error.into()),
        }
    }
    for artifact in artifacts {
        let target = destination.join(artifact.name);
        if !target_exists(&target)? {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("installed artifact disappeared: {}", target.display()),
            )
            .into());
        }
        verify(&target, artifact)?;
    }
    File::open(destination)?.sync_all()?;
    Ok(())
}

fn extension_artifacts(vector: bool) -> Result<Vec<Artifact>> {
    let all = search::official_artifacts()?;
    let mut artifacts = Vec::new();
    for item in all {
        if item.name == "vector" && !vector {
            continue;
        }
        let name = match item.name {
            "fts" => "libfts.lbug_extension",
            "vector" => "libvector.lbug_extension",
            _ => return Err(io::Error::other("unknown official extension").into()),
        };
        artifacts.push(Artifact {
            name,
            url: item.url,
            hash: item.sha256,
            limit: EXTENSION_LIMIT,
        });
    }
    Ok(artifacts)
}

/// Download official Ladybug 0.23.0-ABI extensions and install verified copies.
pub fn download_extensions(destination: &Path, vector: bool) -> Result<ExtensionPaths> {
    let artifacts = extension_artifacts(vector)?;
    let stage = tempfile::tempdir()?;
    for artifact in &artifacts {
        fetch(artifact, &stage.path().join(artifact.name))?;
    }
    install_extensions(stage.path(), destination, vector)
}

/// Install locally supplied official binaries without overwriting conflicts.
pub fn install_extensions(
    source: &Path,
    destination: &Path,
    vector: bool,
) -> Result<ExtensionPaths> {
    let artifacts = extension_artifacts(vector)?;
    // Reuse the extension provider's platform-specific verification as well.
    let verified = tempfile::tempdir()?;
    search::provision_extensions(source, verified.path(), vector)?;
    install_files(verified.path(), destination, &artifacts)?;
    Ok(ExtensionPaths {
        fts: destination.join("libfts.lbug_extension"),
        vector: vector.then(|| destination.join("libvector.lbug_extension")),
    })
}

/// Download the pinned local embedding model after verifying all files.
pub fn download_model(destination: &Path) -> Result<()> {
    let artifacts = model_artifacts();
    let stage = tempfile::tempdir()?;
    for artifact in &artifacts {
        fetch(artifact, &stage.path().join(artifact.name))?;
    }
    install_files(stage.path(), destination, &artifacts)
}

/// Install a previously downloaded model from a local directory.
pub fn install_model(source: &Path, destination: &Path) -> Result<()> {
    install_files(source, destination, &model_artifacts())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_bad_input_before_writing() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let destination = root.path().join("destination");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("config.json"), b"invalid").unwrap();
        assert!(install_model(&source, &destination).is_err());
        assert!(!destination.exists());
    }

    #[test]
    fn size_limit_is_enforced_while_hashing() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("large");
        fs::write(&path, b"123456").unwrap();
        assert!(hash_file(&path, 5).is_err());
    }

    #[test]
    fn install_preserves_conflicting_files_and_is_idempotent() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let destination = root.path().join("destination");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&destination).unwrap();
        fs::write(source.join("a"), b"hello").unwrap();
        fs::write(source.join("b"), b"hello").unwrap();
        let artifact = |name| Artifact {
            name,
            url: "https://example.invalid".into(),
            hash: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
            limit: 32,
        };
        let artifacts = [artifact("a"), artifact("b")];
        fs::write(destination.join("b"), b"authored").unwrap();
        assert!(install_files(&source, &destination, &artifacts).is_err());
        assert!(!destination.join("a").exists());
        assert_eq!(fs::read(destination.join("b")).unwrap(), b"authored");
        fs::remove_file(destination.join("b")).unwrap();
        install_files(&source, &destination, &artifacts).unwrap();
        install_files(&source, &destination, &artifacts).unwrap();
        assert_eq!(fs::read(destination.join("a")).unwrap(), b"hello");
    }

    #[cfg(unix)]
    #[test]
    fn install_rejects_symlink_destinations() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let destination = root.path().join("destination");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&destination).unwrap();
        fs::write(source.join("a"), b"hello").unwrap();
        let outside = root.path().join("outside");
        fs::write(&outside, b"hello").unwrap();
        std::os::unix::fs::symlink(&outside, destination.join("a")).unwrap();
        let artifacts = [Artifact {
            name: "a",
            url: "https://example.invalid".into(),
            hash: "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
            limit: 32,
        }];
        assert!(install_files(&source, &destination, &artifacts).is_err());
        assert_eq!(fs::read(&outside).unwrap(), b"hello");
    }
}
