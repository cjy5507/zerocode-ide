//! The live file as a running program meets it. A test binary of its own: what
//! it follows changes the prices of the whole process.

use std::{fs, path::Path};

fn write(path: &Path, rows: &serde_json::Value) {
    let body = serde_json::json!({"lists": {"acme": {"answered_at": 1}}, "rows": rows});
    fs::write(path, body.to_string()).unwrap();
}

#[test]
fn a_followed_file_prices_new_models_and_a_broken_one_changes_nothing() {
    let dir = std::env::temp_dir().join(format!("model-prices-live-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("prices.json");
    let input = |model| model_prices::price(model).map(|price| price.input);
    let checked = input("claude-opus-5").expect("a shipped row");

    // No file yet: the shipped rows alone.
    model_prices::follow(path.clone());
    assert_eq!(input("acme-next"), None);
    assert_eq!(input("claude-opus-5"), Some(checked));

    let next = |rate: f64| {
        serde_json::json!([{
            "model": "acme-next",
            "effective_from": "2026-01-01",
            "rates": {"input": rate, "output": 40}
        }])
    };
    write(&path, &next(8.0));
    model_prices::follow(path.clone());
    assert_eq!(input("acme-next"), Some(8.0));
    assert_eq!(input("claude-opus-5"), Some(checked));
    assert_eq!(
        model_prices::model_key("ACME-next (high)").as_deref(),
        Some("acme-next")
    );

    for broken in ["", "{\"rows\": [{\"model\": \"acme-next\"", "{}"] {
        fs::write(&path, broken).unwrap();
        model_prices::follow(path.clone());
        assert_eq!(input("acme-next"), Some(8.0), "after {broken:?}");
    }

    write(&path, &next(6.5));
    model_prices::follow(path);
    assert_eq!(input("acme-next"), Some(6.5));
    fs::remove_dir_all(dir).unwrap();
}
