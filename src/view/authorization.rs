//! What a permission request asks, in the parts a card needs to show it.
use serde_json::Value;

use crate::experts::{activation, management};
use crate::workshop::INSTALL_TOOL;

/// One permission request, ready to be read. All text is safe to print: a
/// character that would not show is written out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuthorizationRequest {
    /// The question, in one line
    pub title: String,
    /// What exactly is asked for, complete
    pub subject: String,
    /// What else to know before answering
    pub notes: Vec<String>,
    /// What allowing it for the whole conversation would allow
    pub covers: String,
    /// What that permission does not look at; empty when there is nothing to say
    pub beyond: String,
}

/// Read the question out of the event that asks it, and out of the arguments of
/// the call it is about; `Value::Null` when those are not at hand. An unknown
/// kind still says which tool asks and for what.
pub fn authorization_request(payload: &Value, arguments: &Value) -> AuthorizationRequest {
    let tool = payload["tool"].as_str().unwrap_or("something");
    let summary = payload["summary"].as_str().unwrap_or_default();
    let mut request = AuthorizationRequest {
        title: format!("Allow {tool}?"),
        subject: summary.to_string(),
        covers: "only this same request".into(),
        ..Default::default()
    };
    if let Some(origin) = payload["origin"].as_object() {
        from_a_server(&mut request, origin, payload, arguments);
    } else if summary.starts_with(&format!("Call {tool} with ")) {
        // A rule of the assembly's asks about this tool
        request.title = format!("Call {tool}?");
        request.subject = given(payload, arguments);
        if covers_any_call(payload) {
            request.covers = format!("{tool}, until it describes itself differently");
            request.beyond = "with any arguments".into();
        }
    } else if let Some(grants) = payload["grants"].as_array() {
        request.title = match tool {
            "Run" => "Run this command?".into(),
            _ => format!("Let {tool} run this command?"),
        };
        request.subject = without(summary, "Execute this shell operation: ");
        if let Some(directory) = arguments["cwd"].as_str() {
            request.notes.push(format!("In {directory}"));
        }
        let expert = payload["expert"].as_object();
        if arguments["background"] == true {
            let runs_on = match expert {
                None => "In the background: it keeps running when you interrupt.",
                // It runs in the expert's own stream, which closes after it
                Some(_) => "In the background: it ends with the expert at the latest.",
            };
            request.notes.push(runs_on.into());
        }
        if let Some(expert) = expert {
            let name = expert.get("name").and_then(Value::as_str).unwrap_or("?");
            let job = expert.get("job").map(Value::to_string).unwrap_or_default();
            // In the title: a long command would push a note off the card.
            request.title = format!("Let the expert {name} run this command?");
            request.notes.insert(0, format!("The expert is job {job}."));
        }
        request.covers = covers(grants);
        if grants.is_empty() {
            request
                .notes
                .push("A rule in your configuration asks for this every time.".into());
        } else if grants.iter().any(|grant| grant["kind"] == "command_prefix") {
            request.beyond = "in any directory, whatever the program does".into();
        }
        if expert.is_some() && !grants.is_empty() {
            // The permission is the conversation's, not that expert's
            let shared = "here and for every expert";
            request.beyond = match request.beyond.as_str() {
                "" => shared.into(),
                beyond => format!("{shared}, {beyond}"),
            };
        }
    } else if payload["confirmation"] == "expert-delete" {
        request.title = "Delete this expert?".into();
    } else if let Some(admits) = payload["admits"].as_str().filter(|kind| !kind.is_empty()) {
        request.title = match (tool, admits) {
            (activation::ACTIVATE, _) => "Activate this expert?".into(),
            (management::SAVE, _) => "Save this expert?".into(),
            (INSTALL_TOOL, _) => "Install a component that the model wrote?".into(),
            (_, "components") => "Install this component?".into(),
            (_, "skills") => "Install this skill?".into(),
            _ => format!("Let {tool} add new {admits}?"),
        };
        // The summary usually reads "tool: subject"
        request.subject = without(summary, &format!("{tool}:"));
        // The code that will run, whatever else the call names. The workshop
        // takes them in this order.
        let code = arguments["handler"]
            .as_str()
            .or(arguments["source"].as_str())
            .filter(|_| tool == INSTALL_TOOL);
        if let Some(code) = code {
            let name = arguments["instance"].as_str().unwrap_or_default();
            request.subject = format!("{name}\n{code}");
            // What the model will read about it from then on.
            let tool = arguments["tool_name"].as_str().unwrap_or_default();
            let says = arguments["tool_description"].as_str().unwrap_or_default();
            if !tool.is_empty() || !says.is_empty() {
                request.notes.push(format!("Its tool: {tool}. {says}"));
            }
        }
        request.notes.extend(powers(&payload["effects"]));
    } else if tool == "Browser" {
        request.title = "Do this in the browser?".into();
        request.subject = without(
            summary,
            "Execute this exact batch in the isolated browser (screenshots are sent to the model): ",
        );
        request
            .notes
            .push("In a browser of its own. Screenshots are sent to the model.".into());
    }
    request.title = printable(&request.title).replace('\n', " ");
    // In this order, and only what a shell skips too: the rest is shown.
    let shown = printable(&request.subject);
    request.subject = shown.trim_matches([' ', '\n']).to_string();
    for note in &mut request.notes {
        *note = printable(note).replace('\n', " ");
    }
    request.covers = printable(&request.covers).replace('\n', " ");
    request
}

