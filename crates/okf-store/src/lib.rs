//! Rebuildable Ladybug graph storage for OKF.
//!
//! All authoritative content remains in the source bundle. A published graph
//! generation is opened read-only; a writer constructs a different generation.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use lbug::{Connection, Database, Error, SystemConfig};

pub mod search;

/// A database protected by an application-level, cross-process generation lease.
///
/// The database closes before the lock file is released. All applications
/// accessing the generation must acquire the same lease before opening it.
pub struct LeasedDatabase {
    database: Database,
    _lease: File,
}

/// Error opening the lease or database.
#[derive(Debug)]
pub enum OpenError {
    Lease(io::Error),
    Database(Error),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lease(error) => write!(f, "generation lease: {error}"),
            Self::Database(error) => write!(f, "Ladybug database: {error}"),
        }
    }
}

impl std::error::Error for OpenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Lease(error) => Some(error),
            Self::Database(error) => Some(error),
        }
    }
}

/// Opens a database with a five-second lease acquisition timeout.
pub fn open(path: impl AsRef<Path>, read_only: bool) -> Result<LeasedDatabase, OpenError> {
    open_with_timeout(path, read_only, Duration::from_secs(5))
}

/// Opens a database after acquiring a shared reader or exclusive writer lease.
pub fn open_with_timeout(
    path: impl AsRef<Path>,
    read_only: bool,
    timeout: Duration,
) -> Result<LeasedDatabase, OpenError> {
    let path = canonical_generation_path(path.as_ref()).map_err(OpenError::Lease)?;
    let mut lock_name = path.as_os_str().to_os_string();
    lock_name.push(".lock");
    let lease = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(PathBuf::from(lock_name))
        .map_err(OpenError::Lease)?;
    let start = Instant::now();
    loop {
        let result = if read_only {
            lease.try_lock_shared()
        } else {
            lease.try_lock()
        };
        match result {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if start.elapsed() < timeout => {
                thread::sleep(
                    Duration::from_millis(10).min(timeout.saturating_sub(start.elapsed())),
                );
            }
            Err(TryLockError::WouldBlock) => {
                return Err(OpenError::Lease(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!("timed out acquiring lease for {}", path.display()),
                )));
            }
            Err(TryLockError::Error(error)) => return Err(OpenError::Lease(error)),
        }
    }
    let database = Database::new(path, SystemConfig::default().read_only(read_only))
        .map_err(OpenError::Database)?;
    Ok(LeasedDatabase {
        database,
        _lease: lease,
    })
}

fn canonical_generation_path(path: &Path) -> io::Result<PathBuf> {
    if path.exists() {
        return path.canonicalize();
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let filename = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "generation path has no filename",
        )
    })?;
    Ok(parent.canonicalize()?.join(filename))
}

/// Opens a connection that borrows the leased database.
pub fn connect(database: &LeasedDatabase) -> Result<Connection<'_>, Error> {
    Connection::new(&database.database)
}

mod snapshot;
pub use snapshot::{
    GraphNode, GraphReference, GraphSnapshot, PublishedGraph, SnapshotError, SnapshotStore,
};
