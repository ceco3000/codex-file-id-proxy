# Codex File ID Proxy Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 构建一个仅监听本机的 Rust HTTP 代理，把 Codex 请求中的 base64 图片上传到 DeepSeek Files API，并在后续请求中只保留 `file_id`，同时无损透传工具调用、`reasoning_text`、未知字段和 SSE 响应。

**Architecture:** 代理把上游请求体先写入临时文件，再解析 JSON、逐个解码图片到临时文件、按内容摘要查询 SQLite 缓存或上传 Files API，最后把改写后的请求写入另一个临时文件并流式发送。任一图片失败时整请求回退到原始内联请求；响应始终逐块转发，不在内存中整体缓冲。纯数据转换使用不可变借用、迭代器和 `Result` 组合子；I/O、上传和取消使用显式 Tokio 状态机。

**Tech Stack:** Rust 1.96、edition 2024、Tokio、Axum/Hyper、Reqwest（rustls）、serde_json、base64、SHA-256、tokio-rusqlite、tempfile、Tracing、Clap。

**Spec:**
- `openspec/changes/add-codex-file-id-proxy/proposal.md`
- `openspec/changes/add-codex-file-id-proxy/design.md`
- `openspec/changes/add-codex-file-id-proxy/specs/codex-request-rewrite/spec.md`
- `openspec/changes/add-codex-file-id-proxy/specs/deepseek-file-lifecycle/spec.md`
- `openspec/changes/add-codex-file-id-proxy/tasks.md`

执行状态: 已完成并归档。

## Global Constraints

- 使用 Rust 1.96 与 edition 2024；版本固定在 `rust-toolchain.toml`。
- 仅允许绑定回环地址；默认 `127.0.0.1:8787`，非回环监听必须在启动前拒绝。
- 默认上游为 `https://api.deepseek.com`，Files API 为 `https://api.deepseek.com/files`，凭据环境变量为 `DEEPSEEK_API_KEY`。
- 默认 `MAX_REQUEST_BYTES=50331648`、`MAX_IMAGE_BYTES=33554432`、`MAX_IMAGES=32`、`MAX_TOTAL_IMAGE_BYTES=33554432`。
- 默认 `UPLOAD_CONCURRENCY=2`、`UPLOAD_TIMEOUT_SECS=60`、`UPLOAD_RETRIES=1`、`CACHE_REFRESH_MARGIN_SECS=300`、`FILE_TTL_SECS=86400`。
- 默认 `CACHE_SWEEP_INTERVAL_SECS=3600`、`CACHE_RETENTION_GRACE_SECS=3600`、`CACHE_MAX_ENTRIES=10000`、`TEMP_ORPHAN_MAX_AGE_SECS=86400`。
- 默认 `CONNECT_TIMEOUT_SECS=10`、`MODEL_TIMEOUT_SECS=1800`、`IMAGE_DECODE_TIMEOUT_SECS=30`。
- 缓存默认位于 `$HOME/.cache/codex-file-id-proxy/cache.sqlite`，目录权限 `0700`，数据库文件权限 `0600`。
- 禁止用字段白名单重新构造请求；未修改的 JSON 节点必须保持原有字段和值。
- `function_call`、`function_call_output`、`reasoning_text`、工具结果和未知扩展字段必须原样发往上游。
- 只有完整的成功路径可以写入 `file_id`；任一图片失败时使用原始请求体整请求回退，禁止混用 `file_id` 与 base64。
- 上游重定向策略固定为拒绝；代理透传上游的 3xx 响应，但绝不自动跟随。
- 日志不得包含 API Key、完整 base64、图片字节或完整请求体。
- 单一请求内图片按顺序处理；全局上传并发由信号量限制。
- 缓存清扫在启动时立即执行一次，之后按周期运行；过期记录延迟物理删除但绝不延长命中有效期，超过条目上限时按 `last_used_at` 淘汰。
- 临时目录清理只处理文件名以 `codex-file-id-proxy-` 开头、超过安全时限的普通文件；跳过符号链接、目录和其他前缀。
- 纯数据转换优先使用迭代器、借用、`Option`/`Result` 组合子；不得为了“函数式”把 I/O、取消和上传生命周期包装成难以审计的递归异步代码。
- 文档使用简体中文；代码、路径、命令、环境变量和协议名保持原文。
- 不执行 `git commit`，除非用户在当前会话中明确要求；每个任务结束只检查 `git diff --check` 和 `git status --short`。

## Preconditions

- [x] Git 仓库已初始化，当前分支为 `main`。
- [x] `.gitignore` 已排除 `target/`、`.codex/`、`.env`、缓存、临时文件和系统元数据。
- [x] OpenSpec 严格校验通过，规格已由用户批准。

## File Structure

```text
Cargo.toml
rust-toolchain.toml
README.md
SECURITY.md
src/
  main.rs                 CLI 入口、信号处理、启动服务器
  lib.rs                  可被集成测试复用的模块导出
  config.rs               环境配置、默认值和校验
  error.rs                不泄露敏感内容的错误类型与 HTTP 映射
  state.rs                共享 AppState、请求计数器
  server.rs               Axum 路由与监听
  proxy.rs                请求/响应编排、回退、失效重试
  http_io.rs              请求体落盘、头部过滤、流式响应
  protocol/
    mod.rs                Responses 协议适配器入口
    openai_responses.rs   图片识别、移除和 file_id 替换
  image/
    mod.rs                图片数据类型和预算
    decode.rs             流式 base64 解码、SHA-256、临时文件
  files_api.rs            DeepSeek Files API 上传、校验、重试和并发
  cache.rs                SQLite 元数据缓存、过期和单飞
  retention.rs            启动/周期清扫、容量淘汰和临时文件残留清理
  observability.rs        请求级安全日志字段
  cli.rs                  cache 子命令实现
tests/
  common/mod.rs           Axum 测试服务器、夹具和请求辅助
  config.rs
  proxy_passthrough.rs
  proxy_streaming.rs
  protocol_rewrite.rs
  bounded_body.rs
  files_api.rs
  cache.rs
  retention.rs
  proxy_integration.rs
  observability.rs
  end_to_end.rs
  resource_regression.rs
  fixtures/
    responses_with_image.json
    responses_thinking_tools.json
    responses_multi_image.json
examples/
  mock_upstream.rs
  loadgen.rs
scripts/
  resource-regression.sh
docs/
  protocol.md
  operations.md
  files-api.md
  cache.md
  superpowers/plans/2026-11-29-codex-file-id-proxy.md
```

## OpenSpec Coverage Matrix

| OpenSpec | Plan Tasks |
|---|---|
| 1.1 | Preconditions |
| 1.2, 1.3, 1.4, 1.5 | Task 1 |
| 1.6, 4.4, 8.4 | Task 12 |
| 2.1, 2.2, 2.5 | Task 2 |
| 2.3, 2.4 | Task 3 |
| 3.1, 3.2, 3.3, 3.4 | Task 4 |
| 3.5 | Task 10 |
| 4.1, 4.2, 4.3 | Task 5 |
| 4.5 | Task 10 |
| 5.1, 5.2, 5.3 | Task 6 |
| 5.4 | Task 10 |
| 6.1, 6.2, 6.3, 6.4, 6.5, 6.6, 6.7 | Task 7 |
| 7.1, 7.2 | Task 8 |
| 7.3, 7.4, 7.5 | Task 9 |
| 8.1, 8.2 | Task 11 |
| 8.3 | Task 13 |
| 8.5 | Task 10 |
| 8.6 | Task 14 |
| Workflow follow-up | Task 14 |

---

### Task 1: Rust 工程、配置模型与最小启动器

**Files:**
- Create: `Cargo.toml`
- Create: `rust-toolchain.toml`
- Create: `src/lib.rs`
- Create: `src/main.rs`
- Create: `src/config.rs`
- Create: `src/error.rs`
- Create: `tests/config.rs`
- Create: `README.md`

**Interfaces:**
- Consumes: 无。
- Produces: `Config`、`ConfigError`、`ProxyError`、`Config::from_env()`、`Config::from_iter()`、`Config::validate()`、`Config::redacted_summary()`。

- [x] **Step 1: 写配置失败测试**

在 `tests/config.rs` 写入完整测试：

```rust
use codex_file_id_proxy::config::{Config, ConfigError};

#[test]
fn defaults_are_loopback_and_bounded() {
    let config = Config::default();
    assert_eq!(config.listen.to_string(), "127.0.0.1:8787");
    assert_eq!(config.upstream_base.as_str(), "https://api.deepseek.com/");
    assert_eq!(config.files_api_url.as_str(), "https://api.deepseek.com/files");
    assert_eq!(config.max_request_bytes, 48 * 1024 * 1024);
    assert_eq!(config.max_image_bytes, 32 * 1024 * 1024);
    assert_eq!(config.max_images, 32);
    assert_eq!(config.upload_concurrency, 2);
    assert_eq!(config.cache_sweep_interval_secs, 3_600);
    assert_eq!(config.cache_retention_grace_secs, 3_600);
    assert_eq!(config.cache_max_entries, 10_000);
    assert_eq!(config.temp_orphan_max_age_secs, 86_400);
}

#[test]
fn rejects_non_loopback_listener() {
    let config = Config { listen: "0.0.0.0:8787".parse().unwrap(), ..Config::default() };
    assert!(matches!(config.validate(), Err(ConfigError::NonLoopbackListener(_))));
}

#[test]
fn rejects_zero_budget_and_unbounded_concurrency() {
    for config in [
        Config { max_request_bytes: 0, ..Config::default() },
        Config { max_image_bytes: 0, ..Config::default() },
        Config { max_images: 0, ..Config::default() },
        Config { upload_concurrency: 0, ..Config::default() },
        Config { cache_sweep_interval_secs: 0, ..Config::default() },
        Config { cache_max_entries: 0, ..Config::default() },
        Config { temp_orphan_max_age_secs: 0, ..Config::default() },
    ] {
        assert!(config.validate().is_err());
    }
}

#[test]
fn parses_overrides_without_exposing_api_key() {
    let config = Config::from_iter([
        ("LISTEN".into(), "127.0.0.1:9000".into()),
        ("MAX_IMAGES".into(), "7".into()),
        ("DEEPSEEK_API_KEY".into(), "sk-secret-value".into()),
    ]).unwrap();
    assert_eq!(config.listen.to_string(), "127.0.0.1:9000");
    assert_eq!(config.max_images, 7);
    assert!(!config.redacted_summary().contains("sk-secret-value"));
}
```

- [x] **Step 2: 运行测试并确认因模块不存在而失败**

Run: `cargo test --test config`

Expected: FAIL，提示找不到 `codex_file_id_proxy::config` 或 `Config`。

- [x] **Step 3: 创建工程和最小实现**

`rust-toolchain.toml`：

```toml
[toolchain]
channel = "1.96"
components = ["rustfmt", "clippy"]
profile = "minimal"
```

`Cargo.toml` 使用以下依赖和元数据：

```toml
[package]
name = "codex-file-id-proxy"
version = "0.1.0"
edition = "2024"
rust-version = "1.96"
license = "MIT"

[dependencies]
axum = "0.8"
base64 = "0.22"
bytes = "1"
clap = { version = "4", features = ["derive"] }
futures-util = "0.3"
http-body-util = "0.1"
reqwest = { version = "0.12", default-features = false, features = ["rustls-tls", "stream", "multipart", "json"] }
rusqlite = { version = "0.32", features = ["bundled"] }
secrecy = "0.10"
serde = { version = "1", features = ["derive"] }
serde_json = { version = "1", features = ["raw_value", "preserve_order"] }
sha2 = "0.10"
tempfile = "3"
thiserror = "2"
tokio = { version = "1", features = ["macros", "rt-multi-thread", "net", "signal", "fs", "io-util", "time", "sync"] }
tokio-rusqlite = "0.6"
tokio-util = { version = "0.7", features = ["io"] }
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter", "json"] }
url = "2"
uuid = { version = "1", features = ["v4"] }

[dev-dependencies]
filetime = "0.2"
http = "1"
rand = "0.9"
serial_test = "3"
tokio-stream = { version = "0.1", features = ["sync"] }
tower = { version = "0.5", features = ["util"] }
tracing-test = "0.2"
```

`src/config.rs` 的核心类型：

```rust
use std::{collections::BTreeMap, env, net::SocketAddr, path::{Path, PathBuf}, time::Duration};
use thiserror::Error;
use url::Url;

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
    #[error("配置项 {0} 不是合法 URL")]
    InvalidUrl(&'static str),
    #[error("配置项 {0} 不得包含查询参数或片段")]
    UrlWithQuery(&'static str),
    #[error("上游基础 URL 不得包含查询参数或片段")]
    InvalidUpstreamBase,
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

    pub fn from_iter<I>(vars: I) -> Result<Self, ConfigError>
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let vars = vars.into_iter().collect::<BTreeMap<_, _>>();
        let mut config = Self::default();
        config.listen = parse_env(&vars, "LISTEN", config.listen.to_string())?.parse()
            .map_err(|_| ConfigError::InvalidUrl("LISTEN"))?;
        config.upstream_base = parse_env(&vars, "UPSTREAM_BASE", config.upstream_base.to_string())?
            .parse().map_err(|_| ConfigError::InvalidUrl("UPSTREAM_BASE"))?;
        config.files_api_url = parse_env(&vars, "FILES_API_URL", config.files_api_url.to_string())?
            .parse().map_err(|_| ConfigError::InvalidUrl("FILES_API_URL"))?;
        config.api_key_env = parse_env(&vars, "API_KEY_ENV", config.api_key_env.clone())?;
        config.max_request_bytes = parse_usize(&vars, "MAX_REQUEST_BYTES", config.max_request_bytes)?;
        config.max_image_bytes = parse_usize(&vars, "MAX_IMAGE_BYTES", config.max_image_bytes)?;
        config.max_images = parse_usize(&vars, "MAX_IMAGES", config.max_images)?;
        config.max_total_image_bytes = parse_usize(&vars, "MAX_TOTAL_IMAGE_BYTES", config.max_total_image_bytes)?;
        config.upload_concurrency = parse_usize(&vars, "UPLOAD_CONCURRENCY", config.upload_concurrency)?;
        config.upload_timeout_secs = parse_u64(&vars, "UPLOAD_TIMEOUT_SECS", config.upload_timeout_secs)?;
        config.upload_retries = parse_usize(&vars, "UPLOAD_RETRIES", config.upload_retries)?;
        config.upload_retry_backoff_ms = parse_u64(&vars, "UPLOAD_RETRY_BACKOFF_MS", config.upload_retry_backoff_ms)?;
        config.cache_path = PathBuf::from(parse_env(&vars, "CACHE_PATH", config.cache_path.display().to_string())?);
        config.temp_dir = PathBuf::from(parse_env(&vars, "TEMP_DIR", config.temp_dir.display().to_string())?);
        config.cache_refresh_margin_secs = parse_i64(&vars, "CACHE_REFRESH_MARGIN_SECS", config.cache_refresh_margin_secs)?;
        config.file_ttl_secs = parse_i64(&vars, "FILE_TTL_SECS", config.file_ttl_secs)?;
        config.cache_sweep_interval_secs = parse_u64(&vars, "CACHE_SWEEP_INTERVAL_SECS", config.cache_sweep_interval_secs)?;
        config.cache_retention_grace_secs = parse_i64(&vars, "CACHE_RETENTION_GRACE_SECS", config.cache_retention_grace_secs)?;
        config.cache_max_entries = parse_usize(&vars, "CACHE_MAX_ENTRIES", config.cache_max_entries)?;
        config.temp_orphan_max_age_secs = parse_u64(&vars, "TEMP_ORPHAN_MAX_AGE_SECS", config.temp_orphan_max_age_secs)?;
        config.connect_timeout_secs = parse_u64(&vars, "CONNECT_TIMEOUT_SECS", config.connect_timeout_secs)?;
        config.model_timeout_secs = parse_u64(&vars, "MODEL_TIMEOUT_SECS", config.model_timeout_secs)?;
        config.image_decode_timeout_secs = parse_u64(&vars, "IMAGE_DECODE_TIMEOUT_SECS", config.image_decode_timeout_secs)?;
        config.max_error_body_bytes = parse_usize(&vars, "MAX_ERROR_BODY_BYTES", config.max_error_body_bytes)?;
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
            ("CACHE_MAX_ENTRIES", self.cache_max_entries),
            ("MAX_ERROR_BODY_BYTES", self.max_error_body_bytes),
        ] {
            if value == 0 { return Err(ConfigError::ZeroValue(name)); }
        }
        if self.max_image_bytes > self.max_total_image_bytes {
            return Err(ConfigError::ZeroValue("MAX_IMAGE_BYTES > MAX_TOTAL_IMAGE_BYTES"));
        }
        if self.upstream_base.query().is_some() || self.upstream_base.fragment().is_some() {
            return Err(ConfigError::InvalidUpstreamBase);
        }
        if self.files_api_url.cannot_be_a_base() || self.files_api_url.query().is_some() || self.files_api_url.fragment().is_some() {
            return Err(ConfigError::UrlWithQuery("FILES_API_URL"));
        }
        if !(3_600..=2_592_000).contains(&self.file_ttl_secs) {
            return Err(ConfigError::InvalidFileTtl);
        }
        if self.cache_refresh_margin_secs < 0 || self.cache_refresh_margin_secs >= self.file_ttl_secs {
            return Err(ConfigError::InvalidRefreshMargin);
        }
        if self.cache_retention_grace_secs < 0 || self.cache_retention_grace_secs >= self.file_ttl_secs {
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
            "listen={} upstream={} files_api={} max_request={} max_image={} max_images={} upload_concurrency={} cache={} sweep_interval={} grace={} max_entries={} temp_max_age={}",
            self.listen, self.upstream_base, self.files_api_url, self.max_request_bytes,
            self.max_image_bytes, self.max_images, self.upload_concurrency, self.cache_path.display(),
            self.cache_sweep_interval_secs, self.cache_retention_grace_secs, self.cache_max_entries,
            self.temp_orphan_max_age_secs
        )
    }

    pub fn connect_timeout(&self) -> Duration { Duration::from_secs(self.connect_timeout_secs) }
    pub fn upload_timeout(&self) -> Duration { Duration::from_secs(self.upload_timeout_secs) }
    pub fn model_timeout(&self) -> Duration { Duration::from_secs(self.model_timeout_secs) }
    pub fn image_decode_timeout(&self) -> Duration { Duration::from_secs(self.image_decode_timeout_secs) }
}

fn default_cache_path() -> PathBuf {
    env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
        .join(".cache/codex-file-id-proxy/cache.sqlite")
}
```

