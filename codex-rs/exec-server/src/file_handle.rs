//! Connection-scoped file handles with bounded positional reads and writes.
//! Close frees an ID immediately, but a started open keeps its slot until I/O finishes.
//! Table locks never cross an await.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
#[cfg(not(target_os = "trueos"))]
use std::fs::File;
use std::future::Future;
use std::io;
#[cfg(target_os = "trueos")]
use std::io::Read;
#[cfg(target_os = "trueos")]
use std::io::Seek;
#[cfg(target_os = "trueos")]
use std::io::SeekFrom;
#[cfg(target_os = "trueos")]
use std::io::Write;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::Weak;

use codex_file_system::FILE_READ_CHUNK_SIZE;
use codex_file_system::FILE_WRITE_CHUNK_SIZE;
use tokio::sync::OwnedSemaphorePermit;
use tokio::sync::Semaphore;

pub(crate) const MAX_OPEN_FILES: usize = 128;

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct FileReadBlock {
    pub(crate) bytes: Vec<u8>,
    pub(crate) eof: bool,
}

#[derive(Clone)]
pub(crate) struct FileHandleManager {
    handles: Arc<Mutex<HashMap<String, FileHandleEntry>>>,
    slots: Arc<Semaphore>,
}

impl Default for FileHandleManager {
    fn default() -> Self {
        Self {
            handles: Arc::default(),
            slots: Arc::new(Semaphore::new(MAX_OPEN_FILES)),
        }
    }
}

impl FileHandleManager {
<<<<<<< HEAD
    pub(crate) async fn open(
        &self,
        handle_id: String,
        open_file: impl Future<Output = io::Result<tokio::fs::File>>,
    ) -> io::Result<String> {
        if self.lock_handles().contains_key(&handle_id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("file handle `{handle_id}` already exists"),
            ));
        }
        let permit = Arc::clone(&self.slots).try_acquire_owned().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("at most {MAX_OPEN_FILES} file handles may be open per connection"),
            )
        })?;
        let file = open_file.await?.into_std().await;
        #[cfg(target_os = "trueos")]
        let file = Arc::new(Mutex::new(Box::new(file) as Box<dyn TrueosFileIo>));
        #[cfg(not(target_os = "trueos"))]
        let file = Arc::new(file);
=======
    pub(crate) fn reserve(&self, handle_id: String) -> io::Result<FileOpenRegistration> {
>>>>>>> upstream/main
        let mut handles = self.lock_handles();
        let Entry::Vacant(entry) = handles.entry(handle_id.clone()) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("file handle `{handle_id}` already exists"),
            ));
        };
        let permit = Arc::clone(&self.slots).try_acquire_owned().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("at most {MAX_OPEN_FILES} file handles may be open per connection"),
            )
        })?;
        let entry = entry.insert(FileHandleEntry {
            slot: Arc::new(permit),
            file: None,
        });
        Ok(FileOpenRegistration {
            manager: self.clone(),
            handle_id,
            slot: Arc::downgrade(&entry.slot),
        })
    }

    pub(crate) async fn read_block(
        &self,
        handle_id: &str,
        offset: u64,
        len: usize,
    ) -> io::Result<FileReadBlock> {
        validate_read_block_len(len)?;
        let file = self.get(handle_id)?;
        let result =
            match tokio::task::spawn_blocking(move || read_block_at(&file, offset, len)).await {
                Ok(result) => result,
                Err(error) => Err(io::Error::other(format!(
                    "file read task stopped unexpectedly: {error}"
                ))),
            };
        if result.is_err() {
            self.close(handle_id);
        }
        result
    }

    pub(crate) async fn write_block(
        &self,
        handle_id: &str,
        offset: u64,
        bytes: Vec<u8>,
    ) -> io::Result<()> {
        if !(1..=FILE_WRITE_CHUNK_SIZE).contains(&bytes.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("file write block length must be between 1 and {FILE_WRITE_CHUNK_SIZE}"),
            ));
        }
        // Native file offsets are signed; Windows interprets negative offsets as sentinels.
        let end = offset
            .checked_add(bytes.len() as u64)
            .and_then(|end| i64::try_from(end).ok())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "file write range exceeds the signed 64-bit file offset limit",
                )
            })? as u64;
        let file = self.get(handle_id)?;
        tokio::task::spawn_blocking(move || {
            #[cfg(target_os = "trueos")]
            let mut file = file
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut position = offset;
            while position < end {
                let written = (position - offset) as usize;
                #[cfg(all(unix, not(target_os = "trueos")))]
                let result = std::os::unix::fs::FileExt::write_at(
                    file.as_ref(),
                    &bytes[written..],
                    position,
                );
                #[cfg(all(windows, not(target_os = "trueos")))]
                let result = std::os::windows::fs::FileExt::seek_write(
                    file.as_ref(),
                    &bytes[written..],
                    position,
                );
                #[cfg(target_os = "trueos")]
                let result = file
                    .seek(SeekFrom::Start(position))
                    .and_then(|_| file.write(&bytes[written..]));
                match result {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::WriteZero,
                            "failed to write file block",
                        ));
                    }
                    Ok(count) => position += count as u64,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        })
        .await
        .map_err(|error| {
            io::Error::other(format!("file write task stopped unexpectedly: {error}"))
        })?
    }

    fn get(&self, handle_id: &str) -> io::Result<Arc<ManagedFile>> {
        self.lock_handles()
            .get(handle_id)
            .and_then(|entry| entry.file.clone())
            .ok_or_else(|| unknown_handle_error(handle_id))
    }

    pub(crate) fn close(&self, handle_id: &str) {
        let _entry = self.lock_handles().remove(handle_id);
    }

    pub(crate) fn close_all(&self) {
        let _entries = std::mem::take(&mut *self.lock_handles());
    }

    fn lock_handles(&self) -> MutexGuard<'_, HashMap<String, FileHandleEntry>> {
        self.handles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub(crate) struct FileOpenRegistration {
    manager: FileHandleManager,
    handle_id: String,
    // While queued, only the table owns the slot, so close can release it before admission.
    slot: Weak<OwnedSemaphorePermit>,
}

