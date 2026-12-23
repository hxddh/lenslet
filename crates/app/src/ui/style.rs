//! The look, all of it in one place: the surfaces, the inks, the type sizes,
//! the radii, the icons, and the few small parts every view uses. Three
//! rules hold it together. What went well is not colored; red is a failure
//! and nothing else. Indigo is what you can do. Teal is what AWS did on its
//! own. Colors are adaptive: the platform switches them with its appearance.

use nsh_core::{
    element::{IntoReactive, Tokens},
    platform::Os,
    prelude::*,
};

/// The platform's UI font and monospaced font.
pub const UI: &str = "system-ui";
pub const MONO: &str = "ui-monospace";

// -- Colors -----------------------------------------------------------------------

/// A color with its own opacity in light and in dark.
fn two(light: u32, light_a: f32, dark: u32, dark_a: f32) -> AdaptiveColor {
    AdaptiveColor::new(
        AdaptiveColor::rgb(light, light).opacity(light_a).light,
        AdaptiveColor::rgb(dark, dark).opacity(dark_a).dark,
    )
}

pub fn clear() -> AdaptiveColor {
    two(0, 0.0, 0, 0.0)
}

/// Text: what matters, what explains it, what is there when looked for. Each
/// reads at 4.5:1 or better on every surface.
pub fn ink() -> AdaptiveColor {
    AdaptiveColor::rgb(0x17171c, 0xf1f1f4)
}
pub fn ink2() -> AdaptiveColor {
    AdaptiveColor::rgb(0x5c5c68, 0xa5a5b2)
}
pub fn ink3() -> AdaptiveColor {
    AdaptiveColor::rgb(0x6a6a76, 0x9191a0)
}

/// What you can do: links, the one main button, the selection.
pub fn accent() -> AdaptiveColor {
    AdaptiveColor::rgb(0x4f4bd8, 0xa3a0ff)
}
/// The main button's fill: white reads on it in both appearances.
fn accent_fill() -> AdaptiveColor {
    AdaptiveColor::rgb(0x4f4bd8, 0x5a56e0)
}
/// What AWS did because of your code.
pub fn aws() -> AdaptiveColor {
    AdaptiveColor::rgb(0x08748c, 0x4cc9e0)
}
pub fn red() -> AdaptiveColor {
    AdaptiveColor::rgb(0xc4283a, 0xff7a85)
}
pub fn red_bg() -> AdaptiveColor {
    two(0xc4283a, 0.06, 0xff7a85, 0.09)
}
pub fn orange() -> AdaptiveColor {
    AdaptiveColor::rgb(0x9a5b00, 0xf0b35a)
}
/// A call's time, when there is nothing to say of it.
pub fn bar() -> AdaptiveColor {
    AdaptiveColor::rgb(0xb0aeec, 0x6461b4)
}

/// The window's ground, which the panes lie on. macOS and Windows show the
/// window's own material there.
pub fn ground() -> AdaptiveColor {
    match os() {
        Os::MacOs | Os::Windows => clear(),
        _ => AdaptiveColor::rgb(0xf0f0f4, 0x121217),
    }
}
/// A pane, and what lies on one (a menu, a button, the palette).
pub fn pane() -> AdaptiveColor {
    AdaptiveColor::rgb(0xffffff, 0x1a1a20)
}
pub fn lift() -> AdaptiveColor {
    AdaptiveColor::rgb(0xffffff, 0x26262e)
}
/// Set into a pane: code, a field.
pub fn sink() -> AdaptiveColor {
    AdaptiveColor::rgb(0xf6f6f9, 0x141419)
}

pub fn line() -> AdaptiveColor {
    two(0x17171c, 0.08, 0xffffff, 0.08)
}
pub fn line2() -> AdaptiveColor {
    two(0x17171c, 0.15, 0xffffff, 0.15)
}
pub fn hover_bg() -> AdaptiveColor {
    two(0x17171c, 0.045, 0xffffff, 0.06)
}
pub fn selected_bg() -> AdaptiveColor {
    two(0x4f4bd8, 0.085, 0x8f8cff, 0.16)
}

