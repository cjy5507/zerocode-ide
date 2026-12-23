// 창의 소스 전부 — 몇 개 파일로 나뉘어 있든 한 건초더미로.
//
// 300개의 소스텍스트 핀이 읽던 것은 "`ui/shell.js`라는 파일"이 아니라 "이
// 창의 프런트엔드"다. 분리가 그 둘을 갈라놓는 날, `block_after`는 패닉하고
// 부정형 단언은 빈 건초더미 위에서 조용히 참이 된다
// (`main.rs:38131`–`38153` 주석이 세어 둔 그 실패의 JS 쪽 판박이).
//
// 시험 전용이다. `#[cfg(test)]`가 항목마다 붙는 것은 `main.rs`의 배송 절반에
// 그 속성이 서면 `main.rs:38155`의 파수꾼이 깨지기 때문이다 — 그러니 선언은
// 맨몸 `mod ui_source;`이고 시험이라는 사실은 여기서 말한다.
//
// 소스 계약(`tests/source_contracts/support.rs`)도 이 파일을 `include!`로 읽어,
// 단위 시험과 계약이 한 목록을 본다. 그래서 내부 속성(`#![…]`)도 내부 문서
// 주석(`//!`)도 쓰지 않는다 — 포함되는 자리에서는 둘 다 오류다. `include_str!`의
// 경로는 포함하는 쪽이 아니라 이 파일에서 센다.

/// 문서가 실행하는 순서 그대로, 이름과 함께.
///
/// 이 순서는 `ui/index.html`의 `<script defer>` 순서와 같아야 하고
/// (`main.rs:46768`의 게이트 B가 그 둘을 맞춘다), 같아야 하는 이유는
/// `block_after`가 **첫 일치**를 집기 때문이다: 순서가 곧 답이다.
#[cfg(test)]
pub(crate) const I18N_CATALOGS: &str = concat!(
    include_str!("../../../ui/shell-i18n.js"),
    include_str!("../../../ui/shell-i18n-en.js"),
    include_str!("../../../ui/shell-i18n-ja.js"),
    include_str!("../../../ui/shell-i18n-zh.js"),
    include_str!("../../../ui/shell-i18n-es.js")
);

/// One language's flat table in the window's source: the body of its
/// `registerI18nCatalog("<language>", {` call in `ui/shell-i18n-<language>.js`,
/// or `None` when no such call is there. Korean is not one — it stays in
/// `CATALOG` inside `ui/shell-i18n.js`.
///
/// The source contracts' `catalog_block` reads the other four languages
/// through this and Korean on its own.
#[cfg(test)]
pub(crate) fn registered_catalog<'a>(source: &'a str, language: &str) -> Option<&'a str> {
    let opened = format!("registerI18nCatalog(\"{language}\", {{");
    let rest = &source[source.find(&opened)? + opened.len()..];
    let end = rest
        .find("\n  });")
        .unwrap_or_else(|| panic!("the `{language}` catalog is unbounded"));
    Some(&rest[..end])
}

