//! Setup in a window of 60 columns.
use super::*;

/// All of `text` is on the page, and none of its English words is cut.
fn assert_whole(page: &str, text: &str) {
    let squeezed = |s: &str| s.split_whitespace().collect::<String>();
    assert!(
        squeezed(page).contains(&squeezed(text)),
        "missing {text:?}: {page}"
    );
    for word in text.split_whitespace().filter(|word| word.is_ascii()) {
        assert!(
            page.lines().any(|row| row.contains(word)),
            "{word:?} is cut: {page}"
        );
    }
}

#[test]
fn a_narrow_window_keeps_words_whole_and_adds_no_page_when_the_text_fits() {
    let messages: serde_json::Value =
        serde_json::from_str(include_str!("../../src/bin/lattice/setup/messages.json")).unwrap();
    let steps: [(&[u8], &str, &[&str]); 9] = [
        (b"\x1b[B\r", "Protocol", &["SelectHelp"]),
        (b"\r", "Endpoint", &["InputHelp"]),
        (
            b"https://example.invalid/v1\r",
            "CredentialMenu",
            &["SelectHelp"],
        ),
        (b"\r", "ApiKey", &["KeyWarning", "SecretHelp"]),
        (
            b"SYNTHETIC_NARROW_KEY\r",
            "ModelMenu",
            &["DiscoveryNotice", "SelectHelp"],
        ),
        (b"\x1b[B\r", "ModelIdentifier", &["InputHelp"]),
        (
            b"synthetic-model\r",
            "ContextInput",
            &["LimitsMissing", "TokenHelp"],
        ),
        (b"32k\r", "OutputInput", &["TokenHelp"]),
        (
            b"4k\r",
            "Review",
            &["UncertainCapabilities", "SaveContinue", "MoreSettings"],
        ),
    ];
    for (language, locale) in [("en", "en_US.UTF-8"), ("zh", "zh_CN.UTF-8")] {
        let text = |id: &str| {
            let text = messages[id][language].as_str().unwrap();
            text.replace("{0}", "https://example.invalid/v1/models")
        };
        let home = tempfile::tempdir().unwrap();
        let mut terminal = Terminal::with_size(home.path(), &[], locale, 24, 60);
        terminal.wait_prompt(&text("Home"));
        for (keys, question, shown) in &steps {
            terminal.send(keys);
            // A page of details would come first, and would not go away.
            terminal.wait_prompt(&text(question));
            let page = terminal.parser.screen().contents();
            for id in *shown {
                assert_whole(&page, &text(id));
            }
        }
        terminal.send(b"\x03");
        terminal.exited_cleanly();
    }
}
