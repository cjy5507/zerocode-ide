use std::collections::BTreeMap;
use std::fmt::{Display, Formatter};
use std::num::IntErrorKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(i64),
    /// A number that is no whole `i64` (`0.5`, `1e3`), as it was written.
    /// Nothing that reads this type asks for one; [`render`](Self::render)
    /// gives it back unchanged.
    Decimal(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonError {
    message: String,
}

impl JsonError {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl Display for JsonError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for JsonError {}

impl JsonValue {
    #[must_use]
    pub fn render(&self) -> String {
        let mut rendered = String::new();
        self.render_into(&mut rendered);
        rendered
    }

    /// The same document, indented two spaces per level and one entry per
    /// line, with a trailing newline.
    ///
    /// [`render`](Self::render) is what a machine reads back; this is what a
    /// person reads and edits. A writer that touches one key of somebody's
    /// hand-written settings file uses this, so the other keys come out of the
    /// edit as readable — and as diffable — as they went in.
    #[must_use]
    pub fn render_pretty(&self) -> String {
        let mut rendered = String::new();
        self.render_pretty_into(&mut rendered, 0);
        rendered.push('\n');
        rendered
    }

    fn render_pretty_into(&self, rendered: &mut String, depth: usize) {
        const INDENT: &str = "  ";
        match self {
            Self::Array(values) if !values.is_empty() => {
                rendered.push_str("[\n");
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        rendered.push_str(",\n");
                    }
                    rendered.push_str(&INDENT.repeat(depth + 1));
                    value.render_pretty_into(rendered, depth + 1);
                }
                rendered.push('\n');
                rendered.push_str(&INDENT.repeat(depth));
                rendered.push(']');
            }
            Self::Object(entries) if !entries.is_empty() => {
                rendered.push_str("{\n");
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index > 0 {
                        rendered.push_str(",\n");
                    }
                    rendered.push_str(&INDENT.repeat(depth + 1));
                    render_string_into(rendered, key);
                    rendered.push_str(": ");
                    value.render_pretty_into(rendered, depth + 1);
                }
                rendered.push('\n');
                rendered.push_str(&INDENT.repeat(depth));
                rendered.push('}');
            }
            // Scalars, and the empty array and object, read best on one line.
            other => other.render_into(rendered),
        }
    }

    fn render_into(&self, rendered: &mut String) {
        match self {
            Self::Null => rendered.push_str("null"),
            Self::Bool(value) => rendered.push_str(if *value { "true" } else { "false" }),
            Self::Number(value) => rendered.push_str(&value.to_string()),
            Self::Decimal(value) => rendered.push_str(value),
            Self::String(value) => render_string_into(rendered, value),
            Self::Array(values) => {
                rendered.push('[');
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        rendered.push(',');
                    }
                    value.render_into(rendered);
                }
                rendered.push(']');
            }
            Self::Object(entries) => {
                rendered.push('{');
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index > 0 {
                        rendered.push(',');
                    }
                    render_string_into(rendered, key);
                    rendered.push(':');
                    value.render_into(rendered);
                }
                rendered.push('}');
            }
        }
    }

    /// Read `source`. Besides JSON it takes what a person's file may hold: a
    /// comma after the last entry, a line break or a tab inside a string, and
    /// zeros before a whole number.
    pub fn parse(source: &str) -> Result<Self, JsonError> {
        let mut parser = Parser::new(source);
        let value = parser.parse_value()?;
        parser.skip_whitespace();
        if parser.is_eof() {
            Ok(value)
        } else {
            Err(JsonError::new("unexpected trailing content"))
        }
    }

    #[must_use]
    pub fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(value) => Some(value),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(value) => Some(value),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Number(value) => Some(*value),
            _ => None,
        }
    }
}

/// `source`, the text of a settings file, for a reader that works on
/// `serde_json`'s value. What [`JsonValue::parse`] takes besides JSON is taken
/// here too, so a file zo starts with is one its other readers can read.
///
/// # Errors
///
/// The text is not JSON, and [`JsonValue::parse`] does not take it either.
pub fn settings_value(source: &str) -> Result<serde_json::Value, serde_json::Error> {
    serde_json::from_str(source).or_else(|error| {
        JsonValue::parse(source)
            .ok()
            .and_then(|value| serde_json::from_str(&value.render()).ok())
            .ok_or(error)
    })
}

fn render_string_into(rendered: &mut String, value: &str) {
    rendered.push('"');
    for ch in value.chars() {
        match ch {
            '"' => rendered.push_str("\\\""),
            '\\' => rendered.push_str("\\\\"),
            '\n' => rendered.push_str("\\n"),
            '\r' => rendered.push_str("\\r"),
            '\t' => rendered.push_str("\\t"),
            '\u{08}' => rendered.push_str("\\b"),
            '\u{0C}' => rendered.push_str("\\f"),
            control if control.is_control() => push_unicode_escape(rendered, control),
            plain => rendered.push(plain),
        }
    }
    rendered.push('"');
}

