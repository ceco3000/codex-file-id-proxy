mod common;

use std::{convert::Infallible, sync::Arc, time::Duration, time::Instant};

use axum::{Router, body::Body, http::StatusCode, routing::any};
use bytes::Bytes;
use codex_file_id_proxy::{config::Config, server::build_router, state::ProxyState};
use futures_util::StreamExt;
use secrecy::SecretString;
use tokio::sync::{Notify, mpsc};
use tokio_stream::wrappers::ReceiverStream;

#[tokio::test]
async fn delivers_first_sse_event_before_upstream_finishes() {
    let upstream = common::spawn(Router::new().fallback(any(|| async {
        let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(4);
        tokio::spawn(async move {
            let _ = tx.send(Ok(Bytes::from("data: first\n\n"))).await;
            tokio::time::sleep(Duration::from_millis(400)).await;
            let _ = tx.send(Ok(Bytes::from("data: second\n\n"))).await;
        });
        (
            StatusCode::OK,
            [("content-type", "text/event-stream")],
            Body::from_stream(ReceiverStream::new(rx)),
        )
    })))
    .await;

    let temp = tempfile::tempdir().unwrap();
    let proxy = common::spawn(build_router(
        ProxyState::new(
            Config {
                upstream_base: upstream.url.clone(),
                cache_path: common::cache_path(&temp),
                temp_dir: temp.path().to_owned(),
                ..Config::default()
            },
            SecretString::from("sk-test"),
        )
        .await
        .unwrap(),
    ))
    .await;

    let started = Instant::now();
    let response = reqwest::Client::new()
        .get(proxy.url.join("v1/responses").unwrap())
        .send()
        .await
        .unwrap();
    let mut stream = response.bytes_stream();
    let first = stream.next().await.unwrap().unwrap();
    assert!(started.elapsed() < Duration::from_millis(300));
    assert_eq!(&first[..], b"data: first\n\n");

    let second = stream.next().await.unwrap().unwrap();
    assert_eq!(&second[..], b"data: second\n\n");
}

#[tokio::test]
async fn client_disconnect_drops_upstream_stream() {
    let closed = Arc::new(Notify::new());
    let closed_by_upstream = closed.clone();
    let upstream = common::spawn(Router::new().fallback(any(move || {
        let closed = closed_by_upstream.clone();
        async move {
            let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(1);
            tx.send(Ok(Bytes::from("data: first\n\n"))).await.unwrap();
            tokio::spawn(async move {
                tx.closed().await;
                closed.notify_one();
            });
            (
                StatusCode::OK,
                [("content-type", "text/event-stream")],
                Body::from_stream(ReceiverStream::new(rx)),
            )
        }
    })))
    .await;

    let temp = tempfile::tempdir().unwrap();
    let proxy = common::spawn(build_router(
        ProxyState::new(
            Config {
                upstream_base: upstream.url.clone(),
                cache_path: common::cache_path(&temp),
                temp_dir: temp.path().to_owned(),
                ..Config::default()
            },
            SecretString::from("sk-test"),
        )
        .await
        .unwrap(),
    ))
    .await;

    let response = reqwest::Client::new()
        .get(proxy.url.join("v1/responses").unwrap())
        .send()
        .await
        .unwrap();
    let mut stream = response.bytes_stream();
    let first = stream.next().await.unwrap().unwrap();
    assert_eq!(&first[..], b"data: first\n\n");
    drop(stream);

    tokio::time::timeout(Duration::from_secs(1), closed.notified())
        .await
        .expect("客户端断开后，上游响应流应被释放");
}
