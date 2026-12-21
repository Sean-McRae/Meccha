//! Minimal JSON Schema validation for schema-constrained final output.
//! Supports the common draft-07/2020-12 keywords used by agent output schemas:
//! type, properties, required, additionalProperties, items, enum, const,
//! anyOf/oneOf/allOf, numeric bounds, string length, and pattern.

use regex::Regex;
use serde_json::Value;

pub fn validate(schema: &Value, value: &Value) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    validate_at(schema, value, "$", &mut errors);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.is_i64() || value.is_u64() || value.as_f64().map(|f| f.fract() == 0.0).unwrap_or(false),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn validate_at(schema: &Value, value: &Value, path: &str, errors: &mut Vec<String>) {
    let Some(schema_obj) = schema.as_object() else {
        return;
    };
    if let Some(types) = schema_obj.get("type") {
        let ok = match types {
            Value::String(t) => type_matches(t, value),
            Value::Array(list) => list
                .iter()
                .filter_map(|v| v.as_str())
                .any(|t| type_matches(t, value)),
            _ => true,
        };
        if !ok {
            errors.push(format!(
                "{path}: expected type {}, got {}",
                types,
                value_type_name(value)
            ));
            return;
        }
    }
    if let Some(constant) = schema_obj.get("const") {
        if value != constant {
            errors.push(format!("{path}: must equal {constant}"));
        }
    }
    if let Some(Value::Array(options)) = schema_obj.get("enum") {
        if !options.iter().any(|option| option == value) {
            errors.push(format!("{path}: must be one of {options:?}, got {value}"));
        }
    }
    for combinator in ["allOf", "anyOf", "oneOf"] {
        if let Some(Value::Array(list)) = schema_obj.get(combinator) {
            let mut branch_errors = Vec::new();
            let mut passed = 0usize;
            for branch in list {
                let mut local = Vec::new();
                validate_at(branch, value, path, &mut local);
                if local.is_empty() {
                    passed += 1;
                } else {
                    branch_errors.extend(local);
                }
            }
            let ok = match combinator {
                "allOf" => branch_errors.is_empty(),
                "anyOf" => passed >= 1,
                "oneOf" => passed == 1,
                _ => true,
            };
            if !ok {
                errors.push(format!(
                    "{path}: failed {combinator} constraint ({} branch(es) matched)",
                    passed
                ));
                if branch_errors.len() <= 5 {
                    errors.extend(branch_errors);
                }
            }
        }
    }
    if let Some(object) = value.as_object() {
        if let Some(Value::Array(required)) = schema_obj.get("required") {
            for key in required.iter().filter_map(|v| v.as_str()) {
                if !object.contains_key(key) {
                    errors.push(format!("{path}: missing required property '{key}'"));
                }
            }
        }
        let properties = schema_obj.get("properties").and_then(|v| v.as_object());
        if let Some(props) = properties {
            for (key, child) in object {
                if let Some(child_schema) = props.get(key) {
                    validate_at(
                        child_schema,
                        child,
                        &format!("{path}.{key}"),
                        errors,
                    );
                } else if let Some(additional) = schema_obj.get("additionalProperties") {
                    match additional {
                        Value::Bool(false) => {
                            errors.push(format!("{path}: unexpected property '{key}'"));
                        }
                        Value::Object(_) => {
                            validate_at(additional, child, &format!("{path}.{key}"), errors);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    if let Some(array) = value.as_array() {
        if let Some(items) = schema_obj.get("items") {
            for (index, item) in array.iter().enumerate() {
                validate_at(items, item, &format!("{path}[{index}]"), errors);
            }
        }
        if let Some(min) = schema_obj.get("minItems").and_then(|v| v.as_u64()) {
            if (array.len() as u64) < min {
                errors.push(format!("{path}: expected at least {min} items, got {}", array.len()));
            }
        }
        if let Some(max) = schema_obj.get("maxItems").and_then(|v| v.as_u64()) {
            if (array.len() as u64) > max {
                errors.push(format!("{path}: expected at most {max} items, got {}", array.len()));
            }
        }
    }
    if let Some(text) = value.as_str() {
        if let Some(min) = schema_obj.get("minLength").and_then(|v| v.as_u64()) {
            if (text.chars().count() as u64) < min {
                errors.push(format!("{path}: expected at least {min} characters"));
            }
        }
        if let Some(max) = schema_obj.get("maxLength").and_then(|v| v.as_u64()) {
            if (text.chars().count() as u64) > max {
                errors.push(format!("{path}: expected at most {max} characters"));
            }
        }
        if let Some(pattern) = schema_obj.get("pattern").and_then(|v| v.as_str()) {
            if let Ok(re) = Regex::new(pattern) {
                if !re.is_match(text) {
                    errors.push(format!("{path}: must match pattern {pattern}"));
                }
            }
        }
    }
    if let Some(number) = value.as_f64() {
        if let Some(min) = schema_obj.get("minimum").and_then(|v| v.as_f64()) {
            if number < min {
                errors.push(format!("{path}: must be >= {min}, got {number}"));
            }
        }
        if let Some(max) = schema_obj.get("maximum").and_then(|v| v.as_f64()) {
            if number > max {
                errors.push(format!("{path}: must be <= {max}, got {number}"));
            }
        }
        if let Some(min) = schema_obj.get("exclusiveMinimum").and_then(|v| v.as_f64()) {
            if number <= min {
                errors.push(format!("{path}: must be > {min}, got {number}"));
            }
        }
        if let Some(max) = schema_obj.get("exclusiveMaximum").and_then(|v| v.as_f64()) {
            if number >= max {
                errors.push(format!("{path}: must be < {max}, got {number}"));
            }
        }
    }
}

fn value_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_required_types_and_nested_arrays() {
        let schema = json!({
            "type": "object",
            "required": ["name", "items"],
            "additionalProperties": false,
            "properties": {
                "name": {"type": "string", "minLength": 2},
                "items": {"type": "array", "items": {"type": "integer"}, "minItems": 1}
            }
        });
        assert!(validate(&schema, &json!({"name": "ok", "items": [1, 2]})).is_ok());
        let errors = validate(&schema, &json!({"name": "x", "items": ["bad"], "extra": true})).unwrap_err();
        assert!(errors.iter().any(|e| e.contains("minLength") || e.contains("at least 2")));
        assert!(errors.iter().any(|e| e.contains("integer")));
        assert!(errors.iter().any(|e| e.contains("unexpected property 'extra'")));
    }

    #[test]
    fn validates_enum_and_combinators() {
        let schema = json!({
            "anyOf": [
                {"type": "string", "enum": ["done", "blocked"]},
                {"type": "object", "required": ["result"]}
            ]
        });
        assert!(validate(&schema, &json!("done")).is_ok());
        assert!(validate(&schema, &json!({"result": 1})).is_ok());
        assert!(validate(&schema, &json!("other")).is_err());
    }
}
