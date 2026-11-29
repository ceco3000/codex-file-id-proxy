mod common;

use std::{
    io::Write,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::Response,
    routing::post,
};
use codex_file_id_proxy::{
    config::Config,
    files_api::{FilesApiError, FilesClient, api_key_digest},
    image::decode::DecodedImage,
};
use secrecy::SecretString;

#[derive(Clone)]
struct MockReply {
    status: StatusCode,
    content_type: Option<String>,
    body: String,
}

impl MockReply {
    fn json(status: StatusCode, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: Some("application/json".into()),
            body: body.into(),
        }
    }

    fn text(status: StatusCode, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: Some("text/plain".into()),
            body: body.into(),
        }
    }

    fn response(&self) -> Response {
        let mut response = Response::new(Body::from(self.body.clone()));
        *response.status_mut() = self.status;
        if let Some(content_type) = &self.content_type {
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                content_type.parse().expect("valid content type"),
            );
        }
        response
    }
}

#[derive(Clone)]
struct UploadState {
    calls: Arc<AtomicUsize>,
    delay: Duration,
    reply: MockReply,
}

async fn upload(State(state): State<UploadState>, headers: HeaderMap, body: Bytes) -> Response {
    state.calls.fetch_add(1, Ordering::SeqCst);
    assert_eq!(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
        Some("Bearer sk-test")
    );
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .is_ok_and(|value| value.starts_with("multipart/form-data; boundary="))
    );

    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("name=\"file\"; filename=\"image.png\""));
    assert!(text.contains("Content-Type: image/png"));
    assert!(text.contains("name=\"purpose\""));
    assert!(text.contains("\r\n\r\nuser_data\r\n"));
    assert!(text.contains("name=\"expires_after[anchor]\""));
    assert!(text.contains("\r\n\r\ncreated_at\r\n"));
    assert!(text.contains("name=\"expires_after[seconds]\""));
    assert!(text.contains("\r\n\r\n86400\r\n"));

    tokio::time::sleep(state.delay).await;
    state.reply.response()
}

fn upload_ok(bytes: usize) -> MockReply {
    MockReply::json(
        StatusCode::OK,
        format!(
            r#"{{"id":"file-api-abc","object":"file","bytes":{bytes},"created_at":1,"filename":"image.png","purpose":"user_data","expires_at":86401}}"#
        ),
    )
}

async fn client_for(state: UploadState, concurrency: usize) -> (common::TestServer, FilesClient) {
    let server = common::spawn(
        Router::new()
            .route("/files", post(upload))
            .with_state(state),
    )
    .await;
    let config = Config {
        files_api_url: server.url.join("files").unwrap(),
        upload_concurrency: concurrency,
        upload_retry_backoff_ms: 1,
        ..Config::default()
    };
    let client = FilesClient::new(&config, SecretString::from("sk-test")).unwrap();
    (server, client)
}

fn decoded_fixture(bytes: &[u8]) -> DecodedImage {
    let mut temp = tempfile::NamedTempFile::new().unwrap();
    temp.write_all(bytes).unwrap();
    DecodedImage {
        temp,
        media_type: "image/png".into(),
        sha256: "fixture-digest".into(),
        byte_len: bytes.len() as u64,
    }
}

