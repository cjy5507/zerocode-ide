//! Cross-cutting helpers shared between the binary and library targets.
//!
//! Modules here must stay leaf-level: no dependency on `tui`, `session`,
//! or any other higher-level subsystem. Anything that pulls in
//! ratatui/crossterm/runtime types belongs in those subsystems, not in
//! `util`.

pub mod ansi;

/// 세 자리마다 쉼표를 끼운 십진 표기 — 파이프 렌더러의 `tokens used` 와 TUI
/// 세션 요약이 함께 쓴다.
#[must_use]
pub fn group_digits(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::group_digits;

    #[test]
    fn group_digits_puts_a_comma_every_three_digits() {
        assert_eq!(group_digits(0), "0");
        assert_eq!(group_digits(999), "999");
        assert_eq!(group_digits(1_024), "1,024");
        assert_eq!(group_digits(32_000), "32,000");
        assert_eq!(group_digits(1_234_567), "1,234,567");
    }
}