/// The same colors for the parts nsh draws by its theme (menus, inputs, the
/// lines panes are resized by).
pub fn part_colors() -> Option<Tokens> {
    nsh_base::tokens_of(Some(
        r##"{"cssVars":{
          "light":{"background":"#ffffff","foreground":"#17171c","popover":"#ffffff",
            "popover-foreground":"#17171c","muted-foreground":"#5c5c68","accent":"#ededfb",
            "accent-foreground":"#17171c","primary":"#4f4bd8","ring":"#4f4bd8","border":"#e7e7ec"},
          "dark":{"background":"#1a1a20","foreground":"#f1f1f4","popover":"#26262e",
            "popover-foreground":"#f1f1f4","muted-foreground":"#a5a5b2","accent":"#35334f",
            "accent-foreground":"#f1f1f4","primary":"#a3a0ff","ring":"#a3a0ff","border":"#2b2b33"}
        }}"##,
    ))
    .ok()
}

// -- Type and shape ----------------------------------------------------------------

/// The rounding of buttons, rows and fields; of what lies in a pane; of a
/// pane.
pub fn radius() -> Points {
    px(7.0)
}
pub fn card_radius() -> Points {
    px(10.0)
}

/// How long a change of state takes; none when the system asks for less
/// motion.
pub fn quick() -> f32 {
    if reduce_motion() { 0.0 } else { 130.0 }
}

fn sized(content: impl IntoReactive<SharedString>, size: f32, height: f32) -> Text {
    // The height is said: left to the font, a truncated line loses the last
    // pixel of its descenders.
    text(content).text_size(px(size)).line_height(px(height))
}

/// The page's title, 21.
pub fn title(content: impl IntoReactive<SharedString>) -> Text {
    sized(content, 21.0, 28.0)
        .font_weight(FontWeight::MEDIUM)
        .letter_spacing(px(-0.4))
}
/// The title of a part, 16.
pub fn heading(content: impl IntoReactive<SharedString>) -> Text {
    sized(content, 16.0, 22.0).font_weight(FontWeight::SEMIBOLD)
}
/// What is read, 13.
pub fn words(content: impl IntoReactive<SharedString>) -> Text {
    sized(content, 13.0, 19.0)
}
/// What explains it, 12.
pub fn note(content: impl IntoReactive<SharedString>) -> Text {
    sized(content, 12.0, 17.0).text_color(ink2()).tabular_nums()
}
/// Names and code, 12.
pub fn mono(content: impl IntoReactive<SharedString>) -> Text {
    sized(content, 12.0, 18.0).font_family(MONO)
}
/// The title of a group: quiet, it is not what is read.
pub fn section(content: impl IntoReactive<SharedString>) -> Text {
    sized(content, 12.0, 17.0)
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink3())
}

/// A pane on the window's ground.
pub fn card() -> View {
    view()
        .bg(pane())
        .rounded(card_radius())
        .border_1()
        .border_color(line())
        .shadow_2xs()
        .overflow_hidden()
}

/// A block of code or of a value, to select from.
pub fn code_block(content: impl IntoReactive<SharedString>) -> Text {
    mono(content)
        .selectable(true)
        .p(px(12.0))
        .rounded(px(8.0))
        .bg(sink())
}

