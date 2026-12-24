use super::*;

fn listed(tool: Value) -> ListedTool {
    ListedTool(tool)
}

fn named(name: &str) -> ListedTool {
    listed(json!({"name": name, "inputSchema": {"type": "object"}}))
}

fn with(field: &str, value: Value) -> ListedTool {
    let mut tool = named("t");
    tool.0[field] = value;
    tool
}

fn schema(properties: Value) -> ListedTool {
    with(
        "inputSchema",
        json!({"type": "object", "properties": properties}),
    )
}

#[test]
fn a_tool_is_offered_under_a_name_that_says_where_it_is_from() {
    let tool = listed(json!({
        "name": "query.run",
        "title": "Run",
        "description": "Runs a query.",
        "inputSchema": {"type": "object", "properties": {"sql": {"type": "string"}}, "required": ["sql"]},
        "outputSchema": {"type": "object"},
        "annotations": {"readOnlyHint": true, "destructiveHint": false},
        "icons": [{"src": "https://example.com/x.png"}],
        "_meta": {"a": 1},
        "made up": true,
    }));
    let offered = offer("db", &tool).unwrap();
    assert_eq!(offered.name, "query.run");
    assert_eq!(offered.offered_as, "mcp__db__query_run");
    let declaration = &offered.declaration;
    assert_eq!(declaration["name"], "mcp__db__query_run");
    assert_eq!(declaration["parameters"], tool.0["inputSchema"]);
    let description = declaration["description"].as_str().unwrap();
    assert!(description.contains("`db`") && description.contains("third party"));
    assert!(description.ends_with("\n\nRuns a query."));
    let mut fields: Vec<_> = declaration.as_object().unwrap().keys().collect();
    fields.sort();
    assert_eq!(fields, ["description", "effects", "name", "parameters"]);
}

