//! xtask 仅依赖标准库：这里放一个最小 JSON 解析/转义工具，供 benchmark
//! 结果校验与 guard report.json 使用。只实现当前需要的类型。

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

impl Json {
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Self::Array(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&BTreeMap<String, Json>> {
        match self {
            Self::Object(v) => Some(v),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        self.as_object().and_then(|o| o.get(key))
    }

    pub fn pointer(&self, pointer: &str) -> Option<&Json> {
        let mut cur = self;
        for part in pointer.trim_start_matches('/').split('/') {
            if part.is_empty() {
                continue;
            }
            cur = match cur {
                Self::Object(map) => map.get(part)?,
                Self::Array(arr) => arr.get(part.parse::<usize>().ok()?)?,
                _ => return None,
            };
        }
        Some(cur)
    }
}

pub fn parse(input: &str) -> Result<Json, String> {
    let bytes = input.as_bytes();
    let mut pos = 0usize;
    let value = parse_value(bytes, &mut pos)?;
    skip_ws(bytes, &mut pos);
    if pos != bytes.len() {
        return Err(format!("JSON 末尾有多余内容（字节 {pos}）"));
    }
    Ok(value)
}

fn skip_ws(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && matches!(bytes[*pos], b' ' | b'\n' | b'\r' | b'\t') {
        *pos += 1;
    }
}

fn parse_value(bytes: &[u8], pos: &mut usize) -> Result<Json, String> {
    skip_ws(bytes, pos);
    let Some(&b) = bytes.get(*pos) else {
        return Err("JSON 意外结束".into());
    };
    match b {
        b'{' => {
            *pos += 1;
            let mut map = BTreeMap::new();
            skip_ws(bytes, pos);
            if bytes.get(*pos) == Some(&b'}') {
                *pos += 1;
                return Ok(Json::Object(map));
            }
            loop {
                skip_ws(bytes, pos);
                if bytes.get(*pos) != Some(&b'"') {
                    return Err(format!("JSON object key 必须是字符串（字节 {pos}）"));
                }
                let key = parse_string(bytes, pos)?;
                skip_ws(bytes, pos);
                if bytes.get(*pos) != Some(&b':') {
                    return Err(format!("JSON object 缺少 ':'（字节 {pos}）"));
                }
                *pos += 1;
                let value = parse_value(bytes, pos)?;
                map.insert(key, value);
                skip_ws(bytes, pos);
                match bytes.get(*pos) {
                    Some(b',') => *pos += 1,
                    Some(b'}') => {
                        *pos += 1;
                        break;
                    }
                    _ => return Err(format!("JSON object 缺少 ',' 或 '}}'（字节 {pos}）")),
                }
            }
            Ok(Json::Object(map))
        }
        b'[' => {
            *pos += 1;
            let mut arr = Vec::new();
            skip_ws(bytes, pos);
            if bytes.get(*pos) == Some(&b']') {
                *pos += 1;
                return Ok(Json::Array(arr));
            }
            loop {
                arr.push(parse_value(bytes, pos)?);
                skip_ws(bytes, pos);
                match bytes.get(*pos) {
                    Some(b',') => *pos += 1,
                    Some(b']') => {
                        *pos += 1;
                        break;
                    }
                    _ => return Err(format!("JSON array 缺少 ',' 或 ']'（字节 {pos}）")),
                }
            }
            Ok(Json::Array(arr))
        }
        b'"' => parse_string(bytes, pos).map(Json::String),
        b't' => literal(bytes, pos, b"true", Json::Bool(true)),
        b'f' => literal(bytes, pos, b"false", Json::Bool(false)),
        b'n' => literal(bytes, pos, b"null", Json::Null),
        b'-' | b'0'..=b'9' => parse_number(bytes, pos),
        c => Err(format!("JSON 非法字符 {:?}（字节 {pos}）", c as char)),
    }
}

fn literal(bytes: &[u8], pos: &mut usize, text: &[u8], value: Json) -> Result<Json, String> {
    if bytes[*pos..].starts_with(text) {
        *pos += text.len();
        Ok(value)
    } else {
        Err(format!("JSON 期望 {}", String::from_utf8_lossy(text)))
    }
}

fn parse_string(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    *pos += 1;
    let mut out: Vec<u8> = Vec::new();
    while *pos < bytes.len() {
        let b = bytes[*pos];
        *pos += 1;
        match b {
            b'"' => {
                return String::from_utf8(out).map_err(|e| format!("JSON 字符串非法 UTF-8: {e}"));
            }
            b'\\' => {
                let Some(&esc) = bytes.get(*pos) else {
                    return Err("JSON 字符串转义不完整".into());
                };
                *pos += 1;
                match esc {
                    b'"' => out.push(b'"'),
                    b'\\' => out.push(b'\\'),
                    b'/' => out.push(b'/'),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'u' => {
                        let hex = bytes
                            .get(*pos..*pos + 4)
                            .ok_or_else(|| "JSON \\u 转义不完整".to_string())?;
                        let hex = std::str::from_utf8(hex).map_err(|e| e.to_string())?;
                        let code = u32::from_str_radix(hex, 16).map_err(|e| e.to_string())?;
                        *pos += 4;
                        let ch = char::from_u32(code).unwrap_or('\u{fffd}');
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    }
                    other => return Err(format!("JSON 未知转义 \\{}", other as char)),
                }
            }
            _ => out.push(b),
        }
    }
    Err("JSON 字符串未闭合".into())
}

fn parse_number(bytes: &[u8], pos: &mut usize) -> Result<Json, String> {
    let start = *pos;
    if bytes.get(*pos) == Some(&b'-') {
        *pos += 1;
    }
    while *pos < bytes.len() && bytes[*pos].is_ascii_digit() {
        *pos += 1;
    }
    if bytes.get(*pos) == Some(&b'.') {
        *pos += 1;
        while *pos < bytes.len() && bytes[*pos].is_ascii_digit() {
            *pos += 1;
        }
    }
    if matches!(bytes.get(*pos), Some(b'e' | b'E')) {
        *pos += 1;
        if matches!(bytes.get(*pos), Some(b'+' | b'-')) {
            *pos += 1;
        }
        while *pos < bytes.len() && bytes[*pos].is_ascii_digit() {
            *pos += 1;
        }
    }
    let text = std::str::from_utf8(&bytes[start..*pos]).map_err(|e| e.to_string())?;
    let value: f64 = text
        .parse()
        .map_err(|e| format!("JSON 数字 {text:?} 解析失败: {e}"))?;
    Ok(Json::Number(value))
}

/// 给 report.json 用的字符串转义（不含两端引号）。
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_benchmark_json_with_utf8_and_escapes() {
        let text = r#"{"ok":true,"workload_ok":false,"note":"中文\n","cases":[{"case":"a","workload":{"stats_rescan_notes":0}}]}"#;
        let json = parse(text).expect("json");
        assert_eq!(json.get("ok").and_then(Json::as_bool), Some(true));
        assert_eq!(json.get("workload_ok").and_then(Json::as_bool), Some(false));
        assert_eq!(json.get("note").and_then(Json::as_str), Some("中文\n"));
        let arr = json.get("cases").and_then(Json::as_array).expect("cases");
        assert_eq!(
            arr[0]
                .pointer("/workload/stats_rescan_notes")
                .and_then(Json::as_f64),
            Some(0.0)
        );
    }
}
