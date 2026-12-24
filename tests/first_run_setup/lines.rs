//! The prompts that take text: address, key and model.
use super::*;

impl Terminal {
    /// Send keys and wait until the page is painted with `text` on it. Only a
    /// page that is finished counts: what was there before can still stand
    /// below the rows painted so far.
    fn send_and_see(&mut self, bytes: &[u8], text: &str) -> String {
        self.send(bytes);
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.take_more(text, deadline);
            if !self.bytes.ends_with(b"\x1b[?25h") {
                continue;
            }
            let page = self.parser.screen().contents();
            let page: String = page
                .lines()
                .map(|row| row.trim_end().to_owned() + "\n")
                .collect();
            if page.contains(text) {
                return page;
            }
        }
    }
}

#[test]
fn ctrl_u_clears_and_a_paste_is_a_single_value_that_does_not_submit() {
    let home = tempfile::tempdir().unwrap();
    let mut terminal = Terminal::with_size(home.path(), &[], "en_US.UTF-8", 24, 60);
    terminal.wait_prompt("Choose how to configure the model");
    terminal.send(b"\x1b[B\r");
    terminal.wait_prompt("API format");
    terminal.send(b"\r");
    terminal.wait_prompt("API base URL");
    // Longer than a row, so that a leftover would show.
    let wrong = format!("https://wrong.invalid/{}", "x".repeat(60));
    terminal.send_and_see(wrong.as_bytes(), "xxxx\n");
    let page = terminal.send_and_see(b"\x15", "? API base URL\n");
    assert!(!page.contains("wrong") && !page.contains("xx"), "{page}");
    // Copied together with its key, which this prompt would show.
    let page = terminal.send_and_see(
        b"\x1b[200~https://example.invalid/v1\r\nSYNTHETIC_COPIED_KEY\x1b[201~",
        "# Not pasted.",
    );
    assert!(page.contains("? API base URL\n"), "{page}");
    let page = terminal.send_and_see(
        b"\x1b[200~https://example.invalid/v1\r\n\x1b[201~",
        "? API base URL https://example.invalid/v1\n",
    );
    assert!(!page.contains("Not pasted"), "{page}");
    terminal.send(b"\r");
    terminal.wait_prompt("How should Lattice obtain the key?");
    terminal.send(b"\r");
    terminal.wait_prompt("API key");
    terminal.send_and_see(b"SYNTHETIC_WRONG_KEY", "? API key *******************\n");
    terminal.send_and_see(b"\x15", "? API key\n");
    let page = terminal.send_and_see(
        b"\x1b[200~SYNTHETIC_PASTED_KEY\r\n\x1b[201~",
        "? API key ********************\n",
    );
    assert!(page.contains("Key stays masked"), "{page}");
    terminal.send(b"\r");
    terminal.wait_prompt("2/3 Choose a model");
    terminal.send(b"\x1b[B\r");
    terminal.wait_prompt("Exact model identifier");
    terminal.send_and_see(b"wrong-model", "identifier wrong-model\n");
    terminal.send_and_see(b"\x15", "? Exact model identifier\n");
    terminal.send(b"synthetic-model\r");
    terminal.wait_prompt("Context window in tokens");
    terminal.send(b"32k\r");
    terminal.wait_prompt("Maximum output tokens");
    terminal.send_and_see(b"99k\r", "# Fill in positive context/output limits;");
    terminal.send(b"\x154k\r");
    terminal.wait_prompt("3/3 Review configuration");
    terminal.send(b"\r");
    terminal.wait_prompt("Connection test (optional)");
    terminal.send(b"\x03");
    terminal.exited_cleanly();
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.path().join(".lattice/models.json")).unwrap())
            .unwrap();
    let entry = &saved["models"]["synthetic-model"];
    assert_eq!(entry["baseUrl"], "https://example.invalid/v1");
    assert_eq!(entry["apiKey"], "SYNTHETIC_PASTED_KEY");
    assert_eq!(entry["profile"]["maxOutputTokens"], 4000);
    let output = String::from_utf8_lossy(&terminal.bytes);
    assert!(!output.contains("SYNTHETIC_WRONG_KEY"));
    assert!(!output.contains("SYNTHETIC_COPIED_KEY"));
    assert!(!output.contains("SYNTHETIC_PASTED_KEY"));
}

#[test]
fn every_way_out_of_a_text_prompt_leaves_the_terminal_as_it_was() {
    let home = tempfile::tempdir().unwrap();
    let mut terminal = Terminal::start(home.path());
    terminal.wait_prompt("Choose how to configure the model");
    terminal.send(b"\x1b[B\r");
    terminal.wait_prompt("API format");
    terminal.send(b"\r");
    terminal.wait_prompt("API base URL");
    terminal.send(b"\x1b");
    terminal.wait_prompt("API format");
    terminal.send(b"\r");
    terminal.wait_prompt("API base URL");
    terminal.send(b"https://example.invalid/v1\r");
    terminal.wait_prompt("How should Lattice obtain the key?");
    terminal.send(b"\r");
    terminal.wait_prompt("API key");
    terminal.send(b"SYNTHETIC\x03");
    terminal.wait("Setup exited");
    terminal.exited_cleanly();
    assert!(!terminal.parser.screen().hide_cursor());
    assert!(!terminal.parser.screen().bracketed_paste());
    // Each prompt turns bracketed paste off again before the next turns it on.
    let switches: Vec<bool> = terminal
        .bytes
        .windows(8)
        .filter_map(|w| match w {
            b"\x1b[?2004h" => Some(true),
            b"\x1b[?2004l" => Some(false),
            _ => None,
        })
        .collect();
    assert!(switches.contains(&true));
    assert!(!switches.windows(2).any(|w| w[0] && w[1]), "{switches:?}");
}

#[test]
fn a_page_that_cannot_be_drawn_ends_setup_and_restores_the_terminal() {
    let home = tempfile::tempdir().unwrap();
    // Setup draws on standard error. A terminal of its own can go away while
    // the one with the keyboard stays and shows how it was left.
    let (mut display, stderr) = pty(40, 120);
    let mut terminal =
        Terminal::with_output(home.path(), &[], "en_US.UTF-8", 40, 120, Some(stderr));
    let mut seen = Vec::new();
    let mut wait = |text: &str| {
        let from = seen.len();
        let mut bytes = [0; 8192];
        while !String::from_utf8_lossy(&seen[from..]).contains(text) {
            let mut ready = libc::pollfd {
                fd: display.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let arrived = unsafe { libc::poll(&mut ready, 1, 30_000) } == 1;
            assert!(arrived, "missing {text:?}");
            let n = display.read(&mut bytes).unwrap();
            seen.extend_from_slice(&bytes[..n]);
        }
    };
    wait("Choose how to configure the model");
    terminal.send(b"\x1b[B\r");
    wait("Google Interactions");
    terminal.send(b"\r");
    wait("Tab: complete");
    {
        // Not while another test starts a program, which would hold it open.
        let _held = DESCRIPTORS.lock().unwrap_or_else(|e| e.into_inner());
        drop(display);
    }
    terminal.send(b"h");
    assert!(!terminal.child.wait().unwrap().success());
    terminal.assert_restored();
}
