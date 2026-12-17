//! What the door lets through, what it refuses and by which word, and what
//! is left of the words it lets through.

use serde_json::json;

use super::super::{
    BROWSER, JEV_USES, ROUTING, ROUTING_TASK_CHAR_CAP, STALL, STALL_SCREEN_BYTE_CAP,
    STALL_TRANSCRIPT_BYTE_CAP, SUMMON,
};
use super::*;
use crate::jev::questions::{ROUTING_FACT_RETRY, ROUTING_STATE_FACTS, ROUTING_STATE_TASK};
use crate::screen_action::{ActionLook, Errand, Where, ask};

const APP: &str = "/work/app";

fn settings(daily_requests: Option<u64>) -> JevSettings {
    JevSettings {
        decisions: crate::jev::fixtures::asking(),
        enabled: true,
        workspaces: vec![APP.to_string()],
        daily_requests,
        model: crate::jev::DEFAULT_MODEL.to_string(),
    }
}

fn asking<'a>(settings: &'a JevSettings, workspace: Option<&'a str>, sent: u64) -> Asking<'a> {
    Asking {
        key: true,
        settings,
        workspace,
        sent_today: sent,
    }
}

/// A routing request's body as the seat builds it (t-6346): the task's head
/// and the facts code knows, under the catalog's own keys.
fn routing_body(task: &str) -> Value {
    json!({
        "state": {
            ROUTING_STATE_TASK: task,
            ROUTING_STATE_FACTS: { ROUTING_FACT_RETRY: false },
        },
        "model": "jev-latest",
        "questions": {},
    })
}

#[test]
fn the_door_asks_in_order_and_names_each_refusal() {
    let consented = settings(Some(2));
    let off = JevSettings {
        decisions: std::collections::BTreeMap::default(),
        enabled: false,
        ..consented.clone()
    };
    let body = routing_body("rename a variable");
    let refused = |asking: &Asking<'_>| may_send(&ROUTING, asking, body.clone()).err();

    // Every question fails at once: the first one names the refusal.
    let nothing = Asking {
        key: false,
        settings: &off,
        workspace: Some("/elsewhere"),
        sent_today: 9,
    };
    assert_eq!(refused(&nothing), Some(Refused::NoKey));
    assert_eq!(
        refused(&Asking {
            key: true,
            ..nothing
        }),
        Some(Refused::Off)
    );
    assert_eq!(
        refused(&asking(&consented, Some("/elsewhere"), 0)),
        Some(Refused::NotConsented)
    );
    assert_eq!(
        refused(&asking(&consented, None, 0)),
        Some(Refused::NotConsented),
        "a workspace nobody could name consents to nothing"
    );
    assert_eq!(
        refused(&asking(&consented, Some(APP), 2)),
        Some(Refused::Budget)
    );
    assert_eq!(refused(&asking(&consented, Some(APP), 1)), None);

    let tokens: Vec<&str> = Refused::ALL.iter().map(|refused| refused.token()).collect();
    assert_eq!(
        tokens,
        [
            "no_key",
            "off",
            "not_consented",
            "budget",
            "hourly_budget",
            "uncounted",
            "settings_changed",
            "resting"
        ]
    );
    assert_eq!(Refused::Off.token(), JevMode::Off.key());
    for refused in Refused::ALL {
        assert_eq!(Refused::from_token(refused.token()), Some(refused));
    }
    assert_eq!(Refused::from_token("timeout"), None);
}

#[test]
fn a_folder_under_a_consented_root_passes_and_one_beside_it_does_not() {
    let consented = settings(None);
    for inside in [APP, "/work/app/", "/work/app/crates/tools"] {
        assert!(consented.consents(inside), "{inside}");
    }
    for beside in ["/work/apple", "/work", "/other/app", ""] {
        assert!(!consented.consents(beside), "{beside:?}");
    }
    let windows = JevSettings {
        decisions: std::collections::BTreeMap::default(),
        workspaces: vec![r"C:\work\app".to_string()],
        ..consented
    };
    assert!(windows.consents(r"C:\work\app\src"));
    assert!(!windows.consents(r"C:\work\apple"));
}

#[test]
fn an_unregistered_git_pointer_cannot_borrow_another_checkouts_consent() {
    let dir = tempfile::tempdir().expect("machine");
    let parent = dir.path().join("parent");
    let stranger = dir.path().join("stranger");
    std::fs::create_dir_all(parent.join(".git")).expect("parent");
    std::fs::create_dir_all(&stranger).expect("stranger");
    std::fs::write(
        stranger.join(".git"),
        format!("gitdir: {}\n", parent.join(".git").display()),
    )
    .expect("untrusted pointer");
    let consented = JevSettings {
        decisions: std::collections::BTreeMap::default(),
        workspaces: vec![resolved_path(&parent)],
        ..settings(None)
    };
    assert!(!consented.consents(&resolved_path(&stranger)));
}

#[cfg(unix)]
#[test]
fn a_symlink_to_a_registered_git_file_does_not_register_its_own_folder() {
    let dir = tempfile::tempdir().expect("machine");
    let parent = dir.path().join("parent");
    let own = parent.join(".git/worktrees/registered");
    let registered = dir.path().join("registered");
    let stranger = dir.path().join("stranger");
    for path in [&own, &registered, &stranger] {
        std::fs::create_dir_all(path).expect("folder");
    }
    std::fs::write(
        registered.join(".git"),
        format!("gitdir: {}\n", own.display()),
    )
    .expect("pointer");
    std::fs::write(own.join("commondir"), "../..").expect("shared");
    std::fs::write(
        own.join("gitdir"),
        registered.join(".git").to_string_lossy().as_bytes(),
    )
    .expect("backlink");
    std::os::unix::fs::symlink(registered.join(".git"), stranger.join(".git"))
        .expect("borrowed pointer");
    let consented = JevSettings {
        decisions: std::collections::BTreeMap::default(),
        workspaces: vec![resolved_path(&parent)],
        ..settings(None)
    };
    assert!(!consented.consents(&resolved_path(&stranger)));
}

#[cfg(unix)]
#[test]
fn a_symlink_below_a_consented_root_does_not_consent_to_its_outside_target() {
    let dir = tempfile::tempdir().expect("machine");
    let parent = dir.path().join("parent");
    let stranger = dir.path().join("stranger");
    std::fs::create_dir_all(&parent).expect("parent");
    std::fs::create_dir_all(&stranger).expect("stranger");
    std::os::unix::fs::symlink(&stranger, parent.join("link")).expect("link");
    let consented = JevSettings {
        decisions: std::collections::BTreeMap::default(),
        workspaces: vec![resolved_path(&parent)],
        ..settings(None)
    };
    let link = Path::new(&resolved_path(&parent)).join("link");
    assert!(!consented.consents(&link.to_string_lossy()));
}

#[test]
fn a_worktree_of_a_consented_checkout_is_consented_and_a_strangers_is_not() {
    let dir = tempfile::tempdir().expect("a machine to cut checkouts on");
    // 동의한 체크아웃 하나, 동의하지 않은 체크아웃 하나 — 같은 기계, 같은 무늬.
    let mine = dir.path().join("app");
    let theirs = dir.path().join("stranger");
    let cut_from = |checkout: &std::path::Path, name: &str| {
        let git_dir = checkout.join(".git").join("worktrees").join(name);
        std::fs::create_dir_all(&git_dir).expect("the worktree's own git directory");
        let at = dir.path().join("workspaces").join(name);
        std::fs::create_dir_all(&at).expect("the checkout");
        std::fs::write(at.join(".git"), format!("gitdir: {}\n", git_dir.display()))
            .expect("the pointer git writes");
        std::fs::write(git_dir.join("commondir"), "../..\n").expect("the shared pointer");
        std::fs::write(
            git_dir.join("gitdir"),
            at.join(".git").to_string_lossy().as_bytes(),
        )
        .expect("registered backlink");
        at
    };
    std::fs::create_dir_all(mine.join("crates")).expect("a folder inside the checkout");
    let ours = cut_from(&mine, "t-5805");
    let strangers = cut_from(&theirs, "side");

    let settings = JevSettings {
        decisions: crate::jev::fixtures::asking(),
        enabled: true,
        workspaces: vec![resolved_path(&mine)],
        daily_requests: None,
        model: crate::jev::DEFAULT_MODEL.to_string(),
    };
    // 동의한 체크아웃, 그 아래 폴더, 거기서 잘라 낸 워크트리, 그 아래 폴더.
    for inside in [
        mine.clone(),
        mine.join("crates"),
        ours.clone(),
        ours.join("ui"),
    ] {
        assert!(
            settings.consents(&resolved_path(&inside)),
            "{}",
            inside.display()
        );
    }
    // 남의 저장소도, 남의 워크트리도, 둘을 담은 폴더도 아니다.
    for outside in [theirs.clone(), strangers, dir.path().to_path_buf()] {
        assert!(
            !settings.consents(&resolved_path(&outside)),
            "{}",
            outside.display()
        );
    }
    // 그리고 문은 같은 답을 낸다 — 규칙은 한 함수이고, 문은 그것을 부른다.
    let refused = |workspace: &str| {
        may_send(
            &ROUTING,
            &Asking {
                key: true,
                settings: &settings,
                workspace: Some(workspace),
                sent_today: 0,
            },
            json!({}),
        )
        .err()
    };
    assert_eq!(refused(&resolved_path(&ours)), None);
    assert_eq!(
        refused(&resolved_path(&theirs)),
        Some(Refused::NotConsented)
    );
}

