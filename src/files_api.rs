use std::time::Duration;

use futures_util::StreamExt;
use reqwest::{StatusCode, multipart};
use secrecy::{ExposeSecret, SecretString};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use url::Url;

use crate::{config::Config, error::ProxyError, image::decode::DecodedImage};

const MAX_UPLOAD_RESPONSE_BYTES: usize = 64 * 1024;

pub struct FilesClient {
    http: reqwest::Client,
    endpoint: Url,
    api_key: SecretString,
    limiter: Semaphore,
    timeout: Duration,
    retries: usize,
    retry_backoff: Duration,
    expires_after_secs: i64,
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
        if config.upload_concurrency == 0 {
            return Err(ProxyError::UploadFailed);
        }

        let http = reqwest::Client::builder()
            .connect_timeout(config.connect_timeout())
            .timeout(config.upload_timeout())
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| ProxyError::UploadFailed)?;

        Ok(Self {
            http,
            endpoint: config.files_api_url.clone(),
            api_key,
            limiter: Semaphore::new(config.upload_concurrency),
            timeout: config.upload_timeout(),
            retries: config.upload_retries,
            retry_backoff: Duration::from_millis(config.upload_retry_backoff_ms),
            expires_after_secs: config.file_ttl_secs,
        })
    }

    pub async fn upload(&self, image: &DecodedImage) -> Result<UploadedFile, FilesApiError> {
        let _permit = self
            .limiter
            .acquire()
            .await
            .map_err(|_| FilesApiError::Closed)?;
        let mut retries_used = 0usize;

        loop {
            let form = self.multipart_form(image).await?;
            let response = self
                .http
                .post(self.endpoint.clone())
                .bearer_auth(self.api_key.expose_secret())
                .timeout(self.timeout)
                .multipart(form)
                .send()
                .await;

            match response {
                Ok(response) if response.status().is_success() => {
                    return parse_upload_response(response, image.byte_len).await;
                }
                Ok(response) if response.status() == StatusCode::UNAUTHORIZED => {
                    return Err(FilesApiError::Unauthorized);
                }
                Ok(response)
                    if is_retryable_status(response.status()) && retries_used < self.retries =>
                {
                    retries_used += 1;
                    tokio::time::sleep(self.retry_backoff).await;
                }
                Ok(response) => return Err(FilesApiError::Status(response.status().as_u16())),
                Err(error)
                    if retries_used < self.retries
                        && (error.is_timeout() || error.is_connect()) =>
                {
                    retries_used += 1;
                    tokio::time::sleep(self.retry_backoff).await;
                }
                Err(error) if error.is_timeout() => return Err(FilesApiError::Timeout),
                Err(_) => return Err(FilesApiError::Transport),
            }
        }
    }

    async fn multipart_form(&self, image: &DecodedImage) -> Result<multipart::Form, FilesApiError> {
        let part = multipart::Part::file(image.temp.path())
            .await
            .map_err(|_| FilesApiError::Transport)?
            .file_name("image.png")
            .mime_str(&image.media_type)
            .map_err(|_| FilesApiError::InvalidResponse)?;

        Ok(multipart::Form::new()
            .part("file", part)
            .text("purpose", "user_data")
            .text("expires_after[anchor]", "created_at")
            .text(
                "expires_after[seconds]",
                self.expires_after_secs.to_string(),
            ))
    }
}

async fn parse_upload_response(
    response: reqwest::Response,
    expected_bytes: u64,
) -> Result<UploadedFile, FilesApiError> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_UPLOAD_RESPONSE_BYTES as u64)
    {
        return Err(FilesApiError::InvalidResponse);
    }

    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| FilesApiError::InvalidResponse)?;
        if body.len().saturating_add(chunk.len()) > MAX_UPLOAD_RESPONSE_BYTES {
            return Err(FilesApiError::InvalidResponse);
        }
        body.extend_from_slice(&chunk);
    }

    let value: Value = serde_json::from_slice(&body).map_err(|_| FilesApiError::InvalidResponse)?;
    let file_id = value
        .get("id")
        .and_then(Value::as_str)
        .and_then(|id| id.strip_prefix("file-api-"))
        .filter(|suffix| !suffix.is_empty())
        .map(|_| value["id"].as_str().expect("validated string"))
        .ok_or(FilesApiError::InvalidResponse)?;
    let byte_len = value
        .get("bytes")
        .and_then(Value::as_u64)
        .ok_or(FilesApiError::InvalidResponse)?;
    let created_at = value
        .get("created_at")
        .and_then(Value::as_i64)
        .filter(|created_at| *created_at >= 0)
        .ok_or(FilesApiError::InvalidResponse)?;
    let expires_at = match value.get("expires_at") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_i64().ok_or(FilesApiError::InvalidResponse)?),
    };

    if byte_len != expected_bytes || expires_at.is_some_and(|expires_at| expires_at <= created_at) {
        return Err(FilesApiError::InvalidResponse);
    }

    Ok(UploadedFile {
        file_id: file_id.to_owned(),
        byte_len,
        created_at,
        expires_at,
    })
}

fn is_retryable_status(status: StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 425 | 429 | 500 | 502 | 503 | 504)
}

pub fn api_key_digest(api_key: &SecretString) -> String {
    format!("{:x}", Sha256::digest(api_key.expose_secret().as_bytes()))
}
