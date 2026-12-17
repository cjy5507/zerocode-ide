use super::*;

/// The windows read off this Mac's window list on 09-30, written as read —
/// never through the constants, so a constant that is wrong fails here: the
/// owner "Window Server", level 2147483630, 23×22 (a 1080×1920 display
/// beside a 1920×1080 one) and 28×40 (right after the built-in display
/// closed); and 28×40 at the largest pointer size, four times: 112×160.
#[test]
fn the_pointer_as_read_off_the_window_list_is_the_pointer() {
    for (width, height) in [(23.0, 22.0), (28.0, 40.0), (112.0, 160.0)] {
        assert!(
            is_pointer_picture(2_147_483_630, "Window Server", width, height),
            "{width}×{height}"
        );
    }
}

/// One fact short is not the pointer: another level, another owner — the
/// window server's process name "WindowServer" is not the name the window
/// list gives its windows — or a side bigger than any pointer.
#[test]
fn a_window_short_of_any_of_the_three_is_not_the_pointer() {
    for (layer, owner, width, height) in [
        (25, "Window Server", 23.0, 22.0),
        (2_147_483_630, "Other", 23.0, 22.0),
        (2_147_483_630, "WindowServer", 23.0, 22.0),
        (2_147_483_630, "Window Server", 300.0, 22.0),
        (2_147_483_630, "Window Server", 23.0, 200.0),
    ] {
        assert!(
            !is_pointer_picture(layer, owner, width, height),
            "{layer} {owner} {width}×{height}"
        );
    }
}

/// The one table of rows read on this Mac and of guards
/// (`fixtures/pointer-picture/examples.json`, w-12356 ef5b7702): the judgment
/// answers each as the table does — the reflex bench answers the same table
/// by the window server's process.
#[test]
fn every_example_of_the_shared_table_is_answered_as_the_table_says() {
    let table: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fixtures/pointer-picture/examples.json"
    ))
    .expect("the table reads");
    let examples = table["examples"].as_array().expect("examples");
    assert!(examples.len() >= 7, "{}", examples.len());
    for example in examples {
        let answered = is_pointer_picture(
            example["layer"].as_i64().expect("layer"),
            example["owner"].as_str().expect("owner"),
            example["width"].as_f64().expect("width"),
            example["height"].as_f64().expect("height"),
        );
        assert_eq!(
            Some(answered),
            example["pointer"].as_bool(),
            "{}",
            example["what"]
        );
    }
}

#[test]
fn glide_duration_bounds_short_and_long_reaches() {
    assert_eq!(glide_duration_ms((10.0, 20.0), (10.0, 20.0)), 0);
    assert_eq!(glide_duration_ms((10.0, 20.0), (10.49, 20.0)), 0);
    assert_eq!(glide_duration_ms((0.0, 0.0), (0.5, 0.0)), GLIDE_MIN_MS);
    let mid = glide_duration_ms((0.0, 0.0), (600.0, 0.0));
    assert!((GLIDE_MIN_MS..=GLIDE_MAX_MS).contains(&mid));
    assert!(mid > GLIDE_MIN_MS && mid < GLIDE_MAX_MS);
    assert_eq!(
        glide_duration_ms((0.0, 0.0), (GLIDE_REFERENCE_DISTANCE_PT, 0.0)),
        GLIDE_MAX_MS
    );
    assert_eq!(glide_duration_ms((0.0, 0.0), (4000.0, 0.0)), GLIDE_MAX_MS);
}

#[test]
fn hand_points_bows_sideways_lands_on_target_and_follows_minimum_jerk_speed() {
    assert!(hand_points((0.0, 0.0), (100.0, 0.0), 0).is_empty());
    assert_eq!(
        hand_points((0.0, 0.0), (100.0, 50.0), 1),
        vec![(100.0, 50.0)]
    );
    assert_eq!(
        hand_points((10.0, 20.0), (10.5, 20.0), 10),
        vec![(10.5, 20.0)]
    );

    let from = (0.0, 0.0);
    let to = (500.0, 0.0);
    let points = hand_points(from, to, 20);
    assert_eq!(points.len(), 20);
    assert_eq!(*points.last().unwrap(), to);

    // At the midpoint (`step = 10` of `20`, `s = 0.5`), the asymmetric Bezier
    // bows sideways by `min(dist * HAND_ARC_SHARE, HAND_ARC_MAX_PT)` = 40 pt.
    let mid = points[9];
    assert!((mid.0 - 250.0).abs() < 1e-9, "mid.x = {}", mid.0);
    assert!((mid.1 - 40.0).abs() < 1e-9, "mid.y = {}", mid.1);

    let step_distance = |a: (f64, f64), b: (f64, f64)| (b.0 - a.0).hypot(b.1 - a.1);
    let first_step = step_distance(from, points[0]);
    let middle_step = step_distance(points[9], points[10]);
    let last_step = step_distance(points[18], points[19]);
    assert!(
        middle_step > first_step && middle_step > last_step,
        "expected bell-shaped speed: first={first_step}, middle={middle_step}, last={last_step}"
    );
}

#[test]
fn fast_speed_profile_uses_tighter_duration_and_arc_with_minimum_jerk_velocity() {
    assert_eq!(
        glide_duration_ms_with_speed((0.0, 0.0), (0.5, 0.0), true),
        FAST_GLIDE_MIN_MS
    );
    let mid_ms = glide_duration_ms_with_speed((0.0, 0.0), (600.0, 0.0), true);
    assert!((FAST_GLIDE_MIN_MS..=FAST_GLIDE_MAX_MS).contains(&mid_ms));
    assert!(mid_ms > FAST_GLIDE_MIN_MS && mid_ms < FAST_GLIDE_MAX_MS);
    assert_eq!(
        glide_duration_ms_with_speed((0.0, 0.0), (GLIDE_REFERENCE_DISTANCE_PT, 0.0), true),
        FAST_GLIDE_MAX_MS
    );
    assert_eq!(
        glide_duration_ms_with_speed((0.0, 0.0), (4000.0, 0.0), true),
        FAST_GLIDE_MAX_MS
    );

    let from = (0.0, 0.0);
    let to = (500.0, 0.0);
    let fast_points = hand_points_with_speed(from, to, 20, true);
    let human_points = hand_points_with_speed(from, to, 20, false);
    assert_eq!(fast_points.len(), 20);
    assert_eq!(*fast_points.last().unwrap(), to);
    assert!((fast_points[9].0 - 250.0).abs() < 1e-9);
    assert!(
        (fast_points[9].1 - 20.0).abs() < 1e-9,
        "fast mid.y = {}",
        fast_points[9].1
    );
    assert!(fast_points[9].1 < human_points[9].1);

    let step_distance = |a: (f64, f64), b: (f64, f64)| (b.0 - a.0).hypot(b.1 - a.1);
    let first_step = step_distance(from, fast_points[0]);
    let middle_step = step_distance(fast_points[9], fast_points[10]);
    let last_step = step_distance(fast_points[18], fast_points[19]);
    assert!(
        middle_step > first_step && middle_step > last_step,
        "expected bell-shaped speed in fast mode: first={first_step}, middle={middle_step}, last={last_step}"
    );
}
