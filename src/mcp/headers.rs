//! What the protocol of 2026-07-28 wants to see of a request in its headers, so
//! that somebody on the way can sort requests without reading them. A server
//! refuses a request whose headers do not say the same as its body.

use std::collections::BTreeMap;

use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;

use super::ListedTool;

/// In the schema of a parameter that a server wants to see in a header.
const MARK: &str = "x-mcp-header";

/// What every language can count to without an error.
const SAFE: i64 = (1 << 53) - 1;

/// A parameter with a header of its own.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Marked {
    /// The names on the way to it
    path: Vec<String>,
    header: HeaderName,
}

/// By the server's names for its tools. Those without a mark are not in it.
pub(super) type OfTools = BTreeMap<String, Vec<Marked>>;

pub(super) fn of_tools(tools: &[ListedTool]) -> OfTools {
    let tools = tools.iter().filter_map(|ListedTool(tool)| {
        let marked = marked(&tool["inputSchema"]).ok()?;
        let name = tool["name"].as_str()?.to_owned();
        (!marked.is_empty()).then_some((name, marked))
    });
    tools.collect()
}

/// The marks in a tool's parameters. With a wrong one the tool cannot be
/// called, because nobody knows what its server expects.
pub(super) fn marked(schema: &Value) -> Result<Vec<Marked>, String> {
    let mut found = Vec::new();
    look(schema, Some(&mut Vec::new()), &mut found)?;
    let mut names: Vec<_> = found.iter().map(|marked| marked.header.as_str()).collect();
    names.sort_unstable();
    match names.windows(2).find(|pair| pair[0] == pair[1]) {
        Some(pair) => Err(format!("two of its parameters want the header {}", pair[0])),
        None => Ok(found),
    }
}

