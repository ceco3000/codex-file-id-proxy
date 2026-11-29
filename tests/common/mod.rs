#![allow(dead_code)]

use std::{net::SocketAddr, path::PathBuf};

use axum::Router;
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};
use url::Url;

pub struct TestServer {
    pub url: Url,
    shutdown: Option<oneshot::Sender<()>>,
    handle: JoinHandle<()>,
}

pub fn owner_only_dir(temp: &tempfile::TempDir) -> PathBuf {
    let dir = temp.path().join("cache-state");
    std::fs::create_dir_all(&dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    dir
}

pub fn cache_path(temp: &tempfile::TempDir) -> PathBuf {
    owner_only_dir(temp).join("cache.sqlite")
}

pub async fn spawn(router: Router) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let (shutdown, rx) = oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await
            .unwrap();
    });

    TestServer {
        url: Url::parse(&format!("http://{addr}")).unwrap(),
        shutdown: Some(shutdown),
        handle,
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        self.handle.abort();
    }
}
