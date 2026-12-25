//! TRUEOS log persistence using standard filesystem calls rather than Unix
//! descriptor-based sandbox views, which TRUEOS std does not expose.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;
use std::time::SystemTime;
use tokio::sync::Mutex;
use uuid::Uuid;

const SEGMENT_BYTES: usize = 1024 * 1024;
const HEARTBEAT: Duration = Duration::from_secs(3600);
const RETENTION: Duration = Duration::from_secs(72 * 3600);
const FEEDBACK_BYTES: usize = 8 * 1024 * 1024;

pub(crate) type LogSource = Arc<Mutex<PathBuf>>;

pub(crate) fn create_log_root(root: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(root)
}

fn open_dir(root: &Path) -> io::Result<PathBuf> {
    create_log_root(root)?;
    let dir = root.join("tui");
    let mut builder = std::fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    if let Err(err) = builder.create(&dir)
        && err.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(err);
    }
    let metadata = std::fs::symlink_metadata(&dir)?;
    if metadata.is_symlink() || !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "TUI log directory is not a real directory",
        ));
    }
    Ok(dir)
}

fn segments(dir: &Path) -> io::Result<BTreeMap<Uuid, Vec<u64>>> {
    let mut runs = BTreeMap::<Uuid, Vec<u64>>::new();
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name();
        if let Some(name) = name.to_str()
            && let Some((run, number)) = name.strip_suffix(".log").and_then(|s| s.split_once('.'))
            && let Ok(id) = Uuid::parse_str(run)
            && let Ok(index) = number.parse::<u64>()
            && index > 0
            && name == format!("{id}.{index}.log")
        {
            runs.entry(id).or_default().push(index);
        }
    }
    for indices in runs.values_mut() {
        indices.sort_unstable();
    }
    Ok(runs)
}

fn modified(dir: &Path, name: &str) -> Option<SystemTime> {
    let metadata = std::fs::symlink_metadata(dir.join(name)).ok()?;
    metadata
        .is_file()
        .then(|| metadata.modified().ok())
        .flatten()
}

fn cleanup(dir: &Path, now: SystemTime) -> io::Result<()> {
    for (id, indices) in segments(dir)? {
        let Some(last) = indices.last() else { continue };
        let latest = format!("{id}.{last}.log");
        for index in indices {
            if modified(dir, &latest)
                .is_none_or(|time| now.duration_since(time).unwrap_or_default() < RETENTION)
            {
                break;
            }
            let _ = std::fs::remove_file(dir.join(format!("{id}.{index}.log")));
        }
    }
    Ok(())
}

struct Run {
    id: Uuid,
    index: u64,
    file: Option<File>,
    size: usize,
    pending_prune: Option<String>,
    last_activity: SystemTime,
}

impl Run {
    fn new() -> Self {
        Self {
            id: Uuid::new_v4(),
            index: 0,
            file: None,
            size: 0,
            pending_prune: None,
            last_activity: SystemTime::now(),
        }
    }

    fn write(&mut self, dir: &Path, line: &[u8], now: SystemTime) -> io::Result<()> {
        if let Some(file) = &mut self.file
            && self.size + line.len() <= SEGMENT_BYTES
            && now.duration_since(self.last_activity).unwrap_or_default() < RETENTION
        {
            file.write_all(line)?;
            self.size += line.len();
        } else {
            if let Some(name) = self.pending_prune.take()
                && let Err(err) = std::fs::remove_file(dir.join(&name))
                && err.kind() != io::ErrorKind::NotFound
            {
                return Err(err);
            }
            let id = self.id;
            let next = self.index + 1;
            let name = format!("{id}.{next}.log");
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(dir.join(&name))?;
            if let Err(err) = file.write_all(line) {
                drop(file);
                let _ = std::fs::remove_file(dir.join(&name));
                return Err(err);
            }
            self.file = Some(file);
            self.size = line.len();
            self.index = next;
            if next > 2 {
                let name = format!("{id}.{}.log", next - 2);
                if let Err(err) = std::fs::remove_file(dir.join(&name))
                    && err.kind() != io::ErrorKind::NotFound
                {
                    self.pending_prune = Some(name);
                }
            }
        }
        self.last_activity = now;
        Ok(())
    }

