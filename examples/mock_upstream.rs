use std::{
    io::Write as _,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
    routing::post,
};
use tokio::net::TcpListener;

#[derive(Default)]
struct MockState {
    uploads: AtomicUsize,
}

async fn files(State(state): State<Arc<MockState>>, _headers: HeaderMap, body: Bytes) -> Response {
    if body.is_empty() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let call = state.uploads.fetch_add(1, Ordering::SeqCst) + 1;
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "application/json")],
        format!(
            r#"{{"id":"file-api-load-{call}","object":"file","bytes":4194304,"created_at":1,"filename":"image.png","purpose":"user_data","expires_at":null}}"#
        ),
    )
        .into_response()
}

async fn model(_headers: HeaderMap, body: Bytes) -> Response {
    let text = String::from_utf8_lossy(&body);
    let base64 = text.matches("data:image/").count();
    let file_ids = text.matches("\"file_id\"").count();
    (
        StatusCode::OK,
        [(CONTENT_TYPE, "application/json")],
        format!(r#"{{"ok":true,"base64":{base64},"file_ids":{file_ids}}}"#),
    )
        .into_response()
}

#[tokio::main]
async fn main() {
    let files_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let model_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    println!("files=http://{}", files_listener.local_addr().unwrap());
    println!("model=http://{}", model_listener.local_addr().unwrap());
    std::io::stdout().flush().unwrap();

    let files_app = Router::new()
        .route("/files", post(files))
        .layer(DefaultBodyLimit::disable())
        .with_state(Arc::new(MockState::default()));
    let model_app = Router::new()
        .route("/v1/responses", post(model))
        .layer(DefaultBodyLimit::disable());
    let files_task = tokio::spawn(async move {
        axum::serve(files_listener, files_app).await.unwrap();
    });
    let model_task = tokio::spawn(async move {
        axum::serve(model_listener, model_app).await.unwrap();
    });
    tokio::try_join!(files_task, model_task).unwrap();
}
