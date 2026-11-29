use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::json;

const IMAGE_BYTES: usize = 4 * 1024 * 1024;
const IMAGES: usize = 8;

fn image(seed: u8) -> Vec<u8> {
    (0..IMAGE_BYTES)
        .map(|index| seed.wrapping_add((index % 251) as u8))
        .collect()
}

#[tokio::main]
async fn main() {
    let base = std::env::var("PROXY_URL").unwrap_or_else(|_| "http://127.0.0.1:18787".into());
    let url = format!("{}/v1/responses", base.trim_end_matches('/'));

    let mut content = vec![json!({"type": "input_text", "text": "resource regression"})];
    for seed in 0..IMAGES as u8 {
        let encoded = base64::engine::general_purpose::STANDARD.encode(image(seed));
        content.push(json!({
            "type": "input_image",
            "image_url": format!("data:image/png;base64,{encoded}")
        }));
    }
    let body = serde_json::to_vec(&json!({
        "model": "deepseek-reasoner",
        "stream": false,
        "input": [{"type": "message", "role": "user", "content": content}]
    }))
    .unwrap();
    let request_bytes = body.len();

    let started = Instant::now();
    let mut request = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()
        .unwrap()
        .post(url)
        .header("content-type", "application/json")
        .body(body);
    if let Ok(token) = std::env::var("AUTH_TOKEN") {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    let elapsed_ms = started.elapsed().as_millis();

    println!("request_bytes={request_bytes}");
    println!("images={IMAGES}");
    println!("image_bytes_per_image={IMAGE_BYTES}");
    println!("elapsed_ms={elapsed_ms}");
    println!("status={status}");
    let upstream: serde_json::Value = serde_json::from_str(&text).unwrap();
    let base64 = upstream["base64"].as_u64().unwrap_or(u64::MAX);
    let file_ids = upstream["file_ids"].as_u64().unwrap_or(u64::MAX);
    println!("upstream_base64={base64}");
    println!("upstream_file_ids={file_ids}");
    assert!(status.is_success(), "load request failed: {status} {text}");
}
