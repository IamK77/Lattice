//! Looking at a server for a person who decides about it.
//!
//! Nothing here asks and nothing is recorded. All text is safe to print: a
//! character that would not show is written out.

use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::config::{Confirmed, ConfirmedTool, Files, Launch, Server};
use super::era::find_era;
use super::secrets::Secrets;
use super::tools::{offer_all, LeftOut};
use super::{About, Connection, Era, Limits, ListedTool};
use crate::view::printable;

/// What one look at a server found.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub about: About,
    /// To be recorded, if the person agrees
    pub confirmed: Confirmed,
    /// The same tools in the server's own words, in the same order
    pub said: Vec<Said>,
    pub left_out: Vec<LeftOut>,
}

/// All that a server says about a tool and the model could get to read, without
/// anything cut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub name: String,
    pub title: Option<String>,
    pub description: String,
    /// As JSON, with every text in it
    pub parameters: String,
}

impl Said {
    fn by(tool: &ListedTool) -> Self {
        let said = &tool.0;
        let text = |field: &str| said[field].as_str().map(printable);
        Self {
            name: text("name").unwrap_or_default(),
            title: text("title"),
            description: text("description").unwrap_or_default(),
            parameters: printable(&said["inputSchema"].to_string()),
        }
    }
}

/// Start the server, find out which protocol it speaks, and read its tools. It
/// has ended when this returns.
pub fn look(
    files: &Files,
    name: &str,
    launch: &Launch,
    cancel: &CancellationToken,
) -> Result<Look, String> {
    look_within(files, name, launch, None, cancel)
}

fn look_within(
    files: &Files,
    name: &str,
    launch: &Launch,
    start: Option<Duration>,
    cancel: &CancellationToken,
) -> Result<Look, String> {
    let mut limits = Limits::local_server(Duration::from_secs(1));
    limits.start = start.unwrap_or(limits.start);
    let secrets = Secrets::new(launch.fill(files, name)?.secrets);
    let fill = || {
        let filled = launch.fill(files, name).expect("it could be filled before");
        (filled.command, filled.environment)
    };
    // A server can put what it was given into its errors
    let clean = |failure: super::CallFailure| printable(&failure.said(&secrets));
    let era = find_era(fill, limits, cancel).map_err(clean)?;
    let (command, environment) = fill();
    let mut connection =
        Connection::open(command, environment, era, limits, cancel).map_err(clean)?;
    let listed = connection.list_tools(cancel).map_err(clean)?;
    let about = connection.about();
    drop(connection);
    Ok(Look::of(name, era, about, listed, &secrets))
}

impl Look {
    fn of(
        server: &str,
        era: Era,
        about: About,
        listed: Vec<ListedTool>,
        secrets: &Secrets,
    ) -> Self {
        let safe = |text: &str| printable(&secrets.cover(text));
        // What a tool says is recorded and sent to the model as it is, or the
        // tool would not be the one that the server has
        let (telling, listed): (Vec<_>, Vec<_>) =
            listed.into_iter().partition(|tool| secrets.are_in(&tool.0));
        let telling = telling.iter().map(|tool| LeftOut {
            name: safe(tool.0["name"].as_str().unwrap_or_default()),
            reason: "it repeats what a variable holds that you give the server. If that is no \
                     secret, write it into the configuration instead of the variable's name"
                .into(),
        });
        let offered = offer_all(server, &listed);
        let said = |tool: &ConfirmedTool| {
            let own = listed.iter().find(|own| own.0["name"] == tool.name);
            Said::by(own.expect("it was offered from this list"))
        };
        let left_out = offered.left_out.into_iter().map(|left| LeftOut {
            name: printable(&left.name),
            reason: left.reason,
        });
        Self {
            about: About {
                protocol: safe(&about.protocol),
                name: about.name.as_deref().map(safe),
                instructions: about.instructions.as_deref().map(safe),
            },
            said: offered.tools.iter().map(said).collect(),
            left_out: left_out.chain(telling).collect(),
            confirmed: Confirmed {
                era,
                tools: offered.tools,
            },
        }
    }
}

/// How a server's tools differ from the ones that were confirmed, by the names
/// they are offered under.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub new: Vec<String>,
    pub changed: Vec<String>,
    pub gone: Vec<String>,
}

impl Changes {
    pub fn between(before: &Confirmed, now: &Confirmed) -> Self {
        let find = |tools: &[ConfirmedTool], name: &str| -> Option<ConfirmedTool> {
            tools.iter().find(|tool| tool.name == name).cloned()
        };
        let mut changes = Self::default();
        for tool in &now.tools {
            match find(&before.tools, &tool.name) {
                None => changes.new.push(tool.offered_as.clone()),
                // Also when only the way Lattice offers it is another
                Some(old) if old != *tool => changes.changed.push(tool.offered_as.clone()),
                Some(_) => {}
            }
        }
        for tool in &before.tools {
            if find(&now.tools, &tool.name).is_none() {
                changes.gone.push(tool.offered_as.clone());
            }
        }
        changes
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The tools that will run without asking, by the names they are offered under.
pub fn without_asking<'a>(server: &Server, confirmed: &'a Confirmed) -> Vec<&'a str> {
    let free = confirmed
        .tools
        .iter()
        .filter(|tool| server.allows(&tool.name));
    free.map(|tool| tool.offered_as.as_str()).collect()
}

/// Where in a launch a key seems to be written out, instead of the name of a
/// variable that holds it. This is a guess in both directions.
pub fn keys_written_out(launch: &Launch) -> Vec<String> {
    let mut places = Vec::new();
    for (name, value) in &launch.env {
        let secret = ["KEY", "TOKEN", "SECRET", "PASSWORD", "PASSWD", "CREDENTIAL"];
        let named = secret
            .iter()
            .any(|word| name.to_ascii_uppercase().contains(word));
        if like_a_key(value) || (named && !value.is_empty() && !value.contains("${")) {
            places.push(format!("the variable {}", printable(name)));
        }
    }
    for (index, argument) in launch.args.iter().enumerate() {
        if like_a_key(argument) {
            places.push(format!("argument {}", index + 1));
        }
    }
    places
}

fn like_a_key(text: &str) -> bool {
    // `scheme://user:password@host`
    let password = text
        .split_once("://")
        .and_then(|(_, rest)| rest.split('/').next()?.rsplit_once('@'))
        .and_then(|(user, _)| user.split_once(':'))
        .is_some_and(|(_, password)| !password.is_empty() && !password.contains("${"));
    if password {
        return true;
    }
    const BEGINNINGS: [&str; 12] = [
        "sk-",
        "sk_",
        "pk_",
        "rk_",
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "xox",
        "AKIA",
        "AIza",
    ];
    // After `--token=`, `Bearer `, or `user:` in an address
    text.split(|c: char| c.is_whitespace() || "=:@,;\"'/?&".contains(c))
        .any(|word| {
            let plain = |c: char| c.is_ascii_alphanumeric() || "-_.+".contains(c);
            let digits = word.chars().filter(char::is_ascii_digit).count();
            let letters = word.chars().filter(char::is_ascii_alphabetic).count();
            let known = word.len() >= 16 && BEGINNINGS.iter().any(|start| word.starts_with(start));
            // A long word with letters and digits mixed is hardly anything else
            known || (word.len() >= 32 && word.chars().all(plain) && digits >= 4 && letters >= 4)
        })
}

#[cfg(all(test, unix))]
#[path = "setup/tests.rs"]
mod tests;
