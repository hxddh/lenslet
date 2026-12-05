//! The calls on show as a waterfall: each a bar from when it arrived to when
//! it was answered, in the order they arrived, on one time scale under a
//! ruler. Where a run spent its time, what ran side by side and what waited
//! on what, at a glance (what X-Ray's trace view shows on AWS). A failed
//! run's chain, from its own call down to the failure that started it, is
//! drawn over the rest.

use std::collections::HashSet;

use nsh_core::prelude::*;

use super::{Page, Ui, calls::Row, sidebar::service_title, style::*, ts};
use crate::functions::ms_label;

/// What a bar's color says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Ok,
    /// Answered by Lenslet's engine for another call (a trigger, a state
    /// machine's task).
    Internal,
    Failed,
    /// Not served by the engine at all.
    Unsupported,
}

/// One call's bar, as parts of the whole time on show.
#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    pub seq: usize,
    pub label: String,
    pub depth: u8,
    /// Before it started.
    pub before: f32,
    /// Its function's cold start, the first part of its own time.
    pub init: f32,
    /// The rest of its own time.
    pub during: f32,
    pub after: f32,
    pub ms: u64,
    pub kind: Kind,
    /// Its attempt, when the SDK sent it again.
    pub retry: Option<u32>,
    /// On the chain down to the failure that ended the run.
    pub critical: bool,
}

/// The bars, the time they span, and how many calls are past the most drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Waterfall {
    pub bars: Vec<Bar>,
    pub span_ms: u64,
    pub hidden: usize,
    /// A chain is drawn over the rest.
    pub has_chain: bool,
}

/// The most bars drawn: past them, the list shows the rest.
const MOST: usize = 400;

/// The waterfall of `rows`, in the order they arrived, with `chain` (the
/// diagnosed calls' `seq`) marked. A call too quick to see still gets a
/// sliver.
pub fn waterfall(rows: &[Row], chain: &[usize]) -> Waterfall {
    let mut order: Vec<&Row> = rows.iter().collect();
    order.sort_by_key(|r| (r.call.at_ms, r.call.seq));
    let hidden = order.len().saturating_sub(MOST);
    order.truncate(MOST);
    let start = order.iter().map(|r| r.call.at_ms).min().unwrap_or(0);
    let end = order
        .iter()
        .map(|r| r.call.at_ms.saturating_add(r.call.ms))
        .max()
        .unwrap_or(0);
    let span_ms = end.saturating_sub(start).max(1);
    let span = span_ms as f32;
    let chain: HashSet<usize> = chain.iter().copied().collect();
    let bars: Vec<Bar> = order
        .iter()
        .map(|r| {
            let c = &r.call;
            let before = (c.at_ms.saturating_sub(start)) as f32 / span;
            let own = (c.ms as f32 / span).max(0.004);
            let init_ms = c
                .function
                .as_ref()
                .and_then(|f| f.init_ms)
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(0.0)
                .min(c.ms as f64) as f32;
            let init = (init_ms / span).min(own);
            let kind = if c.unsupported {
                Kind::Unsupported
            } else if c.failed() {
                Kind::Failed
            } else if c.internal {
                Kind::Internal
            } else {
                Kind::Ok
            };
            Bar {
                seq: c.seq,
                label: format!("{} {}", service_title(&c.service), c.operation),
                depth: r.depth,
                before,
                init,
                during: own - init,
                after: (1.0 - before - own).max(0.0),
                ms: c.ms,
                kind,
                retry: c.attempt.filter(|a| *a > 1),
                critical: chain.contains(&c.seq),
            }
        })
        .collect();
    let has_chain = bars.iter().any(|b| b.critical);
    Waterfall {
        bars,
        span_ms,
        hidden,
        has_chain,
    }
}

fn color(kind: Kind) -> AdaptiveColor {
    match kind {
        Kind::Ok => green(),
        Kind::Internal => accent(),
        Kind::Failed => red(),
        Kind::Unsupported => orange(),
    }
}

/// Where the labels end and the bars begin.
const LABELS: f32 = 240.0;

