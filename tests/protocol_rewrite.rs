use codex_file_id_proxy::{
    image::ImageLimits,
    protocol::openai_responses::{apply_file_id, take_images},
};
use serde_json::Value;

#[test]
fn takes_images_from_messages_and_function_outputs() {
    let mut value: Value =
        serde_json::from_str(include_str!("fixtures/responses_thinking_tools.json")).unwrap();
    let original = value.clone();
    let images = take_images(&mut value, &ImageLimits::default()).unwrap();

    assert_eq!(images.len(), 2);
    assert!(images.iter().all(|image| image.media_type == "image/png"));
    assert_eq!(value["input"][1], original["input"][1]);
    assert_eq!(
        value["input"][2]["output"][0],
        original["input"][2]["output"][0]
    );
    assert_eq!(value["input"][3], original["input"][3]);
    assert_eq!(value["unknown_top_level"], original["unknown_top_level"]);
}

#[test]
fn applies_file_id_without_reordering_neighbors() {
    let mut value: Value =
        serde_json::from_str(include_str!("fixtures/responses_multi_image.json")).unwrap();
    let images = take_images(&mut value, &ImageLimits::default()).unwrap();
    assert_eq!(images.len(), 2);

    apply_file_id(&mut value, &images[0].pointer, "file-api-first").unwrap();
    apply_file_id(&mut value, &images[1].pointer, "file-api-second").unwrap();

    assert_eq!(value["input"][0]["content"][0]["type"], "input_text");
    assert_eq!(value["input"][0]["content"][1]["file_id"], "file-api-first");
    assert_eq!(value["input"][0]["content"][2]["type"], "input_text");
    assert_eq!(
        value["input"][0]["content"][3]["file_id"],
        "file-api-second"
    );
    assert!(!value.to_string().contains("data:image"));
}

#[test]
fn supports_nested_image_url_without_dropping_siblings() {
    let mut value: Value =
        serde_json::from_str(include_str!("fixtures/responses_with_image.json")).unwrap();
    let image = take_images(&mut value, &ImageLimits::default())
        .unwrap()
        .remove(0);

    apply_file_id(&mut value, &image.pointer, "file-api-nested").unwrap();

    let content = &value["input"][0]["content"][0];
    assert_eq!(content["file_id"], "file-api-nested");
    assert_eq!(content["detail"], "auto");
    assert_eq!(content["x-extension"]["keep"], true);
    assert!(content.get("image_url").is_none());
}

#[test]
fn rejects_image_count_over_budget_without_mutating_request() {
    let mut value: Value =
        serde_json::from_str(include_str!("fixtures/responses_multi_image.json")).unwrap();
    let original = value.clone();
    let limits = ImageLimits {
        max_images: 1,
        ..ImageLimits::default()
    };

    assert!(take_images(&mut value, &limits).is_err());
    assert_eq!(value, original);
}

#[test]
fn thinking_text_is_byte_semantically_stable() {
    let mut value: Value =
        serde_json::from_str(include_str!("fixtures/responses_thinking_tools.json")).unwrap();
    let reasoning = value["input"][3]["text"]
        .as_str()
        .unwrap()
        .as_bytes()
        .to_vec();
    let images = take_images(&mut value, &ImageLimits::default()).unwrap();
    for (index, image) in images.iter().enumerate() {
        apply_file_id(&mut value, &image.pointer, &format!("file-api-{index}")).unwrap();
    }

    assert_eq!(
        value["input"][3]["text"].as_str().unwrap().as_bytes(),
        reasoning
    );
    assert_eq!(value["input"][3]["type"], "reasoning_text");
    let serialized = value.to_string();
    assert!(serialized.contains("\"reasoning_text\""));
    assert!(serialized.contains("原始推理内容必须保留"));
}

#[test]
fn leaves_unsupported_data_uris_unchanged() {
    let cases = [
        "data:text/plain;base64,aGVsbG8=",
        "application/octet-stream",
        "https://example.com/image.png",
        "data:image/png,aGVsbG8=",
        "data:image/png;base64,",
    ];

    for uri in cases {
        let mut value = serde_json::json!({
            "input": [{
                "type": "input_image",
                "image_url": uri,
                "detail": "high"
            }]
        });
        let original = value.clone();
        let images = take_images(&mut value, &ImageLimits::default()).unwrap();

        assert!(images.is_empty(), "unexpectedly rewrote {uri}");
        assert_eq!(value, original, "modified unsupported data URI {uri}");
    }
}
