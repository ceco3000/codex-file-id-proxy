mod common;

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Router,
    body::Bytes,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
    routing::post,
};
use base64::Engine;
use codex_file_id_proxy::{config::Config, server::build_router, state::ProxyState};
use secrecy::SecretString;
use serde_json::Value;
use tokio::sync::Mutex;

const SSE: &str = "event: response.output_text.delta\ndata: {\"delta\":\"ok\"}\n\nevent: response.completed\ndata: {}\n\n";

struct E2eState {
    upload_calls: AtomicUsize,
    uploaded_bytes: u64,
    model_bodies: Mutex<Vec<Value>>,
}

async fn upload(State(state): State<Arc<E2eState>>, _headers: HeaderMap, body: Bytes) -> Response {
    if body.is_empty() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let call = state.upload_calls.fetch_add(1, Ordering::SeqCst) + 1;
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "application/json")],
        format!(
            r#"{{"id":"file-api-e2e-{call}","object":"file","bytes":{},"created_at":1,"filename":"image.png","purpose":"user_data","expires_at":null}}"#,
            state.uploaded_bytes
        ),
    )
        .into_response()
}

async fn model(State(state): State<Arc<E2eState>>, request: Request) -> Response {
    let body = axum::body::to_bytes(request.into_body(), 96 * 1024 * 1024)
        .await
        .unwrap();
    let value = serde_json::from_slice(&body).unwrap();
    state.model_bodies.lock().await.push(value);
    (StatusCode::OK, [(CONTENT_TYPE, "text/event-stream")], SSE).into_response()
}

struct E2e {
    state: Arc<E2eState>,
    proxy: common::TestServer,
    _files: common::TestServer,
    _model: common::TestServer,
    _temp: tempfile::TempDir,
}

async fn harness(uploaded_bytes: u64) -> E2e {
    let state = Arc::new(E2eState {
        upload_calls: AtomicUsize::new(0),
        uploaded_bytes,
        model_bodies: Mutex::new(Vec::new()),
    });
    let files = common::spawn(
        Router::new()
            .route("/files", post(upload))
            .with_state(state.clone()),
    )
    .await;
    let model_server = common::spawn(
        Router::new()
            .route("/v1/responses", post(model))
            .with_state(state.clone()),
    )
    .await;
    let temp = tempfile::tempdir().unwrap();
    let config = Config {
        upstream_base: model_server.url.clone(),
        files_api_url: files.url.join("files").unwrap(),
        cache_path: common::cache_path(&temp),
        temp_dir: temp.path().to_owned(),
        upload_retries: 0,
        upload_retry_backoff_ms: 1,
        ..Config::default()
    };
    let proxy = common::spawn(build_router(
        ProxyState::new(config, SecretString::from("sk-e2e-test"))
            .await
            .unwrap(),
    ))
    .await;

    E2e {
        state,
        proxy,
        _files: files,
        _model: model_server,
        _temp: temp,
    }
}

async fn post_fixture(e2e: &E2e, body: &[u8]) -> (StatusCode, String) {
    let response = reqwest::Client::new()
        .post(e2e.proxy.url.join("v1/responses").unwrap())
        .header(CONTENT_TYPE, "application/json")
        .body(body.to_vec())
        .send()
        .await
        .unwrap();
    (response.status(), response.text().await.unwrap())
}

fn fixture(name: &str) -> Value {
    let raw = match name {
        "responses_thinking_tools.json" => {
            include_str!("fixtures/responses_thinking_tools.json")
        }
        "responses_multi_image.json" => include_str!("fixtures/responses_multi_image.json"),
        "responses_with_image.json" => include_str!("fixtures/responses_with_image.json"),
        _ => panic!("unknown fixture {name}"),
    };
    serde_json::from_str(raw).unwrap()
}