#[cfg(test)]
pub(crate) const WINDOW_PARTS: &[(&str, &str)] = &[
    ("shell-boot.js", include_str!("../../../ui/shell-boot.js")),
    ("shell-i18n.js", I18N_CATALOGS),
    (
        "shell-pane-lifecycle.js",
        include_str!("../../../ui/shell-pane-lifecycle.js"),
    ),
    (
        "shell-term-selection.js",
        include_str!("../../../ui/shell-term-selection.js"),
    ),
    ("shell-term.js", include_str!("../../../ui/shell-term.js")),
    (
        "shell-secret.js",
        include_str!("../../../ui/shell-secret.js"),
    ),
    (
        "shell-status.js",
        include_str!("../../../ui/shell-status.js"),
    ),
    (
        "shell-markdown-media.js",
        include_str!("../../../ui/shell-markdown-media.js"),
    ),
    ("shell-doc.js", include_str!("../../../ui/shell-doc.js")),
    (
        "shell-artifact-tasks.js",
        include_str!("../../../ui/shell-artifact-tasks.js"),
    ),
    (
        "shell-artifact-flow.js",
        include_str!("../../../ui/shell-artifact-flow.js"),
    ),
    (
        "shell-knowledge-3d.js",
        include_str!("../../../ui/shell-knowledge-3d.js"),
    ),
    (
        "shell-knowledge.js",
        include_str!("../../../ui/shell-knowledge.js"),
    ),
    (
        "shell-knowledge-supply.js",
        include_str!("../../../ui/shell-knowledge-supply.js"),
    ),
    (
        "shell-knowledge-universe.js",
        include_str!("../../../ui/shell-knowledge-universe.js"),
    ),
    (
        "shell-knowledge-reading.js",
        include_str!("../../../ui/shell-knowledge-reading.js"),
    ),
    ("shell-scm.js", include_str!("../../../ui/shell-scm.js")),
    (
        "shell-browser.js",
        include_str!("../../../ui/shell-browser.js"),
    ),
    (
        "shell-emulator.js",
        include_str!("../../../ui/shell-emulator.js"),
    ),
    (
        "shell-browser-markup.js",
        include_str!("../../../ui/shell-browser-markup.js"),
    ),
    ("shell-menus.js", include_str!("../../../ui/shell-menus.js")),
    (
        "shell-workspace.js",
        include_str!("../../../ui/shell-workspace.js"),
    ),
    ("shell-input.js", include_str!("../../../ui/shell-input.js")),
    (
        "shell-explorer-search.js",
        include_str!("../../../ui/shell-explorer-search.js"),
    ),
    (
        "shell-explorer-tree.js",
        include_str!("../../../ui/shell-explorer-tree.js"),
    ),
    (
        "shell-path-browser.js",
        include_str!("../../../ui/shell-path-browser.js"),
    ),
    (
        "shell-attach.js",
        include_str!("../../../ui/shell-attach.js"),
    ),
    (
        "shell-composer.js",
        include_str!("../../../ui/shell-composer.js"),
    ),
    (
        "shell-update.js",
        include_str!("../../../ui/shell-update.js"),
    ),
    (
        "shell-computer.js",
        include_str!("../../../ui/shell-computer.js"),
    ),
    (
        "shell-self-act.js",
        include_str!("../../../ui/shell-self-act.js"),
    ),
    (
        "shell-settings.js",
        include_str!("../../../ui/shell-settings.js"),
    ),
    (
        "shell-settings-secrets.js",
        include_str!("../../../ui/shell-settings-secrets.js"),
    ),
    (
        "shell-design.js",
        include_str!("../../../ui/shell-design.js"),
    ),
    (
        "shell-managed-judgment.js",
        include_str!("../../../ui/shell-managed-judgment.js"),
    ),
    (
        "shell-model-source.js",
        include_str!("../../../ui/shell-model-source.js"),
    ),
    (
        "shell-connections.js",
        include_str!("../../../ui/shell-connections.js"),
    ),
    ("shell-jev.js", include_str!("../../../ui/shell-jev.js")),
    ("shell-inbox.js", include_str!("../../../ui/shell-inbox.js")),
    ("shell-flow.js", include_str!("../../../ui/shell-flow.js")),
    (
        "shell-focus-layout.js",
        include_str!("../../../ui/shell-focus-layout.js"),
    ),
    (
        "shell-remote.js",
        include_str!("../../../ui/shell-remote.js"),
    ),
    (
        "shell-remote-link.js",
        include_str!("../../../ui/shell-remote-link.js"),
    ),
    ("shell-sftp.js", include_str!("../../../ui/shell-sftp.js")),
    (
        "shell-answer-media.js",
        include_str!("../../../ui/shell-answer-media.js"),
    ),
    (
        "shell-conversation-view.js",
        include_str!("../../../ui/shell-conversation-view.js"),
    ),
    (
        "shell-code-colours.js",
        include_str!("../../../ui/shell-code-colours.js"),
    ),
    (
        "shell-board-now.js",
        include_str!("../../../ui/shell-board-now.js"),
    ),
    ("shell-board.js", include_str!("../../../ui/shell-board.js")),
    (
        "shell-board-live.js",
        include_str!("../../../ui/shell-board-live.js"),
    ),
    (
        "shell-board-orbit.js",
        include_str!("../../../ui/shell-board-orbit.js"),
    ),
    (
        "shell-board-schedule.js",
        include_str!("../../../ui/shell-board-schedule.js"),
    ),
    (
        "shell-explain.js",
        include_str!("../../../ui/shell-explain.js"),
    ),
    ("shell.js", include_str!("../../../ui/shell.js")),
];

/// 파트를 순서대로 이어 붙인 한 건초더미. 한 번 만들고 계속 빌려준다.
///
/// 이어 붙이는 자리에 아무것도 끼우지 않는다 — 각 파트가 이미 개행으로
/// 끝나므로, 자르기가 순수한 이동인 한 이 문자열은 자르기 전 `ui/shell.js`와
/// **바이트까지 같다.** 줄을 세는 시험 아홉 개가 그 위에 서 있다.
#[cfg(test)]
pub(crate) fn window_source() -> &'static str {
    static JOINED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    JOINED
        .get_or_init(|| WINDOW_PARTS.iter().map(|(_, part)| *part).collect())
        .as_str()
}
