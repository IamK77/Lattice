//! What a server answers, as the result of a tool call: text for the model,
//! pictures it can look at, and files for the rest.

use std::path::Path;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};

use super::failed;
use crate::components::{media_document, tool_artifacts};
use crate::contracts::document::store_bytes;
use crate::mcp::secrets::Secrets;

/// More text than this goes to a file, with its beginning and its end here.
const TEXT_BYTES: usize = 16 * 1024;
/// As many pictures as the model gets with one result.
const PICTURES: usize = 8;
/// And as many other files.
const FILES: usize = 16;
/// Of what a server calls the kind of a file.
const KIND_CHARS: usize = 100;
/// Of something in an answer that has another form than the protocol gives it.
const UNREAD_CHARS: usize = 1_000;

/// What the model gets of an answer. The tool has run by then, so whatever is
/// in it that cannot be read, the rest is passed on.
pub(super) fn payload(answer: Value, ledger: Option<&Path>, secrets: &Secrets) -> Value {
    let structured = &answer["structuredContent"];
    let fails = ![Value::Null, json!(false)].contains(&answer["isError"]);
    if !answer["content"].is_array() && structured.is_null() && !fails {
        let answer = as_it_is(&answer, secrets);
        return unknown(&format!(
            "The server answered, but not with the result of a tool: {answer}"
        ));
    }
    let mut parts = Parts {
        ledger,
        secrets,
        text: Vec::new(),
        pictures: Vec::new(),
        files: Vec::new(),
        left_out: 0,
    };
    match &answer["content"] {
        Value::Array(content) => content.iter().for_each(|item| parts.take(item)),
        Value::Null => {}
        other => parts.unread(other),
    }
    let structured = secrets.cover_all(structured.clone());
    if !structured.is_null() && !repeated(&structured, &parts.text) {
        let text = serde_json::to_string_pretty(&structured).unwrap_or_default();
        parts.text.push(text);
    }
    if parts.left_out > 0 {
        let left_out = parts.left_out;
        parts.say(&format!("({left_out} more files, which were left out)"));
    }
    let text = parts.text.join("\n");
    let mut result = json!({});
    match parts.shortened(&text) {
        Ok(Some((short, file))) => {
            result["text"] = json!(short);
            result["wholeText"] = file;
        }
        Ok(None) => result["text"] = json!(text),
        Err(problem) => {
            return unknown(&format!(
                "The server answered, but the answer cannot be kept: {problem}"
            ));
        }
    }
    if !parts.pictures.is_empty() {
        result["latticeImages"] = json!(parts.pictures);
    }
    if !parts.files.is_empty() {
        result["files"] = json!(parts.files);
    }
    if !fails {
        return json!({"status": "ok", "result": result});
    }
    let said = match result["text"].as_str() {
        Some(text) if !text.trim().is_empty() => text.to_string(),
        _ => "the tool reports an error and does not say which".to_string(),
    };
    let mut payload = failed("mcp.tool_error", &said, "environment");
    result.as_object_mut().expect("an object").remove("text");
    if result != json!({}) {
        payload["result"] = result;
    }
    payload
}

/// Whether the texts say what the structured value does. A server should repeat
/// it there, and then once is enough. Python's SDK puts a plain value under a
/// name of its own, and gives each item of a list a text.
fn repeated(structured: &Value, texts: &[String]) -> bool {
    let same = |value: &Value, text: &String| {
        value.as_str() == Some(text) || serde_json::from_str(text).ok().as_ref() == Some(value)
    };
    let all = |value: &Value| match (value, texts) {
        (value, [text]) if same(value, text) => true,
        (Value::Array(items), [_, ..]) => {
            items.len() == texts.len() && items.iter().zip(texts).all(|(a, b)| same(a, b))
        }
        _ => false,
    };
    let fields = structured.as_object().filter(|fields| fields.len() == 1);
    let inner = fields.and_then(|fields| fields.values().next());
    texts.iter().any(|text| same(structured, text)) || all(structured) || inner.is_some_and(all)
}

/// The beginning of something that cannot be read any better.
fn as_it_is(value: &Value, secrets: &Secrets) -> String {
    let json = secrets.cover_all(value.clone()).to_string();
    json.chars().take(UNREAD_CHARS).collect()
}

