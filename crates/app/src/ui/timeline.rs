//! Where a run's time went, at a glance: every call as a mark on one time
//! scale. The strip over a run draws them all, what ran side by side on its
//! own lane; each row of the list draws its own call's on the same scale.
//! With calls of many runs on show there is no one stretch of time, and a
//! row's bar is how long its call took beside the slowest.

use nsh_core::{geometry::relative, prelude::*};

use super::{Ui, calls::Row, run::took, style::*};
use crate::session::Call;

/// What a mark's color says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Ok,
    /// AWS made it for another call (a trigger, a delivery, a function's
    /// own call).
    Internal,
    Failed,
    /// Not served by the engine at all.
    Unsupported,
    /// Not a call: what the destination would not take.
    Refused,
    /// Not a call: what a filter kept back, as it may be meant to.
    Filtered,
}

impl Kind {
    pub fn of(c: &Call) -> Kind {
        if let Some(what) = &c.undelivered {
            match what.why {
                crate::delivery::Withheld::Refused { .. } => Kind::Refused,
                crate::delivery::Withheld::Filtered(_) => Kind::Filtered,
            }
        } else if c.unsupported {
            Kind::Unsupported
        } else if c.failed() {
            Kind::Failed
        } else if c.internal {
            Kind::Internal
        } else {
            Kind::Ok
        }
    }

    pub fn bar(self) -> AdaptiveColor {
        match self {
            Kind::Ok => bar(),
            Kind::Internal => aws(),
            Kind::Failed => red(),
            Kind::Unsupported | Kind::Refused => orange(),
            Kind::Filtered => ink3(),
        }
    }
}

/// The time the marks are drawn on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scale {
    pub start: u64,
    pub span_ms: u64,
    /// Only how long: every bar begins at the left.
    pub from_left: bool,
}

/// One call's bar, as parts of the whole scale.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bar {
    /// Before it started.
    pub before: f32,
    /// Its function's cold start, the first part of its own time.
    pub init: f32,
    /// The rest of its own time.
    pub during: f32,
}

impl Scale {
    /// From the first call's start to the last one's end.
    pub fn stretch<'a>(calls: impl Iterator<Item = &'a Call>) -> Scale {
        let (mut start, mut end) = (u64::MAX, 0);
        for c in calls {
            start = start.min(c.at_ms);
            end = end.max(c.at_ms.saturating_add(c.ms));
        }
        Scale {
            start: if start == u64::MAX { 0 } else { start },
            span_ms: end.saturating_sub(start).max(1),
            from_left: false,
        }
    }

    /// As long as the slowest call.
    pub fn slowest<'a>(calls: impl Iterator<Item = &'a Call>) -> Scale {
        Scale {
            start: 0,
            span_ms: calls.map(|c| c.ms).max().unwrap_or(0).max(1),
            from_left: true,
        }
    }

    pub fn bar(&self, c: &Call) -> Bar {
        let span = self.span_ms.max(1) as f32;
        let own = c.ms as f32 / span;
        let init_ms = c
            .function
            .as_ref()
            .and_then(|f| f.init_ms)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.0)
            .min(c.ms as f64) as f32;
        let init = init_ms / span;
        Bar {
            before: if self.from_left {
                0.0
            } else {
                (c.at_ms.saturating_sub(self.start) as f32 / span).min(1.0)
            },
            init,
            during: own - init,
        }
    }
}

/// A call on the strip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub seq: usize,
    pub lane: usize,
    pub bar: Bar,
    pub kind: Kind,
}

/// The strip: its marks, how many lanes they take, and their scale.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Strip {
    pub marks: Vec<Mark>,
    pub lanes: usize,
    pub scale: Scale,
}

/// The most marks drawn, and the most lanes: past them a strip a few points
/// high says no more.
const MOST: usize = 400;
const LANES: usize = 5;

