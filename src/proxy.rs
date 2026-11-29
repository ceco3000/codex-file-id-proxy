use std::{
    io::{self, BufReader},
    path::PathBuf,
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    body::Body,
    extract::State,
    http::{HeaderMap, Request, StatusCode, header::CONTENT_LENGTH},
    response::Response,
};
use bytes::Bytes;
use futures_util::{StreamExt, stream};
use reqwest::header::CONTENT_TYPE;
use serde_json::Value;
use tempfile::NamedTempFile;
use tokio_util::io::ReaderStream;
use url::Url;
use uuid::Uuid;

pub use crate::state::ProxyDependencies;
use crate::{
    cache::{CacheKey, CacheSource},
    error::ProxyError,
    http_io::{SpooledBody, filtered_headers, join_upstream, spool_body, write_json_temp},
    image::{
        ImageLimits,
        decode::{DecodedImage, decode_image},
    },
    observability::{RequestLog, log_request},
    protocol::openai_responses::{apply_file_id, take_images},
    state::ProxyState,
};

const CACHE_PROTOCOL: &str = "openai-responses-v1";

#[derive(Debug)]
pub struct FileBinding {
    pub key: CacheKey,
    pub file_id: String,
    pub image_index: usize,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PreparationStats {
    pub image_count: usize,
    pub image_bytes: u64,
    pub uploads: usize,
    pub cache_hits: usize,
    pub fallback: bool,
}

pub struct PreparedRequest {
    pub body: NamedTempFile,
    pub bindings: Vec<FileBinding>,
    pub images: Vec<DecodedImage>,
    pub rewritten: bool,
    pub stats: PreparationStats,
    value: Option<Value>,
    pointers: Vec<String>,
}

pub async fn proxy_request(
    State(state): State<Arc<ProxyState>>,
    request: Request<Body>,
) -> Result<Response, ProxyError> {
    let request_id = Uuid::new_v4();
    let started = Instant::now();
    let mut request_log = RequestLog {
        request_id: request_id.to_string(),
        status: StatusCode::INTERNAL_SERVER_ERROR.as_u16(),
        error_code: None,
        image_count: 0,
        image_bytes: 0,
        uploads: 0,
        cache_hits: 0,
        fallback: false,
        elapsed_ms: 0,
    };

    let result: Result<Response, ProxyError> = async {
        let (parts, body) = request.into_parts();
        let path = parts
            .uri
            .path_and_query()
            .map_or("/", |value| value.as_str());
        let upstream_url = join_upstream(&state.config().upstream_base, path)?;
        let content_type = parts
            .headers
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let headers = filtered_headers(&parts.headers);
        let spooled = spool_body(
            body,
            &state.config().temp_dir,
            state.config().max_request_bytes,
        )
        .await?;
        let mut prepared = prepare_request(spooled, content_type.as_deref(), &state.deps).await?;
        request_log.image_count = prepared.stats.image_count;
        request_log.image_bytes = prepared.stats.image_bytes;
        request_log.uploads = prepared.stats.uploads;
        request_log.cache_hits = prepared.stats.cache_hits;
        request_log.fallback = prepared.stats.fallback;
        let response = send_prepared(
            &state.http,
            parts.method.clone(),
            upstream_url.clone(),
            headers.clone(),
            &prepared,
        )
        .await?;
        request_log.status = response.status().as_u16();
        let response = handle_stale_file_id(
            &state.http,
            parts.method,
            upstream_url,
            headers,
            &state.deps,
            &mut prepared,
            response,
        )
        .await?;
        request_log.uploads = prepared.stats.uploads;
        request_log.cache_hits = prepared.stats.cache_hits;
        request_log.status = response.status().as_u16();
        Ok(response)
    }
    .await;

    request_log.elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    if let Err(error) = &result {
        request_log.status = error.status().as_u16();
        request_log.error_code = Some(error.code());
    }
    log_request(&request_log);
    result
}

pub async fn prepare_request(
    spooled: SpooledBody,
    content_type: Option<&str>,
    deps: &ProxyDependencies,
) -> Result<PreparedRequest, ProxyError> {
    if spooled.len > deps.config.max_request_bytes as u64 {
        return Err(ProxyError::RequestTooLarge);
    }
    if !is_json_content_type(content_type) {
        return Ok(original_request(spooled));
    }

    let path = spooled.temp.path().to_owned();
    let parsed = read_json(path).await?;
    let Some(mut value) = parsed else {
        tracing::warn!("request JSON could not be parsed; forwarding original body");
        return Ok(original_request(spooled));
    };

    let limits = image_limits(deps);
    let pending = take_images(&mut value, &limits)?;
    if pending.is_empty() {
        return Ok(original_request(spooled));
    }
    let pointers = pending
        .iter()
        .map(|image| image.pointer.clone())
        .collect::<Vec<_>>();
    let mut stats = PreparationStats {
        image_count: pending.len(),
        ..PreparationStats::default()
    };
    let mut decoded = Vec::with_capacity(pending.len());
    let mut decoded_total = 0usize;
    for image in pending {
        let image = decode_image(
            image,
            &deps.config.temp_dir,
            &limits,
            deps.config.image_decode_timeout(),
        )
        .await?;
        decoded_total = decoded_total
            .checked_add(usize::try_from(image.byte_len).unwrap_or(usize::MAX))
            .ok_or(ProxyError::ImageBudgetExceeded)?;
        if decoded_total > deps.config.max_total_image_bytes {
            return Err(ProxyError::ImageBudgetExceeded);
        }
        decoded.push(image);
    }
    stats.image_bytes = u64::try_from(decoded_total).unwrap_or(u64::MAX);

    let now = unix_now()?;
    let mut bindings = Vec::with_capacity(decoded.len());
    for (image_index, image) in decoded.iter().enumerate() {
        let key = cache_key(image, deps);
        let lookup = match deps
            .cache
            .get_or_upload_tracked(
                key.clone(),
                now,
                deps.config.cache_refresh_margin_secs,
                &image.media_type,
                image.byte_len,
                deps.config.file_ttl_secs,
                || deps.files.upload(image),
            )
            .await
        {
            Ok(lookup) => lookup,
            Err(error) => {
                tracing::warn!(
                    error_kind = error.kind(),
                    "image upload failed; forwarding original inline request"
                );
                stats.fallback = true;
                return Ok(original_request_with_stats(spooled, stats));
            }
        };
        match lookup.source {
            CacheSource::Hit => stats.cache_hits += 1,
            CacheSource::Upload => stats.uploads += 1,
        }
        apply_file_id(&mut value, &pointers[image_index], &lookup.file.file_id)?;
        bindings.push(FileBinding {
            key,
            file_id: lookup.file.file_id,
            image_index,
        });
    }

    let body = write_json_temp(&value, &deps.config.temp_dir)?;
    Ok(PreparedRequest {
        body,
        bindings,
        images: decoded,
        rewritten: true,
        stats,
        value: Some(value),
        pointers,
    })
}

pub async fn send_prepared(
    client: &reqwest::Client,
    method: reqwest::Method,
    url: Url,
    headers: HeaderMap,
    prepared: &PreparedRequest,
) -> Result<reqwest::Response, ProxyError> {
    let content_length = prepared.body.as_file().metadata()?.len();
    let file = tokio::fs::File::open(prepared.body.path()).await?;
    client
        .request(method, url)
        .headers(filtered_headers(&headers))
        .header(CONTENT_LENGTH, content_length)
        .body(reqwest::Body::wrap_stream(ReaderStream::new(file)))
        .send()
        .await
        .map_err(map_upstream_error)
}

pub async fn handle_stale_file_id(
    client: &reqwest::Client,
    method: reqwest::Method,
    url: Url,
    headers: HeaderMap,
    deps: &ProxyDependencies,
    prepared: &mut PreparedRequest,
    response: reqwest::Response,
) -> Result<Response, ProxyError> {
    if !prepared.rewritten || !matches!(response.status().as_u16(), 400 | 404) {
        return Ok(forward_response(response));
    }
    if response
        .content_length()
        .is_some_and(|length| length > deps.config.max_error_body_bytes as u64)
    {
        return Ok(forward_response(response));
    }

    let status = response.status();
    let response_headers = filtered_headers(response.headers());
    let mut upstream_stream = response.bytes_stream();
    let mut buffered = Vec::new();
    loop {
        match upstream_stream.next().await {
            Some(Ok(chunk)) => {
                if buffered.len().saturating_add(chunk.len()) > deps.config.max_error_body_bytes {
                    let prefix = Bytes::from(buffered);
                    let body = Body::from_stream(
                        stream::once(async move { Ok::<Bytes, reqwest::Error>(prefix) })
                            .chain(upstream_stream),
                    );
                    return Ok(response_with_body(status, response_headers, body));
                }
                buffered.extend_from_slice(&chunk);
            }
            Some(Err(error)) => {
                let prefix = Bytes::from(buffered);
                let body = Body::from_stream(
                    stream::once(async move { Ok::<Bytes, reqwest::Error>(prefix) }).chain(
                        stream::once(async move { Err::<Bytes, reqwest::Error>(error) }),
                    ),
                );
                return Ok(response_with_body(status, response_headers, body));
            }
            None => break,
        }
    }

    if !is_stale_file_id_error(&buffered) {
        return Ok(response_with_body(
            status,
            response_headers,
            Body::from(buffered),
        ));
    }

    for binding in &prepared.bindings {
        deps.cache.invalidate(&binding.key).await?;
    }
    rebind_images(prepared, deps).await?;
    let retried = send_prepared(client, method, url, headers, prepared).await?;
    Ok(forward_response(retried))
}

async fn rebind_images(
    prepared: &mut PreparedRequest,
    deps: &ProxyDependencies,
) -> Result<(), ProxyError> {
    if prepared.pointers.len() != prepared.images.len() {
        return Err(ProxyError::InternalState);
    }
    let Some(value) = prepared.value.as_mut() else {
        return Err(ProxyError::InternalState);
    };
    let now = unix_now()?;
    let mut bindings = Vec::with_capacity(prepared.images.len());

    for (image_index, image) in prepared.images.iter().enumerate() {
        let key = cache_key(image, deps);
        let lookup = deps
            .cache
            .get_or_upload_tracked(
                key.clone(),
                now,
                deps.config.cache_refresh_margin_secs,
                &image.media_type,
                image.byte_len,
                deps.config.file_ttl_secs,
                || deps.files.upload(image),
            )
            .await?;
        match lookup.source {
            CacheSource::Hit => prepared.stats.cache_hits += 1,
            CacheSource::Upload => prepared.stats.uploads += 1,
        }
        apply_file_id(value, &prepared.pointers[image_index], &lookup.file.file_id)?;
        bindings.push(FileBinding {
            key,
            file_id: lookup.file.file_id,
            image_index,
        });
    }

    prepared.body = write_json_temp(value, &deps.config.temp_dir)?;
    prepared.bindings = bindings;
    Ok(())
}

fn original_request(spooled: SpooledBody) -> PreparedRequest {
    original_request_with_stats(spooled, PreparationStats::default())
}

fn original_request_with_stats(spooled: SpooledBody, stats: PreparationStats) -> PreparedRequest {
    PreparedRequest {
        body: spooled.temp,
        bindings: Vec::new(),
        images: Vec::new(),
        rewritten: false,
        stats,
        value: None,
        pointers: Vec::new(),
    }
}

async fn read_json(path: PathBuf) -> Result<Option<Value>, ProxyError> {
    let parsed = tokio::task::spawn_blocking(move || {
        let file = std::fs::File::open(path)?;
        Ok::<_, io::Error>(serde_json::from_reader(BufReader::new(file)).ok())
    })
    .await
    .map_err(|_| ProxyError::Io(io::Error::other("JSON parsing task failed")))??;
    Ok(parsed)
}

fn image_limits(deps: &ProxyDependencies) -> ImageLimits {
    ImageLimits {
        max_images: deps.config.max_images,
        max_image_bytes: deps.config.max_image_bytes,
        max_total_image_bytes: deps.config.max_total_image_bytes,
    }
}

fn cache_key(image: &DecodedImage, deps: &ProxyDependencies) -> CacheKey {
    CacheKey {
        content_sha256: image.sha256.clone(),
        protocol: CACHE_PROTOCOL.to_owned(),
        endpoint: deps.config.upstream_base.as_str().to_owned(),
        credential_scope: deps.credential_scope.clone(),
    }
}

fn is_json_content_type(content_type: Option<&str>) -> bool {
    let Some(media_type) = content_type
        .and_then(|value| value.split(';').next())
        .map(str::trim)
    else {
        return false;
    };
    media_type.eq_ignore_ascii_case("application/json")
        || media_type.to_ascii_lowercase().ends_with("+json")
}

fn is_stale_file_id_error(body: &[u8]) -> bool {
    let body = String::from_utf8_lossy(body).to_ascii_lowercase();
    body.contains("file_id")
        && [
            "invalid",
            "expired",
            "not found",
            "does not exist",
            "不存在",
            "失效",
        ]
        .iter()
        .any(|marker| body.contains(marker))
}

fn forward_response(response: reqwest::Response) -> Response {
    let status = response.status();
    let headers = filtered_headers(response.headers());
    response_with_body(status, headers, Body::from_stream(response.bytes_stream()))
}

fn response_with_body(status: StatusCode, headers: HeaderMap, body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

fn map_upstream_error(error: reqwest::Error) -> ProxyError {
    if error.is_timeout() {
        ProxyError::UpstreamTimeout
    } else {
        ProxyError::UpstreamUnavailable
    }
}

fn unix_now() -> Result<i64, ProxyError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ProxyError::Io(io::Error::other("system clock precedes Unix epoch")))
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
}
