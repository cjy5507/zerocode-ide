//! The family the grid paints with (stage 0's `choose_font`): the first the
//! page asked for that the system offers, loaded from its file when the
//! system keeps it for its own use. What was found is said beside every
//! measurement, so a run in a fallback face says so.

use std::borrow::Cow;
use std::fs;
use std::path::PathBuf;

use gpui::App;
use serde_json::{Value, json};

/// A family macOS keeps for its own use cannot be picked by name (`SF Mono` is
/// not among the families an app sees), but its file can be loaded.
fn system_font_file(family: &str) -> Option<PathBuf> {
    let file = match family {
        "SF Mono" => "/System/Library/Fonts/SFNSMono.ttf",
        _ => return None,
    };
    Some(PathBuf::from(file)).filter(|path| path.exists())
}

fn offered(cx: &App, family: &str) -> bool {
    cx.text_system()
        .all_font_names()
        .iter()
        .any(|name| name == family)
}

/// The family to paint with, from `wanted` (first choice first) and any font
/// `files` to load first; and what was found.
pub fn choose(cx: &mut App, wanted: &[String], files: &[PathBuf]) -> (String, Value) {
    let mut files = files.to_vec();
    let first = wanted.first().cloned().unwrap_or_else(|| "SF Mono".into());
    let offered_by_name = offered(cx, &first);
    if !offered_by_name && let Some(file) = system_font_file(&first) {
        files.push(file);
    }
    let mut loaded = Vec::new();
    for file in files {
        let result = fs::read(&file)
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                cx.text_system()
                    .add_fonts(vec![Cow::Owned(bytes)])
                    .map_err(|error| error.to_string())
            });
        loaded.push(match result {
            Ok(()) => json!({ "file": file, "ok": true }),
            Err(error) => json!({ "file": file, "ok": false, "error": error }),
        });
    }
    let family = std::iter::once(&first)
        .chain(wanted.iter().skip(1))
        .find(|family| offered(cx, family))
        .cloned()
        .unwrap_or(first);
    let available = offered(cx, &family);
    let facts = json!({
        "family": family,
        "asked": wanted,
        "offeredByName": offered_by_name,
        "loaded": loaded,
        "available": available,
    });
    (family, facts)
}