fn data_uri(seed: u8, byte_len: usize) -> String {
    let bytes = vec![seed; byte_len];
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

fn replace_images(mut value: Value, replacement: Vec<String>) -> Value {
    fn visit<I>(value: &mut Value, replacement: &mut I, used: &mut usize)
    where
        I: Iterator<Item = String>,
    {
        match value {
            Value::Object(object) => {
                if object.get("type").and_then(Value::as_str) == Some("input_image")
                    && let Some(image_url) = object.get_mut("image_url")
                {
                    let next = replacement.next().expect("missing image replacement");
                    match image_url {
                        Value::String(uri) => *uri = next,
                        Value::Object(url) => {
                            url.insert("url".to_owned(), Value::String(next));
                        }
                        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) => {
                            panic!("unsupported image_url fixture")
                        }
                    }
                    *used += 1;
                }
                for child in object.values_mut() {
                    visit(child, replacement, used);
                }
            }
            Value::Array(items) => {
                for child in items {
                    visit(child, replacement, used);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }

    let mut replacement = replacement.into_iter();
    let mut used = 0;
    visit(&mut value, &mut replacement, &mut used);
    assert!(replacement.next().is_none(), "unused image replacements");
    assert!(used > 0, "fixture contains no images");
    value
}

#[tokio::test]
async fn two_rounds_replay_file_ids_and_preserve_thinking_tools_sse() {
    const IMAGE_BYTES: usize = 64 * 1024;

    let e2e = harness(IMAGE_BYTES as u64).await;
    let fixture = replace_images(
        fixture("responses_thinking_tools.json"),
        vec![data_uri(7, IMAGE_BYTES), data_uri(7, IMAGE_BYTES)],
    );
    let expected_input = fixture["input"].clone();
    let mut expected_function_output = expected_input[2].clone();
    let expected_output_image = expected_function_output["output"][1]
        .as_object_mut()
        .expect("fixture output image must be an object");
    expected_output_image.remove("image_url");
    expected_output_image.insert("file_id".to_owned(), Value::from("file-api-e2e-1"));
    let original = serde_json::to_vec(&fixture).unwrap();

    for round in 0..2 {
        let (status, text) = post_fixture(&e2e, &original).await;
        assert_eq!(status, StatusCode::OK, "round {round}");
        assert_eq!(text, SSE, "round {round}");
    }

    assert_eq!(e2e.state.upload_calls.load(Ordering::SeqCst), 1);
    let bodies = e2e.state.model_bodies.lock().await;
    assert_eq!(bodies.len(), 2);
    for (round, body) in bodies.iter().enumerate() {
        let serialized = body.to_string();
        assert!(!serialized.contains("data:image"), "round {round}");
        assert_eq!(serialized.matches("file-api-e2e-1").count(), 2);
        assert_eq!(
            body["input"][1], expected_input[1],
            "function_call round {round}"
        );
        assert_eq!(
            body["input"][2], expected_function_output,
            "function_call_output round {round}"
        );
        assert_eq!(
            body["input"][3], expected_input[3],
            "reasoning_text round {round}"
        );
        assert_eq!(
            body["unknown_top_level"], fixture["unknown_top_level"],
            "unknown field round {round}"
        );
        assert!(
            body.to_string().len() * 10 < original.len(),
            "rewritten round {round} did not shrink enough"
        );
    }
}

#[tokio::test]
async fn multi_image_request_uploads_each_distinct_image_once() {
    const IMAGE_BYTES: usize = 4 * 1024;

    let e2e = harness(IMAGE_BYTES as u64).await;
    let fixture = replace_images(
        fixture("responses_multi_image.json"),
        vec![data_uri(1, IMAGE_BYTES), data_uri(2, IMAGE_BYTES)],
    );
    let original = serde_json::to_vec(&fixture).unwrap();

    for round in 0..2 {
        let (status, _) = post_fixture(&e2e, &original).await;
        assert_eq!(status, StatusCode::OK, "round {round}");
    }

    assert_eq!(e2e.state.upload_calls.load(Ordering::SeqCst), 2);
    let bodies = e2e.state.model_bodies.lock().await;
    assert_eq!(bodies.len(), 2);
    for body in bodies.iter() {
        let content = body["input"][0]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "input_text");
        assert_eq!(content[1]["file_id"], "file-api-e2e-1");
        assert_eq!(content[1]["type"], "input_image");
        assert_eq!(content[2]["type"], "input_text");
        assert_eq!(content[3]["file_id"], "file-api-e2e-2");
        assert_eq!(content[3]["type"], "input_image");
        assert_eq!(content[4]["type"], "input_text");
        assert!(!body.to_string().contains("data:image"));
    }
}

#[tokio::test]
async fn object_image_url_rewrite_preserves_sibling_fields() {
    let e2e = harness(2 * 1024).await;
    let fixture = replace_images(
        fixture("responses_with_image.json"),
        vec![data_uri(9, 2 * 1024)],
    );
    let original = serde_json::to_vec(&fixture).unwrap();

    let (status, _) = post_fixture(&e2e, &original).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(e2e.state.upload_calls.load(Ordering::SeqCst), 1);

    let bodies = e2e.state.model_bodies.lock().await;
    let image = &bodies[0]["input"][0]["content"][0];
    assert_eq!(image["type"], "input_image");
    assert_eq!(image["file_id"], "file-api-e2e-1");
    assert!(image.get("image_url").is_none());
    assert_eq!(image["detail"], "auto");
    assert_eq!(image["x-extension"]["keep"], true);
}
