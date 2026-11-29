use std::{collections::BTreeMap, env, net::SocketAddr, path::PathBuf, time::Duration};

use thiserror::Error;
use url::Url;

const ENV_PREFIX: &str = "CODEX_FILE_ID_PROXY_";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub listen: SocketAddr,
    pub upstream_base: Url,
    pub files_api_url: Url,
    pub api_key_env: String,
    pub max_request_bytes: usize,
    pub max_image_bytes: usize,
    pub max_images: usize,
    pub max_total_image_bytes: usize,
    pub upload_concurrency: usize,
    pub upload_timeout_secs: u64,
    pub upload_retries: usize,
    pub upload_retry_backoff_ms: u64,
    pub cache_path: PathBuf,
    pub temp_dir: PathBuf,
    pub cache_refresh_margin_secs: i64,
    pub file_ttl_secs: i64,
    pub cache_sweep_interval_secs: u64,
    pub cache_retention_grace_secs: i64,
    pub cache_max_entries: usize,
    pub temp_orphan_max_age_secs: u64,
    pub connect_timeout_secs: u64,
    pub model_timeout_secs: u64,
    pub image_decode_timeout_secs: u64,
    pub max_error_body_bytes: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:8787".parse().expect("static address"),
            upstream_base: Url::parse("https://api.deepseek.com").expect("static URL"),
            files_api_url: Url::parse("https://api.deepseek.com/files").expect("static URL"),
            api_key_env: "DEEPSEEK_API_KEY".into(),
            max_request_bytes: 48 * 1024 * 1024,
            max_image_bytes: 32 * 1024 * 1024,
            max_images: 32,
            max_total_image_bytes: 32 * 1024 * 1024,
            upload_concurrency: 2,
            upload_timeout_secs: 60,
            upload_retries: 1,
            upload_retry_backoff_ms: 250,
            cache_path: default_cache_path(),
            temp_dir: env::temp_dir(),
            cache_refresh_margin_secs: 300,
            file_ttl_secs: 86_400,
            cache_sweep_interval_secs: 3_600,
            cache_retention_grace_secs: 3_600,
            cache_max_entries: 10_000,
            temp_orphan_max_age_secs: 86_400,
            connect_timeout_secs: 10,
            model_timeout_secs: 1_800,
            image_decode_timeout_secs: 30,
            max_error_body_bytes: 1024 * 1024,
        }
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("监听地址必须是回环地址，实际为 {0}")]
    NonLoopbackListener(SocketAddr),
    #[error("配置项 {0} 必须大于 0")]
    ZeroValue(&'static str),
    #[error("配置项 {0} 不是合法整数")]
    InvalidInteger(&'static str),
    #[error("监听地址不是合法 SocketAddr：{0}")]
    InvalidListenAddress(String),
    #[error("配置项 {0} 不是合法 URL")]
    InvalidUrl(&'static str),
    #[error("配置项 {0} 不得为空")]
    EmptyValue(&'static str),
    #[error("配置项 {0} 不得包含查询参数或片段")]
    UrlWithQuery(&'static str),
    #[error("配置项 {0} 只允许 http 或 https")]
    InvalidScheme(&'static str),
    #[error("配置项 {0} 不得包含用户名或密码")]
    UrlWithCredentials(&'static str),
    #[error("上游基础 URL 不得包含查询参数或片段")]
    InvalidUpstreamBase,
    #[error("单图字节预算不得超过单请求图片总字节预算")]
    InvalidImageBudget,
    #[error("文件有效期必须落在 3600..=2592000 秒")]
    InvalidFileTtl,
    #[error("刷新余量必须大于等于 0 且小于文件有效期")]
    InvalidRefreshMargin,
    #[error("缓存保留宽限期必须大于等于 0 且小于文件有效期")]
    InvalidRetentionGrace,
    #[error("缓存清扫周期必须落在 60..=86400 秒")]
    InvalidSweepInterval,
    #[error("临时文件安全时限必须落在 60..=2592000 秒")]
    InvalidTempOrphanAge,
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_iter(env::vars())
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_iter<I>(vars: I) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let vars = vars.into_iter().collect::<BTreeMap<_, _>>();
        let mut config = Self::default();

        config.listen = parse_env(&vars, "LISTEN", config.listen.to_string())?
            .parse()
            .map_err(|error: std::net::AddrParseError| {
                ConfigError::InvalidListenAddress(error.to_string())
            })?;
        config.upstream_base = parse_env(&vars, "UPSTREAM_BASE", config.upstream_base.to_string())?
            .parse()
            .map_err(|_| ConfigError::InvalidUrl("UPSTREAM_BASE"))?;
        config.files_api_url = parse_env(&vars, "FILES_API_URL", config.files_api_url.to_string())?
            .parse()
            .map_err(|_| ConfigError::InvalidUrl("FILES_API_URL"))?;
        config.api_key_env = parse_env(&vars, "API_KEY_ENV", config.api_key_env)?;
        config.max_request_bytes =
            parse_usize(&vars, "MAX_REQUEST_BYTES", config.max_request_bytes)?;
        config.max_image_bytes = parse_usize(&vars, "MAX_IMAGE_BYTES", config.max_image_bytes)?;
        config.max_images = parse_usize(&vars, "MAX_IMAGES", config.max_images)?;
        config.max_total_image_bytes =
            parse_usize(&vars, "MAX_TOTAL_IMAGE_BYTES", config.max_total_image_bytes)?;
        config.upload_concurrency =
            parse_usize(&vars, "UPLOAD_CONCURRENCY", config.upload_concurrency)?;
        config.upload_timeout_secs =
            parse_u64(&vars, "UPLOAD_TIMEOUT_SECS", config.upload_timeout_secs)?;
        config.upload_retries = parse_usize(&vars, "UPLOAD_RETRIES", config.upload_retries)?;
        config.upload_retry_backoff_ms = parse_u64(
            &vars,
            "UPLOAD_RETRY_BACKOFF_MS",
            config.upload_retry_backoff_ms,
        )?;
        config.cache_path = PathBuf::from(parse_env(
            &vars,
            "CACHE_PATH",
            config.cache_path.display().to_string(),
        )?);
        config.temp_dir = PathBuf::from(parse_env(
            &vars,
            "TEMP_DIR",
            config.temp_dir.display().to_string(),
        )?);
        config.cache_refresh_margin_secs = parse_i64(
            &vars,
            "CACHE_REFRESH_MARGIN_SECS",
            config.cache_refresh_margin_secs,
        )?;
        config.file_ttl_secs = parse_i64(&vars, "FILE_TTL_SECS", config.file_ttl_secs)?;
        config.cache_sweep_interval_secs = parse_u64(
            &vars,
            "CACHE_SWEEP_INTERVAL_SECS",
            config.cache_sweep_interval_secs,
        )?;
        config.cache_retention_grace_secs = parse_i64(
            &vars,
            "CACHE_RETENTION_GRACE_SECS",
            config.cache_retention_grace_secs,
        )?;
        config.cache_max_entries =
            parse_usize(&vars, "CACHE_MAX_ENTRIES", config.cache_max_entries)?;
        config.temp_orphan_max_age_secs = parse_u64(
            &vars,
            "TEMP_ORPHAN_MAX_AGE_SECS",
            config.temp_orphan_max_age_secs,
        )?;
        config.connect_timeout_secs =
            parse_u64(&vars, "CONNECT_TIMEOUT_SECS", config.connect_timeout_secs)?;
        config.model_timeout_secs =
            parse_u64(&vars, "MODEL_TIMEOUT_SECS", config.model_timeout_secs)?;
        config.image_decode_timeout_secs = parse_u64(
            &vars,
            "IMAGE_DECODE_TIMEOUT_SECS",
            config.image_decode_timeout_secs,
        )?;
        config.max_error_body_bytes =
            parse_usize(&vars, "MAX_ERROR_BODY_BYTES", config.max_error_body_bytes)?;

        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if !self.listen.ip().is_loopback() {
            return Err(ConfigError::NonLoopbackListener(self.listen));
        }

        for (name, value) in [
            ("MAX_REQUEST_BYTES", self.max_request_bytes),
            ("MAX_IMAGE_BYTES", self.max_image_bytes),
            ("MAX_IMAGES", self.max_images),
            ("MAX_TOTAL_IMAGE_BYTES", self.max_total_image_bytes),
            ("UPLOAD_CONCURRENCY", self.upload_concurrency),
            ("UPLOAD_TIMEOUT_SECS", self.upload_timeout_secs as usize),
            ("CACHE_MAX_ENTRIES", self.cache_max_entries),
            ("CONNECT_TIMEOUT_SECS", self.connect_timeout_secs as usize),
            ("MODEL_TIMEOUT_SECS", self.model_timeout_secs as usize),
            (
                "IMAGE_DECODE_TIMEOUT_SECS",
                self.image_decode_timeout_secs as usize,
            ),
            ("MAX_ERROR_BODY_BYTES", self.max_error_body_bytes),
        ] {
            if value == 0 {
                return Err(ConfigError::ZeroValue(name));
            }
        }
        if self.max_image_bytes > self.max_total_image_bytes {
            return Err(ConfigError::InvalidImageBudget);
        }
        if self.api_key_env.is_empty() {
            return Err(ConfigError::EmptyValue("API_KEY_ENV"));
        }
        validate_http_url("UPSTREAM_BASE", &self.upstream_base)?;
        if self.upstream_base.query().is_some() || self.upstream_base.fragment().is_some() {
            return Err(ConfigError::InvalidUpstreamBase);
        }
        validate_http_url("FILES_API_URL", &self.files_api_url)?;
        if self.files_api_url.query().is_some() || self.files_api_url.fragment().is_some() {
            return Err(ConfigError::UrlWithQuery("FILES_API_URL"));
        }
        if !(3_600..=2_592_000).contains(&self.file_ttl_secs) {
            return Err(ConfigError::InvalidFileTtl);
        }
        if self.cache_refresh_margin_secs < 0
            || self.cache_refresh_margin_secs >= self.file_ttl_secs
        {
            return Err(ConfigError::InvalidRefreshMargin);
        }
        if self.cache_retention_grace_secs < 0
            || self.cache_retention_grace_secs >= self.file_ttl_secs
        {
            return Err(ConfigError::InvalidRetentionGrace);
        }
        if !(60..=86_400).contains(&self.cache_sweep_interval_secs) {
            return Err(ConfigError::InvalidSweepInterval);
        }
        if !(60..=2_592_000).contains(&self.temp_orphan_max_age_secs) {
            return Err(ConfigError::InvalidTempOrphanAge);
        }
        Ok(())
    }

    pub fn redacted_summary(&self) -> String {
        format!(
            "listen={} upstream={} files_api={} api_key_env={} max_request={} max_image={} max_images={} upload_concurrency={} cache={} sweep_interval={} grace={} max_entries={} temp_max_age={}",
            self.listen,
            self.upstream_base,
            self.files_api_url,
            self.api_key_env,
            self.max_request_bytes,
            self.max_image_bytes,
            self.max_images,
            self.upload_concurrency,
            self.cache_path.display(),
            self.cache_sweep_interval_secs,
            self.cache_retention_grace_secs,
            self.cache_max_entries,
            self.temp_orphan_max_age_secs,
        )
    }

    pub fn connect_timeout(&self) -> Duration {
        Duration::from_secs(self.connect_timeout_secs)
    }

    pub fn upload_timeout(&self) -> Duration {
        Duration::from_secs(self.upload_timeout_secs)
    }

    pub fn model_timeout(&self) -> Duration {
        Duration::from_secs(self.model_timeout_secs)
    }

    pub fn image_decode_timeout(&self) -> Duration {
        Duration::from_secs(self.image_decode_timeout_secs)
    }
}

fn validate_http_url(name: &'static str, url: &Url) -> Result<(), ConfigError> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ConfigError::InvalidScheme(name));
    }
    if url.cannot_be_a_base() || url.host_str().is_none() {
        return Err(ConfigError::InvalidUrl(name));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ConfigError::UrlWithCredentials(name));
    }
    Ok(())
}

fn env_value<'a>(
    vars: &'a BTreeMap<String, String>,
    name: &'static str,
) -> Result<Option<&'a str>, ConfigError> {
    let prefixed = format!("{ENV_PREFIX}{name}");
    let value = vars
        .get(name)
        .or_else(|| vars.get(&prefixed))
        .map(String::as_str);

    match value {
        Some("") => Err(ConfigError::EmptyValue(name)),
        value => Ok(value),
    }
}

fn parse_env(
    vars: &BTreeMap<String, String>,
    name: &'static str,
    default: String,
) -> Result<String, ConfigError> {
    Ok(env_value(vars, name)?.map_or(default, str::to_owned))
}

fn parse_usize(
    vars: &BTreeMap<String, String>,
    name: &'static str,
    default: usize,
) -> Result<usize, ConfigError> {
    env_value(vars, name)?
        .map(|value| value.parse().map_err(|_| ConfigError::InvalidInteger(name)))
        .transpose()
        .map(|value| value.unwrap_or(default))
}

fn parse_u64(
    vars: &BTreeMap<String, String>,
    name: &'static str,
    default: u64,
) -> Result<u64, ConfigError> {
    env_value(vars, name)?
        .map(|value| value.parse().map_err(|_| ConfigError::InvalidInteger(name)))
        .transpose()
        .map(|value| value.unwrap_or(default))
}

fn parse_i64(
    vars: &BTreeMap<String, String>,
    name: &'static str,
    default: i64,
) -> Result<i64, ConfigError> {
    env_value(vars, name)?
        .map(|value| value.parse().map_err(|_| ConfigError::InvalidInteger(name)))
        .transpose()
        .map(|value| value.unwrap_or(default))
}

fn default_cache_path() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".cache/codex-file-id-proxy/cache.sqlite")
}
