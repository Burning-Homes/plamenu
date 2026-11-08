//! Media storage abstraction: local disk first, with the trait boundary in
//! place for object storage later.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// Unallocated bytes available to this process on the media filesystem. A
/// failed measurement closes native upload admission rather than guessing.
#[cfg(unix)]
pub fn available_bytes(path: &std::path::Path) -> std::io::Result<u64> {
    let stat = rustix::fs::statvfs(path)?;
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
}

#[cfg(not(unix))]
pub fn available_bytes(_path: &std::path::Path) -> std::io::Result<u64> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "native video requires filesystem free-space measurement",
    ))
}

use crate::federation::BoxFuture;
use crate::sync::RecoverableMutex as _;

/// A seekable async reader over one stored file, for streaming/range serving.
pub trait MediaReader: tokio::io::AsyncRead + tokio::io::AsyncSeek + Send + Unpin {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncSeek + Send + Unpin> MediaReader for T {}

/// An opened stored file: its total length plus a reader positioned at the
/// start. Serving code seeks/takes on the reader instead of buffering the
/// whole file — a feature video needs (multi-GB files, HTTP ranges).
pub struct MediaRead {
    pub len: u64,
    pub reader: Box<dyn MediaReader>,
}

/// A finite private HLS snapshot pinned for one rewind build. Dropping it
/// releases only its owned hard links, not the live checkpoint's media.
pub struct LiveRewindSource {
    pub playlist: PathBuf,
    pub(crate) directory: tempfile::TempDir,
}

/// A second owned write target for one exact live generation. It grants no
/// HTTP permission; the caller keeps its directory handle for the pump only.
pub struct LiveReplicaWriter {
    pub directory: PathBuf,
    pub directory_handle: std::fs::File,
    pub min_free_bytes: u64,
    pub(crate) bandwidth: std::sync::Arc<crate::storage_mirror::bandwidth::Bandwidth>,
    pub(crate) bandwidth_reservation: Option<crate::storage_mirror::bandwidth::Reservation>,
}
impl LiveRewindSource {
    #[must_use]
    pub fn directory(&self) -> &std::path::Path {
        self.directory.path()
    }
}

pub trait MediaStore: Send + Sync {
    fn live_replica_writer(
        &self,
        _media: i64,
        _session: String,
        _reencode: bool,
    ) -> BoxFuture<'_, std::io::Result<Option<LiveReplicaWriter>>> {
        Box::pin(async { Ok(None) })
    }
    fn preferred_live_recording(
        &self,
        _media: i64,
        _session: String,
    ) -> BoxFuture<'_, std::io::Result<Option<PathBuf>>> {
        Box::pin(async { Ok(None) })
    }
    /// Optional, generation-scoped live checkpoints. Not a flat media key and
    /// never an authorization decision. Implementations must bound background
    /// work; active publishers must not wait behind durable media writes.
    fn has_live_checkpoints(&self) -> bool {
        false
    }
    fn checkpoint_live(&self, _media: i64, _session: String) -> BoxFuture<'_, std::io::Result<()>> {
        Box::pin(async { Err(std::io::ErrorKind::Unsupported.into()) })
    }
    fn live_replica_dir(&self, _media: i64, _session: &str) -> Option<PathBuf> {
        None
    }
    fn live_rewind_source(
        &self,
        _media: i64,
        _session: String,
        _slice: i32,
    ) -> BoxFuture<'_, std::io::Result<Option<LiveRewindSource>>> {
        Box::pin(async { Ok(None) })
    }
    fn restore_live_recording(
        &self,
        _media: i64,
        _session: String,
    ) -> BoxFuture<'_, std::io::Result<bool>> {
        Box::pin(async { Ok(false) })
    }
    fn delete_live_checkpoint(
        &self,
        _media: i64,
        _session: String,
    ) -> BoxFuture<'_, std::io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn reconcile_live_checkpoints(
        &self,
        _retained: Vec<(i64, String)>,
    ) -> BoxFuture<'_, std::io::Result<usize>> {
        Box::pin(async { Ok(0) })
    }
    fn put(&self, file_name: &str, bytes: Vec<u8>) -> BoxFuture<'_, std::io::Result<()>>;
    /// Moves an already-on-disk file into the store — the large-file
    /// counterpart of [`Self::put`]; the content is never buffered.
    fn put_file(
        &self,
        file_name: &str,
        src: &std::path::Path,
    ) -> BoxFuture<'_, std::io::Result<()>>;
    /// Appends one bounded, already authenticated upload chunk. The caller
    /// serializes the draft row and commits its offset only after this returns.
    /// A tail left by a crash before that commit is truncated on retry.
    fn append_synced(
        &self,
        _file_name: &str,
        _offset: u64,
        _bytes: Vec<u8>,
    ) -> BoxFuture<'_, std::io::Result<()>> {
        Box::pin(async { Err(std::io::Error::from(std::io::ErrorKind::Unsupported)) })
    }
    /// Create an independent name for an immutable file without allocating its
    /// bytes again. Other stores use a streamed copy and charge the new bytes.
    fn link_file(
        &self,
        _source: &str,
        _target: &str,
    ) -> BoxFuture<'_, std::io::Result<Option<u64>>> {
        Box::pin(async { Ok(None) })
    }
    fn get(&self, file_name: &str) -> BoxFuture<'_, std::io::Result<Vec<u8>>>;
    /// Opens a stored file for streaming reads (see [`MediaRead`]).
    fn open(&self, file_name: &str) -> BoxFuture<'_, std::io::Result<MediaRead>>;
    /// Optional borrowed, immutable file path for native processing. Callers
    /// must not move or remove it; other backends use a bounded streaming copy.
    fn local_path(&self, _file_name: &str) -> Option<PathBuf> {
        None
    }
    /// Removes a stored file; missing files are not an error.
    fn delete(&self, file_name: &str) -> BoxFuture<'_, std::io::Result<()>>;
    /// Every stored key (flat, non-recursive) — the reconciliation sweep
    /// diffs this against the database's referenced keys to find
    /// files orphaned by pre-fix deletions. Subdirectories (e.g. the transcode
    /// scratch `tmp/`) are skipped: only files we serve live at the root.
    fn list(&self) -> BoxFuture<'_, std::io::Result<Vec<String>>>;
}

