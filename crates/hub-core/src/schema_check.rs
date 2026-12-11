//! Arguments checked against a tool's `inputSchema` before a manual call is
//! sent (BACKEND.md §8.3, ADR-0043). The schema comes from the server and is
//! untrusted: the check covers the keywords a form can get wrong, ignores the
//! ones it does not know rather than guessing, and stops at a fixed depth. It
//! only ever stops a call the person makes by hand; a client's call goes to
//! the server as the client sent it.

use regex::RegexBuilder;
use serde_json::Value;

/// How deep schemas and values are followed.
const MAX_DEPTH: usize = 32;

/// A `pattern` the hub compiles: larger ones are skipped, not run.
const MAX_PATTERN: usize = 1024;

/// One argument that does not fit, with where it is (`rows`, `filters[0].id`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaIssue {
    pub path: String,
    pub message: String,
}

impl std::fmt::Display for SchemaIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.path.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.path, self.message)
        }
    }
}

/// What does not fit `schema` in `value`; empty when it fits, or when the
/// schema is not one the check understands.
pub fn check(schema: &Value, value: &Value) -> Vec<SchemaIssue> {
    let mut issues = Vec::new();
    walk(schema, value, "", 0, &mut issues);
    issues
}

fn walk(schema: &Value, value: &Value, path: &str, depth: usize, issues: &mut Vec<SchemaIssue>) {
    if depth > MAX_DEPTH {
        return;
    }
    let Some(schema) = schema.as_object() else {
        // `true`, `false` and anything else: `false` would refuse every
        // value, which a form cannot help with; leave it to the server.
        return;
    };
    let mut issue = |message: String| {
        issues.push(SchemaIssue {
            path: path.to_owned(),
            message,
        });
    };

    if let Some(types) = schema.get("type") {
        let allowed: Vec<&str> = match types {
            Value::String(t) => vec![t.as_str()],
            Value::Array(ts) => ts.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !allowed.is_empty() && !allowed.iter().any(|t| is_type(value, t)) {
            issue(format!(
                "must be {}, not {}",
                allowed.join(" or "),
                type_of(value)
            ));
            // The other keywords would only repeat it.
            return;
        }
    }
    if let Some(options) = schema.get("enum").and_then(Value::as_array)
        && !options.contains(value)
    {
        let shown: Vec<String> = options.iter().take(10).map(Value::to_string).collect();
        issue(format!("must be one of {}", shown.join(", ")));
    }
    if let Some(constant) = schema.get("const")
        && constant != value
    {
        issue(format!("must be {constant}"));
    }

    match value {
        Value::String(s) => {
            let length = s.chars().count() as u64;
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64)
                && length < min
            {
                issue(format!("must be at least {min} characters long"));
            }
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64)
                && length > max
            {
                issue(format!("must be at most {max} characters long"));
            }
            if let Some(pattern) = schema.get("pattern").and_then(Value::as_str)
                && pattern.len() <= MAX_PATTERN
                && let Ok(regex) = RegexBuilder::new(pattern).size_limit(1 << 20).build()
                && !regex.is_match(s)
            {
                issue(format!("must match {pattern}"));
            }
        }
        Value::Number(n) => {
            if let Some(x) = n.as_f64() {
                let bound = |key: &str| schema.get(key).and_then(Value::as_f64);
                if let Some(min) = bound("minimum")
                    && x < min
                {
                    issue(format!("must be at least {min}"));
                }
                if let Some(max) = bound("maximum")
                    && x > max
                {
                    issue(format!("must be at most {max}"));
                }
                if let Some(min) = bound("exclusiveMinimum")
                    && x <= min
                {
                    issue(format!("must be more than {min}"));
                }
                if let Some(max) = bound("exclusiveMaximum")
                    && x >= max
                {
                    issue(format!("must be less than {max}"));
                }
            }
        }
        Value::Array(items) => {
            let count = items.len() as u64;
            if let Some(min) = schema.get("minItems").and_then(Value::as_u64)
                && count < min
            {
                issue(format!("must have at least {min} items"));
            }
            if let Some(max) = schema.get("maxItems").and_then(Value::as_u64)
                && count > max
            {
                issue(format!("must have at most {max} items"));
            }
            if let Some(item) = schema.get("items").filter(|i| i.is_object()) {
                for (i, value) in items.iter().enumerate() {
                    walk(item, value, &format!("{path}[{i}]"), depth + 1, issues);
                }
            }
        }
        Value::Object(fields) => {
            if let Some(required) = schema.get("required").and_then(Value::as_array) {
                for name in required.iter().filter_map(Value::as_str) {
                    if !fields.contains_key(name) {
                        issues.push(SchemaIssue {
                            path: join(path, name),
                            message: "is required".to_owned(),
                        });
                    }
                }
            }
            let properties = schema.get("properties").and_then(Value::as_object);
            for (name, value) in fields {
                match properties.and_then(|p| p.get(name)) {
                    Some(property) => walk(property, value, &join(path, name), depth + 1, issues),
                    None => match schema.get("additionalProperties") {
                        Some(Value::Bool(false)) => issues.push(SchemaIssue {
                            path: join(path, name),
                            message: "is not an argument of this tool".to_owned(),
                        }),
                        Some(extra @ Value::Object(_)) => {
                            walk(extra, value, &join(path, name), depth + 1, issues);
                        }
                        _ => {}
                    },
                }
            }
        }
        _ => {}
    }

    if let Some(all) = schema.get("allOf").and_then(Value::as_array) {
        for part in all {
            walk(part, value, path, depth + 1, issues);
        }
    }
    for (key, exactly_one) in [("anyOf", false), ("oneOf", true)] {
        if let Some(options) = schema.get(key).and_then(Value::as_array) {
            let fitting = options
                .iter()
                .filter(|option| {
                    let mut found = Vec::new();
                    walk(option, value, path, depth + 1, &mut found);
                    found.is_empty()
                })
                .count();
            if fitting == 0 || (exactly_one && fitting > 1) {
                issues.push(SchemaIssue {
                    path: path.to_owned(),
                    message: if fitting == 0 {
                        "fits none of the forms the tool accepts".to_owned()
                    } else {
                        "fits more than one of the forms the tool accepts".to_owned()
                    },
                });
            }
        }
    }
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_owned()
    } else {
        format!("{path}.{name}")
    }
}

