//! HTML 里的 `<script>` / `<style>` 切分。
//!
//! 和 vscode-html 一样：区域外的字符换成空格，换行保留。
//! 切出来的文档和原 HTML 行列号对齐，诊断和补全不用再换算位置。

use crate::document::utf16_pos_to_byte;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionKind {
    Javascript,
    Css,
    Html,
}

struct Region {
    kind: RegionKind,
    start: usize,
    end: usize,
}

pub fn region_at(text: &str, line: u32, character: u32) -> RegionKind {
    let offset = utf16_pos_to_byte(text, line, character);
    for region in scan(text) {
        if region.start <= offset && offset < region.end {
            return region.kind;
        }
    }
    RegionKind::Html
}

/// 把 HTML 收成一份只剩目标语言内容的文档，长度和换行与原文一致。
pub fn embedded_text(text: &str, kind: RegionKind) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for region in scan(text) {
        if region.kind != kind {
            continue;
        }
        blank(&text[cursor..region.start], &mut out);
        out.push_str(&text[region.start..region.end]);
        cursor = region.end;
    }
    blank(&text[cursor..], &mut out);
    out
}

pub fn server_covers(server: &str, kind: RegionKind) -> bool {
    match server {
        "typescript" => kind == RegionKind::Javascript,
        "vscode-css" => kind == RegionKind::Css,
        "vscode-html" => true,
        _ => true,
    }
}

fn scan(text: &str) -> Vec<Region> {
    let mut regions = Vec::new();
    let lower = text.to_ascii_lowercase();
    let mut i = 0;
    while i < lower.len() {
        let script = lower[i..].find("<script");
        let style = lower[i..].find("<style");
        let (rel, kind) = match (script, style) {
            (Some(s), Some(t)) if s <= t => (s, RegionKind::Javascript),
            (Some(_), Some(t)) => (t, RegionKind::Css),
            (Some(s), None) => (s, RegionKind::Javascript),
            (None, Some(t)) => (t, RegionKind::Css),
            (None, None) => break,
        };
        let tag_at = i + rel;
        let name_len = if kind == RegionKind::Javascript { 7 } else { 6 };
        if !tag_boundary(&lower, tag_at + name_len) {
            i = tag_at + name_len;
            continue;
        }
        let Some(gt) = find_gt(&text[tag_at..]) else {
            break;
        };
        let open_end = tag_at + gt + 1;
        let open_tag = &text[tag_at..open_end];
        let close = match kind {
            RegionKind::Javascript => "</script>",
            RegionKind::Css => "</style>",
            RegionKind::Html => unreachable!(),
        };
        let keep = match kind {
            RegionKind::Javascript => script_is_javascript(open_tag),
            RegionKind::Css => true,
            RegionKind::Html => false,
        };
        if open_tag.trim_end().ends_with("/>") {
            i = open_end;
            continue;
        }
        let Some(body_rel) = lower[open_end..].find(close) else {
            break;
        };
        let body_end = open_end + body_rel;
        if keep && body_end >= open_end {
            regions.push(Region {
                kind,
                start: open_end,
                end: body_end,
            });
        }
        i = body_end + close.len();
    }
    regions
}

fn tag_boundary(lower: &str, at: usize) -> bool {
    match lower.as_bytes().get(at) {
        Some(b) if b.is_ascii_alphanumeric() => false,
        _ => true,
    }
}

fn find_gt(tag: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (i, c) in tag.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '>' => return Some(i),
            None => {}
        }
    }
    None
}

fn script_is_javascript(open_tag: &str) -> bool {
    let lower = open_tag.to_ascii_lowercase();
    let Some(idx) = lower.find("type") else {
        return true;
    };
    let after_name = &lower[idx + 4..];
    let Some(eq) = after_name.find('=') else {
        return true;
    };
    if after_name[..eq].chars().any(|c| !c.is_whitespace()) {
        return true;
    }
    let mut value = after_name[eq + 1..].trim_start();
    if let Some(rest) = value.strip_prefix('"').or_else(|| value.strip_prefix('\'')) {
        value = rest.split(['"', '\'']).next().unwrap_or("");
    } else {
        value = value
            .split(|c: char| c.is_whitespace() || c == '>')
            .next()
            .unwrap_or("");
    }
    value.is_empty()
        || matches!(
            value,
            "module"
                | "text/javascript"
                | "application/javascript"
                | "text/ecmascript"
                | "application/ecmascript"
                | "text/babel"
        )
}

fn blank(text: &str, out: &mut String) {
    for c in text.chars() {
        if c == '\n' || c == '\r' {
            out.push(c);
        } else if (c as u32) > 0xFFFF {
            out.push(' ');
            out.push(' ');
        } else {
            out.push(' ');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: &str =
        "<html>\n<script>\n  console.log(hello)\n</script>\n<style>\n  #a{}\n</style>\n</html>\n";

    #[test]
    fn javascript_slice_keeps_lines() {
        let embedded = embedded_text(HTML, RegionKind::Javascript);
        assert_eq!(embedded.lines().count(), HTML.lines().count());
        assert!(embedded.contains("console.log(hello)"));
        assert!(!embedded.contains("<script>"));
        assert!(!embedded.contains("#a{}"));
        let line = embedded.lines().nth(2).unwrap();
        assert!(line.contains("console.log(hello)"));
    }

    #[test]
    fn css_slice_keeps_selector_line() {
        let embedded = embedded_text(HTML, RegionKind::Css);
        assert!(embedded.contains("#a{}"));
        assert!(!embedded.contains("console.log"));
        assert!(embedded.lines().nth(5).unwrap().contains("#a{}"));
    }

    #[test]
    fn json_script_is_not_javascript() {
        let html =
            "<script type=\"application/json\">{\"a\":1}</script>\n<script>\nhello\n</script>\n";
        let embedded = embedded_text(html, RegionKind::Javascript);
        assert!(!embedded.contains("{\"a\":1}"));
        assert!(embedded.contains("hello"));
    }

    #[test]
    fn region_at_points_inside_script() {
        assert_eq!(region_at(HTML, 2, 4), RegionKind::Javascript);
        assert_eq!(region_at(HTML, 5, 3), RegionKind::Css);
        assert_eq!(region_at(HTML, 0, 1), RegionKind::Html);
    }
}
