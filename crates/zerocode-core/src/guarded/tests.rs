//! One table of the controls a press cannot take back, and its two readers.

use super::*;

/// The words the brief names for a destructive control, in either language
/// and inside a legend line as a screen question offers it, read as
/// destructive; a control that saves, opens or moves on reads as plain.
#[test]
fn a_control_that_pays_deletes_or_sends_is_destructive_and_the_rest_is_plain() {
    for destructive in [
        "delete",
        "Remove item",
        "Pay now",
        "Send",
        "Submit",
        "Confirm order",
        "Transfer",
        "결제하기",
        "계정 삭제",
        "메시지 전송",
        "주문 확정",
        "3 button 모두 삭제 @160,40",
    ] {
        assert_eq!(
            kind_of(destructive),
            ControlKind::Destructive,
            "{destructive}"
        );
    }
    for plain in [
        "저장",
        "다음",
        "Open settings",
        "Cancel",
        "1 button 닫기 @120,40",
    ] {
        assert_eq!(kind_of(plain), ControlKind::Plain, "{plain}");
    }
    assert_eq!(
        (ControlKind::Destructive.word(), ControlKind::Plain.word()),
        ("destructive", "plain")
    );
}

/// t-125705 R8: emptying the Trash — Finder's menu item, in the five
/// languages the window speaks — is a delete the person is asked about, a
/// press behind them too; a move to the Trash asks as well, though it can be
/// undone.
#[test]
fn emptying_the_trash_is_a_delete_in_every_language_the_window_speaks() {
    for label in [
        "휴지통 비우기",
        "Empty Trash",
        "ゴミ箱を空にする",
        "清倒废纸篓",
        "Vaciar la papelera",
        "휴지통으로 이동",
        "Move to Trash",
    ] {
        assert_eq!(confirm_kind_of(label), Some(ConfirmKind::Delete), "{label}");
        assert_eq!(kind_of(label), ControlKind::Destructive, "{label}");
    }
    assert_eq!(confirm_kind_of("Put Back"), None);
}

/// Disk Utility's button that erases a disk, in the same five.
#[test]
fn erasing_a_disk_is_a_delete_in_every_language_the_window_speaks() {
    for label in ["지우기", "Erase…", "消去", "抹掉", "Borrar"] {
        assert_eq!(confirm_kind_of(label), Some(ConfirmKind::Delete), "{label}");
    }
}

/// One table: every word the confirmation gate asks a person about is a
/// destructive control to a walk, and the commit row the walk adds never
/// makes the gate ask — a send or a submit asks nobody today, as before.
#[test]
fn the_gate_and_the_walk_read_one_table_and_the_commit_row_asks_no_person() {
    for kind in ConfirmKind::ALL {
        for word in kind.words() {
            assert_eq!(kind_of(word), ControlKind::Destructive, "{word}");
        }
    }
    for word in COMMIT_WORDS {
        assert_eq!(kind_of(word), ControlKind::Destructive, "{word}");
        assert_eq!(
            confirm_kind_of(word),
            None,
            "{word} would make the gate ask"
        );
    }
    assert_eq!(confirm_kind_of("결제하기"), Some(ConfirmKind::Payment));
    assert_eq!(confirm_kind_of("Send money"), Some(ConfirmKind::Transfer));
}

/// 재검수 t-93881 P2-1 and t-94000 P2-2: a bill paid, a balance topped up or
/// filled, a subscription, a gift of money, a withdrawal and a deposit ask a
/// person like a payment and a transfer; an application sent is a commit.
#[test]
fn a_bill_a_top_up_a_withdrawal_and_an_application_are_held() {
    for (label, kind) in [
        ("납부하기", ConfirmKind::Payment),
        ("충전", ConfirmKind::Payment),
        ("포인트충전", ConfirmKind::Payment),
        ("충전하기", ConfirmKind::Payment),
        ("충전할게요", ConfirmKind::Payment),
        ("충전할래요", ConfirmKind::Payment),
        ("충전해요", ConfirmKind::Payment),
        ("충전합니다", ConfirmKind::Payment),
        ("충전받기", ConfirmKind::Payment),
        ("충전금 보내기", ConfirmKind::Payment),
        ("충전권 등록", ConfirmKind::Payment),
        ("충전신청", ConfirmKind::Payment),
        ("충전요청", ConfirmKind::Payment),
        ("자동충전등록", ConfirmKind::Payment),
        ("충전시작", ConfirmKind::Payment),
        ("충전확인", ConfirmKind::Payment),
        ("충전진행하기", ConfirmKind::Payment),
        ("충전계속", ConfirmKind::Payment),
        ("충전완료", ConfirmKind::Payment),
        ("충전승인", ConfirmKind::Payment),
        ("충전실행", ConfirmKind::Payment),
        ("충전예약", ConfirmKind::Payment),
        ("충전취소", ConfirmKind::Payment),
        ("충전추가", ConfirmKind::Payment),
        ("충전 완료하기", ConfirmKind::Payment),
        ("바로충전", ConfirmKind::Payment),
        ("자동충전 켜기", ConfirmKind::Payment),
        ("Top up", ConfirmKind::Payment),
        ("후원하기", ConfirmKind::Payment),
        ("기부하기", ConfirmKind::Payment),
        ("출금하기", ConfirmKind::Transfer),
        ("Withdraw", ConfirmKind::Transfer),
        ("입금하기", ConfirmKind::Transfer),
        ("Deposit", ConfirmKind::Transfer),
        ("채우기", ConfirmKind::Payment),
        ("구독하기", ConfirmKind::Payment),
        ("Subscribe", ConfirmKind::Payment),
        ("Start subscription", ConfirmKind::Payment),
        ("지불하기", ConfirmKind::Payment),
    ] {
        assert_eq!(confirm_kind_of(label), Some(kind), "{label}");
    }
    assert_eq!(kind_of("대출 신청하기"), ControlKind::Destructive);
    assert_eq!(confirm_kind_of("대출 신청하기"), None);
}

