//! Prompt and tool tiers sized to the window. At session start the fixed
//! prefix (system prompt plus tool schemas) is measured for each tier and
//! the largest tier whose prefix fits `limits.prefix_budget_pct` of the
//! window, and whose tools fit `limits.tool_budget_pct`, is chosen (unless
//! the user or the model table chose one). The tier is the one rule for
//! what waits behind ToolSearch (`tools::registry` applies it, lists the
//! deferred tools in ToolSearch's catalog and loads them). It is a session
//! constant: the prefix stays byte-identical for the cache.

use crate::provider::ToolDef;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TierSpec {
    pub name: String,
    /// Only when chosen (`defaultSet`), never by window.
    pub manual: bool,
    /// The registry's extension tools (Terminal, Monitor, Script…) wait
    /// behind ToolSearch.
    pub defer_extensions: bool,
    /// More MCP tools than this connected: they all wait behind ToolSearch.
    pub mcp_catalog_over: Option<usize>,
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
    /// Sections cut to their heading, any lead-in and their first bullet:
    /// a stance too important to lose, at a fraction of its size.
    pub condense_sections: Vec<String>,
    /// Tool descriptions cut to their first sentence.
    pub short_descriptions: bool,
    /// Parameter descriptions left out of tool schemas (names, types,
    /// enums and required fields stay).
    pub bare_schemas: bool,
    /// The kept tools go out in the words of `assets/core_tools.json`, with
    /// every field they have.
    pub core_tools: bool,
    /// The tools in one line stand in ToolSearch's description, which calls
    /// them by name: as tools of their own they would fill a small window.
    pub lines_in_search: bool,
}

/// `def` in few words. The fields are the tool's own, so none can be
/// missing here; one without a note stands with its name and type.
fn in_few_words(def: &mut ToolDef) {
    static CORE: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| serde_json::from_str(include_str!("../../assets/core_tools.json")).expect("core_tools.json"));
    let Some(words) = CORE.get(&def.name) else { return };
    def.description = words["say"].as_str().unwrap_or("").to_string();
    def.input_schema = bare_schema(&def.input_schema);
    for (field, form) in def.input_schema.get_mut("properties").and_then(Value::as_object_mut).into_iter().flatten() {
        if let (Some(note), Some(form)) = (words[field.as_str()].as_str(), form.as_object_mut()) {
            form.insert("description".into(), note.into());
        }
    }
}

impl TierSpec {
    /// A tool as this tier sends it.
    pub fn shape(&self, mut def: ToolDef) -> ToolDef {
        if self.core_tools {
            in_few_words(&mut def);
        }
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
    /// Estimated tokens of the tool list at this tier, and its budget.
    pub tool_tokens: usize,
    pub tool_budget_tokens: usize,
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

/// What a tier sends: the whole fixed prefix and the tool list in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Measure {
    pub prefix: usize,
    pub tools: usize,
}

/// Pick a tier. `tiers` run from the largest to the smallest; `forced`
/// names one (`auto` or unset chooses); `max_tier` caps the choice (a slow
/// model never gets the largest prompt); `measure` sizes a tier. A tier
/// fits when its prefix is within `budget_tokens` and its tools within
/// `tool_budget_tokens`; `manual` tiers are only ever chosen by name.
pub fn choose(
    tiers: &[TierSpec],
    forced: Option<&str>,
    max_tier: Option<&str>,
    budget_tokens: usize,
    tool_budget_tokens: usize,
    measure: impl Fn(&TierSpec) -> Measure,
) -> TierChoice {
    let sizes: Vec<Measure> = tiers.iter().map(&measure).collect();
    let measured: Vec<(String, usize)> = tiers.iter().zip(&sizes).map(|(t, m)| (t.name.clone(), m.prefix)).collect();
    let pick = |index: usize, forced: bool| TierChoice {
        spec: tiers[index].clone(),
        prefix_tokens: sizes[index].prefix,
        budget_tokens,
        tool_tokens: sizes[index].tools,
        tool_budget_tokens,
        forced,
        measured: measured.clone(),
        deferred: Vec::new(),
    };
    if tiers.is_empty() {
        return TierChoice { budget_tokens, tool_budget_tokens, ..TierChoice::default() };
    }
    if let Some(name) = forced.filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case("auto")) {
        if let Some(index) = tiers.iter().position(|t| t.name.eq_ignore_ascii_case(name)) {
            return pick(index, true);
        }
    }
    let start = max_tier.and_then(|m| tiers.iter().position(|t| t.name.eq_ignore_ascii_case(m))).unwrap_or(0);
    let fits = |index: usize| sizes[index].prefix <= budget_tokens && sizes[index].tools <= tool_budget_tokens;
    for index in start..tiers.len() {
        if !tiers[index].manual && fits(index) {
            return pick(index, false);
        }
    }
    let smallest = (0..tiers.len()).rev().find(|&i| !tiers[i].manual).unwrap_or(tiers.len() - 1);
    pick(smallest, false)
}

