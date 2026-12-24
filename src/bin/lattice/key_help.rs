//! The keys the bottom line names. Those of an open panel are there too, so the
//! panel does not repeat them. A narrow line names fewer keys, never half of
//! one.
use super::panels;
use super::text::clip;
use lattice::view::View;
use lattice::wrap::str_cols;

pub(super) const JOIN: &str = " · ";

/// As many of `keys` as fit, in their order. The arrows go first, since a list
/// with a mark in it says as much; then the others from the end; what confirms
/// and what leaves are the last.
pub(super) fn fit(keys: &[&str], room: usize) -> Vec<String> {
    let mut kept = keys.to_vec();
    let columns = |kept: &[&str]| {
        let text: usize = kept.iter().map(|key| str_cols(key)).sum();
        text + kept.len().saturating_sub(1) * str_cols(JOIN)
    };
    while kept.len() > 1 && columns(&kept) > room {
        let last = |is: fn(&str) -> bool| kept.iter().rposition(|key| is(key));
        let least = last(|key| key.starts_with(['↑', '←']))
            .or_else(|| last(|key| !key.starts_with("Enter ") && !key.starts_with("Esc ")))
            .or_else(|| last(|key| key.starts_with("Enter ")));
        kept.remove(least.unwrap_or(0));
    }
    kept.into_iter().map(|key| clip(key, room)).collect()
}

/// What the keys do in the panel that is open.
pub(super) fn panel(view: &dyn View) -> &'static [&'static str] {
    match view.panel() {
        Some(panels::AT_COMPONENTS) => &[
            "↑↓ choose",
            "Enter wiring",
            "u remove",
            "← → tabs",
            "Esc close",
        ],
        Some(panels::AT_GRANTS) => {
            if view
                .grant_panel()
                .is_some_and(|panel| panel.confirming.is_some())
            {
                &["Enter confirm revoke", "PgUp/PgDn details", "Esc cancel"]
            } else {
                &[
                    "↑↓ select",
                    "d revoke",
                    "r refresh",
                    "PgUp/PgDn scroll",
                    "Esc close",
                ]
            }
        }
        Some(panels::AT_UNDO) => panels::undo::keys(view),
        Some(panels::AT_MODELS) => panels::models::keys(view),
        Some(panels::AT_EXPERTS) => panels::experts::keys(view),
        _ => &["↑↓ PgUp/PgDn scroll", "← → tabs", "Esc close"],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_narrow_line_drops_whole_keys_and_keeps_enter_and_esc_to_the_last() {
        let keys = [
            "↑↓ choose",
            "Enter confirm",
            "PgUp/PgDn details",
            "Esc refuse",
        ];
        assert_eq!(fit(&keys, 200), keys);
        let mut last = keys.len();
        for room in (4..=80).rev() {
            let shown = fit(&keys, room);
            assert!(str_cols(&shown.join(JOIN)) <= room, "{room}: {shown:?}");
            assert!(shown.len() <= last, "{room}: {shown:?}");
            last = shown.len();
            if room >= str_cols("Esc refuse") {
                assert!(shown.iter().all(|key| keys.contains(&key.as_str())));
                assert_eq!(shown.last().unwrap(), "Esc refuse");
            }
            if shown.len() == 2 {
                assert_eq!(shown, ["Enter confirm", "Esc refuse"]);
            }
        }
        assert_eq!(fit(&keys, 7), ["Esc r…"]);
        assert_eq!(fit(&["Ctrl-C clear", "⌥⏎ newline"], 14), ["Ctrl-C clear"]);
        let list = ["↑↓ choose", "s switch", "a add", "← → tabs", "Esc close"];
        assert_eq!(
            fit(&list, 45),
            ["↑↓ choose", "s switch", "a add", "Esc close"]
        );
        assert_eq!(fit(&list, 40), ["s switch", "a add", "Esc close"]);
    }
}
