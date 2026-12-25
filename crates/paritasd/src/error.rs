//! The error type for disk operations.

use paritas_core::engine::assembly::AssemblyError;
use paritas_core::format::FormatError;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// Why a disk operation failed.
#[derive(Debug)]
pub enum Error {
    /// An I/O error on a device.
    Io {
        /// The device.
        path: PathBuf,
        /// What was being done.
        action: &'static str,
        /// The underlying error.
        source: io::Error,
    },
    /// The disk is not a Paritas member: no valid GPT, or no metadata partition.
    NotMember(PathBuf),
    /// The disk's partition table is not a Paritas member layout.
    Layout {
        /// The device.
        path: PathBuf,
        /// What is wrong.
        why: String,
    },
    /// A Paritas structure on the disk could not be decoded.
    Format {
        /// The device.
        path: PathBuf,
        /// Which structure.
        what: &'static str,
        /// The underlying error.
        source: FormatError,
    },
    /// The disks found do not form an array.
    Assembly(AssemblyError),
    /// The request itself is invalid.
    Invalid(String),
    /// The array is in a state that does not allow this.
    State(String),
}

/// Result alias for this crate.
pub type Result<T> = std::result::Result<T, Error>;

/// The action of a failed read from a device.
pub(crate) const READ: &str = "read";

/// The action of a failed write to a device.
pub(crate) const WRITE: &str = "write";

impl Error {
    /// Whether this is a device read that failed, as from an unreadable
    /// sector (as opposed to a write, flush, or anything else). Not one
    /// that hung (see [`is_hung`](Self::is_hung)), nor one from a device that
    /// is gone, on which nothing can be put right.
    pub fn is_read_error(&self) -> bool {
        matches!(self, Error::Io { action, .. } if *action == READ)
            && !self.is_hung()
            && !self.is_device_gone()
    }

    /// Whether this is a device write that failed (not a flush, nor
    /// anything else). Not one that hung (see [`is_hung`](Self::is_hung)).
    pub fn is_write_error(&self) -> bool {
        matches!(self, Error::Io { action, .. } if *action == WRITE) && !self.is_hung()
    }

    /// Whether the device did not answer in time (see [`crate::deadline`]):
    /// it hangs, and asking it again would wait as long.
    pub fn is_hung(&self) -> bool {
        matches!(self, Error::Io { source, .. } if source.kind() == io::ErrorKind::TimedOut)
    }

    /// Whether the device is gone (unplugged, or removed by the kernel):
    /// trying again cannot help. The kernel answers a read of one with
    /// nothing, as past the end of a file: nobody reads past the end of a
    /// device otherwise.
    pub fn is_device_gone(&self) -> bool {
        const ENXIO: i32 = 6;
        const ENODEV: i32 = 19;
        matches!(self, Error::Io { source, path, .. }
            if matches!(source.raw_os_error(), Some(ENXIO | ENODEV))
                || matches!(source.kind(), io::ErrorKind::NotFound | io::ErrorKind::UnexpectedEof)
                || path.starts_with("/dev") && !path.exists())
    }

    pub(crate) fn io(path: &Path, action: &'static str) -> impl FnOnce(io::Error) -> Error {
        let path = path.to_path_buf();
        move |source| Error::Io {
            path,
            action,
            source,
        }
    }

    pub(crate) fn layout(path: &Path, why: impl Into<String>) -> Error {
        Error::Layout {
            path: path.to_path_buf(),
            why: why.into(),
        }
    }

    pub(crate) fn format(path: &Path, what: &'static str) -> impl FnOnce(FormatError) -> Error {
        let path = path.to_path_buf();
        move |source| Error::Format { path, what, source }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io {
                path,
                action,
                source,
            } => write!(f, "{}: {action}: {source}", path.display()),
            Error::NotMember(path) => write!(
                f,
                "{}: not a Paritas member disk (no GPT with a Paritas metadata partition)",
                path.display()
            ),
            Error::Layout { path, why } => write!(f, "{}: {why}", path.display()),
            Error::Format { path, what, source } => {
                write!(f, "{}: {what}: {source}", path.display())
            }
            Error::Assembly(e) => write!(f, "{e}"),
            Error::Invalid(why) | Error::State(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            Error::Format { source, .. } => Some(source),
            Error::Assembly(e) => Some(e),
            _ => None,
        }
    }
}

impl From<AssemblyError> for Error {
    fn from(e: AssemblyError) -> Error {
        Error::Assembly(e)
    }
}