#[cfg(test)]
fn render_string(value: &str) -> String {
    let mut rendered = String::with_capacity(value.len() + 2);
    render_string_into(&mut rendered, value);
    rendered
}

fn push_unicode_escape(rendered: &mut String, control: char) {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    rendered.push_str("\\u");
    let value = u32::from(control);
    for shift in [12_u32, 8, 4, 0] {
        let nibble = ((value >> shift) & 0xF) as usize;
        rendered.push(char::from(HEX[nibble]));
    }
}

struct Parser<'a> {
    chars: Vec<char>,
    index: usize,
    _source: &'a str,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            chars: source.chars().collect(),
            index: 0,
            _source: source,
        }
    }

    fn parse_value(&mut self) -> Result<JsonValue, JsonError> {
        self.skip_whitespace();
        match self.peek() {
            Some('n') => self.parse_literal("null", JsonValue::Null),
            Some('t') => self.parse_literal("true", JsonValue::Bool(true)),
            Some('f') => self.parse_literal("false", JsonValue::Bool(false)),
            Some('"') => self.parse_string().map(JsonValue::String),
            Some('[') => self.parse_array(),
            Some('{') => self.parse_object(),
            Some('-' | '0'..='9') => self.parse_number(),
            Some(other) => Err(JsonError::new(format!("unexpected character: {other}"))),
            None => Err(JsonError::new("unexpected end of input")),
        }
    }

    fn parse_literal(&mut self, expected: &str, value: JsonValue) -> Result<JsonValue, JsonError> {
        for expected_char in expected.chars() {
            if self.next() != Some(expected_char) {
                return Err(JsonError::new(format!(
                    "invalid literal: expected {expected}"
                )));
            }
        }
        Ok(value)
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        self.expect('"')?;
        let mut value = String::new();
        while let Some(ch) = self.next() {
            match ch {
                '"' => return Ok(value),
                '\\' => value.push(self.parse_escape()?),
                plain => value.push(plain),
            }
        }
        Err(JsonError::new("unterminated string"))
    }

    fn parse_escape(&mut self) -> Result<char, JsonError> {
        match self.next() {
            Some('"') => Ok('"'),
            Some('\\') => Ok('\\'),
            Some('/') => Ok('/'),
            Some('b') => Ok('\u{08}'),
            Some('f') => Ok('\u{0C}'),
            Some('n') => Ok('\n'),
            Some('r') => Ok('\r'),
            Some('t') => Ok('\t'),
            Some('u') => self.parse_unicode_escape(),
            Some(other) => Err(JsonError::new(format!("invalid escape sequence: {other}"))),
            None => Err(JsonError::new("unexpected end of input in escape sequence")),
        }
    }

    fn parse_unicode_escape(&mut self) -> Result<char, JsonError> {
        let mut value = self.parse_four_hex_digits()?;
        // A character past `\uffff`, an emoji say, is written as two escapes,
        // each of them half of it. A half by itself is no character.
        if (0xD800..0xDC00).contains(&value) && self.try_consume('\\') && self.try_consume('u') {
            let low = self.parse_four_hex_digits()?;
            if (0xDC00..0xE000).contains(&low) {
                value = 0x1_0000 + ((value - 0xD800) << 10) + (low - 0xDC00);
            }
        }
        char::from_u32(value).ok_or_else(|| JsonError::new("invalid unicode scalar value"))
    }

    fn parse_four_hex_digits(&mut self) -> Result<u32, JsonError> {
        let mut value = 0_u32;
        for _ in 0..4 {
            let Some(ch) = self.next() else {
                return Err(JsonError::new("unexpected end of input in unicode escape"));
            };
            value = (value << 4)
                | ch.to_digit(16)
                    .ok_or_else(|| JsonError::new("invalid unicode escape"))?;
        }
        Ok(value)
    }

    fn parse_array(&mut self) -> Result<JsonValue, JsonError> {
        self.expect('[')?;
        let mut values = Vec::new();
        loop {
            self.skip_whitespace();
            if self.try_consume(']') {
                break;
            }
            values.push(self.parse_value()?);
            self.skip_whitespace();
            if self.try_consume(']') {
                break;
            }
            self.expect(',')?;
        }
        Ok(JsonValue::Array(values))
    }

    fn parse_object(&mut self) -> Result<JsonValue, JsonError> {
        self.expect('{')?;
        let mut entries = BTreeMap::new();
        loop {
            self.skip_whitespace();
            if self.try_consume('}') {
                break;
            }
            let key = self.parse_string()?;
            self.skip_whitespace();
            self.expect(':')?;
            let value = self.parse_value()?;
            entries.insert(key, value);
            self.skip_whitespace();
            if self.try_consume('}') {
                break;
            }
            self.expect(',')?;
        }
        Ok(JsonValue::Object(entries))
    }

    fn parse_number(&mut self) -> Result<JsonValue, JsonError> {
        let mut value = String::new();
        while let Some(ch @ ('0'..='9' | '-' | '+' | '.' | 'e' | 'E')) = self.peek() {
            value.push(ch);
            self.index += 1;
        }

        if value.contains(['.', 'e', 'E']) {
            // What is rendered here is read again by `serde_json`, so it must
            // be a number there.
            return match serde_json::from_str::<f64>(&value) {
                Ok(_) => Ok(JsonValue::Decimal(value)),
                Err(_) => Err(JsonError::new("invalid number")),
            };
        }

        value.parse::<i64>().map(JsonValue::Number).map_err(|error| match error.kind() {
            IntErrorKind::PosOverflow | IntErrorKind::NegOverflow => JsonError::new("number out of range"),
            _ => JsonError::new("invalid number"),
        })
    }

    fn expect(&mut self, expected: char) -> Result<(), JsonError> {
        match self.next() {
            Some(actual) if actual == expected => Ok(()),
            Some(actual) => Err(JsonError::new(format!(
                "expected '{expected}', found '{actual}'"
            ))),
            None => Err(JsonError::new(format!(
                "expected '{expected}', found end of input"
            ))),
        }
    }

    fn try_consume(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.index += 1;
            true
        } else {
            false
        }
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(' ' | '\n' | '\r' | '\t')) {
            self.index += 1;
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.index).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.index += 1;
        Some(ch)
    }

    fn is_eof(&self) -> bool {
        self.index >= self.chars.len()
    }
}

