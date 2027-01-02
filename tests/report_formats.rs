// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2027 Witold Kaminski

#![cfg(unix)]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "build-wrapper-formats-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
    fn put(&self, name: &str, content: &str) {
        fs::write(self.0.join(name), content).unwrap();
    }
    fn run(&self, format: &str, extra: &[&str], code: i32) -> Output {
        let output = Command::new(env!("CARGO_BIN_EXE_build-wrapper"))
            .current_dir(&self.0)
            .args([format, "--environment", "native"])
            .args(extra)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        output
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cli_reports_have_equivalent_json_lua_and_xml_diagnostics() {
    let f = Fixture::new();
    f.put("main.go", "");
    let message = "bad <&> \"quote\" \\ slash 'single' ✓";
    // A real control byte cannot be represented directly in XML 1.0.
    f.put("errors", &format!("main.go:4:2: {message}\n\u{0}9\r\n"));
    f.put("commands.json", r#"{"build":{"program":"/bin/sh","args":["-c","cat errors >&2; exit 1"],"env":{"BAD:KEY":"A&B"}}}"#);
    let args = ["--commands", "commands.json", "--erroronly"];
    let json = f.run("--json", &args, 1);
    let lua = f.run("--lua", &args, 1);
    let xml = f.run("--xml", &args, 1);
    fs::write(f.0.join("report.json"), &json.stdout).unwrap();
    fs::write(f.0.join("report.lua"), &lua.stdout).unwrap();
    fs::write(f.0.join("report.xml"), &xml.stdout).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["stages"][1]["diagnostics"][0]["message"], message);
    assert_eq!(value["stages"][1]["diagnostics"][0]["language"], "go");
    let lua_text = std::str::from_utf8(&lua.stdout).unwrap();
    assert!(lua_text.starts_with("return {"));
    assert_eq!(lua_text.lines().count(), 1);
    let xml_text = std::str::from_utf8(&xml.stdout).unwrap();
    assert!(xml_text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?><report"));
    assert!(xml_text.contains("encoding=\"hex-utf8\""), "{xml_text}");

    // Decode using Python's standard XML parser, reconstructing the exact
    // JSON values. Only execution durations can differ between invocations.
    f.put(
        "check_xml.py",
        r#"
import json, xml.etree.ElementTree as ET
def text(node, value):
    if node.get("encoding") == "hex-utf8":
        return bytes.fromhex(value).decode("utf-8")
    return value
def key(node):
    name = node.get("key", node.tag)
    return bytes.fromhex(name).decode("utf-8") if node.get("key_encoding") == "hex-utf8" else name
def decode(node):
    t = node.get("type")
    if t == "object": return {key(child): decode(child) for child in node}
    if t == "array": return [decode(child) for child in node]
    if t == "null": return None
    if t == "boolean": return node.text == "true"
    if t == "number": return json.loads(node.text)
    assert t == "string", t
    return text(node, node.text or "")
def stable(report):
    for stage in report["stages"]:
        stage.pop("duration_ms")
    return report
with open("report.json", encoding="utf-8") as file:
    assert stable(json.load(file)) == stable(decode(ET.parse("report.xml").getroot()))
"#,
    );
    let python = Command::new("python3")
        .current_dir(&f.0)
        .arg("check_xml.py")
        .output()
        .unwrap();
    assert!(python.status.success(), "{python:?}");

    // A genuine Lua interpreter loads the emitted chunk as editor tooling
    // would. texlua is a useful local fallback to the ordinary lua binary.
    let lua_program = ["lua", "lua5.4", "texlua"].into_iter().find(|program| {
        Command::new(program)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
            || Command::new(program)
                .arg("-v")
                .output()
                .is_ok_and(|o| o.status.success())
    });
    if let Some(program) = lua_program {
        f.put(
            "check.lua",
            r#"
local report = assert(loadfile("report.lua"))()
local stage = report.stages[2]
assert(stage.stage == "build" and stage.status == "failed" and stage.exit_code == 1)
local d = stage.diagnostics[1]
assert(d.language == "go" and d.compiler == "go" and d.line == 4 and d.column == 2)
assert(d.message == [=[bad <&> "quote" \ slash 'single' ✓]=])
assert(d.code == nil and #d.backtrace == 0)
assert(stage.stderr:find(string.char(0) .. "9\r\n", 1, true))
assert(stage.command.env["BAD:KEY"] == "A&B")
"#,
        );
        let output = Command::new(program)
            .current_dir(&f.0)
            .arg("check.lua")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    } else {
        assert!(
            std::env::var_os("REPORT_FORMAT_E2E_REQUIRED").is_none(),
            "Lua interpreter required"
        );
        eprintln!("SKIP actual Lua interpreter");
    }

    // Standard Java XPath/JAXP needs no third-party parser or custom library.
    if Command::new("java")
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        f.put("Check.java", r#"
import javax.xml.parsers.DocumentBuilderFactory;
import javax.xml.xpath.XPathFactory;
import java.io.File;
class Check {
    public static void main(String[] args) throws Exception {
        var doc = DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(new File("report.xml"));
        var xp = XPathFactory.newInstance().newXPath();
        var path = "/report/stages/item[stage='build']/diagnostics/item";
        if (!xp.evaluate(path + "/language", doc).equals("go")
            || !xp.evaluate(path + "/line", doc).equals("4")
            || !xp.evaluate(path + "/column", doc).equals("2")
            || !xp.evaluate(path + "/message", doc).equals("bad <&> \"quote\" \\ slash 'single' ✓")
            || !xp.evaluate(path + "/code/@type", doc).equals("null"))
            throw new AssertionError("Unexpected XML diagnostics");
    }
}
"#);
        let output = Command::new("java")
            .current_dir(&f.0)
            .arg("Check.java")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    } else {
        assert!(
            std::env::var_os("REPORT_FORMAT_E2E_REQUIRED").is_none(),
            "Java runtime required"
        );
        eprintln!("SKIP actual Java XML parser");
    }
}

#[test]
fn structured_formats_cover_help_errors_and_reject_mixed_flags() {
    let f = Fixture::new();
    let lua = f.run("--lua", &["--help"], 0);
    assert!(String::from_utf8_lossy(&lua.stdout).starts_with("return {"));
    let xml = f.run("--xml", &["--unknown-option"], 2);
    let xml = String::from_utf8_lossy(&xml.stdout);
    assert!(xml.contains("<error type=\"string\">unknown argument: --unknown-option"));
    for flags in [["--json", "--lua"], ["--lua", "--xml"], ["--xml", "--json"]] {
        let out = f.run(flags[0], &[flags[1]], 2);
        assert!(String::from_utf8_lossy(&out.stdout).contains("select only one report format"));
    }
}
