//! Shared limits and app-path validation for mobile-emulator commands.
//!
//! Platform modules own their tools (`adb`/`simctl`); this module owns the
//! limits both implementations must obey.

use std::path::PathBuf;

pub(super) const APP_COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);
pub(super) const SHORT_COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
pub(super) const COMMAND_OUTPUT_BYTES: usize = 256 * 1024;

pub(super) fn app_path(path: &str, extension: &str, directory: bool) -> Result<PathBuf, String> {
    if path.trim().is_empty() || path.as_bytes().contains(&0) {
        return Err("앱 경로가 비어 있거나 올바르지 않습니다".to_string());
    }
    let canonical = std::fs::canonicalize(path)
        .map_err(|error| format!("앱 경로를 열 수 없습니다: {error}"))?;
    let metadata = std::fs::metadata(&canonical).map_err(|error| error.to_string())?;
    if directory != metadata.is_dir() || (!directory && !metadata.is_file()) {
        return Err(if directory {
            "iOS Simulator 앱은 .app 번들이어야 합니다".to_string()
        } else {
            "Android 앱은 APK 파일이어야 합니다".to_string()
        });
    }
    let actual = canonical
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_default();
    if !actual.eq_ignore_ascii_case(extension) {
        return Err(format!(".{extension} 앱만 설치할 수 있습니다"));
    }
    if !directory && metadata.len() == 0 {
        return Err("빈 APK 파일은 설치할 수 없습니다".to_string());
    }
    Ok(canonical)
}