/// JSON with its keys and strings told apart; anything else, or a text too
/// long to be worth it, plain.
pub fn json_block(body: String) -> Text {
    let block = code_block(String::new());
    let pretty = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .filter(|v| v.is_object() || v.is_array())
        .and_then(|v| serde_json::to_string_pretty(&v).ok());
    let Some(pretty) = pretty else {
        return code_block(body);
    };
    if pretty.len() > 12_000 {
        return code_block(pretty);
    }
    let mut block = block;
    for (part, kind) in json_parts(&pretty) {
        let part = text(part.to_string());
        block = block.child(match kind {
            Json::Key => part.text_color(accent()),
            Json::Text => part.text_color(aws()),
            Json::Other => part.text_color(ink2()),
        });
    }
    block
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Json {
    Key,
    Text,
    Other,
}

/// `pretty` (printed JSON) in runs of keys, strings and the rest.
fn json_parts(pretty: &str) -> Vec<(&str, Json)> {
    let bytes = pretty.as_bytes();
    let mut parts = Vec::new();
    let (mut i, mut plain) = (0, 0);
    while i < bytes.len() {
        if bytes[i] != b'"' {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < bytes.len() && bytes[end] != b'"' {
            end += if bytes[end] == b'\\' { 2 } else { 1 };
        }
        let end = (end + 1).min(bytes.len());
        if plain < i {
            parts.push((&pretty[plain..i], Json::Other));
        }
        let kind = if bytes.get(end) == Some(&b':') {
            Json::Key
        } else {
            Json::Text
        };
        parts.push((&pretty[i..end], kind));
        (i, plain) = (end, end);
    }
    if plain < bytes.len() {
        parts.push((&pretty[plain..], Json::Other));
    }
    parts
}

// -- Icons -------------------------------------------------------------------------

/// A line icon in the color `color` says.
pub fn icon_in(
    name: Icon,
    size: f32,
    color: impl Fn() -> AdaptiveColor + 'static,
) -> impl IntoElement {
    icon_of(move || name, size, color)
}

/// A line icon that may change.
pub fn icon_of(
    name: impl Fn() -> Icon + 'static,
    size: f32,
    color: impl Fn() -> AdaptiveColor + 'static,
) -> impl IntoElement {
    svg(move || {
        let color = color();
        let c: Rgba = if dark() { color.dark } else { color.light }.into();
        let hex = |v: f32| (v * 255.0).round() as u8;
        data_uri(&format!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 20 20' fill='none' \
             stroke='#{:02x}{:02x}{:02x}' stroke-width='1.5' stroke-linecap='round' \
             stroke-linejoin='round'>{}</svg>",
            hex(c.r),
            hex(c.g),
            hex(c.b),
            name().paths()
        ))
    })
    .w(px(size))
    .h(px(size))
    .flex_shrink_0()
}

/// A line icon in the second ink.
pub fn icon(name: Icon, size: f32) -> impl IntoElement {
    icon_in(name, size, ink2)
}

/// Lenslet's mark, as the app icon draws it without its tile: a small lens
/// seen from its edge, and the point its light comes to.
pub fn mark(size: f32) -> impl IntoElement {
    svg(move || {
        let (from, to, light, focus) = if dark() {
            ("#C9C7FF", "#7A76F5", "#A3A0FF", "#6FE6FA")
        } else {
            ("#7D79FA", "#3F3BC4", "#4F4BD8", "#12AECB")
        };
        data_uri(&format!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='226 206 612 612'>\
             <defs><linearGradient id='g' x1='0' y1='0' x2='.8' y2='1'>\
             <stop offset='0' stop-color='{from}'/><stop offset='1' stop-color='{to}'/></linearGradient>\
             <linearGradient id='l' x1='0' y1='0' x2='1' y2='0'>\
             <stop offset='0' stop-color='{light}' stop-opacity='.08'/>\
             <stop offset='1' stop-color='{light}' stop-opacity='.5'/></linearGradient></defs>\
             <path d='M416 236L708 512L416 788Z' fill='url(#l)'/>\
             <path d='M416 236A382 382 0 0 1 416 788A382 382 0 0 1 416 236Z' fill='url(#g)' \
             stroke='url(#g)' stroke-width='22' stroke-linejoin='round'/>\
             <circle cx='708' cy='512' r='58' fill='{focus}'/></svg>"
        ))
    })
    .w(px(size))
    .h(px(size))
    .flex_shrink_0()
}

/// `doc` as a `data:` URI an `svg` element shows.
fn data_uri(doc: &str) -> String {
    let mut uri = String::from("data:image/svg+xml,");
    for b in doc.bytes() {
        match b {
            b'<' => uri.push_str("%3C"),
            b'>' => uri.push_str("%3E"),
            b'#' => uri.push_str("%23"),
            b'"' => uri.push_str("%22"),
            b'%' => uri.push_str("%25"),
            _ => uri.push(b as char),
        }
    }
    uri
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Sidebar,
    Inspector,
    Terminal,
    Search,
    Filter,
    More,
    Rewind,
    Calls,
    Bucket,
    Table,
    Queue,
    Topic,
    Function,
    Logs,
    Metric,
    Key,
    Parameter,
    Rule,
    StateMachine,
    Stream,
    Delivery,
    Lock,
    Role,
    People,
    Gateway,
    Mail,
    Warning,
    Folder,
    Restart,
    Close,
    Next,
}