#[cfg(test)]
mod tests {
    use super::{JsonValue, render_string};
    use std::collections::BTreeMap;

    #[test]
    fn renders_and_parses_json_values() {
        let mut object = BTreeMap::new();
        object.insert("flag".to_string(), JsonValue::Bool(true));
        object.insert(
            "items".to_string(),
            JsonValue::Array(vec![
                JsonValue::Number(4),
                JsonValue::String("ok".to_string()),
            ]),
        );

        let rendered = JsonValue::Object(object).render();
        let parsed = JsonValue::parse(&rendered).expect("json should parse");

        assert_eq!(parsed.as_object().expect("object").len(), 2);
    }

    #[test]
    fn renders_nested_values_without_extra_separators() {
        let value = JsonValue::Array(vec![
            JsonValue::Number(1),
            JsonValue::Object(BTreeMap::from([(
                "message".to_string(),
                JsonValue::String("ok".to_string()),
            )])),
        ]);

        assert_eq!(value.render(), r#"[1,{"message":"ok"}]"#);
    }

    /// A settings file may hold any JSON number, under a key nothing here
    /// reads too. It parses, and is written back as it was.
    #[test]
    fn a_decimal_and_an_exponent_come_back_as_they_were_written() {
        let source = r#"{"a":0.5,"b":-1.25e-3,"c":1E+3,"d":7}"#;
        let value = JsonValue::parse(source).expect("a JSON number parses");
        assert_eq!(value.render(), source);
        let object = value.as_object().expect("object");
        assert_eq!((object["a"].as_i64(), object["d"].as_i64()), (None, Some(7)));
        for refused in ["1.", "1e", "01.5", "1e999", "-", "-.5", "1-2", "99999999999999999999"] {
            assert!(JsonValue::parse(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn an_escape_in_two_halves_is_one_character() {
        let parsed = JsonValue::parse(r#""\ud83d\ude00 \uD83C\uDF31\u00e9""#);
        assert_eq!(parsed, Ok(JsonValue::String("😀 🌱é".to_string())));
        for half in [r#""\ud83d""#, r#""\ud83dx""#, r#""\ud83d\n""#, r#""\ud83d\ud83d""#, r#""\ude00""#] {
            assert!(JsonValue::parse(half).is_err(), "{half}");
        }
    }

    /// What `serde_json` refuses and this parser has always taken: a person's
    /// settings file that holds one of these must go on loading.
    #[test]
    fn a_trailing_comma_a_raw_line_break_and_leading_zeros_are_read() {
        let source = "{\"list\":[1,2,],\"text\":\"a\n\tb\",\"count\":007,}";
        let value = JsonValue::parse(source).expect("a hand-written file parses");
        assert_eq!(value.render(), r#"{"count":7,"list":[1,2],"text":"a\n\tb"}"#);
        let read = super::settings_value(source).expect("and so does the other reader");
        assert_eq!(read, serde_json::json!({"count": 7, "list": [1, 2], "text": "a\n\tb"}));
        assert!(super::settings_value("{\"list\":[1,2,]").is_err(), "a cut-off file is refused");
    }

    #[test]
    fn escapes_control_characters() {
        assert_eq!(render_string("a\n\t\"b"), "\"a\\n\\t\\\"b\"");
    }
}
