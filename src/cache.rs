use std::{
    collections::{HashMap, hash_map::Entry},
    future::Future,
    path::Path,
    sync::{Arc, Mutex},
};

use rusqlite::{OptionalExtension, params};
use tokio::sync::watch;

use crate::files_api::{FilesApiError, UploadedFile};

const MAX_SWEEP_BATCHES: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub content_sha256: String,
    pub protocol: String,
    pub endpoint: String,
    pub credential_scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedFile {
    pub file_id: String,
    pub byte_len: u64,
    pub media_type: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub last_used_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheSource {
    Hit,
    Upload,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheLookup {
    pub file: CachedFile,
    pub source: CacheSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheStats {
    pub entries: usize,
    pub expiring_soon: usize,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheSweepStats {
    pub expired_removed: usize,
    pub capacity_removed: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("cache database failure")]
    Database(#[from] tokio_rusqlite::Error),
    #[error("cache filesystem failure")]
    Io(#[from] std::io::Error),
    #[error("cache upload failed")]
    Upload(#[from] FilesApiError),
    #[error("uploaded byte count does not match the decoded image")]
    ByteCountMismatch,
    #[error("cache value is out of range")]
    ValueOutOfRange,
    #[error("cache entry missing immediately after insertion")]
    MissingAfterInsert,
    #[error("cache flight lock poisoned")]
    Poisoned,
    #[error("cache directory must be an owner-only directory with mode 0700")]
    InsecureDirectory,
    #[error("cache path must not traverse symbolic links")]
    SymlinkPath,
}

impl CacheError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Database(_) => "sqlite",
            Self::Io(_) => "io",
            Self::Upload(_) => "upload",
            Self::ByteCountMismatch => "byte_count_mismatch",
            Self::ValueOutOfRange => "value_out_of_range",
            Self::MissingAfterInsert => "missing_after_insert",
            Self::Poisoned => "poisoned",
            Self::InsecureDirectory => "insecure_directory",
            Self::SymlinkPath => "symlink_path",
        }
    }
}

pub struct Cache {
    connection: tokio_rusqlite::Connection,
    flights: Arc<Mutex<HashMap<CacheKey, watch::Sender<u64>>>>,
}

impl Cache {
    pub async fn open(path: &Path) -> Result<Self, CacheError> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            create_owner_only_directory(parent).await?;
        }

        reject_symlink(path).await?;
        create_owner_only_file(path)?;

        let connection = tokio_rusqlite::Connection::open(path)
            .await
            .map_err(tokio_rusqlite::Error::from)?;
        connection
            .call(|conn| {
                initialize(conn)?;
                Ok(())
            })
            .await?;

        Ok(Self {
            connection,
            flights: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub async fn get_fresh(
        &self,
        key: &CacheKey,
        now: i64,
        refresh_margin: i64,
    ) -> Result<Option<CachedFile>, CacheError> {
        let key = key.clone();
        Ok(self
            .connection
            .call(move |conn| {
                let transaction = conn.transaction()?;
                let cached = transaction
                    .query_row(
                        "SELECT file_id, byte_len, media_type, created_at, expires_at
                         FROM files
                         WHERE content_sha256 = ?1
                           AND protocol = ?2
                           AND endpoint = ?3
                           AND credential_scope = ?4
                           AND (expires_at IS NULL OR expires_at - ?5 > ?6)",
                        params![
                            key.content_sha256,
                            key.protocol,
                            key.endpoint,
                            key.credential_scope,
                            now,
                            refresh_margin
                        ],
                        |row| {
                            Ok(CachedFile {
                                file_id: row.get(0)?,
                                byte_len: {
                                    let byte_len: i64 = row.get(1)?;
                                    u64::try_from(byte_len).map_err(|_| {
                                        rusqlite::Error::IntegralValueOutOfRange(1, byte_len)
                                    })?
                                },
                                media_type: row.get(2)?,
                                created_at: row.get(3)?,
                                expires_at: row.get(4)?,
                                last_used_at: now,
                            })
                        },
                    )
                    .optional()?;

                if cached.is_some() {
                    transaction.execute(
                        "UPDATE files SET last_used_at = ?5
                         WHERE content_sha256 = ?1
                           AND protocol = ?2
                           AND endpoint = ?3
                           AND credential_scope = ?4",
                        params![
                            key.content_sha256,
                            key.protocol,
                            key.endpoint,
                            key.credential_scope,
                            now
                        ],
                    )?;
                }
                transaction.commit()?;
                Ok(cached)
            })
            .await?)
    }

    pub async fn put(
        &self,
        key: &CacheKey,
        media_type: &str,
        byte_len: u64,
        file_id: &str,
        created_at: i64,
        expires_at: Option<i64>,
    ) -> Result<(), CacheError> {
        let key = key.clone();
        let media_type = media_type.to_owned();
        let file_id = file_id.to_owned();
        let byte_len = i64::try_from(byte_len).map_err(|_| CacheError::ValueOutOfRange)?;

        self.connection
            .call(move |conn| {
                conn.execute(
                    "INSERT INTO files (
                        content_sha256, protocol, endpoint, credential_scope, media_type,
                        byte_len, file_id, created_at, expires_at, last_used_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?8)
                     ON CONFLICT(content_sha256, protocol, endpoint, credential_scope)
                     DO UPDATE SET
                        media_type = excluded.media_type,
                        byte_len = excluded.byte_len,
                        file_id = excluded.file_id,
                        created_at = excluded.created_at,
                        expires_at = excluded.expires_at,
                        last_used_at = excluded.last_used_at",
                    params![
                        key.content_sha256,
                        key.protocol,
                        key.endpoint,
                        key.credential_scope,
                        media_type,
                        byte_len,
                        file_id,
                        created_at,
                        expires_at
                    ],
                )?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    pub async fn invalidate(&self, key: &CacheKey) -> Result<(), CacheError> {
        let key = key.clone();
        self.connection
            .call(move |conn| {
                conn.execute(
                    "DELETE FROM files
                     WHERE content_sha256 = ?1
                       AND protocol = ?2
                       AND endpoint = ?3
                       AND credential_scope = ?4",
                    params![
                        key.content_sha256,
                        key.protocol,
                        key.endpoint,
                        key.credential_scope
                    ],
                )?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    pub async fn stats(&self, now: i64, refresh_margin: i64) -> Result<CacheStats, CacheError> {
        let (entries, bytes, expiring_soon) = self
            .connection
            .call(move |conn| {
                conn.query_row(
                    "SELECT
                        COUNT(*),
                        COALESCE(SUM(byte_len), 0),
                        COALESCE(SUM(
                            CASE WHEN expires_at IS NOT NULL AND expires_at - ?1 <= ?2
                                 THEN 1 ELSE 0 END
                        ), 0)
                     FROM files",
                    params![now, refresh_margin],
                    |row| {
                        let entries = row.get::<_, i64>(0)?;
                        let bytes = row.get::<_, i64>(1)?;
                        let expiring_soon = row.get::<_, i64>(2)?;
                        Ok((entries, bytes, expiring_soon))
                    },
                )
            })
            .await?;
        Ok(CacheStats {
            entries: usize::try_from(entries).map_err(|_| CacheError::ValueOutOfRange)?,
            expiring_soon: usize::try_from(expiring_soon)
                .map_err(|_| CacheError::ValueOutOfRange)?,
            bytes: u64::try_from(bytes).map_err(|_| CacheError::ValueOutOfRange)?,
        })
    }

    pub async fn clear(&self) -> Result<usize, CacheError> {
        Ok(self
            .connection
            .call(|conn| conn.execute("DELETE FROM files", []))
            .await?)
    }

    pub async fn sweep_expired(
        &self,
        now: i64,
        grace_secs: i64,
        batch_size: usize,
    ) -> Result<usize, CacheError> {
        if batch_size == 0 {
            return Ok(0);
        }
        let batch_size = i64::try_from(batch_size).map_err(|_| CacheError::ValueOutOfRange)?;
        Ok(self
            .connection
            .call(move |conn| {
                conn.execute(
                    "DELETE FROM files
                     WHERE rowid IN (
                        SELECT rowid FROM files
                        WHERE expires_at IS NOT NULL AND expires_at + ?1 < ?2
                        ORDER BY expires_at ASC, rowid ASC
                        LIMIT ?3
                     )",
                    params![grace_secs, now, batch_size],
                )
            })
            .await?)
    }

    pub async fn evict_to_limit(
        &self,
        max_entries: usize,
        batch_size: usize,
    ) -> Result<usize, CacheError> {
        if batch_size == 0 {
            return Ok(0);
        }
        let max_entries = i64::try_from(max_entries).map_err(|_| CacheError::ValueOutOfRange)?;
        let batch_size = i64::try_from(batch_size).map_err(|_| CacheError::ValueOutOfRange)?;

        Ok(self
            .connection
            .call(move |conn| {
                let transaction = conn.transaction()?;
                let mut removed = 0usize;

                for _ in 0..MAX_SWEEP_BATCHES {
                    let entries: i64 =
                        transaction
                            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))?;
                    if entries <= max_entries {
                        break;
                    }
                    let limit = batch_size.min(entries - max_entries);
                    let batch_removed = transaction.execute(
                        "DELETE FROM files
                         WHERE rowid IN (
                            SELECT rowid FROM files
                            ORDER BY last_used_at ASC, created_at ASC, content_sha256 ASC
                            LIMIT ?1
                         )",
                        [limit],
                    )?;
                    removed += batch_removed;
                    if batch_removed == 0 {
                        break;
                    }
                }

                transaction.commit()?;
                Ok(removed)
            })
            .await?)
    }

    pub async fn sweep(
        &self,
        now: i64,
        grace_secs: i64,
        max_entries: usize,
        batch_size: usize,
    ) -> Result<CacheSweepStats, CacheError> {
        if batch_size == 0 {
            return Ok(CacheSweepStats::default());
        }

        let mut expired_removed = 0usize;
        for _ in 0..MAX_SWEEP_BATCHES {
            let removed = self.sweep_expired(now, grace_secs, batch_size).await?;
            expired_removed += removed;
            if removed < batch_size {
                break;
            }
        }

        let capacity_removed = self.evict_to_limit(max_entries, batch_size).await?;
        Ok(CacheSweepStats {
            expired_removed,
            capacity_removed,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn get_or_upload<F, Fut>(
        self: &Arc<Self>,
        key: CacheKey,
        now: i64,
        refresh_margin: i64,
        media_type: &str,
        byte_len: u64,
        ttl: i64,
        upload: F,
    ) -> Result<CachedFile, CacheError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<UploadedFile, FilesApiError>>,
    {
        self.get_or_upload_tracked(key, now, refresh_margin, media_type, byte_len, ttl, upload)
            .await
            .map(|lookup| lookup.file)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn get_or_upload_tracked<F, Fut>(
        self: &Arc<Self>,
        key: CacheKey,
        now: i64,
        refresh_margin: i64,
        media_type: &str,
        byte_len: u64,
        ttl: i64,
        upload: F,
    ) -> Result<CacheLookup, CacheError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<UploadedFile, FilesApiError>>,
    {
        loop {
            if let Some(cached) = self.get_fresh(&key, now, refresh_margin).await? {
                return Ok(CacheLookup {
                    file: cached,
                    source: CacheSource::Hit,
                });
            }

            let waiter = {
                let mut flights = self.flights.lock().map_err(|_| CacheError::Poisoned)?;
                match flights.entry(key.clone()) {
                    Entry::Occupied(entry) => Some(entry.get().subscribe()),
                    Entry::Vacant(entry) => {
                        let (sender, _receiver) = watch::channel(0_u64);
                        entry.insert(sender);
                        None
                    }
                }
            };

            if let Some(mut receiver) = waiter {
                let _ = receiver.changed().await;
                continue;
            }

            let leader = self
                .flights
                .lock()
                .map_err(|_| CacheError::Poisoned)?
                .get(&key)
                .cloned()
                .ok_or(CacheError::MissingAfterInsert)?;
            let guard = FlightGuard {
                cache: self.as_ref(),
                key: key.clone(),
                leader,
                armed: true,
            };

            if let Some(cached) = self.get_fresh(&key, now, refresh_margin).await? {
                guard.finish();
                return Ok(CacheLookup {
                    file: cached,
                    source: CacheSource::Hit,
                });
            }

            let uploaded = match upload().await {
                Ok(uploaded) if uploaded.byte_len == byte_len => uploaded,
                Ok(_) => return Err(CacheError::ByteCountMismatch),
                Err(error) => return Err(CacheError::Upload(error)),
            };
            let expires_at = uploaded.expires_at.or_else(|| now.checked_add(ttl));
            self.put(
                &key,
                media_type,
                uploaded.byte_len,
                &uploaded.file_id,
                uploaded.created_at,
                expires_at,
            )
            .await?;
            let cached = self.get_fresh(&key, now, refresh_margin).await?;
            guard.finish();
            return cached
                .map(|file| CacheLookup {
                    file,
                    source: CacheSource::Upload,
                })
                .ok_or(CacheError::MissingAfterInsert);
        }
    }
}

struct FlightGuard<'a> {
    cache: &'a Cache,
    key: CacheKey,
    leader: watch::Sender<u64>,
    armed: bool,
}

impl FlightGuard<'_> {
    fn finish(mut self) {
        self.release();
    }

    fn release(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        if let Ok(mut flights) = self.cache.flights.lock() {
            flights.remove(&self.key);
        }
        self.leader
            .send_modify(|generation| *generation = generation.wrapping_add(1));
    }
}

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

fn initialize(conn: &mut rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch("PRAGMA busy_timeout = 5000")?;
    let transaction = conn.transaction()?;
    transaction.execute_batch(
        "CREATE TABLE IF NOT EXISTS files (
            content_sha256 TEXT NOT NULL,
            protocol TEXT NOT NULL,
            endpoint TEXT NOT NULL,
            credential_scope TEXT NOT NULL,
            media_type TEXT NOT NULL,
            byte_len INTEGER NOT NULL,
            file_id TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            expires_at INTEGER,
            last_used_at INTEGER NOT NULL,
            PRIMARY KEY (content_sha256, protocol, endpoint, credential_scope)
         );
         CREATE INDEX IF NOT EXISTS files_expires_at ON files(expires_at);",
    )?;

    let version: i64 = transaction.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < 1 {
        let has_last_used_at = {
            let mut statement = transaction.prepare("PRAGMA table_info(files)")?;
            statement
                .query_map([], |row| row.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .iter()
                .any(|column| column == "last_used_at")
        };
        if !has_last_used_at {
            transaction.execute(
                "ALTER TABLE files ADD COLUMN last_used_at INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        transaction.execute(
            "UPDATE files SET last_used_at = created_at WHERE last_used_at = 0",
            [],
        )?;
        transaction.execute_batch("PRAGMA user_version = 1")?;
    }
    transaction.execute_batch(
        "CREATE INDEX IF NOT EXISTS files_last_used_at
         ON files(last_used_at, created_at)",
    )?;
    transaction.commit()?;
    Ok(())
}

#[cfg(unix)]
async fn create_owner_only_directory(path: &Path) -> Result<(), CacheError> {
    reject_symlink(path).await?;
    match tokio::fs::metadata(path).await {
        Ok(metadata) => ensure_owner_only_directory(&metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = tokio::fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder.create(path).await?;
            let metadata = tokio::fs::symlink_metadata(path).await?;
            ensure_owner_only_directory(&metadata)
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
fn ensure_owner_only_directory(metadata: &std::fs::Metadata) -> Result<(), CacheError> {
    use std::os::unix::fs::PermissionsExt;

    let mode = metadata.permissions().mode() & 0o777;
    if metadata.is_dir() && mode == 0o700 {
        Ok(())
    } else {
        Err(CacheError::InsecureDirectory)
    }
}

#[cfg(not(unix))]
async fn create_owner_only_directory(path: &Path) -> Result<(), CacheError> {
    tokio::fs::create_dir_all(path).await?;
    Ok(())
}

async fn reject_symlink(path: &Path) -> Result<(), CacheError> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(CacheError::SymlinkPath),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn create_owner_only_file(path: &Path) -> Result<(), std::io::Error> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}
