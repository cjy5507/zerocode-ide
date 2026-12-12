//! Multimodal image staging, clipboard paste, drag-drop validation, and
//! path-confined preview serving for ZeroCode Bots.

use std::fs::{self, File};
use std::io::{Cursor, Read as _};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat as ImgFmt, ImageReader};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager as _, State};
use zerocode_core::bots::model::validate_bot_id;
use zerocode_core::bots::{BotsError, TurnHand};

use crate::bots_runtime::BotsRuntime;
use crate::bots_store::{bots_root, write_private_file};
use crate::cmd::bots::{is_forbidden_secret_file, turn_hand_of};
use crate::computer_use::self_surface::Hand;
use crate::{AppState, ShellStateExt};

/// Chosen, not measured: Codex `ResizeToFit` cap for Retina screenshots.
pub(crate) const MAX_IMAGE_EDGE_PX: u32 = 2048;
/// Chosen, not measured: 4.5 MiB target after resize/re-encode so screenshots fit wire limits.
pub(crate) const MAX_IMAGE_BYTES: usize = 4_500_000;
/// Chosen, not measured: bounds per-message attachment payload size.
pub(crate) const MAX_COMPOSER_ATTACHMENTS: usize = 4;
/// Chosen, not measured: 5 MiB preview read cap.
pub(crate) const MAX_IMAGE_PREVIEW_BYTES: u64 = 5 * 1024 * 1024;
/// Chosen, not measured: 20 MiB raw input cap before Retina downscaling.
const MAX_DROPPED_IMAGE_RAW_BYTES: u64 = 20 * 1024 * 1024;
/// Chosen, not measured: 4 MiB read cap for dropped text files.
const MAX_DROPPED_TEXT_RAW_BYTES: u64 = 4 * 1024 * 1024;
/// Magic-header probe length (covers PNG 8B, JPEG 3B, RIFF/WEBP 12B).
const MAGIC_HEADER_BYTES: usize = 12;

static ATTACH_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StagedAttachment {
    pub(crate) path: String,
    pub(crate) display_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) stored_rel_path: Option<String>,
    pub(crate) mime_type: String,
    pub(crate) is_image: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) height: Option<u32>,
    pub(crate) byte_len: usize,
    pub(crate) truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImageFormat {
    Png,
    Jpeg,
    Webp,
}

impl ImageFormat {
    pub(crate) fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }

    pub(crate) fn ext(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }

    fn to_image_crate_format(self) -> Option<ImgFmt> {
        match self {
            Self::Png => Some(ImgFmt::Png),
            Self::Jpeg => Some(ImgFmt::Jpeg),
            Self::Webp => None,
        }
    }
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 30 {
        return None;
    }
    match &bytes[12..16] {
        b"VP8 " if bytes[23] == 0x9D && bytes[24] == 0x01 && bytes[25] == 0x2A => {
            let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
            let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
            (w > 0 && h > 0).then_some((w, h))
        }
        b"VP8L" if bytes[20] == 0x2F => {
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
        }
        b"VP8X" => {
            let w = 1
                + (u32::from(bytes[24])
                    | (u32::from(bytes[25]) << 8)
                    | (u32::from(bytes[26]) << 16));
            let h = 1
                + (u32::from(bytes[27])
                    | (u32::from(bytes[28]) << 8)
                    | (u32::from(bytes[29]) << 16));
            Some((w, h))
        }
        _ => None,
    }
}

pub(crate) fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let fmt = sniff_image_format(bytes)?;
    match fmt {
        ImageFormat::Webp => webp_dimensions(bytes),
        ImageFormat::Png | ImageFormat::Jpeg => {
            let img_fmt = fmt.to_image_crate_format()?;
            image::ImageReader::with_format(std::io::Cursor::new(bytes), img_fmt)
                .into_dimensions()
                .ok()
        }
    }
}

pub(crate) fn sniff_image_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(ImageFormat::Png);
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some(ImageFormat::Jpeg);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(ImageFormat::Webp);
    }
    None
}

fn sniff_file_image_format(path: &Path) -> Result<Option<ImageFormat>, String> {
    let mut file = File::open(path).map_err(|err| format!("attachment_unreadable: {err}"))?;
    let mut header = [0u8; MAGIC_HEADER_BYTES];
    let n = file
        .read(&mut header)
        .map_err(|err| format!("attachment_unreadable: {err}"))?;
    Ok(sniff_image_format(&header[..n]))
}