/// `path` is there as long as nothing but `properties` led here. Only then is
/// it clear where the value is in a call.
fn look(
    schema: &Value,
    mut path: Option<&mut Vec<String>>,
    found: &mut Vec<Marked>,
) -> Result<(), String> {
    match schema {
        Value::Array(schemas) => schemas
            .iter()
            .try_for_each(|schema| look(schema, None, found)),
        Value::Object(fields) => {
            if let Some(mark) = fields.get(MARK) {
                let path = path.as_deref().filter(|path| !path.is_empty());
                found.push(read(mark, &schema["type"], path)?);
            }
            for (name, value) in fields {
                match name.as_str() {
                    // Values and not schemas
                    "default" | "enum" | "const" | "examples" => {}
                    "properties" => {
                        for (name, schema) in value.as_object().into_iter().flatten() {
                            match path.as_deref_mut() {
                                Some(path) => {
                                    path.push(name.clone());
                                    look(schema, Some(path), found)?;
                                    path.pop();
                                }
                                None => look(schema, None, found)?,
                            }
                        }
                    }
                    _ => look(value, None, found)?,
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn read(mark: &Value, kind: &Value, path: Option<&Vec<String>>) -> Result<Marked, String> {
    let path = path.ok_or("a header is wanted for something that is no plain parameter")?;
    let of = path.join(".");
    let plain = |kind: &Value| {
        kind.as_str()
            .is_some_and(|kind| ["string", "integer", "boolean", "null"].contains(&kind))
    };
    let plain = match kind {
        Value::Array(kinds) => kinds.iter().all(plain) && kinds.iter().any(|kind| kind != "null"),
        kind => plain(kind) && kind != "null",
    };
    if !plain {
        return Err(format!(
            "a header is wanted for {of}, which is no text, integer or boolean"
        ));
    }
    let name = mark.as_str().filter(|name| !name.is_empty());
    let header = name.and_then(|name| format!("mcp-param-{name}").parse().ok());
    let header = header.ok_or_else(|| format!("the header for {of} has a name that is none"))?;
    Ok(Marked {
        path: path.clone(),
        header,
    })
}

/// The headers of a request. An error means that it cannot be sent.
pub(super) fn of(request: &Value, tools: &OfTools) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    let params = &request["params"];
    let version = &params["_meta"]["io.modelcontextprotocol/protocolVersion"];
    headers.insert(
        "mcp-protocol-version",
        encoded(version.as_str().unwrap_or_default()),
    );
    let method = request["method"].as_str().unwrap_or_default();
    headers.insert("mcp-method", encoded(method));
    if method != "tools/call" {
        return Ok(headers);
    }
    let tool = params["name"].as_str().unwrap_or_default();
    headers.insert("mcp-name", encoded(tool));
    for Marked { path, header } in tools.get(tool).into_iter().flatten() {
        let value = path
            .iter()
            .fold(&params["arguments"], |value, name| &value[name]);
        let text = match value {
            Value::Null => continue,
            Value::String(text) => text.clone(),
            Value::Bool(value) => value.to_string(),
            Value::Number(number) => {
                let whole = number.as_i64().or_else(|| {
                    let number = number.as_f64()?;
                    (number.fract() == 0.0 && number.abs() <= SAFE as f64).then_some(number as i64)
                });
                let whole = whole.filter(|whole| (-SAFE..=SAFE).contains(whole));
                let whole = whole.ok_or_else(|| {
                    format!(
                        "{} has to be an integer that fits into 53 bits",
                        path.join(".")
                    )
                })?;
                whole.to_string()
            }
            _ => return Err(format!("{} has to be a plain value", path.join("."))),
        };
        headers.insert(header, encoded(&text));
    }
    Ok(headers)
}

/// As it is if a header can carry it, and nobody could take it for the other
/// form.
fn encoded(text: &str) -> HeaderValue {
    let plain = text.bytes().all(|byte| matches!(byte, b'\t' | b' '..=b'~'))
        && text.trim_matches([' ', '\t']) == text
        && !(text.starts_with("=?base64?") && text.ends_with("?="));
    let text = match plain {
        true => text.to_owned(),
        false => format!("=?base64?{}?=", STANDARD.encode(text)),
    };
    HeaderValue::from_str(&text).expect("visible ASCII")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_value_is_written_as_the_specification_shows() {
        for (value, header) in [
            ("us-west1", "us-west1"),
            ("Hello, 世界", "=?base64?SGVsbG8sIOS4lueVjA==?="),
            (" padded ", "=?base64?IHBhZGRlZCA=?="),
            ("line1\nline2", "=?base64?bGluZTEKbGluZTI=?="),
            ("=?base64?literal?=", "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="),
            ("", ""),
            ("a\tb", "a\tb"),
            ("a\u{7f}", "=?base64?YX8=?="),
        ] {
            assert_eq!(encoded(value), header, "{value:?}");
        }
    }

    fn call(schema: Value, arguments: Value) -> Result<HeaderMap, String> {
        let tools = [ListedTool(json!({"name": "t", "inputSchema": schema}))];
        let request = json!({"method": "tools/call", "params": {"name": "t", "arguments": arguments,
            "_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}});
        of(&request, &of_tools(&tools))
    }

    #[test]
    fn a_marked_parameter_is_in_a_header_if_it_is_there() {
        let schema = json!({"type": "object", "properties": {
            "region": {"type": "string", "x-mcp-header": "Region"},
            "deep": {"type": "object", "properties": {
                "n": {"type": ["integer", "null"], "x-mcp-header": "N"},
                "yes": {"type": "boolean", "x-mcp-header": "Yes"}}},
            "x-mcp-header": {"type": "string"},
            "other": {"type": "object", "default": {"x-mcp-header": 1}}}});
        let headers = call(
            schema.clone(),
            json!({"region": "é", "deep": {"n": 42.0, "yes": false}, "x-mcp-header": "a"}),
        );
        let headers = headers.unwrap();
        for (name, value) in [
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", "tools/call"),
            ("mcp-name", "t"),
            ("mcp-param-region", "=?base64?w6k=?="),
            ("mcp-param-n", "42"),
            ("mcp-param-yes", "false"),
        ] {
            assert_eq!(headers[name], value, "{name}");
        }
        assert_eq!(headers.len(), 6);
        let headers = call(schema.clone(), json!({"deep": {"n": null}})).unwrap();
        assert_eq!(headers.len(), 3);
        for wrong in [
            json!(1.5),
            json!(9_007_199_254_740_992_i64),
            json!(1e300),
            json!([1]),
        ] {
            assert!(call(schema.clone(), json!({"deep": {"n": wrong}})).is_err());
        }
        let most = json!({"deep": {"n": -9_007_199_254_740_991_i64}});
        assert!(call(schema, most).is_ok());
    }

    #[test]
    fn a_mark_in_the_wrong_place_is_an_error() {
        let marked_as = |mark: Value| json!({"type": "string", "x-mcp-header": mark});
        let object = |properties: Value| json!({"type": "object", "properties": properties});
        assert!(marked(&object(json!({"a": marked_as(json!("Region"))}))).is_ok());
        for wrong in [
            object(json!({"a": marked_as(json!(""))})),
            object(json!({"a": marked_as(json!("a b"))})),
            object(json!({"a": marked_as(json!("a\r\nb"))})),
            object(json!({"a": marked_as(json!(5))})),
            object(json!({"a": marked_as(json!("X")), "b": marked_as(json!("x"))})),
            object(json!({"a": {"type": "number", "x-mcp-header": "A"}})),
            object(json!({"a": {"type": "object", "x-mcp-header": "A"}})),
            object(json!({"a": {"x-mcp-header": "A"}})),
            object(json!({"a": {"type": "array", "items": marked_as(json!("A"))}})),
            object(json!({"a": {"anyOf": [marked_as(json!("A"))]}})),
            object(json!({"a": {"items": object(json!({"b": marked_as(json!("A"))}))}})),
            json!({"type": "object", "$defs": {"a": marked_as(json!("A"))}}),
            marked_as(json!("A")),
        ] {
            assert!(marked(&wrong).is_err(), "{wrong}");
        }
    }
}
