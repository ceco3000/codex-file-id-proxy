use std::sync::Arc;

use reqwest::redirect::Policy;
use secrecy::SecretString;

use crate::{
    cache::Cache,
    config::Config,
    error::ProxyError,
    files_api::{FilesClient, api_key_digest},
};

pub struct ProxyDependencies {
    pub config: Arc<Config>,
    pub cache: Arc<Cache>,
    pub files: FilesClient,
    pub credential_scope: String,
}

pub struct ProxyState {
    pub deps: Arc<ProxyDependencies>,
    pub http: reqwest::Client,
}

impl ProxyState {
    pub async fn new(config: Config, api_key: SecretString) -> Result<Arc<Self>, ProxyError> {
        tokio::fs::create_dir_all(&config.temp_dir).await?;

        let credential_scope = api_key_digest(&api_key);
        let files = FilesClient::new(&config, api_key)?;
        let cache = Cache::open(&config.cache_path).await?;
        let config = Arc::new(config);
        let deps = Arc::new(ProxyDependencies {
            config: config.clone(),
            cache: Arc::new(cache),
            files,
            credential_scope,
        });
        let http = reqwest::Client::builder()
            .connect_timeout(deps.config.connect_timeout())
            .timeout(deps.config.model_timeout())
            .redirect(Policy::none())
            .build()
            .map_err(|_| ProxyError::UpstreamUnavailable)?;

        Ok(Arc::new(Self { deps, http }))
    }

    pub fn config(&self) -> &Config {
        &self.deps.config
    }
}