pub(crate) fn channel_attachments_dir(
    config_root: &Path,
    channel_id: &str,
) -> Result<PathBuf, String> {
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    Ok(bots_root(config_root).join("attachments").join(channel_id))
}

pub(crate) fn remove_channel_attachments(config_root: &Path, channel_id: &str) {
    if let Ok(dir) = channel_attachments_dir(config_root, channel_id)
        && dir.exists()
    {
        let _ = fs::remove_dir_all(&dir);
    }
}

fn next_attachment_file_name(dir: &Path, ext: &str) -> String {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    loop {
        let seq = ATTACH_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = format!("pasted-image-{now_ms}-{seq}.{ext}");
        if !dir.join(&candidate).exists() {
            return candidate;
        }
    }
}

fn encode_png(img: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImgFmt::Png).ok()?;
    Some(out.into_inner())
}

fn encode_jpeg(img: &DynamicImage, quality: u8) -> Option<Vec<u8>> {
    let rgb = img.to_rgb8();
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    encoder.encode_image(&rgb).ok()?;
    Some(out)
}

fn encode_bounded_image(img: DynamicImage) -> Result<(Vec<u8>, ImageFormat, u32, u32), String> {
    let fitted = if img.width() > MAX_IMAGE_EDGE_PX || img.height() > MAX_IMAGE_EDGE_PX {
        img.resize(MAX_IMAGE_EDGE_PX, MAX_IMAGE_EDGE_PX, FilterType::Lanczos3)
    } else {
        img
    };
    let (w, h) = (fitted.width(), fitted.height());
    if let Some(png_bytes) = encode_png(&fitted)
        && png_bytes.len() <= MAX_IMAGE_BYTES
    {
        return Ok((png_bytes, ImageFormat::Png, w, h));
    }

    // Chosen, not measured: JPEG quality stepdown fits noisy Retina photos under 4.5 MiB
    // across macOS and Windows without sacrificing native 2048px dimensions.
    for quality in [88u8, 78, 65] {
        if let Some(jpeg_bytes) = encode_jpeg(&fitted, quality)
            && jpeg_bytes.len() <= MAX_IMAGE_BYTES
        {
            return Ok((jpeg_bytes, ImageFormat::Jpeg, w, h));
        }
    }

    // Chosen, not measured: progressive scale rungs guarantee <= 4.5 MiB on all platforms.
    for scale in [0.85_f64, 0.70, 0.55, 0.40] {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let nw = (f64::from(w) * scale).round().max(1.0) as u32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let nh = (f64::from(h) * scale).round().max(1.0) as u32;
        let smaller = fitted.resize(nw, nh, FilterType::Lanczos3);
        if let Some(jpeg_bytes) = encode_jpeg(&smaller, 80)
            && jpeg_bytes.len() <= MAX_IMAGE_BYTES
        {
            return Ok((
                jpeg_bytes,
                ImageFormat::Jpeg,
                smaller.width(),
                smaller.height(),
            ));
        }
    }
    Err("image_too_large".to_string())
}

