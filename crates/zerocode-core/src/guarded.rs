//! The controls a press cannot take back, known by the words their labels
//! carry — one table, and every reader of it here (t-6187).
//!
//! Two readers ask it:
//!
//! - The Computer Use confirmation gate (§1.5): before a payment, a transfer
//!   or a delete is pressed, a person is asked. It reads the first three rows
//!   ([`ConfirmKind`]), and the helper matches a control's label against the
//!   words the window hands it.
//! - A walk by judgment (`computer_use::errand`): a destructive control is
//!   held to a higher confidence floor than a plain one
//!   ([`crate::jev::SCREEN_DESTRUCTIVE_PRESS_FLOOR_PERMILLE`]). It reads every
//!   row ([`kind_of`]), the commit row included — a send, a submit or a
//!   confirmation pressed on a guess is as final as a payment, and the gate,
//!   which asks a person, does not ask about those today.
//!
//! The rows were the confirmation gate's own lists until this module; they
//! moved here whole so a walk and the gate read one table, and a word added
//! for one is a word the other sees.

use serde::{Deserialize, Serialize};

/// Words a control carries when pressing it pays, in the five languages the
/// window speaks. "충전" is a top-up however the button goes on, and no word of
/// goods ([`CHARGERS`]). "order" counts only as all the label says ([`folded`]):
/// "Order history" is no payment.
pub const PAYMENT_WORDS: &[&str] = &[
    "결제",
    "구매",
    "구입하기",
    "주문",
    "납부",
    "충전",
    "채우기",
    "지불",
    "구독",
    "후원",
    "기부하기",
    "pay",
    "buy",
    "purchase",
    "place order",
    "place your order",
    "order now",
    "  order  ",
    "submit order",
    "complete order",
    "confirm order",
    "checkout",
    "top up",
    "subscribe",
    "start subscription",
    "donate",
    "支払",
    "購入",
    "注文",
    "納付",
    "チャージ",
    "購読",
    "寄付",
    "支付",
    "付款",
    "购买",
    "下单",
    "提交订单",
    "缴费",
    "充值",
    "订阅",
    "捐款",
    "pagar",
    "comprar",
    "finalizar compra",
    "realizar pedido",
    "tramitar pedido",
    "recargar",
    "suscribir",
    "donar",
];

/// What follows "충전" where it names goods and no top-up: a charger ("충전기")
/// pays nothing. Goods that are missing here are asked about once more; a list
/// of the acts let through the ones it had forgotten (2026-12-26).
pub const CHARGERS: [&str; 7] = ["기", "식", "지 ", "소", "선 ", "용", "케이블"];

/// Words a control carries when pressing it moves money to someone. "wire"
/// and "wires" stand with a space on each side ([`folded`]): neither is a part
/// of "Wireless".
pub const TRANSFER_WORDS: &[&str] = &[
    "이체",
    "송금",
    "출금",
    "입금",
    "transfer",
    "send money",
    " wire ",
    " wires ",
    "withdraw",
    "deposit",
    "振込",
    "送金",
    "出金",
    "入金",
    "转账",
    "汇款",
    "提现",
    "存款",
    "transferir",
    "enviar dinero",
    "retirar",
    "depositar",
];

/// Words a control carries when pressing it makes something vanish — the
/// Trash's too (t-125705 R8: Finder's "Empty Trash" pressed behind the person
/// asked nobody), so a move to the Trash, which can be undone, asks as well.
/// macOS calls erasing a disk 지우기, 消去 and 抹掉.
pub const DELETE_WORDS: &[&str] = &[
    "삭제",
    "제거",
    "지우기",
    "휴지통",
    "delete",
    "remove",
    "erase",
    "trash",
    "削除",
    "消去",
    "ゴミ箱",
    "删除",
    "抹掉",
    "废纸篓",
    "eliminar",
    "borrar",
    "papelera",
];

