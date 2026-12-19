use codex_utils_path::RegularFileMode;
use codex_utils_path::open_regular_file;
use std::io;
<<<<<<< HEAD
#[cfg(all(unix, not(target_os = "trueos")))]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
=======
>>>>>>> upstream/main
use std::path::Path;
use tokio::io::AsyncReadExt;

use crate::protocol::FsOpenMode;

#[cfg(windows)]
pub(crate) fn is_file_lock_error(error: &io::Error) -> bool {
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

    error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32)
        || error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32)
}

<<<<<<< HEAD
/// Opens a regular file without blocking on Unix FIFOs or impersonating Windows pipe servers.
pub(crate) fn open_sync(path: &Path, mode: FsOpenMode) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    match mode {
        FsOpenMode::Read => {
            options.read(true);
        }
        FsOpenMode::Replace => {
            options.write(true).create(true).truncate(true);
        }
    }
    // TRUEOS opens retained filesystem records; its namespace has no FIFOs,
    // device nodes, or links. Unix open flags have no native contract. Keep the
    // real opened-object file-kind check below on every platform.
    #[cfg(not(target_os = "trueos"))]
    configure_open(&mut options);
=======
#[cfg(not(windows))]
pub(crate) fn is_file_lock_error(_: &io::Error) -> bool {
    false
}
>>>>>>> upstream/main

pub(crate) async fn open(path: &Path, mode: FsOpenMode) -> io::Result<tokio::fs::File> {
    let mode = match mode {
        FsOpenMode::Read => RegularFileMode::Read,
        FsOpenMode::Replace => RegularFileMode::Replace,
    };
    open_with_mode(path, mode).await
}

async fn open_with_mode(path: &Path, mode: RegularFileMode) -> io::Result<tokio::fs::File> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        open_regular_file(&path, mode).map(tokio::fs::File::from_std)
    })
    .await
    .map_err(|error| io::Error::other(format!("filesystem task failed: {error}")))?
}

/// Reads a regular UTF-8 file without following a symlink at its final path component.
pub async fn read_sensitive_file_to_string(path: &Path) -> io::Result<String> {
<<<<<<< HEAD
    let open_path = path.to_path_buf();
    let std_file = tokio::task::spawn_blocking(move || {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(not(target_os = "trueos"))]
        configure_open(&mut options);

        #[cfg(all(unix, not(target_os = "trueos")))]
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);

        #[cfg(windows)]
        {
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }

        options.open(open_path)
    })
    .await
    .map_err(|error| io::Error::other(format!("filesystem task failed: {error}")))??;
    let mut file = tokio::fs::File::from_std(std_file);
    let metadata = file.metadata().await?;
    if !is_disk_file(&file) || !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("path `{}` is not a regular file", path.display()),
        ));
    }

=======
    let mut file = open_with_mode(path, RegularFileMode::ReadNoFollow).await?;
>>>>>>> upstream/main
    let mut contents = String::new();
    file.read_to_string(&mut contents).await?;
    Ok(contents)
}

<<<<<<< HEAD
#[cfg(all(unix, not(target_os = "trueos")))]
fn configure_open(options: &mut std::fs::OpenOptions) {
    options.custom_flags(libc::O_NONBLOCK);
}

#[cfg(windows)]
fn configure_open(options: &mut std::fs::OpenOptions) {
    use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;

    options.security_qos_flags(SECURITY_IDENTIFICATION);
}

#[cfg(not(any(unix, windows)))]
fn configure_open(_options: &mut std::fs::OpenOptions) {}

#[cfg(windows)]
pub(crate) fn is_disk_file(file: &impl std::os::windows::io::AsRawHandle) -> bool {
    use windows_sys::Win32::Storage::FileSystem::FILE_TYPE_DISK;
    use windows_sys::Win32::Storage::FileSystem::GetFileType;

    // SAFETY: `file` owns this handle for the duration of the call.
    unsafe { GetFileType(file.as_raw_handle()) == FILE_TYPE_DISK }
}

#[cfg(not(windows))]
fn is_disk_file<T>(_file: &T) -> bool {
    true
}

=======
>>>>>>> upstream/main
#[cfg(test)]
#[path = "regular_file_tests.rs"]
mod tests;
