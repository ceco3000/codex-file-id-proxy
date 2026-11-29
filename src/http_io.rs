use std::{
    io::{self, Write as _},
    path::Path,
};

use axum::{
    body::Body,
    http::{HeaderMap, HeaderName, header},
};
use futures_util::TryStreamExt;
use serde_json::Value;
use tempfile::NamedTempFile;
use tokio::io::AsyncWriteExt as _;
use url::Url;

use crate::error::ProxyError;

const HOP_BY_HOP_HEADERS: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "host",
];

pub fn join_upstream(base: &Url, path_and_query: &str) -> Result<Url, ProxyError> {
    if !path_and_query.starts_with('/')
        || path_and_query.starts_with("//")
        || path_and_query.contains(['\\', '#'])
    {
        return Err(ProxyError::InvalidRequestPath);
    }
    let base_path = base.path().trim_end_matches('/');
    let target = format!("{base_path}{path_and_query}");
    let joined = base
        .join(&target)
        .map_err(|_| ProxyError::UpstreamUnavailable)?;
    let same_origin = joined.scheme() == base.scheme()
        && joined.host_str() == base.host_str()
        && joined.port_or_known_default() == base.port_or_known_default();
    same_origin
        .then_some(joined)
        .ok_or(ProxyError::InvalidRequestPath)
}

pub fn filtered_headers(headers: &HeaderMap) -> HeaderMap {
    let connection_named = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect::<Vec<_>>();

    headers
        .iter()
        .filter(|(name, _)| {
            !HOP_BY_HOP_HEADERS.contains(&name.as_str())
                && *name != header::CONTENT_LENGTH
                && name.as_str() != "proxy-connection"
                && !connection_named.contains(name)
        })
        .fold(HeaderMap::new(), |mut filtered, (name, value)| {
            filtered.append(name.clone(), value.clone());
            filtered
        })
}

#[derive(Debug)]
pub struct SpooledBody {
    pub temp: NamedTempFile,
    pub len: u64,
}

pub async fn spool_body(
    body: Body,
    dir: &Path,
    max_bytes: usize,
) -> Result<SpooledBody, ProxyError> {
    let temp = tempfile::Builder::new()
        .prefix("codex-file-id-proxy-body-")
        .tempfile_in(dir)?;
    let mut file = tokio::fs::File::from_std(temp.reopen()?);
    let mut stream = body.into_data_stream();
    let mut len = 0u64;

    while let Some(chunk) = stream
        .try_next()
        .await
        .map_err(|error| ProxyError::Io(io::Error::other(error)))?
    {
        let next_len = len
            .checked_add(chunk.len() as u64)
            .ok_or(ProxyError::RequestTooLarge)?;
        if next_len > max_bytes as u64 {
            return Err(ProxyError::RequestTooLarge);
        }
        file.write_all(&chunk).await?;
        len = next_len;
    }

    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    Ok(SpooledBody { temp, len })
}

pub fn write_json_temp(value: &Value, dir: &Path) -> Result<NamedTempFile, ProxyError> {
    let mut temp = tempfile::Builder::new()
        .prefix("codex-file-id-proxy-json-")
        .tempfile_in(dir)?;
    serde_json::to_writer(temp.as_file_mut(), value)
        .map_err(|error| ProxyError::Io(io::Error::other(error)))?;
    temp.as_file_mut().flush()?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

#[cfg(test)]
mod tests {
    use super::join_upstream;
    use crate::error::ProxyError;
    use url::Url;

    #[test]
    fn joins_path_and_query_without_changing_origin() {
        let base = Url::parse("https://api.deepseek.com").unwrap();
        let joined = join_upstream(&base, "/v1/responses?trace=abc").unwrap();

        assert_eq!(
            joined.as_str(),
            "https://api.deepseek.com/v1/responses?trace=abc"
        );
    }

    #[test]
    fn preserves_configured_path_prefix() {
        let base = Url::parse("https://gateway.example/deepseek").unwrap();
        let joined = join_upstream(&base, "/v1/responses").unwrap();

        assert_eq!(
            joined.as_str(),
            "https://gateway.example/deepseek/v1/responses"
        );
    }

    #[test]
    fn rejects_request_targets_that_can_override_the_authority() {
        let base = Url::parse("https://api.deepseek.com").unwrap();

        for target in [
            "//evil.example/v1/responses",
            "/\\evil.example/v1/responses",
            "v1/responses",
            "/v1/responses#fragment",
        ] {
            assert!(
                matches!(
                    join_upstream(&base, target),
                    Err(ProxyError::InvalidRequestPath)
                ),
                "target should be rejected: {target}"
            );
        }
    }
}
