use serde_json::Value;

#[derive(Debug, Clone)]
pub struct Document {
    pub uri: String,
    pub language_id: String,
    pub version: i64,
    pub text: String,
}

impl Document {
    pub fn open(params: &Value) -> Option<Self> {
        let td = params.get("textDocument")?;
        Some(Self {
            uri: td.get("uri")?.as_str()?.to_string(),
            language_id: td
                .get("languageId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            version: td.get("version").and_then(Value::as_i64).unwrap_or(0),
            text: td
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        })
    }

    pub fn apply_did_change(&mut self, params: &Value) {
        if let Some(v) = params
            .pointer("/textDocument/version")
            .and_then(Value::as_i64)
        {
            self.version = v;
        }
        if let Some(changes) = params.get("contentChanges").and_then(Value::as_array) {
            self.text = apply_changes(&self.text, changes);
        }
    }
}

pub fn apply_changes(text: &str, changes: &[Value]) -> String {
    let mut current = text.to_string();
    for change in changes {
        let replacement = change.get("text").and_then(Value::as_str).unwrap_or("");
        if let Some(range) = change.get("range") {
            let (sl, sc) = position(range, "start");
            let (el, ec) = position(range, "end");
            let start = utf16_pos_to_byte(&current, sl, sc);
            let end = utf16_pos_to_byte(&current, el, ec).max(start);
            current.replace_range(start..end, replacement);
        } else {
            current = replacement.to_string();
        }
    }
    current
}

fn position(range: &Value, key: &str) -> (u32, u32) {
    let pos = range.get(key);
    let line = pos
        .and_then(|p| p.get("line"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let character = pos
        .and_then(|p| p.get("character"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    (line, character)
}

pub fn utf16_end_position(text: &str) -> (u32, u32) {
    let mut line = 0u32;
    let mut character = 0u32;
    for c in text.chars() {
        if c == '\n' {
            line += 1;
            character = 0;
        } else {
            character += c.len_utf16() as u32;
        }
    }
    (line, character)
}

pub fn utf16_pos_to_byte(text: &str, line: u32, character: u32) -> usize {
    let mut cur_line = 0u32;
    let mut idx = 0usize;
    if line > 0 {
        for (i, c) in text.char_indices() {
            idx = i + c.len_utf8();
            if c == '\n' {
                cur_line += 1;
                if cur_line == line {
                    break;
                }
            }
        }
        if cur_line != line {
            return text.len();
        }
    }
    let rest = &text[idx..];
    let mut utf16 = 0u32;
    for (i, c) in rest.char_indices() {
        if c == '\n' {
            return idx + i;
        }
        if utf16 >= character {
            return idx + i;
        }
        utf16 += c.len_utf16() as u32;
    }
    text.len()
}

/// 光标处标识符（ASCII 字母数字和下划线）。`partial` 为 true 时只取光标左侧，供补全前缀。
pub fn ident_at(text: &str, line: u32, character: u32, partial: bool) -> Option<String> {
    let byte = utf16_pos_to_byte(text, line, character);
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut i = byte.min(bytes.len());
    if i > 0 && (i == bytes.len() || !is_ident_byte(bytes[i])) {
        i -= 1;
    }
    if i >= bytes.len() || !is_ident_byte(bytes[i]) {
        return None;
    }
    let mut start = i;
    while start > 0 && is_ident_byte(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = i + 1;
    if !partial {
        while end < bytes.len() && is_ident_byte(bytes[end]) {
            end += 1;
        }
    }
    let s = std::str::from_utf8(&bytes[start..end]).ok()?;
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn incremental_ascii() {
        let text = "hello world";
        let next = apply_changes(
            text,
            &[
                json!({"range": {"start": {"line": 0, "character": 6}, "end": {"line": 0, "character": 11}}, "text": "lspmux"}),
            ],
        );
        assert_eq!(next, "hello lspmux");
    }

    #[test]
    fn utf16_emoji() {
        // 😀 is two UTF-16 units
        let text = "a😀b";
        let start = utf16_pos_to_byte(text, 0, 1);
        let end = utf16_pos_to_byte(text, 0, 3);
        assert_eq!(&text[start..end], "😀");
    }

    #[test]
    fn full_replace() {
        let next = apply_changes("old", &[json!({"text": "new"})]);
        assert_eq!(next, "new");
    }

    #[test]
    fn ident_full_and_partial() {
        assert_eq!(
            ident_at("hello_world", 0, 3, false).as_deref(),
            Some("hello_world")
        );
        assert_eq!(
            ident_at("hello_world", 0, 4, true).as_deref(),
            Some("hello")
        );
        assert_eq!(ident_at("  foo  ", 0, 2, false).as_deref(), Some("foo"));
        assert_eq!(ident_at("   ", 0, 1, false), None);
    }

    #[test]
    fn utf16_end_counts_lines() {
        assert_eq!(utf16_end_position(""), (0, 0));
        assert_eq!(utf16_end_position("ab"), (0, 2));
        assert_eq!(utf16_end_position("ab\n"), (1, 0));
        assert_eq!(utf16_end_position("a😀"), (0, 3));
    }
}
