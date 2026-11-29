mod common;

use std::{
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use codex_file_id_proxy::{
    cache::{Cache, CacheKey},
    files_api::UploadedFile,
};

fn command(cache_path: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_codex-file-id-proxy"))
        .args(args)
        .env_remove("DEEPSEEK_API_KEY")
        .env("CACHE_PATH", cache_path)
        .env("TEMP_DIR", cache_path.parent().unwrap())
        .output()
        .expect("proxy binary should run")
}

fn key() -> CacheKey {
    CacheKey {
        content_sha256: "image-digest".into(),
        protocol: "openai-responses-v1".into(),
        endpoint: "https://api.deepseek.com/v1/responses".into(),
        credential_scope: "credential-digest".into(),
    }
}

#[test]
fn stats_outputs_only_aggregate_fields_without_api_key() {
    let temp = tempfile::tempdir().unwrap();
    let cache_path = common::cache_path(&temp);
    let output = command(&cache_path, &["cache", "stats"]);

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "entries=0 expiring_soon=0 bytes=0\n"
    );
    assert!(output.stderr.is_empty());
}

#[tokio::test]
async fn clear_removes_metadata_and_allows_reupload() {
    let temp = tempfile::tempdir().unwrap();
    let cache_path = common::cache_path(&temp);
    let cache = Cache::open(&cache_path).await.unwrap();
    cache
        .put(&key(), "image/png", 10, "file-api-old", 1_000, Some(10_000))
        .await
        .unwrap();
    drop(cache);

    let output = command(&cache_path, &["cache", "clear"]);
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "entries_removed=1\n"
    );

    let cache = Arc::new(Cache::open(&cache_path).await.unwrap());
    let uploads = Arc::new(AtomicUsize::new(0));
    let uploaded = cache
        .get_or_upload(key(), 1_001, 300, "image/png", 10, 86_400, || {
            let uploads = uploads.clone();
            async move {
                uploads.fetch_add(1, Ordering::SeqCst);
                Ok(UploadedFile {
                    file_id: "file-api-new".into(),
                    byte_len: 10,
                    created_at: 1_001,
                    expires_at: Some(10_001),
                })
            }
        })
        .await
        .unwrap();

    assert_eq!(uploaded.file_id, "file-api-new");
    assert_eq!(uploads.load(Ordering::SeqCst), 1);
}

#[test]
fn sweep_outputs_only_cleanup_counters() {
    let temp = tempfile::tempdir().unwrap();
    let cache_path = common::cache_path(&temp);
    let output = command(&cache_path, &["cache", "sweep"]);

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "expired_removed=0 capacity_removed=0 temp_removed=0 temp_failed=0 cache_failed=false\n"
    );
    assert!(output.stderr.is_empty());
}