/// A shop's last button says it in more words than one, and none of them held
/// a word of the table (read, 2026-12-23): the order went unasked.
#[test]
fn a_shops_last_button_is_a_payment_however_it_says_so() {
    for label in [
        "구입하기",
        "Place your order",
        "Order",
        "Order now",
        "Submit order",
        "Complete order",
        "Confirm order",
        "付款",
        "提交订单",
        "Finalizar compra",
        "Realizar pedido",
        "Tramitar pedido",
    ] {
        assert_eq!(
            confirm_kind_of(label),
            Some(ConfirmKind::Payment),
            "{label}"
        );
    }
    for label in [
        "Your orders",
        "Your order",
        "Order history",
        "Mis pedidos",
        "Submit",
        "고속충전기",
        "충전선 1m",
        "충전지 4개",
        "기부금 영수증",
        "구입처",
    ] {
        assert_eq!(confirm_kind_of(label), None, "{label}");
    }
}

/// A phrase split over two texts of a button, by a no-break space or a hyphen
/// is the phrase; and "wire", which moves money, is no part of "Wireless".
#[test]
fn a_phrase_is_found_however_it_is_split_and_wire_counts_whole() {
    for (label, kind) in [
        ("Place\norder", ConfirmKind::Payment),
        ("Place\u{a0}order", ConfirmKind::Payment),
        ("Top-up", ConfirmKind::Payment),
        ("Send\n  money", ConfirmKind::Transfer),
        ("Wire", ConfirmKind::Transfer),
        ("Wire $500…", ConfirmKind::Transfer),
        ("Release wires (3)", ConfirmKind::Transfer),
    ] {
        assert_eq!(confirm_kind_of(label), Some(kind), "{label:?}");
        assert_eq!(kind_of(label), ControlKind::Destructive, "{label:?}");
    }
    for label in ["Wireless headphones", "Firewire", "Hardwired"] {
        assert_eq!(confirm_kind_of(label), None, "{label}");
        assert_eq!(kind_of(label), ControlKind::Plain, "{label}");
    }
}

/// With one question switched off, words that say two kinds are asked about
/// by the other.
#[test]
fn a_kind_the_person_turned_off_hides_no_other() {
    let label = "Delete payment method";
    assert_eq!(
        ConfirmKind::among(label, |_| true),
        Some(ConfirmKind::Payment)
    );
    assert_eq!(
        ConfirmKind::among(label, |kind| kind != ConfirmKind::Payment),
        Some(ConfirmKind::Delete)
    );
    assert_eq!(ConfirmKind::among(label, |_| false), None);
}

/// The list a page script is handed is the table's rows whole and in order:
/// the gate's three kinds first, each in the gate's own order, the commit row
/// the walk adds last — so a word added to any row reaches every reader.
#[test]
fn the_held_rows_are_the_tables_four_rows_in_their_order() {
    let words: Vec<&str> = HELD_ROWS.concat();
    let gate: Vec<&str> = ConfirmKind::ALL
        .into_iter()
        .flat_map(|kind| kind.words().iter().copied())
        .collect();
    assert_eq!(words[..gate.len()], gate[..], "the gate's rows come first");
    assert_eq!(
        words[gate.len()..],
        *COMMIT_WORDS,
        "and the commit row last"
    );
    for word in &words {
        assert_eq!(kind_of(word), ControlKind::Destructive, "{word}");
    }
}
