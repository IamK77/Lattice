use super::*;
use lattice::view::{Entry, Material, ModelRow, ModelView, UsageReport};
use std::borrow::Cow;

struct Context {
    window: Option<u64>,
    usage: Option<UsageReport>,
    parts: Material,
    compaction: Option<lattice::components::context_gate::CompactionStatus>,
}

impl Default for Context {
    fn default() -> Self {
        let call = lattice::Usage {
            prompt: 400,
            ..Default::default()
        };
        Self {
            window: Some(1000),
            usage: Some(UsageReport {
                call,
                turn: call,
                session: call,
            }),
            parts: vec![("system prompt", 25), ("tool results", 75)],
            compaction: None,
        }
    }
}

impl View for Context {
    fn title(&self) -> &str {
        "context"
    }
    fn entries(&self) -> &[Entry] {
        &[]
    }
    fn streaming(&self) -> &str {
        ""
    }
    fn input(&self) -> Cow<'_, str> {
        Cow::Borrowed("")
    }
    fn busy(&self) -> bool {
        false
    }
    fn tick(&self) -> usize {
        0
    }
    fn models(&self) -> ModelView {
        ModelView {
            rows: vec![ModelRow {
                id: "model".into(),
                model: "model".into(),
                endpoint: String::new(),
                dialect: String::new(),
                window: self.window,
                rungs: vec![],
                accepts_images: false,
                key_env: String::new(),
                key_present: true,
            }],
            now: Some(0),
        }
    }
    fn usage(&self) -> Option<UsageReport> {
        self.usage
    }
    fn composition(&self) -> Material {
        self.parts.clone()
    }
    fn growth(&self) -> (Material, Material) {
        (self.parts.clone(), self.parts.clone())
    }
    fn compaction_status(&self) -> Option<&lattice::components::context_gate::CompactionStatus> {
        self.compaction.as_ref()
    }
}

fn text(lines: &[Line]) -> Vec<String> {
    lines.iter().map(Line::to_string).collect()
}

#[test]
fn compaction_panel_explains_the_pause_and_retry_without_usage_data() {
    use lattice::components::context_gate::{CompactionFailure, CompactionStatus};
    let mut view = Context {
        window: None,
        usage: None,
        compaction: Some(CompactionStatus {
            in_flight: false,
            failure: Some(CompactionFailure {
                event: "failed-call".into(),
                code: "stream_read_error".into(),
                message: "fixture transport failure".into(),
            }),
        }),
        ..Default::default()
    };
    let reason = "  Auto-compact paused: fixture transport failure";
    let retry = "  Messages stop when nearly full · /compact tries again";
    assert_eq!(text(&summary(&view, 60)), [reason, retry, ""]);
    // The event to look the failure up by is kept, away from the summary.
    let output = rows(&view);
    assert!(output.contains(&(
        "compact error".into(),
        "stream_read_error · failed-call".into()
    )));
    assert!(output
        .iter()
        .any(|(_, value)| value.contains("nothing sent yet")));
    // An attempt under way does not end the pause; it cannot be asked for twice.
    view.compaction.as_mut().unwrap().in_flight = true;
    let running = "  Messages stop when nearly full";
    assert_eq!(text(&summary(&view, 60)), [reason, running, ""]);
    // Without a failure there is nothing to explain, running or not.
    for in_flight in [true, false] {
        view.compaction = Some(CompactionStatus {
            in_flight,
            failure: None,
        });
        assert!(summary(&view, 60).is_empty());
        assert_eq!(rows(&view).len(), 1);
    }
}

