//! The bytes of a file: from the disk, or as they were in a revision.

use std::fs::{self, File};
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::Path;

use crate::history::version;
use crate::model::Error;
use crate::reader::cannot_read;
use crate::resume::{command_line, outline_args};

/// Can be read more than once, from the start each time.
#[derive(Debug)]
pub enum Content {
    /// Read piece by piece, so that its size does not matter.
    Disk(File),
    Memory(Cursor<Vec<u8>>),
}

impl Content {
    /// Opens a file, or `REVISION:FILE` if there is no file of that name.
    pub fn open(path: &Path) -> Result<Self, Error> {
        let missing = match Self::on_disk(path) {
            Ok(content) => return Ok(content),
            Err(error) => error,
        };
        if fs::symlink_metadata(path).is_ok() {
            return Err(missing);
        }
        match version::read(path, &missing) {
            Some(bytes) => Ok(Self::memory(bytes?)),
            None => Err(missing),
        }
    }

    pub(crate) fn on_disk(path: &Path) -> Result<Self, Error> {
        let file = open(path).map_err(|error| {
            let mut error = cannot_read(path, &error);
            if path.is_dir()
                && let Some(command) = command_line(&outline_args(path))
            {
                error.message += &format!("; list it with '{command}'");
            }
            error
        })?;
        Ok(Self::Disk(file))
    }

    pub(crate) fn memory(bytes: Vec<u8>) -> Self {
        Self::Memory(Cursor::new(bytes))
    }

    /// How many bytes there are.
    pub fn size(&self) -> io::Result<u64> {
        match self {
            Self::Disk(file) => file.metadata().map(|metadata| metadata.len()),
            Self::Memory(bytes) => Ok(bytes.get_ref().len() as u64),
        }
    }
}

/// Opens a regular file. Anything else could block, or never end, and could
/// not be read again by the next command.
fn open(path: &Path) -> io::Result<File> {
    let kind = fs::metadata(path)?;
    if kind.is_dir() {
        return Err(io::Error::other("it is a directory"));
    }
    if !kind.is_file() {
        return Err(io::Error::other("it is not a regular file"));
    }
    File::open(path)
}

impl Read for Content {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Disk(file) => file.read(buffer),
            Self::Memory(bytes) => bytes.read(buffer),
        }
    }
}

impl Seek for Content {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        match self {
            Self::Disk(file) => file.seek(position),
            Self::Memory(bytes) => bytes.seek(position),
        }
    }
}