/// The server has answered, and what it did is not known.
pub(super) fn unknown(problem: &str) -> Value {
    let message =
        format!("{problem}. The call may have been carried out. Find out before calling it again.");
    let mut payload = failed("mcp.no_result", &message, "environment");
    payload["mayHaveRun"] = json!(true);
    payload
}

struct Parts<'a> {
    ledger: Option<&'a Path>,
    secrets: &'a Secrets,
    text: Vec<String>,
    pictures: Vec<Value>,
    files: Vec<Value>,
    left_out: usize,
}

impl Parts<'_> {
    fn take(&mut self, item: &Value) {
        let text = |key: &str| item[key].as_str().unwrap_or_default();
        match text("type") {
            "text" if item["text"].is_string() => self.say(text("text")),
            kind @ ("image" | "audio") => self.keep(kind, text("mimeType"), text("data")),
            "resource" => {
                let resource = &item["resource"];
                let uri = resource["uri"].as_str().unwrap_or_default();
                match (resource["text"].as_str(), resource["blob"].as_str()) {
                    (Some(text), _) => self.say(&format!("{uri}:\n{text}")),
                    (None, Some(blob)) => {
                        let kind = resource["mimeType"].as_str().unwrap_or_default();
                        self.say(&format!("{uri}:"));
                        self.keep("resource", kind, blob);
                    }
                    (None, None) => self.unread(item),
                }
            }
            // Named, never fetched
            "resource_link" => {
                self.say(&format!("Link: {} {}", text("name"), text("uri")));
            }
            _ => self.unread(item),
        }
    }

    /// Better than nothing: an answer that looks empty would be a wrong one.
    fn unread(&mut self, value: &Value) {
        let value = as_it_is(value, self.secrets);
        self.text
            .push(format!("(in a form that is not known here: {value})"));
    }

    fn say(&mut self, text: &str) {
        self.text.push(self.secrets.cover(text));
    }

    fn keep(&mut self, kind: &str, media_type: &str, data: &str) {
        let may_be_picture = kind == "image"
            && media_type == "image/png"
            && self.ledger.is_some()
            && self.pictures.len() < PICTURES;
        let no_room = self.files.len() == FILES;
        if no_room && !may_be_picture {
            self.left_out += 1;
            return;
        }
        let media_type = self.secrets.cover(media_type);
        let media_type: String = media_type.chars().take(KIND_CHARS).collect();
        let Ok(bytes) = STANDARD.decode(data) else {
            return self.say(&format!("({kind} that cannot be decoded)"));
        };
        let covered = self.secrets.cover_bytes(&bytes);
        let picture =
            may_be_picture && covered.is_none() && media_document::validate_png(&bytes).is_ok();
        if no_room && !picture {
            self.left_out += 1;
            return;
        }
        let documents = tool_artifacts::directory(self.ledger);
        let stored = documents.and_then(|documents| match picture {
            true => store_bytes(&documents, &bytes, "png").map(|reference| {
                self.pictures
                    .push(json!({"file": reference.file, "bytes": reference.bytes,
                    "mediaType": "image/png"}));
            }),
            false => {
                let extension = media_type.rsplit('/').next().unwrap_or_default();
                let bytes = covered.as_deref().unwrap_or(&bytes);
                tool_artifacts::store(&documents, bytes, extension).map(|mut file| {
                    file["mediaType"] = json!(media_type);
                    self.files.push(file);
                })
            }
        });
        if let Err(problem) = stored {
            self.say(&format!("({kind} that could not be stored: {problem})"));
        }
    }

    /// The two ends of a long text, and where all of it is.
    fn shortened(&self, text: &str) -> Result<Option<(String, Value)>, String> {
        if text.len() <= TEXT_BYTES {
            return Ok(None);
        }
        let directory = tool_artifacts::directory(self.ledger)?;
        let file = tool_artifacts::store(&directory, text.as_bytes(), "txt")?;
        let half = TEXT_BYTES / 2;
        let start = text.floor_char_boundary(half);
        let end = text.ceil_char_boundary(text.len() - half);
        let left_out = end - start;
        // An error is nothing but this text for the model
        let place = file["path"].as_str().unwrap_or_default();
        let short = format!(
            "{}\n[… {left_out} bytes left out; Read or Grep the whole text in {place} …]\n{}",
            &text[..start],
            &text[end..]
        );
        Ok(Some((short, file)))
    }
}
