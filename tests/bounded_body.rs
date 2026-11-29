use std::{io::Write, time::Duration};

use axum::body::Body;
use codex_file_id_proxy::{
    error::ProxyError,
    http_io::{spool_body, write_json_temp},
    image::{ImageLimits, decode::decode_image},
    protocol::openai_responses::take_images,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

const PIXEL_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Z3h8AAAAASUVORK5CYII=";

fn single_image(payload: &str) -> Value {
    serde_json::from_str(&format!(
        r#"{{"input":[{{"type":"input_image","image_url":"data:image/png;base64,{payload}"}}]}}"#
    ))
    .unwrap()
}

fn proxy_temp_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("codex-file-id-proxy-"))
        })
        .collect()
}

#[tokio::test]
async fn spools_body_and_rejects_over_budget() {
    let temp = tempfile::tempdir().unwrap();
    let body = Body::from(vec![b'x'; 1024]);
    let spooled = spool_body(body, temp.path(), 2048).await.unwrap();
    assert_eq!(spooled.len, 1024);
    assert!(spooled.temp.path().exists());

    let error = spool_body(Body::from(vec![b'x'; 2049]), temp.path(), 2048)
        .await
        .unwrap_err();
    assert!(matches!(error, ProxyError::RequestTooLarge));
    assert_eq!(proxy_temp_files(temp.path()).len(), 1);
}

#[tokio::test]
async fn decodes_to_temp_file_and_computes_sha256() {
    let temp = tempfile::tempdir().unwrap();
    let mut value = single_image(PIXEL_PNG);
    let pending = take_images(&mut value, &ImageLimits::default())
        .unwrap()
        .remove(0);
    let decoded = decode_image(
        pending,
        temp.path(),
        &ImageLimits::default(),
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    let bytes = std::fs::read(decoded.temp.path()).unwrap();
    let expected = format!("{:x}", Sha256::digest(&bytes));
    assert_eq!(decoded.sha256, expected);
    assert_eq!(decoded.byte_len as usize, bytes.len());
    assert_eq!(decoded.media_type, "image/png");
}

#[tokio::test]
async fn rejects_single_image_larger_than_limit() {
    let temp = tempfile::tempdir().unwrap();
    let payload = "A".repeat(16);
    let mut value = single_image(&payload);
    let pending = take_images(&mut value, &ImageLimits::default())
        .unwrap()
        .remove(0);
    let limits = ImageLimits {
        max_image_bytes: 8,
        max_total_image_bytes: 8,
        ..ImageLimits::default()
    };

    assert!(
        decode_image(pending, temp.path(), &limits, Duration::from_secs(5))
            .await
            .is_err()
    );
    assert!(proxy_temp_files(temp.path()).is_empty());
}

#[test]
fn temp_rewrite_keeps_json_on_disk() {
    let temp = tempfile::tempdir().unwrap();
    let value: Value = serde_json::json!({
        "input": [{"type": "input_text", "text": "ok"}],
        "unknown": {"keep": true},
    });
    let file = write_json_temp(&value, temp.path()).unwrap();
    let written: Value =
        serde_json::from_reader(std::fs::File::open(file.path()).unwrap()).unwrap();
    assert_eq!(written, value);
}

#[tokio::test]
async fn temp_files_are_removed_on_success_and_error() {
    let temp = tempfile::tempdir().unwrap();

    let payload = "A".repeat(64);
    let mut value = single_image(&payload);
    let pending = take_images(&mut value, &ImageLimits::default())
        .unwrap()
        .remove(0);
    let tiny = ImageLimits {
        max_image_bytes: 8,
        max_total_image_bytes: 8,
        ..ImageLimits::default()
    };
    assert!(
        decode_image(pending, temp.path(), &tiny, Duration::from_secs(5))
            .await
            .is_err()
    );
    assert!(proxy_temp_files(temp.path()).is_empty());

    let value = serde_json::json!({"ok": true});
    let file = write_json_temp(&value, temp.path()).unwrap();
    assert_eq!(proxy_temp_files(temp.path()).len(), 1);
    let mut handle = file.reopen().unwrap();
    handle.write_all(b"ignored").unwrap();
    drop(handle);
    drop(file);
    assert!(proxy_temp_files(temp.path()).is_empty());
}
