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
}