impl Icon {
    fn paths(self) -> &'static str {
        match self {
            Icon::Sidebar => {
                "<rect x='2.5' y='3.5' width='15' height='13' rx='2.5'/><path d='M7.5 3.5v13'/>"
            }
            Icon::Inspector => {
                "<rect x='2.5' y='3.5' width='15' height='13' rx='2.5'/><path d='M12.500 3.500v13'/>"
            }
            Icon::Terminal => {
                "<rect x='2.5' y='3.500' width='15' height='13' rx='2.5'/><path d='m6 8 2.300 2.200L6 12.400M10.500 12.500h3.500'/>"
            }
            Icon::Search => "<circle cx='9' cy='9' r='5'/><path d='m13 13 3.800 3.800'/>",
            Icon::Filter => "<path d='M3.500 6h13M6 10h8M8.500 14h3'/>",
            Icon::More => "<path d='M4.500 10h.01M10 10h.01M15.500 10h.01' stroke-width='2.400'/>",
            Icon::Rewind => {
                "<path d='M7 4.500 3.500 8 7 11.500'/><path d='M3.500 8H12a4.250 4.250 0 0 1 0 8.500H8'/>"
            }
            Icon::Calls => "<path d='M3.500 5.500H10M6.500 10h10M10 14.500h4.500'/>",
            Icon::Bucket => {
                "<path d='M3 5h14l-1.500 10.500a1.500 1.500 0 0 1-1.500 1.300H6a1.500 1.500 0 0 1-1.500-1.300z'/><path d='M6.500 9.500h7'/>"
            }
            Icon::Table => {
                "<ellipse cx='10' cy='5' rx='6.500' ry='2.300'/><path d='M3.500 5v10c0 1.300 3 2.300 6.500 2.300s6.500-1 6.500-2.300V5M3.500 10c0 1.300 3 2.300 6.500 2.300s6.500-1 6.500-2.300'/>"
            }
            Icon::Queue => {
                "<rect x='3' y='6' width='3.500' height='8' rx='1'/><rect x='8.250' y='6' width='3.500' height='8' rx='1'/><rect x='13.500' y='6' width='3.500' height='8' rx='1'/>"
            }
            Icon::Topic => {
                "<circle cx='10' cy='10' r='2'/><path d='M6 6a5.700 5.700 0 0 0 0 8M14 6a5.700 5.700 0 0 1 0 8M3.500 3.500a9.200 9.200 0 0 0 0 13M16.500 3.500a9.200 9.200 0 0 1 0 13'/>"
            }
            Icon::Function => "<path d='M5 4h3l6.500 12.500H17M9.600 8 5 16.500'/>",
            Icon::Logs => {
                "<path d='M5 3h6.500L15.500 7v10H5z'/><path d='M11.500 3v4h4M7.800 10.500h5M7.800 13.500h3'/>"
            }
            Icon::Metric => {
                "<path d='M3.500 3.500v13h13'/><path d='m6.500 12 3-4 2.500 2.500 4-5'/>"
            }
            Icon::Key => {
                "<circle cx='7' cy='13' r='3.500'/><path d='m9.600 10.400 6.900-6.900M13.500 6.500l2 2'/>"
            }
            Icon::Parameter => {
                "<path d='M3.500 6.500H9M13 6.500h3.500M3.500 13.500H6M10 13.500h6.500'/><circle cx='11' cy='6.500' r='2'/><circle cx='8' cy='13.500' r='2'/>"
            }
            Icon::Rule => "<path d='M11 3 4.500 11.500H9.500L9 17l6.500-8.500h-5z'/>",
            Icon::StateMachine => {
                "<circle cx='5.500' cy='5.500' r='2'/><circle cx='14.500' cy='14.500' r='2'/><path d='M5.500 7.500v3a4 4 0 0 0 4 4h3'/>"
            }
            Icon::Stream => {
                "<path d='M3 7c2.300-2 4.700-2 7 0s4.700 2 7 0M3 13c2.300-2 4.700-2 7 0s4.700 2 7 0'/>"
            }
            Icon::Delivery => "<path d='M10 3v9.500M6 9l4 4 4-4M4 16.500h12'/>",
            Icon::Lock => {
                "<rect x='4.500' y='9' width='11' height='8' rx='2'/><path d='M7 9V6.500a3 3 0 0 1 6 0V9'/>"
            }
            Icon::Role => {
                "<circle cx='10' cy='7' r='3'/><path d='M4 17c.6-3.200 3-4.700 6-4.700s5.400 1.500 6 4.700'/>"
            }
            Icon::People => {
                "<circle cx='7.500' cy='7.500' r='2.700'/><path d='M2.500 16.500c.5-2.900 2.500-4.200 5-4.200s4.500 1.300 5 4.200M12.500 5a2.700 2.700 0 0 1 0 5M14.500 12.600c1.600.6 2.700 1.900 3 3.900'/>"
            }
            Icon::Gateway => "<path d='M7 4.500 3 10l4 5.500M13 4.500l4 5.500-4 5.500'/>",
            Icon::Mail => {
                "<rect x='3' y='4.500' width='14' height='11' rx='2'/><path d='m3.500 6 6.500 5 6.500-5'/>"
            }
            Icon::Warning => {
                "<path d='M10 3.500 2.800 16.500h14.400z'/><path d='M10 8.500v3.500M10 14.300v.1'/>"
            }
            Icon::Folder => {
                "<path d='M3 6a1.500 1.500 0 0 1 1.500-1.500H8l1.700 2h5.800A1.500 1.500 0 0 1 17 8v6.500a1.500 1.500 0 0 1-1.500 1.500h-11A1.500 1.500 0 0 1 3 14.500z'/>"
            }
            Icon::Restart => {
                "<path d='M16.500 10a6.500 6.500 0 1 1-1.900-4.600L16.500 7.300'/><path d='M16.500 3.500v3.800h-3.800'/>"
            }
            Icon::Close => "<path d='m5.500 5.500 9 9M14.500 5.500l-9 9'/>",
            Icon::Next => "<path d='m8 5 5 5-5 5'/>",
        }
    }

    /// The icon of a service's resources.
    pub fn of_service(service: &str) -> Icon {
        match service {
            "s3" => Icon::Bucket,
            "dynamodb" => Icon::Table,
            "sqs" => Icon::Queue,
            "sns" => Icon::Topic,
            "lambda" => Icon::Function,
            "logs" => Icon::Logs,
            "secretsmanager" => Icon::Key,
            "ssm" => Icon::Parameter,
            "events" => Icon::Rule,
            "states" => Icon::StateMachine,
            "kinesis" => Icon::Stream,
            "firehose" => Icon::Delivery,
            "monitoring" => Icon::Metric,
            "cognito-idp" => Icon::People,
            "kms" => Icon::Lock,
            "iam" | "sts" => Icon::Role,
            "apigateway" | "execute-api" => Icon::Gateway,
            "ses" => Icon::Mail,
            _ => Icon::Calls,
        }
    }
}

