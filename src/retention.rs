use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use tokio::sync::watch;

use crate::{
    cache::{Cache, CacheSweepStats},
    config::Config,
};

const TEMP_FILE_PREFIX: &str = "codex-file-id-proxy-";
const DEFAULT_BATCH_SIZE: usize = 256;

#[derive(Debug, Clone)]
pub struct RetentionConfig {
    pub sweep_interval: Duration,
    pub grace_secs: i64,
    pub max_entries: usize,
    pub temp_dir: PathBuf,
    pub temp_max_age: Duration,
    pub batch_size: usize,
}

impl RetentionConfig {
    pub fn from_config(config: &Config) -> Self {
        Self {
            sweep_interval: Duration::from_secs(config.cache_sweep_interval_secs),
            grace_secs: config.cache_retention_grace_secs,
            max_entries: config.cache_max_entries,
            temp_dir: config.temp_dir.clone(),
            temp_max_age: Duration::from_secs(config.temp_orphan_max_age_secs),
            batch_size: DEFAULT_BATCH_SIZE,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TempSweepStats {
    pub removed: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RetentionStats {
    pub cache: CacheSweepStats,
    pub cache_failed: bool,
    pub temp_removed: usize,
    pub temp_failed: usize,
}

pub struct Retention {
    cache: Arc<Cache>,
    config: RetentionConfig,
}

impl Retention {
    pub fn new(cache: Arc<Cache>, config: RetentionConfig) -> Self {
        Self { cache, config }
    }

    pub async fn sweep_once(&self) -> RetentionStats {
        self.sweep_at(SystemTime::now()).await
    }

    pub async fn sweep_at(&self, now: SystemTime) -> RetentionStats {
        let cache_result = match unix_seconds(now) {
            Some(now_secs) => self
                .cache
                .sweep(
                    now_secs,
                    self.config.grace_secs,
                    self.config.max_entries,
                    self.config.batch_size,
                )
                .await
                .map_err(|_| ()),
            None => Err(()),
        };
        let temp = sweep_temp_dir(&self.config.temp_dir, now, self.config.temp_max_age).await;

        let (cache, cache_failed) = match cache_result {
            Ok(stats) => (stats, false),
            Err(()) => {
                tracing::warn!(
                    sweep_component = "cache",
                    error_kind = "sqlite",
                    "retention sweep failed"
                );
                (CacheSweepStats::default(), true)
            }
        };
        if temp.failed > 0 {
            tracing::warn!(
                sweep_component = "temp",
                error_kind = "io",
                failed = temp.failed,
                "retention sweep failed"
            );
        }

        RetentionStats {
            cache,
            cache_failed,
            temp_removed: temp.removed,
            temp_failed: temp.failed,
        }
    }

    pub async fn run(self: Arc<Self>, mut shutdown: watch::Receiver<bool>) {
        if *shutdown.borrow() {
            return;
        }
        if self.config.sweep_interval.is_zero() {
            tracing::warn!(
                sweep_component = "retention",
                error_kind = "configuration",
                "retention sweep disabled"
            );
            return;
        }

        let mut interval = tokio::time::interval_at(
            tokio::time::Instant::now() + self.config.sweep_interval,
            self.config.sweep_interval,
        );
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = interval.tick() => {
                    let _ = self.sweep_once().await;
                }
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
        }
    }
}

pub async fn sweep_temp_dir(dir: &Path, now: SystemTime, max_age: Duration) -> TempSweepStats {
    let mut stats = TempSweepStats::default();
    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(entries) => entries,
        Err(_) => {
            stats.failed += 1;
            return stats;
        }
    };

    loop {
        let entry = match entries.next_entry().await {
            Ok(Some(entry)) => entry,
            Ok(None) => break,
            Err(_) => {
                stats.failed += 1;
                continue;
            }
        };
        let is_candidate = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(TEMP_FILE_PREFIX));
        if !is_candidate {
            continue;
        }

        let path = entry.path();
        let metadata = match tokio::fs::symlink_metadata(&path).await {
            Ok(metadata) if metadata.file_type().is_file() => metadata,
            Ok(_) => continue,
            Err(_) => {
                stats.failed += 1;
                continue;
            }
        };
        let modified = match metadata.modified() {
            Ok(modified) => modified,
            Err(_) => {
                stats.failed += 1;
                continue;
            }
        };
        let old_enough = now.duration_since(modified).is_ok_and(|age| age > max_age);
        if !old_enough {
            continue;
        }

        match tokio::fs::remove_file(path).await {
            Ok(()) => stats.removed += 1,
            Err(_) => stats.failed += 1,
        }
    }

    stats
}

fn unix_seconds(time: SystemTime) -> Option<i64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
}