#[test]
fn settings_of_the_wrong_shape_never_widen_what_is_sent() {
    let read = |jev: Value| JevSettings::from_root(&json!({ "smart": { "jev": jev } }));

    let absent = JevSettings::from_root(&json!({ "smart": { "decisionShadow": "shadow" } }));
    assert_eq!(
        absent,
        JevSettings {
            decisions: std::collections::BTreeMap::default(),
            enabled: true,
            workspaces: Vec::new(),
            daily_requests: None,
            model: crate::jev::DEFAULT_MODEL.to_string(),
        },
        "unset, Jev is on and nothing is consented or capped"
    );
    assert!(
        !read(json!(true)).enabled,
        "a `jev` that is not an object is off"
    );
    assert!(!read(json!({ "enabled": "yes" })).enabled);
    assert!(!read(json!({ "enabled": false })).enabled);
    assert!(read(json!({ "enabled": true })).enabled);

    assert!(
        read(json!({ "workspaces": "/work/app" }))
            .workspaces
            .is_empty()
    );
    assert_eq!(
        read(json!({ "workspaces": [" /work/app ", "", 3, "/b"] })).workspaces,
        ["/work/app", "/b"]
    );

    assert_eq!(read(json!({ "dailyRequests": null })).daily_requests, None);
    assert_eq!(read(json!({ "dailyRequests": 5 })).daily_requests, Some(5));
    for wrong in [json!("5"), json!(-1), json!(2.5)] {
        assert_eq!(
            read(json!({ "dailyRequests": wrong })).daily_requests,
            Some(0),
            "a budget of the wrong shape sends nothing: {wrong}"
        );
    }
}

/// The every-folder word consents to every folder a program can name, and to
/// nothing a program cannot: a relative path or one that climbs is refused as
/// it always was. It is a word, not a path, so it is never resolved against
/// the asking program's own directory.
#[test]
fn every_folder_consents_to_every_named_workspace_and_is_never_resolved() {
    let everywhere = JevSettings {
        decisions: std::collections::BTreeMap::default(),
        workspaces: vec![EVERY_WORKSPACE.to_string()],
        ..settings(None)
    };
    assert!(everywhere.everywhere());
    assert_eq!(everywhere.folders().count(), 0, "the word is not a folder");
    for named in [APP, "/elsewhere/entirely", "/"].map(crate::test_paths::host_spelled) {
        assert!(everywhere.consents(&named), "{named}");
    }
    for unnamed in ["work/app", "", "/work/../etc"] {
        assert!(!everywhere.consents(unnamed), "{unnamed:?}");
    }
    assert_eq!(
        everywhere.clone().resolved().workspaces,
        [EVERY_WORKSPACE],
        "the word is kept as written"
    );

    let named = settings(None);
    assert!(!named.everywhere());
    assert_eq!(named.folders().collect::<Vec<_>>(), [APP]);
    assert!(!named.consents("/elsewhere/entirely"));
}

/// The settings file of a person who set every seat by hand (2026-09-23: the
/// twenty seat words at `auto` or `on`, four folders consented), with
/// everything a switch must not move beside it. `enabled` is the door's
/// switch as written: `Some(true)` as the brief shaped it, `None` as this
/// machine's own file holds it — never written, with a key of the door's
/// neighbours (`labelDrafts`) under the same object.
fn a_persons_file(enabled: Option<bool>) -> Value {
    let mut smart = serde_json::Map::new();
    for (at, row) in JEV_USES.iter().enumerate() {
        let word = if at % 3 == 0 || !row.modes.contains(&JevMode::Auto) {
            JevMode::On
        } else {
            JevMode::Auto
        };
        smart.insert(row.setting.to_string(), json!(word.key()));
    }
    let mut jev = json!({
        WORKSPACES_SETTING: ["/work/a", "/work/b", "/work/c", "/work/d"],
        DAILY_REQUESTS_SETTING: 500,
        "labelDrafts": true,
    });
    if let Some(enabled) = enabled {
        jev[ENABLED_SETTING] = json!(enabled);
    }
    smart.insert(JEV_SETTINGS_KEY.to_string(), jev);
    smart.insert(crate::jev::MODEL_SETTING.to_string(), json!("jev-1.13.0"));
    smart.insert(crate::jev::CLASSIFIER_SETTING.to_string(), json!("probed"));
    smart.insert("plan".to_string(), json!({ "minEdge": 3 }));
    json!({ "model": "fable", "providers": [], SMART_SETTINGS_KEY: smart })
}

#[test]
fn the_switch_preserves_registrations_and_keeps_all_unregistered_channels_off() {
    for enabled in [Some(true), None] {
        one_press_on_and_one_off(enabled);
    }
}

fn one_press_on_and_one_off(enabled: Option<bool>) {
    let before = crate::jev::fixtures::selected(a_persons_file(enabled));
    let mut root = before.clone();
    for row in &JEV_USES {
        assert_eq!(
            row.mode_in(&root),
            row.mode_of(root[SMART_SETTINGS_KEY].get(row.setting)),
            "{}",
            row.id
        );
    }
    let door = JevSettings::from_root(&root);
    assert!(door.enabled && !door.everywhere(), "{enabled:?}");
    assert!(door.consents("/work/c/src") && !door.consents("/a/folder/nobody/named"));
    let smart = |root: &mut Value| {
        root.get_mut(SMART_SETTINGS_KEY)
            .and_then(Value::as_object_mut)
            .expect("smart")
            .clone()
    };
    let write = |root: &mut Value, smart: serde_json::Map<String, Value>| {
        root[SMART_SETTINGS_KEY] = Value::Object(smart);
    };

    let mut on = smart(&mut root);
    switch_on(&mut on).expect("an object");
    write(&mut root, on);
    for row in &JEV_USES {
        assert_eq!(row.mode_in(&root), row.mode_in(&before), "{}", row.id);
        assert_eq!(
            root[SMART_SETTINGS_KEY].get(row.setting),
            before[SMART_SETTINGS_KEY].get(row.setting)
        );
    }
    assert_eq!(
        root[SMART_SETTINGS_KEY][crate::jev::builtin::SETTING],
        before[SMART_SETTINGS_KEY][crate::jev::builtin::SETTING]
    );
    let door = JevSettings::from_root(&root);
    assert!(door.enabled && !door.everywhere());
    assert_eq!(
        root[SMART_SETTINGS_KEY][JEV_SETTINGS_KEY][WORKSPACES_SETTING],
        before[SMART_SETTINGS_KEY][JEV_SETTINGS_KEY][WORKSPACES_SETTING]
    );
    let mut every = smart(&mut root);
    switch_on_everywhere(&mut every).expect("explicit all-folders action");
    write(&mut root, every);
    let door = JevSettings::from_root(&root);
    assert!(door.enabled && door.everywhere());
    assert!(door.consents(&crate::test_paths::host_spelled("/a/folder/nobody/named")));
    for kept in ["model", "providers"] {
        assert_eq!(root[kept], before[kept], "{kept} moved");
    }
    for kept in [
        crate::jev::MODEL_SETTING,
        crate::jev::CLASSIFIER_SETTING,
        "plan",
    ] {
        assert_eq!(
            root[SMART_SETTINGS_KEY][kept], before[SMART_SETTINGS_KEY][kept],
            "smart.{kept} moved"
        );
    }
    for kept in [DAILY_REQUESTS_SETTING, "labelDrafts"] {
        assert_eq!(
            root[SMART_SETTINGS_KEY][JEV_SETTINGS_KEY][kept],
            before[SMART_SETTINGS_KEY][JEV_SETTINGS_KEY][kept],
            "smart.jev.{kept} moved"
        );
    }
    let again = root.clone();
    let mut twice = smart(&mut root);
    switch_on(&mut twice).expect("an object");
    write(&mut root, twice);
    assert_eq!(root, again, "a second press on changes nothing");

    let mut off = smart(&mut root);
    switch_off(&mut off).expect("an object");
    write(&mut root, off);
    let mut expected = again.clone();
    expected[SMART_SETTINGS_KEY][JEV_SETTINGS_KEY][ENABLED_SETTING] = json!(false);
    assert_eq!(root, expected, "off moves the switch and nothing else");
    let door = JevSettings::from_root(&root);
    for row in &JEV_USES {
        assert_eq!(row.mode_in(&root), row.mode_in(&before), "{}", row.id);
        let asked = Asking {
            key: true,
            settings: &door,
            workspace: Some(APP),
            sent_today: 0,
        };
        assert_eq!(
            may_send(row, &asked, json!({})).err(),
            Some(Refused::Off),
            "{} was let through with Jev off",
            row.id
        );
    }
}

