//! Bounded, dependency-free JSON parser and string escaper shared across
//! `nsp-binaural`.

#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

pub const JSON_MAX_INPUT_BYTES: usize = 1_048_576;

/// Resource limits enforced while parsing untrusted JSON documents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JsonLimits {
    pub max_depth: usize,
    pub max_nodes: usize,
    pub max_object_members: usize,
    pub max_array_elements: usize,
    pub max_string_bytes: usize,
    pub max_input_bytes: usize,
}

impl JsonLimits {
    pub const DEFAULT: Self = Self {
        max_depth: 32,
        max_nodes: 65_536,
        max_object_members: 256,
        max_array_elements: 1_024,
        max_string_bytes: 65_536,
        max_input_bytes: JSON_MAX_INPUT_BYTES,
    };
}

impl Default for JsonLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    nodes: usize,
    limits: JsonLimits,
}

impl<'a> JsonParser<'a> {
    fn new(bytes: &'a [u8], limits: JsonLimits) -> Self {
        Self {
            bytes,
            pos: 0,
            nodes: 0,
            limits,
        }
    }

    fn parse(mut self) -> Result<JsonValue, String> {
        if self.bytes.len() > self.limits.max_input_bytes {
            return Err("JSON input byte limit exceeded".into());
        }
        std::str::from_utf8(self.bytes).map_err(|_| "JSON input is not UTF-8")?;
        let value = self.value(0)?;
        self.ws();
        if self.pos == self.bytes.len() {
            Ok(value)
        } else {
            Err("trailing JSON tokens".into())
        }
    }

    fn ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth >= self.limits.max_depth {
            return Err("JSON nesting depth exceeded".into());
        }
        self.nodes = self
            .nodes
            .checked_add(1)
            .ok_or("JSON node count overflow")?;
        if self.nodes > self.limits.max_nodes {
            return Err("JSON node count exceeded".into());
        }
        self.ws();
        match self.bytes.get(self.pos).copied() {
            Some(b'n') => self.literal(b"null", JsonValue::Null),
            Some(b't') => self.literal(b"true", JsonValue::Bool(true)),
            Some(b'f') => self.literal(b"false", JsonValue::Bool(false)),
            Some(b'"') => Ok(JsonValue::String(self.string()?)),
            Some(b'[') => self.array(depth),
            Some(b'{') => self.object(depth),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err("invalid JSON value".into()),
        }
    }

    fn literal(&mut self, token: &[u8], value: JsonValue) -> Result<JsonValue, String> {
        if self.bytes.get(self.pos..self.pos + token.len()) == Some(token) {
            self.pos += token.len();
            Ok(value)
        } else {
            Err("invalid JSON literal".into())
        }
    }

    fn string(&mut self) -> Result<String, String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err("JSON string expected".into());
        }
        self.pos += 1;
        let mut out = String::new();
        while let Some(&byte) = self.bytes.get(self.pos) {
            self.pos += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escaped = *self.bytes.get(self.pos).ok_or("truncated escape")?;
                    self.pos += 1;
                    let ch = match escaped {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{0008}',
                        b'f' => '\u{000c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let high = self.hex4()?;
                            let code = if (0xd800..=0xdbff).contains(&high) {
                                if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    return Err("unpaired UTF-16 surrogate".into());
                                }
                                self.pos += 2;
                                let low = self.hex4()?;
                                if !(0xdc00..=0xdfff).contains(&low) {
                                    return Err("invalid UTF-16 surrogate pair".into());
                                }
                                0x10000 + ((u32::from(high) - 0xd800) << 10) + u32::from(low)
                                    - 0xdc00
                            } else if (0xdc00..=0xdfff).contains(&high) {
                                return Err("unpaired UTF-16 surrogate".into());
                            } else {
                                u32::from(high)
                            };
                            char::from_u32(code).ok_or("invalid Unicode escape")?
                        }
                        _ => return Err("invalid JSON escape".into()),
                    };
                    out.push(ch);
                }
                0..=0x1f => return Err("control byte in JSON string".into()),
                b if b < 0x80 => out.push(char::from(b)),
                first => {
                    let width = if first & 0xe0 == 0xc0 {
                        2
                    } else if first & 0xf0 == 0xe0 {
                        3
                    } else if first & 0xf8 == 0xf0 {
                        4
                    } else {
                        return Err("invalid UTF-8 in JSON string".into());
                    };
                    let start = self.pos - 1;
                    let end = start + width;
                    let ch =
                        std::str::from_utf8(self.bytes.get(start..end).ok_or("truncated UTF-8")?)
                            .map_err(|_| "invalid UTF-8 in JSON string")?
                            .chars()
                            .next()
                            .ok_or("invalid UTF-8")?;
                    self.pos = end;
                    out.push(ch);
                }
            }
            if out.len() > self.limits.max_string_bytes {
                return Err("JSON string byte limit exceeded".into());
            }
        }
        Err("unterminated JSON string".into())
    }

    fn hex4(&mut self) -> Result<u16, String> {
        let digits = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or("truncated Unicode escape")?;
        self.pos += 4;
        digits.iter().try_fold(0u16, |value, digit| {
            let nibble = match digit {
                b'0'..=b'9' => digit - b'0',
                b'a'..=b'f' => digit - b'a' + 10,
                b'A'..=b'F' => digit - b'A' + 10,
                _ => return Err("invalid Unicode escape".into()),
            };
            Ok((value << 4) | u16::from(nibble))
        })
    }

    fn number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        match self.bytes.get(self.pos) {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    self.pos += 1;
                }
            }
            _ => return Err("invalid JSON number".into()),
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            let before = self.pos;
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
            if before == self.pos {
                return Err("invalid JSON fraction".into());
            }
        }
        if self
            .bytes
            .get(self.pos)
            .is_some_and(|b| *b == b'e' || *b == b'E')
        {
            self.pos += 1;
            if self
                .bytes
                .get(self.pos)
                .is_some_and(|b| *b == b'+' || *b == b'-')
            {
                self.pos += 1;
            }
            let before = self.pos;
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
            if before == self.pos {
                return Err("invalid JSON exponent".into());
            }
        }
        let text =
            std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| "invalid number")?;
        let number = text.parse::<f64>().map_err(|_| "invalid JSON number")?;
        if number.is_finite() {
            Ok(JsonValue::Number(number))
        } else {
            Err("non-finite JSON number".into())
        }
    }

    fn array(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1;
        let mut values = Vec::new();
        self.ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(values));
        }
        loop {
            if values.len() >= self.limits.max_array_elements {
                return Err("JSON array element limit exceeded".into());
            }
            values.push(self.value(depth + 1)?);
            self.ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(values));
                }
                _ => return Err("invalid JSON array".into()),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1;
        let mut values = Vec::new();
        self.ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(values));
        }
        loop {
            if values.len() >= self.limits.max_object_members {
                return Err("JSON object member limit exceeded".into());
            }
            self.ws();
            let key = self.string()?;
            if values.iter().any(|(seen, _)| *seen == key) {
                return Err("duplicate JSON object key".into());
            }
            self.ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err("JSON object colon expected".into());
            }
            self.pos += 1;
            values.push((key, self.value(depth + 1)?));
            self.ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(values));
                }
                _ => return Err("invalid JSON object".into()),
            }
        }
    }
}

