//! Folders that only the user can use, for what `ard` keeps between calls.

use std::fs;
use std::io;
use std::path::Path;

/// Creates the folder, unless it is there. Those above it have to exist.
#[cfg(unix)]
pub(crate) fn create_folder(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    match fs::DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => check_owner(folder),
    }
}

/// Others could have made the folder, if they can write to the one above it.
#[cfg(unix)]
pub(crate) fn check_owner(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    let metadata = folder.symlink_metadata()?;
    // SAFETY: takes nothing and cannot fail.
    let user = unsafe { libc::geteuid() };
    if !metadata.is_dir() || metadata.uid() != user || metadata.mode() & 0o022 != 0 {
        return Err(io::Error::other(
            "it is not a folder that only you can change",
        ));
    }
    Ok(())
}

/// Keeps others from reading what is in the folder.
#[cfg(unix)]
pub(crate) fn hide_folder(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let mode = folder.symlink_metadata()?.permissions().mode();
    match mode & 0o077 {
        0 => Ok(()),
        _ => fs::set_permissions(folder, fs::Permissions::from_mode(0o700)),
    }
}

/// Opens a file for writing, which only the user can read if it is a new one.
pub(crate) fn open(path: &Path, options: &mut fs::OpenOptions) -> io::Result<fs::File> {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options.create(true).open(path)
}

/// Writes a file that only the user can read. Whoever reads it sees either the
/// old or the new content. `beside` is where it is written first.
pub(crate) fn replace(path: &Path, beside: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;

    let mut options = fs::OpenOptions::new();
    options.write(true).truncate(true);
    open(beside, &mut options)?.write_all(bytes)?;
    fs::rename(beside, path)
}

#[cfg(not(unix))]
pub(crate) fn create_folder(folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder)
}

#[cfg(not(unix))]
pub(crate) fn check_owner(_: &Path) -> io::Result<()> {
    Ok(())
}

/// The folders of a user are closed to others there.
#[cfg(not(unix))]
pub(crate) fn hide_folder(_: &Path) -> io::Result<()> {
    Ok(())
}
