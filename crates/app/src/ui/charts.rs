//! A resource's numbers, drawn small on its page: a metric's last hour
//! against the line its alarm fires at, a function's runs against its
//! timeout, where a queue's messages are, what a table consumed. Each is a
//! strip a few points high, and none is drawn where there is nothing to
//! draw. They only show: changing anything is the code's to do.

use nsh_core::prelude::*;

use super::{label, style::*, ts};
use crate::{functions::ms_label, resources::Chart};

/// How tall a chart is.
const HIGH: f32 = 34.0;
/// How wide a chart's picture is.
const WIDE: f32 = 260.0;

/// The charts `charts` holds, each under its label.
pub fn charts(charts: impl Fn() -> Vec<Chart> + Copy + 'static) -> impl IntoElement {
    view().gap(px(10.0)).child(each(
        move || charts(),
        |c: &Chart| title(c).to_string(),
        move |chart, _| dynamic(move || chart_view(chart.get())),
    ))
}

fn title(chart: &Chart) -> &str {
    match chart {
        Chart::Spark { label, .. }
        | Chart::Columns { label, .. }
        | Chart::Rows { label, .. }
        | Chart::Meter { label, .. }
        | Chart::Flow { label, .. } => label,
    }
}

fn number(n: f64) -> String {
    if !n.is_finite() {
        return "0".to_string();
    }
    if n.fract() == 0.0 && n.abs() < 1e12 {
        format!("{n:.0}")
    } else if n.abs() >= 100.0 {
        format!("{n:.0}")
    } else {
        format!("{n:.2}")
    }
}

/// A line of muted words beside a picture.
fn note(words: String) -> impl IntoElement {
    text(words).text_size(small()).text_color(secondary_text())
}