/// A `smart.jev` of another shape is the person's to fix: neither press
/// overwrites it.
#[test]
fn a_press_refuses_a_jev_of_another_shape() {
    let mut smart = serde_json::Map::new();
    smart.insert(JEV_SETTINGS_KEY.to_string(), json!("on please"));
    smart.insert(ROUTING.setting.to_string(), json!("shadow"));
    let before = smart.clone();
    assert_eq!(switch_on(&mut smart), Err(NotAnObject(JEV_SETTINGS_KEY)));
    assert_eq!(switch_off(&mut smart), Err(NotAnObject(JEV_SETTINGS_KEY)));
    assert_eq!(smart, before, "a refused press wrote nothing");
}

#[test]
fn every_line_that_may_carry_a_credential_is_withheld_whole_and_counted() {
    let task = "Rename the session cache\n\
                export OPENAI_API_KEY=sk-proj-abc123\n\
                keep this line\n\
                curl -H 'Authorization: Bearer abc.def' https://api.test";
    let (kept, withheld) = clear_text(task, Cap::Uncut);
    assert_eq!(withheld, 2);
    assert_eq!(
        kept.lines().collect::<Vec<_>>(),
        [
            "Rename the session cache",
            WITHHELD_LINE,
            "keep this line",
            WITHHELD_LINE
        ]
    );
    for secret in ["sk-proj-abc123", "abc.def", "OPENAI_API_KEY"] {
        assert!(!kept.contains(secret), "{secret} left the door: {kept}");
    }
    let (plain, none) = clear_text("nothing to hide\nhere", Cap::Uncut);
    assert_eq!((plain.as_str(), none), ("nothing to hide\nhere", 0));
}

#[test]
fn the_cut_lands_on_the_cap_and_a_withheld_line_past_it_is_not_counted() {
    // The secret line starts past ten characters: none of it is sent.
    let (kept, withheld) = clear_text("0123456789\npassword: hunter2", Cap::Chars(10));
    assert_eq!((kept.as_str(), withheld), ("0123456789", 0));

    // A withheld line that starts exactly where the cut falls is not sent.
    let (kept, withheld) = clear_text("01234\npassword: hunter2", Cap::Chars(6));
    assert_eq!((kept.as_str(), withheld), ("01234\n", 0));
    // One character further, its mark begins to be sent, and it counts.
    let (kept, withheld) = clear_text("01234\npassword: hunter2", Cap::Chars(7));
    assert_eq!((kept.as_str(), withheld), ("01234\n[", 1));

    // Characters are characters, and bytes end on a character's boundary.
    assert_eq!(cut("가나다라", Cap::Chars(2)), "가나");
    let clipped = cut("가나다", Cap::Bytes(4));
    assert_eq!(clipped, format!("가{CUT_MARK}"));
    assert_eq!(
        cut(&clipped, Cap::Bytes(4)),
        clipped,
        "a cut text cuts to itself"
    );
    assert_eq!(
        cut("가나", Cap::Bytes(6)),
        "가나",
        "a text that fits is not marked"
    );

    // Reading stops past the cap and the answer is the same as clearing the
    // whole text and cutting it.
    let long: String = (0..2_000)
        .map(|line| format!("line {line} of the brief\n"))
        .chain(std::iter::once("token=sk-live-000".to_string()))
        .collect();
    let (kept, withheld) = clear_text(&long, Cap::Chars(ROUTING_TASK_CHAR_CAP));
    let (whole, _) = clear_text(&long, Cap::Uncut);
    assert_eq!(kept, cut(&whole, Cap::Chars(ROUTING_TASK_CHAR_CAP)));
    assert_eq!(withheld, 0, "the secret sat past the cap");
    let (kept, withheld) = clear_text(&long, Cap::Bytes(64));
    assert_eq!(kept, cut(&whole, Cap::Bytes(64)));
    assert_eq!(withheld, 0);
}

/// With nothing to withhold, the routing state is the task cut exactly as the
/// chat probe's prompt cuts it — the door changes no byte of an honest task.
#[test]
fn an_honest_task_leaves_the_door_as_the_probe_cuts_it() {
    let task: String = "가".repeat(ROUTING_TASK_CHAR_CAP + 7);
    let cleared = may_send(
        &ROUTING,
        &asking(&settings(None), Some(APP), 0),
        routing_body(&task),
    )
    .expect("consented");
    let body: Value = serde_json::from_slice(cleared.bytes()).expect("json");
    assert_eq!(
        body["state"][ROUTING_STATE_TASK],
        json!(task.chars().take(ROUTING_TASK_CHAR_CAP).collect::<String>())
    );
    assert_eq!(cleared.withheld_lines(), 0);
    assert_eq!(
        body["model"], "jev-latest",
        "the product's own words pass as they were"
    );
}

/// The routing state is an object (t-6346): the door reaches the task by its
/// own pointer, withholds a line that may carry a credential and cuts the
/// rest to the cap, and passes the facts — booleans code wrote — whole. An
/// object at a pointer that names a string is passed over uncut, so a table
/// that still said `/state` would send the whole task.
#[test]
fn the_routing_task_is_cleared_by_its_own_pointer_and_its_facts_pass_whole() {
    let task = format!(
        "fix the login flow\ntoken=sk-live-000\n{}",
        "가".repeat(ROUTING_TASK_CHAR_CAP)
    );
    let mut asked = routing_body(&task);
    asked["state"][ROUTING_STATE_FACTS][ROUTING_FACT_RETRY] = json!(true);
    let cleared =
        may_send(&ROUTING, &asking(&settings(None), Some(APP), 0), asked).expect("consented");
    let body: Value = serde_json::from_slice(cleared.bytes()).expect("json");
    let sent = body["state"][ROUTING_STATE_TASK]
        .as_str()
        .expect("the task");
    assert!(!sent.contains("sk-live"), "{sent}");
    assert_eq!(cleared.withheld_lines(), 1);
    assert_eq!(sent.chars().count(), ROUTING_TASK_CHAR_CAP);
    assert!(sent.starts_with("fix the login flow\n"));
    assert_eq!(
        body["state"][ROUTING_STATE_FACTS],
        json!({ ROUTING_FACT_RETRY: true })
    );
}

/// A stopped walk's question puts page words in its state and in the options'
/// descriptions. Every one the browser row names reaches the door, and no
/// credential in any of them reaches the wire.
#[test]
fn a_stopped_walks_question_leaves_no_credential_from_any_field_the_row_names() {
    let items = [
        json!({ "mark": 1, "role": "button", "label": "Save", "centerX": 10.0, "centerY": 20.0 }),
        json!({ "mark": 2, "role": "textbox", "label": "token=sk-live-123", "centerX": 30.0, "centerY": 20.0 }),
    ];
    let asked = ask(&ActionLook {
        goal: "sign in\npassword: hunter2",
        errand: Errand::Clear {
            stopped: "step_failed",
            step: "type",
            refusal: "Bearer abc.def was refused",
        },
        at: Where::Page {
            host: "app.local",
            path: "/login",
        },
        tried: &[],
        items: &items,
        pressed: &[],
        shows: &[],
    })
    .expect("a screen with controls asks");
    let mut body =
        json!({ "state": asked.state, "model": "jev-latest", "questions": asked.questions });

    for sent in BROWSER.sends {
        let path: Vec<&str> = sent.at.split('/').skip(1).collect();
        let mut reached = 0;
        visit(&mut body, &path, &mut |_| reached += 1);
        assert!(reached > 0, "{} names nothing in a real question", sent.at);
    }

    let cleared =
        may_send(&BROWSER, &asking(&settings(None), Some(APP), 0), body).expect("consented");
    let sent = String::from_utf8(cleared.bytes().to_vec()).expect("utf-8");
    for secret in ["hunter2", "abc.def", "sk-live-123"] {
        assert!(!sent.contains(secret), "{secret} left the door: {sent}");
    }
    // The goal's line, the refusal, and the label twice — as a candidate and
    // as its option's description.
    assert_eq!(cleared.withheld_lines(), 4);
    let body: Value = serde_json::from_slice(cleared.bytes()).expect("json");
    assert!(
        body["questions"]["action"]["criteria"]
            .as_object()
            .is_some_and(|options| options.contains_key("mark:2")),
        "an option's name is the product's word and stays answerable"
    );
}

