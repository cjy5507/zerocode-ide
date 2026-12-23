//! A screenshot leaves the bridge as a file, not as a megabyte of base64.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// Where exported frames go: a private directory the window owns. `/tmp`
/// where a mode can be set on it; the user's temp directory on Windows,
/// whose default ACL is already the user's own.
fn export_dir() -> PathBuf {
    #[cfg(unix)]
    {
        PathBuf::from("/tmp/zerocode-computer-use")
    }
    #[cfg(not(unix))]
    {
        std::env::temp_dir().join("zerocode-computer-use")
    }
}

/// The PNG a provider answer carries (`screenshot.data`, base64) — the one
/// reader every consumer of a frame uses.
#[must_use]
pub fn screenshot_png(value: &Value) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let data = value.pointer("/screenshot/data").and_then(Value::as_str)?;
    base64::engine::general_purpose::STANDARD.decode(data).ok()
}

/// Write a picture as a new file its user alone reads; nothing is written over.
fn write_private(file: PathBuf, bytes: &[u8]) -> Option<PathBuf> {
    use std::io::Write as _;
    let mut new = std::fs::OpenOptions::new();
    new.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        new.mode(0o600);
    }
    new.open(&file).ok()?.write_all(bytes).ok()?;
    Some(file)
}

/// Export screenshot bytes out of the bridge response so JSON stays small and
/// local file permissions protect the image, and hand the bytes back to a
/// caller that keeps the frame too: to `out`, the new file its caller named,
/// or — none named, or none can be written there — to a file of the window's
/// own. The answer says which. A response without a screenshot, or one whose
/// bytes cannot be written, is left as it is.
pub fn export_screenshot(value: &mut Value, out: Option<&Path>) -> Option<Vec<u8>> {
    let bytes = screenshot_png(value)?;
    let file = out
        .and_then(|file| write_private(file.to_path_buf(), &bytes))
        .or_else(|| {
            let directory = export_dir();
            std::fs::create_dir_all(&directory).ok()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ =
                    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700));
            }
            let name = format!("{}-screenshot.png", uuid::Uuid::new_v4());
            write_private(directory.join(name), &bytes)
        })?;
    if let Some(screenshot) = value.get_mut("screenshot").and_then(Value::as_object_mut) {
        screenshot.remove("data");
        screenshot.insert(
            "path".into(),
            Value::String(file.to_string_lossy().into_owned()),
        );
        screenshot.insert("dataOmitted".into(), Value::Bool(true));
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really";

    fn pictured() -> Value {
        use base64::Engine as _;
        json!({
            "snapshot": { "id": "S" },
            "screenshot": {
                "data": base64::engine::general_purpose::STANDARD.encode(PNG),
                "format": "png",
                "width": 4,
                "height": 4,
                "scale": 1.0
            }
        })
    }

    /// A caller that named the picture's file finds it there; where it cannot
    /// be written, or something stands there already, the window's own file
    /// holds it, and the answer says which.
    #[test]
    fn a_picture_goes_to_the_file_its_caller_named() {
        let folder = tempfile::tempdir().unwrap();
        let out = folder.path().join("look.png");
        let mut answer = pictured();
        assert_eq!(
            export_screenshot(&mut answer, Some(&out)).as_deref(),
            Some(PNG)
        );
        assert_eq!(answer["screenshot"]["path"].as_str(), out.to_str());
        assert_eq!(std::fs::read(&out).unwrap(), PNG);
        std::fs::write(&out, b"the person's").unwrap();
        for taken in [&out, &folder.path().join("gone").join("look.png")] {
            let mut answer = pictured();
            export_screenshot(&mut answer, Some(taken)).unwrap();
            let path = PathBuf::from(answer["screenshot"]["path"].as_str().unwrap());
            assert!(path.starts_with(export_dir()), "{}", path.display());
            let _ = std::fs::remove_file(path);
        }
        assert_eq!(std::fs::read(&out).unwrap(), b"the person's");
    }

    #[test]
    fn the_bytes_become_a_private_file_and_the_json_names_it() {
        let (png, mut answer) = (PNG, pictured());
        assert_eq!(
            export_screenshot(&mut answer, None).as_deref(),
            Some(png),
            "the bytes written come back to a caller that keeps the frame"
        );
        let shot = answer["screenshot"].as_object().unwrap();
        assert!(shot.get("data").is_none());
        assert_eq!(shot["dataOmitted"], true);
        assert_eq!(shot["format"], "png", "the other keys stay");
        let path = PathBuf::from(shot["path"].as_str().unwrap());
        assert!(path.starts_with(export_dir()));
        assert_eq!(std::fs::read(&path).unwrap(), png);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let _ = std::fs::remove_file(path);

        let mut plain = json!({ "snapshot": { "id": "S" }, "screenshot": null });
        let before = plain.clone();
        assert!(export_screenshot(&mut plain, None).is_none());
        assert_eq!(plain, before, "nothing to export leaves the answer alone");
    }
}
