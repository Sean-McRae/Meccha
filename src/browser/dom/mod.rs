//! WP1 Indexed DOM (spec Part E; Part B §2-§4; Part C §5). Builds the
//! numbered element list of GET /state and implements `traits::IndexSource`.
//!
//! The pipeline, in browser-use 0.13.11's order:
//!
//! 1. [`collect`]: the CDP trees of one target (`DOM.getDocument` pierce,
//!    `DOMSnapshot.captureSnapshot`, AX trees of every frame, layout metrics,
//!    JS click listeners), plus `get_all_frames` for the OOPIF fan-out.
//! 2. [`snapshot`]: backend node id -> layout/style data.
//! 3. [`tree`]: the enhanced DOM tree (an arena of [`tree::DomNode`]), with
//!    [`visibility`] per node and cross-origin iframes recursed into.
//! 4. [`filter`]: simplified tree, compound components, optimisation and
//!    bounding-box propagation; [`paint_order`]: occlusion.
//! 5. [`selector_map`]: index assignment and `*` marks, the cached selector
//!    map ([`DomState`], the [`IndexSource`](super::traits::IndexSource)).
//! 6. [`serialize`]: the exact text format.
//! 7. [`pyris_index`]: Pyris's GET /state (synthetic cross-origin and pointer
//!    indices), [`lite`] (`?lite=1`) and [`softblock`].

pub mod clickable;
pub mod collect;
pub mod filter;
pub mod lite;
pub mod paint_order;
pub mod pyris_index;
pub mod selector_map;
pub mod serialize;
pub mod snapshot;
pub mod softblock;
pub mod tree;
pub mod visibility;

pub use pyris_index::register;
pub use selector_map::{index_source, DomState};

/// Python `str` semantics the port relies on, where Rust's differ.
pub mod py {
    use crate::browser::pyfmt;
    use serde_json::Value;

    /// `str.isspace()` for one character: Unicode White_Space plus the
    /// information separators U+001C..U+001F, which Python counts and Rust
    /// does not.
    pub fn is_space(c: char) -> bool {
        c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
    }

    /// `s.strip()`.
    pub fn strip(s: &str) -> &str {
        s.trim_matches(is_space)
    }

    /// `s.split()` (no separator: runs of whitespace, no empty parts).
    pub fn split(s: &str) -> Vec<&str> {
        s.split(is_space).filter(|p| !p.is_empty()).collect()
    }

    /// `len(s)` in code points.
    pub fn len(s: &str) -> usize {
        s.chars().count()
    }

    /// `s[:n]`.
    pub fn head(s: &str, n: usize) -> String {
        pyfmt::py_trunc_chars(s, n)
    }

    /// `s.lower()`.
    pub fn lower(s: &str) -> String {
        s.to_lowercase()
    }

    /// `str.isdigit()`: non-empty, every character a decimal or other digit
    /// (Numeric_Type Decimal/Digit). Rust's `is_numeric` also admits
    /// Numeric_Type=Numeric (fractions, Roman numerals, CJK numerals); the
    /// common ones are excluded here.
    pub fn isdigit(s: &str) -> bool {
        !s.is_empty()
            && s.chars().all(|c| {
                c.is_ascii_digit()
                    || (c.is_numeric()
                        && !matches!(c,
                            '\u{bc}'..='\u{be}'
                            | '\u{2150}'..='\u{2182}'
                            | '\u{2185}'..='\u{218b}'
                            | '\u{3007}'
                            | '\u{3021}'..='\u{3029}'
                            | '\u{3038}'..='\u{303a}'
                            | '\u{4e00}'..='\u{9fff}'))
            })
    }

    /// `str.isupper()`: at least one cased character and no lower-case one.
    pub fn isupper(s: &str) -> bool {
        s.chars().any(char::is_uppercase) && !s.chars().any(char::is_lowercase)
    }

    /// `float(s)`; `None` where Python raises `ValueError`.
    pub fn float(s: &str) -> Option<f64> {
        pyfmt::py_float(&Value::String(s.to_string()))
    }

    /// `f'{x:.{digits}f}'` (round half to even on the exact binary value).
    pub fn fixed(x: f64, digits: u32) -> String {
        format!("{:.*}", digits as usize, pyfmt::py_round(x, digits))
    }

    /// `str(x)` of a float.
    pub fn float_str(x: f64) -> String {
        pyfmt::py_float_str(x)
    }

    /// `str(v)` of a JSON-decoded value (`True`, `5`, `2.5`, text as is).
    pub fn str_of(v: &Value) -> String {
        pyfmt::py_str(v)
    }

    /// Python truthiness of a JSON-decoded value.
    pub fn truthy(v: &Value) -> bool {
        pyfmt::truthy(v)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn strip_and_split_follow_python() {
            assert_eq!(strip("\u{1c} a b \u{a0}"), "a b");
            assert_eq!(split(" a\t b\u{1f}c "), vec!["a", "b", "c"]);
            assert_eq!(len("é😀"), 2);
        }

        #[test]
        fn digit_and_upper() {
            assert!(isdigit("0123"));
            assert!(isdigit("²"));
            assert!(!isdigit(""));
            assert!(!isdigit("½"));
            assert!(!isdigit("1.5"));
            assert!(isupper("US"));
            assert!(isupper("A1"));
            assert!(!isupper("Us"));
            assert!(!isupper("12"));
        }

        #[test]
        fn fixed_rounds_half_even() {
            assert_eq!(fixed(2.5, 0), "2");
            assert_eq!(fixed(3.5, 0), "4");
            assert_eq!(fixed(0.25, 1), "0.2");
            assert_eq!(fixed(2.0, 1), "2.0");
            assert_eq!(float("  1e3 "), Some(1000.0));
            assert_eq!(float("abc"), None);
        }
    }
}