/// A quiet worker's question puts its screen's lines and its transcript's
/// last records in the state, each a field of its own (t-9469). Every path
/// the stall row names reaches real text, no credential on any line reaches
/// the wire, and what is sent fits the row's caps — the screen's lines and
/// the records' words each counted whole, as the builder kept them.
#[test]
fn a_stalled_panes_question_leaves_no_credential_and_fits_its_caps() {
    let screen =
        "cargo test\nexport OPENAI_API_KEY=sk-proj-123\n✻ Worked for 27m 0s · done 2:11 AM\n❯";
    let transcript = vec![
        r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t","content":"curl -H 'Authorization: Bearer abc.def' https://api.test"}]}}"#
            .to_string(),
    ];
    let asked = crate::stall_cause::ask(&crate::stall_cause::StallLook {
        agent: "claude",
        quiet_ms: 200_000,
        screen,
        transcript: &transcript,
    })
    .expect("a screen and a record ask");
    let mut body =
        json!({ "state": asked.state, "model": "jev-latest", "questions": asked.questions });
    for sent in STALL.sends {
        let path: Vec<&str> = sent.at.split('/').skip(1).collect();
        let mut reached = 0;
        visit(&mut body, &path, &mut |value| {
            assert!(value.is_string(), "{} reaches a text: {value}", sent.at);
            reached += 1;
        });
        assert!(reached > 0, "{} names nothing in a real question", sent.at);
    }

    let cleared =
        may_send(&STALL, &asking(&settings(None), Some(APP), 0), body).expect("consented");
    let sent = String::from_utf8(cleared.bytes().to_vec()).expect("utf-8");
    for secret in ["sk-proj-123", "abc.def"] {
        assert!(!sent.contains(secret), "{secret} left the door: {sent}");
    }
    assert_eq!(
        cleared.withheld_lines(),
        2,
        "the screen's line and the result's"
    );
    let body: Value = serde_json::from_slice(cleared.bytes()).expect("json");
    let lines: Vec<&str> = body["state"]["screen"]
        .as_array()
        .expect("the screen's lines")
        .iter()
        .map(|line| line.as_str().expect("a line"))
        .collect();
    assert_eq!(lines.len(), 4, "one entry a line");
    assert!(lines.join("\n").len() <= STALL_SCREEN_BYTE_CAP);
    let words: Vec<&str> = body["state"]["transcript"]
        .as_array()
        .expect("the records")
        .iter()
        .map(|record| record["words"].as_str().expect("a record's words"))
        .collect();
    assert!(words.join("\n").len() <= STALL_TRANSCRIPT_BYTE_CAP);
    assert!(
        body["questions"]["cause"]["criteria"]
            .as_object()
            .is_some_and(|options| options.contains_key("finished_without_report")),
        "the product's own options pass as they were"
    );
}

/// A summons' question carries the titles of each offered agent's newest
/// tasks — the coordinators' own words, as free as the brief. Every path the
/// summon row names reaches real text, and a credential a coordinator pasted
/// into a title never reaches the wire (t-9469: while the titles rode an
/// option's sentence, which no `sends` named, the door never read them).
#[test]
fn a_summons_question_leaves_no_credential_in_a_task_title() {
    use crate::summon_choice::{AgentRecord, SummonLook, Summonable};
    let seasoned = Summonable {
        id: "claude".to_string(),
        spent_percent: Some(61),
        window: Some("weekly"),
        record: AgentRecord {
            launched: 2,
            recent_briefs: vec![
                "export OPENAI_API_KEY=sk-proj-123".to_string(),
                "measure the frame time".to_string(),
            ],
            ..AgentRecord::default()
        },
    };
    let fresh = Summonable {
        id: "kimi".to_string(),
        spent_percent: None,
        window: None,
        record: AgentRecord::default(),
    };
    let asked = crate::summon_choice::ask(
        &SummonLook {
            brief: "measure the terminal's frame time",
            brief_chars: 33,
            worktree: true,
            replaces_an_attempt: false,
            carries_a_task: true,
            attempts: 0,
            failures: 0,
            pinned_model: None,
        },
        &[seasoned, fresh],
    )
    .expect("two agents are a question");
    let mut body =
        json!({ "state": asked.state, "model": "jev-latest", "questions": asked.questions });
    // The agent question alone carries no title or spec: those ride the same
    // list for the difficulty and pair questions it joins (t-16578).
    for sent in SUMMON
        .sends
        .iter()
        .filter(|sent| !["/state/title", "/state/spec"].contains(&sent.at))
    {
        let path: Vec<&str> = sent.at.split('/').skip(1).collect();
        let mut reached = 0;
        visit(&mut body, &path, &mut |_| reached += 1);
        assert!(reached > 0, "{} names nothing in a real question", sent.at);
    }

    let cleared =
        may_send(&SUMMON, &asking(&settings(None), Some(APP), 0), body).expect("consented");
    let sent = String::from_utf8(cleared.bytes().to_vec()).expect("utf-8");
    assert!(
        !sent.contains("sk-proj-123"),
        "a title's secret left: {sent}"
    );
    assert_eq!(
        cleared.withheld_lines(),
        1,
        "the one title that may carry it"
    );
    assert!(sent.contains("measure the frame time"), "{sent}");
}

/// A list's cap runs before the texts under it are read, so no line past the
/// cap is cleared, counted or sent.
#[test]
fn a_rows_list_caps_come_before_the_texts_under_them() {
    for row in &JEV_USES {
        for (index, list) in row.sends.iter().enumerate() {
            if !matches!(list.cap, Cap::Items(_)) {
                continue;
            }
            let under = format!("{}/", list.at);
            for earlier in &row.sends[..index] {
                assert!(
                    !earlier.at.starts_with(&under),
                    "{}: {} is read before its list is cut",
                    row.id,
                    earlier.at
                );
            }
        }
    }
}

#[test]
fn a_key_check_asks_no_consent_but_keeps_the_switch_and_the_budget() {
    let body =
        json!({ "state": "Rename one local variable.", "model": "jev-latest", "questions": {} });
    let capped = settings(Some(1));
    assert!(may_check_key(&asking(&capped, None, 0), &body).is_ok());
    assert_eq!(
        may_check_key(&asking(&capped, None, 1), &body).err(),
        Some(Refused::Budget)
    );
    let off = JevSettings {
        decisions: std::collections::BTreeMap::default(),
        enabled: false,
        ..capped.clone()
    };
    assert_eq!(
        may_check_key(&asking(&off, None, 0), &body).err(),
        Some(Refused::Off)
    );
    let keyless = Asking {
        key: false,
        ..asking(&capped, None, 0)
    };
    assert_eq!(may_check_key(&keyless, &body).err(), Some(Refused::NoKey));
}

/// Every request the door lets through names the model the person pinned
/// (`smart.jevModel`, t-6187) — whatever the asking program wrote into it,
/// in both programs, because both pass this door — and the vendor's alias
/// when nobody pinned one, so an unpinned request leaves the door exactly
/// as it came. A pin that is not one word is no pin: a slip never sends a
/// model nobody named.
#[test]
fn a_cleared_request_names_the_model_the_person_pinned() {
    let named = |settings: &Value| {
        let mut door = JevSettings::from_root(settings);
        door.decisions = crate::jev::fixtures::asking();
        let cleared = may_send(
            &ROUTING,
            &asking(&door, Some(APP), 0),
            routing_body("rename a variable"),
        )
        .expect("cleared");
        let checked =
            may_check_key(&asking(&door, None, 0), &routing_body("a key check")).expect("checked");
        let model = |bytes: &[u8]| {
            serde_json::from_slice::<Value>(bytes).expect("a body")["model"]
                .as_str()
                .map(str::to_string)
        };
        (model(cleared.bytes()), model(checked.bytes()), cleared)
    };
    let pinned = json!({"smart": {"jevModel": " jev-1.13.0 ", "jev": {"workspaces": [APP]}}});
    let (sent, checked, _) = named(&pinned);
    assert_eq!(sent.as_deref(), Some("jev-1.13.0"));
    assert_eq!(
        checked.as_deref(),
        Some("jev-1.13.0"),
        "a key check asks the pinned model too"
    );

    let unpinned = json!({"smart": {"jev": {"workspaces": [APP]}}});
    let (sent, _, cleared) = named(&unpinned);
    assert_eq!(sent.as_deref(), Some("jev-latest"));
    assert_eq!(
        cleared.bytes(),
        routing_body("rename a variable").to_string().as_bytes(),
        "an unpinned request is the body the program built, to the byte"
    );

    for slip in [
        json!(""),
        json!("   "),
        json!("jev 1.13"),
        json!(113),
        json!(null),
    ] {
        let (sent, _, _) =
            named(&json!({"smart": {"jevModel": slip, "jev": {"workspaces": [APP]}}}));
        assert_eq!(
            sent.as_deref(),
            Some("jev-latest"),
            "{slip} pinned something"
        );
    }
}