/// Parse an untrusted JSON document with caller-supplied resource limits.
pub fn parse_json_with_limits(input: &str, limits: JsonLimits) -> Result<JsonValue, String> {
    JsonParser::new(input.as_bytes(), limits).parse()
}

/// Parse an untrusted JSON document with the bounded limits used by the
/// inspection and calibration protocols.
pub fn parse_json_bounded(input: &str) -> Result<JsonValue, String> {
    parse_json_with_limits(input, JsonLimits::DEFAULT)
}

pub(crate) fn parse_json_bytes_bounded(bytes: &[u8]) -> Result<JsonValue, String> {
    JsonParser::new(bytes, JsonLimits::DEFAULT).parse()
}

pub fn json_object_field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(entries) => entries
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value),
        _ => None,
    }
}

pub fn json_string(value: Option<&JsonValue>) -> Option<&str> {
    match value {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

pub fn json_number(value: Option<&JsonValue>) -> Option<f64> {
    match value {
        Some(JsonValue::Number(number)) => Some(*number),
        _ => None,
    }
}

pub fn json_bool(value: Option<&JsonValue>) -> Option<bool> {
    match value {
        Some(JsonValue::Bool(value)) => Some(*value),
        _ => None,
    }
}

pub fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn json_quote(value: &str) -> String {
    format!("\"{}\"", json_escape(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scalars_objects_and_arrays() {
        let doc = parse_json_bounded(
            r#"{"null":null,"flag":true,"num":-12.5e1,"text":"hello","arr":[1,false]}"#,
        )
        .unwrap();
        assert_eq!(json_object_field(&doc, "null"), Some(&JsonValue::Null));
        assert_eq!(json_bool(json_object_field(&doc, "flag")), Some(true));
        assert_eq!(json_number(json_object_field(&doc, "num")), Some(-125.0));
        assert_eq!(json_string(json_object_field(&doc, "text")), Some("hello"));
        assert_eq!(
            json_object_field(&doc, "arr"),
            Some(&JsonValue::Array(vec![
                JsonValue::Number(1.0),
                JsonValue::Bool(false),
            ]))
        );
    }

    #[test]
    fn rejects_duplicate_object_keys_at_root_and_nested() {
        assert!(parse_json_bounded(r#"{"x":1,"x":2}"#).is_err());
        assert!(parse_json_bounded(r#"{"a":{"k":1,"k":2}}"#).is_err());
        assert!(parse_json_bounded(r#"{"a":1,"nested":{"a":2}}"#).is_ok());
    }

    #[test]
    fn enforces_all_default_and_custom_limits() {
        // Depth limit
        let depth_ok = format!("{}{}", "[".repeat(32), "]".repeat(32));
        let depth_err = format!("{}{}", "[".repeat(33), "]".repeat(33));
        assert!(parse_json_bounded(&depth_ok).is_ok());
        assert!(parse_json_bounded(&depth_err).is_err());

        // Node limit (custom small limit)
        let small_nodes = JsonLimits {
            max_nodes: 3,
            ..JsonLimits::DEFAULT
        };
        assert!(parse_json_with_limits("[1,2]", small_nodes).is_ok());
        assert!(parse_json_with_limits("[1,2,3]", small_nodes).is_err());

        // Object member limit
        let members_err = format!(
            "{{{}}}",
            (0..=JsonLimits::DEFAULT.max_object_members)
                .map(|i| format!("\"k{i}\":0"))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert!(parse_json_bounded(&members_err).is_err());

        // Array element limit
        let array_err = format!(
            "[{}]",
            vec!["0"; JsonLimits::DEFAULT.max_array_elements + 1].join(",")
        );
        assert!(parse_json_bounded(&array_err).is_err());

        // String byte limit: rejected by DEFAULT, accepted with raised limit
        let long_string = format!(
            "\"{}\"",
            "x".repeat(JsonLimits::DEFAULT.max_string_bytes + 1)
        );
        assert!(parse_json_bounded(&long_string).is_err());
        let raised_string = JsonLimits {
            max_string_bytes: JSON_MAX_INPUT_BYTES,
            ..JsonLimits::DEFAULT
        };
        assert!(parse_json_with_limits(&long_string, raised_string).is_ok());

        // Input byte limit
        assert!(parse_json_bounded(&" ".repeat(JSON_MAX_INPUT_BYTES + 1)).is_err());
    }

    #[test]
    fn decodes_utf16_surrogate_pairs_and_rejects_unpaired_surrogates() {
        let parsed = parse_json_bounded(r#"{"emoji":"\uD83D\uDE00","bmp":"\u6d4b"}"#).unwrap();
        assert_eq!(json_string(json_object_field(&parsed, "emoji")), Some("😀"));
        assert_eq!(json_string(json_object_field(&parsed, "bmp")), Some("测"));
        assert!(parse_json_bounded(r#""\uD83D""#).is_err());
        assert!(parse_json_bounded(r#""\uD83D\u0041""#).is_err());
        assert!(parse_json_bounded(r#""\uDE00""#).is_err());
    }

    #[test]
    fn escapes_and_quotes_control_characters() {
        let input = "a\"b\\c\nd\re\tf\u{0000}\u{0008}\u{000c}\u{001f}";
        let escaped = json_escape(input);
        assert_eq!(escaped, r#"a\"b\\c\nd\re\tf\u0000\u0008\u000c\u001f"#);
        let quoted = json_quote(input);
        assert_eq!(quoted, format!("\"{escaped}\""));
        assert_eq!(
            parse_json_bounded(&quoted).unwrap(),
            JsonValue::String(input.to_owned())
        );
    }

    #[test]
    fn rejects_non_finite_numbers_and_trailing_tokens() {
        assert!(parse_json_bounded(r#"{"x":NaN}"#).is_err());
        assert!(parse_json_bounded(r#"{"x":1e999}"#).is_err());
        assert!(parse_json_bounded(r#"{"x":1} trailing"#).is_err());
        assert!(parse_json_bytes_bounded(b"\xff\xfe").is_err());
    }

    #[test]
    fn accepts_rfc8259_whitespace_and_rejects_vt_and_ff() {
        let parsed = parse_json_bounded(" \t\r\n{ \t\"a\" \r\n: \t[ \n1 \r, \t2 \n] }\r\n ")
            .expect("RFC 8259 whitespace should be accepted");
        assert_eq!(
            json_object_field(&parsed, "a"),
            Some(&JsonValue::Array(vec![
                JsonValue::Number(1.0),
                JsonValue::Number(2.0),
            ]))
        );

        for invalid in [
            "\x0b{}",
            "\x0c{}",
            "{}\x0b",
            "{}\x0c",
            "{\x0b\"a\":1}",
            "{\x0c\"a\":1}",
            "{\"a\"\x0b:1}",
            "{\"a\"\x0c:1}",
            "{\"a\":\x0b1}",
            "{\"a\":\x0c1}",
            "[1,\x0b2]",
            "[1,\x0c2]",
            "[1\x0b]",
            "[1\x0c]",
        ] {
            assert!(
                parse_json_bounded(invalid).is_err(),
                "expected VT/FF whitespace input {invalid:?} to be rejected"
            );
        }
    }
}
