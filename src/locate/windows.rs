//! Relative handle opens and enumeration avoid following a junction installed
//! between a path check and a later read.
use super::{Entry, Error, Result};
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, Prefix};
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT,
    FILE_SYNCHRONOUS_IO_NONALERT, NtOpenFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_NO_MORE_FILES, OBJ_DONT_REPARSE, STATUS_FILE_IS_A_DIRECTORY,
    STATUS_IO_REPARSE_TAG_NOT_HANDLED, STATUS_NOT_A_DIRECTORY, STATUS_OBJECT_NAME_NOT_FOUND,
    STATUS_OBJECT_PATH_NOT_FOUND, STATUS_REPARSE_POINT_ENCOUNTERED, STATUS_STOPPED_ON_SYMLINK,
    UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FULL_DIR_INFO, FILE_ID_INFO, FILE_READ_ATTRIBUTES,
    FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileFullDirectoryInfo,
    FileFullDirectoryRestartInfo, FileIdInfo, GetDriveTypeW, GetFileInformationByHandleEx,
    SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
use windows_sys::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE};

pub(super) fn root(path: &Path) -> Result<File> {
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Err(Error::UnsafePath);
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return Err(Error::UnsafePath);
    };
    if components.next() != Some(Component::RootDir) {
        return Err(Error::UnsafePath);
    }
    let drive = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: drive is a NUL-terminated local drive root.
    if !matches!(
        unsafe { GetDriveTypeW(drive.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK
    ) {
        return Err(Error::UnsafePath);
    }
    let mut dir = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(OsString::from_wide(&drive[..3]))?;
    for name in components {
        dir = child(&dir, name.as_os_str(), true)?;
    }
    Ok(dir)
}

pub(super) fn child(dir: &File, name: &OsStr, directory: bool) -> Result<File> {
    super::check_name(name)?;
    let mut wide: Vec<_> = name.encode_wide().collect();
    if wide.contains(&(b':' as u16)) || wide.contains(&0) {
        return Err(Error::UnsafePath);
    }
    let bytes = u16::try_from(wide.len() * 2).map_err(|_| Error::UnsafePath)?;
    let unicode = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: wide.as_mut_ptr(),
    };
    let attrs = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: dir.as_raw_handle(),
        ObjectName: &unicode,
        Attributes: OBJ_DONT_REPARSE,
        ..Default::default()
    };
    let mut handle = std::ptr::null_mut();
    let mut io = IO_STATUS_BLOCK::default();
    let kind = if directory {
        FILE_DIRECTORY_FILE
    } else {
        FILE_NON_DIRECTORY_FILE
    };
    // SAFETY: the directory, counted single-component name and output
    // pointers stay live throughout this synchronous, open-only call.
    let status = unsafe {
        NtOpenFile(
            &mut handle,
            FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &attrs,
            &mut io,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            kind | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
        )
    };
    match status {
        0 => {}
        STATUS_OBJECT_NAME_NOT_FOUND | STATUS_OBJECT_PATH_NOT_FOUND => {
            return Err(Error::MissingLog);
        }
        STATUS_REPARSE_POINT_ENCOUNTERED
        | STATUS_STOPPED_ON_SYMLINK
        | STATUS_NOT_A_DIRECTORY
        | STATUS_FILE_IS_A_DIRECTORY
        | STATUS_IO_REPARSE_TAG_NOT_HANDLED => return Err(Error::UnsafePath),
        _ => return Err(Error::AccessFailed),
    }
    // SAFETY: STATUS_SUCCESS transferred ownership of one file handle.
    let file = unsafe { File::from_raw_handle(handle) };
    let meta = file.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || directory && !meta.is_dir()
        || !directory && !meta.is_file()
    {
        return Err(Error::UnsafePath);
    }
    Ok(file)
}

pub(super) fn entries(dir: &File) -> Result<Vec<Entry>> {
    let mut result = Vec::new();
    let mut buffer = vec![0_u64; 8192];
    let bytes = size_of_val(buffer.as_slice());
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        // SAFETY: the buffer is aligned and writable for bytes.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                dir.as_raw_handle(),
                class,
                buffer.as_mut_ptr().cast(),
                bytes as u32,
            )
        };
        if ok == 0 {
            if std::io::Error::last_os_error().raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                return Ok(result);
            }
            return Err(Error::AccessFailed);
        }
        class = FileFullDirectoryInfo;
        let mut offset: usize = 0;
        loop {
            if !offset.is_multiple_of(8) || offset > bytes - size_of::<FILE_FULL_DIR_INFO>() {
                return Err(Error::SearchIncomplete);
            }
            // SAFETY: checked alignment and size. The fixed fields are integers.
            let record = unsafe {
                &*buffer
                    .as_ptr()
                    .cast::<u8>()
                    .add(offset)
                    .cast::<FILE_FULL_DIR_INFO>()
            };
            let count = record.FileNameLength as usize;
            let start = offset + offset_of!(FILE_FULL_DIR_INFO, FileName);
            if !count.is_multiple_of(2) || count > bytes - start {
                return Err(Error::SearchIncomplete);
            }
            // SAFETY: start is aligned and the counted UTF-16 name fits the buffer.
            let units = unsafe {
                std::slice::from_raw_parts(
                    buffer.as_ptr().cast::<u8>().add(start).cast(),
                    count / 2,
                )
            };
            let name = OsString::from_wide(units);
            if name != "." && name != ".." {
                result.push(Entry {
                    name,
                    directory: record.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0,
                    unsafe_type: record.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0,
                });
            }
            if record.NextEntryOffset == 0 {
                break;
            }
            offset = offset
                .checked_add(record.NextEntryOffset as usize)
                .ok_or(Error::SearchIncomplete)?;
        }
    }
}

pub(super) fn identity(file: &File) -> Result<Vec<u8>> {
    let mut id = FILE_ID_INFO::default();
    // SAFETY: the buffer is a live, correctly sized FILE_ID_INFO.
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(Error::AccessFailed);
    }
    let mut bytes = id.VolumeSerialNumber.to_le_bytes().to_vec();
    bytes.extend_from_slice(&id.FileId.Identifier);
    Ok(bytes)
}