#[test]
fn changing_a_decision_server_changes_the_door_and_memo_identity() {
    let mut root = json!({"smart":{
        "jev":{"workspaces":[APP]},
        "judgmentProvider":{"kind":"local","protocol":"system_one",
            "baseUrl":"http://127.0.0.1:1234","model":"acme/decision-model","requiresAuth":false}
    }});
    let mut keys = std::collections::HashSet::new();
    for address in ["http://127.0.0.1:1234", "http://127.0.0.1:4321"] {
        root["smart"]["judgmentProvider"]["baseUrl"] = json!(address);
        let mut settings = JevSettings::from_root(&root);
        settings.decisions = crate::jev::fixtures::asking();
        let provider = judgment_provider::Provider::from_root(&root).expect("provider");
        let cleared = may_send(
            &ROUTING,
            &asking(&settings, Some(APP), 0),
            routing_body("rename a variable"),
        )
        .expect("request");
        let checked = may_check_key(
            &asking(&settings, None, 0),
            &routing_body("check connection"),
        )
        .expect("check");
        for body in [cleared.bytes(), checked.bytes()] {
            let body: Value = serde_json::from_slice(body).expect("JSON");
            assert_eq!(body["model"], provider.identity());
        }
        keys.insert(memo::key_of(&ROUTING, cleared.bytes()));
    }
    assert_eq!(keys.len(), 2);
}

#[test]
fn the_door_counts_only_what_it_lets_through_and_the_last_place_goes_once() {
    let home = tempfile::tempdir().expect("a config home");
    let requests = count::requests_path(home.path(), "2026-09-17");
    let capped = settings(Some(2));
    let body = routing_body("rename a variable");
    let routing = |asking: &Asking<'_>| may_send(&ROUTING, asking, body.clone());

    assert!(pass(routing, true, &capped, Some(APP), &requests).is_ok());
    assert_eq!(
        pass(routing, true, &capped, Some("/elsewhere"), &requests).err(),
        Some(Refused::NotConsented)
    );
    assert_eq!(
        count::sent(&requests),
        1,
        "a refused request is not counted"
    );
    assert!(pass(routing, true, &capped, Some(APP), &requests).is_ok());
    assert_eq!(
        pass(routing, true, &capped, Some(APP), &requests).err(),
        Some(Refused::Budget)
    );
    assert_eq!(count::sent(&requests), 2);

    // Two programs ask at once with one place left: the one counted second is
    // refused after the door let it through.
    let racing = count::requests_path(home.path(), "2026-09-18");
    count::count_one(&racing).expect("an earlier request");
    let raced = pass(
        |asking: &Asking<'_>| {
            let cleared = may_send(&ROUTING, asking, body.clone());
            count::count_one(&racing).expect("the other program's request");
            cleared
        },
        true,
        &capped,
        Some(APP),
        &racing,
    );
    assert_eq!(raced.err(), Some(Refused::Budget));

    // A count that cannot be kept refuses only where a budget needs keeping.
    let blocked = home.path().join("a-file");
    std::fs::write(&blocked, "").expect("a file where the directory should be");
    let unkept = count::requests_path(&blocked, "2026-09-17");
    assert_eq!(
        pass(routing, true, &capped, Some(APP), &unkept).err(),
        Some(Refused::Budget)
    );
    assert!(pass(routing, true, &settings(None), Some(APP), &unkept).is_ok());
}

/// A judgment's second request is the person's money spent twice, so it takes
/// a place in the day exactly as the first did — and a day with no place left
/// refuses it, which is what stops the hedge from sending it.
#[test]
fn a_hedge_takes_the_days_place_before_it_may_leave() {
    let home = tempfile::tempdir().expect("a config home");
    let requests = count::requests_path(home.path(), "2026-09-17");
    let capped = settings(Some(3));
    let body = routing_body("rename a variable");
    let routing = |asking: &Asking<'_>| may_send(&ROUTING, asking, body.clone());

    assert!(pass(routing, true, &capped, Some(APP), &requests).is_ok());
    assert!(
        count_a_hedge(&capped, &requests).is_ok(),
        "the day had room for the second copy"
    );
    assert_eq!(count::sent(&requests), 2, "one judgment, two places");

    // The third place goes to a judgment; there is then nothing left for its
    // hedge, and the refusal is what keeps the second copy off the wire.
    assert!(pass(routing, true, &capped, Some(APP), &requests).is_ok());
    assert_eq!(
        count_a_hedge(&capped, &requests).err(),
        Some(Refused::Budget)
    );
    assert_eq!(
        count::sent(&requests),
        4,
        "a refused place is still spent, never unspent"
    );

    // Uncapped, a hedge is counted and never refused — the same as a first
    // request under no budget.
    let open = count::requests_path(home.path(), "2026-09-19");
    assert!(count_a_hedge(&settings(None), &open).is_ok());
    assert_eq!(count::sent(&open), 1);

    // A count that cannot be kept refuses only where a budget needs keeping.
    let blocked = home.path().join("another-file");
    std::fs::write(&blocked, "").expect("a file where the directory should be");
    let unkept = count::requests_path(&blocked, "2026-09-17");
    assert_eq!(count_a_hedge(&capped, &unkept).err(), Some(Refused::Budget));
    assert!(count_a_hedge(&settings(None), &unkept).is_ok());
}

#[test]
fn a_day_file_counts_one_byte_per_request_and_forgets_earlier_days() {
    let home = tempfile::tempdir().expect("a config home");
    let yesterday = count::requests_path(home.path(), "2026-09-16");
    assert_eq!(count::sent(&yesterday), 0);
    assert_eq!(count::count_one(&yesterday).expect("count"), 1);
    assert_eq!(count::count_one(&yesterday).expect("count"), 2);
    let today = count::requests_path(home.path(), "2026-09-17");
    assert_eq!(count::count_one(&today).expect("count"), 1);
    assert!(
        !yesterday.exists(),
        "the first request of a day clears earlier days"
    );
    assert_eq!(count::sent(&today), 1);

    // The day is the person's: 15:00 UTC is already tomorrow in Seoul.
    const SEOUL_MINUTES: i32 = 9 * 60;
    let afternoon_utc = 15 * 60 * 60 * 1_000;
    assert_eq!(count::day_of(afternoon_utc, 0), "1970-01-01");
    assert_eq!(count::day_of(afternoon_utc, SEOUL_MINUTES), "1970-01-02");
}

/// An hour file counts one decision's requests, or all of theirs together,
/// the way a day file counts the day's; the first request of an hour forgets
/// the hours before it, and nothing else.
#[test]
fn an_hour_file_counts_one_byte_per_request_and_forgets_earlier_hours() {
    const SEOUL_MINUTES: i32 = 9 * 60;
    let home = tempfile::tempdir().expect("a config home");
    let last_of_nine =
        crate::civil::epoch_ms_of_iso("2026-10-17T09:59:59.999+09:00").expect("a stamp");
    let nine = count::hour_of(last_of_nine, SEOUL_MINUTES);
    let ten = count::hour_of(last_of_nine + 1, SEOUL_MINUTES);
    assert_eq!(
        (nine.as_str(), ten.as_str()),
        ("2026-10-17T09", "2026-10-17T10")
    );

    let decision = count::hour_path(home.path(), "d-3f9a1c2e", &nine);
    let every = count::hour_path(home.path(), crate::jev::custom::EVERY_DECISION, &nine);
    assert_eq!(count::count_one_in_the_hour(&decision).expect("count"), 1);
    assert_eq!(count::count_one_in_the_hour(&decision).expect("count"), 2);
    assert_eq!(count::count_one_in_the_hour(&every).expect("count"), 1);
    assert_eq!(count::sent(&decision), 2);
    let today = count::requests_path(home.path(), "2026-10-17");
    count::count_one(&today).expect("count");

    let next = count::hour_path(home.path(), "d-0000000b", &ten);
    assert_eq!(count::count_one_in_the_hour(&next).expect("count"), 1);
    assert!(
        !decision.exists() && !every.exists(),
        "the first request of an hour forgets every earlier hour's count, whatever its key",
    );
    assert_eq!(count::sent(&today), 1, "and never the day's");

    // A request cleared at 09:59 and counted after ten counts in an hour that
    // has ended, and does not wipe the one that has begun.
    assert_eq!(count::count_one_in_the_hour(&decision).expect("count"), 1);
    assert_eq!(count::sent(&next), 1);

    assert_eq!(count::hour_of(0, 0), "1970-01-01T00");
    assert_eq!(count::hour_of(-1, 0), "1969-12-31T23");
    assert_eq!(count::hour_of(0, -90), "1969-12-31T22");
}

