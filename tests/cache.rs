use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use codex_file_id_proxy::{
    cache::{Cache, CacheKey},
    files_api::{FilesApiError, UploadedFile},
};
use tokio::sync::Notify;

fn key(content: &str, credential: &str, endpoint: &str) -> CacheKey {
    CacheKey {
        content_sha256: content.into(),
        protocol: "openai-responses-v1".into(),
        endpoint: endpoint.into(),
        credential_scope: credential.into(),
    }
}

fn uploaded(file_id: &str) -> UploadedFile {
    UploadedFile {
        file_id: file_id.into(),
        byte_len: 10,
        created_at: 1_000,
        expires_at: Some(10_000),
    }
}

fn owner_only_cache_dir(temp: &tempfile::TempDir) -> std::path::PathBuf {
    let dir = temp.path().join("cache-state");
    std::fs::create_dir_all(&dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    dir
}

fn cache_path(temp: &tempfile::TempDir) -> std::path::PathBuf {
    owner_only_cache_dir(temp).join("cache.sqlite")
}

#[tokio::test]
async fn misses_when_credential_or_endpoint_changes() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&cache_path(&temp)).await.unwrap();
    let original = key(
        "same-image",
        "credential-a",
        "https://api.deepseek.com/v1/responses",
    );
    cache
        .put(
            &original,
            "image/png",
            123,
            "file-api-a",
            1_000,
            Some(10_000),
        )
        .await
        .unwrap();

    assert!(
        cache
            .get_fresh(&original, 1_001, 300)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        cache
            .get_fresh(
                &key(
                    "same-image",
                    "credential-b",
                    "https://api.deepseek.com/v1/responses"
                ),
                1_001,
                300,
            )
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        cache
            .get_fresh(
                &key(
                    "same-image",
                    "credential-a",
                    "https://other.example/v1/responses"
                ),
                1_001,
                300,
            )
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn refuses_entries_inside_refresh_margin() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&cache_path(&temp)).await.unwrap();
    let key = key(
        "image",
        "credential",
        "https://api.deepseek.com/v1/responses",
    );
    cache
        .put(&key, "image/png", 10, "file-api-a", 1_000, Some(1_500))
        .await
        .unwrap();

    assert!(cache.get_fresh(&key, 1_199, 300).await.unwrap().is_some());
    assert!(cache.get_fresh(&key, 1_201, 300).await.unwrap().is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn database_file_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let path = cache_path(&temp);
    let _cache = Cache::open(&path).await.unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[cfg(unix)]
#[tokio::test]
async fn existing_shared_cache_parent_is_rejected_without_chmod() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("existing");
    std::fs::create_dir(&parent).unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o751)).unwrap();

    let error = match Cache::open(&parent.join("cache.sqlite")).await {
        Ok(_) => panic!("shared cache parent must be rejected"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), "insecure_directory");

    let mode = std::fs::metadata(&parent).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o751);
}

#[cfg(unix)]
#[tokio::test]
async fn existing_owner_only_cache_directory_is_accepted() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("existing");
    std::fs::create_dir(&parent).unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();

    let cache = Cache::open(&parent.join("cache.sqlite")).await.unwrap();
    drop(cache);

    let mode = std::fs::metadata(&parent).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
}

#[cfg(unix)]
#[tokio::test]
async fn newly_created_cache_directory_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("new/代理-cache");

    let cache = Cache::open(&parent.join("cache.sqlite")).await.unwrap();
    drop(cache);

    let mode = std::fs::metadata(&parent).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
}

#[cfg(unix)]
#[tokio::test]
async fn symlinked_cache_parent_is_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let link = temp.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let error = match Cache::open(&link.join("cache.sqlite")).await {
        Ok(_) => panic!("symlinked cache parent must be rejected"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), "symlink_path");
    assert!(!real.join("cache.sqlite").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn symlinked_cache_database_is_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target.sqlite");
    std::fs::write(&target, b"do not overwrite").unwrap();
    let link = owner_only_cache_dir(&temp).join("cache.sqlite");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let error = match Cache::open(&link).await {
        Ok(_) => panic!("symlinked cache database must be rejected"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), "symlink_path");
    assert_eq!(std::fs::read(target).unwrap(), b"do not overwrite");
}