    fn heartbeat(&mut self, dir: &Path, now: SystemTime) -> io::Result<()> {
        if let Some(file) = &self.file {
            let name = format!("{}.{}.log", self.id, self.index);
            let gap = now.duration_since(self.last_activity).unwrap_or_default();
            if gap >= RETENTION || !dir.join(name).try_exists()? {
                self.file = None;
            } else {
                file.set_modified(now)?;
                self.last_activity = now;
            }
        }
        Ok(())
    }
}

pub(super) fn run(root: &Path, receiver: mpsc::Receiver<Vec<u8>>) -> io::Result<()> {
    let dir = open_dir(root)?;
    let _ = cleanup(&dir, SystemTime::now());
    let mut run = Run::new();
    loop {
        match receiver.recv_timeout(HEARTBEAT) {
            Ok(line) => run.write(&dir, &line, SystemTime::now())?,
            Err(mpsc::RecvTimeoutError::Timeout) => run.heartbeat(&dir, SystemTime::now())?,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

pub(crate) async fn recent_logs(root: LogSource) -> Vec<u8> {
    let Ok(root) = root.try_lock_owned() else {
        return Vec::new();
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let _ = std::thread::Builder::new()
        .name("tui-feedback".into())
        .spawn(move || {
            if let Err(err) = collect(&root, &tx) {
                tracing::warn!("Failed to collect TUI diagnostics: {err}");
            }
        });
    let mut logs = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while let Ok(Some(chunk)) = tokio::time::timeout_at(deadline, rx.recv()).await {
        logs.extend_from_slice(chunk.as_bytes());
    }
    logs
}

fn collect(root: &Path, tx: &tokio::sync::mpsc::Sender<String>) -> io::Result<()> {
    let dir = open_dir(root)?;
    let now = SystemTime::now();
    let mut runs = Vec::new();
    for (id, mut indices) in segments(&dir)? {
        if tx.is_closed() {
            return Ok(());
        }
        indices.retain(|index| {
            std::fs::symlink_metadata(dir.join(format!("{id}.{index}.log")))
                .is_ok_and(|meta| eligible(&meta))
        });
        if let Some(last) = indices.last()
            && let Some(time) = modified(&dir, &format!("{id}.{last}.log"))
            && now.duration_since(time).unwrap_or_default() < RETENTION
        {
            runs.push((time, id, indices));
        }
    }
    runs.sort_unstable_by_key(|(time, ..)| std::cmp::Reverse(*time));
    let per_run = FEEDBACK_BYTES / runs.len().max(1);
    for (_, id, indices) in runs {
        if tx.is_closed() {
            break;
        }
        let mut remaining = per_run;
        let mut included = 0;
        for index in indices.iter().rev() {
            let name = format!("{id}.{index}.log");
            let header = format!("\n--- {name} ---\n");
            if remaining <= header.len() || included == 2 {
                break;
            }
            let limit = remaining - header.len();
            let Ok(text) = read_segment(&dir, &name, limit) else {
                continue;
            };
            let start = text.ceil_char_boundary(text.len().saturating_sub(limit));
            if start < text.len() {
                let chunk = header + &text[start..];
                remaining -= chunk.len();
                included += 1;
                if tx.blocking_send(chunk).is_err() {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

fn eligible(meta: &std::fs::Metadata) -> bool {
    meta.is_file() && (1..=SEGMENT_BYTES as u64).contains(&meta.len())
}

fn read_segment(dir: &Path, name: &str, limit: usize) -> io::Result<String> {
    let path = dir.join(name);
    if !std::fs::symlink_metadata(&path)?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    if !eligible(&metadata) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let size = metadata.len() as usize;
    let start = size.saturating_sub(limit);
    if start != 0 {
        file.seek(SeekFrom::Start(start as u64))?;
    }
    let mut data = vec![0; size - start];
    file.read_exact(&mut data)?;
    Ok(String::from_utf8_lossy(&data).into_owned())
}