#[tokio::test]
async fn uploads_successfully_and_validates_byte_count() {
    let calls = Arc::new(AtomicUsize::new(0));
    let state = UploadState {
        calls: calls.clone(),
        delay: Duration::ZERO,
        reply: upload_ok(4),
    };
    let (_server, client) = client_for(state, 2).await;

    let uploaded = client.upload(&decoded_fixture(b"four")).await.unwrap();

    assert_eq!(uploaded.file_id, "file-api-abc");
    assert_eq!(uploaded.byte_len, 4);
    assert_eq!(uploaded.created_at, 1);
    assert_eq!(uploaded.expires_at, Some(86_401));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn rejects_missing_id_and_byte_mismatch() {
    for reply in [
        MockReply::json(StatusCode::OK, r#"{"object":"file","bytes":4}"#),
        MockReply::json(
            StatusCode::OK,
            r#"{"id":"file-api-abc","bytes":5,"created_at":1}"#,
        ),
    ] {
        let (_server, client) = client_for(
            UploadState {
                calls: Arc::new(AtomicUsize::new(0)),
                delay: Duration::ZERO,
                reply,
            },
            2,
        )
        .await;

        assert!(matches!(
            client.upload(&decoded_fixture(b"four")).await,
            Err(FilesApiError::InvalidResponse)
        ));
    }
}

async fn retry_then_succeed(State(calls): State<Arc<AtomicUsize>>) -> Response {
    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
        MockReply::text(StatusCode::SERVICE_UNAVAILABLE, "retry").response()
    } else {
        upload_ok(4).response()
    }
}

#[tokio::test]
async fn retries_one_transient_failure() {
    let calls = Arc::new(AtomicUsize::new(0));
    let server = common::spawn(
        Router::new()
            .route("/files", post(retry_then_succeed))
            .with_state(calls.clone()),
    )
    .await;
    let config = Config {
        files_api_url: server.url.join("files").unwrap(),
        upload_retry_backoff_ms: 1,
        ..Config::default()
    };
    let client = FilesClient::new(&config, SecretString::from("sk-test")).unwrap();

    assert!(client.upload(&decoded_fixture(b"four")).await.is_ok());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn unauthorized_is_not_retried() {
    let calls = Arc::new(AtomicUsize::new(0));
    let (_server, client) = client_for(
        UploadState {
            calls: calls.clone(),
            delay: Duration::ZERO,
            reply: MockReply::text(StatusCode::UNAUTHORIZED, "denied"),
        },
        2,
    )
    .await;

    assert!(matches!(
        client.upload(&decoded_fixture(b"four")).await,
        Err(FilesApiError::Unauthorized)
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[derive(Clone)]
struct ConcurrencyState {
    active: Arc<AtomicUsize>,
    max_active: Arc<AtomicUsize>,
    delay: Duration,
}

async fn limited_upload(State(state): State<ConcurrencyState>) -> Response {
    let active = state.active.fetch_add(1, Ordering::SeqCst) + 1;
    state.max_active.fetch_max(active, Ordering::SeqCst);
    tokio::time::sleep(state.delay).await;
    state.active.fetch_sub(1, Ordering::SeqCst);
    upload_ok(1).response()
}

#[tokio::test]
async fn concurrent_uploads_are_limited_to_configured_concurrency() {
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let server = common::spawn(
        Router::new()
            .route("/files", post(limited_upload))
            .with_state(ConcurrencyState {
                active,
                max_active: max_active.clone(),
                delay: Duration::from_millis(50),
            }),
    )
    .await;
    let config = Config {
        files_api_url: server.url.join("files").unwrap(),
        upload_concurrency: 2,
        upload_retry_backoff_ms: 1,
        ..Config::default()
    };
    let client = FilesClient::new(&config, SecretString::from("sk-test")).unwrap();

    let results = futures_util::future::join_all((0..6).map(|_| {
        let client = &client;
        async move {
            let image = decoded_fixture(b"x");
            client.upload(&image).await
        }
    }))
    .await;

    assert!(results.iter().all(Result::is_ok));
    assert_eq!(max_active.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn failure_responses_never_yield_uploaded_file() {
    let replies = [
        MockReply::json(StatusCode::OK, r#"{"object":"file","bytes":4}"#),
        MockReply::json(
            StatusCode::OK,
            r#"{"id":"file-api-abc","bytes":5,"created_at":1}"#,
        ),
        MockReply::text(StatusCode::UNAUTHORIZED, "denied"),
        MockReply::json(StatusCode::OK, "{not-json"),
    ];

    for reply in replies {
        let (_server, client) = client_for(
            UploadState {
                calls: Arc::new(AtomicUsize::new(0)),
                delay: Duration::ZERO,
                reply,
            },
            2,
        )
        .await;
        assert!(client.upload(&decoded_fixture(b"four")).await.is_err());
    }
}

#[test]
fn api_key_digest_is_lowercase_sha256() {
    let digest = api_key_digest(&SecretString::from("sk-test"));

    assert_eq!(
        digest,
        "f3abf2a6cc4f00987743db5f544ba345b4899ae31f326d8ee9c4816de153c9e0"
    );
    assert!(!digest.contains("sk-test"));
}
