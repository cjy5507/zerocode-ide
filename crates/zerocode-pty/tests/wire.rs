//! The pull's compact wire (`zerocode_pty::wire`) against the JSON it stands in
//! for, on one answer holding every shape a frame can take (t-193402).
//!
//! The fixture is shared: this side pins the bytes the engine writes for it,
//! and the window's `term-pull-wire` check decodes those same bytes and asks
//! for the same JSON — so the two halves of the wire cannot drift apart
//! without one of them going red.

use std::fmt::Write as _;

use zerocode_pty::{GridDelta, PulledScreen, PulledScreens, wire};

const FIXTURE: &str = include_str!("fixtures/term-pull-wire.json");

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

fn screens(answer: &serde_json::Value) -> PulledScreens {
    PulledScreens {
        screens: answer["screens"]
            .as_array()
            .expect("screens")
            .iter()
            .map(|screen| PulledScreen {
                term: serde_json::from_value(screen["term"].clone()).expect("term"),
                frames: serde_json::from_value::<Vec<GridDelta>>(screen["frames"].clone())
                    .expect("frames"),
            })
            .collect(),
        missing: serde_json::from_value(answer["missing"].clone()).expect("missing"),
    }
}

fn golden() -> serde_json::Value {
    serde_json::from_str(FIXTURE).expect("the fixture is JSON")
}

#[test]
fn the_fixture_is_the_json_the_engine_writes() {
    let golden = golden();
    let answer = screens(&golden["answer"]);
    assert_eq!(
        serde_json::to_value(&answer).expect("serialises"),
        golden["answer"],
        "the fixture is not what the engine would answer as JSON, so the window \
         would be checked against an answer no backend sends"
    );
}

#[test]
fn the_compact_wire_is_the_pinned_bytes() {
    let golden = golden();
    let bytes = wire::encode(&screens(&golden["answer"])).expect("every number fits its field");
    assert_eq!(&bytes[..4], b"ZCBT");
    assert_eq!(bytes[4], wire::VERSION);
    assert_ne!(
        bytes[0], b'{',
        "a reader tells the two spellings apart by the first byte"
    );
    assert_eq!(
        hex(&bytes),
        golden["binary"].as_str().expect("binary"),
        "the compact wire changed: the window decodes the pinned bytes \
         (`term-pull-wire`), so a new layout is a new VERSION and both halves"
    );
}

/// A number its field cannot hold is not written short — the answer is
/// refused, and the host answers JSON, which the window reads too.
#[test]
fn a_number_past_its_field_is_refused_not_cut() {
    let golden = golden();
    let mut answer = screens(&golden["answer"]);
    answer.screens[0].frames[0].rows[0].index = usize::from(u16::MAX) + 1;
    assert_eq!(wire::encode(&answer), None, "a row index past u16");

    let mut answer = screens(&golden["answer"]);
    answer.screens[0].frames[1].scrollback_trimmed =
        usize::try_from(u64::from(u32::MAX) + 1).expect("a 64-bit host");
    assert_eq!(wire::encode(&answer), None, "a history past u32");

    let mut answer = screens(&golden["answer"]);
    answer.screens[1].frames[1].view_shift =
        isize::try_from(i64::from(i32::MIN) - 1).expect("a 64-bit host");
    assert_eq!(wire::encode(&answer), None, "a view shift past i32");
}

/// The screen the window's throughput check calls dense: 60×220, the colour
/// changing every four columns (ui/tests/terminal-throughput.mjs `denseRow`).
fn dense_screen() -> PulledScreens {
    const ROWS: usize = 60;
    const COLS: usize = 220;
    let rows: Vec<serde_json::Value> = (0..ROWS)
        .map(|index| {
            let mut text = format!("{index} ");
            while text.len() < COLS {
                text.push_str("abcdef0123456789 ");
            }
            text.truncate(COLS);
            let runs: Vec<serde_json::Value> = (0..COLS)
                .step_by(4)
                .map(|at| serde_json::json!([at, 4, { "fg": { "indexed": (at / 4 + index) % 256 } }]))
                .collect();
            serde_json::json!({ "index": index, "text": text, "runs": runs })
        })
        .collect();
    let frame: GridDelta = serde_json::from_value(serde_json::json!({
        "rows": rows, "scrolled_lines": 0, "cursor": [ROWS - 1, 0], "title": null,
        "alt_screen": false, "size": [ROWS, COLS], "full": false, "cursor_visible": true,
        "mouse_tracking": "off", "mouse_sgr": false, "focus_reporting": false, "bell": false,
        "view_offset": 0, "scrollback_len": 0,
    }))
    .expect("a frame");
    PulledScreens {
        screens: vec![PulledScreen {
            term: 1,
            frames: vec![frame],
        }],
        missing: Vec::new(),
    }
}

#[test]
fn a_dense_screen_crosses_in_well_under_half_its_json() {
    let answer = dense_screen();
    let json = serde_json::to_vec(&answer).expect("serialises").len();
    let compact = wire::encode(&answer).expect("fits").len();
    println!("dense 60x220 pull answer: JSON {json} B, compact {compact} B");
    // The window's own count of the same screen's JSON is 113,237 B; the two
    // differ only by the few frame fields the browser fixture leaves out.
    assert!(
        (110_000..118_000).contains(&json),
        "the dense screen is not the screen the window measures: {json} B of JSON"
    );
    assert!(
        compact * 2 < json,
        "the compact wire is {compact} B against {json} B of JSON"
    );
}