#[tokio::test]
async fn concurrent_requests_share_one_upload() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Arc::new(Cache::open(&cache_path(&temp)).await.unwrap());
    let key = key(
        "same-image",
        "credential-a",
        "https://api.deepseek.com/v1/responses",
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let (left, right) = tokio::join!(
        cache.get_or_upload(key.clone(), 1_000, 300, "image/png", 10, 86_400, || {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok(uploaded("file-api-single"))
            }
        },),
        cache.get_or_upload(key.clone(), 1_000, 300, "image/png", 10, 86_400, || {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(uploaded("file-api-loser"))
            }
        },),
    );

    assert_eq!(left.unwrap().file_id, right.unwrap().file_id);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn leader_failure_allows_waiter_to_retry() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Arc::new(Cache::open(&cache_path(&temp)).await.unwrap());
    let key = key(
        "same-image",
        "credential-a",
        "https://api.deepseek.com/v1/responses",
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let leader_entered = Arc::new(Notify::new());
    let release_leader = Arc::new(Notify::new());

    let leader = tokio::spawn({
        let cache = cache.clone();
        let key = key.clone();
        let calls = calls.clone();
        let leader_entered = leader_entered.clone();
        let release_leader = release_leader.clone();
        async move {
            cache
                .get_or_upload(key, 1_000, 300, "image/png", 10, 86_400, || {
                    let calls = calls.clone();
                    let leader_entered = leader_entered.clone();
                    let release_leader = release_leader.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        leader_entered.notify_one();
                        release_leader.notified().await;
                        Err(FilesApiError::Status(500))
                    }
                })
                .await
        }
    });

    leader_entered.notified().await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let waiter = tokio::spawn({
        let cache = cache.clone();
        let key = key.clone();
        let calls = calls.clone();
        async move {
            cache
                .get_or_upload(key, 1_000, 300, "image/png", 10, 86_400, || {
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Ok(uploaded("file-api-retry"))
                    }
                })
                .await
        }
    });

    tokio::task::yield_now().await;
    release_leader.notify_one();

    let leader_result = leader.await.unwrap();
    let waiter_result = waiter.await.unwrap();

    assert!(leader_result.is_err(), "leader must fail");
    assert_eq!(waiter_result.unwrap().file_id, "file-api-retry");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let cached = cache.get_fresh(&key, 1_000, 300).await.unwrap().unwrap();
    assert_eq!(cached.file_id, "file-api-retry");
}

#[tokio::test]
async fn failed_leader_does_not_cache_an_error() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Arc::new(Cache::open(&cache_path(&temp)).await.unwrap());
    let key = key(
        "same-image",
        "credential-a",
        "https://api.deepseek.com/v1/responses",
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let result = cache
        .get_or_upload(key.clone(), 1_000, 300, "image/png", 10, 86_400, || {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Err::<UploadedFile, _>(FilesApiError::Status(500))
            }
        })
        .await;

    assert!(result.is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(cache.get_fresh(&key, 1_000, 300).await.unwrap().is_none());
}

#[tokio::test]
async fn invalidate_and_clear_change_cache_state() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&cache_path(&temp)).await.unwrap();
    let key = key(
        "image",
        "credential",
        "https://api.deepseek.com/v1/responses",
    );
    cache
        .put(&key, "image/png", 10, "file-api-a", 1_000, Some(10_000))
        .await
        .unwrap();
    cache.invalidate(&key).await.unwrap();
    assert!(cache.get_fresh(&key, 1_001, 300).await.unwrap().is_none());

    cache
        .put(&key, "image/png", 10, "file-api-a", 1_000, Some(10_000))
        .await
        .unwrap();
    cache.clear().await.unwrap();
    assert_eq!(cache.stats(1_001, 300).await.unwrap().entries, 0);
}

#[tokio::test]
async fn fresh_entry_is_reused_without_calling_upload() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Arc::new(Cache::open(&cache_path(&temp)).await.unwrap());
    let key = key(
        "reusable-image",
        "credential",
        "https://api.deepseek.com/v1/responses",
    );
    cache
        .put(
            &key,
            "image/png",
            10,
            "file-api-existing",
            1_000,
            Some(10_000),
        )
        .await
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));

    let cached = cache
        .get_or_upload(key, 1_001, 300, "image/png", 10, 86_400, || {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(uploaded("file-api-unexpected"))
            }
        })
        .await
        .unwrap();

    assert_eq!(cached.file_id, "file-api-existing");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn table_has_no_sensitive_columns() {
    let temp = tempfile::tempdir().unwrap();
    let path = cache_path(&temp);
    let cache = Cache::open(&path).await.unwrap();
    drop(cache);

    let connection = rusqlite::Connection::open(path).unwrap();
    let mut statement = connection.prepare("PRAGMA table_info(files)").unwrap();
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for forbidden in ["api_key", "image", "base64", "body"] {
        assert!(!columns.iter().any(|column| column == forbidden));
    }
}

