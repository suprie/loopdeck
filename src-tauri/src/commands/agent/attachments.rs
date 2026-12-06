//! Read and validate image attachments at the agent command boundary.

use crate::conversation::Attachment;
use crate::error::AppError;
use crate::limits;
use std::path::PathBuf;

/// Read an image file from disk into an inline-base64 [`Attachment`].
///
/// Exists for the composer's drag-and-drop path only. A drop is delivered by
/// Tauri as a *filesystem path*, not as bytes — unlike paste and the file
/// picker, which hand the webview a `File` directly — so something has to read
/// it. (Tauri's native drag-drop is what delivers folder drops to the import
/// screen; switching the window to webview-level HTML5 drops in order to get
/// bytes in the browser would break that, hence this command.)
///
/// Returns the raw file bytes base64-encoded at original size. The caller
/// re-runs the result through the same downscale pipeline that paste uses, so
/// the transcript-size guarantees hold no matter which affordance was used.
#[tauri::command]
pub async fn agent_read_image_attachment(path: String) -> Result<Attachment, AppError> {
    let path = PathBuf::from(&path);

    // Media type is derived from the extension rather than sniffed: the value
    // is echoed to the model as the content block's `media_type`, and the
    // frontend re-encodes anyway, so a mislabelled extension degrades to a
    // decode failure in the browser rather than anything dangerous.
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

    // Check the size before reading so a multi-gigabyte file is refused rather
    // than pulled into memory first. The budget is on base64 length, which
    // inflates the raw bytes by 4/3.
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

/// Standard-alphabet base64 with padding.
///
/// Hand-rolled to avoid pulling in a dependency for ~15 lines used on exactly
/// one path; the `data` field's contract (unwrapped, standard alphabet, no
/// line breaks) is narrow enough that the generality of a crate buys nothing.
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

/// Bound and sanity-check composer attachments at the IPC boundary.
///
/// The frontend already downscales and re-encodes before invoking, so in
/// normal operation nothing here ever trips. It exists because the IPC surface
/// is reachable by anything running in the webview, and everything downstream
/// treats these bytes as trusted: they go inline into the NDJSON line written
/// to the agent's stdin *and* into the on-disk transcript. An unbounded or
/// malformed value would corrupt one or both.
///
/// Only structural properties are checked — size, count, media type, and that
/// the payload is really standard base64 with no embedded newline (which would
/// split the single-line NDJSON turn into two malformed ones). Whether the
/// decoded bytes are a valid image is the model's problem, not ours.
pub(super) fn validate_attachments(
    attachments: Vec<Attachment>,
) -> Result<Vec<Attachment>, AppError> {
    /// Media types the Anthropic content block accepts. A value outside this
    /// set would be rejected by the API mid-turn with a far less obvious
    /// error, so it fails here instead.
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
        // Rejects whitespace-wrapped base64 (some encoders line-wrap at 76
        // chars) as well as a `data:` URI prefix that was never stripped.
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
