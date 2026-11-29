//! The calls on show as a timeline: each a bar from when it arrived to when
//! it was answered, under what caused it, on one time scale. Where a run
//! spent its time, what ran side by side and what waited on what, at a
//! glance (what X-Ray's trace view shows on AWS).

use std::sync::Arc;

use nsh_core::prelude::*;

use super::{Ui, calls::Row, sidebar::service_title, style::*, ts};
use crate::session::Call;

/// One call's bar, as parts of the whole time on show: before it, its own,
/// after it.
#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    pub seq: usize,
    pub label: String,
    pub depth: u8,
    pub before: f32,
    pub during: f32,
    pub after: f32,
    pub failed: bool,
    pub internal: bool,
}

/// The most bars drawn: past them, the list shows the rest.
const MOST: usize = 400;

/// The bars of `rows`, on the scale of all of them. A call too quick to see
/// still gets a sliver.
pub fn bars(rows: &[Row]) -> Vec<Bar> {
    let rows = &rows[..rows.len().min(MOST)];
    let start = rows.iter().map(|r| r.call.at_ms).min().unwrap_or(0);
    let end = rows
        .iter()
        .map(|r| r.call.at_ms + r.call.ms)
        .max()
        .unwrap_or(0);
    let span = end.saturating_sub(start).max(1) as f32;
    rows.iter()
        .map(|r| {
            let c: &Arc<Call> = &r.call;
            let before = (c.at_ms - start) as f32 / span;
            let during = (c.ms as f32 / span).max(0.004);
            Bar {
                seq: c.seq,
                label: format!(
                    "{}{} {}",
                    "  ".repeat(r.depth as usize),
                    service_title(&c.service),
                    c.operation
                ),
                depth: r.depth,
                before,
                during,
                after: (1.0 - before - during).max(0.0),
                failed: c.failed() || c.unsupported,
                internal: c.internal,
            }
        })
        .collect()
}

/// The timeline of the calls the list shows.
pub fn timeline(ui: Ui) -> impl IntoElement {
    let bars = computed(move || ui.visible.with(|rows| bars(rows)));
    let row = move |bar: Bar| {
        let seq = bar.seq;
        let selected = move || ui.selected.get() == Some(seq);
        let color = if bar.failed {
            red()
        } else if bar.internal {
            accent()
        } else {
            green()
        };
        nsh_base::button()
            .on_press(move || {
                ui.selected.set(Some(seq));
                ui.inspector.set(true);
            })
            .flex_row()
            .items_center()
            .h(px(22.0))
            .px(px(8.0))
            .rounded(radius())
            .bg(move || {
                if selected() {
                    fill_bg()
                } else {
                    AdaptiveColor::rgb(0, 0).opacity(0.0)
                }
            })
            .hover(|s| s.bg(hover_bg()))
            .child(
                text(bar.label.clone())
                    .w(px(240.0))
                    .text_size(small())
                    .text_color(if bar.failed { red() } else { label_text() }),
            )
            .child(
                view()
                    .flex_row()
                    .flex_1()
                    .items_center()
                    .h(px(10.0))
                    .child(view().flex_grow(bar.before))
                    .child(
                        view()
                            .flex_grow(bar.during)
                            .h(px(10.0))
                            .rounded(px(3.0))
                            .bg(color),
                    )
                    .child(view().flex_grow(bar.after)),
            )
    };
    scroll().flex_1().child(
        view()
            .py(px(4.0))
            .child(each(
                move || bars.get(),
                |b: &Bar| b.seq,
                move |b, _| row(b.get_untracked()),
            ))
            .child(when(
                move || bars.with(|b| b.is_empty()),
                move || {
                    text(move || ts("No calls", "没有调用"))
                        .text_size(body())
                        .text_color(tertiary_text())
                        .p(px(16.0))
                },
            )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puts_each_call_on_one_scale() {
        let call = |seq: usize, at_ms: u64, ms: u64| Row {
            call: Arc::new(Call {
                seq,
                at_ms,
                ms,
                service: "s3".into(),
                operation: "PutObject".into(),
                ..Default::default()
            }),
            depth: 0,
        };
        let b = bars(&[call(0, 1000, 100), call(1, 1050, 950)]);
        // From 1000 to 2000: the first takes a tenth from the start, the
        // second starts halfway through its first tenth.
        assert_eq!(b[0].before, 0.0);
        assert!((b[0].during - 0.1).abs() < 1e-6);
        assert!((b[1].before - 0.05).abs() < 1e-6);
        assert!((b[1].before + b[1].during + b[1].after - 1.0).abs() < 1e-6);
    }
}