同一文件补上 `parse_env`、`parse_usize`、`parse_u64`、`parse_i64`，其中 `parse_env` 优先读取无前缀名称，并同时接受 `CODEX_FILE_ID_PROXY_` 前缀；空字符串视为非法配置。`redacted_summary` 只允许输出不含凭据的字段。

`src/error.rs` 定义错误而不保存请求体：

```rust
use axum::{http::StatusCode, response::{IntoResponse, Response}, Json};
use serde_json::json;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProxyError {
    #[error("请求体超过本机预算")]
    RequestTooLarge,
    #[error("图片数量或总字节数超过本机预算")]
    ImageBudgetExceeded,
    #[error("图片解析失败")]
    ImageDecodeFailed,
    #[error("上游连接失败")]
    UpstreamUnavailable,
    #[error("上游请求超时")]
    UpstreamTimeout,
    #[error("文件上传失败")]
    UploadFailed,
    #[error("缓存访问失败")]
    CacheFailed,
    #[error("未配置 API Key")]
    MissingApiKey,
    #[error("内部 I/O 失败")]
    Io(#[from] std::io::Error),
}

impl ProxyError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::RequestTooLarge => "request_too_large",
            Self::ImageBudgetExceeded => "image_budget_exceeded",
            Self::ImageDecodeFailed => "image_decode_failed",
            Self::UpstreamUnavailable => "upstream_unavailable",
            Self::UpstreamTimeout => "upstream_timeout",
            Self::UploadFailed => "upload_failed",
            Self::CacheFailed => "cache_failed",
            Self::MissingApiKey => "missing_api_key",
            Self::Io(_) => "internal_io",
        }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Self::RequestTooLarge | Self::ImageBudgetExceeded => StatusCode::PAYLOAD_TOO_LARGE,
            Self::UpstreamTimeout => StatusCode::GATEWAY_TIMEOUT,
            Self::ImageDecodeFailed => StatusCode::BAD_REQUEST,
            Self::UpstreamUnavailable | Self::UploadFailed | Self::CacheFailed | Self::Io(_) => StatusCode::BAD_GATEWAY,
            Self::MissingApiKey => StatusCode::SERVICE_UNAVAILABLE,
        }
    }
}

impl From<crate::cache::CacheError> for ProxyError {
    fn from(_: crate::cache::CacheError) -> Self { Self::CacheFailed }
}

impl IntoResponse for ProxyError {
    fn into_response(self) -> Response {
        let status = self.status();
        (status, Json(json!({"error": {"code": self.code(), "message": self.to_string()}}))).into_response()
    }
}
```

`src/lib.rs` 导出 `config` 和 `error`。`src/main.rs` 先实现可运行的配置检查入口：

```rust
use std::{error::Error, process::ExitCode};
use codex_file_id_proxy::config::Config;

fn main() -> Result<ExitCode, Box<dyn Error>> {
    let config = Config::from_env()?;
    println!("{}", config.redacted_summary());
    Ok(ExitCode::SUCCESS)
}
```

`README.md` 初始内容写明：项目用途、Rust 选型理由、函数式数据转换与显式 I/O 状态边界、默认资源预算、`DEEPSEEK_API_KEY` 前置条件和 `cargo run` 当前只执行配置校验。

- [x] **Step 4: 运行测试和工程检查**

Run: `cargo test --test config`

Expected: PASS，4 个测试通过。

Run: `cargo metadata --no-deps --format-version 1`

Expected: 成功输出包名 `codex-file-id-proxy` 和 edition `2024`。

Run: `cargo check --all-targets`

Expected: PASS。

Run: `cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings`

Expected: PASS。

- [x] **Step 5: 检查工作树但不提交**

Run: `git diff --check && git status --short`

Expected: 无空白错误；只显示本任务新增或修改的文件。

---

### Task 2: 本机 HTTP 透传、错误映射和重定向拒绝

**Files:**
- Create: `src/state.rs`
- Create: `src/server.rs`
- Create: `src/proxy.rs`
- Create: `src/http_io.rs`
- Create: `tests/common/mod.rs`
- Create: `tests/proxy_passthrough.rs`
- Modify: `src/lib.rs`
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: `Config`、`ProxyError`。
- Produces: `ProxyState::new(Config) -> impl Future<Output = Result<Arc<ProxyState>, ProxyError>>`、`build_router(Arc<ProxyState>) -> Router`、`serve(Config) -> Result<(), ProxyError>`、`filtered_headers(HeaderMap, HeaderRole) -> HeaderMap`、`join_upstream(Url, &str) -> Result<Url, ProxyError>`。

- [x] **Step 1: 写透传与错误集成测试**

在 `tests/common/mod.rs` 写入可复用的 Axum 测试服务器：

```rust
use std::net::SocketAddr;
use axum::Router;
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle};
use url::Url;

pub struct TestServer {
    pub url: Url,
    shutdown: Option<oneshot::Sender<()>>,
    handle: JoinHandle<()>,
}

pub async fn spawn(router: Router) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    let (shutdown, rx) = oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async { let _ = rx.await; })
            .await.unwrap();
    });
    TestServer { url: Url::parse(&format!("http://{addr}")).unwrap(), shutdown: Some(shutdown), handle }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() { let _ = tx.send(()); }
        self.handle.abort();
    }
}
```

在 `tests/proxy_passthrough.rs` 写测试：

```rust
mod common;

use std::{sync::{atomic::{AtomicUsize, Ordering}, Arc}, time::Duration};
use axum::{body::Body, extract::{Request, State}, http::{HeaderMap, HeaderValue, StatusCode}, response::Response, routing::any, Router};
use codex_file_id_proxy::{config::Config, server::build_router, state::ProxyState};

#[derive(Clone)]
struct UpstreamState { hits: Arc<AtomicUsize> }

async fn echo(State(state): State<UpstreamState>, req: Request) -> Response {
    state.hits.fetch_add(1, Ordering::SeqCst);
    let (parts, body) = req.into_parts();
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
    let upstream = common::spawn(Router::new().fallback(any(echo)).with_state(UpstreamState { hits: hits.clone() })).await;
    let config = Config { upstream_base: upstream.url.clone(), ..Config::default() };
    let app = build_router(ProxyState::new(config).await.unwrap());
    let proxy = common::spawn(app).await;

    let response = reqwest::Client::new()
        .post(proxy.url.join("v1/responses?trace=abc").unwrap())
        .header("x-client", "codex")
        .body("plain text")
        .send().await.unwrap();

    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(response.headers()["x-echo-path"], "/v1/responses?trace=abc");
    assert_eq!(response.headers()["x-upstream"], "yes");
    assert_eq!(response.text().await.unwrap(), "plain text");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn maps_unreachable_upstream_to_502() {
    let config = Config {
        upstream_base: url::Url::parse("http://127.0.0.1:9").unwrap(),
        connect_timeout_secs: 1,
        ..Config::default()
    };
    let proxy = common::spawn(build_router(ProxyState::new(config).await.unwrap())).await;
    let response = reqwest::Client::new().post(proxy.url.join("v1/responses").unwrap()).body("{}").send().await.unwrap();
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
        async move { hits.fetch_add(1, Ordering::SeqCst); "secret-target" }
    }))).await;
    let location = format!("{}/steal", target.url.as_str().trim_end_matches('/'));

    let redirect_target = location.clone();
    let upstream = common::spawn(Router::new().fallback(any(move || {
        let location = redirect_target.clone();
        async move { (StatusCode::FOUND, [("location", location)]) }
    }))).await;

    let config = Config { upstream_base: upstream.url, ..Config::default() };
    let proxy = common::spawn(build_router(ProxyState::new(config).await.unwrap())).await;
    let response = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap()
        .get(proxy.url.join("v1/models").unwrap())
        .header("authorization", "Bearer should-not-leak")
        .send().await.unwrap();

    assert_eq!(response.status(), StatusCode::FOUND);
    assert_eq!(target_hits.load(Ordering::SeqCst), 0);
}
```

- [x] **Step 2: 运行测试并确认失败**

Run: `cargo test --test proxy_passthrough`

Expected: FAIL，提示找不到 `server`、`state` 或 `build_router`。

- [x] **Step 3: 实现透传和错误映射**

`src/state.rs` 保存不可变配置和连接池：

```rust
use std::{sync::Arc, time::Duration};
use reqwest::redirect::Policy;
use crate::{config::Config, error::ProxyError};

pub struct ProxyState {
    pub config: Arc<Config>,
    pub http: reqwest::Client,
}

impl ProxyState {
    pub async fn new(config: Config) -> Result<Arc<Self>, ProxyError> {
        let http = reqwest::Client::builder()
            .connect_timeout(config.connect_timeout())
            .timeout(config.model_timeout())
            .redirect(Policy::none())
            .build()
            .map_err(|_| ProxyError::UpstreamUnavailable)?;
        Ok(Arc::new(Self { config: Arc::new(config), http }))
    }
}
```

`src/server.rs`：

```rust
use std::sync::Arc;
use axum::{routing::any, Router};
use crate::{config::Config, error::ProxyError, proxy::proxy_request, state::ProxyState};

pub fn build_router(state: Arc<ProxyState>) -> Router {
    Router::new().fallback(any(proxy_request)).with_state(state)
}

pub async fn serve(config: Config) -> Result<(), ProxyError> {
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    axum::serve(listener, build_router(ProxyState::new(config).await?))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(ProxyError::Io)
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
```

`src/http_io.rs` 实现 URL 拼接和头部过滤：

```rust
use axum::http::{HeaderMap, HeaderName, header};
use url::Url;
use crate::error::ProxyError;

const HOP_BY_HOP: &[&str] = &["connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "te", "trailer", "transfer-encoding", "upgrade"];

pub fn join_upstream(base: &Url, path_and_query: &str) -> Result<Url, ProxyError> {
    let joined = format!("{}{}", base.as_str().trim_end_matches('/'), if path_and_query.starts_with('/') { path_and_query.to_owned() } else { format!("/{path_and_query}") });
    Url::parse(&joined).map_err(|_| ProxyError::UpstreamUnavailable)
}

pub fn filtered_headers(headers: &HeaderMap) -> HeaderMap {
    let nominated = headers.get(header::CONNECTION).and_then(|v| v.to_str().ok())
        .into_iter().flat_map(|v| v.split(',')).map(|v| v.trim().to_ascii_lowercase()).collect::<Vec<_>>();
    headers.iter().filter(|(name, _)| {
        let name_text = name.as_str();
        name_text != "host"
            && name_text != "content-length"
            && !HOP_BY_HOP.contains(&name_text)
            && !nominated.iter().any(|n| n == name_text)
    }).fold(HeaderMap::new(), |mut out, (name, value)| {
        out.append(HeaderName::from_bytes(name.as_str().as_bytes()).expect("valid header"), value.clone());
        out
    })
}
```

`src/proxy.rs` 的首次透传实现必须：

```rust
use std::sync::Arc;
use axum::{body::Body, extract::State, http::Request, response::Response};
use futures_util::TryStreamExt;
use crate::{error::ProxyError, http_io::{filtered_headers, join_upstream}, state::ProxyState};

pub async fn proxy_request(State(state): State<Arc<ProxyState>>, request: Request<Body>) -> Result<Response, ProxyError> {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path_and_query().map(|v| v.as_str()).unwrap_or("/");
    let upstream_url = join_upstream(&state.config.upstream_base, path)?;
    let headers = filtered_headers(&parts.headers);
    let upstream = state.http.request(parts.method, upstream_url)
        .headers(headers)
        .body(reqwest::Body::wrap_stream(body.into_data_stream().map_err(std::io::Error::other)))
        .send().await
        .map_err(|error| if error.is_timeout() { ProxyError::UpstreamTimeout } else { ProxyError::UpstreamUnavailable })?;
    let status = upstream.status();
    let headers = filtered_headers(upstream.headers());
    let body = Body::from_stream(upstream.bytes_stream());
    Response::builder().status(status).body(body).map_err(|_| ProxyError::UpstreamUnavailable)
        .map(|response| {
            let mut response = response;
            *response.headers_mut() = headers;
            response
        })
}
```

`src/main.rs` 改为加载配置后调用 `codex_file_id_proxy::server::serve(config).await`；保留 `--check-config`，该参数只打印 `redacted_summary()` 并退出 0。

- [x] **Step 4: 运行透传测试与静态检查**

Run: `cargo test --test proxy_passthrough`

Expected: PASS，3 个测试通过；重定向测试中目标服务命中次数为 0。

Run: `cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings`

Expected: PASS。

- [x] **Step 5: 做超时映射手工回归**

在测试中加入 `delayed_upstream_returns_504`：上游 handler 等待 300 ms，配置 `connect_timeout_secs=1`、`model_timeout_secs=1`，断言代理返回 504 且错误码为 `upstream_timeout`。

Run: `cargo test --test proxy_passthrough delayed_upstream_returns_504 -v`

Expected: PASS。

Run: `git diff --check && git status --short`

Expected: 无空白错误；只显示本任务文件。

---

### Task 3: SSE、分块透传与客户端取消

**Files:**
- Create: `tests/proxy_streaming.rs`
- Modify: `src/proxy.rs`
- Modify: `src/http_io.rs`

**Interfaces:**
- Consumes: `ProxyState`、`build_router`。
- Produces: 流式 `Response<Body>`；客户端断开时上游响应流被丢弃；无额外后台任务持有响应体。

- [x] **Step 1: 写 SSE 增量测试**

在 `tests/proxy_streaming.rs` 写：

```rust
mod common;

use std::{convert::Infallible, time::{Duration, Instant}};
use axum::{body::Body, http::StatusCode, routing::any, Router};
use bytes::Bytes;
use codex_file_id_proxy::{config::Config, server::build_router, state::ProxyState};
use futures_util::StreamExt;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

#[tokio::test]
async fn delivers_first_sse_event_before_upstream_finishes() {
    let upstream = common::spawn(Router::new().fallback(any(|| async {
        let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(4);
        tokio::spawn(async move {
            let _ = tx.send(Ok(Bytes::from("data: first\n\n"))).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ = tx.send(Ok(Bytes::from("data: second\n\n"))).await;
        });
        (StatusCode::OK, [("content-type", "text/event-stream")], Body::from_stream(ReceiverStream::new(rx)))
    }))).await;

    let proxy = common::spawn(build_router(ProxyState::new(Config { upstream_base: upstream.url, ..Config::default() }).await.unwrap())).await;
    let started = Instant::now();
    let response = reqwest::Client::new().get(proxy.url.join("v1/responses").unwrap()).send().await.unwrap();
    let mut stream = response.bytes_stream();
    let first = stream.next().await.unwrap().unwrap();
    assert!(started.elapsed() < Duration::from_millis(250));
    assert_eq!(&first[..], b"data: first\n\n");
    let second = stream.next().await.unwrap().unwrap();
    assert_eq!(&second[..], b"data: second\n\n");
}
```

- [x] **Step 2: 运行测试并确认当前实现是否已满足**

Run: `cargo test --test proxy_streaming -- --nocapture`

Expected: PASS。若 FAIL，定位到 `Response::bytes()`、`to_bytes` 或任何完整缓冲响应体的代码并删除。

- [x] **Step 3: 加入取消回归**

在测试上游 handler 中使用：

```rust
let (tx, rx) = mpsc::channel::<Result<Bytes, Infallible>>(1);
let closed = tokio::spawn(async move {
    tx.closed().await;
});
let body = Body::from_stream(ReceiverStream::new(rx));
```

测试客户端只读取首块后执行 `drop(response)`，等待最多 1 秒并断言 `closed` 完成，证明代理没有把上游响应留在后台无限持有。

Run: `cargo test --test proxy_streaming client_disconnect_drops_upstream_stream -v`

Expected: PASS。

- [x] **Step 4: 保持流式实现并检查取消路径**

确认 `proxy.rs` 只使用 `Body::from_stream(upstream.bytes_stream())`，不在代理层调用 `spawn` 持有响应流。请求取消时 Axum 丢弃响应 future，Reqwest 响应流随之关闭。

Run: `cargo test --test proxy_streaming`

Expected: PASS，2 个测试通过。

- [x] **Step 5: 检查工作树**

Run: `cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings && git diff --check`

Expected: PASS。

---

### Task 4: Responses 图片识别、无损保留与 file_id 改写

**Files:**
- Create: `src/protocol/mod.rs`
- Create: `src/protocol/openai_responses.rs`
- Create: `src/image/mod.rs`
- Create: `tests/protocol_rewrite.rs`
- Create: `tests/fixtures/responses_with_image.json`
- Create: `tests/fixtures/responses_thinking_tools.json`
- Create: `tests/fixtures/responses_multi_image.json`
- Modify: `src/lib.rs`