pub(crate) fn stage_image_bytes(
    config_root: &Path,
    channel_id: &str,
    raw_bytes: &[u8],
    original_name: &str,
) -> Result<StagedAttachment, String> {
    let dir = channel_attachments_dir(config_root, channel_id)?;
    fs::create_dir_all(&dir).map_err(|err| format!("attachment_dir_create_failed: {err}"))?;
    let fmt =
        sniff_image_format(raw_bytes).ok_or_else(|| "unsupported_image_format".to_string())?;

    let (encoded_bytes, out_fmt, width, height) = if let Some(crate_fmt) =
        fmt.to_image_crate_format()
    {
        let (w, h) = ImageReader::with_format(Cursor::new(raw_bytes), crate_fmt)
            .into_dimensions()
            .map_err(|_| "invalid_image_data".to_string())?;
        if w == 0 || h == 0 {
            return Err("invalid_image_data".to_string());
        }
        if w <= MAX_IMAGE_EDGE_PX && h <= MAX_IMAGE_EDGE_PX && raw_bytes.len() <= MAX_IMAGE_BYTES {
            image::load_from_memory_with_format(raw_bytes, crate_fmt)
                .map_err(|_| "invalid_image_data".to_string())?;
            (raw_bytes.to_vec(), fmt, w, h)
        } else {
            let decoded = image::load_from_memory_with_format(raw_bytes, crate_fmt)
                .map_err(|_| "invalid_image_data".to_string())?;
            encode_bounded_image(decoded)?
        }
    } else {
        let (w, h) = webp_dimensions(raw_bytes).ok_or_else(|| "invalid_image_data".to_string())?;
        if w <= MAX_IMAGE_EDGE_PX && h <= MAX_IMAGE_EDGE_PX && raw_bytes.len() <= MAX_IMAGE_BYTES {
            (raw_bytes.to_vec(), fmt, w, h)
        } else {
            return Err("image_too_large".to_string());
        }
    };

    let file_name = next_attachment_file_name(&dir, out_fmt.ext());
    let dest_path = dir.join(&file_name);
    write_private_file(&dest_path, &encoded_bytes)?;
    let display_name = Path::new(original_name)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&file_name)
        .to_string();
    let canonical = fs::canonicalize(&dest_path).unwrap_or(dest_path);

    Ok(StagedAttachment {
        path: canonical.to_string_lossy().into_owned(),
        display_path: display_name,
        stored_rel_path: Some(file_name),
        mime_type: out_fmt.mime().to_string(),
        is_image: true,
        width: Some(width),
        height: Some(height),
        byte_len: encoded_bytes.len(),
        truncated: false,
    })
}

pub(crate) fn read_bounded_file(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    let meta = fs::metadata(path).map_err(|err| format!("attachment_unreadable: {err}"))?;
    if !meta.is_file() {
        return Err("attachment_not_file".to_string());
    }
    if meta.len() > max_bytes {
        return Err("attachment_too_large".to_string());
    }
    let file = File::open(path).map_err(|err| format!("attachment_unreadable: {err}"))?;
    let mut buf = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|err| format!("attachment_unreadable: {err}"))?;
    if buf.len() as u64 > max_bytes {
        return Err("attachment_too_large".to_string());
    }
    Ok(buf)
}

pub(crate) fn stage_dropped_files_in(
    config_root: &Path,
    runtime: &BotsRuntime,
    channel_id: &str,
    paths: &[String],
) -> Result<Vec<StagedAttachment>, String> {
    validate_bot_id(channel_id).map_err(|err| err.to_string())?;
    let mut staged = Vec::new();
    let mut allowlist = Vec::new();

    for raw in paths.iter().take(MAX_COMPOSER_ATTACHMENTS) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = Path::new(trimmed);
        if is_forbidden_secret_file(path) {
            return Err("attachment_secret_forbidden".to_string());
        }
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
        if zerocode_core::hand_in::secret_name(file_name) {
            return Err("attachment_secret_forbidden".to_string());
        }
        let canonical =
            fs::canonicalize(path).map_err(|err| format!("attachment_unreadable: {err}"))?;
        let canon_name = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(file_name);
        if is_forbidden_secret_file(&canonical) || zerocode_core::hand_in::secret_name(canon_name) {
            return Err("attachment_secret_forbidden".to_string());
        }

        // Sniff 12-byte magic header BEFORE reading the full file so oversized text/log
        // files fail at the 4 MiB metadata check instead of allocating up to 20 MiB.
        let is_image = sniff_file_image_format(&canonical)?.is_some();
        let read_cap = if is_image {
            MAX_DROPPED_IMAGE_RAW_BYTES
        } else {
            MAX_DROPPED_TEXT_RAW_BYTES
        };
        let bytes = read_bounded_file(&canonical, read_cap)?;
        if is_image && sniff_image_format(&bytes).is_some() {
            let item = stage_image_bytes(config_root, channel_id, &bytes, canon_name)?;
            allowlist.push(PathBuf::from(&item.path));
            staged.push(item);
        } else {
            if bytes.len() as u64 > MAX_DROPPED_TEXT_RAW_BYTES {
                return Err("attachment_too_large".to_string());
            }
            if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() {
                return Err("attachment_binary_unsupported".to_string());
            }
            allowlist.push(canonical.clone());
            staged.push(StagedAttachment {
                path: canonical.to_string_lossy().into_owned(),
                display_path: canon_name.to_string(),
                stored_rel_path: None,
                mime_type: "text/plain".to_string(),
                is_image: false,
                width: None,
                height: None,
                byte_len: bytes.len(),
                truncated: false,
            });
        }
    }

    if !allowlist.is_empty() {
        runtime.allow_picked_context_files(&allowlist);
    }
    Ok(staged)
}