/// A person's decision asks within two hours besides the day (t-62170): its
/// own bound, and the bound every decision shares, which the person's
/// settings name and which stands at 60 unset. The 21st request of a
/// decision bound at 20 stops with `hourly_budget`, and so does the 61st of
/// every decision together; a request that its hour, the shared hour or the
/// day refuses is counted in none of the three.
#[test]
fn the_hourly_bound_stops_with_hourly_budget() {
    use crate::jev::custom::{ALL_HOURLY_DEFAULT, EVERY_DECISION, HOURLY_DEFAULT};
    let home = tempfile::tempdir().expect("a config home");
    let today = count::requests_path(home.path(), "2026-10-17");
    let body = routing_body("rename a variable");
    let ask = |asking: &Asking<'_>| may_send(&ROUTING, asking, body.clone());
    let every_most = custom_hourly_requests(&json!({}));
    assert_eq!(every_most, ALL_HOURLY_DEFAULT);
    let asks = |decision: &str, hour: &str, settings: &JevSettings| {
        let mine = count::hour_path(home.path(), decision, hour);
        let every = count::hour_path(home.path(), EVERY_DECISION, hour);
        pass_within_the_hour(
            ask,
            true,
            settings,
            Some(APP),
            &today,
            Hour {
                decision: &mine,
                decision_most: HOURLY_DEFAULT,
                every: &every,
                every_most,
            },
        )
    };
    let counted = |decision: &str, hour: &str| {
        (
            count::sent(&count::hour_path(home.path(), decision, hour)),
            count::sent(&count::hour_path(home.path(), EVERY_DECISION, hour)),
            count::sent(&today),
        )
    };
    let (nine, ten) = ("2026-10-17T09", "2026-10-17T10");
    let open = settings(None);

    for _ in 0..HOURLY_DEFAULT {
        assert!(asks("d-0000000a", nine, &open).is_ok());
    }
    assert_eq!(
        asks("d-0000000a", nine, &open).err(),
        Some(Refused::HourlyBudget),
        "a decision's 21st request in an hour"
    );
    assert_eq!(
        counted("d-0000000a", nine),
        (20, 20, 20),
        "is counted nowhere"
    );

    for decision in ["d-0000000b", "d-0000000c"] {
        for _ in 0..HOURLY_DEFAULT {
            assert!(asks(decision, nine, &open).is_ok());
        }
    }
    assert_eq!(
        asks("d-0000000d", nine, &open).err(),
        Some(Refused::HourlyBudget),
        "the 61st request of every decision together"
    );
    assert_eq!(counted("d-0000000d", nine), (0, 60, 60));

    assert_eq!(
        asks("d-0000000a", ten, &settings(Some(60))).err(),
        Some(Refused::Budget),
        "a day with no place left"
    );
    assert_eq!(
        counted("d-0000000a", ten),
        (0, 0, 60),
        "refuses before either hour is counted"
    );
    assert!(
        asks("d-0000000a", ten, &open).is_ok(),
        "a new hour has room again"
    );
    assert_eq!(counted("d-0000000a", ten), (1, 1, 61));

    let blocked = home.path().join("a-file");
    std::fs::write(&blocked, "").expect("a file where the directory should be");
    let unkept = count::hour_path(&blocked, "d-0000000a", ten);
    let unkept_hour = Hour {
        decision: &unkept,
        decision_most: HOURLY_DEFAULT,
        every: &unkept,
        every_most,
    };
    assert_eq!(
        pass_within_the_hour(ask, true, &open, Some(APP), &today, unkept_hour).err(),
        Some(Refused::Uncounted),
        "an hour the door cannot count is one it may not send past, and not a full one"
    );
    assert_eq!(count::sent(&today), 61);

    let bound = |most: Value| {
        custom_hourly_requests(&json!({
            SMART_SETTINGS_KEY: { JEV_SETTINGS_KEY: { CUSTOM_HOURLY_REQUESTS_SETTING: most } }
        }))
    };
    assert_eq!(bound(json!(2)), 2);
    assert_eq!(bound(Value::Null), ALL_HOURLY_DEFAULT);
    assert_eq!(
        bound(json!("sixty")),
        0,
        "a bound of the wrong shape sends nothing"
    );
    assert_eq!(bound(json!(-1)), 0);
}

#[test]
fn a_shared_hour_write_failure_returns_the_decisions_place() {
    use crate::jev::custom::{ALL_HOURLY_DEFAULT, EVERY_DECISION, HOURLY_DEFAULT};

    let home = tempfile::tempdir().unwrap();
    let hour = "2026-10-17T10";
    let decision = count::hour_path(home.path(), "d-0000000a", hour);
    let blocked = home.path().join("blocked");
    std::fs::write(&blocked, b"a file").unwrap();
    let every = count::hour_path(&blocked, EVERY_DECISION, hour);
    let today = count::requests_path(home.path(), "2026-10-17");
    count::count_one_in_the_hour(&decision).unwrap();
    count::count_one(&today).unwrap();

    let result = pass_within_the_hour(
        |asking| may_send(&ROUTING, asking, routing_body("rename a variable")),
        true,
        &settings(None),
        Some(APP),
        &today,
        Hour {
            decision: &decision,
            decision_most: HOURLY_DEFAULT,
            every: &every,
            every_most: ALL_HOURLY_DEFAULT,
        },
    );

    assert_eq!(result.err(), Some(Refused::Uncounted));
    assert_eq!(
        (
            count::sent(&decision),
            count::sent(&every),
            count::sent(&today)
        ),
        (1, 0, 1),
        "a shared hour that cannot be written spends no hourly or daily place",
    );

    let every = count::hour_path(home.path(), EVERY_DECISION, hour);
    count::count_one_in_the_hour(&every).unwrap();
    let writable = std::fs::metadata(&every).unwrap().permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    std::fs::set_permissions(&every, readonly).unwrap();
    let result = pass_within_the_hour(
        |asking| may_send(&ROUTING, asking, routing_body("rename a variable")),
        true,
        &settings(None),
        Some(APP),
        &today,
        Hour {
            decision: &decision,
            decision_most: HOURLY_DEFAULT,
            every: &every,
            every_most: ALL_HOURLY_DEFAULT,
        },
    );
    std::fs::set_permissions(&every, writable).unwrap();
    assert_eq!(result.err(), Some(Refused::Uncounted));
    assert_eq!(
        (
            count::sent(&decision),
            count::sent(&every),
            count::sent(&today)
        ),
        (1, 1, 1),
        "an append failure after the decision was counted returns its place",
    );
}

/// A lock held a moment longer than one holder takes is waited out
/// (t-107869): three decisions asked together on a machine at a load of 33
/// found the lock busy past the door's old 25 ms wait, and the one that lost
/// was refused as though its hour were full. Held for 80 ms here — past the
/// old wait, well inside the new — the request is sent and counted once in
/// each hour and the day.
#[test]
fn a_lock_held_for_a_moment_is_waited_out_and_the_request_counted() {
    use std::thread;
    use std::time::Duration;

    use crate::jev::custom::{ALL_HOURLY_DEFAULT, EVERY_DECISION, HOURLY_DEFAULT};

    let home = tempfile::tempdir().unwrap();
    let hour = "2026-10-17T10";
    let decision = count::hour_path(home.path(), "d-0000000a", hour);
    let every = count::hour_path(home.path(), EVERY_DECISION, hour);
    let today = count::requests_path(home.path(), "2026-10-17");
    std::fs::create_dir_all(every.parent().unwrap()).unwrap();
    let lock = std::fs::File::create(every.with_file_name(count::HOURS_LOCK_FILE)).unwrap();
    lock.lock().unwrap();
    let holder = thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        drop(lock);
    });
    let result = pass_within_the_hour(
        |asking| may_send(&ROUTING, asking, routing_body("rename a variable")),
        true,
        &settings(None),
        Some(APP),
        &today,
        Hour {
            decision: &decision,
            decision_most: HOURLY_DEFAULT,
            every: &every,
            every_most: ALL_HOURLY_DEFAULT,
        },
    );
    holder.join().unwrap();
    assert!(
        result.is_ok(),
        "a lock held for 80 ms refused a request its hours had room for: {:?}",
        result.err()
    );
    assert_eq!(
        (
            count::sent(&decision),
            count::sent(&every),
            count::sent(&today)
        ),
        (1, 1, 1),
    );
}

