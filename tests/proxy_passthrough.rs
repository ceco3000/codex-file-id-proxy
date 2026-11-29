mod common;

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::StatusCode,
    response::Response,
    routing::any,
};
use codex_file_id_proxy::{config::Config, server::build_router, state::ProxyState};
use secrecy::SecretString;

#[derive(Clone)]
struct UpstreamState {
    hits: Arc<AtomicUsize>,
}

async fn echo(State(state): State<UpstreamState>, request: Request) -> Response {
    state.hits.fetch_add(1, Ordering::SeqCst);
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
    Response::builder()
        .status(StatusCode::CREATED)
        .header("x-echo-path", parts.uri.path_and_query().unwrap().as_str())
        .header("x-upstream", "yes")
        .body(Body::from(bytes))
        .unwrap()
}

#[tokio::test]
async fn forwards_method_path_query_headers_and_body() {
    let hits = Arc::new(AtomicUsize::new(0));
    let upstream = common::spawn(
        Router::new()
            .fallback(any(echo))
            .with_state(UpstreamState { hits: hits.clone() }),
    )
    .await;
    let temp = tempfile::tempdir().unwrap();
    let config = Config {
        upstream_base: upstream.url.clone(),
        cache_path: common::cache_path(&temp),
        temp_dir: temp.path().to_owned(),
        ..Config::default()
    };
    let app = build_router(
        ProxyState::new(config, SecretString::from("sk-test"))
            .await
            .unwrap(),
    );
    let proxy = common::spawn(app).await;

    let response = reqwest::Client::new()
        .post(proxy.url.join("v1/responses?trace=abc").unwrap())
        .header("x-client", "codex")
        .body("plain text")
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(response.headers()["x-echo-path"], "/v1/responses?trace=abc");
    assert_eq!(response.headers()["x-upstream"], "yes");
    assert_eq!(response.text().await.unwrap(), "plain text");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn maps_unreachable_upstream_to_502() {
    let temp = tempfile::tempdir().unwrap();
    let config = Config {
        upstream_base: url::Url::parse("http://127.0.0.1:9").unwrap(),
        connect_timeout_secs: 1,
        cache_path: common::cache_path(&temp),
        temp_dir: temp.path().to_owned(),
        ..Config::default()
    };
    let proxy = common::spawn(build_router(
        ProxyState::new(config, SecretString::from("sk-test"))
            .await
            .unwrap(),
    ))
    .await;

    let response = reqwest::Client::new()
        .post(proxy.url.join("v1/responses").unwrap())
        .body("{}")
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let body = response.text().await.unwrap();
    assert!(body.contains("upstream_unavailable"));
}

#[tokio::test]
async fn does_not_follow_redirects_or_forward_credentials() {
    let target_hits = Arc::new(AtomicUsize::new(0));
    let target_hits_for_route = target_hits.clone();
    let target = common::spawn(Router::new().fallback(any(move || {
        let hits = target_hits_for_route.clone();
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            "secret-target"
        }
    })))
    .await;
    let location = format!("{}/steal", target.url.as_str().trim_end_matches('/'));

    let redirect_target = location.clone();
    let upstream = common::spawn(Router::new().fallback(any(move || {
        let location = redirect_target.clone();
        async move { (StatusCode::FOUND, [("location", location)]) }
    })))
    .await;

    let temp = tempfile::tempdir().unwrap();
    let config = Config {
        upstream_base: upstream.url.clone(),
        cache_path: common::cache_path(&temp),
        temp_dir: temp.path().to_owned(),
        ..Config::default()
    };
    let proxy = common::spawn(build_router(
        ProxyState::new(config, SecretString::from("sk-test"))
            .await
            .unwrap(),
    ))
    .await;
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(proxy.url.join("v1/models").unwrap())
        .header("authorization", "Bearer should-not-leak")
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(target_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn delayed_upstream_returns_504() {
    let upstream = common::spawn(Router::new().fallback(any(|| async {
        tokio::time::sleep(Duration::from_millis(1_200)).await;
        "late response"
    })))
    .await;
    let temp = tempfile::tempdir().unwrap();
    let config = Config {
        upstream_base: upstream.url.clone(),
        connect_timeout_secs: 1,
        model_timeout_secs: 1,
        cache_path: common::cache_path(&temp),
        temp_dir: temp.path().to_owned(),
        ..Config::default()
    };
    let proxy = common::spawn(build_router(
        ProxyState::new(config, SecretString::from("sk-test"))
            .await
            .unwrap(),
    ))
    .await;

    let response = reqwest::Client::new()
        .post(proxy.url.join("v1/responses").unwrap())
        .body("{}")
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
    assert!(response.text().await.unwrap().contains("upstream_timeout"));
}