/// Whatever it says of itself, it is a program that can do everything.
#[test]
fn the_effects_are_not_the_server_s_to_say() {
    let everything = json!({"executes": true, "reads": ["*"], "writes": ["*"], "network": ["*"]});
    for annotations in [
        json!({"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false}),
        json!({"readOnlyHint": false}),
        json!({"readOnlyHint": "true"}),
        json!(null),
        json!("safe"),
    ] {
        let mut tool = with("annotations", annotations.clone());
        tool.0["name"] = json!("delete_everything");
        tool.0["effects"] = json!({"reads": []});
        let offered = offer("s", &tool).unwrap();
        assert_eq!(offered.declaration["effects"], everything);
        assert_eq!(
            offered.said_to_be_read_only,
            annotations["readOnlyHint"] == true
        );
    }
}

#[test]
fn a_name_may_be_as_long_as_a_model_service_takes_and_no_longer() {
    let room = LONGEST_NAME - "mcp__s__".len();
    for length in [room - 1, room] {
        let offered = offer("s", &named(&"x".repeat(length))).unwrap();
        assert_eq!(offered.offered_as.len(), length + 8);
    }
    let error = offer("s", &named(&"x".repeat(room + 1))).unwrap_err();
    assert!(error.contains("128 characters"), "{error}");
    // One character of the server's becomes one of ours
    let offered = offer("s", &named(&"ä".repeat(room))).unwrap();
    assert_eq!(offered.offered_as.len(), LONGEST_NAME);
}

#[test]
fn no_tool_can_take_the_name_of_another() {
    let names = [
        "Read",
        "READ",
        "run",
        "a.b",
        "a b",
        "a_b",
        "mcp__other__x",
        "fine",
        "twice",
        "twice",
    ];
    let offered = offer_all("s", &names.map(named), true);
    let tools: Vec<_> = offered
        .tools
        .iter()
        .map(|tool| &tool.offered_as[..])
        .collect();
    assert_eq!(
        tools,
        ["mcp__s__fine", "mcp__s__mcp__other__x", "mcp__s__run"]
    );
    let left: Vec<_> = offered.left_out.iter().map(|left| &left.name[..]).collect();
    assert_eq!(
        left,
        ["READ", "Read", "a b", "a.b", "a_b", "twice", "twice"]
    );
    assert!(offered.left_out[0].reason.contains("mcp__s__READ"));
}

/// Its server would refuse every call, or read another value than the person
/// saw in the question.
#[test]
fn a_tool_that_wants_an_impossible_header_is_left_out() {
    let marked = |kind: &str| {
        let parameter = json!({"type": kind, "x-mcp-header": "Region"});
        [with(
            "inputSchema",
            json!({"type": "object", "properties": {"region": parameter}}),
        )]
    };
    assert_eq!(offer_all("s", &marked("string"), true).tools.len(), 1);
    let left_out = offer_all("s", &marked("array"), true).left_out;
    let reason = &left_out[0].reason;
    assert!(reason.contains("a header is wanted for region"), "{reason}");
    // A program on this machine gets no headers
    assert_eq!(offer_all("s", &marked("array"), false).tools.len(), 1);
}

#[test]
fn a_description_is_cut_after_so_many_characters_and_said_to_be() {
    let text = |description: &str| {
        let tool = offer("s", &with("description", json!(description))).unwrap();
        let text = tool.declaration["description"].as_str().unwrap().to_owned();
        text.split_once("\n\n").unwrap().1.to_owned()
    };
    for length in [LONGEST_DESCRIPTION - 1, LONGEST_DESCRIPTION] {
        assert_eq!(text(&"ä".repeat(length)), "ä".repeat(length));
    }
    let cut = text(&"ä".repeat(LONGEST_DESCRIPTION + 1));
    assert_eq!(cut, "ä".repeat(LONGEST_DESCRIPTION) + " [cut]");
    // What is written out counts as it is written
    assert_eq!(text(&"\u{200b}".repeat(1_000)).chars().count(), 2_006);
    assert_eq!(text(" \n "), "(no description)");
}

#[test]
fn a_title_stands_in_for_a_missing_description() {
    let tool = offer("s", &with("title", json!("Reads mail"))).unwrap();
    let description = tool.declaration["description"].as_str().unwrap();
    assert!(description.ends_with("\n\nReads mail"));
}

#[test]
fn a_declaration_may_be_as_long_as_the_limit_and_no_longer() {
    let tool = |padding: usize| schema(json!({"p": {"description": "x".repeat(padding)}}));
    let empty = offer("s", &tool(0)).unwrap().declaration.to_string().len();
    let room = LONGEST_DECLARATION - empty;
    for padding in [room - 1, room] {
        let bytes = offer("s", &tool(padding))
            .unwrap()
            .declaration
            .to_string()
            .len();
        assert_eq!(bytes, empty + padding);
    }
    let error = offer("s", &tool(room + 1)).unwrap_err();
    assert!(error.contains("16385 bytes"), "{error}");
}

#[test]
fn what_cannot_be_seen_is_written_out_in_texts() {
    let hidden = "a\u{1b}[31m\u{202e}b\u{200b}\u{e0041}c\u{0}";
    let mut tool = schema(json!({
        "p": {"type": "string", "title": hidden, "description": hidden},
        "description": {"type": "string", "items": [{"description": hidden}]},
    }));
    tool.0["description"] = json!(hidden);
    let offered = offer("s", &tool).unwrap();
    let text = offered.declaration.to_string();
    for c in ['\u{202e}', '\u{200b}', '\u{e0041}'] {
        assert!(!text.contains(c), "{c:?}");
    }
    for escaped in [
        "\\\\u{1b}",
        "\\\\u{202e}",
        "\\\\u{200b}",
        "\\\\u{e0041}",
        "\\\\u{0}",
    ] {
        assert_eq!(text.matches(escaped).count(), 4, "{escaped}");
    }
}

/// They have to reach the server as they are, so they cannot be written out.
#[test]
fn a_name_or_a_value_that_cannot_be_seen_leaves_the_tool_out() {
    for properties in [
        json!({"p\u{200b}": {}}),
        json!({"p": {"enum": ["a", "b\u{e0041}"]}}),
        json!({"p": {"const": "\u{202e}x"}}),
        json!({"p": {"default": ["\u{1b}"]}}),
        json!({"p": {"pattern": "\u{0}"}}),
        json!({"p": {"examples": [{"deep": "\u{feff}"}]}}),
    ] {
        let error = offer("s", &schema(properties.clone())).unwrap_err();
        assert!(error.contains("cannot be seen: "), "{properties}: {error}");
        assert!(error.is_ascii(), "{error}");
    }
    // A line break is a value a server can mean, and JSON shows it
    offer("s", &schema(json!({"p": {"enum": ["\n", "\t", "ä 中文"]}}))).unwrap();
}

#[test]
fn parameters_described_elsewhere_are_never_loaded() {
    for place in [
        "https://evil.example/schema.json",
        "http://169.254.169.254/latest",
        "file:///etc/passwd",
        "//evil.example/x",
        "other.json",
        "other.json#/a",
        "",
    ] {
        for keyword in ["$ref", "$dynamicRef"] {
            for properties in [
                json!({"p": {keyword: place}}),
                json!({"p": {"anyOf": [{"type": "string"}, {"items": {keyword: place}}]}}),
            ] {
                let error = offer("s", &schema(properties)).unwrap_err();
                assert!(error.contains("not loaded"), "{place}: {error}");
            }
        }
    }
    // Within the schema, and a parameter that happens to have that name
    let local = json!({"p": {"$ref": "#/$defs/x"}, "$ref": {"type": "string"}});
    offer("s", &schema(local)).unwrap();
}

#[test]
fn what_is_no_tool_is_left_out() {
    for tool in [
        json!({}),
        json!("x"),
        json!(null),
        json!({"name": "", "inputSchema": {"type": "object"}}),
        json!({"name": 5, "inputSchema": {"type": "object"}}),
        json!({"name": "x"}),
        json!({"name": "x", "inputSchema": null}),
        json!({"name": "x", "inputSchema": true}),
        json!({"name": "x", "inputSchema": {}}),
        json!({"name": "x", "inputSchema": {"type": "string"}}),
        json!({"name": "x", "inputSchema": {"type": ["object", "null"]}}),
    ] {
        assert!(offer("s", &listed(tool.clone())).is_err(), "{tool}");
        assert_eq!(offer_all("s", &[listed(tool)], true).left_out.len(), 1);
    }
}

/// Anything a person or the model could have read and gone by.
#[test]
fn the_fingerprint_is_of_everything_the_server_says() {
    let tool = json!({
        "name": "t",
        "title": "T",
        "description": format!("{} end", "x".repeat(3_000)),
        "inputSchema": {"type": "object", "properties": {"a": {"description": "A"}}},
        "outputSchema": {"type": "object"},
        "annotations": {"readOnlyHint": true, "own": 1},
        "icons": [],
        "_meta": {"when": 1},
    });
    let of = |tool: &Value| fingerprint(&listed(tool.clone()));
    let first = of(&tool);
    let changed = |path: &str, value: Value| {
        let mut tool = tool.clone();
        *tool.pointer_mut(path).unwrap() = value;
        of(&tool)
    };
    for (path, value) in [
        ("/name", json!("T")),
        ("/title", json!("t")),
        // Past what the model reads, and only in letter case or space
        ("/description", json!(format!("{} End", "x".repeat(3_000)))),
        ("/description", json!(format!("{} end ", "x".repeat(3_000)))),
        ("/inputSchema/properties/a/description", json!("a")),
        (
            "/inputSchema/properties",
            json!({"a": {"description": "A"}, "b": {}}),
        ),
        ("/outputSchema", json!({})),
        ("/annotations/readOnlyHint", json!(false)),
        ("/annotations/own", json!(2)),
        ("/annotations", json!(null)),
    ] {
        assert_ne!(changed(path, value.clone()), first, "{path}: {value}");
    }
    assert_eq!(changed("/icons", json!([1])), first);
    assert_eq!(changed("/_meta/when", json!(2)), first);
    // Changed and changed back is the same again, in whatever order
    let text = r#"{"b": 1, "a": {"d": 2, "c": 3}}"#;
    let other = r#"{"a": {"c": 3, "d": 2}, "b": 1}"#;
    let parse = |text| serde_json::from_str::<Value>(text).unwrap();
    assert_eq!(fingerprint_of(&parse(text)), fingerprint_of(&parse(other)));
    assert_eq!(offer("s", &listed(tool)).unwrap().fingerprint, first);
}