#[test]
fn a_day_write_failure_returns_both_hourly_places() {
    use crate::jev::custom::{ALL_HOURLY_DEFAULT, EVERY_DECISION, HOURLY_DEFAULT};

    let home = tempfile::tempdir().unwrap();
    let hour = "2026-10-17T10";
    let decision = count::hour_path(home.path(), "d-0000000a", hour);
    let every = count::hour_path(home.path(), EVERY_DECISION, hour);
    count::count_one_in_the_hour(&decision).unwrap();
    count::count_one_in_the_hour(&every).unwrap();
    let blocked = home.path().join("blocked");
    std::fs::write(&blocked, b"a file").unwrap();
    let today = count::requests_path(&blocked, "2026-10-17");

    let result = pass_within_the_hour(
        |asking| may_send(&ROUTING, asking, routing_body("rename a variable")),
        true,
        &settings(Some(HOURLY_DEFAULT)),
        Some(APP),
        &today,
        Hour {
            decision: &decision,
            decision_most: HOURLY_DEFAULT,
            every: &every,
            every_most: ALL_HOURLY_DEFAULT,
        },
    );

    assert_eq!(result.err(), Some(Refused::Budget));
    assert_eq!(
        (
            count::sent(&decision),
            count::sent(&every),
            count::sent(&today)
        ),
        (1, 1, 0),
        "a day that cannot be written spends no place in either hour",
    );
}

#[test]
fn the_shared_hour_is_locked_and_the_loser_spends_no_hourly_place() {
    use std::sync::Barrier;
    use std::thread;

    use crate::jev::custom::{ALL_HOURLY_DEFAULT, EVERY_DECISION, HOURLY_DEFAULT};

    let home = tempfile::tempdir().unwrap();
    let hour = "2026-10-17T10";
    let first = count::hour_path(home.path(), "d-0000000a", hour);
    let second = count::hour_path(home.path(), "d-0000000b", hour);
    let every = count::hour_path(home.path(), EVERY_DECISION, hour);
    let today = count::requests_path(home.path(), "2026-10-17");
    for _ in 1..ALL_HOURLY_DEFAULT {
        count::count_one_in_the_hour(&every).unwrap();
    }
    let open = settings(None);
    let together = || {
        let ready = Barrier::new(3);
        let request = |decision: &std::path::Path| {
            pass_within_the_hour(
                |asking| {
                    ready.wait();
                    may_send(&ROUTING, asking, routing_body("rename a variable"))
                },
                true,
                &open,
                Some(APP),
                &today,
                Hour {
                    decision,
                    decision_most: HOURLY_DEFAULT,
                    every: &every,
                    every_most: ALL_HOURLY_DEFAULT,
                },
            )
            .err()
        };
        thread::scope(|scope| {
            let first_request = scope.spawn(|| request(&first));
            let second_request = scope.spawn(|| request(&second));
            ready.wait();
            [
                first_request.join().unwrap(),
                second_request.join().unwrap(),
            ]
        })
    };

    let lock = std::fs::File::create(every.with_file_name(count::HOURS_LOCK_FILE)).unwrap();
    lock.lock().unwrap();
    assert_eq!(
        together(),
        [Some(Refused::Uncounted); 2],
        "a lock held past the door's wait refuses both requests, uncounted and not full, \
         before they spend anything",
    );
    assert_eq!(
        (
            count::sent(&first),
            count::sent(&second),
            count::sent(&every),
            count::sent(&today)
        ),
        (0, 0, ALL_HOURLY_DEFAULT - 1, 0),
    );
    drop(lock);

    let refused = together();
    assert_eq!(refused.iter().filter(|result| result.is_none()).count(), 1);
    assert!(refused.contains(&Some(Refused::HourlyBudget)));
    assert_eq!(
        (
            count::sent(&first),
            count::sent(&second),
            count::sent(&every),
            count::sent(&today)
        ),
        (
            u64::from(refused[0].is_none()),
            u64::from(refused[1].is_none()),
            ALL_HOURLY_DEFAULT,
            1
        ),
        "only the winner takes an hourly place, and the day counts that request once",
    );
}

#[test]
fn losing_the_days_last_place_returns_the_hours_but_keeps_the_daily_rule() {
    use crate::jev::custom::{ALL_HOURLY_DEFAULT, EVERY_DECISION, HOURLY_DEFAULT};

    let home = tempfile::tempdir().unwrap();
    let hour = "2026-10-17T10";
    let decision = count::hour_path(home.path(), "d-0000000a", hour);
    let every = count::hour_path(home.path(), EVERY_DECISION, hour);
    let today = count::requests_path(home.path(), "2026-10-17");
    let result = pass_within_the_hour(
        |asking| {
            count::count_one(&today).unwrap();
            may_send(&ROUTING, asking, routing_body("rename a variable"))
        },
        true,
        &settings(Some(1)),
        Some(APP),
        &today,
        Hour {
            decision: &decision,
            decision_most: HOURLY_DEFAULT,
            every: &every,
            every_most: ALL_HOURLY_DEFAULT,
        },
    );
    assert_eq!(result.err(), Some(Refused::Budget));
    assert_eq!(
        (
            count::sent(&decision),
            count::sent(&every),
            count::sent(&today)
        ),
        (0, 0, 2),
        "a daily request counted after the first check keeps its daily place only",
    );
}

#[test]
fn a_row_without_the_doors_count_predates_the_door() {
    assert!(predates_the_door(
        r#"{"at":1,"task":"0000000000000001","outcome":"answered"}"#
    ));
    assert!(!predates_the_door(
        r#"{"at":2,"outcome":"not_consented","requests":0,"redactedLines":0}"#
    ));
    assert!(!predates_the_door("{\"at\": "), "a torn line says nothing");
    assert!(!predates_the_door("[1, 2]"));
}

/// The memo sits between the door's four questions and its count: a hit
/// under a seat that may apply it is a request that passed and did not
/// leave — no place taken — while under a seat that only compares the same
/// hit is counted like any request, because the request still goes. Every
/// refusal is asked before the memo is.
#[test]
fn a_memo_hit_passes_the_door_and_takes_no_place_only_when_it_may_answer() {
    let home = tempfile::tempdir().expect("a config home");
    let requests = count::requests_path(home.path(), "2026-09-22");
    let memo_file = home.path().join(count::REQUESTS_DIR).join(memo::MEMO_FILE);
    let capped = settings(Some(3));
    let body = routing_body("rename a variable");
    let routing = |asking: &Asking<'_>| may_send(&ROUTING, asking, body.clone());
    let memo = |applying: bool| Memo {
        path: &memo_file,
        seat: &ROUTING,
        applying,
    };

    // A miss under an applying seat: looked up, nothing held, counted.
    let passed = pass_remembering(
        routing,
        true,
        &capped,
        Some(APP),
        &requests,
        Some(memo(true)),
    )
    .expect("the door lets it through");
    let memoed = passed.memo.clone().expect("a memo was asked");
    assert_eq!(memoed.recalled, None);
    assert!(!memoed.answered);
    assert_eq!(count::sent(&requests), 1, "a miss leaves, and is counted");
    assert_eq!(memoed.key, memo::key_of(&ROUTING, passed.cleared.bytes()));

    // The wire's answer, remembered under the cleared bytes' key.
    memo::remember(&memo_file, &ROUTING, &memoed.key, "{\"answers\":{}}", 1).expect("kept");

    // A hit under a seat that only compares: the request still goes, so it
    // still takes its place.
    let passed = pass_remembering(
        routing,
        true,
        &capped,
        Some(APP),
        &requests,
        Some(memo(false)),
    )
    .expect("the door lets it through");
    let memoed = passed.memo.expect("a memo was asked");
    assert!(memoed.recalled.is_some());
    assert!(!memoed.answered);
    assert_eq!(count::sent(&requests), 2);

    // A hit under an applying seat: passed, not counted.
    let passed = pass_remembering(
        routing,
        true,
        &capped,
        Some(APP),
        &requests,
        Some(memo(true)),
    )
    .expect("the door lets it through");
    let memoed = passed.memo.expect("a memo was asked");
    assert!(memoed.answered);
    assert_eq!(
        memoed.recalled.map(|r| r.answer),
        Some("{\"answers\":{}}".to_string())
    );
    assert_eq!(
        count::sent(&requests),
        2,
        "a hit that answers takes no place"
    );

    // The four questions come first: a workspace nobody consented to is
    // refused with the memo full, and so is a day with no place left.
    assert_eq!(
        pass_remembering(
            routing,
            true,
            &capped,
            Some("/elsewhere"),
            &requests,
            Some(memo(true))
        )
        .err(),
        Some(Refused::NotConsented)
    );
    assert_eq!(
        pass_remembering(
            routing,
            false,
            &capped,
            Some(APP),
            &requests,
            Some(memo(true))
        )
        .err(),
        Some(Refused::NoKey)
    );
    count::count_one(&requests).expect("the day's last place");
    assert_eq!(
        pass_remembering(
            routing,
            true,
            &capped,
            Some(APP),
            &requests,
            Some(memo(true))
        )
        .err(),
        Some(Refused::Budget),
        "the budget is asked before the memo"
    );

    // No memo asked: `pass` as it always was.
    let open = settings(None);
    assert_eq!(
        pass_remembering(routing, true, &open, Some(APP), &requests, None)
            .expect("through")
            .memo,
        None
    );
}