/// Flat-directory disk storage. File names are generated by us
/// (`{snowflake}.{ext}`), never taken from clients.
pub struct LocalDiskStore {
    root: PathBuf,
}

impl LocalDiskStore {
    pub fn new(root: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&root)?;
        Ok(Self { root })
    }
}

impl MediaStore for LocalDiskStore {
    fn append_synced(
        &self,
        file_name: &str,
        offset: u64,
        bytes: Vec<u8>,
    ) -> BoxFuture<'_, std::io::Result<()>> {
        use tokio::io::{AsyncSeekExt, AsyncWriteExt};
        let path = self.root.join(file_name);
        Box::pin(async move {
            let existed = tokio::fs::try_exists(&path).await?;
            if !existed && offset != 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
            }
            let mut file = tokio::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path)
                .await?;
            if file.metadata().await?.len() < offset {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "stored video is shorter than committed upload offset",
                ));
            }
            file.set_len(offset).await?;
            file.seek(std::io::SeekFrom::Start(offset)).await?;
            file.write_all(&bytes).await?;
            file.sync_all().await?;
            if !existed {
                let parent = path.parent().expect("flat media key").to_path_buf();
                tokio::task::spawn_blocking(move || std::fs::File::open(parent)?.sync_all())
                    .await
                    .map_err(std::io::Error::other)??;
            }
            Ok(())
        })
    }

    fn local_path(&self, file_name: &str) -> Option<PathBuf> {
        let mut components = std::path::Path::new(file_name).components();
        if !matches!(components.next(), Some(std::path::Component::Normal(_)))
            || components.next().is_some()
        {
            return None;
        }
        Some(self.root.join(file_name))
    }

    fn link_file(&self, source: &str, target: &str) -> BoxFuture<'_, std::io::Result<Option<u64>>> {
        let paths = self.local_path(source).zip(self.local_path(target));
        Box::pin(async move {
            let (from, to) = paths.ok_or(std::io::ErrorKind::InvalidInput)?;
            let metadata = tokio::fs::symlink_metadata(&from).await?;
            if !metadata.is_file() {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            match tokio::fs::hard_link(from, to).await {
                Ok(()) => Ok(Some(metadata.len())),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::Unsupported
                            | std::io::ErrorKind::PermissionDenied
                            | std::io::ErrorKind::TooManyLinks
                    ) =>
                {
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        })
    }

    fn put(&self, file_name: &str, bytes: Vec<u8>) -> BoxFuture<'_, std::io::Result<()>> {
        let path = self.root.join(file_name);
        Box::pin(async move { tokio::fs::write(path, bytes).await })
    }

    fn put_file(
        &self,
        file_name: &str,
        src: &std::path::Path,
    ) -> BoxFuture<'_, std::io::Result<()>> {
        let dest = self.root.join(file_name);
        let src = src.to_path_buf();
        Box::pin(async move {
            // Same filesystem (the A/V scratch dir lives under the media
            // root): a rename. Cross-device (operator pointed scratch
            // elsewhere): fall back to copy + remove.
            if tokio::fs::rename(&src, &dest).await.is_err() {
                tokio::fs::copy(&src, &dest).await?;
                tokio::fs::remove_file(&src).await.ok();
            }
            Ok(())
        })
    }

    fn get(&self, file_name: &str) -> BoxFuture<'_, std::io::Result<Vec<u8>>> {
        let path = self.root.join(file_name);
        Box::pin(async move { tokio::fs::read(path).await })
    }

    fn open(&self, file_name: &str) -> BoxFuture<'_, std::io::Result<MediaRead>> {
        let path = self.root.join(file_name);
        Box::pin(async move {
            let file = tokio::fs::File::open(path).await?;
            let len = file.metadata().await?.len();
            Ok(MediaRead {
                len,
                reader: Box::new(file),
            })
        })
    }

    fn delete(&self, file_name: &str) -> BoxFuture<'_, std::io::Result<()>> {
        let path = self.root.join(file_name);
        Box::pin(async move {
            match tokio::fs::remove_file(path).await {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        })
    }

    fn list(&self) -> BoxFuture<'_, std::io::Result<Vec<String>>> {
        let root = self.root.clone();
        Box::pin(async move {
            let mut names = Vec::new();
            let mut entries = tokio::fs::read_dir(&root).await?;
            while let Some(entry) = entries.next_entry().await? {
                // Only regular files at the root are served keys; skip the
                // transcode scratch subdirectory and anything else.
                if entry.file_type().await?.is_file()
                    && let Some(name) = entry.file_name().to_str()
                {
                    names.push(name.to_owned());
                }
            }
            Ok(names)
        })
    }
}

