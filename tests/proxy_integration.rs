mod common;

use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
    routing::post,
};
use codex_file_id_proxy::{
    cache::Cache,
    config::Config,
    error::ProxyError,
    files_api::FilesClient,
    http_io::{SpooledBody, spool_body},
    proxy::{
        PreparedRequest, ProxyDependencies, handle_stale_file_id, prepare_request, send_prepared,
    },
};
use secrecy::SecretString;
use serde_json::{Value, json};
use tokio::sync::Mutex;

const SSE: &str = "event: response.output_text.delta\ndata: {\"delta\":\"ok\"}\n\nevent: response.completed\ndata: {}\n\n";

struct FilesState {
    calls: AtomicUsize,
    fail_at: usize,
}

async fn upload(
    State(state): State<Arc<FilesState>>,
    _headers: HeaderMap,
    _body: Bytes,
) -> Response {
    let call = state.calls.fetch_add(1, Ordering::SeqCst) + 1;
    if call == state.fail_at {
        return (StatusCode::INTERNAL_SERVER_ERROR, "upload failed").into_response();
    }
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "application/json")],
        format!(
            r#"{{"id":"file-api-{call}","object":"file","bytes":1,"created_at":1,"filename":"image.png","purpose":"user_data","expires_at":null}}"#
        ),
    )
        .into_response()
}

#[derive(Clone)]
struct MockReply {
    status: StatusCode,
    body: &'static str,
}

#[derive(Clone)]
struct ModelState {
    hits: Arc<AtomicUsize>,
    bodies: Arc<Mutex<Vec<Value>>>,
    replies: Arc<Mutex<VecDeque<MockReply>>>,
}

impl ModelState {
    fn new(replies: impl IntoIterator<Item = MockReply>) -> Self {
        Self {
            hits: Arc::new(AtomicUsize::new(0)),
            bodies: Arc::new(Mutex::new(Vec::new())),
            replies: Arc::new(Mutex::new(replies.into_iter().collect())),
        }
    }
}

async fn model(State(state): State<ModelState>, request: Request) -> Response {
    state.hits.fetch_add(1, Ordering::SeqCst);
    let body = axum::body::to_bytes(request.into_body(), 4096)
        .await
        .unwrap();
    let value: Value = serde_json::from_slice(&body).unwrap();
    {
        let mut bodies = state.bodies.lock().await;
        bodies.push(value);
    }
    let reply = {
        let mut replies = state.replies.lock().await;
        replies.pop_front()
    };

    match reply {
        Some(reply) => (
            reply.status,
            [(CONTENT_TYPE, "application/json")],
            reply.body,
        )
            .into_response(),
        None => (StatusCode::OK, [(CONTENT_TYPE, "text/event-stream")], SSE).into_response(),
    }
}

struct Harness {
    temp: tempfile::TempDir,
    deps: ProxyDependencies,
    files: Arc<FilesState>,
    model: Arc<ModelState>,
    _files_server: common::TestServer,
    _model_server: common::TestServer,
}

impl Harness {
    async fn new(fail_at: usize, max_request_bytes: usize) -> Self {
        Self::with_replies(fail_at, max_request_bytes, []).await
    }

    async fn with_replies(
        fail_at: usize,
        max_request_bytes: usize,
        replies: impl IntoIterator<Item = MockReply>,
    ) -> Self {
        Self::with_options(
            fail_at,
            max_request_bytes,
            replies,
            Config::default().max_error_body_bytes,
        )
        .await
    }

    async fn with_error_body_limit(
        fail_at: usize,
        max_request_bytes: usize,
        max_error_body_bytes: usize,
        replies: impl IntoIterator<Item = MockReply>,
    ) -> Self {
        Self::with_options(fail_at, max_request_bytes, replies, max_error_body_bytes).await
    }

    async fn with_options(
        fail_at: usize,
        max_request_bytes: usize,
        replies: impl IntoIterator<Item = MockReply>,
        max_error_body_bytes: usize,
    ) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let files = Arc::new(FilesState {
            calls: AtomicUsize::new(0),
            fail_at,
        });
        let model_state = Arc::new(ModelState::new(replies));
        let files_server = common::spawn(
            Router::new()
                .route("/files", post(upload))
                .with_state(files.clone()),
        )
        .await;
        let model_server = common::spawn(
            Router::new()
                .route("/v1/responses", post(model))
                .with_state((*model_state).clone()),
        )
        .await;
        let config = Config {
            upstream_base: model_server.url.clone(),
            files_api_url: files_server.url.join("files").unwrap(),
            cache_path: common::cache_path(&temp),
            temp_dir: temp.path().to_owned(),
            max_request_bytes,
            upload_retries: 0,
            upload_retry_backoff_ms: 1,
            max_error_body_bytes,
            ..Config::default()
        };
        let files_client = FilesClient::new(&config, SecretString::from("sk-test")).unwrap();
        let cache = Cache::open(&config.cache_path).await.unwrap();
        let deps = ProxyDependencies {
            config: Arc::new(config),
            cache: Arc::new(cache),
            files: files_client,
            credential_scope: "test-credential-digest".into(),
        };
        Self {
            temp,
            deps,
            files,
            model: model_state,
            _files_server: files_server,
            _model_server: model_server,
        }
    }
}

