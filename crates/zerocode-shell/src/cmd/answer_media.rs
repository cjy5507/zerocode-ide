//! A PDF named by an answer is read on request, with the file viewer's
//! project fence. Exports accept bytes and a format, never a destination.

use crate::shell_runtime::{reserved_download_path, resolve_in_project};
use crate::{AppHandle, AppState, Manager, ShellStateExt, State};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tauri::ipc::{InvokeBody, Request, Response};

const MAX_BYTES: u64 = 12 * 1024 * 1024;

pub(crate) fn project_pdf(root: &Path, path: &str) -> Result<Vec<u8>, &'static str> {
    let file = resolve_in_project(root, path).map_err(|_| "unavailable")?;
    if !file
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
    {
        return Err("format");
    }
    let meta = file.metadata().map_err(|_| "unavailable")?;
    if !meta.is_file() {
        return Err("unavailable");
    }
    if meta.len() > MAX_BYTES {
        return Err("limit");
    }
    // The file can grow between the metadata probe and the read.
    let mut data = Vec::with_capacity(meta.len() as usize);
    std::fs::File::open(file)
        .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut data))
        .map_err(|_| "unavailable")?;
    if data.len() as u64 > MAX_BYTES {
        return Err("limit");
    }
    if !data.starts_with(b"%PDF-") {
        return Err("format");
    }
    Ok(data)
}

#[tauri::command(async)]
pub(crate) fn read_answer_pdf(
    state: State<'_, AppState>,
    path: String,
) -> Result<Response, &'static str> {
    project_pdf(&state.active_root(), &path).map(Response::new)
}

pub(crate) fn save_in(dir: &Path, format: &str, bytes: &[u8]) -> Result<PathBuf, &'static str> {
    if bytes.is_empty() || bytes.len() as u64 > MAX_BYTES {
        return Err("limit");
    }
    let name = match format {
        "pdf" if bytes.starts_with(b"%PDF-") => "answer.pdf",
        "png" if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => "answer.png",
        "jpeg" if bytes.starts_with(b"\xff\xd8\xff") => "answer.jpg",
        "gif" if bytes.starts_with(b"GIF8") => "answer.gif",
        "webp" if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => "answer.webp",
        "svg" if bytes.starts_with(b"<svg ") => "diagram.svg",
        "csv" if std::str::from_utf8(bytes).is_ok() => "answer.csv",
        _ => return Err("format"),
    };
    let path = reserved_download_path(dir, name).map_err(|_| "destination")?;
    let mut file = std::fs::File::create_new(&path).map_err(|_| "destination")?;
    if file.write_all(bytes).is_err() {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err("write");
    }
    Ok(path)
}

#[tauri::command(async)]
pub(crate) fn save_answer_media(
    app: AppHandle,
    request: Request<'_>,
) -> Result<PathBuf, &'static str> {
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("format");
    };
    let format = request
        .headers()
        .get("x-answer-format")
        .and_then(|h| h.to_str().ok())
        .ok_or("format")?;
    let folder = app.path().download_dir().map_err(|_| "destination")?;
    save_in(&folder, format, bytes)
}