#[test]
fn a_long_reason_wraps_to_the_panel_and_leaves_room_for_the_rest() {
    use lattice::components::context_gate::{CompactionFailure, CompactionStatus};
    let mut view = Context {
        compaction: Some(CompactionStatus {
            in_flight: false,
            failure: Some(CompactionFailure {
                event: "failed-call".into(),
                code: "code".into(),
                message: "one word after another ".repeat(4).trim().into(),
            }),
        }),
        ..Default::default()
    };
    let whole = text(&summary(&view, 60));
    assert_eq!(whole[0], "  40% full · 400 of 1,000");
    assert_eq!(whole.len(), 7, "{whole:?}");
    assert_eq!(
        whole[2..5]
            .iter()
            .map(|row| row.trim())
            .collect::<Vec<_>>()
            .join(" "),
        "Auto-compact paused: one word after another one word after another \
         one word after another one word after another"
    );
    view.compaction
        .as_mut()
        .unwrap()
        .failure
        .as_mut()
        .unwrap()
        .message = "word ".repeat(400);
    let cut = text(&summary(&view, 60));
    assert_eq!(cut.len(), 8, "four rows of it at most: {cut:?}");
    assert!(cut[5].ends_with('…'), "{cut:?}");
    assert!(cut[6].contains("/compact tries again"), "{cut:?}");
    assert!(cut.iter().all(|row| wrap::str_cols(row) <= 60), "{cut:?}");
}

#[test]
fn every_kind_of_material_is_drawn_in_its_own_colour() {
    let kinds = [
        "tool results",
        "model replies",
        "tool declarations",
        "system prompt",
        "what you said",
        "thinking",
        "condensed summaries",
    ];
    let mut seen = std::collections::HashSet::new();
    for kind in kinds {
        assert!(
            seen.insert(format!("{:?}", material_colour(kind))),
            "{kind} reuses another kind's colour"
        );
    }
}

#[test]
fn context_cells_follow_measured_occupancy_and_bounded_column_counts() {
    let view = Context::default();
    let lines = picture(&view, 26);
    let cells: Vec<_> = lines[..5]
        .iter()
        .flat_map(|line| line.spans.iter().skip(1))
        .collect();
    assert_eq!(cells.len(), 100);
    assert_eq!(cells.iter().filter(|span| span.content == "█").count(), 40);
    for (width, columns) in [(0, 20), (26, 20), (102, 96), (usize::MAX, 96)] {
        let lines = picture(&view, width);
        assert!(lines[..5]
            .iter()
            .all(|line| line.spans.len() == columns + 1));
    }
    assert_eq!(text(&summary(&view, 80)), ["  40% full · 400 of 1,000", ""]);
    let text = text(&lines).join("\n");
    assert!(text
        .lines()
        .find(|line| line.contains("system prompt"))
        .unwrap()
        .contains("re-sent"));
    assert!(!text
        .lines()
        .find(|line| line.contains("tool results"))
        .unwrap()
        .contains("re-sent"));
    assert!(text.contains("split by size"));
}

#[test]
fn the_table_gives_up_its_bars_before_its_numbers() {
    let view = Context::default();
    for width in [58, 60, 80, 100] {
        let rows = text(&picture(&view, width));
        for row in &rows[5..] {
            assert!(
                lattice::wrap::str_cols(row) <= width,
                "{width}: {row} is too wide"
            );
        }
        let heading = rows.iter().find(|row| row.contains("in window")).unwrap();
        assert!(heading.ends_with("ever"), "{width}: {heading}");
        let row = rows.iter().find(|row| row.contains("tool results"));
        assert!(row.unwrap().contains("300"), "{width}: {rows:#?}");
    }
}

#[test]
fn missing_measurement_or_denominator_never_invents_a_proportion() {
    let mut view = Context {
        usage: None,
        ..Default::default()
    };
    assert!(picture(&view, 80).is_empty());
    assert!(summary(&view, 80).is_empty());
    assert!(rows(&view)[0].1.contains("nothing sent yet"));
    view.usage = Context::default().usage;
    for window in [None, Some(0)] {
        view.window = window;
        assert!(picture(&view, 80).is_empty());
        assert!(summary(&view, 80).is_empty());
        assert!(rows(&view)[0].1.contains("declares no window"));
    }
    view.window = Some(1000);
    view.parts.clear();
    assert!(picture(&view, 80).is_empty());
    assert!(summary(&view, 80)[0].to_string().contains("40%"));
    view.parts = vec![("tool results", 0)];
    assert!(picture(&view, 80).is_empty());
}