**Interfaces:**
- Consumes: `serde_json::Value`、图片预算。
- Produces: `PendingImage { pointer: String, data_uri: String, media_type: String, payload_offset: usize, encoded_len: usize }`、`ImageLimits`、`take_images(&mut Value, &ImageLimits) -> Result<Vec<PendingImage>, ProtocolError>`、`apply_file_id(&mut Value, pointer: &str, file_id: &str) -> Result<(), ProtocolError>`。

- [x] **Step 1: 写图片改写与透传测试**

`tests/fixtures/responses_thinking_tools.json` 固定包含：

```json
{
  "model": "deepseek-reasoner",
  "input": [
    {"type": "message", "role": "user", "content": [
      {"type": "input_text", "text": "看图后调用工具"},
      {"type": "input_image", "image_url": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Z3h8AAAAASUVORK5CYII="}
    ]},
    {"type": "function_call", "call_id": "call_1", "name": "read_file", "arguments": "{\"path\":\"a.txt\"}"},
    {"type": "function_call_output", "call_id": "call_1", "output": [
      {"type": "input_text", "text": "tool result"},
      {"type": "input_image", "image_url": "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Z3h8AAAAASUVORK5CYII="}
    ]},
    {"type": "reasoning_text", "text": "原始推理内容必须保留"}
  ],
  "unknown_top_level": {"keep": [1, 2, 3]}
}
```

在 `tests/protocol_rewrite.rs` 写：

```rust
use serde_json::Value;
use codex_file_id_proxy::{image::ImageLimits, protocol::openai_responses::{apply_file_id, take_images}};

#[test]
fn takes_images_from_messages_and_function_outputs() {
    let mut value: Value = serde_json::from_str(include_str!("fixtures/responses_thinking_tools.json")).unwrap();
    let original = value.clone();
    let images = take_images(&mut value, &ImageLimits::default()).unwrap();
    assert_eq!(images.len(), 2);
    assert!(images.iter().all(|image| image.media_type == "image/png"));
    assert_eq!(value["input"][1], original["input"][1]);
    assert_eq!(value["input"][2]["output"][0], original["input"][2]["output"][0]);
    assert_eq!(value["input"][3], original["input"][3]);
    assert_eq!(value["unknown_top_level"], original["unknown_top_level"]);
}

#[test]
fn applies_file_id_without_reordering_neighbors() {
    let mut value: Value = serde_json::from_str(include_str!("fixtures/responses_multi_image.json")).unwrap();
    let images = take_images(&mut value, &ImageLimits::default()).unwrap();
    assert_eq!(images.len(), 2);
    apply_file_id(&mut value, &images[0].pointer, "file-api-first").unwrap();
    apply_file_id(&mut value, &images[1].pointer, "file-api-second").unwrap();
    assert_eq!(value["input"][0]["content"][0]["type"], "input_text");
    assert_eq!(value["input"][0]["content"][1]["file_id"], "file-api-first");
    assert_eq!(value["input"][0]["content"][2]["type"], "input_text");
    assert_eq!(value["input"][0]["content"][3]["file_id"], "file-api-second");
    assert!(value.to_string().find("data:image").is_none());
}

#[test]
fn rejects_image_count_over_budget_without_mutating_non_images() {
    let mut value: Value = serde_json::from_str(include_str!("fixtures/responses_multi_image.json")).unwrap();
    let limits = ImageLimits { max_images: 1, ..ImageLimits::default() };
    assert!(take_images(&mut value, &limits).is_err());
    assert_eq!(value["input"][0]["content"][0]["type"], "input_text");
}
```

- [x] **Step 2: 运行测试并确认失败**

Run: `cargo test --test protocol_rewrite`

Expected: FAIL，提示缺少 `protocol` 或 `ImageLimits`。

- [x] **Step 3: 实现图片定位和改写**

`src/image/mod.rs`：

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageLimits {
    pub max_images: usize,
    pub max_image_bytes: usize,
    pub max_total_image_bytes: usize,
}

impl Default for ImageLimits {
    fn default() -> Self {
        Self { max_images: 32, max_image_bytes: 32 * 1024 * 1024, max_total_image_bytes: 32 * 1024 * 1024 }
    }
}
```

`src/protocol/openai_responses.rs` 实现以下规则：

```rust
use serde_json::Value;
use thiserror::Error;
use crate::image::ImageLimits;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingImage {
    pub pointer: String,
    pub data_uri: String,
    pub media_type: String,
    pub payload_offset: usize,
    pub encoded_len: usize,
}

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("图片数量超过预算")]
    TooManyImages,
    #[error("图片总字节数超过预算")]
    TotalBytesExceeded,
    #[error("图片结构无法定位")]
    MissingImageNode,
    #[error("不支持的数据 URI")]
    UnsupportedDataUri,
}

pub fn take_images(root: &mut Value, limits: &ImageLimits) -> Result<Vec<PendingImage>, ProtocolError> {
    let mut images = Vec::new();
    visit(root, "", &mut images)?;
    if images.len() > limits.max_images { return Err(ProtocolError::TooManyImages); }
    let estimated = images.iter().try_fold(0usize, |total, image| {
        total.checked_add(image.encoded_len.saturating_mul(3) / 4).ok_or(ProtocolError::TotalBytesExceeded)
    })?;
    if estimated > limits.max_total_image_bytes { return Err(ProtocolError::TotalBytesExceeded); }
    Ok(images)
}

