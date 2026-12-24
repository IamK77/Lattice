//! Frontend command descriptions shared by completion and the help panel.
//! Execution belongs to the interaction coordinator, never the runtime core.

pub(super) struct Slash {
    pub(super) name: &'static str,
    pub(super) summary: &'static str,
}

pub(super) const SLASH: &[Slash] = &[
    Slash {
        name: "/help",
        summary: "list the commands",
    },
    Slash {
        name: "/clear",
        summary: "clear the screen (the log keeps everything)",
    },
    Slash {
        name: "/effort",
        summary: "how hard the model thinks (/effort off|low|medium|high|max)",
    },
    Slash {
        name: "/context",
        summary: "how full the context window is",
    },
    Slash {
        name: "/permission",
        summary: "show or set this interface's temporary permission (/permission on|off)",
    },
    Slash {
        name: "/grants",
        summary: "open the conversation grants panel to inspect or revoke grants",
    },
    Slash {
        name: "/revoke",
        summary: "remove a flow grant (/revoke <grant-id>); no rollback",
    },
    Slash {
        name: "/undo",
        summary: "go back to before something you said: files, conversation, or both",
    },
    Slash {
        name: "/compact",
        summary: "summarize older messages now (uses tokens)",
    },
    Slash {
        name: "/background",
        summary: "what is running or waiting away from this conversation",
    },
    Slash {
        name: "/usage",
        summary: "how much has been spent, day by day",
    },
    Slash {
        name: "/config",
        summary: "what is set, and which file says so",
    },
    Slash {
        name: "/components",
        summary: "what is assembled right now",
    },
    Slash {
        name: "/model",
        summary: "which model does the thinking (/model, or /model <name>)",
    },
    Slash {
        name: "/notify",
        summary: "call you when a turn ends or waits for you (/notify on|off)",
    },
    Slash {
        name: "/uninstall",
        summary: "take out a component that was installed (/uninstall <instance>)",
    },
    Slash {
        name: "/exit",
        summary: "quit lattice",
    },
    // Preserve /ex as the existing exit completion; /exp selects experts.
    Slash {
        name: "/experts",
        summary: "create, inspect and manage reusable experts",
    },
    Slash {
        name: "/btw",
        summary: "open a side conversation (/btw [question])",
    },
    Slash {
        name: "/tab",
        summary: "switch conversation (/tab [number], Ctrl-PgUp/PgDn)",
    },
    Slash {
        name: "/back",
        summary: "return to this side conversation's parent",
    },
];

/// Computed from actual names: a fixed column was outgrown by /uninstall.
pub(super) fn slash_col() -> usize {
    SLASH
        .iter()
        .map(|c| c.name.chars().count())
        .max()
        .unwrap_or(0)
        + 2
}