fn chart_view(chart: Chart) -> AnyElement {
    let heading = text(label(title(&chart)))
        .w(px(130.0))
        .text_size(small())
        .text_color(secondary_text());
    let line = view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(heading);
    match chart {
        Chart::Spark {
            points, threshold, ..
        } => {
            let points: Vec<f64> = points.into_iter().filter(|v| v.is_finite()).collect();
            if points.is_empty() {
                return line.into_element();
            }
            let threshold = threshold.filter(|v| v.is_finite());
            let (low, high) = points
                .iter()
                .chain(threshold.iter())
                .fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
            let low = low.min(0.0);
            let range = (high - low).max(f64::EPSILON);
            let height = |v: f64| (((v - low) / range) as f32 * HIGH).clamp(0.0, HIGH);
            // Downsample wide series so bars never collapse below 1px or overflow WIDE.
            let drawn: Vec<f64> = if points.len() > 100 {
                let bins = 100;
                (0..bins)
                    .map(|i| {
                        let a = i * points.len() / bins;
                        let b = ((i + 1) * points.len() / bins).max(a + 1).min(points.len());
                        points[a..b]
                            .iter()
                            .copied()
                            .fold(f64::NEG_INFINITY, f64::max)
                    })
                    .collect()
            } else {
                points.clone()
            };
            let mut picture = view()
                .relative()
                .flex_row()
                .items_end()
                .gap(px(1.0))
                .w(px(WIDE))
                .h(px(HIGH))
                .overflow_hidden()
                .border_b_1()
                .border_color(separator());
            for v in &drawn {
                picture = picture.child(
                    view()
                        .flex_1()
                        .h(px(height(*v).max(1.0)))
                        .rounded(px(1.0))
                        .bg(accent()),
                );
            }
            if let Some(t) = threshold {
                // Where the alarm fires.
                picture = picture.child(
                    view()
                        .absolute()
                        .left(px(0.0))
                        .right(px(0.0))
                        .bottom(px(height(t).clamp(0.0, HIGH - 1.0)))
                        .h(px(1.0))
                        .bg(red()),
                );
            }
            let sum: f64 = points.iter().sum();
            let min = points.iter().copied().fold(f64::MAX, f64::min);
            let max = points.iter().copied().fold(f64::MIN, f64::max);
            let mut words = format!(
                "{} {} · {} {} · {} {} · {} {}",
                ts("min", "最小"),
                number(min),
                ts("avg", "平均"),
                number(sum / points.len() as f64),
                ts("max", "最大"),
                number(max),
                ts("latest", "最新"),
                number(points.last().copied().unwrap_or(0.0)),
            );
            if let Some(t) = threshold {
                words.push_str(&format!(" · {} {}", ts("alarm at", "告警阈值"), number(t)));
            }
            line.child(picture).child(note(words)).into_element()
        }
        Chart::Columns { columns, limit, .. } => {
            let limit = limit.filter(|l| l.is_finite() && *l > 0.0);
            let most = columns
                .iter()
                .map(|(lead, rest)| lead.max(0.0) + rest.max(0.0))
                .filter(|v| v.is_finite())
                .chain(limit)
                .fold(1.0_f64, f64::max);
            let mut picture = view()
                .relative()
                .flex_row()
                .items_end()
                .gap(px(2.0))
                .w(px(WIDE))
                .h(px(HIGH))
                .overflow_hidden()
                .border_b_1()
                .border_color(separator());
            for (lead, rest) in &columns {
                let lead = if lead.is_finite() { lead.max(0.0) } else { 0.0 };
                let rest = if rest.is_finite() { rest.max(0.0) } else { 0.0 };
                let near = limit.is_some_and(|l| rest >= l * 0.8);
                let tint = if near { orange() } else { green() };
                picture = picture.child(
                    view()
                        .w(px(6.0))
                        .child(
                            // The cold start sits under the run's own time.
                            view()
                                .h(px(((rest / most) as f32 * HIGH).clamp(1.0, HIGH)))
                                .rounded_t(px(1.0))
                                .bg(tint),
                        )
                        .child(
                            view()
                                .h(px(((lead / most) as f32 * HIGH).clamp(0.0, HIGH)))
                                .bg(tint.opacity(0.4)),
                        ),
                );
            }
            if let Some(l) = limit {
                // Where the timeout sits on the same scale as the runs.
                picture = picture.child(
                    view()
                        .absolute()
                        .left(px(0.0))
                        .right(px(0.0))
                        .bottom(px(((l / most) as f32 * HIGH).clamp(0.0, HIGH - 1.0)))
                        .h(px(1.0))
                        .bg(red().opacity(0.6)),
                );
            }
            let last = columns
                .last()
                .map(|(l, r)| l.max(0.0) + r.max(0.0))
                .unwrap_or(0.0);
            let cold = columns.iter().filter(|(l, _)| *l > 0.0).count();
            let mut words = format!(
                "{} {} · {} {}",
                columns.len(),
                ts("runs", "次运行"),
                ts("latest", "最新"),
                ms_label(last)
            );
            if cold > 0 {
                words.push_str(&format!(" · {cold} {}", ts("cold", "次冷启动")));
            }
            if let Some(l) = limit {
                words.push_str(&format!(" · {} {}", ts("timeout", "超时"), ms_label(l)));
            }
            line.child(picture).child(note(words)).into_element()
        }
        Chart::Rows { rows, .. } => {
            let most = rows
                .iter()
                .map(|r| r.1)
                .filter(|v| v.is_finite())
                .fold(f64::MIN_POSITIVE, f64::max);
            let mut list = view().gap(px(3.0));
            for (name, value) in rows {
                let share = if value.is_finite() {
                    (value / most).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                };
                list = list.child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            text(label(&name))
                                .w(px(150.0))
                                .text_size(small())
                                .text_color(label_text())
                                .truncate(),
                        )
                        .child(
                            view()
                                .flex_row()
                                .w(px(WIDE - 150.0))
                                .h(px(6.0))
                                .child(view().flex_grow(share).rounded(px(2.0)).bg(accent()))
                                .child(view().flex_grow(1.0 - share)),
                        )
                        .child(note(number(value))),
                );
            }
            line.items_start().child(list).into_element()
        }
        Chart::Meter {
            used,
            total,
            note: muted,
            ..
        } => {
            if let Some(muted) = muted {
                return line.child(note(label(&muted))).into_element();
            }
            let share = if used.is_finite() && total.is_finite() {
                (used / total.max(1.0)).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let tint = if share >= 0.9 { orange() } else { green() };
            line.child(
                view()
                    .flex_row()
                    .w(px(WIDE))
                    .h(px(8.0))
                    .rounded(px(3.0))
                    .overflow_hidden()
                    .bg(fill_bg())
                    .child(view().flex_grow(share).bg(tint))
                    .child(view().flex_grow(1.0 - share)),
            )
            .child(note(format!(
                "{} / {} MB · {} {} MB",
                number(used),
                number(total),
                ts("headroom", "余量"),
                number((total - used).max(0.0))
            )))
            .into_element()
        }
        Chart::Flow { parts, .. } => {
            let all: u64 = parts
                .iter()
                .fold(0u64, |acc, p| acc.saturating_add(p.1))
                .max(1);
            let tints = [green(), accent(), orange(), red()];
            let mut strip = view()
                .flex_row()
                .w(px(WIDE))
                .h(px(8.0))
                .rounded(px(3.0))
                .overflow_hidden()
                .bg(fill_bg());
            let mut words = Vec::new();
            for (i, (name, n)) in parts.iter().enumerate() {
                if *n > 0 {
                    strip = strip.child(
                        view()
                            .flex_grow(*n as f32 / all as f32)
                            .bg(tints[i % tints.len()]),
                    );
                }
                words.push(format!("{} {n}", label(name)));
            }
            line.child(strip)
                .child(note(words.join(" · ")))
                .into_element()
        }
    }
}

/// A second set of rows a resource holds (a table's stream records), under
/// its title: a few columns, newest first.
pub fn more(
    more: impl Fn() -> Option<(String, Vec<String>, Vec<Vec<String>>)> + Copy + 'static,
) -> impl IntoElement {
    when(
        move || more().is_some_and(|m| !m.2.is_empty()),
        move || {
            dynamic(move || {
                let (heading, columns, rows) = more().unwrap_or_default();
                let widths = [110.0, 90.0];
                let mut list = view().gap(px(1.0));
                let mut head = view().flex_row().gap(px(8.0));
                for (i, c) in columns.iter().enumerate() {
                    let cell = text(label(c))
                        .text_size(small())
                        .text_color(tertiary_text());
                    head = head.child(match widths.get(i) {
                        Some(w) => cell.w(px(*w)),
                        None => cell.flex_1(),
                    });
                }
                list = list.child(head);
                for row in rows {
                    let mut line = view().flex_row().gap(px(8.0));
                    for (i, value) in row.into_iter().enumerate() {
                        let cell = text(value)
                            .text_size(small())
                            .font_family(MONO)
                            .selectable(true)
                            .truncate();
                        line = line.child(match widths.get(i) {
                            Some(w) => cell.w(px(*w)),
                            None => cell.flex_1(),
                        });
                    }
                    list = list.child(line);
                }
                view()
                    .gap(px(6.0))
                    .child(section(move || label(&heading)))
                    .child(list)
            })
        },
    )
}
