mod common;

use std::{
    fs,
    sync::Arc,
    time::{Duration, SystemTime},
};

use codex_file_id_proxy::{
    cache::{Cache, CacheKey},
    retention::{Retention, RetentionConfig, TempSweepStats, sweep_temp_dir},
};

fn key(content: &str) -> CacheKey {
    CacheKey {
        content_sha256: content.into(),
        protocol: "openai-responses-v1".into(),
        endpoint: "https://api.deepseek.com/v1/responses".into(),
        credential_scope: "credential-a".into(),
    }
}

fn set_age(path: &std::path::Path, now: SystemTime, age: Duration) {
    let timestamp = filetime::FileTime::from_system_time(now - age);
    filetime::set_file_mtime(path, timestamp).unwrap();
}

#[tokio::test]
async fn temp_sweep_removes_only_old_regular_files_with_fixed_prefix() {
    let temp = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let old = temp.path().join("codex-file-id-proxy-old.png");
    let recent = temp.path().join("codex-file-id-proxy-recent.png");
    let unrelated = temp.path().join("other-old.png");
    fs::write(&old, b"old").unwrap();
    fs::write(&recent, b"recent").unwrap();
    fs::write(&unrelated, b"unrelated").unwrap();
    set_age(&old, now, Duration::from_secs(48 * 3_600));
    set_age(&unrelated, now, Duration::from_secs(48 * 3_600));

    let directory = temp.path().join("codex-file-id-proxy-dir");
    fs::create_dir(&directory).unwrap();
    #[cfg(unix)]
    let link = temp.path().join("codex-file-id-proxy-link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&old, &link).unwrap();

    let stats = sweep_temp_dir(temp.path(), now, Duration::from_secs(86_400)).await;
    assert_eq!(
        stats,
        TempSweepStats {
            removed: 1,
            failed: 0,
        }
    );
    assert!(!old.exists());
    assert!(recent.exists());
    assert!(unrelated.exists());
    assert!(directory.exists());
    #[cfg(unix)]
    assert!(link.is_symlink());
}

#[tokio::test]
async fn retention_failure_is_counted_and_not_returned_as_request_error() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Arc::new(Cache::open(&common::cache_path(&temp)).await.unwrap());
    cache
        .put(
            &key("expired"),
            "image/png",
            10,
            "file-api-a",
            1_000,
            Some(1_500),
        )
        .await
        .unwrap();
    let not_a_directory = temp.path().join("not-a-directory");
    fs::write(&not_a_directory, b"x").unwrap();

    let retention = Retention::new(
        cache,
        RetentionConfig {
            sweep_interval: Duration::from_secs(3_600),
            grace_secs: 3_600,
            max_entries: 10_000,
            temp_dir: not_a_directory,
            temp_max_age: Duration::from_secs(86_400),
            batch_size: 100,
        },
    );
    let stats = retention.sweep_at(SystemTime::now()).await;

    assert_eq!(stats.cache.expired_removed, 1);
    assert!(!stats.cache_failed);
    assert!(stats.temp_failed > 0);
}