pub(crate) fn resolve_channel_attachment_path(
    config_root: &Path,
    channel_id: &str,
    rel_path: &str,
) -> Result<PathBuf, String> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty() || trimmed.contains('\\') {
        return Err("invalid_attachment_path".to_string());
    }
    let rel = Path::new(trimmed);
    if rel.is_absolute() {
        return Err("invalid_attachment_path".to_string());
    }
    let mut normal_count = 0usize;
    for comp in rel.components() {
        match comp {
            Component::Normal(_) => normal_count += 1,
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => {
                return Err("invalid_attachment_path".to_string());
            }
        }
    }
    if normal_count == 0 {
        return Err("invalid_attachment_path".to_string());
    }

    let dir = channel_attachments_dir(config_root, channel_id)?;
    let canon_dir = fs::canonicalize(&dir).map_err(|_| "attachment_not_found".to_string())?;
    let canon_target =
        fs::canonicalize(canon_dir.join(rel)).map_err(|_| "attachment_not_found".to_string())?;
    if !canon_target.starts_with(&canon_dir) {
        return Err("invalid_attachment_path".to_string());
    }
    Ok(canon_target)
}

pub(crate) fn read_attachment_preview_in(
    config_root: &Path,
    channel_id: &str,
    rel_path: &str,
) -> Result<String, String> {
    use base64::Engine as _;

    let canon_target = resolve_channel_attachment_path(config_root, channel_id, rel_path)?;
    let bytes = read_bounded_file(&canon_target, MAX_IMAGE_PREVIEW_BYTES)?;
    let fmt = sniff_image_format(&bytes).ok_or_else(|| "unsupported_image_format".to_string())?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(format!("data:{};base64,{encoded}", fmt.mime()))
}

#[tauri::command(rename_all = "snake_case")]
pub(crate) async fn bots_paste_clipboard_image(
    app: AppHandle,
    hand: Hand<'_>,
    channel_id: String,
) -> Result<StagedAttachment, String> {
    if turn_hand_of(hand) != TurnHand::Person {
        return Err(BotsError::HumanHandRequired.to_string());
    }
    validate_bot_id(&channel_id).map_err(|err| err.to_string())?;
    let bytes = tokio::task::spawn_blocking(crate::cmd::board::clipboard_png)
        .await
        .map_err(|err| format!("clipboard_read_failed: {err}"))??
        .ok_or_else(|| "clipboard_no_image".to_string())?;
    let state = app.state::<AppState>();
    let staged = stage_image_bytes(state.config_root(), &channel_id, &bytes, "clipboard.png")?;
    state
        .bots()
        .allow_picked_context_files(&[PathBuf::from(&staged.path)]);
    Ok(staged)
}

#[tauri::command(async, rename_all = "snake_case")]
pub(crate) fn bots_stage_dropped_files(
    state: State<'_, AppState>,
    hand: Hand<'_>,
    channel_id: String,
    paths: Vec<String>,
) -> Result<Vec<StagedAttachment>, String> {
    if turn_hand_of(hand) != TurnHand::Person {
        return Err(BotsError::HumanHandRequired.to_string());
    }
    stage_dropped_files_in(state.config_root(), state.bots(), &channel_id, &paths)
}