pub fn apply_file_id(root: &mut Value, pointer: &str, file_id: &str) -> Result<(), ProtocolError> {
    let node = root.pointer_mut(pointer).ok_or(ProtocolError::MissingImageNode)?;
    let object = node.as_object_mut().ok_or(ProtocolError::MissingImageNode)?;
    object.remove("image_url");
    object.insert("file_id".to_owned(), Value::String(file_id.to_owned()));
    Ok(())
}
```

`visit` 递归数组和对象，使用 JSON Pointer 转义（`~` 变成 `~0`，`/` 变成 `~1`）。只识别以下两种结构：

1. `{ "type": "input_image", "image_url": "data:image/..." }`
2. `{ "type": "input_image", "image_url": { "url": "data:image/..." } }`

遇到 `input_image` 时先验证 data URI 以 `data:image/` 开头且包含 `;base64,`；验证通过后用 `remove` 取出整个 `image_url` 值，把对象 pointer、完整 URI、媒体类型、payload 起始偏移和编码长度写入 `PendingImage`。非图片 URL、`file_id` 已存在、文本块和其他结构不得修改。

- [x] **Step 4: 运行协议测试**

Run: `cargo test --test protocol_rewrite`

Expected: PASS，3 个测试通过。

Run: `cargo test --test protocol_rewrite takes_images_from_messages_and_function_outputs -v`

Expected: PASS；`reasoning_text`、`function_call`、`function_call_output` 和 `unknown_top_level` 与原始值相等。

- [x] **Step 5: 加入 thinking 模式精确回归**

新增 `thinking_text_is_byte_semantically_stable`：复制 fixture，记录 `input[3].text` 的 UTF-8 字节串，执行 `take_images` 和 `apply_file_id`，断言该字节串仍等于 `"原始推理内容必须保留"`，并断言序列化后的请求中不存在 `reasoning_text` 被删除或改名的情况。

Run: `cargo test --test protocol_rewrite thinking_text_is_byte_semantically_stable -v && cargo fmt --check`

Expected: PASS。

---

### Task 5: 有界请求体、流式解码、临时文件与预算

**Files:**
- Create: `src/image/decode.rs`
- Create: `src/http_io.rs`（扩展已有文件）
- Create: `tests/bounded_body.rs`
- Modify: `src/image/mod.rs`
- Modify: `src/error.rs`

**Interfaces:**
- Consumes: `PendingImage`、`Config`。
- Produces: `SpooledBody { pub temp: NamedTempFile, pub len: u64 }`、`spool_body(Body, &Path, usize) -> Result<SpooledBody, ProxyError>`、`DecodedImage { pub temp: NamedTempFile, pub media_type: String, pub sha256: String, pub byte_len: u64 }`、`decode_image(PendingImage, &Path, &ImageLimits, Duration) -> Result<DecodedImage, ImageError>`、`write_json_temp(Value, &Path) -> Result<NamedTempFile, ProxyError>`。

- [x] **Step 1: 写预算和摘要测试**

在 `tests/bounded_body.rs` 写：

```rust
use std::{path::Path, time::Duration};
use axum::body::Body;
use codex_file_id_proxy::{
    error::ProxyError,
    http_io::spool_body,
    image::{decode::decode_image, ImageLimits},
    protocol::openai_responses::take_images,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

const PIXEL_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Z3h8AAAAASUVORK5CYII=";

#[tokio::test]
async fn spools_body_and_rejects_over_budget() {
    let temp = tempfile::tempdir().unwrap();
    let body = Body::from(vec![b'x'; 1024]);
    let spooled = spool_body(body, temp.path(), 2048).await.unwrap();
    assert_eq!(spooled.len, 1024);
    assert!(spooled.temp.path().exists());

    let error = spool_body(Body::from(vec![b'x'; 2049]), temp.path(), 2048).await.unwrap_err();
    assert!(matches!(error, ProxyError::RequestTooLarge));
}

#[tokio::test]
async fn decodes_to_temp_file_and_computes_sha256() {
    let temp = tempfile::tempdir().unwrap();
    let json = format!(r#"{{"input":[{{"type":"input_image","image_url":"data:image/png;base64,{PIXEL_PNG}"}}]}}"#);
    let mut value: Value = serde_json::from_str(&json).unwrap();
    let pending = take_images(&mut value, &ImageLimits::default()).unwrap().remove(0);
    let decoded = decode_image(pending, temp.path(), &ImageLimits::default(), Duration::from_secs(5)).await.unwrap();
    let bytes = std::fs::read(decoded.temp.path()).unwrap();
    let expected = format!("{:x}", Sha256::digest(&bytes));
    assert_eq!(decoded.sha256, expected);
    assert_eq!(decoded.byte_len as usize, bytes.len());
    assert_eq!(decoded.media_type, "image/png");
}

#[test]
fn temp_rewrite_keeps_json_on_disk() {
    let temp = tempfile::tempdir().unwrap();
    let value: Value = serde_json::json!({"input": [{"type": "input_text", "text": "ok"}]});
    let file = codex_file_id_proxy::http_io::write_json_temp(&value, temp.path()).unwrap();
    let written: Value = serde_json::from_reader(std::fs::File::open(file.path()).unwrap()).unwrap();
    assert_eq!(written, value);
}
```

- [x] **Step 2: 运行测试并确认失败**

Run: `cargo test --test bounded_body`

Expected: FAIL，提示缺少 `spool_body`、`decode_image` 或 `write_json_temp`。

- [x] **Step 3: 实现有界落盘和流式解码**

`spool_body` 使用 `Body::into_data_stream()`、`tokio::fs::File::create(spooled.temp.path())` 和 64 KiB 写循环；每写一块前用 `checked_add` 累计长度，超过 `max_bytes` 立即返回 `RequestTooLarge`。完成后 `flush`、`sync_all`，并以原始 `NamedTempFile` 保持生命周期。

`decode_image` 的阻塞部分放入 `spawn_blocking`：

```rust
let payload = &pending.data_uri[pending.payload_offset..];
let mut reader = base64::read::DecoderReader::new(std::io::Cursor::new(payload.as_bytes()), &base64::engine::general_purpose::STANDARD);
let mut file = tempfile::Builder::new().prefix("codex-file-id-proxy-image-").tempfile_in(dir)?;
let mut hasher = Sha256::new();
let mut buffer = [0u8; 65_536];
let mut total = 0u64;
loop {
    let read = reader.read(&mut buffer)?;
    if read == 0 { break; }
    total = total.checked_add(read as u64).ok_or(ImageError::TooLarge)?;
    if total > max_image_bytes as u64 { return Err(ImageError::TooLarge); }
    hasher.update(&buffer[..read]);
    file.write_all(&buffer[..read])?;
}
file.flush()?;
```

外层使用 `tokio::time::timeout(timeout, spawn_blocking(...))`；超时返回 `ImageDecodeFailed`。`byte_len` 使用解码后的精确字节数，`sha256` 使用小写十六进制。

`write_json_temp` 使用 `tempfile::Builder` 创建文件，`serde_json::to_writer` 直接写入磁盘，随后 `flush`。禁止先 `to_vec()` 再写。

- [x] **Step 4: 运行预算和解码测试**

Run: `cargo test --test bounded_body`

Expected: PASS，3 个测试通过。

扩展测试覆盖：

```rust
#[tokio::test]
async fn rejects_single_image_larger_than_limit() {
    let temp = tempfile::tempdir().unwrap();
    let payload = "A".repeat(16);
    let json = format!(r#"{{"input":[{{"type":"input_image","image_url":"data:image/png;base64,{payload}"}}]}}"#);
    let mut value: Value = serde_json::from_str(&json).unwrap();
    let pending = take_images(&mut value, &ImageLimits::default()).unwrap().remove(0);
    let limits = ImageLimits { max_image_bytes: 8, max_total_image_bytes: 8, ..ImageLimits::default() };
    assert!(decode_image(pending, temp.path(), &limits, Duration::from_secs(5)).await.is_err());
}
```

Run: `cargo test --test bounded_body rejects_single_image_larger_than_limit -v`

Expected: PASS。

- [x] **Step 5: 增加临时文件清理故障测试**

让解码在超过预算时返回错误，断言临时目录中 `codex-file-id-proxy-image-*` 文件数量回到 0。让 `write_json_temp` 成功后再显式 `drop(file)`，断言文件被删除。

Run: `cargo test --test bounded_body temp_files_are_removed_on_success_and_error -v && cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings`

Expected: PASS。

---

### Task 6: DeepSeek Files API 上传、校验、并发和重试

**Files:**
- Create: `src/files_api.rs`
- Create: `tests/files_api.rs`
- Modify: `src/error.rs`
- Modify: `src/lib.rs`

**Interfaces:**
- Consumes: `DecodedImage`、`Config`、API Key。
- Produces: `FilesClient::new(Config, SecretString) -> Result<Self, ProxyError>`、`FilesClient::upload(&self, &DecodedImage) -> Result<UploadedFile, FilesApiError>`、`api_key_digest(&SecretString) -> String`、`FilesApiError`。

- [x] **Step 1: 写上传请求和响应校验测试**

在 `tests/files_api.rs` 写：

```rust
mod common;

use std::{sync::{atomic::{AtomicUsize, Ordering}, Arc}, time::Duration};
use axum::{body::Bytes, extract::State, http::{HeaderMap, StatusCode}, response::{IntoResponse, Response}, routing::post, Router};
use codex_file_id_proxy::{config::Config, files_api::FilesClient};
use secrecy::SecretString;

#[derive(Clone)]
struct UploadState {
    calls: Arc<AtomicUsize>,
    delay: Duration,
    response: Arc<axum::response::Response>,
}

async fn upload(State(state): State<UploadState>, headers: HeaderMap, body: Bytes) -> axum::response::Response {
    state.calls.fetch_add(1, Ordering::SeqCst);
    assert!(headers["authorization"].to_str().unwrap().starts_with("Bearer "));
    assert!(headers["content-type"].to_str().unwrap().starts_with("multipart/form-data; boundary="));
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("name=\"file\""));
    assert!(text.contains("name=\"purpose\""));
    assert!(text.contains("user_data"));
    tokio::time::sleep(state.delay).await;
    state.response.as_ref().clone()
}

fn upload_ok(bytes: usize) -> axum::response::Response {
    axum::response::Response::builder().status(StatusCode::OK).header("content-type", "application/json")
        .body(axum::body::Body::from(format!(r#"{{"id":"file-api-abc","object":"file","bytes":{bytes},"created_at":1,"filename":"image.png","purpose":"user_data","expires_at":86401}}"#)))
        .unwrap()
}
```

补充测试辅助和实际断言：

```rust
async fn client_for(state: UploadState, concurrency: usize) -> (common::TestServer, FilesClient) {
    let server = common::spawn(Router::new().route("/files", post(upload)).with_state(state)).await;
    let config = Config {
        files_api_url: server.url.join("files").unwrap(),
        upload_concurrency: concurrency,
        upload_retry_backoff_ms: 1,
        ..Config::default()
    };
    let client = FilesClient::new(&config, SecretString::from("sk-test")).unwrap();
    (server, client)
}

fn decoded_fixture(bytes: &'static [u8]) -> codex_file_id_proxy::image::decode::DecodedImage {
    let mut temp = tempfile::NamedTempFile::new().unwrap();
    std::io::Write::write_all(&mut temp, bytes).unwrap();
    codex_file_id_proxy::image::decode::DecodedImage {
        temp,
        media_type: "image/png".into(),
        sha256: "fixture-digest".into(),
        byte_len: bytes.len() as u64,
    }
}

#[tokio::test]
async fn uploads_successfully_and_validates_byte_count() {
    let calls = Arc::new(AtomicUsize::new(0));
    let state = UploadState { calls: calls.clone(), delay: Duration::ZERO, response: Arc::new(upload_ok(4)) };
    let (_server, client) = client_for(state, 2).await;
    let uploaded = client.upload(&decoded_fixture(b"four")).await.unwrap();
    assert_eq!(uploaded.file_id, "file-api-abc");
    assert_eq!(uploaded.byte_len, 4);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn rejects_missing_id_and_byte_mismatch() {
    for response in [
        axum::response::Response::builder().status(StatusCode::OK).header("content-type", "application/json")
            .body(axum::body::Body::from(r#"{"object":"file","bytes":4}"#)).unwrap(),
        axum::response::Response::builder().status(StatusCode::OK).header("content-type", "application/json")
            .body(axum::body::Body::from(r#"{"id":"file-api-abc","bytes":5}"#)).unwrap(),
    ] {
        let state = UploadState { calls: Arc::new(AtomicUsize::new(0)), delay: Duration::ZERO, response: Arc::new(response) };
        let (_server, client) = client_for(state, 2).await;
        assert!(client.upload(&decoded_fixture(b"four")).await.is_err());
    }
}

#[tokio::test]
async fn retries_one_transient_failure() {
    let calls = Arc::new(AtomicUsize::new(0));
    let state = Arc::new(calls.clone());
    let server = common::spawn(Router::new().route("/files", post(move |body: Bytes| {
        let state = state.clone();
        async move {
            let attempt = state.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                (StatusCode::SERVICE_UNAVAILABLE, "retry").into_response()
            } else {
                upload_ok(4)
            }
        }
    }))).await;
    let config = Config { files_api_url: server.url.join("files").unwrap(), upload_retry_backoff_ms: 1, ..Config::default() };
    let client = FilesClient::new(&config, SecretString::from("sk-test")).unwrap();
    assert!(client.upload(&decoded_fixture(b"four")).await.is_ok());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn unauthorized_is_not_retried() {
    let calls = Arc::new(AtomicUsize::new(0));
    let state = UploadState {
        calls: calls.clone(),
        delay: Duration::ZERO,
        response: Arc::new((StatusCode::UNAUTHORIZED, "denied").into_response()),
    };
    let (_server, client) = client_for(state, 2).await;
    assert!(client.upload(&decoded_fixture(b"four")).await.is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[derive(Clone)]
struct ConcurrencyState {
    active: Arc<AtomicUsize>,
    max_active: Arc<AtomicUsize>,
    delay: Duration,
}

async fn limited_upload(
    State(state): State<ConcurrencyState>,
    _headers: HeaderMap,
    _body: Bytes,
) -> Response {
    let active = state.active.fetch_add(1, Ordering::SeqCst) + 1;
    state.max_active.fetch_max(active, Ordering::SeqCst);
    tokio::time::sleep(state.delay).await;
    state.active.fetch_sub(1, Ordering::SeqCst);
    upload_ok(1)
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
        async move { client.upload(&decoded_fixture(b"x")).await }
    }))
    .await;

    assert!(results.iter().all(|result| result.is_ok()));
    assert_eq!(max_active.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn failure_responses_never_yield_uploaded_file() {
    let responses = [
        axum::response::Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(r#"{"object":"file","bytes":4}"#))
            .unwrap(),
        axum::response::Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                r#"{"id":"file-api-abc","bytes":5,"created_at":1}"#,
            ))
            .unwrap(),
        (StatusCode::UNAUTHORIZED, "denied").into_response(),
        axum::response::Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(axum::body::Body::from("{not-json"))
            .unwrap(),
    ];

    for response in responses {
        let (_server, client) = client_for(
            UploadState {
                calls: Arc::new(AtomicUsize::new(0)),
                delay: Duration::ZERO,
                response: Arc::new(response),
            },
            2,
        )
        .await;
        assert!(client.upload(&decoded_fixture(b"four")).await.is_err());
    }
}
```

- [x] **Step 2: 运行测试并确认失败**

Run: `cargo test --test files_api`

Expected: FAIL，提示缺少 `files_api` 模块。

- [x] **Step 3: 实现上传客户端**

`src/files_api.rs` 的核心类型：

```rust
use std::{sync::Arc, time::Duration};
use secrecy::{ExposeSecret, SecretString};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use url::Url;
use crate::{config::Config, error::ProxyError, image::decode::DecodedImage};

pub struct FilesClient {
    http: reqwest::Client,
    endpoint: Url,
    api_key: SecretString,
    limiter: Arc<Semaphore>,
    timeout: Duration,
    retries: usize,
    retry_backoff: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedFile {
    pub file_id: String,
    pub byte_len: u64,
    pub created_at: i64,
    pub expires_at: Option<i64>,
}

#[derive(Debug, thiserror::Error)]
pub enum FilesApiError {
    #[error("files api unauthorized")]
    Unauthorized,
    #[error("files api returned status {0}")]
    Status(u16),
    #[error("files api request timed out")]
    Timeout,
    #[error("files api transport failure")]
    Transport,
    #[error("files api response is invalid")]
    InvalidResponse,
    #[error("files api limiter is closed")]
    Closed,
}

impl FilesClient {
    pub fn new(config: &Config, api_key: SecretString) -> Result<Self, ProxyError> {
        let http = reqwest::Client::builder().connect_timeout(config.connect_timeout())
            .timeout(config.upload_timeout()).redirect(reqwest::redirect::Policy::none())
            .build().map_err(|_| ProxyError::UploadFailed)?;
        Ok(Self {
            http,
            endpoint: config.files_api_url.clone(),
            api_key,
            limiter: Arc::new(Semaphore::new(config.upload_concurrency)),
            timeout: config.upload_timeout(),
            retries: config.upload_retries,
            retry_backoff: Duration::from_millis(config.upload_retry_backoff_ms),
        })
    }

    pub async fn upload(&self, image: &DecodedImage) -> Result<UploadedFile, FilesApiError> {
        let _permit = self.limiter.acquire().await.map_err(|_| FilesApiError::Closed)?;
        let mut attempt = 0;
        loop {
            let part = reqwest::multipart::Part::file(image.temp.path()).await
                .map_err(|_| FilesApiError::Transport)?.file_name("image.png")
                .mime_str(&image.media_type).map_err(|_| FilesApiError::InvalidResponse)?;
            let form = reqwest::multipart::Form::new()
                .part("file", part)
                .text("purpose", "user_data")
                .text("expires_after[anchor]", "created_at")
                .text("expires_after[seconds]", "86400");
            let response = self.http.post(self.endpoint.clone())
                .bearer_auth(self.api_key.expose_secret())
                .timeout(self.timeout)
                .multipart(form)
                .send().await;
            match response {
                Ok(response) if response.status().is_success() => {
                    return parse_upload_response(response, image.byte_len).await;
                }
                Ok(response) if response.status() == reqwest::StatusCode::UNAUTHORIZED => {
                    return Err(FilesApiError::Unauthorized);
                }
                Ok(response) if is_retryable_status(response.status()) && attempt < self.retries => {
                    attempt += 1;
                    tokio::time::sleep(self.retry_backoff).await;
                }
                Ok(response) => return Err(FilesApiError::Status(response.status().as_u16())),
                Err(error) if attempt < self.retries && (error.is_timeout() || error.is_connect()) => {
                    attempt += 1;
                    tokio::time::sleep(self.retry_backoff).await;
                }
                Err(error) if error.is_timeout() => return Err(FilesApiError::Timeout),
                Err(_) => return Err(FilesApiError::Transport),
            }
        }
    }
}

pub fn api_key_digest(api_key: &SecretString) -> String {
    format!("{:x}", Sha256::digest(api_key.expose_secret().as_bytes()))
}
```

`parse_upload_response` 只读取有上限的 JSON；成功响应必须满足：

- `id` 是以 `file-api-` 开头的非空字符串。
- `bytes` 等于 `DecodedImage.byte_len`。
- `created_at` 是非负整数。
- `expires_at` 若存在必须大于 `created_at`。

任一条件不满足都返回错误，且调用方不得写入缓存。`FilesApiError` 的 `Display` 不含 API Key、请求体或临时文件路径。

- [x] **Step 4: 运行上传测试**

Run: `cargo test --test files_api`

Expected: PASS，6 个测试通过。

Run: `cargo test --test files_api concurrent_uploads_are_limited -v`

Expected: PASS；mock 记录的最大同时上传数等于 2。

- [x] **Step 5: 运行失败响应专项测试**

`cargo test --test files_api failure_responses_never_yield_uploaded_file -v`

Expected: PASS；四种失败均返回 `Err`，`UploadedFile` 只在完整成功响应后构造。

---

### Task 7: SQLite 缓存、作用域、单飞、过期、保留策略和清理命令

**Files:**
- Create: `src/cache.rs`
- Create: `src/retention.rs`
- Create: `src/cli.rs`
- Create: `tests/cache.rs`
- Create: `tests/retention.rs`
- Create: `docs/cache.md`
- Create: `docs/operations.md`
- Modify: `src/state.rs`
- Modify: `src/main.rs`
- Modify: `src/lib.rs`
- Modify: `README.md`

**Interfaces:**
- Consumes: `Config`、`FilesClient`、`UploadedFile`、凭据摘要。
- Produces: `CacheKey { content_sha256: String, protocol: String, endpoint: String, credential_scope: String }`、`CachedFile { file_id: String, byte_len: u64, media_type: String, created_at: i64, expires_at: Option<i64>, last_used_at: i64 }`、`CacheStats { entries: usize, expiring_soon: usize, bytes: u64 }`、`CacheSweepStats { expired_removed: usize, capacity_removed: usize }`、`Cache::open(&Path) -> Result<Cache, CacheError>`、`get_fresh(&CacheKey, i64, i64) -> Result<Option<CachedFile>, CacheError>`、`put(&CacheKey, &str, u64, &str, i64, Option<i64>) -> Result<(), CacheError>`、`invalidate(&CacheKey) -> Result<(), CacheError>`、`get_or_upload<F, Fut>(CacheKey, i64, i64, &str, u64, i64, F) -> Result<CachedFile, CacheError>`、`stats(i64, i64) -> Result<CacheStats, CacheError>`、`clear() -> Result<usize, CacheError>`、`sweep_expired(i64, i64, usize) -> Result<usize, CacheError>`、`evict_to_limit(usize, usize) -> Result<usize, CacheError>`、`sweep(i64, i64, usize, usize) -> Result<CacheSweepStats, CacheError>`。
- Produces: `RetentionConfig`、`Retention::new(Arc<Cache>, RetentionConfig) -> Retention`、`Retention::sweep_once() -> RetentionStats`、`Retention::sweep_at(SystemTime) -> RetentionStats`、`Retention::run(Arc<Self>, watch::Receiver<bool>)`、`sweep_temp_dir(&Path, SystemTime, Duration) -> TempSweepStats`、`RetentionStats { cache: CacheSweepStats, cache_failed: bool, temp_removed: usize, temp_failed: usize }`、`TempSweepStats { removed: usize, failed: usize }`。

- [x] **Step 1: 写缓存行为和权限测试**

在 `tests/cache.rs` 写：

```rust
use codex_file_id_proxy::cache::{Cache, CacheKey};

fn key(content: &str, credential: &str, endpoint: &str) -> CacheKey {
    CacheKey {
        content_sha256: content.into(),
        protocol: "openai-responses-v1".into(),
        endpoint: endpoint.into(),
        credential_scope: credential.into(),
    }
}

#[tokio::test]
async fn misses_when_credential_or_endpoint_changes() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&temp.path().join("cache.sqlite")).await.unwrap();
    let original = key("same-image", "credential-a", "https://api.deepseek.com/v1/responses");
    cache.put(&original, "image/png", 123, "file-api-a", 1_000, Some(10_000)).await.unwrap();
    assert!(cache.get_fresh(&original, 1_001, 300).await.unwrap().is_some());
    assert!(cache.get_fresh(&key("same-image", "credential-b", "https://api.deepseek.com/v1/responses"), 1_001, 300).await.unwrap().is_none());
    assert!(cache.get_fresh(&key("same-image", "credential-a", "https://other.example/v1/responses"), 1_001, 300).await.unwrap().is_none());
}

#[tokio::test]
async fn refuses_entries_inside_refresh_margin() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&temp.path().join("cache.sqlite")).await.unwrap();
    let key = key("image", "credential", "https://api.deepseek.com/v1/responses");
    cache.put(&key, "image/png", 10, "file-api-a", 1_000, Some(1_500)).await.unwrap();
    assert!(cache.get_fresh(&key, 1_199, 300).await.unwrap().is_some());
    assert!(cache.get_fresh(&key, 1_201, 300).await.unwrap().is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn database_file_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("cache.sqlite");
    let _cache = Cache::open(&path).await.unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}
```

加入单飞、失效、清理和字段检查：

```rust
use std::{sync::{atomic::{AtomicUsize, Ordering}, Arc}};
use codex_file_id_proxy::files_api::{FilesApiError, UploadedFile};

#[tokio::test]
async fn concurrent_requests_share_one_upload() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Arc::new(Cache::open(&temp.path().join("cache.sqlite")).await.unwrap());
    let key = key("same-image", "credential-a", "https://api.deepseek.com/v1/responses");
    let calls = Arc::new(AtomicUsize::new(0));
    let (left, right) = tokio::join!(
        cache.get_or_upload(key.clone(), 1_000, 300, "image/png", 10, 86_400, || {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                Ok(UploadedFile { file_id: "file-api-single".into(), byte_len: 10, created_at: 1_000, expires_at: Some(10_000) })
            }
        }),
        cache.get_or_upload(key.clone(), 1_000, 300, "image/png", 10, 86_400, || {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(UploadedFile { file_id: "file-api-loser".into(), byte_len: 10, created_at: 1_000, expires_at: Some(10_000) })
            }
        }),
    );
    assert_eq!(left.unwrap().file_id, right.unwrap().file_id);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn leader_failure_allows_waiter_to_retry() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Arc::new(Cache::open(&temp.path().join("cache.sqlite")).await.unwrap());
    let key = key("same-image", "credential-a", "https://api.deepseek.com/v1/responses");
    let calls = Arc::new(AtomicUsize::new(0));
    let (left, right) = tokio::join!(
        cache.get_or_upload(key.clone(), 1_000, 300, "image/png", 10, 86_400, || {
            let calls = calls.clone();
            async move {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    Err(FilesApiError::Status(500))
                } else {
                    Ok(UploadedFile { file_id: "file-api-retry".into(), byte_len: 10, created_at: 1_000, expires_at: Some(10_000) })
                }
            }
        }),
        cache.get_or_upload(key.clone(), 1_000, 300, "image/png", 10, 86_400, || {
            let calls = calls.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(UploadedFile { file_id: "file-api-retry".into(), byte_len: 10, created_at: 1_000, expires_at: Some(10_000) })
            }
        }),
    );
    assert!(left.is_err());
    assert_eq!(right.unwrap().file_id, "file-api-retry");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let cached = cache.get_fresh(&key, 1_000, 300).await.unwrap().unwrap();
    assert_eq!(cached.file_id, "file-api-retry");
}

#[tokio::test]
async fn invalidate_and_clear_change_cache_state() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&temp.path().join("cache.sqlite")).await.unwrap();
    let key = key("image", "credential", "https://api.deepseek.com/v1/responses");
    cache.put(&key, "image/png", 10, "file-api-a", 1_000, Some(10_000)).await.unwrap();
    cache.invalidate(&key).await.unwrap();
    assert!(cache.get_fresh(&key, 1_001, 300).await.unwrap().is_none());
    cache.put(&key, "image/png", 10, "file-api-a", 1_000, Some(10_000)).await.unwrap();
    cache.clear().await.unwrap();
    assert_eq!(cache.stats(1_001, 300).await.unwrap().entries, 0);
}

#[tokio::test]
async fn table_has_no_sensitive_columns() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("cache.sqlite");
    let cache = Cache::open(&path).await.unwrap();
    drop(cache);
    let connection = rusqlite::Connection::open(path).unwrap();
    let mut statement = connection.prepare("PRAGMA table_info(files)").unwrap();
    let columns = statement.query_map([], |row| row.get::<_, String>(1)).unwrap()
        .collect::<Result<Vec<_>, _>>().unwrap();
    for forbidden in ["api_key", "image", "base64", "body"] {
        assert!(!columns.iter().any(|column| column == forbidden));
    }
}
```

追加过期、最近使用和批处理测试：

```rust
#[tokio::test]
async fn retention_grace_never_extends_cache_hit_validity() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&temp.path().join("cache.sqlite")).await.unwrap();
    let key = key("image", "credential", "https://api.deepseek.com/v1/responses");
    cache.put(&key, "image/png", 10, "file-api-a", 1_000, Some(1_500)).await.unwrap();

    assert!(cache.get_fresh(&key, 1_199, 300).await.unwrap().is_some());
    assert!(cache.get_fresh(&key, 1_201, 300).await.unwrap().is_none());
    assert_eq!(cache.stats(1_201, 300).await.unwrap().entries, 1);
}

#[tokio::test]
async fn sweep_deletes_expired_entries_only_after_grace() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&temp.path().join("cache.sqlite")).await.unwrap();
    let key = key("image", "credential", "https://api.deepseek.com/v1/responses");
    cache.put(&key, "image/png", 10, "file-api-a", 1_000, Some(1_500)).await.unwrap();

    assert_eq!(cache.sweep_expired(2_499, 1_000, 10).await.unwrap(), 0);
    assert_eq!(cache.sweep_expired(2_501, 1_000, 10).await.unwrap(), 1);
    assert_eq!(cache.stats(2_501, 300).await.unwrap().entries, 0);
}

