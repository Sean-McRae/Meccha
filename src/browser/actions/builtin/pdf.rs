//! `save_as_pdf`: `Page.printToPDF` on the focused tab, saved
//! into the FileSystem's data dir with browser-use's naming rules.

use super::click::splitext;
use super::{bu_action, spec};
use crate::browser::actions::common::{focused_session, thousands, BuError, BuResult};
use crate::browser::actions::fs::{with_fs, FileSystem};
use crate::browser::actions::model::{param_f64, Field, ParamModel, Ty};
use crate::browser::actions::registry::{py_isspace, py_strip};
use crate::browser::traits::{ActionCtx, ActionResult, ParamKind, ParamSpec};
use base64::Engine as _;
use serde_json::{json, Map, Value};

const DESCRIPTION: &str = "Save the current page as a PDF file. Returns the file path of the saved PDF. Use this to capture the full page content (including content below the fold) as a printable document.";

const FILE_NAME_DESC: &str =
    "Output PDF filename (without path). Defaults to page title. Extension .pdf is added automatically if missing.";
const HEADER_DESC: &str = "Custom HTML for the page header. Inject values with spans using the classes date, title, url, pageNumber, totalPages (e.g. '<span class=\"title\"></span>'). Set an explicit font-size or the text renders invisibly. Only used when display_header_footer is True; defaults to showing the date.";
const FOOTER_DESC: &str = "Custom HTML for the page footer, same format as header_template. Only used when display_header_footer is True; defaults to showing the page URL and page numbers.";
const HF_DESC: &str = "Print page metadata into the margins, matching the browser Print dialog default: the date in the header and the page URL plus page numbers in the footer. Set to False for a clean PDF with no header/footer.";

const PARAMS: &[ParamSpec] = &[
    spec("file_name", ParamKind::Str, true, Some("null"), FILE_NAME_DESC),
    spec("print_background", ParamKind::Bool, false, Some("true"), "Include background graphics and colors"),
    spec("landscape", ParamKind::Bool, false, Some("false"), "Use landscape orientation"),
    spec("scale", ParamKind::Float, false, Some("1.0"), "Scale of the webpage rendering (0.1 to 2.0)"),
    spec("paper_format", ParamKind::Str, false, Some("\"Letter\""), "Paper size: Letter, Legal, A4, A3, or Tabloid"),
    spec("display_header_footer", ParamKind::Bool, false, Some("true"), HF_DESC),
    spec("header_template", ParamKind::Str, true, Some("null"), HEADER_DESC),
    spec("footer_template", ParamKind::Str, true, Some("null"), FOOTER_DESC),
];

/// browser-use: SaveAsPdfAction
pub fn model() -> ParamModel {
    ParamModel::type1(
        "SaveAsPdfAction",
        vec![
            Field::with_default("file_name", Ty::Str, Value::Null).nullable().desc(FILE_NAME_DESC),
            Field::with_default("print_background", Ty::Bool, json!(true)).desc(PARAMS[1].description),
            Field::with_default("landscape", Ty::Bool, json!(false)).desc(PARAMS[2].description),
            Field::with_default("scale", Ty::Float, json!(1.0))
                .ge(0.1, "0.1")
                .le(2.0, "2")
                .desc(PARAMS[3].description),
            Field::with_default("paper_format", Ty::Str, json!("Letter")).desc(PARAMS[4].description),
            Field::with_default("display_header_footer", Ty::Bool, json!(true)).desc(HF_DESC),
            Field::with_default("header_template", Ty::Str, Value::Null).nullable().desc(HEADER_DESC),
            Field::with_default("footer_template", Ty::Str, Value::Null).nullable().desc(FOOTER_DESC),
        ],
    )
}

bu_action!(SaveAsPdf, "save_as_pdf", DESCRIPTION, PARAMS, false, save_as_pdf);

/// browser-use: tools.service._DEFAULT_PDF_HEADER_TEMPLATE
pub const DEFAULT_PDF_HEADER_TEMPLATE: &str = "<div style=\"font-size:9px; color:#666; width:100%; padding:0 0.4in; box-sizing:border-box; text-align:right;\"><span class=\"date\"></span></div>";
/// browser-use: tools.service._DEFAULT_PDF_FOOTER_TEMPLATE
pub const DEFAULT_PDF_FOOTER_TEMPLATE: &str = "<div style=\"font-size:9px; color:#666; width:100%; padding:0 0.4in; box-sizing:border-box; display:flex; justify-content:space-between;\"><span class=\"url\" style=\"min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap;\"></span><span style=\"flex-shrink:0; padding-left:8px;\"><span class=\"pageNumber\"></span> / <span class=\"totalPages\"></span></span></div>";