/// The door asks the memo after its own four questions and before it counts
/// — held as a statement order in the door's source. The pane guards' memo
/// still passes this road; the order was held under the judgment cache seat's
/// test until that seat left the table (t-146298).
#[test]
fn the_memo_road_asks_the_four_questions_then_the_memo_then_counts() {
    let door = include_str!("../door.rs");
    let passing = &door[door
        .find("pub fn pass_remembering(")
        .expect("the memo road")..];
    let asked = passing
        .find("let cleared = ask(&asking)?;")
        .expect("the four questions");
    let looked = passing
        .find("memo::recall(memo.path, &key)")
        .expect("the lookup");
    let counted = passing
        .find("take_a_place(settings, requests)")
        .expect("the count");
    assert!(asked < looked && looked < counted, "{passing}");
}

/// A refusal the door gives again until something outside the asker changes
/// says how long at the longest (t-106308): a full day until the day ends,
/// a full hour, a missing key, a folder not consented and the switch off
/// until the hour ends; a moment's race, a count the door could not keep
/// (t-107869) or a server's wait not at all.
#[test]
fn a_repeating_refusal_says_the_span_it_repeats_for() {
    let spans: Vec<(Refused, Option<Span>)> = Refused::ALL
        .into_iter()
        .map(|refused| (refused, refused.repeats()))
        .collect();
    assert_eq!(
        spans,
        [
            (Refused::NoKey, Some(Span::Hour)),
            (Refused::Off, Some(Span::Hour)),
            (Refused::NotConsented, Some(Span::Hour)),
            (Refused::Budget, Some(Span::Day)),
            (Refused::HourlyBudget, Some(Span::Hour)),
            (Refused::Uncounted, None),
            (Refused::SettingsChanged, None),
            (Refused::Resting, None),
        ]
    );
}

/// Consent is the one refusal a folder owns: another folder's words may pass
/// in the same span. Every other refusal holds for the machine.
#[test]
fn only_a_folder_not_consented_is_the_folders_own_refusal() {
    let owned: Vec<Refused> = Refused::ALL
        .into_iter()
        .filter(|refused| refused.of_the_folder())
        .collect();
    assert_eq!(owned, [Refused::NotConsented]);
}

/// An hour is full once either count reaches its bound — the one comparison
/// the door refuses on — and an hour whose count does not read is not full:
/// its refusal was a moment's, not the hour's.
#[test]
fn an_hour_is_full_at_either_bound_and_unread_is_not_full() {
    let home = tempfile::tempdir().expect("a home");
    let (mine, every) = (
        crate::jev::count::hour_path(home.path(), "d-0000000a", "2026-11-13T10"),
        crate::jev::count::hour_path(home.path(), "every", "2026-11-13T10"),
    );
    let hour = |decision_most, every_most| Hour {
        decision: &mine,
        decision_most,
        every: &every,
        every_most,
    };
    assert!(!hour(1, 1).is_full(), "nothing counted yet");
    crate::jev::count::count_one_in_the_hour(&mine).expect("counted");
    assert!(hour(1, 5).is_full(), "the decision's own bound");
    assert!(!hour(2, 5).is_full());
    crate::jev::count::count_one_in_the_hour(&every).expect("counted");
    assert!(hour(2, 1).is_full(), "the bound every decision shares");
    // A name no file system takes. A path under a file was the unread count
    // here once, but Windows reads that as a folder not there yet (NotFound),
    // which counts as an empty hour, not an unread one.
    let unread = home.path().join("hour\0count");
    assert!(
        crate::jev::count::sent_in_the_hour(&unread).is_err(),
        "the count must not read"
    );
    assert!(
        !Hour {
            decision: &unread,
            decision_most: 0,
            every: &unread,
            every_most: 0,
        }
        .is_full()
    );
}

/// A request carrying a screenshot, its base64 larger than a kept case may
/// be (`learning::MAX_CASE_BYTES`), beside a document named by address.
fn with_media(base64: &str) -> Value {
    json!({
        "state": {"question": "Is the checkout button visible?", "context": "after the edit"},
        "attachments": [
            {"type": "image", "mime_type": "image/png", "data": base64, "resolution": "low"},
            {"type": "document", "mime_type": "application/pdf", "uri": "https://files.example.test/spec.pdf"}
        ],
        "questions": {"q": {"type": "noul", "instructions": "Is it visible?"}}
    })
}

/// An attachment's bytes leave on the wire and are never kept for review
/// (t-193369): the kept case says what each one was — kind, MIME type,
/// resolution and decoded length, or its address — and a screenshot too big
/// to keep whole no longer drops the review it belongs to.
#[test]
fn a_review_keeps_what_an_attachment_was_and_never_its_bytes() {
    use crate::jev::AGENT_TOOL;
    use crate::jev::learning::{Case, store};

    let screenshot = "A".repeat(200 * 1024);
    let mut jev =
        JevSettings::from_root(&json!({"smart":{"jev":{"enabled":true,"workspaces":["*"]}}}));
    jev.decisions = crate::jev::fixtures::asking();
    let cleared = may_send(
        &AGENT_TOOL,
        &asking(&jev, Some(APP), 0),
        with_media(&screenshot),
    )
    .expect("cleared");
    let sent: Value = serde_json::from_slice(cleared.bytes()).expect("the wire's body");
    assert_eq!(
        sent["attachments"][0]["data"],
        screenshot.as_str(),
        "the wire carries the bytes"
    );

    let summary = json!([
        {"type": "image", "mime_type": "image/png", "resolution": "low", "byte_len": 153_600},
        {"type": "document", "mime_type": "application/pdf", "uri": "https://files.example.test/spec.pdf"}
    ]);
    let answer = json!({"model": "jev-test", "answers": {"q": {"type": "noul", "noul": 0.5}}});
    let case = Case::from_cleared(&AGENT_TOOL, &cleared, &answer, 10).expect("a case that fits");
    assert_eq!(case.request["attachments"], summary);
    assert_eq!(case.request["state"], sent["state"]);
    assert!(
        !case.request.to_string().contains("AAAA"),
        "{}",
        case.request
    );

    let home = tempfile::tempdir().expect("a home");
    std::fs::write(
        home.path().join("settings.json"),
        crate::jev::fixtures::selected(json!({"smart":{"agentTool":"on","jev":{"enabled":true,"labelDrafts":true,"workspaces":["*"]}}}))
            .to_string(),
    )
    .expect("settings");
    let pending = cleared
        .with_review(home.path(), &AGENT_TOOL, APP)
        .prepare_review()
        .expect("a screenshot does not drop the review");
    assert_eq!(
        pending.finish(&answer, 10).expect("kept"),
        Some(store::Recorded::Saved)
    );
    let cases = store::Store::at(home.path())
        .snapshot()
        .expect("the store")
        .cases;
    assert_eq!(cases.len(), 1);
    assert_eq!(cases[0].request["attachments"], summary);
    let stored = std::fs::read_dir(home.path().join("jev/review"))
        .expect("the store's folder")
        .flatten()
        .map(|entry| std::fs::read_to_string(entry.path()).unwrap_or_default())
        .collect::<String>();
    assert!(!stored.contains("AAAA"), "a kept file holds the base64");
}

/// A body with no attachments is kept for review exactly as it was sent.
#[test]
fn a_review_of_words_alone_is_the_sent_body_to_the_byte() {
    let jev = settings(None);
    let cleared = may_send(
        &crate::jev::AGENT_TOOL,
        &asking(&jev, Some(APP), 0),
        json!({
            "state": {"question": "Is it ready?"},
            "questions": {"q": {"type": "noul"}}
        }),
    )
    .expect("cleared");
    assert!(matches!(
        cleared.review_bytes(),
        std::borrow::Cow::Borrowed(_)
    ));
    assert_eq!(cleared.review_bytes().as_ref(), cleared.bytes());
}

#[test]
fn even_direct_asks_need_a_personal_registration() {
    let root = json!({"smart":{"jev":{"enabled":true,"workspaces":["*"]}}});
    let settings = JevSettings::from_root(&root);
    for row in JEV_USES
        .iter()
        .filter(|row| row.id != crate::jev::CUSTOM_DECISIONS.id)
    {
        assert_eq!(
            may_send(row, &asking(&settings, Some(APP), 0), json!({})).err(),
            Some(Refused::Off),
            "{}",
            row.id
        );
    }
}
