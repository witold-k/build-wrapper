// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2027 Witold Kaminski

//! Alternate encodings of the same serialized report, with no runtime parser
//! dependencies. The CLI assembles the report before selecting an encoding.
use serde_json::Value;
use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReportFormat {
    Json,
    Lua,
    Xml,
}

impl ReportFormat {
    pub(super) fn from_flag(flag: &str) -> Option<Self> {
        match flag {
            "--json" => Some(Self::Json),
            "--lua" => Some(Self::Lua),
            "--xml" => Some(Self::Xml),
            _ => None,
        }
    }

    pub(super) fn encode(self, value: &Value) -> String {
        match self {
            Self::Json => serde_json::to_string(value).expect("JSON value serializes"),
            Self::Lua => {
                let mut out = String::from("return ");
                lua(value, &mut out);
                out
            }
            Self::Xml => {
                let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
                xml("report", None, value, &mut out);
                out
            }
        }
    }
}

fn lua_string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                // Three-digit decimal escapes are compatible with Lua 5.1+
                // (including LuaJIT) and cannot consume following digits.
                for byte in c.encode_utf8(&mut [0; 4]).as_bytes() {
                    let _ = write!(out, "\\{byte:03}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn lua(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("nil"),
        Value::Bool(v) => out.push_str(if *v { "true" } else { "false" }),
        Value::Number(v) => out.push_str(&v.to_string()),
        Value::String(v) => lua_string(v, out),
        Value::Array(values) => {
            out.push('{');
            for (index, value) in values.iter().enumerate() {
                let _ = write!(out, "[{}]=", index + 1);
                lua(value, out);
                out.push(',');
            }
            out.push('}');
        }
        Value::Object(fields) => {
            out.push('{');
            for (key, value) in fields {
                out.push('[');
                lua_string(key, out);
                out.push_str("]=");
                lua(value, out);
                out.push(',');
            }
            out.push('}');
        }
    }
}

fn xml_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')
}

fn xml_escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Preserve attribute whitespace and CR even after XML normalization.
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
}

fn hex_utf8(text: &str, out: &mut String) {
    for byte in text.as_bytes() {
        let _ = write!(out, "{byte:02x}");
    }
}

fn xml(name: &str, key: Option<&str>, value: &Value, out: &mut String) {
    let _ = write!(out, "<{name}");
    if let Some(key) = key {
        out.push_str(" key=\"");
        if key.chars().all(xml_char) {
            xml_escape(key, out);
            out.push('"');
        } else {
            hex_utf8(key, out);
            out.push_str("\" key_encoding=\"hex-utf8\"");
        }
    }
    let kind = match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    };
    let _ = write!(out, " type=\"{kind}\"");
    // XML 1.0 cannot contain arbitrary control characters. Preserve those
    // exceptional strings as reversible UTF-8 bytes rather than invalid XML.
    let encoded = matches!(value, Value::String(text) if !text.chars().all(xml_char));
    if encoded {
        out.push_str(" encoding=\"hex-utf8\"");
    }
    if value.is_null() {
        out.push_str("/>");
        return;
    }
    out.push('>');
    match value {
        Value::Null => unreachable!(),
        Value::Bool(v) => out.push_str(if *v { "true" } else { "false" }),
        Value::Number(v) => out.push_str(&v.to_string()),
        Value::String(v) if encoded => hex_utf8(v, out),
        Value::String(v) => xml_escape(v, out),
        Value::Array(values) => {
            for value in values {
                xml("item", None, value, out);
            }
        }
        Value::Object(fields) => {
            for (key, value) in fields {
                if xml_name(key) {
                    xml(key, None, value, out);
                } else {
                    xml("field", Some(key), value, out);
                }
            }
        }
    }
    let _ = write!(out, "</{name}>");
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn encodings_preserve_types_and_escape_compiler_text() {
        let report = json!({"file": "a<&\">.go", "column": null, "line": 7,
            "message": "quote \" slash \\ newline\n\t\r", "nul": "\u{0}9",
            "notes": [true, "✓"], "arbitrary:key": "value", "bad\u{0}key": ""});
        let lua = ReportFormat::Lua.encode(&report);
        assert!(lua.starts_with("return {"));
        assert!(lua.contains(r#"["file"]="a<&\">.go""#), "{lua}");
        assert!(lua.contains(r#"["nul"]="\0009""#), "{lua}");
        assert!(lua.contains(r#"["column"]=nil"#), "{lua}");
        assert!(lua.contains(r#"["notes"]={[1]=true,[2]="✓",}"#), "{lua}");

        let xml = ReportFormat::Xml.encode(&report);
        assert!(
            xml.contains(r#"<file type="string">a&lt;&amp;&quot;&gt;.go</file>"#),
            "{xml}"
        );
        assert!(xml.contains(r#"<column type="null"/>"#), "{xml}");
        assert!(
            xml.contains(r#"<nul type="string" encoding="hex-utf8">0039</nul>"#),
            "{xml}"
        );
        assert!(
            xml.contains(r#"<field key="arbitrary:key" type="string">value</field>"#),
            "{xml}"
        );
        assert!(
            xml.contains(r#"<field key="626164006b6579" key_encoding="hex-utf8" type="string">"#),
            "{xml}"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&ReportFormat::Json.encode(&report)).unwrap(),
            report
        );
    }
}