/// `(paperWidth, paperHeight)` in inches as browser-use sends them.
fn paper_size(format: &str) -> (Value, Value) {
    match format.to_lowercase().as_str() {
        "legal" => (json!(8.5), json!(14)),
        "a4" => (json!(8.27), json!(11.69)),
        "a3" => (json!(11.69), json!(16.54)),
        "tabloid" => (json!(11), json!(17)),
        _ => (json!(8.5), json!(11)),
    }
}

/// browser-use: Tools.save_as_pdf
async fn save_as_pdf(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let (w, h) = paper_size(p["paper_format"].as_str().unwrap_or("Letter"));
    let (page, s) = focused_session(ctx).await?;
    let mut params = json!({
        "printBackground": p["print_background"].as_bool().unwrap_or(true),
        "landscape": p["landscape"].as_bool().unwrap_or(false),
        "scale": param_f64(&p, "scale").unwrap_or(1.0),
        "paperWidth": w,
        "paperHeight": h,
        "preferCSSPageSize": true,
    });
    if p["display_header_footer"].as_bool().unwrap_or(true) {
        let header = p.get("header_template").and_then(Value::as_str).unwrap_or(DEFAULT_PDF_HEADER_TEMPLATE);
        let footer = p.get("footer_template").and_then(Value::as_str).unwrap_or(DEFAULT_PDF_FOOTER_TEMPLATE);
        let o = params.as_object_mut().expect("object");
        o.insert("displayHeaderFooter".into(), json!(true));
        o.insert("headerTemplate".into(), json!(header));
        o.insert("footerTemplate".into(), json!(footer));
        o.insert("marginTop".into(), json!(0.5));
        o.insert("marginBottom".into(), json!(0.5));
        o.insert("marginLeft".into(), json!(0.4));
        o.insert("marginRight".into(), json!(0.4));
    }
    let r = match tokio::time::timeout(
        std::time::Duration::from_secs(30),
        s.send("Page.printToPDF", params),
    )
    .await
    {
        Ok(r) => r?,
        Err(_) => return Err(BuError::timeout("")),
    };
    let data = r.get("data").and_then(Value::as_str).filter(|d| !d.is_empty());
    let Some(data) = data else {
        return Err(BuError::py("AssertionError", "CDP Page.printToPDF returned no data"));
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| BuError::py("Error", e.to_string()))?;
    let mut file_name = match p.get("file_name").and_then(Value::as_str).filter(|f| !f.is_empty()) {
        Some(f) => f.to_string(),
        None => {
            let title = page.info().map(|t| t.title).unwrap_or_else(|| "Unknown page title".into());
            let safe: String = py_strip(
                &title
                    .chars()
                    .filter(|&c| c.is_alphanumeric() || c == '_' || py_isspace(c) || c == '-')
                    .collect::<String>(),
            )
            .chars()
            .take(50)
            .collect();
            if safe.is_empty() {
                "page".into()
            } else {
                safe
            }
        }
    };
    if !file_name.to_lowercase().ends_with(".pdf") {
        file_name = format!("{file_name}.pdf");
    }
    let mut file_name = FileSystem::sanitize_filename(&file_name);
    let dir = with_fs(ctx, |fs| fs.get_dir().to_path_buf());
    let mut file_path = dir.join(&file_name);
    if file_path.exists() {
        let (base, ext) = splitext(&file_name);
        let (base, ext) = (base.to_string(), ext.to_string());
        let mut n = 1;
        while dir.join(format!("{base} ({n}){ext}")).exists() {
            n += 1;
        }
        file_name = format!("{base} ({n}){ext}");
        file_path = dir.join(&file_name);
    }
    std::fs::write(&file_path, &bytes).map_err(|e| BuError::py("OSError", e.to_string()))?;
    let size = std::fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0);
    let msg = format!("Saved page as PDF: {file_name} ({} bytes)", thousands(size));
    let path_s = file_path.display().to_string();
    Ok(ActionResult {
        extracted_content: Some(msg.clone()),
        long_term_memory: Some(format!("{msg}. Full path: {path_s}")),
        attachments: vec![path_s],
        ..Default::default()
    })
}
