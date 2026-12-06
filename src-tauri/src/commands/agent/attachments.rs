use crate::conversation::Attachment;
use crate::error::AppError;
use crate::limits;
use std::path::PathBuf;

#[tauri::command]
pub async fn agent_read_image_attachment(path: String) -> Result<Attachment, AppError> {
    let path = PathBuf::from(&path);

    let media_type = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => {
            return Err(AppError::Agent(String::from(
                "not an image file — drop a PNG, JPEG, GIF, or WebP",
            )))
        }
    };

    let raw_budget = limits::ATTACHMENT_MAX_BYTES / 4 * 3;
    let len = std::fs::metadata(&path)
        .map_err(|e| AppError::Agent(format!("could not read {}: {e}", path.display())))?
        .len();
    if len as usize > raw_budget {
        return Err(AppError::Limit(format!(
            "image is too large: {len} bytes (max {raw_budget})"
        )));
    }

    let bytes = std::fs::read(&path)
        .map_err(|e| AppError::Agent(format!("could not read {}: {e}", path.display())))?;

    Ok(Attachment {
        media_type: String::from(media_type),
        data: base64_encode(&bytes),
    })
}

pub(super) fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        out.push(ALPHABET[(n >> 18 & 63) as usize] as char);
        out.push(ALPHABET[(n >> 12 & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6 & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub(super) fn validate_attachments(
    attachments: Vec<Attachment>,
) -> Result<Vec<Attachment>, AppError> {
    const ALLOWED_MEDIA_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

    if attachments.len() > limits::ATTACHMENTS_MAX_COUNT {
        return Err(AppError::Limit(format!(
            "too many attachments: {} (max {})",
            attachments.len(),
            limits::ATTACHMENTS_MAX_COUNT
        )));
    }

    let mut total = 0usize;
    for attachment in &attachments {
        if !ALLOWED_MEDIA_TYPES.contains(&attachment.media_type.as_str()) {
            return Err(AppError::Limit(format!(
                "unsupported attachment media type: {} (expected one of {})",
                attachment.media_type,
                ALLOWED_MEDIA_TYPES.join(", ")
            )));
        }
        if attachment.data.len() > limits::ATTACHMENT_MAX_BYTES {
            return Err(AppError::Limit(format!(
                "attachment is too large: {} bytes of base64 (max {})",
                attachment.data.len(),
                limits::ATTACHMENT_MAX_BYTES
            )));
        }
        if !attachment
            .data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
        {
            return Err(AppError::Limit(String::from(
                "attachment data is not unwrapped standard base64 (strip any data: URI prefix and line breaks)",
            )));
        }
        total = total.saturating_add(attachment.data.len());
    }

    if total > limits::ATTACHMENTS_MAX_TOTAL_BYTES {
        return Err(AppError::Limit(format!(
            "attachments total {} bytes of base64 (max {})",
            total,
            limits::ATTACHMENTS_MAX_TOTAL_BYTES
        )));
    }

    Ok(attachments)
}