fn is_type(value: &Value, wanted: &str) -> bool {
    match wanted {
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => {
            value.as_i64().is_some()
                || value.as_u64().is_some()
                || value.as_f64().is_some_and(|f| f.fract() == 0.0)
        }
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        // A type the check does not know fits.
        _ => true,
    }
}

fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Sorted: the order of an object's keys depends on serde_json's features.
    fn paths(issues: &[SchemaIssue]) -> Vec<String> {
        let mut found: Vec<String> = issues.iter().map(ToString::to_string).collect();
        found.sort();
        found
    }

    #[test]
    fn the_common_keywords_are_checked_with_their_path() {
        let schema = json!({
            "type": "object",
            "required": ["table"],
            "additionalProperties": false,
            "properties": {
                "table": { "type": "string", "minLength": 1, "pattern": "^[A-Z0-9_]+$" },
                "rows": { "type": "integer", "minimum": 1, "maximum": 1000 },
                "mode": { "enum": ["fast", "exact"] },
                "filters": {
                    "type": "array",
                    "maxItems": 2,
                    "items": {
                        "type": "object",
                        "required": ["id"],
                        "properties": { "id": { "type": "string" } }
                    }
                }
            }
        });
        assert!(check(&schema, &json!({ "table": "T000", "rows": 10 })).is_empty());
        let found = check(
            &schema,
            &json!({
                "rows": 1.5,
                "mode": "slow",
                "filters": [{ "id": 3 }, {}, {}],
                "extra": true
            }),
        );
        assert_eq!(
            paths(&found),
            [
                "extra: is not an argument of this tool",
                "filters: must have at most 2 items",
                "filters[0].id: must be string, not a number",
                "filters[1].id: is required",
                "filters[2].id: is required",
                "mode: must be one of \"fast\", \"exact\"",
                "rows: must be integer, not a number",
                "table: is required",
            ]
        );
        assert_eq!(
            paths(&check(&schema, &json!({ "table": "t-1", "rows": 0 }))),
            ["rows: must be at least 1", "table: must match ^[A-Z0-9_]+$"]
        );
    }

    #[test]
    fn what_the_check_does_not_know_lets_the_value_through() {
        for schema in [
            json!(true),
            json!({ "$ref": "#/definitions/x" }),
            json!({ "type": "decimal" }),
            json!({ "type": "string", "pattern": "(" }),
            json!({ "format": "email" }),
        ] {
            assert!(check(&schema, &json!("anything")).is_empty(), "{schema}");
        }
    }

    #[test]
    fn any_of_and_one_of_need_a_fitting_form() {
        let schema = json!({ "anyOf": [{ "type": "string" }, { "type": "integer" }] });
        assert!(check(&schema, &json!(3)).is_empty());
        assert_eq!(check(&schema, &json!(true)).len(), 1);
        let one = json!({ "oneOf": [{ "type": "number" }, { "type": "integer" }] });
        assert_eq!(check(&one, &json!(3)).len(), 1, "both fit");
    }

    #[test]
    fn deep_schemas_stop_instead_of_overflowing() {
        let mut schema = json!({ "type": "object" });
        let mut value = json!({});
        for _ in 0..200 {
            schema = json!({ "type": "object", "properties": { "a": schema } });
            value = json!({ "a": value });
        }
        let _ = check(&schema, &value);
    }
}
