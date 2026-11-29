use codex_file_id_proxy::config::{Config, ConfigError};
use url::Url;

#[test]
fn defaults_are_loopback_and_bounded() {
    let config = Config::default();
    assert_eq!(config.listen.to_string(), "127.0.0.1:8787");
    assert_eq!(config.upstream_base.as_str(), "https://api.deepseek.com/");
    assert_eq!(
        config.files_api_url.as_str(),
        "https://api.deepseek.com/files"
    );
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
    let config = Config {
        listen: "0.0.0.0:8787".parse().unwrap(),
        ..Config::default()
    };
    assert!(matches!(
        config.validate(),
        Err(ConfigError::NonLoopbackListener(_))
    ));
}

#[test]
fn rejects_zero_budget_and_unbounded_concurrency() {
    for config in [
        Config {
            max_request_bytes: 0,
            ..Config::default()
        },
        Config {
            max_image_bytes: 0,
            ..Config::default()
        },
        Config {
            max_images: 0,
            ..Config::default()
        },
        Config {
            upload_concurrency: 0,
            ..Config::default()
        },
        Config {
            cache_sweep_interval_secs: 0,
            ..Config::default()
        },
        Config {
            cache_max_entries: 0,
            ..Config::default()
        },
        Config {
            temp_orphan_max_age_secs: 0,
            ..Config::default()
        },
        Config {
            upload_timeout_secs: 0,
            ..Config::default()
        },
        Config {
            connect_timeout_secs: 0,
            ..Config::default()
        },
        Config {
            model_timeout_secs: 0,
            ..Config::default()
        },
        Config {
            image_decode_timeout_secs: 0,
            ..Config::default()
        },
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
    ])
    .unwrap();
    assert_eq!(config.listen.to_string(), "127.0.0.1:9000");
    assert_eq!(config.max_images, 7);
    assert!(!config.redacted_summary().contains("sk-secret-value"));
}

#[test]
fn accepts_prefixed_overrides_and_prefers_unprefixed_names() {
    let config = Config::from_iter([
        ("CODEX_FILE_ID_PROXY_MAX_IMAGES".into(), "5".into()),
        ("MAX_REQUEST_BYTES".into(), (8 * 1024 * 1024).to_string()),
        (
            "CODEX_FILE_ID_PROXY_MAX_REQUEST_BYTES".into(),
            (4 * 1024 * 1024).to_string(),
        ),
    ])
    .unwrap();

    assert_eq!(config.max_images, 5);
    assert_eq!(config.max_request_bytes, 8 * 1024 * 1024);
}

#[test]
fn rejects_empty_override_values() {
    let error = Config::from_iter([("MAX_IMAGES".into(), String::new())]).unwrap_err();

    assert!(matches!(error, ConfigError::EmptyValue("MAX_IMAGES")));
}

#[test]
fn rejects_non_http_service_urls() {
    let upstream = Config {
        upstream_base: Url::parse("ftp://api.deepseek.com").unwrap(),
        ..Config::default()
    };
    assert!(matches!(
        upstream.validate(),
        Err(ConfigError::InvalidScheme("UPSTREAM_BASE"))
    ));

    let files_api = Config {
        files_api_url: Url::parse("file:///tmp/files").unwrap(),
        ..Config::default()
    };
    assert!(matches!(
        files_api.validate(),
        Err(ConfigError::InvalidScheme("FILES_API_URL"))
    ));
}

#[test]
fn rejects_embedded_credentials_in_service_urls() {
    let upstream = Config {
        upstream_base: Url::parse("https://user:secret@api.deepseek.com").unwrap(),
        ..Config::default()
    };
    assert!(matches!(
        upstream.validate(),
        Err(ConfigError::UrlWithCredentials("UPSTREAM_BASE"))
    ));

    let files_api = Config {
        files_api_url: Url::parse("https://user:secret@api.deepseek.com/files").unwrap(),
        ..Config::default()
    };
    assert!(matches!(
        files_api.validate(),
        Err(ConfigError::UrlWithCredentials("FILES_API_URL"))
    ));
}