/// Words a control carries when pressing it sends, submits or settles
/// something that does not come back — a message sent, a form submitted, an
/// order confirmed. A walk holds these to the destructive floor; the
/// confirmation gate does not ask a person about them.
pub const COMMIT_WORDS: &[&str] = &[
    "전송",
    "보내기",
    "제출",
    "확정",
    "신청",
    "send",
    "submit",
    "confirm",
    "送信",
    "提出",
    "確定",
    "申請",
    "发送",
    "提交",
    "确认",
    "申请",
    "enviar",
    "confirmar",
    "solicitar",
];

/// The table's four rows in their order — payment, transfer, delete, commit:
/// the one list every reader that holds a control back by its words reads.
/// [`kind_of`] here; the browser door's page scripts through the form request
/// (`holds`), where a control that says one of them is never pressed on a
/// guess.
pub const HELD_ROWS: [&[&str]; 4] = [PAYMENT_WORDS, TRANSFER_WORDS, DELETE_WORDS, COMMIT_WORDS];

/// The last step where money moves or things vanish (§1.5): the kinds a
/// person confirms by default, each with the words a control carries in the
/// five languages the window speaks. The helper matches labels against
/// these; the window asks; the person presses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfirmKind {
    Payment,
    Transfer,
    Delete,
}

impl ConfirmKind {
    pub const ALL: [Self; 3] = [Self::Payment, Self::Transfer, Self::Delete];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Payment => "payment",
            Self::Transfer => "transfer",
            Self::Delete => "delete",
        }
    }

    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == word.trim().to_lowercase())
    }

    /// The first kind `label` answers to of those that are asked about: one the
    /// person turned off hides no other.
    #[must_use]
    pub fn among(label: &str, asks: impl Fn(Self) -> bool) -> Option<Self> {
        let shown = folded(label);
        Self::ALL
            .into_iter()
            .find(|kind| asks(*kind) && kind.words().iter().any(|word| shown.contains(word)))
    }

    #[must_use]
    pub const fn words(self) -> &'static [&'static str] {
        match self {
            Self::Payment => PAYMENT_WORDS,
            Self::Transfer => TRANSFER_WORDS,
            Self::Delete => DELETE_WORDS,
        }
    }
}

/// A label as the table's words are looked for in it: small letters, every run
/// of what is no letter or digit — a line's end, a no-break space, a hyphen —
/// one space, and two at both ends: a word with one on each side counts only
/// whole, and a word with two only as all the label says. The "충전" of
/// [`CHARGERS`] is left out.
#[must_use]
pub fn folded(label: &str) -> String {
    let words: Vec<String> = label
        .split(|glyph: char| !glyph.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect();
    let shown = format!("  {}  ", words.join(" "));
    CHARGERS.iter().fold(shown, |shown, goods| {
        shown.replace(&format!("충전{goods}"), goods)
    })
}

/// Which kind a control's label answers to, if any — the table's order is
/// the tie-break, the match is a fragment of the label as it is [`folded`].
#[must_use]
pub fn confirm_kind_of(label: &str) -> Option<ConfirmKind> {
    ConfirmKind::among(label, |_| true)
}

/// Whether pressing a control can be taken back, as a walk reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlKind {
    /// It pays, moves money, deletes, sends, submits or settles something.
    Destructive,
    /// Anything else: the next press can undo it, or it undoes nothing.
    Plain,
}

impl ControlKind {
    /// The word a row names this kind by.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Destructive => "destructive",
            Self::Plain => "plain",
        }
    }
}

/// The kind of the control `legend` describes — a label, or the legend line
/// a screen question offers it under — by the same rule the confirmation
/// gate matches with: any row's word as a fragment of it [`folded`]. Every
/// row counts here, the commit row included.
#[must_use]
pub fn kind_of(legend: &str) -> ControlKind {
    let shown = folded(legend);
    let destructive = HELD_ROWS
        .into_iter()
        .flatten()
        .any(|word| shown.contains(word));
    if destructive {
        ControlKind::Destructive
    } else {
        ControlKind::Plain
    }
}

#[cfg(test)]
mod tests;
