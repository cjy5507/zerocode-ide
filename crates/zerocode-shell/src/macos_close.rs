//! Ask independently of WebKit when it cannot display the close question.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSAlert, NSAlertSecondButtonReturn, NSApplication};
use objc2_foundation::NSString;

pub(crate) fn confirm(locale: &str) -> bool {
    let Some(main) = MainThreadMarker::new() else {
        return false;
    };
    // The web catalogs may not have loaded. Use the same close and cancel
    // labels, without offering a wait the person might not be able to undo.
    let (title, cancel, quit) = match locale {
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
    };
    #[allow(deprecated)] // activate() alone needs macOS 14.
    NSApplication::sharedApplication(main).activateIgnoringOtherApps(true);
    let alert = NSAlert::new(main);
    alert.setMessageText(&NSString::from_str(title));
    // Keep Return on Cancel regardless of AppKit's localized shortcuts.
    let stay = alert.addButtonWithTitle(&NSString::from_str(cancel));
    let leave = alert.addButtonWithTitle(&NSString::from_str(quit));
    stay.setKeyEquivalent(&NSString::from_str("\r"));
    leave.setKeyEquivalent(&NSString::from_str(""));
    alert.runModal() == NSAlertSecondButtonReturn
}