#[tokio::test]
async fn cache_hit_updates_last_used_at() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("cache.sqlite");
    let cache = Cache::open(&path).await.unwrap();
    let key = key("image", "credential", "https://api.deepseek.com/v1/responses");
    cache.put(&key, "image/png", 10, "file-api-a", 1_000, Some(10_000)).await.unwrap();
    assert_eq!(cache.get_fresh(&key, 5_000, 300).await.unwrap().unwrap().last_used_at, 5_000);

    let connection = rusqlite::Connection::open(path).unwrap();
    let stored: i64 = connection.query_row(
        "SELECT last_used_at FROM files WHERE content_sha256 = ?1",
        [&key.content_sha256],
        |row| row.get(0),
    ).unwrap();
    assert_eq!(stored, 5_000);
}

#[tokio::test]
async fn capacity_eviction_removes_least_recently_used_entry() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&temp.path().join("cache.sqlite")).await.unwrap();
    let oldest = key("oldest", "credential", "https://api.deepseek.com/v1/responses");
    let middle = key("middle", "credential", "https://api.deepseek.com/v1/responses");
    let newest = key("newest", "credential", "https://api.deepseek.com/v1/responses");
    cache.put(&oldest, "image/png", 10, "file-api-oldest", 1_000, Some(10_000)).await.unwrap();
    cache.put(&middle, "image/png", 10, "file-api-middle", 2_000, Some(10_000)).await.unwrap();
    cache.put(&newest, "image/png", 10, "file-api-newest", 3_000, Some(10_000)).await.unwrap();

    cache.get_fresh(&oldest, 4_000, 300).await.unwrap();
    assert_eq!(cache.evict_to_limit(2, 10).await.unwrap(), 1);
    assert!(cache.get_fresh(&oldest, 4_001, 300).await.unwrap().is_some());
    assert!(cache.get_fresh(&middle, 4_001, 300).await.unwrap().is_none());
    assert!(cache.get_fresh(&newest, 4_001, 300).await.unwrap().is_some());
}

#[tokio::test]
async fn expired_sweep_is_batched_and_idempotent() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Cache::open(&temp.path().join("cache.sqlite")).await.unwrap();
    for index in 0..3 {
        let key = key(&format!("image-{index}"), "credential", "https://api.deepseek.com/v1/responses");
        cache.put(&key, "image/png", 10, "file-api-a", 1_000, Some(1_500)).await.unwrap();
    }

    assert_eq!(cache.sweep_expired(10_000, 1_000, 1).await.unwrap(), 1);
    assert_eq!(cache.stats(10_000, 300).await.unwrap().entries, 2);
    assert_eq!(cache.sweep_expired(10_000, 1_000, 1).await.unwrap(), 1);
    assert_eq!(cache.sweep_expired(10_000, 1_000, 1).await.unwrap(), 1);
    assert_eq!(cache.sweep_expired(10_000, 1_000, 1).await.unwrap(), 0);
}
```

在 `tests/retention.rs` 写临时目录和失败隔离测试：

```rust
use std::{fs, sync::Arc, time::{Duration, SystemTime}};
use codex_file_id_proxy::cache::{Cache, CacheKey};
use codex_file_id_proxy::retention::{sweep_temp_dir, Retention, RetentionConfig};

fn key(content: &str) -> CacheKey {
    CacheKey {
        content_sha256: content.into(),
        protocol: "openai-responses-v1".into(),
        endpoint: "https://api.deepseek.com/v1/responses".into(),
        credential_scope: "credential-a".into(),
    }
}

fn set_age(path: &std::path::Path, now: SystemTime, age: Duration) {
    let timestamp = filetime::FileTime::from_system_time(now - age);
    filetime::set_file_mtime(path, timestamp).unwrap();
}

#[tokio::test]
async fn temp_sweep_removes_only_old_regular_files_with_fixed_prefix() {
    let temp = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let old = temp.path().join("codex-file-id-proxy-old.png");
    let recent = temp.path().join("codex-file-id-proxy-recent.png");
    let unrelated = temp.path().join("other-old.png");
    fs::write(&old, b"old").unwrap();
    fs::write(&recent, b"recent").unwrap();
    fs::write(&unrelated, b"unrelated").unwrap();
    set_age(&old, now, Duration::from_secs(48 * 3_600));
    set_age(&unrelated, now, Duration::from_secs(48 * 3_600));

    let directory = temp.path().join("codex-file-id-proxy-dir");
    fs::create_dir(&directory).unwrap();
    #[cfg(unix)]
    let link = temp.path().join("codex-file-id-proxy-link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&old, &link).unwrap();

    let stats = sweep_temp_dir(temp.path(), now, Duration::from_secs(86_400)).await;
    assert_eq!(stats, codex_file_id_proxy::retention::TempSweepStats { removed: 1, failed: 0 });
    assert!(!old.exists());
    assert!(recent.exists());
    assert!(unrelated.exists());
    assert!(directory.exists());
    #[cfg(unix)]
    assert!(link.is_symlink());
}

#[tokio::test]
async fn retention_failure_is_counted_and_not_returned_as_request_error() {
    let temp = tempfile::tempdir().unwrap();
    let cache = Arc::new(Cache::open(&temp.path().join("cache.sqlite")).await.unwrap());
    cache.put(&key("expired"), "image/png", 10, "file-api-a", 1_000, Some(1_500)).await.unwrap();
    let not_a_directory = temp.path().join("not-a-directory");
    fs::write(&not_a_directory, b"x").unwrap();

    let retention = Retention::new(cache, RetentionConfig {
        sweep_interval: Duration::from_secs(3_600),
        grace_secs: 3_600,
        max_entries: 10_000,
        temp_dir: not_a_directory,
        temp_max_age: Duration::from_secs(86_400),
        batch_size: 100,
    });
    let stats = retention.sweep_at(SystemTime::now()).await;
    assert_eq!(stats.cache.expired_removed, 1);
    assert!(!stats.cache_failed);
    assert!(stats.temp_failed > 0);
}
```

- [x] **Step 2: 运行测试并确认失败**

Run: `cargo test --test cache`

Expected: FAIL，提示缺少 `cache` 模块。

Run: `cargo test --test retention`

Expected: FAIL，提示缺少 `retention` 模块。

- [x] **Step 3: 实现最小权限 SQLite 和单飞**

`Cache::open` 必须：

1. 创建父目录并把目录权限设为 `0700`。
2. 用 `OpenOptions::new().create(true).append(true).mode(0o600)` 预创建数据库文件。
3. 通过 `tokio_rusqlite::Connection::open(path).await` 打开。
4. 执行建表与索引 SQL；新库直接得到版本 `1` 的完整结构：

```sql
CREATE TABLE IF NOT EXISTS files (
  content_sha256 TEXT NOT NULL,
  protocol TEXT NOT NULL,
  endpoint TEXT NOT NULL,
  credential_scope TEXT NOT NULL,
  media_type TEXT NOT NULL,
  byte_len INTEGER NOT NULL,
  file_id TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER,
  last_used_at INTEGER NOT NULL,
  PRIMARY KEY (content_sha256, protocol, endpoint, credential_scope)
);
CREATE INDEX IF NOT EXISTS files_expires_at ON files(expires_at);
```

5. 在一个事务中完成迁移收尾：读取 `PRAGMA user_version`；若旧 `files` 表缺少 `last_used_at`，执行 `ALTER TABLE files ADD COLUMN last_used_at INTEGER NOT NULL DEFAULT 0`，再用 `UPDATE files SET last_used_at = created_at` 回填；最后写入 `PRAGMA user_version = 1`。迁移失败时回滚，不得把半迁移数据库标记为版本 `1`。
6. 确认 `last_used_at` 已存在后执行 `CREATE INDEX IF NOT EXISTS files_last_used_at ON files(last_used_at, created_at)`，保证旧库和新库使用同一索引。

`put` 必须使用 `INSERT ... ON CONFLICT ... DO UPDATE` 刷新全部可变字段，并把 `last_used_at` 初始化为 `created_at`。`get_fresh(key, now, refresh_margin)` 在同一个 `tokio_rusqlite::Connection::call` 事务中先查询、命中后更新 `last_used_at`；因此缓存命中是原子“读取并触碰”，过期记录绝不被触碰。查询条件为：

```sql
SELECT file_id, byte_len, media_type, created_at, expires_at, last_used_at
FROM files
WHERE content_sha256 = ?1 AND protocol = ?2 AND endpoint = ?3 AND credential_scope = ?4
  AND (expires_at IS NULL OR expires_at - ?5 > ?6)
```

命中后的触碰语句只更新主键匹配的单行：

```sql
UPDATE files SET last_used_at = ?5
WHERE content_sha256 = ?1 AND protocol = ?2 AND endpoint = ?3 AND credential_scope = ?4;
```

`last_used_at` 只用于本地 LRU 淘汰，不得发送到上游，也不得进入日志。

缓存公开接口固定为：

```rust
use std::{future::Future, path::Path, sync::{Arc, Mutex}, collections::HashMap};
use tokio::sync::watch;
use crate::files_api::{FilesApiError, UploadedFile};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CacheKey {
    pub content_sha256: String,
    pub protocol: String,
    pub endpoint: String,
    pub credential_scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedFile {
    pub file_id: String,
    pub byte_len: u64,
    pub media_type: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub last_used_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheStats {
    pub entries: usize,
    pub expiring_soon: usize,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheSweepStats {
    pub expired_removed: usize,
    pub capacity_removed: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("cache database failure")]
    Database(#[from] tokio_rusqlite::Error),
    #[error("cache upload failed")]
    Upload(#[from] FilesApiError),
    #[error("uploaded byte count does not match the decoded image")]
    ByteCountMismatch,
    #[error("cache entry missing immediately after insertion")]
    MissingAfterInsert,
    #[error("cache flight lock poisoned")]
    Poisoned,
}

pub struct Cache {
    connection: tokio_rusqlite::Connection,
    flights: Arc<Mutex<HashMap<CacheKey, watch::Sender<u64>>>>,
}

impl Cache {
    pub async fn open(path: &Path) -> Result<Self, CacheError>;
    pub async fn get_fresh(&self, key: &CacheKey, now: i64, refresh_margin: i64) -> Result<Option<CachedFile>, CacheError>;
    pub async fn put(&self, key: &CacheKey, media_type: &str, byte_len: u64, file_id: &str, created_at: i64, expires_at: Option<i64>) -> Result<(), CacheError>;
    pub async fn invalidate(&self, key: &CacheKey) -> Result<(), CacheError>;
    pub async fn stats(&self, now: i64, refresh_margin: i64) -> Result<CacheStats, CacheError>;
    pub async fn clear(&self) -> Result<usize, CacheError>;
    pub async fn sweep_expired(&self, now: i64, grace_secs: i64, batch_size: usize) -> Result<usize, CacheError>;
    pub async fn evict_to_limit(&self, max_entries: usize, batch_size: usize) -> Result<usize, CacheError>;
    pub async fn sweep(&self, now: i64, grace_secs: i64, max_entries: usize, batch_size: usize) -> Result<CacheSweepStats, CacheError>;
    pub async fn get_or_upload<F, Fut>(
        self: &Arc<Self>,
        key: CacheKey,
        now: i64,
        refresh_margin: i64,
        media_type: &str,
        byte_len: u64,
        ttl: i64,
        upload: F,
    ) -> Result<CachedFile, CacheError>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<UploadedFile, FilesApiError>>;
}
```

`get_or_upload` 的单飞实现骨架如下。`std::sync::Mutex` 只用于同步查找和插入 flight，任何锁都在 `await` 前释放：

```rust
loop {
    if let Some(cached) = self.get_fresh(&key, now, refresh_margin).await? {
        return Ok(cached);
    }

    let waiter = {
        let mut flights = self.flights.lock().map_err(|_| CacheError::Poisoned)?;
        match flights.entry(key.clone()) {
            std::collections::hash_map::Entry::Occupied(entry) => Some(entry.get().subscribe()),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let (sender, _receiver) = watch::channel(0_u64);
                entry.insert(sender);
                None
            }
        }
    };

    if let Some(mut receiver) = waiter {
        let _ = receiver.changed().await;
        continue;
    }

    let leader = self.flights.lock().map_err(|_| CacheError::Poisoned)?
        .get(&key).cloned().ok_or(CacheError::MissingAfterInsert)?;
    let guard = FlightGuard { cache: self, key: key.clone(), leader, armed: true };
    let uploaded = match upload().await {
        Ok(uploaded) if uploaded.byte_len == byte_len => uploaded,
        Ok(_) => return Err(CacheError::ByteCountMismatch),
        Err(error) => return Err(CacheError::Upload(error)),
    };
    let expires_at = uploaded.expires_at.or_else(|| now.checked_add(ttl));
    self.put(&key, media_type, uploaded.byte_len, &uploaded.file_id, uploaded.created_at, expires_at).await?;
    let cached = self.get_fresh(&key, now, refresh_margin).await?;
    guard.finish();
    return cached.ok_or(CacheError::MissingAfterInsert);
}
```

`FlightGuard` 必须持有 leader 的 `watch::Sender<u64>`，并用 `armed: bool` 保证清理恰好执行一次：

```rust
struct FlightGuard<'a> {
    cache: &'a Cache,
    key: CacheKey,
    leader: watch::Sender<u64>,
    armed: bool,
}

impl FlightGuard<'_> {
    fn finish(mut self) { self.release(); }

    fn release(&mut self) {
        if !self.armed { return; }
        self.armed = false;
        self.leader.send_modify(|generation| *generation = generation.wrapping_add(1));
        if let Ok(mut flights) = self.cache.flights.lock() {
            flights.remove(&self.key);
        }
    }
}

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) { self.release(); }
}
```

`finish()` 取 `self`，`Drop` 仍会执行，但 `armed` 已为 `false`，因此清理只发生一次且不会 panic。先 `send` 再移除 map：等待者持有 `watch::Receiver`，即使通知发生在 `changed().await` 之前，`watch` 的版本号也能让它立即返回并被唤醒；被唤醒后重新查询缓存，若仍为空则自己成为新 leader 并执行上传闭包。leader 成功、返回错误、被取消或 panic 时都会走同一清理路径。不要用异步锁保护 flight map，也不要在持有 `std::sync::MutexGuard` 时执行 `await`。

过期与容量清理必须使用有界批处理，避免一次清扫长期占用 SQLite 连接：

- `sweep_expired(now, grace, batch_size)` 只执行一批删除，返回本批删除行数。SQL 使用 `expires_at IS NOT NULL AND expires_at + ?grace < ?now`，并以 `expires_at` 排序；`rowid IN (SELECT ... LIMIT ?batch_size)` 同时兼容现代 SQLite 且不依赖 `DELETE ... LIMIT` 编译选项。
- `evict_to_limit(max_entries, batch_size)` 反复查询条目数；超过上限时按 `last_used_at ASC, created_at ASC, content_sha256 ASC` 取最旧的一批删除，直到不超过上限或某批删除数为 0。
- `sweep(now, grace, max_entries, batch_size)` 循环调用 `sweep_expired` 直到返回不足 `batch_size`，再调用 `evict_to_limit`。循环最多执行 `MAX_SWEEP_BATCHES = 1024` 批，防止持续写入或异常时钟导致后台任务不退出；返回 `CacheSweepStats` 统计两类删除数，不返回任何键或 `file_id`。

`stats` 只返回 `entries`、`expiring_soon`、`bytes` 三个聚合字段；`clear` 执行 `DELETE FROM files`。不输出任何 `file_id` 或摘要。

新增 `src/retention.rs`，负责组合缓存清扫和临时目录清扫：

```rust
use std::{path::PathBuf, sync::Arc, time::{Duration, SystemTime, UNIX_EPOCH}};
use tokio::sync::watch;
use crate::cache::{Cache, CacheSweepStats};

