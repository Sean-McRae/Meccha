//! `write_file`, `replace_file`, `read_file` over the
//! session's browser-use `FileSystem` ([`crate::browser::actions::fs`]).

use super::{bu_action, spec};
use crate::browser::actions::common::BuResult;
use crate::browser::actions::fs::{py_splitlines, with_fs};
use crate::browser::actions::model::{Field, ParamModel, Ty};
use crate::browser::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};

const WRITE_DESC: &str = "Write content to a file. By default this OVERWRITES the entire file - use append=true to add to an existing file, or use replace_file for targeted edits within a file. FILENAME RULES: Use only letters, numbers, underscores, hyphens, dots, parentheses. Spaces are auto-converted to hyphens. SUPPORTED EXTENSIONS: .txt, .md, .json, .jsonl, .csv, .html, .xml, .pdf, .docx. For small images (.png, .gif, .jpg, .jpeg, .webp) \u{2014} e.g. a tiny file to upload \u{2014} set content to the base64 of a valid image (a 1x1 PNG is ~92 base64 chars); the bytes are decoded and written for you. CANNOT write other binary files (.mp4, .zip, etc.) and do not attempt to save screenshots as files. For PDF files, write content in markdown format and it will be auto-converted to PDF.";
const REPLACE_DESC: &str = "Replace specific text within a file by searching for old_str and replacing with new_str. Use this for targeted edits like updating todo checkboxes or modifying specific lines without rewriting the entire file.";
const READ_DESC: &str = "Read the complete content of a file. Use this to view file contents before editing or to retrieve data from files. Supports text files (txt, md, json, csv, jsonl), documents (pdf, docx), and images (jpg, png).";

const WRITE_PARAMS: &[ParamSpec] = &[
    spec("file_name", ParamKind::Str, false, None, ""),
    spec("content", ParamKind::Str, false, None, ""),
    spec("append", ParamKind::Bool, false, Some("false"), ""),
    spec("trailing_newline", ParamKind::Bool, false, Some("true"), ""),
    spec("leading_newline", ParamKind::Bool, false, Some("false"), ""),
];
const REPLACE_PARAMS: &[ParamSpec] = &[
    spec("file_name", ParamKind::Str, false, None, ""),
    spec("old_str", ParamKind::Str, false, None, ""),
    spec("new_str", ParamKind::Str, false, None, ""),
];
const READ_PARAMS: &[ParamSpec] = &[spec("file_name", ParamKind::Str, false, None, "")];

/// browser-use: write_file_Params (Type 2)
pub fn write_model() -> ParamModel {
    ParamModel::type2(
        "write_file",
        vec![
            Field::required("file_name", Ty::Str),
            Field::required("content", Ty::Str),
            Field::with_default("append", Ty::Bool, json!(false)),
            Field::with_default("trailing_newline", Ty::Bool, json!(true)),
            Field::with_default("leading_newline", Ty::Bool, json!(false)),
        ],
    )
}

/// browser-use: replace_file_Params (Type 2)
pub fn replace_model() -> ParamModel {
    ParamModel::type2(
        "replace_file",
        vec![
            Field::required("file_name", Ty::Str),
            Field::required("old_str", Ty::Str),
            Field::required("new_str", Ty::Str),
        ],
    )
}

/// browser-use: read_file_Params (Type 2)
pub fn read_model() -> ParamModel {
    ParamModel::type2("read_file", vec![Field::required("file_name", Ty::Str)])
}

bu_action!(WriteFile, "write_file", WRITE_DESC, WRITE_PARAMS, false, write_file);
bu_action!(ReplaceFile, "replace_file", REPLACE_DESC, REPLACE_PARAMS, false, replace_file);
bu_action!(ReadFile, "read_file", READ_DESC, READ_PARAMS, false, read_file);

fn s<'a>(p: &'a Map<String, Value>, k: &str) -> &'a str {
    p.get(k).and_then(Value::as_str).unwrap_or_default()
}

/// browser-use: Tools.write_file
async fn write_file(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let file_name = s(&p, "file_name").to_string();
    let mut content = s(&p, "content").to_string();
    if p.get("trailing_newline").and_then(Value::as_bool).unwrap_or(true) {
        content.push('\n');
    }
    if p.get("leading_newline").and_then(Value::as_bool).unwrap_or(false) {
        content.insert(0, '\n');
    }
    let append = p.get("append").and_then(Value::as_bool).unwrap_or(false);
    let result = with_fs(ctx, |fs| {
        if append {
            fs.append_file(&file_name, &content)
        } else {
            fs.write_file(&file_name, &content)
        }
    });
    Ok(ActionResult {
        extracted_content: Some(result.clone()),
        long_term_memory: Some(result),
        ..Default::default()
    })
}

/// browser-use: Tools.replace_file
async fn replace_file(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let result = with_fs(ctx, |fs| fs.replace_file_str(s(&p, "file_name"), s(&p, "old_str"), s(&p, "new_str")));
    Ok(ActionResult {
        extracted_content: Some(result.clone()),
        long_term_memory: Some(result),
        ..Default::default()
    })
}

/// The read_file memory: the whole text up to 1000 characters, else the
/// lines that fit plus `'{n} more lines...'`.
pub fn read_memory(result: &str) -> String {
    const MAX_MEMORY_SIZE: usize = 1000;
    if result.chars().count() <= MAX_MEMORY_SIZE {
        return result.to_string();
    }
    let lines = py_splitlines(result);
    let mut display = String::new();
    let mut display_len = 0;
    let mut count = 0;
    for line in &lines {
        let n = line.chars().count();
        if display_len + n < MAX_MEMORY_SIZE {
            display.push_str(line);
            display.push('\n');
            display_len += n + 1;
            count += 1;
        } else {
            break;
        }
    }
    let remaining = lines.len() - count;
    if remaining > 0 {
        format!("{display}{remaining} more lines...")
    } else {
        display
    }
}

/// browser-use: Tools.read_file
async fn read_file(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let file_name = s(&p, "file_name").to_string();
    let external = ctx.available_file_paths.contains(&file_name);
    let (result, images) = with_fs(ctx, |fs| fs.read_file_structured(&file_name, external));
    let memory = if images.as_ref().is_some_and(crate::browser::pyfmt::truthy) {
        format!("Read image file {file_name}")
    } else {
        read_memory(&result)
    };
    Ok(ActionResult {
        extracted_content: Some(result),
        long_term_memory: Some(memory),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_truncation() {
        assert_eq!(read_memory("short"), "short");
        let long: String = (0..300).map(|i| format!("line{i:03}\n")).collect();
        let m = read_memory(&long);
        // 7 chars + newline per line: 125 lines fit under 1000.
        assert!(m.ends_with("\nline124\n175 more lines..."), "{m}");
        assert!(m.starts_with("line000\nline001\n"));
    }
}
