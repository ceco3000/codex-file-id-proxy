use codex_file_id_proxy::observability::{
    RequestLog, log_request, redact_error_fields, safe_digest_prefix,
};
use tracing_test::traced_test;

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