// -- Parts -------------------------------------------------------------------------

/// What a pressable of any kind shares: its rounding, its hover, its press.
pub fn pressable(on_press: impl Fn() + 'static) -> View {
    view()
        .role(AccessibilityRole::Button)
        .on_press(on_press)
        .flex_row()
        .items_center()
        .rounded(radius())
        .transition_colors()
        .duration(quick())
        .ease_out()
        .hover(|s| s.bg(hover_bg()))
}

/// A tooltip's box.
pub fn tip(content: impl IntoReactive<SharedString>) -> View {
    view()
        .px(px(9.0))
        .py(px(5.0))
        .rounded(radius())
        .bg(lift())
        .border_1()
        .border_color(line2())
        .shadow_md()
        .child(note(content).text_color(ink()))
}

/// An icon-only button: no border, its tooltip naming it and its shortcut.
pub fn tool_button(
    icon_name: Icon,
    says: impl Fn() -> String + Copy + 'static,
    active: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    view().flex_shrink_0().tooltip(tip(says)).child(
        pressable(on_press)
            .w(px(30.0))
            .h(px(30.0))
            .justify_center()
            .label(move || SharedString::from(says()))
            .bg(move || if active() { hover_bg() } else { clear() })
            .child(icon_in(icon_name, 17.0, move || {
                if active() { ink() } else { ink2() }
            })),
    )
}