/// The timeline of the calls the list shows.
pub fn timeline(ui: Ui) -> impl IntoElement {
    // The chain of the run on show (or of the selected call's run).
    let chain = computed(move || {
        let run = match ui.page.get() {
            Page::Run(id) => Some(id),
            _ => ui
                .selected
                .get()
                .and_then(|seq| ui.snap.with(|s| s.calls.iter().find(|c| c.seq == seq)?.run)),
        };
        ui.snap.with(|s| {
            let run = run.and_then(|id| s.runs.iter().find(|r| r.id == id).cloned());
            run.as_ref()
                .and_then(|run| {
                    crate::diagnosis::diagnose(&s.calls, Some(run), &s.runs, &s.resources)
                })
                .map(|d| d.chain)
                .unwrap_or_default()
        })
    });
    let fall = computed(move || {
        let chain = chain.get();
        ui.visible.with(|rows| waterfall(rows, &chain))
    });
    let row = move |bar: ReadSignal<Bar>| {
        let seq = bar.get_untracked().seq;
        let selected = move || ui.selected.get() == Some(seq);
        let depth = computed(move || bar.get().depth.min(8));
        // Depth as guides, one per level, rather than spaces.
        let guides = dynamic(move || {
            let mut g = view().flex_row().h(px(22.0));
            for _ in 0..depth.get() {
                g = g.child(
                    view()
                        .w(px(12.0))
                        .h(px(22.0))
                        .child(view().w(px(1.0)).h(px(22.0)).bg(separator())),
                );
            }
            g
        });
        let track = view()
            .flex_row()
            .flex_1()
            .items_center()
            .h(px(14.0))
            .child(view().flex_grow(move || bar.get().before))
            .child(when(
                move || bar.get().retry.is_some(),
                move || {
                    // A tick where a retry left: the SDK sent it again.
                    view().w(px(2.0)).h(px(14.0)).mr(px(1.0)).bg(orange())
                },
            ))
            .child(when(
                move || bar.get().init > 0.0,
                move || {
                    // The cold start, lighter, ahead of the call's own time.
                    view()
                        .flex_grow(move || bar.get().init)
                        .h(move || px(if bar.get().critical { 12.0 } else { 8.0 }))
                        .rounded_l(px(3.0))
                        .bg(move || color(bar.get().kind).opacity(0.4))
                },
            ))
            .child(
                view()
                    .flex_grow(move || bar.get().during)
                    .h(move || px(if bar.get().critical { 12.0 } else { 8.0 }))
                    .rounded(px(3.0))
                    .bg(move || color(bar.get().kind)),
            )
            .child(view().flex_grow(move || bar.get().after));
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
            .opacity(move || {
                if fall.with(|f| f.has_chain) && !bar.get().critical {
                    0.45_f32
                } else {
                    1.0_f32
                }
            })
            .bg(move || {
                if selected() {
                    fill_bg()
                } else {
                    AdaptiveColor::rgb(0, 0).opacity(0.0)
                }
            })
            .hover(|s| s.bg(hover_bg()))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .w(px(LABELS))
                    .child(guides)
                    .child({
                        let critical = computed(move || bar.get().critical);
                        dynamic(move || {
                            text(move || {
                                let b = bar.get();
                                match b.retry {
                                    Some(n) => format!("{} ↻{n}", b.label),
                                    None => b.label,
                                }
                            })
                            .flex_1()
                            .truncate()
                            .text_size(small())
                            .font_weight(if critical.get() {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(move || {
                                match bar.get().kind {
                                    Kind::Failed => red(),
                                    Kind::Unsupported => orange(),
                                    _ => label_text(),
                                }
                            })
                        })
                    }),
            )
            .child(track)
            .child(
                text(move || ms_label(bar.get().ms as f64))
                    .w(px(64.0))
                    .text_size(small())
                    .text_color(tertiary_text()),
            )
    };
    // Time across the top: a quarter of what is on show at each mark.
    let ruler = move || {
        let mut marks = view().flex_row().flex_1();
        for i in 0..4u64 {
            let mut cell = view()
                .flex_row()
                .flex_1()
                .justify_between()
                .border_l_1()
                .border_color(separator())
                .pl(px(3.0))
                .child(
                    text(move || ms_label(fall.with(|f| f.span_ms) as f64 * i as f64 / 4.0))
                        .text_size(small())
                        .text_color(tertiary_text()),
                );
            if i == 3 {
                cell = cell.child(
                    text(move || ms_label(fall.with(|f| f.span_ms) as f64))
                        .text_size(small())
                        .text_color(tertiary_text()),
                );
            }
            marks = marks.child(cell);
        }
        view()
            .flex_row()
            .h(px(20.0))
            .px(px(8.0))
            .items_end()
            .child(view().w(px(LABELS)))
            .child(marks)
            .child(view().w(px(64.0)))
    };
    scroll().flex_1().child(
        view()
            .py(px(4.0))
            .child(when(move || fall.with(|f| !f.bars.is_empty()), ruler))
            .child(each(
                move || fall.get().bars,
                |b: &Bar| b.seq,
                move |b, _| row(b),
            ))
            .child(when(
                move || fall.with(|f| f.hidden > 0),
                move || {
                    text(move || {
                        format!(
                            "{} {} {}",
                            ts("The first 400 calls are drawn;", "只绘制前 400 次调用；"),
                            fall.with(|f| f.hidden),
                            ts("more are in the list", "次调用见列表")
                        )
                    })
                    .text_size(small())
                    .text_color(tertiary_text())
                    .px(px(16.0))
                    .py(px(8.0))
                },
            ))
            .child(when(
                move || fall.with(|f| f.bars.is_empty()),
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
    use crate::session::Call;
    use std::sync::Arc;

    fn row(seq: usize, at_ms: u64, ms: u64) -> Row {
        Row {
            call: Arc::new(Call {
                seq,
                at_ms,
                ms,
                service: "s3".into(),
                operation: "PutObject".into(),
                ..Default::default()
            }),
            depth: 0,
        }
    }

    #[test]
    fn puts_each_call_on_one_scale() {
        let f = waterfall(&[row(0, 1000, 100), row(1, 1050, 950)], &[]);
        // From 1000 to 2000: the first takes a tenth from the start, the
        // second starts halfway through its first tenth.
        let b = &f.bars;
        assert_eq!(f.span_ms, 1000);
        assert_eq!(b[0].before, 0.0);
        assert!((b[0].during - 0.1).abs() < 1e-6);
        assert!((b[1].before - 0.05).abs() < 1e-6);
        assert!((b[1].before + b[1].init + b[1].during + b[1].after - 1.0).abs() < 1e-6);
    }

    #[test]
    fn draws_calls_in_the_order_they_arrived() {
        // The list shows children under their parent; the waterfall, time.
        let f = waterfall(
            &[row(0, 1000, 500), row(2, 1300, 10), row(1, 1100, 10)],
            &[1],
        );
        assert_eq!(f.bars.iter().map(|b| b.seq).collect::<Vec<_>>(), [0, 1, 2]);
        assert!(f.has_chain);
        assert!(f.bars[1].critical && !f.bars[0].critical);
    }

    #[test]
    fn a_cold_start_leads_and_colors_say_what_happened() {
        let mut cold = row(0, 0, 1000);
        let call = Arc::make_mut(&mut cold.call);
        call.function = Some(crate::functions::Report {
            init_ms: Some(250.0),
            ..Default::default()
        });
        call.attempt = Some(2);
        let mut odd = row(1, 0, 10);
        Arc::make_mut(&mut odd.call).unsupported = true;
        let f = waterfall(&[cold, odd], &[]);
        assert!((f.bars[0].init - 0.25).abs() < 1e-6);
        assert!((f.bars[0].during - 0.75).abs() < 1e-6);
        assert_eq!(f.bars[0].retry, Some(2));
        assert_eq!(f.bars[1].kind, Kind::Unsupported);
    }

    #[test]
    fn says_how_many_are_past_the_most_drawn() {
        let rows: Vec<Row> = (0..MOST + 7).map(|i| row(i, i as u64, 1)).collect();
        let f = waterfall(&rows, &[]);
        assert_eq!(f.bars.len(), MOST);
        assert_eq!(f.hidden, 7);
    }
}
