//! Descriptor-relative, no-follow filesystem access for OpenLore snapshots.
use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity(pub u64, pub u64);

#[cfg(unix)]
mod platform {
    use super::*;
    use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    fn flags() -> OFlags {
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW
    }
    fn directory(dir: &File, part: &OsStr) -> io::Result<File> {
        Ok(File::from(fs::openat(
            dir,
            part,
            flags() | OFlags::DIRECTORY,
            Mode::empty(),
        )?))
    }

    pub struct SecureRoot {
        dir: File,
    }

    impl SecureRoot {
        pub fn open(root: &Path, expected: Option<Identity>) -> io::Result<Self> {
            if !root.is_absolute() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "root must be absolute",
                ));
            }
            let mut dir = File::from(fs::open("/", flags() | OFlags::DIRECTORY, Mode::empty())?);
            for part in root.components() {
                match part {
                    Component::RootDir => {}
                    Component::Normal(name) => dir = directory(&dir, name)?,
                    _ => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "invalid root path",
                        ));
                    }
                }
            }
            let meta = dir.metadata()?;
            let actual = Identity(meta.dev(), meta.ino());
            if expected.is_some_and(|id| id != actual) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "mount root changed",
                ));
            }
            Ok(Self { dir })
        }

        pub fn identity(&self) -> io::Result<Identity> {
            let meta = self.dir.metadata()?;
            Ok(Identity(meta.dev(), meta.ino()))
        }

        pub fn open_file(&self, relative: &Path) -> io::Result<File> {
            let mut components = relative.components().peekable();
            let mut dir = self.dir.try_clone()?;
            while let Some(part) = components.next() {
                let Component::Normal(name) = part else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "invalid relative path",
                    ));
                };
                if components.peek().is_some() {
                    dir = directory(&dir, name)?;
                } else {
                    let file = File::from(fs::openat(
                        &dir,
                        name,
                        flags() | OFlags::NONBLOCK,
                        Mode::empty(),
                    )?);
                    if !file.metadata()?.is_file() {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "not a regular file",
                        ));
                    }
                    return Ok(file);
                }
            }
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty relative path",
            ))
        }

        pub fn walk(&self, include: impl Fn(&Path) -> bool) -> io::Result<Vec<PathBuf>> {
            let mut pending = vec![(self.dir.try_clone()?, PathBuf::new())];
            let mut files = Vec::new();
            while let Some((parent, prefix)) = pending.pop() {
                let mut entries = Dir::read_from(&parent)?;
                while let Some(entry) = entries.read() {
                    let entry = entry?;
                    let name = OsStr::from_bytes(entry.file_name().to_bytes());
                    if name.as_bytes().starts_with(b".") {
                        continue;
                    }
                    let path = prefix.join(name);
                    if !include(&path) {
                        continue;
                    }
                    let stat = fs::statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
                    match FileType::from_raw_mode(stat.st_mode) {
                        FileType::Directory => pending.push((directory(&parent, name)?, path)),
                        FileType::RegularFile => files.push(path),
                        _ => {}
                    }
                }
            }
            files.sort();
            Ok(files)
        }
    }
}

#[cfg(not(unix))]
mod platform {
    use super::*;
    pub struct SecureRoot;
    impl SecureRoot {
        pub fn open(_: &Path, _: Option<Identity>) -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "secure OpenLore access is unavailable on this platform",
            ))
        }
        pub fn identity(&self) -> io::Result<Identity> {
            unreachable!()
        }
        pub fn open_file(&self, _: &Path) -> io::Result<File> {
            unreachable!()
        }
        pub fn walk(&self, _: impl Fn(&Path) -> bool) -> io::Result<Vec<PathBuf>> {
            unreachable!()
        }
    }
}

pub use platform::SecureRoot;
