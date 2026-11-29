use std::{env, sync::Arc};

use axum::{Router, routing::any};
use secrecy::SecretString;
use tokio::sync::watch;

use crate::{
    config::Config,
    error::ProxyError,
    proxy::proxy_request,
    retention::{Retention, RetentionConfig},
    state::ProxyState,
};

pub fn build_router(state: Arc<ProxyState>) -> Router {
    Router::new().fallback(any(proxy_request)).with_state(state)
}

pub async fn serve(config: Config) -> Result<(), ProxyError> {
    let api_key = env::var(&config.api_key_env)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(SecretString::from)
        .ok_or(ProxyError::MissingApiKey)?;
    let state = ProxyState::new(config, api_key).await?;
    let retention = Arc::new(Retention::new(
        Arc::clone(&state.deps.cache),
        RetentionConfig::from_config(state.config()),
    ));
    let startup = retention.sweep_once().await;
    tracing::info!(
        expired_removed = startup.cache.expired_removed,
        capacity_removed = startup.cache.capacity_removed,
        temp_removed = startup.temp_removed,
        temp_failed = startup.temp_failed,
        cache_failed = startup.cache_failed,
        "startup retention sweep completed"
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let retention_task = tokio::spawn(Arc::clone(&retention).run(shutdown_rx));

    let result = async {
        let listener = tokio::net::TcpListener::bind(state.config().listen).await?;
        axum::serve(listener, build_router(state))
            .with_graceful_shutdown(shutdown_signal())
            .await
            .map_err(ProxyError::Io)
    }
    .await;

    let _ = shutdown_tx.send(true);
    let _ = retention_task.await;
    result
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let Ok(mut terminate) = signal(SignalKind::terminate()) else {
            let _ = tokio::signal::ctrl_c().await;
            return;
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }

    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
