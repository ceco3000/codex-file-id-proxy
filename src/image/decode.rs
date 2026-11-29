use std::{
    io::{Cursor, Read, Write as _},
    path::Path,
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD, read::DecoderReader};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use thiserror::Error;

use crate::{image::ImageLimits, protocol::openai_responses::PendingImage};

#[derive(Debug, Error)]
pub enum ImageError {
    #[error("图片超过单图预算")]
    TooLarge,
    #[error("图片解码失败")]
    DecodeFailed,
    #[error("图片解码超时")]
    Timeout,
    #[error("图片解码任务失败")]
    TaskFailed,
    #[error("图片临时文件 I/O 失败")]
    Io(#[from] std::io::Error),
}

#[derive(Debug)]
pub struct DecodedImage {
    pub temp: NamedTempFile,
    pub media_type: String,
    pub sha256: String,
    pub byte_len: u64,
}

pub async fn decode_image(
    pending: PendingImage,
    dir: &Path,
    limits: &ImageLimits,
    timeout: Duration,
) -> Result<DecodedImage, ImageError> {
    let dir = dir.to_owned();
    let max_bytes = limits.max_image_bytes.min(limits.max_total_image_bytes);
    let task = tokio::task::spawn_blocking(move || decode_blocking(pending, &dir, max_bytes));

    match tokio::time::timeout(timeout, task).await {
        Err(_) => Err(ImageError::Timeout),
        Ok(Err(_)) => Err(ImageError::TaskFailed),
        Ok(Ok(result)) => result,
    }
}

fn decode_blocking(
    pending: PendingImage,
    dir: &Path,
    max_bytes: usize,
) -> Result<DecodedImage, ImageError> {
    let payload = pending
        .data_uri
        .get(pending.payload_offset..)
        .filter(|payload| payload.len() == pending.encoded_len)
        .ok_or(ImageError::DecodeFailed)?;

    let mut reader = DecoderReader::new(Cursor::new(payload.as_bytes()), &STANDARD);
    let mut temp = tempfile::Builder::new()
        .prefix("codex-file-id-proxy-image-")
        .tempfile_in(dir)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 65_536];
    let mut total = 0u64;

    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|_| ImageError::DecodeFailed)?;
        if read == 0 {
            break;
        }
        total = total.checked_add(read as u64).ok_or(ImageError::TooLarge)?;
        if total > max_bytes as u64 {
            return Err(ImageError::TooLarge);
        }
        hasher.update(&buffer[..read]);
        temp.as_file_mut().write_all(&buffer[..read])?;
    }

    temp.as_file_mut().flush()?;
    temp.as_file().sync_all()?;

    Ok(DecodedImage {
        temp,
        media_type: pending.media_type,
        sha256: format!("{:x}", hasher.finalize()),
        byte_len: total,
    })
}