/// The strip of `rows`, in the order the calls arrived. A call AWS made sits
/// under the one that caused it, and one that ran beside another a lane
/// further down.
pub fn strip_of(rows: &[Row]) -> Strip {
    let scale = Scale::stretch(rows.iter().map(|r| r.call.as_ref()));
    let mut order: Vec<&Row> = rows.iter().collect();
    order.sort_by_key(|r| (r.call.at_ms, r.call.seq));
    if order.len() > MOST {
        // The ones that show: failures first, then the longest.
        order.sort_by_key(|r| (!r.call.failed(), std::cmp::Reverse(r.call.ms)));
        order.truncate(MOST);
        order.sort_by_key(|r| (r.call.at_ms, r.call.seq));
    }
    let mut busy_until = [0u64; LANES];
    let mut lanes = 0;
    let marks = order
        .iter()
        .map(|r| {
            let c = &r.call;
            let first = (r.depth as usize).min(LANES - 1);
            let lane = (first..LANES)
                .find(|&l| busy_until[l] <= c.at_ms)
                .unwrap_or(LANES - 1);
            busy_until[lane] = busy_until[lane].max(c.at_ms.saturating_add(c.ms.max(1)));
            lanes = lanes.max(lane + 1);
            Mark {
                seq: c.seq,
                lane,
                bar: scale.bar(c),
                kind: Kind::of(c),
            }
        })
        .collect();
    Strip {
        marks,
        lanes,
        scale,
    }
}

/// A bar on a track as wide as what it is in: the cold start lighter, ahead
/// of the call's own time.
pub fn track(bar: impl Fn() -> (Bar, Kind) + Copy + 'static) -> impl IntoElement {
    const HIGH: f32 = 6.0;
    view()
        .relative()
        .h(px(HIGH))
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .h(px(HIGH))
                .rounded(px(3.0))
                .left(move || relative(bar().0.before.min(0.985)))
                .w(move || relative(bar().0.init))
                .bg(move || bar().1.bar().opacity(0.4)),
        )
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .h(px(HIGH))
                .min_w(px(3.0))
                .rounded(px(3.0))
                .left(move || {
                    let b = bar().0;
                    relative((b.before + b.init).min(0.985))
                })
                .w(move || relative(bar().0.during))
                .bg(move || bar().1.bar()),
        )
}

/// The run's calls on one line of time; press one to see it.
pub fn strip(ui: Ui) -> impl IntoElement {
    let drawn = computed(move || ui.scope.with(|rows| strip_of(rows)));
    let marks = dynamic(move || {
        let strip = drawn.get();
        let mut field = view()
            .relative()
            .h(px(strip.lanes.max(1) as f32 * 11.0 + 5.0));
        for m in strip.marks {
            let on = move || ui.shown.get() == Some(m.seq);
            field = field.child(
                view()
                    .absolute()
                    .top(px(3.0 + m.lane as f32 * 11.0))
                    .left(relative(m.bar.before.min(0.99)))
                    .w(relative(m.bar.init + m.bar.during))
                    .min_w(px(4.0))
                    .h(px(5.0))
                    .rounded(px(2.5))
                    .bg(m.kind.bar())
                    .focusable(false)
                    .on_press(move || ui.pick(m.seq))
                    .child(when(on, move || {
                        view()
                            .absolute()
                            .top(px(-3.5))
                            .bottom(px(-3.5))
                            .left(px(-3.5))
                            .right(px(-3.5))
                            .rounded(px(6.0))
                            .border(px(1.5))
                            .border_color(accent())
                    })),
            );
        }
        field
    });
    let axis = dynamic(move || {
        let span = drawn.with(|d| d.scale.span_ms).max(1);
        let mut axis = view()
            .relative()
            .h(px(20.0))
            .border_t_1()
            .border_color(line());
        for at in ticks(span) {
            axis = axis.child(
                note(if at == 0 { "0".into() } else { tick(at) })
                    .absolute()
                    .top(px(4.0))
                    .left(relative(at as f32 / span as f32))
                    .text_size(px(11.0))
                    .text_color(ink3()),
            );
        }
        axis
    });
    view().gap(px(2.0)).child(marks).child(axis)
}