/// The system prompt without the tier's dropped sections. A section runs
/// from its `# Heading` line to the next top-level heading.
pub fn apply_to_prompt(prompt: &str, spec: &TierSpec) -> String {
    if spec.drop_sections.is_empty() && spec.condense_sections.is_empty() {
        return prompt.to_string();
    }
    let mut out = String::with_capacity(prompt.len());
    let mut dropping = false;
    // In a condensed section: how many bullets it has started so far.
    let mut condensing: Option<usize> = None;
    for line in prompt.split_inclusive('\n') {
        if let Some(heading) = line.strip_prefix("# ") {
            let heading = heading.trim_end();
            dropping = spec.drop_sections.iter().any(|d| d == heading);
            condensing = spec.condense_sections.iter().any(|d| d == heading).then_some(0);
        } else if let Some(bullets) = condensing.as_mut() {
            if line.starts_with("- ") {
                *bullets += 1;
            }
            if *bullets > 1 && !line.trim().is_empty() {
                continue;
            }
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

/// The stable lines the session adds to the system prompt: that
/// independent calls can share a reply. (The tools that wait behind
/// ToolSearch are listed in ToolSearch's own description.)
pub fn addendum(parallel: bool) -> String {
    if parallel {
        "\n# Tool calls\nWhen several tool calls do not depend on each other (reads, searches, checks), make them in the same reply: they run together.\n".to_string()
    } else {
        String::new()
    }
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
        ["full", "standard", "compact", "lean", "minimal"].iter().map(|n| TierSpec { name: n.to_string(), manual: *n == "full", ..Default::default() }).collect()
    }

    /// No field of a tool can be missing where it stands in few words, and
    /// no word there is about a field it does not have.
    #[test]
    fn the_core_tools_in_few_words_have_every_field() {
        let core = crate::models::table::builtin().tiers.iter().find(|t| t.name == "core").unwrap().clone();
        for def in crate::tools::builtin_tool_defs().into_iter().filter(|d| core.keep_tools.contains(&d.name)) {
            let sent = core.shape(def.clone());
            let fields = |d: &ToolDef| d.input_schema["properties"].as_object().unwrap().keys().cloned().collect::<Vec<_>>();
            assert_eq!((fields(&sent), &sent.input_schema["required"]), (fields(&def), &def.input_schema["required"]), "{}", def.name);
            assert!(tool_tokens(&sent) <= tool_tokens(&def), "{}", def.name);
        }
        let words: Value = serde_json::from_str(include_str!("../../assets/core_tools.json")).unwrap();
        for (name, says) in words.as_object().unwrap() {
            let def = crate::tools::builtin_tool_defs().into_iter().find(|d| &d.name == name).unwrap();
            for field in says.as_object().unwrap().keys().filter(|f| *f != "say") {
                assert!(def.input_schema["properties"].get(field).is_some(), "{name} has no {field}");
            }
        }
    }

    #[test]
    fn the_largest_tier_that_fits_the_budget_wins() {
        let sizes = |t: &TierSpec| {
            let prefix = match t.name.as_str() {
                "full" => 14_000,
                "standard" => 11_000,
                "compact" => 9_000,
                "lean" => 3_000,
                _ => 1_000,
            };
            Measure { prefix, tools: prefix / 2 }
        };
        let pick = |window: usize| choose(&tiers(), None, None, window * 15 / 100, window / 10, sizes).name().to_string();
        // 8k, 24k, 64k and 200k windows; `full` is only ever chosen by name.
        assert_eq!(pick(8_192), "minimal");
        assert_eq!(pick(24_576), "lean");
        assert_eq!(pick(65_536), "compact");
        assert_eq!(pick(200_000), "standard");
        assert_eq!(pick(10_000_000), "standard", "never `full` by window");
        assert_eq!(choose(&tiers(), None, Some("compact"), 30_000, 20_000, sizes).name(), "compact", "a slow model is capped");
        // The tool list has a budget of its own (a tenth of the window).
        assert_eq!(choose(&tiers(), None, None, 200_000 * 15 / 100, 4_000, sizes).name(), "lean");
        let forced = choose(&tiers(), Some("full"), None, 10, 10, sizes);
        assert!(forced.forced && forced.name() == "full");
        assert_eq!(choose(&tiers(), None, None, 10, 10, sizes).name(), "minimal", "nothing fits: the smallest");
    }

    #[test]
    fn dropped_sections_leave_the_rest_byte_for_byte() {
        let prompt = "Intro line.\n\n# Match effort to the task\n- a\n- b\n\n# How to work\n- keep\n\n# Durable memory\n- x\n\n# Environment\n- cwd\n";
        let lean = TierSpec { drop_sections: vec!["Match effort to the task".into(), "Durable memory".into()], ..Default::default() };
        assert_eq!(apply_to_prompt(prompt, &lean), "Intro line.\n\n# How to work\n- keep\n\n# Environment\n- cwd\n");
        assert_eq!(apply_to_prompt(prompt, &TierSpec::default()), prompt);
        let condensed = TierSpec { condense_sections: vec!["Match effort to the task".into()], ..Default::default() };
        assert_eq!(apply_to_prompt(prompt, &condensed), prompt.replace("- a\n- b\n", "- a\n"));
        assert_eq!(first_sentence("Read a file. Lines come back numbered."), "Read a file.");
        assert_eq!(first_sentence("Run v1.2 tools\nmore"), "Run v1.2 tools");
        assert!(addendum(true).contains("same reply") && addendum(false).is_empty());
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
