//! The window paints the ink the page paints: every pair in
//! `fixtures/lift-pairs.json`, which `lift-pairs.mjs` wrote by running the
//! page's own functions (ui/shell-term.js) over the same theme.

use serde_json::Value;
use terminal_window::theme::Theme;
use zerocode_pty::CellStyle;

const THEME: &str = include_str!("fixtures/dom-theme.json");
/// Written by `node tests/lift-pairs.mjs > tests/fixtures/lift-pairs.json`.
const PAIRS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/lift-pairs.json"
);

#[test]
fn every_sampled_pair_gets_the_pages_ink() {
    let look: Value = serde_json::from_str(THEME).expect("the theme is json");
    let mut theme = Theme::from_look(&look).expect("the theme reads");
    let text = std::fs::read_to_string(PAIRS)
        .unwrap_or_else(|error| panic!("{PAIRS}: {error} — write it with tests/lift-pairs.mjs"));
    let sample: Value = serde_json::from_str(&text).expect("the pairs are json");
    let pairs = sample["pairs"].as_array().expect("pairs");
    assert!(
        pairs.len() > 1000,
        "a sample, not a handful: {}",
        pairs.len()
    );
    let lifted = pairs.iter().filter(|pair| pair["lifted"] == true).count();
    assert!(lifted > 50, "the sample lifts some inks: {lifted}");

    let mut wrong = Vec::new();
    for pair in pairs {
        let style: CellStyle = serde_json::from_value(pair["style"].clone()).expect("a cell style");
        let (ink, _, was_lifted) = theme.paint(&style);
        let got = [ink.r, ink.g, ink.b].map(|part| (f64::from(part) * 255.0).round());
        let want: Vec<f64> = pair["ink"]
            .as_array()
            .expect("an ink")
            .iter()
            .map(|part| part.as_f64().expect("a channel"))
            .collect();
        if got[..] != want[..] || was_lifted != (pair["lifted"] == true) {
            wrong.push(format!(
                "{} → page {want:?} lifted {}, window {got:?} lifted {was_lifted}",
                pair["style"], pair["lifted"]
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} pairs differ from the page:\n{}",
        wrong.len(),
        pairs.len(),
        wrong
            .iter()
            .take(12)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
