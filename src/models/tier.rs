//! Prompt and tool tiers sized to the window. At session start the fixed
//! prefix (system prompt plus tool schemas) is measured for each tier and
//! the largest tier that fits `limits.prefix_budget_pct` of the window is
//! chosen. Deferred tools stay reachable through ToolSearch. The tier is a
//! session constant: the prefix stays byte-identical for the cache.

use crate::provider::ToolDef;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TierSpec {
    pub name: String,
    /// Tools left out of the tool list until ToolSearch loads them.
    pub defer_tools: Vec<String>,
    /// Tools never left out: the core a model cannot work without.
    pub keep_tools: Vec<String>,
    /// Leave out every tool not in `keep_tools` (the smallest windows).
    pub keep_only: bool,
    /// Leave out any other tool whose definition, as this tier sends it,
    /// is estimated above this many tokens: heavy tools load on demand,
    /// whatever they are called and whenever they were added.
    pub defer_over_tokens: Option<usize>,
    /// System-prompt sections (`# Heading`) left out.
    pub drop_sections: Vec<String>,
    /// Tool descriptions cut to their first sentence.
    pub short_descriptions: bool,
    /// Parameter descriptions left out of tool schemas (names, types,
    /// enums and required fields stay).
    pub bare_schemas: bool,
}

impl TierSpec {
    /// A tool as this tier sends it.
    pub fn shape(&self, mut def: ToolDef) -> ToolDef {
        if self.short_descriptions {
            def.description = first_sentence(&def.description);
        }
        if self.bare_schemas {
            def.input_schema = bare_schema(&def.input_schema);
        }
        def
    }

    /// Whether this tier leaves `def` to ToolSearch.
    pub fn defers(&self, def: &ToolDef) -> bool {
        if self.keep_tools.contains(&def.name) || def.name == "ToolSearch" {
            return false;
        }
        if self.keep_only && !self.keep_tools.is_empty() {
            return true;
        }
        if self.defer_tools.contains(&def.name) {
            return true;
        }
        self.defer_over_tokens.is_some_and(|max| tool_tokens(&self.shape(def.clone())) > max)
    }
}

/// Estimated tokens of a tool definition as sent (name, description and
/// schema, plus the wrapper).
pub fn tool_tokens(def: &ToolDef) -> usize {
    (def.name.len() + def.description.len() + def.input_schema.to_string().len() + 40).div_ceil(4)
}