fn one_image_request(image: &str) -> Value {
    json!({
        "model": "deepseek-reasoner",
        "input": [{
            "type": "message",
            "role": "user",
            "content": [
                {"type": "input_text", "text": "describe"},
                {"type": "input_image", "image_url": format!("data:image/png;base64,{image}")}
            ]
        }],
        "unknown_top_level": {"keep": [1, 2, 3]}
    })
}

async fn spool_json(value: &Value, harness: &Harness) -> SpooledBody {
    let body = serde_json::to_vec(value).unwrap();
    spool_body(Body::from(body), harness.temp.path(), 4096)
        .await
        .unwrap()
}

fn request_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers
}

fn upstream_url(harness: &Harness) -> url::Url {
    harness
        .deps
        .config
        .upstream_base
        .join("v1/responses")
        .unwrap()
}

async fn send(
    harness: &Harness,
    prepared: &PreparedRequest,
    headers: &HeaderMap,
) -> reqwest::Response {
    send_prepared(
        &reqwest::Client::new(),
        reqwest::Method::POST,
        upstream_url(harness),
        headers.clone(),
        prepared,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn first_turn_uploads_and_rewrites() {
    let harness = Harness::new(0, 4096).await;
    let prepared = prepare_request(
        spool_json(&one_image_request("AA=="), &harness).await,
        Some("application/json"),
        &harness.deps,
    )
    .await
    .unwrap();

    assert!(prepared.rewritten);
    assert_eq!(prepared.bindings.len(), 1);
    assert_eq!(harness.files.calls.load(Ordering::SeqCst), 1);
    let disk = std::fs::read_to_string(prepared.body.path()).unwrap();
    assert!(!disk.contains("data:image"));
    let response = send(&harness, &prepared, &request_headers()).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.text().await.unwrap(), SSE);

    let bodies = harness.model.bodies.lock().await;
    let body_text = bodies[0].to_string();
    assert!(!body_text.contains("data:image"));
    assert!(body_text.contains("file-api-1"));
    assert_eq!(bodies[0]["unknown_top_level"], json!({"keep": [1, 2, 3]}));
}

#[tokio::test]
async fn second_turn_reuses_file_id() {
    let harness = Harness::new(0, 4096).await;
    let first = prepare_request(
        spool_json(&one_image_request("AA=="), &harness).await,
        Some("application/json"),
        &harness.deps,
    )
    .await
    .unwrap();
    let _ = send(&harness, &first, &request_headers()).await;
    let second = prepare_request(
        spool_json(&one_image_request("AA=="), &harness).await,
        Some("application/json"),
        &harness.deps,
    )
    .await
    .unwrap();
    let _ = send(&harness, &second, &request_headers()).await;

    assert_eq!(harness.files.calls.load(Ordering::SeqCst), 1);
    let bodies = harness.model.bodies.lock().await;
    assert_eq!(bodies.len(), 2);
    assert!(
        bodies
            .iter()
            .all(|body| body.to_string().contains("file-api-1"))
    );
    assert!(
        bodies
            .iter()
            .all(|body| !body.to_string().contains("data:image"))
    );
}

#[tokio::test]
async fn upload_failure_falls_back_to_original_inline_request() {
    let harness = Harness::new(1, 4096).await;
    let prepared = prepare_request(
        spool_json(&one_image_request("AA=="), &harness).await,
        Some("application/json"),
        &harness.deps,
    )
    .await
    .unwrap();
    assert!(!prepared.rewritten);
    assert!(prepared.bindings.is_empty());
    let response = send(&harness, &prepared, &request_headers()).await;
    assert_eq!(response.status(), StatusCode::OK);

    let bodies = harness.model.bodies.lock().await;
    let body_text = bodies[0].to_string();
    assert!(body_text.contains("data:image/png;base64,AA=="));
    assert!(!body_text.contains("file-api-"));
    assert_eq!(harness.files.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn mixed_success_and_failure_never_sends_mixed_representation() {
    let harness = Harness::new(2, 4096).await;
    let value = json!({
        "model": "deepseek-reasoner",
        "input": [{
            "type": "message",
            "role": "user",
            "content": [
                {"type": "input_image", "image_url": "data:image/png;base64,AA=="},
                {"type": "input_image", "image_url": "data:image/png;base64,AQ=="}
            ]
        }]
    });
    let prepared = prepare_request(
        spool_json(&value, &harness).await,
        Some("application/json"),
        &harness.deps,
    )
    .await
    .unwrap();
    assert!(!prepared.rewritten);
    assert!(prepared.bindings.is_empty());
    let _ = send(&harness, &prepared, &request_headers()).await;

    let bodies = harness.model.bodies.lock().await;
    let body_text = bodies[0].to_string();
    assert_eq!(body_text.matches("data:image/png;base64,").count(), 2);
    assert!(!body_text.contains("file-api-"));
    assert_eq!(harness.files.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn oversized_fallback_is_rejected_before_upstream() {
    let harness = Harness::new(0, 64).await;
    let original = spool_body(Body::from(vec![b'x'; 128]), harness.temp.path(), 4096)
        .await
        .unwrap();
    let result = prepare_request(original, Some("application/json"), &harness.deps).await;

    assert!(matches!(result, Err(ProxyError::RequestTooLarge)));
    assert_eq!(harness.model.hits.load(Ordering::SeqCst), 0);
    assert_eq!(harness.files.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn stale_file_id_invalidates_cache_and_retries_once() {
    let harness = Harness::with_replies(
        0,
        4096,
        [MockReply {
            status: StatusCode::BAD_REQUEST,
            body: r#"{"error":{"message":"file_id expired"}}"#,
        }],
    )
    .await;
    let mut prepared = prepare_request(
        spool_json(&one_image_request("AA=="), &harness).await,
        Some("application/json"),
        &harness.deps,
    )
    .await
    .unwrap();
    let headers = request_headers();
    let first = send(&harness, &prepared, &headers).await;
    assert_eq!(first.status(), StatusCode::BAD_REQUEST);

    let response = handle_stale_file_id(
        &reqwest::Client::new(),
        reqwest::Method::POST,
        upstream_url(&harness),
        headers,
        &harness.deps,
        &mut prepared,
        first,
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap(),
        SSE
    );

    assert_eq!(harness.files.calls.load(Ordering::SeqCst), 2);
    assert_eq!(harness.model.hits.load(Ordering::SeqCst), 2);
    let bodies = harness.model.bodies.lock().await;
    let retried = bodies[1].to_string();
    assert!(retried.contains("file-api-2"));
    assert!(!retried.contains("file-api-1"));
    assert!(!retried.contains("data:image"));
}

#[tokio::test]
async fn non_stale_400_is_returned_without_retry() {
    const BAD_REQUEST: &str = r#"{"error":{"message":"bad request"}}"#;
    let harness = Harness::with_replies(
        0,
        4096,
        [MockReply {
            status: StatusCode::BAD_REQUEST,
            body: BAD_REQUEST,
        }],
    )
    .await;
    let mut prepared = prepare_request(
        spool_json(&one_image_request("AA=="), &harness).await,
        Some("application/json"),
        &harness.deps,
    )
    .await
    .unwrap();
    let headers = request_headers();
    let first = send(&harness, &prepared, &headers).await;
    let response = handle_stale_file_id(
        &reqwest::Client::new(),
        reqwest::Method::POST,
        upstream_url(&harness),
        headers,
        &harness.deps,
        &mut prepared,
        first,
    )
    .await
    .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap(),
        BAD_REQUEST
    );
    assert_eq!(harness.files.calls.load(Ordering::SeqCst), 1);
    assert_eq!(harness.model.hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn oversized_error_body_is_forwarded_without_truncation() {
    const OVERSIZED_ERROR: &str =
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let harness = Harness::with_error_body_limit(
        0,
        4096,
        16,
        [MockReply {
            status: StatusCode::BAD_REQUEST,
            body: OVERSIZED_ERROR,
        }],
    )
    .await;
    let mut prepared = prepare_request(
        spool_json(&one_image_request("AA=="), &harness).await,
        Some("application/json"),
        &harness.deps,
    )
    .await
    .unwrap();
    let headers = request_headers();
    let first = send(&harness, &prepared, &headers).await;
    let response = handle_stale_file_id(
        &reqwest::Client::new(),
        reqwest::Method::POST,
        upstream_url(&harness),
        headers,
        &harness.deps,
        &mut prepared,
        first,
    )
    .await
    .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap(),
        OVERSIZED_ERROR
    );
    assert_eq!(harness.files.calls.load(Ordering::SeqCst), 1);
    assert_eq!(harness.model.hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn second_failure_during_stale_retry_is_not_retried_again() {
    const RETRY_FAILURE: &str = r#"{"error":{"message":"upstream failed"}}"#;
    let harness = Harness::with_replies(
        0,
        4096,
        [
            MockReply {
                status: StatusCode::BAD_REQUEST,
                body: r#"{"error":{"message":"file_id expired"}}"#,
            },
            MockReply {
                status: StatusCode::INTERNAL_SERVER_ERROR,
                body: RETRY_FAILURE,
            },
        ],
    )
    .await;
    let mut prepared = prepare_request(
        spool_json(&one_image_request("AA=="), &harness).await,
        Some("application/json"),
        &harness.deps,
    )
    .await
    .unwrap();
    let headers = request_headers();
    let first = send(&harness, &prepared, &headers).await;
    assert_eq!(first.status(), StatusCode::BAD_REQUEST);

    let response = handle_stale_file_id(
        &reqwest::Client::new(),
        reqwest::Method::POST,
        upstream_url(&harness),
        headers,
        &harness.deps,
        &mut prepared,
        first,
    )
    .await
    .unwrap();

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap(),
        RETRY_FAILURE
    );
    assert_eq!(harness.files.calls.load(Ordering::SeqCst), 2);
    assert_eq!(harness.model.hits.load(Ordering::SeqCst), 2);
}
