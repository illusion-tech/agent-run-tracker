//! Never follow a name outside the open parent directory.
use super::{Entry, Error, Result};
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

// Ancestors only supply a base for the next openat. Do not require listing
// rights there. The root itself and every enumerated directory need RDONLY.
fn directory_flags(ancestor: bool) -> OFlags {
    if !ancestor {
        return OFlags::DIRECTORY | OFlags::RDONLY;
    }
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "freebsd"))]
    let access = OFlags::PATH;
    #[cfg(any(
        target_vendor = "apple",
        target_os = "netbsd",
        target_os = "aix",
        target_os = "illumos",
        target_os = "solaris"
    ))]
    let access = OFlags::from_bits_retain(libc::O_SEARCH as u32);
    // On systems without a search-only flag, keep the no-follow walk.
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_vendor = "apple",
        target_os = "netbsd",
        target_os = "aix",
        target_os = "illumos",
        target_os = "solaris"
    )))]
    let access = OFlags::RDONLY;
    OFlags::DIRECTORY | access
}

pub(super) fn root(path: &Path) -> Result<File> {
    if !path.is_absolute() || path.as_os_str().as_bytes().starts_with(b"//") {
        return Err(Error::UnsafePath);
    }
    let mut parts = path.components().skip(1).peekable();
    let mut dir = open_at(
        fs::CWD,
        OsStr::new("/"),
        directory_flags(parts.peek().is_some()),
    )?;
    while let Some(part) = parts.next() {
        super::check_name(part.as_os_str())?;
        dir = open_at(
            &dir,
            part.as_os_str(),
            directory_flags(parts.peek().is_some()),
        )?;
    }
    Ok(dir)
}

pub(super) fn child(dir: &File, name: &OsStr, directory: bool) -> Result<File> {
    super::check_name(name)?;
    let flags = if directory {
        directory_flags(false)
    } else {
        OFlags::RDONLY | OFlags::NONBLOCK
    };
    open_at(dir, name, flags)
}

fn open_at(dir: impl AsFd, name: &OsStr, flags: OFlags) -> Result<File> {
    let directory = flags.contains(OFlags::DIRECTORY);
    let flags = flags | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = File::from(
        fs::openat(dir, name, flags, Mode::empty()).map_err(|e| match e {
            Errno::LOOP | Errno::NOTDIR => Error::UnsafePath,
            Errno::NOENT => Error::MissingLog,
            _ => Error::AccessFailed,
        })?,
    );
    let meta = file.metadata()?;
    if directory && !meta.is_dir() || !directory && !meta.is_file() {
        return Err(Error::UnsafePath);
    }
    #[cfg(target_os = "linux")]
    {
        // Reject known remote mounts (NFS, SMB, CIFS, SMB2, 9P).
        let ty = fs::fstatfs(&file).map_err(|_| Error::AccessFailed)?.f_type as u32;
        if matches!(ty, 0x6969 | 0x517b | 0xff534d42 | 0xfe534d42 | 0x01021997) {
            return Err(Error::UnsafePath);
        }
    }
    Ok(file)
}

pub(super) fn entries(dir: &File) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    for entry in Dir::read_from(dir).map_err(|_| Error::AccessFailed)? {
        let entry = entry.map_err(|_| Error::SearchIncomplete)?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let kind = match entry.file_type() {
            FileType::Unknown => {
                let stat = fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
                    .map_err(|_| Error::SearchIncomplete)?;
                FileType::from_raw_mode(stat.st_mode)
            }
            known => known,
        };
        out.push(Entry {
            name: OsStr::from_bytes(name.to_bytes()).to_owned(),
            directory: kind == FileType::Directory,
            unsafe_type: !matches!(kind, FileType::Directory | FileType::RegularFile),
        });
    }
    Ok(out)
}

pub(super) fn identity(file: &File) -> Result<Vec<u8>> {
    let meta = file.metadata()?;
    let mut id = meta.dev().to_le_bytes().to_vec();
    id.extend_from_slice(&meta.ino().to_le_bytes());
    if let Ok(created) = meta.created()
        && let Ok(time) = created.duration_since(std::time::UNIX_EPOCH)
    {
        id.extend_from_slice(&time.as_nanos().to_le_bytes());
    }
    Ok(id)
}