#[derive(Debug, Clone)]
pub struct RetentionConfig {
    pub sweep_interval: Duration,
    pub grace_secs: i64,
    pub max_entries: usize,
    pub temp_dir: PathBuf,
    pub temp_max_age: Duration,
    pub batch_size: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TempSweepStats {
    pub removed: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RetentionStats {
    pub cache: CacheSweepStats,
    pub cache_failed: bool,
    pub temp_removed: usize,
    pub temp_failed: usize,
}

pub struct Retention {
    cache: Arc<Cache>,
    config: RetentionConfig,
}

impl Retention {
    pub fn new(cache: Arc<Cache>, config: RetentionConfig) -> Self;
    pub async fn sweep_once(&self) -> RetentionStats;
    pub async fn sweep_at(&self, now: SystemTime) -> RetentionStats;
    pub async fn run(self: Arc<Self>, shutdown: watch::Receiver<bool>);
}
```

`sweep_at` 的失败语义固定为“记录并继续”：缓存清扫出错时把 `cache_failed` 置为 `true`，仍继续尝试临时目录清扫；临时目录扫描或单个删除失败时累计 `temp_failed`，不影响缓存结果，也不向模型请求路径返回错误。日志只能写 `sweep_component=cache|temp`、`error_kind=sqlite|io|permission|unknown` 和计数，禁止写完整路径、文件名或数据库错误正文。

`sweep_temp_dir(dir, now, max_age)` 是唯一的临时文件删除入口，必须逐项执行以下判定：

1. 只读取 `dir` 的一层目录项，不递归进入子目录。
2. 文件名必须是合法 UTF-8 且以 `codex-file-id-proxy-` 开头。
3. 使用 `symlink_metadata` 判断类型，只有 `is_file()` 的普通文件可删除；符号链接、目录、设备文件和其他特殊文件全部跳过。
4. 修改时间必须可读取，且 `now.duration_since(modified) > max_age`；无法读取时间时累计失败并跳过。
5. 删除失败只累计 `failed` 并继续处理下一个目录项。

`Retention::run` 使用 `tokio::time::interval_at(Instant::now() + sweep_interval, sweep_interval)`，设置 `MissedTickBehavior::Skip`，并用 `tokio::select!` 同时等待周期 tick 和 `watch::Receiver<bool>` 的关闭信号。启动阶段的第一次清扫由 `main.rs` 在开始监听前显式 `await`，不能用 interval 的立即首 tick 代替。

- [x] **Step 4: 运行缓存测试**

Run: `cargo test --test cache`

Expected: PASS，所有缓存测试通过。

Run: `cargo test --test retention`

Expected: PASS；过期宽限、LRU、批删、临时文件前缀/类型过滤和失败隔离测试通过。

Run: `cargo test --test cache concurrent_requests_share_one_upload -v`

Expected: PASS；上传计数器为 1。

- [x] **Step 5: 接入 CLI 缓存子命令**

`src/cli.rs` 使用 Clap：

```rust
#[derive(clap::Subcommand, Debug)]
pub enum CacheCommand {
    Stats,
    Clear,
    Sweep,
}

#[derive(clap::Subcommand, Debug)]
pub enum Command {
    Run,
    CheckConfig,
    Cache { #[command(subcommand)] command: CacheCommand },
}
```

`cache stats` 打印 `entries=… expiring_soon=… bytes=…`；`cache clear` 打印 `entries_removed=…`；`cache sweep` 调用 `Retention::sweep_once()` 并只打印 `expired_removed=… capacity_removed=… temp_removed=… temp_failed=… cache_failed=…`。`main.rs` 先解析 CLI，再加载配置；`run` 调用服务器，`check-config` 打印脱敏摘要，`cache` 只打开 SQLite 并执行对应命令。

`run` 的启动顺序固定为：

1. 创建 `Cache` 和 `Retention`。
2. 在绑定监听端口前 `await Retention::sweep_once()`；该调用不得因缓存或临时目录失败而阻止启动。
3. 创建 `watch::channel(false)` 关闭信号，启动 `Retention::run()` 后台任务。
4. 启动 HTTP 服务器；收到 Ctrl-C 或服务器退出信号时发送 `true`，等待后台任务结束，再返回退出码。

启动清扫完成前不得接受模型请求，避免旧缓存元数据被新请求命中。后台任务失败只记录计数类别；代理主循环继续运行。

在 `docs/cache.md` 记录默认值、`files` 表字段（包括 `last_used_at`）、`CACHE_RETENTION_GRACE_SECS` 只延迟物理删除而不延长命中、LRU 淘汰顺序、`stats`/`clear`/`sweep` 命令和删除缓存后的重新上传行为。在 `docs/operations.md` 记录启动清扫、周期清扫、临时目录前缀 `codex-file-id-proxy-`、安全时限、符号链接/目录跳过、日志字段和故障处理。README 的配置表同步加入四个保留策略变量。

Run: `cargo run -- cache stats`，Expected: 输出仅包含三个聚合字段。

Run: `cargo run -- cache sweep`，Expected: 输出五个聚合字段，不包含路径、文件名、`file_id` 或摘要。

Run: `cargo test --test cache --test retention && cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings`

Expected: PASS。

---

### Task 8: 请求编排、file_id 替换、整请求回退与失效重试

**Files:**
- Modify: `src/proxy.rs`
- Modify: `src/state.rs`
- Modify: `src/http_io.rs`
- Create: `tests/proxy_integration.rs`

**Interfaces:**
- Consumes: `Config`、`Cache`、`FilesClient`、`take_images`、`apply_file_id`、`decode_image`、`spool_body`、`write_json_temp`。
- Produces: `ProxyDependencies { config: Arc<Config>, cache: Arc<Cache>, files: FilesClient, credential_scope: String }`、`FileBinding { key: CacheKey, file_id: String, image_index: usize }`、`PreparedRequest { body: NamedTempFile, bindings: Vec<FileBinding>, images: Vec<DecodedImage>, rewritten: bool }`、`prepare_request(SpooledBody, Option<&str>, &ProxyDependencies) -> Result<PreparedRequest, ProxyError>`、`send_prepared(&reqwest::Client, reqwest::Method, Url, HeaderMap, &PreparedRequest) -> Result<reqwest::Response, ProxyError>`、`handle_stale_file_id(...) -> Result<reqwest::Response, ProxyError>`。

- [x] **Step 1: 写成功改写、缓存命中与回退测试**

`tests/proxy_integration.rs` 使用两个 Axum mock：

- Files API：统计调用次数，返回 `file-api-{n}`；测试图片为 1 字节，响应固定 `bytes=1`。
- Model 上游：读取 JSON，断言成功路径中不存在 `data:image/`，并提取所有 `file_id`；返回 SSE。

```rust
mod common;

use std::{
    sync::{atomic::{AtomicUsize, Ordering}, Arc},
    time::Duration,
};
use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Router,
};
use codex_file_id_proxy::{
    cache::Cache,
    config::Config,
    error::ProxyError,
    files_api::FilesClient,
    http_io::{spool_body, SpooledBody},
    proxy::{prepare_request, send_prepared, PreparedRequest, ProxyDependencies},
};
use secrecy::SecretString;
use serde_json::{json, Value};
use tokio::sync::Mutex;

const SSE: &str = "event: response.output_text.delta\ndata: {\"delta\":\"ok\"}\n\nevent: response.completed\ndata: {}\n\n";

struct FilesState {
    calls: AtomicUsize,
    fail_at: usize,
}

async fn upload(State(state): State<Arc<FilesState>>, _headers: HeaderMap, _body: Bytes) -> Response {
    let call = state.calls.fetch_add(1, Ordering::SeqCst) + 1;
    if call == state.fail_at {
        return (StatusCode::INTERNAL_SERVER_ERROR, "upload failed").into_response();
    }
    (
        StatusCode::OK,
        [("content-type", "application/json")],
        format!(r#"{{"id":"file-api-{call}","object":"file","bytes":1,"created_at":1,"filename":"image.png","purpose":"user_data","expires_at":86401}}"#),
    )
        .into_response()
}

#[derive(Default)]
struct ModelState {
    hits: AtomicUsize,
    bodies: Mutex<Vec<Value>>,
}

async fn model(State(state): State<Arc<ModelState>>, _headers: HeaderMap, body: Bytes) -> Response {
    state.hits.fetch_add(1, Ordering::SeqCst);
    let value: Value = serde_json::from_slice(&body).unwrap();
    state.bodies.lock().await.push(value);
    (StatusCode::OK, [("content-type", "text/event-stream")], SSE).into_response()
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
        let temp = tempfile::tempdir().unwrap();
        let files = Arc::new(FilesState { calls: AtomicUsize::new(0), fail_at });
        let model = Arc::new(ModelState::default());
        let files_server = common::spawn(
            Router::new()
                .route("/files", post(upload))
                .with_state(files.clone()),
        )
        .await;
        let model_server = common::spawn(
            Router::new()
                .route("/v1/responses", post(model))
                .with_state(model.clone()),
        )
        .await;
        let config = Config {
            upstream_base: model_server.url.clone(),
            files_api_url: files_server.url.join("files").unwrap(),
            cache_path: temp.path().join("cache.sqlite"),
            temp_dir: temp.path().to_owned(),
            max_request_bytes,
            upload_retries: 0,
            upload_retry_backoff_ms: 1,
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
        Self { temp, deps, files, model, _files_server: files_server, _model_server: model_server }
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
    spool_body(Body::from(body), harness.temp.path(), 4096).await.unwrap()
}

async fn send(harness: &Harness, prepared: &PreparedRequest) -> (StatusCode, String) {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    let response = send_prepared(
        &reqwest::Client::new(),
        reqwest::Method::POST,
        harness.deps.config.upstream_base.join("v1/responses").unwrap(),
        headers,
        prepared,
    )
    .await
    .unwrap();
    let status = response.status();
    (status, response.text().await.unwrap())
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
    let (status, text) = send(&harness, &prepared).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text, SSE);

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
    let _ = send(&harness, &first).await;
    let second = prepare_request(
        spool_json(&one_image_request("AA=="), &harness).await,
        Some("application/json"),
        &harness.deps,
    )
    .await
    .unwrap();
    let _ = send(&harness, &second).await;

    assert_eq!(harness.files.calls.load(Ordering::SeqCst), 1);
    let bodies = harness.model.bodies.lock().await;
    assert_eq!(bodies.len(), 2);
    assert!(bodies.iter().all(|body| body.to_string().contains("file-api-1")));
    assert!(bodies.iter().all(|body| !body.to_string().contains("data:image")));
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
    let (status, _) = send(&harness, &prepared).await;
    assert_eq!(status, StatusCode::OK);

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
    let _ = send(&harness, &prepared).await;

    let bodies = harness.model.bodies.lock().await;
    let body_text = bodies[0].to_string();
    assert_eq!(body_text.matches("data:image/png;base64,").count(), 2);
    assert!(!body_text.contains("file-api-"));
    assert_eq!(harness.files.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn oversized_fallback_is_rejected_before_upstream() {
    let harness = Harness::new(0, 64).await;
    let original = spool_body(
        Body::from(vec![b'x'; 128]),
        harness.temp.path(),
        4096,
    )
    .await
    .unwrap();
    let error = prepare_request(original, Some("application/json"), &harness.deps)
        .await
        .unwrap_err();

    assert!(matches!(error, ProxyError::RequestTooLarge));
    assert_eq!(harness.model.hits.load(Ordering::SeqCst), 0);
    assert_eq!(harness.files.calls.load(Ordering::SeqCst), 0);
}
```

- [x] **Step 2: 运行测试并确认失败**

Run: `cargo test --test proxy_integration`

Expected: FAIL，当前代理尚未执行图片改写或回退。

- [x] **Step 3: 实现请求编排状态机**

先把 `ProxyState` 与 `ProxyDependencies` 合并成一个所有权关系，避免两份 `Config` 或两套客户端：

```rust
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
    pub async fn new(config: Config, api_key: secrecy::SecretString) -> Result<Arc<Self>, ProxyError> {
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
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| ProxyError::UpstreamUnavailable)?;
        Ok(Arc::new(Self { deps, http }))
    }

    pub fn config(&self) -> &Config { &self.deps.config }
}
```

`serve`/`main` 负责从 `config.api_key_env` 读取 `SecretString` 并传入；测试显式传入 `SecretString::from("sk-test")`，不依赖进程环境变量。`CacheError` 需要能转换为 `ProxyError::CacheFailed`，转换时只保留类别，不携带 SQL、`file_id` 或路径。Task 3 的 `ProxyState { config, http }` 至此被替换；所有读取 `state.config` 的位置统一改为 `state.config()`，Task 3 测试的构造统一改为 `ProxyState::new(config, SecretString::from("sk-test")).await`。注意 `api_key` 在构造 `FilesClient` 与计算摘要后即被释放，`ProxyState`、缓存和日志都不保存明文 Key。

`proxy_request` 的执行顺序固定为：

1. 生成请求 ID，记录开始时间。
2. `spool_body` 将完整原始请求体写入临时文件；超过 `max_request_bytes` 返回 413。
3. 读取 Content-Type；非 JSON 直接发送原始文件。
4. 在 `spawn_blocking` 中从原始文件反序列化为 `Value`；失败时记录安全警告并发送原始文件。
5. `take_images` 收集并移除 base64；超过预算返回 413。
6. 对每张图片顺序执行 `decode_image`；累计解码字节数，超限返回 413。
7. 逐张执行 `cache.get_or_upload`，上传闭包调用 `FilesClient::upload`；成功后对 `Value` 执行 `apply_file_id` 并保存 `FileBinding { key, file_id }`。
8. 全部成功后 `write_json_temp` 写入改写请求。
9. 发送改写请求；若任一上传失败，删除改写状态并使用原始文件发送。
10. 发送前确认原始回退请求的 `len <= max_request_bytes`；否则返回 413。

上传时使用的 `CacheKey`：

```rust
CacheKey {
    content_sha256: decoded.sha256.clone(),
    protocol: "openai-responses-v1".to_owned(),
    endpoint: state.config.upstream_base.as_str().to_owned(),
    credential_scope: api_key_digest(&api_key),
}
```

上传闭包只在上传成功后 `cache.put`；失败路径不得写缓存。

- [x] **Step 4: 实现流式发送与失效重试**

`send_prepared` 使用 `tokio::fs::File::open(temp.path())`、`tokio_util::io::ReaderStream` 和 `reqwest::Body::wrap_stream`，并设置正确的 `content-length`。响应使用 `Body::from_stream(response.bytes_stream())`。

失效重试只允许一次，条件同时满足：

- 初始响应状态为 400 或 404。
- 错误体最多读取 `max_error_body_bytes`，没有超过上限。
- 错误体转小写后同时包含 `file_id` 和以下任一标记：`invalid`、`expired`、`not found`、`does not exist`、`不存在`、`失效`。

满足时：

1. 对本次 `bindings` 中每个 key 执行 `cache.invalidate`。
2. 复用已解码的 `DecodedImage` 重新上传，不重复解码。
3. 重新写入改写请求并发送一次。
4. 第二次响应无论成败都直接返回，不再重试。

如果错误体超过上限或没有明确失效标记，按普通上游响应返回，不重试。

- [x] **Step 5: 运行集成测试**

Run: `cargo test --test proxy_integration`

Expected: PASS，5 个测试通过。

Run: `cargo test --test proxy_integration second_turn_reuses_file_id -v`

Expected: PASS；第二次请求体大小低于第一次的 10%，且 Files API 总调用数为 1。

Run: `cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings && git diff --check`

Expected: PASS。

---

### Task 9: 安全日志、威胁模型和 ECC 安全审查

**Files:**
- Create: `src/observability.rs`
- Create: `tests/observability.rs`
- Create: `SECURITY.md`
- Modify: `src/proxy.rs`
- Modify: `src/files_api.rs`
- Modify: `src/error.rs`

**Interfaces:**
- Consumes: 请求 ID、状态码、错误类别、摘要前缀、耗时和计数。
- Produces: `RequestLog { request_id, status, error_code, image_count, image_bytes, uploads, cache_hits, fallback, elapsed_ms }`、`safe_digest_prefix(&str) -> &str`、`redacted_error_fields`。

- [x] **Step 1: 写脱敏测试**

在 `tests/observability.rs` 写：

```rust
use codex_file_id_proxy::observability::{
    log_request, redact_error_fields, safe_digest_prefix, RequestLog,
};
use tracing_test::{logs_contain, traced_test};

fn sample_log() -> RequestLog {
    RequestLog {
        request_id: "req-1".into(),
        status: 200,
        error_code: None,
        image_count: 2,
        image_bytes: 1234,
        uploads: 1,
        cache_hits: 1,
        fallback: false,
        elapsed_ms: 42,
    }
}

#[test]
fn digest_prefix_is_short_and_stable() {
    assert_eq!(safe_digest_prefix("0123456789abcdef"), "01234567");
    assert_eq!(safe_digest_prefix("abc"), "abc");
}

#[test]
fn request_log_contains_only_aggregate_fields() {
    let text = sample_log().to_safe_line();
    assert!(text.contains("request_id=req-1"));
    assert!(text.contains("uploads=1"));
    assert!(!text.contains("sk-"));
    assert!(!text.contains("data:image"));
}

#[traced_test]
#[test]
fn emitted_log_never_contains_secret_material() {
    log_request(&sample_log());
    assert!(logs_contain("request_id=req-1"));
    assert!(logs_contain("uploads=1"));
    assert!(logs_contain("fallback=false"));
    assert!(!logs_contain("sk-should-not-appear"));
    assert!(!logs_contain("data:image"));
    assert!(!logs_contain("Bearer "));
}

#[test]
fn redacted_fields_drop_query_values_and_header_values() {
    let text = redact_error_fields(
        "https://api.deepseek.com/files?token=sk-should-not-appear",
        &[
            ("authorization", "Bearer sk-should-not-appear"),
            ("content-type", "application/json"),
        ],
    );
    assert!(text.starts_with("https://api.deepseek.com/files"));
    assert!(!text.contains("token="));
    assert!(!text.contains("sk-should-not-appear"));
    assert!(text.contains("authorization=[redacted]"));
    assert!(text.contains("content-type=[redacted]"));
}
```

- [x] **Step 2: 运行测试并确认失败**

Run: `cargo test --test observability`

Expected: FAIL，提示缺少 `observability` 模块。

- [x] **Step 3: 实现结构化安全日志**

`RequestLog::to_safe_line` 只拼接固定字段，禁止实现 `Debug` 或 `Serialize` 时加入任意请求内容。图片标识只允许 8 位 SHA-256 前缀。所有上传错误记录为 `error=upload_failed status=… category=… digest=… elapsed_ms=…`，不记录响应体、URL 查询、cookie、authorization 或文件路径。

```rust
pub fn safe_digest_prefix(value: &str) -> &str {
    value.char_indices().nth(8).map_or(value, |(index, _)| &value[..index])
}

impl RequestLog {
    pub fn to_safe_line(&self) -> String {
        format!(
            "request_id={} status={} error={} images={} image_bytes={} uploads={} cache_hits={} fallback={} elapsed_ms={}",
            self.request_id,
            self.status,
            self.error_code.unwrap_or("-"),
            self.image_count,
            self.image_bytes,
            self.uploads,
            self.cache_hits,
            self.fallback,
            self.elapsed_ms,
        )
    }
}

pub fn log_request(log: &RequestLog) {
    tracing::info!(
        target: "codex_file_id_proxy::request",
        request_id = %log.request_id,
        status = log.status,
        error_code = log.error_code.unwrap_or("-"),
        image_count = log.image_count,
        image_bytes = log.image_bytes,
        uploads = log.uploads,
        cache_hits = log.cache_hits,
        fallback = log.fallback,
        elapsed_ms = log.elapsed_ms,
        "request completed"
    );
}

pub fn redact_error_fields(url: &str, headers: &[(&str, &str)]) -> String {
    let mut output = match url::Url::parse(url) {
        Ok(parsed) => format!(
            "{}://{}{}",
            parsed.scheme(),
            parsed.host_str().unwrap_or("-"),
            parsed.path()
        ),
        Err(_) => "<invalid-url>".to_owned(),
    };
    for (name, _value) in headers {
        output.push(' ');
        output.push_str(name);
        output.push_str("=[redacted]");
    }
    output
}
```

代理入口在最外层使用 `tracing::info!` 记录一次 `RequestLog`。禁止在循环内打印完整 URL、头部和 JSON。

- [x] **Step 4: 编写威胁模型并与默认配置核对**

`SECURITY.md` 必须覆盖：

- 信任边界：只监听回环地址，本机同用户进程可访问；不承担多租户鉴权。
- 凭据：从 `DEEPSEEK_API_KEY` 读取，不写文件、不进日志、缓存只存 SHA-256 摘要。
- 重定向：Reqwest 固定 `Policy::none()`，避免凭据转发到未配置主机。
- SSRF：上游和 Files API 地址来自本机配置；不接受请求中的目标 URL 改变出口；Files API 只接受配置端点。
- 临时文件：位于配置临时目录，文件名前缀固定，权限继承当前用户，成功、失败、取消路径由 RAII 清理。
- SQLite：目录 `0700`，文件 `0600`，只保存摘要和 `file_id`。
- 日志：API Key、base64、完整请求体、完整错误响应禁止记录。
- 已知限制：首版只支持 OpenAI Responses 图片结构；Files API 文件失效识别依赖上游错误文本。

- [x] **Step 5: 执行 ECC 安全审查并修复发现**

调用 `ecc:security-review`，审查范围限定为 `src/`、`tests/`、`SECURITY.md` 和 `.gitignore`。把发现逐项加入任务列表，修复后重新运行：

Run: `cargo test --all-features`

Expected: PASS；安全审查中的高、中风险项均为 0，较低风险项有明确接受理由。

Run: `cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings`

Expected: PASS。

---

### Task 10: 协议、运维、Files API、缓存和 README 文档

**Files:**
- Create: `docs/protocol.md`
- Create: `docs/files-api.md`
- Modify: `docs/operations.md`
- Modify: `docs/cache.md`
- Modify: `README.md`

**Interfaces:**
- Consumes: 已实现的行为、默认配置和测试夹具。
- Produces: 可从零启动和回滚的操作文档；协议改写示例；资源预算调优说明。

每份文档按以下一级/二级标题成型，正文必须写清命令、默认值和失败处理，不允许只留标题或 TODO：

- `README.md`：快速开始、工作方式、配置、验证、故障排查、安全与限制、回滚。
- `docs/protocol.md`：支持的请求形态、改写算法、缓存键、回退规则、非目标、夹具映射。
- `docs/operations.md`：环境变量、磁盘与临时目录、资源预算、启动与停止、监控、故障处理。
- `docs/files-api.md`：端点与表单、响应校验、重试矩阵、失效识别、凭据来源。
- `docs/cache.md`：表结构、键组成、TTL 与刷新、单飞、权限、`stats`/`clear`/`sweep`、自动清理与回滚。
- `SECURITY.md`：信任边界、威胁模型、凭据、SSRF/重定向、临时文件、日志、已知限制。

- [x] **Step 1: 写协议文档并绑定夹具**

`docs/protocol.md` 必须给出真实改写前后示例：

改写前：

```json
{"type":"input_image","image_url":"data:image/png;base64,iVBORw0KGgo="}
```

改写后：

```json
{"type":"input_image","file_id":"file-api-..."}
```

并记录：

- 支持的结构只有 `input_image.image_url` 字符串和 `input_image.image_url.url` 字符串。
- 非 base64、非图片 MIME、已有 `file_id`、Chat Completions 的其他图片形式首版不改写。
- `function_call`、`function_call_output`、`reasoning_text` 和未知字段原样保留。
- 任一图片失败整请求回退。
- 文档中的示例必须对应 `protocol_rewrite` 测试夹具。

- [x] **Step 2: 写运维和资源文档**

`docs/operations.md` 至少包含：

- 所有环境变量、默认值、合法范围和零值拒绝规则。
- 临时目录要求、磁盘空间估算、权限和清理方法。
- 48 MiB 请求、32 MiB 单图、32 MiB 总图片、32 张图片预算的计算方法。
- 峰值 RSS 测量命令和通过阈值：`8 × 4 MiB` 图片、单轮请求，峰值 RSS 不超过 256 MiB。
- 上传并发调优：先保持 2，只有在 Files API 明确允许更高并发且 RSS 测试通过时提高。
- 413、502、504、上传失败和缓存锁定的排查路径。

- [x] **Step 3: 写 Files API 和缓存文档**

`docs/files-api.md` 记录：

- `POST https://api.deepseek.com/files`、`multipart/form-data`、`purpose=user_data`、`expires_after[anchor]=created_at`、`expires_after[seconds]=86400`。
- `file-api-...` 标识、字节数和有效期校验。
- 401 不重试；429、500、502、503、504 和连接/超时按配置重试一次。
- 凭据只来自环境变量。

`docs/cache.md` 记录：

- 缓存键四个组成部分：内容 SHA-256、协议版本、上游端点、凭据摘要。
- 表字段和明确不保存的数据。
- 权限、保留策略、过期刷新余量、失效重试一次。
- `last_used_at` 只用于本地 LRU 淘汰；宽限期只延迟物理删除，不延长缓存命中。
- 启动清扫、周期清扫、容量上限、临时文件前缀和安全时限。
- `cache stats`、`cache clear`、`cache sweep` 的用法、输出字段和回滚方法。

- [x] **Step 4: 完成 README 从零启动流程**

README 必须包含：

1. 前置条件：Rust 1.96、DeepSeek API Key、本机回环端口。
2. `cargo build --release --locked`。
3. 设置 `DEEPSEEK_API_KEY` 并启动代理。
4. 把 Codex 上游地址指向 `http://127.0.0.1:8787` 的示例。
5. 发送普通文本请求、带图请求、验证 Files API 调用和缓存命中的方法。
6. `cache stats`、`cache clear`、`cache sweep`、自动清理配置和回滚到直连上游的步骤。
7. 413、SSE 中断、thinking 400、上传失败的故障排查。
8. 安全边界和已知限制链接到 `SECURITY.md`。

- [x] **Step 5: 按文档执行一次并校验链接与命令**

Run: `cargo run -- --check-config`

Expected: 输出脱敏配置，退出码 0。

Run: `rg -n '待补充|稍后实现|尚未填写' README.md docs/protocol.md docs/operations.md docs/files-api.md docs/cache.md SECURITY.md`

Expected: 无输出，退出码 1。

Run: `cargo test --all-features`

Expected: PASS；文档中的夹具测试全部通过。

---

### Task 11: 两轮 file_id、工具调用、thinking 与 SSE 端到端测试

**Files:**
- Create: `tests/end_to_end.rs`
- Create: `tests/fixtures/responses_thinking_tools.json`
- Create: `tests/fixtures/responses_with_image.json`
- Create: `tests/fixtures/responses_multi_image.json`

**Interfaces:**
- Consumes: 完整 `build_router`、SQLite 缓存、Files API mock、模型上游 mock。
- Produces: 两轮重放、请求体缩小、工具/思考/SSE 保真证据。

- [x] **Step 1: 写两轮重放测试**

`tests/end_to_end.rs` 使用真实路由器、真实 SQLite 缓存和两个 Axum mock。图片内容由测试生成：`make_image(seed)` 返回 8192 字节的确定性字节，`data_uri(seed)` 返回对应 base64；夹具中的 `__IMAGE_DATA_URI__` 等占位符在读取后替换，避免把大段 base64 写进仓库。

```rust
mod common;

use std::sync::{atomic::{AtomicUsize, Ordering}, Arc};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Router,
};
use base64::Engine;
use codex_file_id_proxy::{config::Config, server::build_router, state::ProxyState};
use secrecy::SecretString;
use serde_json::Value;
use tokio::sync::Mutex;

const SSE: &str = "event: response.output_text.delta\ndata: {\"delta\":\"ok\"}\n\nevent: response.completed\ndata: {}\n\n";
const IMAGE_BYTES: usize = 8192;

fn make_image(seed: u8) -> Vec<u8> {
    (0..IMAGE_BYTES).map(|index| seed.wrapping_add((index % 251) as u8)).collect()
}

fn data_uri(seed: u8) -> String {
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(make_image(seed)))
}

fn load_fixture(name: &str, replacements: &[(&str, &str)]) -> (Value, Vec<u8>) {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    let mut text = std::fs::read_to_string(path).unwrap();
    for (placeholder, value) in replacements {
        text = text.replace(*placeholder, value);
    }
    let value: Value = serde_json::from_str(&text).unwrap();
    let raw = serde_json::to_vec(&value).unwrap();
    (value, raw)
}

#[derive(Default)]
struct E2eState {
    upload_calls: AtomicUsize,
    model_bodies: Mutex<Vec<Value>>,
}

async fn upload(State(state): State<Arc<E2eState>>, _headers: HeaderMap, _body: Bytes) -> Response {
    let call = state.upload_calls.fetch_add(1, Ordering::SeqCst) + 1;
    (
        StatusCode::OK,
        [("content-type", "application/json")],
        format!(
            r#"{{"id":"file-api-e2e-{call}","object":"file","bytes":{IMAGE_BYTES},"created_at":1,"filename":"image.png","purpose":"user_data","expires_at":86401}}"#
        ),
    )
        .into_response()
}

async fn model(State(state): State<Arc<E2eState>>, _headers: HeaderMap, body: Bytes) -> Response {
    state.model_bodies.lock().await.push(serde_json::from_slice(&body).unwrap());
    (StatusCode::OK, [("content-type", "text/event-stream")], SSE).into_response()
}

struct E2e {
    state: Arc<E2eState>,
    proxy: common::TestServer,
    _files: common::TestServer,
    _model: common::TestServer,
    _temp: tempfile::TempDir,
}

async fn harness() -> E2e {
    let state = Arc::new(E2eState::default());
    let files = common::spawn(
        Router::new().route("/files", post(upload)).with_state(state.clone()),
    )
    .await;
    let model_server = common::spawn(
        Router::new().route("/v1/responses", post(model)).with_state(state.clone()),
    )
    .await;
    let temp = tempfile::tempdir().unwrap();
    let config = Config {
        upstream_base: model_server.url.clone(),
        files_api_url: files.url.join("files").unwrap(),
        cache_path: temp.path().join("cache.sqlite"),
        temp_dir: temp.path().to_owned(),
        upload_retries: 0,
        ..Config::default()
    };
    let proxy = common::spawn(
        build_router(
            ProxyState::new(config, SecretString::from("sk-test"))
                .await
                .unwrap(),
        ),
    )
    .await;
    E2e { state, proxy, _files: files, _model: model_server, _temp: temp }
}

async fn post_fixture(e2e: &E2e, body: Vec<u8>) -> (StatusCode, String) {
    let response = reqwest::Client::new()
        .post(e2e.proxy.url.join("v1/responses").unwrap())
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    (response.status(), response.text().await.unwrap())
}

#[tokio::test]
async fn two_rounds_replay_file_ids_and_preserve_thinking_tools_sse() {
    let e2e = harness().await;
    let (fixture, original) = load_fixture(
        "responses_thinking_tools.json",
        &[("__IMAGE_DATA_URI__", &data_uri(7))],
    );

    for round in 0..2 {
        let (status, text) = post_fixture(&e2e, original.clone()).await;
        assert_eq!(status, StatusCode::OK, "round {round}");
        assert_eq!(text, SSE, "round {round}");
    }

    assert_eq!(e2e.state.upload_calls.load(Ordering::SeqCst), 1);
    let bodies = e2e.state.model_bodies.lock().await;
    assert_eq!(bodies.len(), 2);
    for (round, body) in bodies.iter().enumerate() {
        let text = body.to_string();
        assert!(!text.contains("data:image"), "round {round}");
        assert_eq!(text.matches("file-api-e2e-1").count(), 2, "round {round}");

        let input = body["input"].as_array().unwrap();
        let original_input = fixture["input"].as_array().unwrap();
        for kind in ["function_call", "function_call_output"] {
            let expected = original_input.iter().find(|value| value["type"] == kind).unwrap();
            let actual = input.iter().find(|value| value["type"] == kind).unwrap();
            assert_eq!(actual, expected, "{kind} round {round}");
        }
        let reasoning = original_input.iter().position(|value| value["type"] == "reasoning").unwrap();
        assert_eq!(input[reasoning], original_input[reasoning], "round {round}");
        assert_eq!(body["unknown_top_level"], fixture["unknown_top_level"], "round {round}");
    }

    let rewritten_first = serde_json::to_vec(&bodies[0]).unwrap().len();
    assert!(
        rewritten_first * 10 < original.len(),
        "rewritten request {rewritten_first} bytes must be below 10% of original {} bytes",
        original.len()
    );
}

#[tokio::test]
async fn multi_image_request_uploads_each_distinct_image_once() {
    let e2e = harness().await;
    let (_, original) = load_fixture(
        "responses_multi_image.json",
        &[
            ("__IMAGE_A__", &data_uri(1)),
            ("__IMAGE_B__", &data_uri(2)),
            ("__IMAGE_C__", &data_uri(3)),
        ],
    );
    let (status, _) = post_fixture(&e2e, original).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(e2e.state.upload_calls.load(Ordering::SeqCst), 3);
    let bodies = e2e.state.model_bodies.lock().await;
    let text = bodies[0].to_string();
    assert!(!text.contains("data:image"));
    for call in 1..=3 {
        assert!(text.contains(&format!("file-api-e2e-{call}")));
    }
}

#[tokio::test]
async fn single_image_fixture_matches_documented_rewrite() {
    let e2e = harness().await;
    let (_, original) = load_fixture(
        "responses_with_image.json",
        &[("__IMAGE_DATA_URI__", &data_uri(9))],
    );
    let (status, _) = post_fixture(&e2e, original).await;
    assert_eq!(status, StatusCode::OK);
    let bodies = e2e.state.model_bodies.lock().await;
    let image = &bodies[0]["input"][0]["content"][1];
    assert_eq!(image["type"], "input_image");
    assert_eq!(image["file_id"], "file-api-e2e-1");
    assert!(image.get("image_url").is_none());
}
```

`tests/fixtures/responses_thinking_tools.json`：

```json
{
  "model": "deepseek-reasoner",
  "stream": true,
  "input": [
    {
      "type": "message",
      "role": "user",
      "content": [
        {"type": "input_text", "text": "描述图片并调用工具"},
        {"type": "input_image", "image_url": "__IMAGE_DATA_URI__"}
      ]
    },
    {
      "type": "function_call",
      "call_id": "call_1",
      "name": "lookup",
      "arguments": "{\"q\":\"x\"}",
      "unknown_call_field": {"keep": true}
    },
    {
      "type": "function_call_output",
      "call_id": "call_1",
      "output": [
        {"type": "input_text", "text": "工具返回结果"},
        {"type": "input_image", "image_url": "__IMAGE_DATA_URI__"}
      ]
    },
    {
      "type": "reasoning",
      "summary": [],
      "content": [{"type": "reasoning_text", "text": "先看图，再调用 lookup。"}],
      "encrypted_content": "keep-me"
    }
  ],
  "tools": [
    {
      "type": "function",
      "name": "lookup",
      "description": "lookup a value",
      "parameters": {"type": "object", "properties": {"q": {"type": "string"}}}
    }
  ],
  "unknown_top_level": {"keep": [1, 2, 3]}
}
```

`tests/fixtures/responses_with_image.json`：

```json
{
  "model": "deepseek-reasoner",
  "stream": true,
  "input": [
    {
      "type": "message",
      "role": "user",
      "content": [
        {"type": "input_text", "text": "这张图是什么？"},
        {"type": "input_image", "image_url": "__IMAGE_DATA_URI__"}
      ]
    }
  ]
}
```

`tests/fixtures/responses_multi_image.json`：

```json
{
  "model": "deepseek-reasoner",
  "stream": true,
  "input": [
    {
      "type": "message",
      "role": "user",
      "content": [
        {"type": "input_text", "text": "比较三张图"},
        {"type": "input_image", "image_url": "__IMAGE_A__"},
        {"type": "input_image", "image_url": "__IMAGE_B__"},
        {"type": "input_image", "image_url": "__IMAGE_C__"}
      ]
    }
  ]
}
```

- [x] **Step 2: 运行测试并确认失败或暴露接线缺口**

Run: `cargo test --test end_to_end -- --nocapture`

Expected: 若夹具缺失、接线不完整或未知字段被删除则 FAIL；修复时不得放宽为字段白名单，也不得删除未知字段。

- [x] **Step 3: 修正缓存作用域和请求重放**

确认两轮请求使用相同 `endpoint`、`protocol`、凭据摘要和原始图片 SHA-256，因此命中同一 SQLite 记录。确认第一轮上传的 `UploadedFile` 在 `cache.put` 之前通过了字节数校验。确认第二轮没有重新解码后上传。

如测试发现 `reasoning_text` 丢失，检查 `take_images` 递归是否只修改图片对象，以及 `write_json_temp` 是否序列化原始 `Value`；禁止在改写阶段新建白名单对象。

- [x] **Step 4: 运行端到端测试和完整测试集**

Run: `cargo test --test end_to_end`

Expected: PASS，3 个测试通过。

Run: `cargo test --all-features`

Expected: PASS。

- [x] **Step 5: 记录可审计证据**

在计划文件末尾的 `Execution Log` 中追加：

```text
Task 11: cargo test --test end_to_end -> PASS
upload_calls=1
first_request_bytes=<测量值>
second_request_bytes=<测量值>
base64_occurrences=0
sse_events=2
multi_image_upload_calls=3
```

同时保留测试输出到交付摘要；不得记录完整请求体或图片内容。

### Task 12: 大请求资源回归和峰值 RSS 门禁

**Files:**
- Create: `examples/mock_upstream.rs`
- Create: `examples/loadgen.rs`
- Create: `scripts/resource-regression.sh`
- Create: `tests/resource_regression.rs`
- Modify: `docs/operations.md`

**Interfaces:**
- Consumes: 发布/调试二进制、Files API mock、模型 mock。
- Produces: 可重复的 `8 × 4 MiB` 图片负载、峰值 RSS 数值、耗时和请求体大小。

- [x] **Step 1: 写资源测试说明和阈值断言**

`tests/resource_regression.rs` 使用 `#[ignore]` 标注需要外部二进制的测试，测试内容负责启动 `scripts/resource-regression.sh` 并读取其 JSON 输出：

```rust
#[test]
#[ignore = "由 scripts/resource-regression.sh 驱动"]
fn peak_rss_stays_under_budget() {
    let output = std::process::Command::new("bash")
        .arg("scripts/resource-regression.sh")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8(output.stdout).unwrap();
    let peak_mib: f64 = text
        .lines()
        .find_map(|line| line.strip_prefix("peak_rss_mib="))
        .unwrap()
        .parse()
        .unwrap();
    assert!(peak_mib <= 256.0, "峰值 RSS 超标: {peak_mib} MiB");
    assert!(text.contains("images=8"));
    assert!(text.contains("image_bytes_per_image=4194304"));
    assert!(text.contains("upstream_base64=0"));
    assert!(text.contains("upstream_file_ids=8"));
}
```

- [x] **Step 2: 运行测试并确认脚本尚不存在**

Run: `cargo test --test resource_regression -- --ignored`

Expected: FAIL，提示找不到 `scripts/resource-regression.sh`。

- [x] **Step 3: 实现 mock 上游和负载生成器**

`examples/mock_upstream.rs` 同时启动 Files API 和模型上游，端口由系统分配，启动后向 stdout 打印两行地址：

```rust
use std::{
    future::IntoFuture,
    io::Write,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Router,
};
use tokio::net::TcpListener;

#[derive(Default)]
struct MockState {
    uploads: AtomicUsize,
}

async fn files(State(state): State<Arc<MockState>>, _headers: HeaderMap, _body: Bytes) -> Response {
    let call = state.uploads.fetch_add(1, Ordering::SeqCst) + 1;
    (
        StatusCode::OK,
        [("content-type", "application/json")],
        format!(
            r#"{{"id":"file-api-load-{call}","object":"file","bytes":4194304,"created_at":1,"filename":"image.png","purpose":"user_data","expires_at":86401}}"#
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
        [("content-type", "application/json")],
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
        .with_state(Arc::new(MockState::default()));
    let model_app = Router::new().route("/v1/responses", post(model));
    tokio::try_join!(
        axum::serve(files_listener, files_app).into_future(),
        axum::serve(model_listener, model_app).into_future(),
    )
    .unwrap();
}
```

`examples/loadgen.rs` 生成 8 个互不相同的 4 MiB 字节块，构造 data URI 并发送到代理，只输出聚合指标：

```rust
use std::time::Instant;

use base64::Engine;
use serde_json::json;

const IMAGE_BYTES: usize = 4 * 1024 * 1024;
const IMAGES: usize = 8;

fn image(seed: u8) -> Vec<u8> {
    (0..IMAGE_BYTES)
        .map(|index| seed.wrapping_add((index % 251) as u8))
        .collect()
}

#[tokio::main]
async fn main() {
    let base = std::env::var("PROXY_URL").unwrap_or_else(|_| "http://127.0.0.1:18787".into());
    let url = format!("{}/v1/responses", base.trim_end_matches('/'));

    let mut content = vec![json!({"type": "input_text", "text": "resource regression"})];
    for seed in 0..IMAGES as u8 {
        let encoded = base64::engine::general_purpose::STANDARD.encode(image(seed));
        content.push(json!({
            "type": "input_image",
            "image_url": format!("data:image/png;base64,{encoded}")
        }));
    }
    let body = serde_json::to_vec(&json!({
        "model": "deepseek-reasoner",
        "stream": false,
        "input": [{"type": "message", "role": "user", "content": content}]
    }))
    .unwrap();
    let request_bytes = body.len();

    let started = Instant::now();
    let mut request = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .unwrap()
        .post(url)
        .header("content-type", "application/json")
        .body(body);
    if let Ok(token) = std::env::var("AUTH_TOKEN") {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    let elapsed_ms = started.elapsed().as_millis();

    println!("request_bytes={request_bytes}");
    println!("images={IMAGES}");
    println!("image_bytes_per_image={IMAGE_BYTES}");
    println!("elapsed_ms={elapsed_ms}");
    println!("status={status}");
    let upstream: serde_json::Value = serde_json::from_str(&text).unwrap();
    let base64 = upstream["base64"].as_u64().unwrap_or(u64::MAX);
    let file_ids = upstream["file_ids"].as_u64().unwrap_or(u64::MAX);
    println!("upstream_base64={base64}");
    println!("upstream_file_ids={file_ids}");
    assert!(status.is_success(), "load request failed: {status} {text}");
}
```

负载生成器不得把原始图片写入仓库；上面的图片只在内存中生成，并在进程退出后释放。

- [x] **Step 4: 编写资源测量脚本**

`scripts/resource-regression.sh` 必须可重复、失败关闭，并在任何退出路径清理子进程和临时目录：

```bash
#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

LISTEN="127.0.0.1:18787"
PROXY_URL="http://${LISTEN}"
BIN="target/debug/codex-file-id-proxy"
MOCK="target/debug/examples/mock_upstream"
LOADGEN="target/debug/examples/loadgen"

tmp="$(mktemp -d /tmp/codex-file-id-proxy-rss.XXXXXX)"
proxy_pid=""
mock_pid=""

cleanup() {
  if [[ -n "$proxy_pid" ]]; then kill "$proxy_pid" 2>/dev/null || true; fi
  if [[ -n "$mock_pid" ]]; then kill "$mock_pid" 2>/dev/null || true; fi
  wait 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT INT TERM

echo "=== 构建 ==="
cargo build --bin codex-file-id-proxy --examples

echo "=== 启动 mock 上游 ==="
"$MOCK" >"$tmp/mock.log" 2>&1 &
mock_pid=$!

FILES_URL=""
MODEL_URL=""
for _ in $(seq 1 100); do
  FILES_URL="$(sed -n 's/^files=//p' "$tmp/mock.log" | head -1)"
  MODEL_URL="$(sed -n 's/^model=//p' "$tmp/mock.log" | head -1)"
  if [[ -n "$FILES_URL" && -n "$MODEL_URL" ]]; then break; fi
  sleep 0.1
done
if [[ -z "$FILES_URL" || -z "$MODEL_URL" ]]; then
  echo "mock upstream 未能启动" >&2
  cat "$tmp/mock.log" >&2
  exit 1
fi

echo "=== 启动代理（测量峰值 RSS） ==="
time_args=(-l)
if [[ "$(uname -s)" != "Darwin" ]]; then time_args=(-v); fi
/usr/bin/time "${time_args[@]}" -o "$tmp/time.log" env \
  LISTEN="$LISTEN" \
  UPSTREAM_BASE="$MODEL_URL" \
  FILES_API_URL="$FILES_URL/files" \
  DEEPSEEK_API_KEY="sk-load-test" \
  CACHE_PATH="$tmp/cache.sqlite" \
  TEMP_DIR="$tmp" \
  UPLOAD_RETRIES=0 \
  "$BIN" run >"$tmp/proxy.log" 2>&1 &
proxy_pid=$!

ready=0
for _ in $(seq 1 100); do
  if curl -fsS -o /dev/null -X POST "http://${LISTEN}/v1/responses" -d '{}' 2>/dev/null; then
    ready=1
    break
  fi
  sleep 0.1
done
if [[ "$ready" -ne 1 ]]; then
  echo "代理未在 10 秒内就绪" >&2
  cat "$tmp/proxy.log" >&2
  exit 1
fi

echo "=== 发送 8 x 4 MiB 负载 ==="
if ! PROXY_URL="$PROXY_URL" "$LOADGEN" >"$tmp/load.log" 2>&1; then
  echo "loadgen 失败" >&2
  cat "$tmp/load.log" >&2
  cat "$tmp/proxy.log" >&2
  exit 1
fi
grep -v '^status=' "$tmp/load.log"
grep '^status=' "$tmp/load.log"

if ! grep -q '^upstream_base64=0$' "$tmp/load.log"; then
  echo "上游仍收到 base64" >&2
  exit 1
fi
if ! grep -q '^upstream_file_ids=8$' "$tmp/load.log"; then
  echo "上游 file_id 数量不是 8" >&2
  exit 1
fi

kill "$proxy_pid" 2>/dev/null || true
wait "$proxy_pid" 2>/dev/null || true
proxy_pid=""

if [[ "$(uname -s)" == "Darwin" ]]; then
  peak_bytes="$(awk '/maximum resident set size/ {print $1; exit}' "$tmp/time.log")"
  if [[ -z "$peak_bytes" ]]; then echo "无法解析 macOS 峰值 RSS" >&2; cat "$tmp/time.log" >&2; exit 1; fi
  peak_mib="$(awk -v b="$peak_bytes" 'BEGIN {printf "%.1f", b/1048576}')"
else
  peak_kib="$(awk -F': ' '/Maximum resident set size/ {print $2; exit}' "$tmp/time.log")"
  if [[ -z "$peak_kib" ]]; then echo "无法解析 Linux 峰值 RSS" >&2; cat "$tmp/time.log" >&2; exit 1; fi
  peak_mib="$(awk -v k="$peak_kib" 'BEGIN {printf "%.1f", k/1024}')"
fi

echo "peak_rss_mib=${peak_mib}"
if ! awk -v p="$peak_mib" 'BEGIN { exit (p <= 256.0) ? 0 : 1 }'; then
  echo "峰值 RSS 超标: ${peak_mib} MiB > 256 MiB" >&2
  exit 1
fi
echo "peak_rss_budget_mib=256"
```

注意：脚本运行前应确保 `18787` 空闲；端口被占用时 curl 就绪检查会失败并打印代理日志，不会误报通过。`/usr/bin/time` 在 macOS 使用 `-l`、Linux 使用 `-v`；两者都通过 `-o` 写日志，避免污染 stdout。

- [x] **Step 5: 运行资源回归**

Run: `chmod +x scripts/resource-regression.sh && bash scripts/resource-regression.sh`

Expected: 退出码 0，输出包含 `images=8`、`image_bytes_per_image=4194304`、`upstream_base64=0`、`upstream_file_ids=8`、`peak_rss_mib=…` 且数值不超过 256。

Run: `cargo test --test resource_regression -- --ignored --nocapture`

Expected: PASS。

Run: `cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings`

Expected: PASS；examples 也在 `--all-targets` 覆盖范围内。

Run: `git status --short --ignored`

Expected: 只有源码、测试、示例、脚本和文档变化；`target/`、缓存和临时大文件不进入工作树。

### Task 13: 全量验证、安全审查结论和交付门禁

**Files:**
- Modify: `docs/superpowers/plans/2026-11-29-codex-file-id-proxy.md`
- Modify: `openspec/changes/add-codex-file-id-proxy/tasks.md`
- Create: `docs/verification.md`

**Interfaces:**
- Consumes: 所有实现和测试。
- Produces: 可复现的格式、静态分析、测试、安全、资源和发布验证记录。

- [x] **Step 1: 跑格式、编译和静态分析**

Run: `cargo fmt --check`

Expected: PASS。

Run: `cargo check --all-targets --all-features`

Expected: PASS。

Run: `cargo clippy --all-targets --all-features -- -D warnings`

Expected: PASS，0 warnings。

- [x] **Step 2: 跑完整测试集**

Run: `cargo test --all-features`

Expected: PASS；单元测试、集成测试和端到端测试全部通过。

Run: `cargo test --test cache --test retention`

Expected: PASS；缓存作用域、刷新余量、`last_used_at`、批删、LRU 淘汰、临时文件过滤和清扫失败隔离全部通过。

Run: `cargo test --test resource_regression -- --ignored --nocapture`

Expected: PASS；峰值 RSS 不超过 256 MiB。

- [x] **Step 3: 跑依赖和供应链检查**

Run: `cargo audit`

Expected: 无未处置的高危或中危漏洞。若 `cargo audit` 未安装，安装 `cargo-audit` 后重跑；安装失败时在 `docs/verification.md` 记录具体命令和失败原因，不能把“未运行”写成通过。

Run: `cargo deny check`（若 `cargo-deny` 可用）

Expected: PASS；不可用时记录未运行原因，不阻塞首版本地交付，但必须在验证文档中标注。

- [x] **Step 4: 写验证文档并更新任务状态**

`docs/verification.md` 表格列出：命令、时间、结果、证据摘要、失败处理。至少包含：

- `cargo fmt --check`
- `cargo check --all-targets --all-features`
- `cargo clippy --all-targets --all-features -- -D warnings`
- `cargo test --all-features`
- `cargo test --test cache --test retention`
- `cargo test --test resource_regression -- --ignored --nocapture`
- `cargo audit`
- 启动清扫、周期清扫、`cache sweep` 输出和失败不中断服务的测试结果
- ECC 安全审查结论
- 两轮 `file_id` 端到端测试结果

每项完成后把 `openspec/changes/add-codex-file-id-proxy/tasks.md` 对应条目勾选为 `[x]`，并重新运行：

`openspec validate add-codex-file-id-proxy --strict`

Expected: `valid`，所有产物完成。

- [x] **Step 5: 记录交付门禁证据**

Run: `git diff --check && git status --short --ignored`

Expected: 无空白错误；`target/`、`.codex/`、缓存和 `.env` 均被忽略；工作树只包含应纳入 Git 的源码、测试、文档和 OpenSpec 产物。

在计划末尾记录验证摘要，不记录任何完整请求、图片或密钥。

---

### Task 14: 发布二进制、校验值、干净目录启动和 OpenSpec 归档

**Files:**
- Create: `target/release/codex-file-id-proxy.sha256`（构建产物，不入 Git）
- Modify: `README.md`
- Modify: `docs/verification.md`
- Modify: `openspec/changes/add-codex-file-id-proxy/tasks.md`

**Interfaces:**
- Consumes: 已验证的源码和 `Cargo.lock`。
- Produces: 可启动的 release 二进制、SHA-256 校验值、干净目录运行证据。

- [x] **Step 1: 生成锁定构建**

Run: `cargo build --release --locked`

Expected: PASS，生成 `target/release/codex-file-id-proxy`。

Run: `shasum -a 256 target/release/codex-file-id-proxy | tee target/release/codex-file-id-proxy.sha256`

Expected: 输出 64 位十六进制校验值和文件名。

- [x] **Step 2: 在干净临时目录启动**

Run:

```bash
tmp=$(mktemp -d /tmp/codex-file-id-proxy.XXXXXX)
cp target/release/codex-file-id-proxy "$tmp/"
cd "$tmp"
./codex-file-id-proxy --check-config
```

Expected: 输出脱敏配置并退出 0；不依赖项目目录、Cargo 或 Rust 工具链。

- [x] **Step 3: 验证只监听回环地址**

Run:

```bash
./codex-file-id-proxy run >proxy.log 2>&1 &
pid=$!
sleep 1
lsof -nP -a -p "$pid" -iTCP -sTCP:LISTEN
kill "$pid"
```

Expected: 只出现 `127.0.0.1:8787`，不出现 `0.0.0.0` 或外部地址。

- [x] **Step 4: 运行发布冒烟请求**

使用 `examples/mock_upstream.rs` 或本地 mock，按 README 命令发送一次无图片请求，确认：

- 代理返回上游状态码。
- 日志只有请求 ID、状态码和耗时。
- `cache stats`、`cache clear`、`cache sweep` 可执行。
- 停止代理后无残留临时文件。

把命令与结果写入 `docs/verification.md`。

- [x] **Step 5: 完成 OpenSpec 归档和最终一致性检查**

在用户确认交付后执行：

```bash
openspec validate add-codex-file-id-proxy --strict
openspec archive add-codex-file-id-proxy --yes
```

Expected: 严格校验通过并归档到 `openspec/changes/archive/`。

Run: `git status --short --ignored`

Expected: 归档产物和文档位于 Git 管理范围；`target/`、`.codex/`、缓存和校验值构建产物不进入 Git。

## Execution Log

```text
2026-11-29: 计划创建，执行状态=未开始。
2026-11-29: 根据用户确认补充自动保留策略：SQLite 记录 last_used_at，启动前清扫一次并按 CACHE_SWEEP_INTERVAL_SECS 周期运行；过期元数据按宽限期批量物理删除，超过 CACHE_MAX_ENTRIES 时按 LRU 淘汰；临时目录只清理固定前缀、超过 TEMP_ORPHAN_MAX_AGE_SECS 的普通文件；清扫失败记录类别和计数但不阻断代理。新增 cache sweep 与 retention 测试。
```