/// A JSON schema without its `description`, `title` and `examples`
/// keywords. Property names are kept even when one is called
/// `description`.
pub fn bare_schema(schema: &Value) -> Value {
    let Value::Object(map) = schema else { return schema.clone() };
    let mut out = Map::new();
    for (key, value) in map {
        match key.as_str() {
            "description" | "title" if value.is_string() => {}
            "examples" => {}
            "properties" | "patternProperties" | "$defs" | "definitions" => {
                let inner = match value {
                    Value::Object(props) => Value::Object(props.iter().map(|(name, s)| (name.clone(), bare_schema(s))).collect()),
                    other => other.clone(),
                };
                out.insert(key.clone(), inner);
            }
            "anyOf" | "oneOf" | "allOf" | "prefixItems" => {
                let inner = match value {
                    Value::Array(items) => Value::Array(items.iter().map(bare_schema).collect()),
                    other => other.clone(),
                };
                out.insert(key.clone(), inner);
            }
            "items" | "additionalProperties" | "not" | "contains" => {
                out.insert(key.clone(), bare_schema(value));
            }
            _ => {
                out.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(out)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TierChoice {
    pub spec: TierSpec,
    /// Estimated tokens of the fixed prefix at this tier.
    pub prefix_tokens: usize,
    pub budget_tokens: usize,
    /// The table, a user file or the config named the tier.
    pub forced: bool,
    /// Every tier measured: (name, prefix tokens).
    pub measured: Vec<(String, usize)>,
    /// The tools known at session start that this tier leaves to
    /// ToolSearch.
    pub deferred: Vec<String>,
}

impl TierChoice {
    pub fn name(&self) -> &str {
        &self.spec.name
    }

    pub fn defers(&self, tool: &str) -> bool {
        self.deferred.iter().any(|t| t == tool)
    }
}

/// Pick a tier. `tiers` run from the largest to the smallest; `forced`
/// names one (`auto` or unset chooses); `max_tier` caps the choice (a slow
/// model never gets the full prompt); `measure` returns a tier's prefix
/// tokens.
pub fn choose(
    tiers: &[TierSpec],
    forced: Option<&str>,
    max_tier: Option<&str>,
    budget_tokens: usize,
    measure: impl Fn(&TierSpec) -> usize,
) -> TierChoice {
    let measured: Vec<(String, usize)> = tiers.iter().map(|t| (t.name.clone(), measure(t))).collect();
    let pick = |index: usize, forced: bool| TierChoice {
        spec: tiers[index].clone(),
        prefix_tokens: measured[index].1,
        budget_tokens,
        forced,
        measured: measured.clone(),
        deferred: Vec::new(),
    };
    if tiers.is_empty() {
        return TierChoice { budget_tokens, ..TierChoice::default() };
    }
    if let Some(name) = forced.filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case("auto")) {
        if let Some(index) = tiers.iter().position(|t| t.name.eq_ignore_ascii_case(name)) {
            return pick(index, true);
        }
    }
    let start = max_tier.and_then(|m| tiers.iter().position(|t| t.name.eq_ignore_ascii_case(m))).unwrap_or(0);
    for index in start..tiers.len() {
        if measured[index].1 <= budget_tokens {
            return pick(index, false);
        }
    }
    pick(tiers.len() - 1, false)
}

/// The system prompt without the tier's dropped sections. A section runs
/// from its `# Heading` line to the next top-level heading.
pub fn apply_to_prompt(prompt: &str, spec: &TierSpec) -> String {
    if spec.drop_sections.is_empty() {
        return prompt.to_string();
    }
    let mut out = String::with_capacity(prompt.len());
    let mut dropping = false;
    for line in prompt.split_inclusive('\n') {
        if let Some(heading) = line.strip_prefix("# ") {
            let heading = heading.trim_end();
            dropping = spec.drop_sections.iter().any(|d| d == heading);
        }
        if !dropping {
            out.push_str(line);
        }
    }
    // Dropping a section can leave runs of blank lines.
    while out.contains("\n\n\n") {
        out = out.replace("\n\n\n", "\n\n");
    }
    out
}

/// The stable lines the tier adds to the system prompt: which tools load
/// on demand, and that independent calls can share a reply.
pub fn addendum(deferred: &[String], parallel: bool) -> String {
    let mut out = String::new();
    if parallel {
        out.push_str("\n# Tool calls\nWhen several tool calls do not depend on each other (reads, searches, checks), make them in the same reply: they run together.\n");
    }
    if !deferred.is_empty() {
        if !parallel {
            out.push_str("\n# Tool calls\n");
        }
        out.push_str(&format!(
            "These tools load on demand: {}. Load one with ToolSearch (query `select:Name`) when the task needs it; it can be called from the next reply on.\n",
            deferred.join(", ")
        ));
    }
    out
}

/// A description cut to its first sentence (lean tiers).
pub fn first_sentence(description: &str) -> String {
    let text = description.trim();
    let mut end = text.len();
    for (i, c) in text.char_indices() {
        if c == '.' {
            let next = text[i + 1..].chars().next();
            if next.is_none() || next.is_some_and(char::is_whitespace) {
                end = i + 1;
                break;
            }
        }
        if c == '\n' {
            end = i;
            break;
        }
    }
    text[..end].trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiers() -> Vec<TierSpec> {
        crate::models::table::builtin().tiers.clone()
    }

    #[test]
    fn the_largest_tier_that_fits_the_budget_wins() {
        let sizes = |t: &TierSpec| match t.name.as_str() {
            "full" => 11_000,
            "standard" => 9_000,
            "lean" => 3_000,
            _ => 1_000,
        };
        // 15% of 8k, 24k, 64k and 200k windows.
        assert_eq!(choose(&tiers(), None, None, 8_192 * 15 / 100, sizes).name(), "minimal");
        assert_eq!(choose(&tiers(), None, None, 24_576 * 15 / 100, sizes).name(), "lean");
        assert_eq!(choose(&tiers(), None, None, 65_536 * 15 / 100, sizes).name(), "standard");
        assert_eq!(choose(&tiers(), Some("auto"), None, 200_000 * 15 / 100, sizes).name(), "full");
        assert_eq!(choose(&tiers(), None, Some("standard"), 200_000 * 15 / 100, sizes).name(), "standard", "a slow model is capped");
        let forced = choose(&tiers(), Some("lean"), None, 1_000_000, sizes);
        assert!(forced.forced && forced.name() == "lean");
        assert_eq!(choose(&tiers(), None, None, 10, sizes).name(), "minimal", "nothing fits: the smallest");
    }

    #[test]
    fn dropped_sections_leave_the_rest_byte_for_byte() {
        let prompt = "Intro line.\n\n# Match effort to the task\n- a\n- b\n\n# How to work\n- keep\n\n# Durable memory\n- x\n\n# Environment\n- cwd\n";
        let lean = TierSpec { drop_sections: vec!["Match effort to the task".into(), "Durable memory".into()], ..Default::default() };
        assert_eq!(apply_to_prompt(prompt, &lean), "Intro line.\n\n# How to work\n- keep\n\n# Environment\n- cwd\n");
        assert_eq!(apply_to_prompt(prompt, &TierSpec::default()), prompt);
        assert_eq!(first_sentence("Read a file. Lines come back numbered."), "Read a file.");
        assert_eq!(first_sentence("Run v1.2 tools\nmore"), "Run v1.2 tools");
        assert!(addendum(&["Agent".into()], true).contains("load on demand: Agent"));
    }

    #[test]
    fn bare_schemas_keep_names_types_and_required_fields() {
        let schema = serde_json::json!({
            "type": "object",
            "description": "top",
            "properties": {
                "description": {"type": "string", "description": "a parameter that is called description"},
                "mode": {"type": "string", "enum": ["a", "b"], "description": "pick one"},
                "steps": {"type": "array", "items": {"type": "object", "properties": {"run": {"type": "string", "description": "x"}}}}
            },
            "required": ["description"]
        });
        assert_eq!(
            bare_schema(&schema),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "description": {"type": "string"},
                    "mode": {"type": "string", "enum": ["a", "b"]},
                    "steps": {"type": "array", "items": {"type": "object", "properties": {"run": {"type": "string"}}}}
                },
                "required": ["description"]
            })
        );
    }

    #[test]
    fn heavy_tools_are_deferred_by_size_and_the_core_never() {
        let def = |name: &str, chars: usize| ToolDef::new(name, &"x".repeat(chars), serde_json::json!({"type": "object"}));
        let spec = TierSpec { keep_tools: vec!["Read".into()], defer_over_tokens: Some(500), ..Default::default() };
        assert!(spec.defers(&def("Browser", 8_000)), "heavy, whatever it is called");
        assert!(!spec.defers(&def("Glob", 400)));
        assert!(!spec.defers(&def("Read", 8_000)), "the core stays");
        assert!(!spec.defers(&def("ToolSearch", 8_000)), "ToolSearch is how the rest load");
        let only = TierSpec { keep_tools: vec!["Read".into()], keep_only: true, ..Default::default() };
        assert!(only.defers(&def("Glob", 10)) && !only.defers(&def("Read", 10)));
    }
}