impl FileOpenRegistration {
    pub(crate) async fn open(
        mut self,
        open_file: impl Future<Output = io::Result<tokio::fs::File>>,
    ) -> io::Result<String> {
        let slot = self.slot.upgrade().ok_or_else(|| self.closed_error())?;
        // Dropping this future would leave blocking I/O free to truncate a subsequent retry.
        let file = open_file.await?.into_std().await;
        let mut handles = self.manager.lock_handles();
        let entry = handles
            .get_mut(&self.handle_id)
            .filter(|entry| Arc::ptr_eq(&entry.slot, &slot))
            .ok_or_else(|| self.closed_error())?;
        entry.file = Some(Arc::new(file));
        // The table now owns the open file. Disarm cleanup before returning its ID.
        self.slot = Weak::new();
        Ok(std::mem::take(&mut self.handle_id))
    }

    fn closed_error(&self) -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("file handle `{}` was closed while opening", self.handle_id),
        )
    }
}

impl Drop for FileOpenRegistration {
    fn drop(&mut self) {
        if self.slot.strong_count() == 0 {
            return;
        }
        let mut handles = self.manager.lock_handles();
        if let Some(entry) = handles.get(&self.handle_id)
            && entry.file.is_none()
            && self.slot.ptr_eq(&Arc::downgrade(&entry.slot))
        {
            handles.remove(&self.handle_id);
        }
    }
}

struct FileHandleEntry {
<<<<<<< HEAD
    file: Arc<ManagedFile>,
    // Closing an entry releases capacity even if a read or write still holds the file.
    _permit: OwnedSemaphorePermit,
=======
    slot: Arc<OwnedSemaphorePermit>,
    file: Option<Arc<File>>,
>>>>>>> upstream/main
}

#[cfg(target_os = "trueos")]
trait TrueosFileIo: Read + Write + Seek + Send {}
#[cfg(target_os = "trueos")]
impl<T: Read + Write + Seek + Send> TrueosFileIo for T {}

#[cfg(target_os = "trueos")]
type ManagedFile = Mutex<Box<dyn TrueosFileIo>>;
#[cfg(not(target_os = "trueos"))]
type ManagedFile = File;

#[cfg(target_os = "trueos")]
fn read_block_at(file: &ManagedFile, offset: u64, len: usize) -> io::Result<FileReadBlock> {
    let mut file = file
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut bytes = vec![0; len];
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes_read = 0;
    while bytes_read < len {
        let read_offset = offset.checked_add(bytes_read as u64).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "file read offset overflowed")
        })?;
        file.seek(SeekFrom::Start(read_offset))?;
        match file.read(&mut bytes[bytes_read..]) {
            Ok(0) => break,
            Ok(read) => bytes_read += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    bytes.truncate(bytes_read);
    Ok(FileReadBlock {
        eof: bytes_read < len,
        bytes,
    })
}

#[cfg(not(target_os = "trueos"))]
fn read_block_at(file: &File, offset: u64, len: usize) -> io::Result<FileReadBlock> {
    let mut bytes = vec![0; len];
    let mut bytes_read = 0;
    while bytes_read < len {
        let read_offset = offset.checked_add(bytes_read as u64).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "file read offset overflowed")
        })?;
        match read_file_at(file, &mut bytes[bytes_read..], read_offset) {
            Ok(0) => break,
            Ok(read) => bytes_read += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    bytes.truncate(bytes_read);
    Ok(FileReadBlock {
        eof: bytes_read < len,
        bytes,
    })
}

#[cfg(all(unix, not(target_os = "trueos")))]
fn read_file_at(file: &File, bytes: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, bytes, offset)
}

#[cfg(all(windows, not(target_os = "trueos")))]
fn read_file_at(file: &File, bytes: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, bytes, offset)
}

fn validate_read_block_len(len: usize) -> io::Result<()> {
    if !(1..=FILE_READ_CHUNK_SIZE).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("file read block length must be between 1 and {FILE_READ_CHUNK_SIZE}"),
        ));
    }
    Ok(())
}

fn unknown_handle_error(handle_id: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("unknown file handle `{handle_id}`"),
    )
}

#[cfg(test)]
#[path = "file_handle_tests.rs"]
mod tests;