/// The times marked under a strip `span` milliseconds long: round ones, a
/// handful, none so near the end that it would not fit.
fn ticks(span: u64) -> Vec<u64> {
    let round = [1, 2, 5, 10, 20, 50, 100, 200, 500, 1_000, 2_000, 5_000]
        .into_iter()
        .chain([10_000, 15_000, 30_000])
        .chain([1, 2, 5, 10, 15, 30, 60, 120, 240, 480].map(|m| m * 60_000));
    let step = round.into_iter().find(|step| span / step < 6);
    let step = step.unwrap_or(span / 4).max(1);
    let last = (span as f64 * 0.93) as u64;
    (0..=last / step).map(|n| n * step).collect()
}

/// `200 ms`, `1.5 s`, `2 min`: a round time, with no more digits than it has.
fn tick(ms: u64) -> String {
    match ms {
        ms if (1_000..60_000).contains(&ms) => {
            let unit = super::t("s", "秒");
            format!("{} {unit}", ms as f64 / 1000.0)
        }
        ms => took(ms),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let s = strip_of(&[row(0, 1000, 100), row(1, 1050, 950)]);
        // From 1000 to 2000: the first takes a tenth from the start, the
        // second starts halfway through its first tenth.
        assert_eq!(s.scale.span_ms, 1000);
        assert_eq!(s.marks[0].bar.before, 0.0);
        assert!((s.marks[0].bar.during - 0.1).abs() < 1e-6);
        assert!((s.marks[1].bar.before - 0.05).abs() < 1e-6);
        assert!((s.marks[1].bar.during - 0.95).abs() < 1e-6);
    }

    #[test]
    fn what_ran_side_by_side_has_its_own_lane() {
        // The list shows children under their parent; the strip, time.
        let s = strip_of(&[row(0, 1000, 500), row(2, 1600, 10), row(1, 1100, 10)]);
        let lanes: Vec<_> = s.marks.iter().map(|m| (m.seq, m.lane)).collect();
        assert_eq!(lanes, [(0, 0), (1, 1), (2, 0)]);
        assert_eq!(s.lanes, 2);
    }

    #[test]
    fn a_cold_start_leads_and_kinds_say_what_happened() {
        let mut cold = row(0, 0, 1000);
        Arc::make_mut(&mut cold.call).function = Some(crate::functions::Report {
            init_ms: Some(250.0),
            ..Default::default()
        });
        let mut odd = row(1, 0, 10);
        Arc::make_mut(&mut odd.call).unsupported = true;
        let s = strip_of(&[cold, odd]);
        assert!((s.marks[0].bar.init - 0.25).abs() < 1e-6);
        assert!((s.marks[0].bar.during - 0.75).abs() < 1e-6);
        assert_eq!(s.marks[1].kind, Kind::Unsupported);
    }

    #[test]
    fn of_too_many_calls_the_failed_and_the_longest_are_drawn() {
        let mut rows: Vec<Row> = (0..MOST + 7).map(|i| row(i, i as u64, 1)).collect();
        Arc::make_mut(&mut rows[3].call).status = 500;
        Arc::make_mut(&mut rows[9].call).ms = 90;
        let s = strip_of(&rows);
        assert_eq!(s.marks.len(), MOST);
        assert!(s.marks.iter().any(|m| m.seq == 3));
        assert!(s.marks.iter().any(|m| m.seq == 9));
        // The scale is still every call's.
        assert_eq!(s.scale.span_ms, MOST as u64 + 7);
    }

    #[test]
    fn the_time_line_is_marked_at_round_times() {
        assert_eq!(ticks(1), [0]);
        assert_eq!(ticks(782), [0, 200, 400, 600]);
        assert_eq!(ticks(2_110), [0, 500, 1_000, 1_500]);
        assert_eq!(ticks(71_650), [0, 15_000, 30_000, 45_000, 60_000]);
        for span in [3, 17, 999, 4_321, 60_000, 3_000_000, 900_000_000] {
            assert!((1..=7).contains(&ticks(span).len()), "{span}");
        }
    }

    #[test]
    fn across_runs_a_bar_is_only_how_long() {
        let (a, b) = (row(0, 1_000, 10), row(1, 9_000_000, 40));
        let scale = Scale::slowest([a.call.as_ref(), b.call.as_ref()].into_iter());
        assert_eq!(scale.bar(&b.call).before, 0.0);
        assert!((scale.bar(&a.call).during - 0.25).abs() < 1e-6);
    }
}
