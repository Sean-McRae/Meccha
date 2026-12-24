//! The JavaScript bodies of browser-use 0.13.11,
//! byte-for-byte as the Python sources send them (indentation included).
//! `__NAME__` marks where the Python f-string interpolated a value; the
//! callers substitute exactly what the f-string produced.

/// Whether an element can take a click: in view, at rest, enabled and not
/// covered.
pub const READY: &str = include_str!("js/ready.js");
/// [A.1] `search_page` body (after the `var` parameter lines).
pub const SEARCH_PAGE_BODY: &str = include_str!("js/search_page_body.js");
/// [A.2] `find_elements` body.
pub const FIND_ELEMENTS_BODY: &str = include_str!("js/find_elements_body.js");
/// [B.1] occlusion check (`arguments[0]`, `arguments[1]` = x, y).
pub const OCCLUSION_CHECK: &str = include_str!("js/occlusion_check.js");
/// [B.2] `_clear_text_field` JS strategy.
pub const CLEAR_FIELD: &str = include_str!("js/clear_field.js");
/// [B.3] `_set_value_directly`; `__JSON_DUMPS_TEXT__` = `json.dumps(text)`.
pub const DIRECT_VALUE_SET: &str = include_str!("js/direct_value_set.js");
/// [B.4] `_trigger_framework_events`.
pub const FRAMEWORK_EVENTS: &str = include_str!("js/framework_events.js");
/// [B.5] concatenation retry (`function(newValue)`).
pub const CONCAT_RETRY: &str = include_str!("js/concat_retry.js");
/// [B.6] iframe scroll; `__PIXELS__` = `{pixels}`.
pub const IFRAME_SCROLL: &str = include_str!("js/iframe_scroll.js");
/// [B.7] scroll-to-text fallback; `__EVENT_TEXT__` = the raw text.
pub const SCROLL_TO_TEXT: &str = include_str!("js/scroll_to_text.js");
/// [B.8] ARIA combobox check.
pub const COMBOBOX_CHECK: &str = include_str!("js/combobox_check.js");
/// [B.9] dropdown options.
pub const DROPDOWN_OPTIONS: &str = include_str!("js/dropdown_options.js");
/// [B.10] expand an ARIA combobox.
pub const EXPAND_DROPDOWN: &str = include_str!("js/expand_dropdown.js");
/// [B.11] extract ARIA listbox options (`function(ariaControlsId)`).
pub const EXTRACT_OPTIONS: &str = include_str!("js/extract_options.js");
/// [B.12] collapse an ARIA combobox.
pub const COLLAPSE_DROPDOWN: &str = include_str!("js/collapse_dropdown.js");
/// [B.13] select an option (`function(targetText)`).
pub const SELECT_OPTION: &str = include_str!("js/select_option.js");
/// [B.14] click fallback for reverted selections (`function(optionIndex)`).
pub const CLICK_FALLBACK: &str = include_str!("js/click_fallback.js");
/// `highlight_interaction_element`'s overlay; `__JSON_DUMPS_RECT__`,
/// `__JSON_DUMPS_COLOR__`, `__DURATION_MS__`.
pub const HIGHLIGHT_INTERACTION: &str = include_str!("js/highlight_interaction.js");
