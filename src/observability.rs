#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestLog {
    pub request_id: String,
    pub status: u16,
    pub error_code: Option<&'static str>,
    pub image_count: usize,
    pub image_bytes: u64,
    pub uploads: usize,
    pub cache_hits: usize,
    pub fallback: bool,
    pub elapsed_ms: u64,
}

pub fn safe_digest_prefix(value: &str) -> &str {
    value
        .char_indices()
        .nth(8)
        .map_or(value, |(index, _)| &value[..index])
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

#[cfg(test)]
mod tests {
    use super::safe_digest_prefix;

    #[test]
    fn digest_prefix_handles_multibyte_boundaries() {
        assert_eq!(safe_digest_prefix("0123456789"), "01234567");
        assert_eq!(safe_digest_prefix("图片摘要"), "图片摘要");
    }
}
