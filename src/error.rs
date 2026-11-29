use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;
use thiserror::Error;

use crate::{
    cache::CacheError, files_api::FilesApiError, image::decode::ImageError,
    protocol::openai_responses::ProtocolError,
};

#[derive(Debug, Error)]
pub enum ProxyError {
    #[error("请求体超过本机预算")]
    RequestTooLarge,
    #[error("请求目标路径不合法")]
    InvalidRequestPath,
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
    #[error("内部请求状态不一致")]
    InternalState,
    #[error("内部 I/O 失败")]
    Io(#[from] std::io::Error),
}

impl ProxyError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::RequestTooLarge => "request_too_large",
            Self::InvalidRequestPath => "invalid_request_path",
            Self::ImageBudgetExceeded => "image_budget_exceeded",
            Self::ImageDecodeFailed => "image_decode_failed",
            Self::UpstreamUnavailable => "upstream_unavailable",
            Self::UpstreamTimeout => "upstream_timeout",
            Self::UploadFailed => "upload_failed",
            Self::CacheFailed => "cache_failed",
            Self::MissingApiKey => "missing_api_key",
            Self::InternalState => "internal_state",
            Self::Io(_) => "internal_io",
        }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Self::RequestTooLarge | Self::ImageBudgetExceeded => StatusCode::PAYLOAD_TOO_LARGE,
            Self::InvalidRequestPath => StatusCode::BAD_REQUEST,
            Self::ImageDecodeFailed => StatusCode::BAD_REQUEST,
            Self::UpstreamTimeout => StatusCode::GATEWAY_TIMEOUT,
            Self::UpstreamUnavailable | Self::UploadFailed | Self::CacheFailed | Self::Io(_) => {
                StatusCode::BAD_GATEWAY
            }
            Self::MissingApiKey => StatusCode::SERVICE_UNAVAILABLE,
            Self::InternalState => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub fn public_message(&self) -> &'static str {
        match self {
            Self::RequestTooLarge => "请求体超过本机预算",
            Self::InvalidRequestPath => "请求目标路径不合法",
            Self::ImageBudgetExceeded => "图片数量或总字节数超过本机预算",
            Self::ImageDecodeFailed => "图片解析失败",
            Self::UpstreamUnavailable => "上游连接失败",
            Self::UpstreamTimeout => "上游请求超时",
            Self::UploadFailed => "文件上传失败",
            Self::CacheFailed => "缓存访问失败",
            Self::MissingApiKey => "未配置 API Key",
            Self::InternalState => "内部请求状态不一致",
            Self::Io(_) => "内部 I/O 失败",
        }
    }
}

impl IntoResponse for ProxyError {
    fn into_response(self) -> Response {
        let status = self.status();
        let body = Json(json!({
            "error": {
                "code": self.code(),
                "message": self.public_message(),
            }
        }));
        (status, body).into_response()
    }
}

impl From<ProtocolError> for ProxyError {
    fn from(error: ProtocolError) -> Self {
        match error {
            ProtocolError::TooManyImages | ProtocolError::TotalBytesExceeded => {
                Self::ImageBudgetExceeded
            }
            ProtocolError::MissingImageNode => Self::ImageDecodeFailed,
        }
    }
}

impl From<ImageError> for ProxyError {
    fn from(error: ImageError) -> Self {
        match error {
            ImageError::TooLarge => Self::ImageBudgetExceeded,
            ImageError::DecodeFailed | ImageError::Timeout | ImageError::TaskFailed => {
                Self::ImageDecodeFailed
            }
            ImageError::Io(error) => Self::Io(error),
        }
    }
}

impl From<FilesApiError> for ProxyError {
    fn from(_: FilesApiError) -> Self {
        Self::UploadFailed
    }
}

impl From<CacheError> for ProxyError {
    fn from(_: CacheError) -> Self {
        Self::CacheFailed
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::ProxyError;

    #[test]
    fn io_errors_do_not_expose_internal_paths() {
        let error = ProxyError::Io(io::Error::new(io::ErrorKind::NotFound, "/secret/path"));

        assert_eq!(error.public_message(), "内部 I/O 失败");
        assert!(!error.public_message().contains("/secret/path"));
    }
}