#[tokio::test]
async fn retention_grace_never_extends_cache_hit_validity() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&cache_path(&temp)).await.unwrap();
    let key = key(
        "image",
        "credential",
        "https://api.deepseek.com/v1/responses",
    );
    cache
        .put(&key, "image/png", 10, "file-api-a", 1_000, Some(1_500))
        .await
        .unwrap();

    assert!(cache.get_fresh(&key, 1_199, 300).await.unwrap().is_some());
    assert!(cache.get_fresh(&key, 1_201, 300).await.unwrap().is_none());
    assert_eq!(cache.stats(1_201, 300).await.unwrap().entries, 1);
}

#[tokio::test]
async fn sweep_deletes_expired_entries_only_after_grace() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&cache_path(&temp)).await.unwrap();
    let key = key(
        "image",
        "credential",
        "https://api.deepseek.com/v1/responses",
    );
    cache
        .put(&key, "image/png", 10, "file-api-a", 1_000, Some(1_500))
        .await
        .unwrap();

    assert_eq!(cache.sweep_expired(2_499, 1_000, 10).await.unwrap(), 0);
    assert_eq!(cache.sweep_expired(2_501, 1_000, 10).await.unwrap(), 1);
    assert_eq!(cache.stats(2_501, 300).await.unwrap().entries, 0);
}

#[tokio::test]
async fn cache_hit_updates_last_used_at() {
    let temp = tempfile::tempdir().unwrap();
    let path = cache_path(&temp);
    let cache = Cache::open(&path).await.unwrap();
    let key = key(
        "image",
        "credential",
        "https://api.deepseek.com/v1/responses",
    );
    cache
        .put(&key, "image/png", 10, "file-api-a", 1_000, Some(10_000))
        .await
        .unwrap();

    assert_eq!(
        cache
            .get_fresh(&key, 5_000, 300)
            .await
            .unwrap()
            .unwrap()
            .last_used_at,
        5_000
    );

    let connection = rusqlite::Connection::open(path).unwrap();
    let stored: i64 = connection
        .query_row(
            "SELECT last_used_at FROM files WHERE content_sha256 = ?1",
            [&key.content_sha256],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, 5_000);
}

#[tokio::test]
async fn capacity_eviction_removes_least_recently_used_entry() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&cache_path(&temp)).await.unwrap();
    let oldest = key(
        "oldest",
        "credential",
        "https://api.deepseek.com/v1/responses",
    );
    let middle = key(
        "middle",
        "credential",
        "https://api.deepseek.com/v1/responses",
    );
    let newest = key(
        "newest",
        "credential",
        "https://api.deepseek.com/v1/responses",
    );
    cache
        .put(
            &oldest,
            "image/png",
            10,
            "file-api-oldest",
            1_000,
            Some(10_000),
        )
        .await
        .unwrap();
    cache
        .put(
            &middle,
            "image/png",
            10,
            "file-api-middle",
            2_000,
            Some(10_000),
        )
        .await
        .unwrap();
    cache
        .put(
            &newest,
            "image/png",
            10,
            "file-api-newest",
            3_000,
            Some(10_000),
        )
        .await
        .unwrap();

    cache.get_fresh(&oldest, 4_000, 300).await.unwrap();
    assert_eq!(cache.evict_to_limit(2, 10).await.unwrap(), 1);
    assert!(
        cache
            .get_fresh(&oldest, 4_001, 300)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        cache
            .get_fresh(&middle, 4_001, 300)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        cache
            .get_fresh(&newest, 4_001, 300)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn expired_sweep_is_batched_and_idempotent() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&cache_path(&temp)).await.unwrap();
    for index in 0..3 {
        let key = key(
            &format!("image-{index}"),
            "credential",
            "https://api.deepseek.com/v1/responses",
        );
        cache
            .put(&key, "image/png", 10, "file-api-a", 1_000, Some(1_500))
            .await
            .unwrap();
    }

    assert_eq!(cache.sweep_expired(10_000, 1_000, 1).await.unwrap(), 1);
    assert_eq!(cache.stats(10_000, 300).await.unwrap().entries, 2);
    assert_eq!(cache.sweep_expired(10_000, 1_000, 1).await.unwrap(), 1);
    assert_eq!(cache.sweep_expired(10_000, 1_000, 1).await.unwrap(), 1);
    assert_eq!(cache.sweep_expired(10_000, 1_000, 1).await.unwrap(), 0);
}