/// A button with a label.
pub fn push_button(
    label: impl IntoReactive<SharedString>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    nsh_base::button()
        .on_press(on_press)
        .px(px(12.0))
        .h(px(30.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(radius())
        .bg(lift())
        .border_1()
        .border_color(line2())
        .shadow_2xs()
        .transition()
        .duration(quick())
        .ease_out()
        .hover(|s| s.bg(AdaptiveColor::rgb(0xf6f6f9, 0x30303a)))
        .active(|s| s.scale(0.98))
        .child(words(label).font_weight(FontWeight::MEDIUM))
}

/// The one thing to do next. At most one is on show.
pub fn main_button(
    label: impl IntoReactive<SharedString>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    nsh_base::button()
        .on_press(on_press)
        .px(px(13.0))
        .h(px(30.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(radius())
        .bg(accent_fill())
        .shadow_xs()
        .transition()
        .duration(quick())
        .ease_out()
        .hover(|s| s.bg(AdaptiveColor::rgb(0x433fc6, 0x6a66ee)))
        .active(|s| s.scale(0.98))
        .child(
            words(label)
                .font_weight(FontWeight::MEDIUM)
                .text_color(AdaptiveColor::rgb(0xffffff, 0xffffff)),
        )
}

/// Words that open what they name.
pub fn link(
    label: impl IntoReactive<SharedString>,
    on_press: impl Fn() + 'static,
) -> impl IntoElement {
    pressable(on_press)
        .px(px(4.0))
        .mx(px(-4.0))
        .child(note(label).text_color(accent()))
}

/// A label and its value, on a line.
pub fn field(label: impl IntoReactive<SharedString>, value: AnyElement) -> impl IntoElement {
    view()
        .flex_row()
        .gap(px(12.0))
        .py(px(3.0))
        .child(note(label).text_color(ink3()).w(px(92.0)).flex_shrink_0())
        .child(view().flex_1().child(value))
}

/// A thin line between areas.
pub fn hairline() -> impl IntoElement {
    view().h(px(1.0)).flex_shrink_0().bg(line())
}

/// `content`, coming in as it is made.
pub fn appear(content: impl IntoElement) -> impl IntoElement {
    let on = signal(reduce_motion());
    set_timeout(std::time::Duration::from_millis(1), move || on.set(true));
    view()
        .opacity(move || if on.get() { 1.0_f32 } else { 0.0 })
        .transition_opacity()
        .duration(quick())
        .ease_out()
        .child(content)
}

/// What to say where there is nothing.
pub fn nothing(content: impl IntoReactive<SharedString>) -> impl IntoElement {
    words(content).text_color(ink3()).py(px(6.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The contrast of two colors, as WCAG measures it.
    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let l = |c: Rgba| {
            let f = |v: f32| {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b) + 0.05
        };
        let (a, b) = (l(a), l(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn every_ink_reads_on_every_surface() {
        let ground = AdaptiveColor::rgb(0xf0f0f4, 0x121217);
        for paper in [pane(), lift(), sink(), ground] {
            for ink in [ink(), ink2(), ink3(), accent(), aws(), red(), orange()] {
                for (i, p) in [(ink.light, paper.light), (ink.dark, paper.dark)] {
                    let c = contrast(i.into(), p.into());
                    assert!(c >= 4.5, "{i:?} on {p:?}: {c:.2}");
                }
            }
        }
    }

    #[test]
    fn json_is_told_apart_and_nothing_is_lost() {
        let doc = "{\n  \"a\\\"b\": \"x: y\",\n  \"n\": 1\n}";
        let parts = json_parts(doc);
        assert_eq!(parts.iter().map(|p| p.0).collect::<String>(), doc);
        assert_eq!(parts[1], ("\"a\\\"b\"", Json::Key));
        assert_eq!(parts[3], ("\"x: y\"", Json::Text));
    }
}