/// In-memory store for tests.
#[derive(Default)]
pub struct MemoryStore {
    files: Mutex<HashMap<String, Vec<u8>>>,
}

impl MediaStore for MemoryStore {
    fn append_synced(
        &self,
        file_name: &str,
        offset: u64,
        bytes: Vec<u8>,
    ) -> BoxFuture<'_, std::io::Result<()>> {
        let mut files = self.files.lock_or_recover();
        let stored = files.entry(file_name.to_owned()).or_default();
        let Ok(offset) = usize::try_from(offset) else {
            return Box::pin(async { Err(std::io::Error::from(std::io::ErrorKind::InvalidInput)) });
        };
        if stored.len() < offset {
            return Box::pin(async { Err(std::io::Error::from(std::io::ErrorKind::InvalidData)) });
        }
        stored.truncate(offset);
        stored.extend_from_slice(&bytes);
        Box::pin(async { Ok(()) })
    }

    fn put(&self, file_name: &str, bytes: Vec<u8>) -> BoxFuture<'_, std::io::Result<()>> {
        self.files
            .lock()
            .unwrap()
            .insert(file_name.to_owned(), bytes);
        Box::pin(async { Ok(()) })
    }

    fn put_file(
        &self,
        file_name: &str,
        src: &std::path::Path,
    ) -> BoxFuture<'_, std::io::Result<()>> {
        let file_name = file_name.to_owned();
        let src = src.to_path_buf();
        Box::pin(async move {
            let bytes = tokio::fs::read(&src).await?;
            tokio::fs::remove_file(&src).await.ok();
            self.files.lock_or_recover().insert(file_name, bytes);
            Ok(())
        })
    }

    fn get(&self, file_name: &str) -> BoxFuture<'_, std::io::Result<Vec<u8>>> {
        let found = self.files.lock_or_recover().get(file_name).cloned();
        Box::pin(async move {
            found.ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no such file"))
        })
    }

    fn open(&self, file_name: &str) -> BoxFuture<'_, std::io::Result<MediaRead>> {
        let found = self.files.lock_or_recover().get(file_name).cloned();
        Box::pin(async move {
            let bytes = found
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no such file"))?;
            Ok(MediaRead {
                len: bytes.len() as u64,
                reader: Box::new(std::io::Cursor::new(bytes)),
            })
        })
    }

    fn delete(&self, file_name: &str) -> BoxFuture<'_, std::io::Result<()>> {
        self.files.lock_or_recover().remove(file_name);
        Box::pin(async { Ok(()) })
    }

    fn list(&self) -> BoxFuture<'_, std::io::Result<Vec<String>>> {
        let names = self.files.lock_or_recover().keys().cloned().collect();
        Box::pin(async move { Ok(names) })
    }
}

#[cfg(test)]
mod resumable_tests {
    use super::{LocalDiskStore, MediaStore};

    #[tokio::test]
    async fn local_append_replaces_only_uncommitted_tail() {
        let root = tempfile::tempdir().unwrap();
        let store = LocalDiskStore::new(root.path().to_path_buf()).unwrap();
        store
            .append_synced("123.orig", 0, b"abc".to_vec())
            .await
            .unwrap();
        store
            .append_synced("123.orig", 3, b"lost".to_vec())
            .await
            .unwrap();
        store
            .append_synced("123.orig", 3, b"def".to_vec())
            .await
            .unwrap();
        assert_eq!(store.get("123.orig").await.unwrap(), b"abcdef");
        assert!(
            store
                .append_synced("456.orig", 3, b"def".to_vec())
                .await
                .is_err()
        );
    }
}