/// A call to a tool that somebody else's server offers. What the server says
/// about the tool is shown as its word.
fn from_a_server(
    request: &mut AuthorizationRequest,
    origin: &serde_json::Map<String, Value>,
    payload: &Value,
    arguments: &Value,
) {
    let name = |key: &str| origin.get(key).and_then(Value::as_str).unwrap_or("?");
    let (server, tool) = (name("server"), name("tool"));
    request.title = format!("Call {tool} on the MCP server {server}?");
    request.subject = given(payload, arguments);
    if origin.get("saidToBeReadOnly") == Some(&Value::Bool(true)) {
        let claim = "The server says that this only reads. Lattice cannot check that.";
        request.notes.push(claim.into());
    }
    if covers_any_call(payload) {
        request.covers = format!("{tool} on {server}, until it describes itself differently");
        request.beyond = "with any arguments".into();
    }
}

/// The arguments of a call, for a person.
fn given(payload: &Value, arguments: &Value) -> String {
    match arguments {
        // Not at hand: the summary has them on one line
        Value::Null => payload["summary"].as_str().unwrap_or_default().to_string(),
        Value::Object(none) if none.is_empty() => "without arguments".into(),
        _ => serde_json::to_string_pretty(arguments).unwrap_or_else(|_| arguments.to_string()),
    }
}

fn covers_any_call(payload: &Value) -> bool {
    let grants = payload["grants"].as_array();
    grants.is_some_and(|grants| !grants.is_empty() && grants.iter().all(|g| g["kind"] == "tool"))
}

/// The same as lines of text, for a place without a card.
pub fn authorization_description(payload: &Value) -> String {
    let request = authorization_request(payload, &Value::Null);
    let covers = match request.covers.as_str() {
        "" => String::new(),
        covers => format!("for this conversation: {covers}"),
    };
    let mut text = request.title;
    for part in [request.subject, request.notes.join("\n"), covers] {
        for line in part.lines() {
            text.push_str("\n    ");
            text.push_str(line);
        }
    }
    text
}

fn without(text: &str, prefix: &str) -> String {
    text.strip_prefix(prefix).unwrap_or(text).to_string()
}

fn covers(grants: &[Value]) -> String {
    let mut open = 0;
    let mut parts: Vec<String> = Vec::new();
    for grant in grants {
        let part = match (grant["kind"].as_str(), grant["prefix"].as_array()) {
            (Some("command_prefix"), Some(prefix)) => {
                open += 1;
                let words: Vec<String> = prefix.iter().map(argument).collect();
                format!("{} …", words.join(" "))
            }
            (Some("exact_arguments"), _) => "only this same command".into(),
            // Never leave out what is not understood.
            _ => grant.to_string(),
        };
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    let mut text = parts.join("; ");
    match open {
        0 => {}
        1 => text.push_str(", with any further arguments"),
        _ => text.push_str(", each with any further arguments"),
    }
    text
}

/// One word of a command, quoted when its end would be unclear without.
fn argument(value: &Value) -> String {
    match value.as_str() {
        Some(word)
            if !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_./:-=+@%,".contains(c)) =>
        {
            word.to_string()
        }
        _ => value.to_string(),
    }
}

/// What the thing may do once it is let in. A source alone does not tell.
fn powers(effects: &Value) -> Option<String> {
    let mut powers = Vec::new();
    if effects["executes"] == true {
        powers.push("run programs");
    }
    for (key, label) in [
        ("writes", "write files"),
        ("network", "reach the network"),
        ("reads", "read files"),
    ] {
        if effects[key].as_array().is_some_and(|list| !list.is_empty()) {
            powers.push(label);
        }
    }
    (!powers.is_empty()).then(|| format!("Once in, it may {}.", powers.join(", ")))
}

/// Write out what a terminal would act on or show as nothing, so that what is
/// read is what is approved. Line breaks stay.
pub fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text.chars().peekable();
    let mut before = '\n';
    while let Some(c) = rest.next() {
        match c {
            '\n' => out.push(c),
            '\t' => out.push_str("    "),
            // Says how to draw the symbol before it, as in many emoji.
            '\u{fe0e}' | '\u{fe0f}' if symbol(before) => out.push(c),
            // The wide space between two words of Chinese or Japanese. At an
            // end, or beside anything else, nobody would see it.
            '\u{3000}' if wide(before) && rest.peek().copied().is_some_and(wide) => out.push(c),
            '\u{3000}' => out.extend(c.escape_unicode()),
            c if c.is_control() || unseen(c) => out.extend(c.escape_unicode()),
            c => out.push(c),
        }
        before = c;
    }
    out
}

fn symbol(c: char) -> bool {
    let known = matches!(c, '\u{203c}'..='\u{2bff}' | '\u{1f000}'..='\u{1faff}');
    known && !unseen(c)
}

fn wide(c: char) -> bool {
    c != '\u{3000}' && !unseen(c) && crate::wrap::char_cols(c) == 2
}

/// Characters without a shape of their own: what Unicode lets a program leave
/// out (`Default_Ignorable_Code_Point`), what turns or annotates the text, and
/// spaces that are none to a shell.
pub(crate) fn unseen(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
        | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}'
        | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{2800}')
}

#[cfg(test)]
#[path = "authorization/tests.rs"]
mod tests;
