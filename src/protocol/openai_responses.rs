use base64::decoded_len_estimate;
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
}

#[derive(Debug)]
struct ImageCandidate {
    pointer: String,
    media_type: String,
    payload_offset: usize,
    encoded_len: usize,
    decoded_len: usize,
}

pub fn take_images(
    root: &mut Value,
    limits: &ImageLimits,
) -> Result<Vec<PendingImage>, ProtocolError> {
    let mut candidates = Vec::new();
    collect_images(root, &mut String::new(), &mut candidates)?;

    if candidates.len() > limits.max_images {
        return Err(ProtocolError::TooManyImages);
    }
    let mut total = 0usize;
    for candidate in &candidates {
        if candidate.decoded_len > limits.max_image_bytes {
            return Err(ProtocolError::TotalBytesExceeded);
        }
        total = total
            .checked_add(candidate.decoded_len)
            .ok_or(ProtocolError::TotalBytesExceeded)?;
        if total > limits.max_total_image_bytes {
            return Err(ProtocolError::TotalBytesExceeded);
        }
    }

    candidates
        .into_iter()
        .map(|candidate| {
            let data_uri = remove_image_url(root, &candidate.pointer)?;
            Ok(PendingImage {
                pointer: candidate.pointer,
                data_uri,
                media_type: candidate.media_type,
                payload_offset: candidate.payload_offset,
                encoded_len: candidate.encoded_len,
            })
        })
        .collect()
}

pub fn apply_file_id(root: &mut Value, pointer: &str, file_id: &str) -> Result<(), ProtocolError> {
    let node = root
        .pointer_mut(pointer)
        .ok_or(ProtocolError::MissingImageNode)?;
    let object = node
        .as_object_mut()
        .ok_or(ProtocolError::MissingImageNode)?;
    if object.get("type").and_then(Value::as_str) != Some("input_image") {
        return Err(ProtocolError::MissingImageNode);
    }
    object.remove("image_url");
    object.insert("file_id".to_owned(), Value::String(file_id.to_owned()));
    Ok(())
}

fn collect_images(
    value: &Value,
    pointer: &mut String,
    images: &mut Vec<ImageCandidate>,
) -> Result<(), ProtocolError> {
    match value {
        Value::Object(object) => {
            if object.get("type").and_then(Value::as_str) == Some("input_image")
                && object.get("file_id").is_none()
                && let Some(parsed) = object
                    .get("image_url")
                    .map(parse_image_url)
                    .transpose()?
                    .flatten()
            {
                images.push(ImageCandidate {
                    pointer: pointer.clone(),
                    media_type: parsed.media_type,
                    payload_offset: parsed.payload_offset,
                    encoded_len: parsed.encoded_len,
                    decoded_len: parsed.decoded_len,
                });
            }

            for (name, child) in object {
                let original_len = pointer.len();
                push_pointer_token(pointer, name);
                collect_images(child, pointer, images)?;
                pointer.truncate(original_len);
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                let original_len = pointer.len();
                push_pointer_token(pointer, &index.to_string());
                collect_images(child, pointer, images)?;
                pointer.truncate(original_len);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
    Ok(())
}

struct ParsedImageUrl {
    media_type: String,
    payload_offset: usize,
    encoded_len: usize,
    decoded_len: usize,
}

fn parse_image_url(value: &Value) -> Result<Option<ParsedImageUrl>, ProtocolError> {
    let Some(uri) = (match value {
        Value::String(uri) => Some(uri.as_str()),
        Value::Object(object) => object.get("url").and_then(Value::as_str),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) => None,
    }) else {
        return Ok(None);
    };

    if !uri.starts_with("data:") {
        return Ok(None);
    }
    let Some(rest) = uri.strip_prefix("data:image/") else {
        return Ok(None);
    };
    let Some(separator) = rest.find(";base64,") else {
        return Ok(None);
    };

    let payload_offset = "data:image/".len() + separator + ";base64,".len();
    let encoded_len = uri.len().saturating_sub(payload_offset);
    if encoded_len == 0 {
        return Ok(None);
    }
    let padding = if uri.ends_with("==") {
        2
    } else if uri.ends_with('=') {
        1
    } else {
        0
    };
    let decoded_len = decoded_len_estimate(encoded_len).saturating_sub(padding);

    Ok(Some(ParsedImageUrl {
        media_type: format!("image/{}", &rest[..separator]),
        payload_offset,
        encoded_len,
        decoded_len,
    }))
}

fn remove_image_url(root: &mut Value, pointer: &str) -> Result<String, ProtocolError> {
    let object = root
        .pointer_mut(pointer)
        .and_then(Value::as_object_mut)
        .ok_or(ProtocolError::MissingImageNode)?;
    let image_url = object
        .remove("image_url")
        .ok_or(ProtocolError::MissingImageNode)?;

    match image_url {
        Value::String(uri) => Ok(uri),
        Value::Object(mut object) => match object.remove("url") {
            Some(Value::String(uri)) => Ok(uri),
            _ => Err(ProtocolError::MissingImageNode),
        },
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) => {
            Err(ProtocolError::MissingImageNode)
        }
    }
}

fn push_pointer_token(pointer: &mut String, token: &str) {
    pointer.push('/');
    for character in token.chars() {
        match character {
            '~' => pointer.push_str("~0"),
            '/' => pointer.push_str("~1"),
            character => pointer.push(character),
        }
    }
}