#[tauri::command(async, rename_all = "snake_case")]
pub(crate) fn bots_read_attachment_preview(
    state: State<'_, AppState>,
    channel_id: String,
    rel_path: String,
) -> Result<String, String> {
    read_attachment_preview_in(state.config_root(), &channel_id, &rel_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbImage;

    fn synthetic_rgb(width: u32, height: u32) -> DynamicImage {
        let mut img = RgbImage::new(width, height);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            *pixel = image::Rgb([
                ((x.wrapping_mul(3) + y) % 251) as u8,
                ((x + y.wrapping_mul(7)) % 251) as u8,
                ((x.wrapping_mul(11) + y.wrapping_mul(13)) % 251) as u8,
            ]);
        }
        DynamicImage::ImageRgb8(img)
    }

    fn synthetic_png(width: u32, height: u32) -> Vec<u8> {
        encode_png(&synthetic_rgb(width, height)).expect("png encode")
    }

    fn synthetic_jpeg(width: u32, height: u32) -> Vec<u8> {
        encode_jpeg(&synthetic_rgb(width, height), 85).expect("jpeg encode")
    }

    #[test]
    fn stage_image_bytes_resizes_retina_png_to_max_edge_and_byte_cap() {
        let dir = tempfile::tempdir().expect("tempdir");
        let raw = synthetic_png(2600, 1800);
        let staged = stage_image_bytes(dir.path(), "ch-retina", &raw, "retina.png").expect("stage");

        assert!(staged.is_image);
        assert!(matches!(
            staged.mime_type.as_str(),
            "image/png" | "image/jpeg"
        ));
        let w = staged.width.expect("width");
        let h = staged.height.expect("height");
        assert!(w <= MAX_IMAGE_EDGE_PX && h <= MAX_IMAGE_EDGE_PX, "{w}x{h}");
        assert_eq!(w, 2048);
        assert!((1417..=1419).contains(&h), "proportional height {h}");
        assert!(staged.byte_len <= MAX_IMAGE_BYTES);
        let rel = staged.stored_rel_path.as_deref().expect("rel path");
        assert!(!rel.contains('/'));
        assert!(rel.starts_with("pasted-image-"));

        let preview = read_attachment_preview_in(dir.path(), "ch-retina", rel).expect("preview");
        assert!(
            preview.starts_with("data:image/png;base64,")
                || preview.starts_with("data:image/jpeg;base64,")
        );
    }

    #[test]
    fn stage_image_bytes_resizes_oversized_jpeg_cross_platform() {
        let dir = tempfile::tempdir().expect("tempdir");
        let raw = synthetic_jpeg(2600, 1800);
        let staged = stage_image_bytes(dir.path(), "ch-jpg", &raw, "photo.jpg").expect("stage jpg");

        assert!(staged.is_image);
        assert_eq!(staged.width, Some(2048));
        assert!((1417..=1419).contains(&staged.height.expect("h")));
        assert!(staged.byte_len <= MAX_IMAGE_BYTES);
    }

    #[test]
    fn read_attachment_preview_rejects_traversal_and_absolute_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let raw = synthetic_png(64, 64);
        let staged = stage_image_bytes(dir.path(), "ch-sec", &raw, "ok.png").expect("stage");
        let rel = staged.stored_rel_path.expect("rel");
        assert!(read_attachment_preview_in(dir.path(), "ch-sec", &rel).is_ok());

        for bad in [
            "../secret.png",
            "sub/../secret.png",
            "/etc/passwd",
            "",
            "..\\secret.png",
        ] {
            assert_eq!(
                read_attachment_preview_in(dir.path(), "ch-sec", bad).unwrap_err(),
                "invalid_attachment_path",
                "{bad} must be rejected"
            );
        }
    }

    #[test]
    fn stage_dropped_files_rejects_secret_and_oversized_text_before_full_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = BotsRuntime::default();
        let files_dir = dir.path().join("drop");
        fs::create_dir_all(&files_dir).expect("mkdir");

        let secret = files_dir.join(".env.production");
        fs::write(&secret, b"API_KEY=secret\n").expect("write secret");
        let err = stage_dropped_files_in(
            dir.path(),
            &rt,
            "ch-drop",
            &[secret.to_string_lossy().into_owned()],
        )
        .unwrap_err();
        assert_eq!(err, "attachment_secret_forbidden");

        let oversized_log = files_dir.join("huge.log");
        fs::write(
            &oversized_log,
            vec![b'a'; (MAX_DROPPED_TEXT_RAW_BYTES + 1024) as usize],
        )
        .expect("write oversized log");
        let err = stage_dropped_files_in(
            dir.path(),
            &rt,
            "ch-drop",
            &[oversized_log.to_string_lossy().into_owned()],
        )
        .unwrap_err();
        assert_eq!(err, "attachment_too_large");

        let note = files_dir.join("notes.md");
        fs::write(&note, b"# Notes\nHello\n").expect("write note");
        let png = files_dir.join("shot.png");
        fs::write(&png, synthetic_png(120, 80)).expect("write png");

        let staged = stage_dropped_files_in(
            dir.path(),
            &rt,
            "ch-drop",
            &[
                note.to_string_lossy().into_owned(),
                png.to_string_lossy().into_owned(),
            ],
        )
        .expect("stage files");
        assert_eq!(staged.len(), 2);
        assert!(!staged[0].is_image);
        assert!(staged[1].is_image);
        assert_eq!(staged[1].width, Some(120));
    }
}
