//! Keys in an answer that arrives in pieces. The ledger replaces them in what
//! it records; a piece is passed on before anything is recorded, and may end
//! in the middle of one.

use lattice::kernel::log::REDACTED;

#[derive(Default)]
pub(super) struct Veil {
    secrets: Vec<String>,
    /// The end of what came so far, if a secret could begin there
    held: String,
}

impl Veil {
    pub fn new(mut secrets: Vec<String>) -> Self {
        secrets.retain(|secret| !secret.is_empty());
        // One may be the beginning of another
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        Self {
            secrets,
            held: String::new(),
        }
    }

    /// What can be passed on now.
    pub fn pass(&mut self, piece: &str) -> String {
        let mut text = std::mem::take(&mut self.held) + piece;
        let begins_one = |at: &usize| {
            let end = &text[*at..];
            self.secrets
                .iter()
                .any(|secret| secret.len() > end.len() && secret.starts_with(end))
        };
        let mut cut = text
            .char_indices()
            .map(|(at, _)| at)
            .find(begins_one)
            .unwrap_or(text.len());
        // Not through the middle of one that is there already
        while let Some(start) = self.secrets.iter().find_map(|secret| {
            let mut found = text.match_indices(secret.as_str()).map(|(at, _)| at);
            found.find(|at| *at < cut && cut < at + secret.len())
        }) {
            cut = start;
        }
        self.held = text.split_off(cut);
        self.covered(text)
    }

    /// The rest, once nothing more comes.
    pub fn rest(&mut self) -> String {
        let rest = std::mem::take(&mut self.held);
        self.covered(rest)
    }

    fn covered(&self, text: String) -> String {
        let cover = |text: String, secret: &String| text.replace(secret.as_str(), REDACTED);
        self.secrets.iter().fold(text, cover)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_is_replaced_wherever_the_pieces_are_cut() {
        let text = "é key-1234 and key-1234567, not key-12.";
        let expected = format!("é {REDACTED} and {REDACTED}, not key-12.");
        let characters: Vec<char> = text.chars().collect();
        for size in 1..=characters.len() {
            let secrets = vec!["key-1234567".to_string(), String::new()];
            let mut veil = Veil::new([secrets, vec!["key-1234".to_string()]].concat());
            let mut shown = String::new();
            for piece in characters.chunks(size) {
                shown += &veil.pass(&piece.iter().collect::<String>());
            }
            shown += &veil.rest();
            assert_eq!(shown, expected, "{size}");
        }
    }

    #[test]
    fn a_secret_that_ends_as_it_begins_is_not_cut() {
        let text = "abcab, abcabcab.";
        for size in 1..=text.len() {
            let mut veil = Veil::new(vec!["abcab".into()]);
            let pieces = text.as_bytes().chunks(size);
            let mut shown: String = pieces
                .map(|piece| veil.pass(std::str::from_utf8(piece).unwrap()))
                .collect();
            shown += &veil.rest();
            assert!(!shown.contains("abcab"), "{size}: {shown}");
            assert!(
                shown.starts_with(&format!("{REDACTED}, {REDACTED}")),
                "{size}: {shown}"
            );
        }
    }

    #[test]
    fn what_cannot_begin_a_secret_is_not_held_back() {
        let mut veil = Veil::new(vec!["secret".into()]);
        assert_eq!(veil.pass("plain text"), "plain text");
        assert_eq!(veil.pass("a sec"), "a ");
        assert_eq!(veil.pass("ond"), "second");
        assert_eq!(veil.rest(), "");
    }
}
