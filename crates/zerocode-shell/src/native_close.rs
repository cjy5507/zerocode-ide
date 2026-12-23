//! A close question that does not depend on a working webview.

// The web catalogs may not have loaded. Use the same close and cancel
// labels, without offering a wait the person might not be able to undo.
pub(crate) fn labels(locale: &str) -> (&'static str, &'static str, &'static str) {
    match locale {
        "en" => ("Closing now cuts work in progress", "Cancel", "Quit now"),
        "ja" => (
            "今閉じると進行中の作業が中断されます",
            "キャンセル",
            "今すぐ終了",
        ),
        "zh" => ("现在关闭会中断正在进行的工作", "取消", "立即退出"),
        "es" => (
            "Cerrar ahora corta el trabajo en curso",
            "Cancelar",
            "Salir ahora",
        ),
        _ => ("지금 닫으면 도는 일이 끊깁니다", "취소", "지금 종료"),
    }
}

/// Said once, when closing a Mac's main window has hidden it.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn hidden_notice(locale: &str) -> &'static str {
    match locale {
        "en" => "ZeroCode keeps running with its window closed. Press ⌘Q to quit.",
        "ja" => "ウィンドウを閉じても ZeroCode は動き続けます。終了するには ⌘Q を押してください。",
        "zh" => "关闭窗口后 ZeroCode 仍在运行。要退出，请按 ⌘Q。",
        "es" => "ZeroCode sigue en marcha con la ventana cerrada. Pulsa ⌘Q para salir.",
        _ => "창을 닫아도 ZeroCode는 계속 실행됩니다. 끝내려면 ⌘Q를 누르세요.",
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn confirm(app: &tauri::AppHandle, locale: &str) -> bool {
    use tauri::Manager;
    app.get_window(crate::MAIN_WINDOW_LABEL)
        .is_some_and(|window| ask(&window, locale))
}

#[cfg(windows)]
fn ask(window: &tauri::Window, locale: &str) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{IDOK, MB_DEFBUTTON2, MB_OKCANCEL, MessageBoxW};
    use windows::core::{HSTRING, w};

    let Ok(parent) = window.hwnd() else {
        return false;
    };
    if parent.is_invalid() {
        return false;
    }
    let (title, _, quit) = labels(locale);
    let question = match locale {
        "es" => format!("¿{quit}?"),
        "ja" => format!("{quit}しますか？"),
        "zh" => format!("{quit}吗？"),
        "en" => format!("{quit}?"),
        _ => format!("{quit}하시겠습니까?"),
    };
    let message = HSTRING::from(format!("{title}\n\n{question}"));
    // SAFETY: the main thread owns this HWND and the strings outlive the modal call.
    let response = unsafe {
        MessageBoxW(
            Some(parent),
            &message,
            w!("ZeroCode"),
            MB_OKCANCEL | MB_DEFBUTTON2,
        )
    };
    response == IDOK
}

#[cfg(target_os = "linux")]
fn ask(window: &tauri::Window, locale: &str) -> bool {
    use gtk::prelude::*;
    use gtk::{ButtonsType, DialogFlags, MessageDialog, MessageType, ResponseType};

    if !gtk::is_initialized_main_thread() {
        return false;
    }
    let Ok(parent) = window.gtk_window() else {
        return false;
    };
    let (title, cancel, quit) = labels(locale);
    let dialog = MessageDialog::new(
        Some(&parent),
        DialogFlags::MODAL,
        MessageType::Warning,
        ButtonsType::None,
        title,
    );
    let stay = dialog.add_button(cancel, ResponseType::Cancel);
    dialog.add_button(quit, ResponseType::Accept);
    dialog.set_default_response(ResponseType::Cancel);
    stay.grab_focus();
    let response = dialog.run();
    // SAFETY: run has returned and neither the dialog nor its children are used again.
    unsafe { dialog.destroy() };
    response == ResponseType::Accept
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
pub(crate) fn confirm(_: &tauri::AppHandle, _: &str) -> bool {
    false
}

#[cfg(test)]
#[test]
fn native_close_labels_match_the_web_confirmation() {
    use crate::tests::block_after;
    use crate::ui_source::{I18N_CATALOGS, registered_catalog, window_source};

    // Korean uses the close branch's fallbacks and the shared dialog's cancel button.
    let words = block_after(window_source(), "function leavingWords(");
    let close = block_after(words, r#"if (census.road === "close")"#);
    let (title, cancel, quit) = labels("ko");
    assert!(close.contains(&format!(r#"title: t("exit.closeTitle", "{title}")"#)));
    assert!(close.contains(&format!(r#"deny: t("exit.nowClose", "{quit}")"#)));
    let markup = include_str!("../../../ui/index.html");
    assert!(markup.contains(&format!(
        r#"id="ask-cancel" data-i18n="app.cancel">{cancel}</button>"#
    )));

    for locale in ["en", "ja", "zh", "es"] {
        let catalog = registered_catalog(I18N_CATALOGS, locale).expect("close dialog catalog");
        let (title, cancel, quit) = labels(locale);
        for (key, label) in [
            ("exit.closeTitle", title),
            ("app.cancel", cancel),
            ("exit.nowClose", quit),
        ] {
            let prefix = format!(r#""{key}": "#);
            let web = catalog
                .lines()
                .rev()
                .find_map(|line| line.trim().strip_prefix(&prefix))
                .and_then(|value| serde_json::from_str::<String>(value.trim_end_matches(',')).ok());
            assert_eq!(web.as_deref(), Some(label), "{locale} {key}");
        }
    }
}

#[cfg(test)]
#[test]
fn every_hidden_window_notice_names_the_app_and_the_quit_chord() {
    let korean = hidden_notice("ko");
    for locale in ["en", "ja", "zh", "es"] {
        assert_ne!(
            hidden_notice(locale),
            korean,
            "{locale} fell back to Korean"
        );
    }
    for locale in ["ko", "en", "ja", "zh", "es"] {
        let words = hidden_notice(locale);
        assert!(
            words.contains("ZeroCode") && words.contains("⌘Q"),
            "{locale}: {words}"
        );
    }
}
