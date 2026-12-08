//! Minimal deterministic JSONPath subset shared by assertions and extractors:
//! `$`, `.key`, `['key']` / `["key"]`, and `[index]`.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Key(String),
    Index(usize),
}

/// Parsed JSONPath expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonPath {
    segments: Vec<Segment>,
}

impl JsonPath {
    pub fn parse(path: &str) -> Result<Self, String> {
        let invalid = |why: &str| format!("invalid JSON path '{path}': {why}");
        let mut rest = path
            .trim()
            .strip_prefix('$')
            .ok_or_else(|| invalid("must start with '$'"))?;
        let mut segments = Vec::new();
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix('.') {
                let end = after.find(['.', '[']).unwrap_or(after.len());
                let key = &after[..end];
                if key.is_empty() {
                    return Err(invalid("empty key"));
                }
                segments.push(Segment::Key(key.to_string()));
                rest = &after[end..];
            } else if let Some(after) = rest.strip_prefix('[') {
                let close = after.find(']').ok_or_else(|| invalid("unclosed '['"))?;
                let inner = after[..close].trim();
                let quoted = inner
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
                    .or_else(|| inner.strip_prefix('"').and_then(|s| s.strip_suffix('"')));
                segments.push(match quoted {
                    Some(key) => Segment::Key(key.to_string()),
                    None => Segment::Index(
                        inner
                            .parse()
                            .map_err(|_| invalid("index must be a non-negative integer"))?,
                    ),
                });
                rest = &after[close + 1..];
            } else {
                return Err(invalid("expected '.' or '['"));
            }
        }
        Ok(Self { segments })
    }

    /// Selects the value at this path, if present.
    pub fn select<'a>(&self, root: &'a Value) -> Option<&'a Value> {
        self.segments
            .iter()
            .try_fold(root, |node, segment| match segment {
                Segment::Key(key) => node.get(key.as_str()),
                Segment::Index(index) => node.get(*index),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selects_nested_values() {
        let doc = json!({"a": {"b": [10, {"c d": true}]}});
        let pick = |p: &str| JsonPath::parse(p).expect("valid").select(&doc).cloned();
        assert_eq!(pick("$"), Some(doc.clone()));
        assert_eq!(pick("$.a.b[0]"), Some(json!(10)));
        assert_eq!(pick("$.a.b[1]['c d']"), Some(json!(true)));
        assert_eq!(pick("$[\"a\"].b[1][\"c d\"]"), Some(json!(true)));
        assert_eq!(pick("$.a.missing"), None);
        assert_eq!(pick("$.a.b[9]"), None);
    }

    #[test]
    fn rejects_malformed_paths() {
        for bad in ["a.b", "$.", "$..a", "$[x]", "$[0", "$a", "$[-1]"] {
            assert!(JsonPath::parse(bad).is_err(), "{bad} should be rejected");
        }
    }
}
