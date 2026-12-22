//! annotate: persistent on-screen annotations, so an agent can turn the
//! screen it is explaining into a labelled diagram instead of showing one
//! caption at a time (point_at).
//!
//! This file is the part every platform shares and tests: the tool's
//! arguments, where captions go, the shapes and their draw-in, and a small
//! anti-aliased rasteriser. It opens no window and sends no input; the window
//! that shows the result is the platform's (`platform/annotate_windows.rs`).

// Only Windows draws so far; the other platforms parse the arguments and test the rest.
#![cfg_attr(not(windows), allow(dead_code))]

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::platform::DesktopError;

type Result<T> = std::result::Result<T, DesktopError>;

/// The most annotations one call may add.
pub const MAX_PER_CALL: usize = 20;
/// The most annotations on screen at once.
pub const MAX_ON_SCREEN: usize = 60;
/// The longest caption, in characters; longer text is cut with an ellipsis.
pub const TEXT_MAX: usize = 200;

fn err(message: impl Into<String>) -> DesktopError {
    DesktopError::new(message)
}

// ---------------------------------------------------------------- geometry

/// A screen rectangle by its edges, in the coordinates click and hover take.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Rect {
    pub fn new(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        Self { left: x0.min(x1), top: y0.min(y1), right: x0.max(x1), bottom: y0.max(y1) }
    }

    pub fn at(x: f64, y: f64) -> Self {
        Self { left: x, top: y, right: x, bottom: y }
    }

    pub fn sized(left: f64, top: f64, width: f64, height: f64) -> Self {
        Self { left, top, right: left + width, bottom: top + height }
    }

    pub fn width(&self) -> f64 {
        self.right - self.left
    }

    pub fn height(&self) -> f64 {
        self.bottom - self.top
    }

    pub fn center(&self) -> (f64, f64) {
        ((self.left + self.right) / 2.0, (self.top + self.bottom) / 2.0)
    }

    pub fn inflate(&self, by: f64) -> Self {
        Self { left: self.left - by, top: self.top - by, right: self.right + by, bottom: self.bottom + by }
    }

    pub fn union(&self, other: &Rect) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    /// The area the two rectangles share; 0 when they only touch.
    pub fn overlap(&self, other: &Rect) -> f64 {
        let width = self.right.min(other.right) - self.left.max(other.left);
        let height = self.bottom.min(other.bottom) - self.top.max(other.top);
        if width > 0.0 && height > 0.0 { width * height } else { 0.0 }
    }

    pub fn holds(&self, other: &Rect) -> bool {
        other.left >= self.left && other.top >= self.top && other.right <= self.right && other.bottom <= self.bottom
    }

    /// How far apart the two rectangles are; 0 when they touch or overlap.
    pub fn gap_to(&self, other: &Rect) -> f64 {
        let across = (self.left - other.right).max(other.left - self.right).max(0.0);
        let down = (self.top - other.bottom).max(other.top - self.bottom).max(0.0);
        across.hypot(down)
    }

    /// Where the line from the centre towards (x, y) leaves the rectangle.
    pub fn edge_toward(&self, x: f64, y: f64) -> (f64, f64) {
        let (cx, cy) = self.center();
        let (dx, dy) = (x - cx, y - cy);
        if dx.abs() < 1e-9 && dy.abs() < 1e-9 {
            return (cx, cy);
        }
        let tx = if dx.abs() < 1e-9 { f64::INFINITY } else { (self.width() / 2.0) / dx.abs() };
        let ty = if dy.abs() < 1e-9 { f64::INFINITY } else { (self.height() / 2.0) / dy.abs() };
        let t = tx.min(ty).min(1.0);
        (cx + dx * t, cy + dy * t)
    }
}

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// An annotation's colour. The default is the agent pointer's own: white with
/// a dark outline, which reads on light and dark apps alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const WHITE: Color = Color { r: 255, g: 255, b: 255 };
    pub const BLACK: Color = Color { r: 0, g: 0, b: 0 };

    const NAMED: [(&'static str, Color); 10] = [
        ("white", Color::WHITE),
        ("black", Color { r: 20, g: 20, b: 20 }),
        ("red", Color { r: 255, g: 69, b: 58 }),
        ("orange", Color { r: 255, g: 159, b: 10 }),
        ("yellow", Color { r: 255, g: 214, b: 10 }),
        ("green", Color { r: 48, g: 209, b: 88 }),
        ("blue", Color { r: 10, g: 132, b: 255 }),
        ("purple", Color { r: 191, g: 90, b: 242 }),
        ("pink", Color { r: 255, g: 55, b: 95 }),
        ("teal", Color { r: 64, g: 200, b: 224 }),
    ];

    pub fn parse(raw: &str) -> Result<Self> {
        let text = raw.trim().to_ascii_lowercase();
        if let Some((_, color)) = Self::NAMED.iter().find(|(name, _)| *name == text) {
            return Ok(*color);
        }
        let hex = text.strip_prefix('#').unwrap_or(&text);
        let digits: Option<Vec<u8>> = hex.chars().map(|digit| digit.to_digit(16).map(|value| value as u8)).collect();
        match digits.as_deref() {
            Some([r, g, b]) => Ok(Color { r: r * 17, g: g * 17, b: b * 17 }),
            Some([r1, r0, g1, g0, b1, b0]) => Ok(Color { r: r1 * 16 + r0, g: g1 * 16 + g0, b: b1 * 16 + b0 }),
            _ => Err(err(format!(
                "'{raw}' is not a colour — use white, black, red, orange, yellow, green, blue, purple, pink, teal, or a hex colour such as #ff9f0a"
            ))),
        }
    }

    /// Black or white, whichever reads on this colour.
    pub fn ink(&self) -> Color {
        let luminance = 0.299 * f64::from(self.r) + 0.587 * f64::from(self.g) + 0.114 * f64::from(self.b);
        if luminance > 150.0 { Color::BLACK } else { Color::WHITE }
    }
}

// --------------------------------------------------------------- arguments

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Text beside its target, with an arrow to it.
    Caption,
    /// A rounded outline around the target.
    Highlight,
    /// An ellipse around the target.
    Circle,
    /// A free arrow from one target to another.
    Arrow,
    /// A numbered disc on the target's corner.
    Badge,
}

impl Kind {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "caption" | "label" | "text" => Some(Self::Caption),
            "highlight" | "outline" | "box" | "rectangle" | "rect" => Some(Self::Highlight),
            "circle" | "ellipse" => Some(Self::Circle),
            "arrow" => Some(Self::Arrow),
            "badge" | "number" => Some(Self::Badge),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Caption => "caption",
            Self::Highlight => "highlight",
            Self::Circle => "circle",
            Self::Arrow => "arrow",
            Self::Badge => "badge",
        }
    }
}

/// Which side of its target a caption goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Auto,
    Left,
    Right,
    Above,
    Below,
}

impl Side {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" | "" => Some(Self::Auto),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "above" | "top" | "up" => Some(Self::Above),
            "below" | "bottom" | "down" | "under" => Some(Self::Below),
            _ => None,
        }
    }
}

/// What an annotation is anchored to, as the caller gave it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchor {
    Element(u32),
    Point(f64, f64),
    Rect(Rect),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub kind: Kind,
    pub anchor: Anchor,
    /// Where an arrow points; None for every other kind.
    pub head: Option<Anchor>,
    pub text: Option<String>,
    pub side: Side,
    pub color: Option<Color>,
    pub number: Option<u32>,
    pub id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Clear {
    Nothing,
    All,
    /// Annotation ids or group names.
    Named(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub clear: Clear,
    pub specs: Vec<Spec>,
    pub group: Option<String>,
    /// After this long the annotations of this call remove themselves.
    pub expire: Option<Duration>,
    /// The pause between one annotation starting to draw and the next.
    pub stagger: Duration,
}

/// A caption's text: trimmed, at most `TEXT_MAX` characters, none when empty.
fn clean_text(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= TEXT_MAX {
        return Some(text.to_string());
    }
    let mut cut: String = text.chars().take(TEXT_MAX - 1).collect();
    cut.push('…');
    Some(cut)
}

fn field<'a>(item: &'a Value, key: &str) -> Option<&'a Value> {
    item.get(key).filter(|value| !value.is_null())
}

fn number(item: &Value, key: &str, what: &str) -> Result<Option<f64>> {
    match field(item, key) {
        None => Ok(None),
        Some(value) => value
            .as_f64()
            .filter(|number| number.is_finite())
            .map(Some)
            .ok_or_else(|| err(format!("{what}: {key} must be a number"))),
    }
}

fn string<'a>(item: &'a Value, key: &str, what: &str) -> Result<Option<&'a str>> {
    match field(item, key) {
        None => Ok(None),
        Some(value) => value.as_str().map(Some).ok_or_else(|| err(format!("{what}: {key} must be text"))),
    }
}

/// One anchor out of an annotation: an element id, a point, or (where
/// `rect_keys` allows) a rectangle. None when no key of it is given.
fn anchor(
    item: &Value,
    what: &str,
    element_key: &str,
    point_keys: (&str, &str),
    rect_keys: Option<[&str; 4]>,
) -> Result<Option<Anchor>> {
    let mut found: Vec<Anchor> = Vec::new();
    if let Some(raw) = field(item, element_key) {
        let id = match raw {
            Value::String(text) => crate::element_id(text)?,
            Value::Number(number) => number
                .as_u64()
                .and_then(|id| u32::try_from(id).ok())
                .ok_or_else(|| err(format!("{what}: {element_key} must be an element id such as e12")))?,
            _ => return Err(err(format!("{what}: {element_key} must be an element id such as e12"))),
        };
        found.push(Anchor::Element(id));
    }
    let (x_key, y_key) = point_keys;
    match (number(item, x_key, what)?, number(item, y_key, what)?) {
        (Some(x), Some(y)) => found.push(Anchor::Point(x, y)),
        (None, None) => {}
        _ => return Err(err(format!("{what}: give both {x_key} and {y_key}"))),
    }
    if let Some(keys) = rect_keys {
        let mut edges = [0.0; 4];
        let mut given = 0;
        for (slot, key) in edges.iter_mut().zip(keys) {
            if let Some(value) = number(item, key, what)? {
                *slot = value;
                given += 1;
            }
        }
        match given {
            0 => {}
            4 => {
                let rect = Rect::new(edges[0], edges[1], edges[2], edges[3]);
                if rect.width() < 2.0 || rect.height() < 2.0 {
                    return Err(err(format!("{what}: the rectangle {} to {} is empty", keys[0], keys[3])));
                }
                found.push(Anchor::Rect(rect));
            }
            _ => return Err(err(format!("{what}: a rectangle needs all of {}", keys.join(", ")))),
        }
    }
    match found.len() {
        0 => Ok(None),
        1 => Ok(found.pop()),
        _ => Err(err(format!(
            "{what}: give one target only — {element_key}, or {x_key} and {y_key}{}",
            if rect_keys.is_some() { ", or a rectangle" } else { "" }
        ))),
    }
}

impl Spec {
    fn parse(item: &Value, number_in_list: usize) -> Result<Self> {
        if !item.is_object() {
            return Err(err(format!(
                "annotation {number_in_list} must be an object such as {{\"kind\": \"highlight\", \"element_id\": \"e12\", \"text\": \"…\"}}"
            )));
        }
        let kind_text = item.get("kind").and_then(Value::as_str).unwrap_or_default();
        let kind = Kind::parse(kind_text).ok_or_else(|| {
            err(format!(
                "annotation {number_in_list}: kind must be caption, highlight, circle, arrow or badge{}",
                if kind_text.is_empty() { String::new() } else { format!(", not '{kind_text}'") }
            ))
        })?;
        let what = format!("annotation {number_in_list} ({})", kind.name());
        let target = anchor(item, &what, "element_id", ("x", "y"), Some(["x0", "y0", "x1", "y1"]))?.ok_or_else(|| {
            err(format!(
                "{what}: needs a target — element_id from get_app_state, or x and y, or a rectangle x0, y0, x1, y1"
            ))
        })?;
        let head = anchor(item, &what, "to_element_id", ("to_x", "to_y"), None)?;
        let head = match (kind, head) {
            (Kind::Arrow, None) => {
                return Err(err(format!("{what}: needs where it points — to_element_id, or to_x and to_y")));
            }
            (Kind::Arrow, head) => head,
            (_, Some(_)) => return Err(err(format!("{what}: to_element_id, to_x and to_y belong to an arrow"))),
            (_, None) => None,
        };
        let text = string(item, "text", &what)?.and_then(clean_text);
        if kind == Kind::Caption && text.is_none() {
            return Err(err(format!("{what}: needs text")));
        }
        let side = match string(item, "side", &what)? {
            None => Side::Auto,
            Some(raw) => Side::parse(raw)
                .ok_or_else(|| err(format!("{what}: side must be auto, left, right, above or below")))?,
        };
        let color = string(item, "color", &what)?
            .or(string(item, "colour", &what)?)
            .map(Color::parse)
            .transpose()
            .map_err(|error| err(format!("{what}: {error}")))?;
        let number = match field(item, "number") {
            None => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .filter(|number| *number <= 999)
                    .ok_or_else(|| err(format!("{what}: number must be a whole number from 0 to 999")))?
                    as u32,
            ),
        };
        let id = match string(item, "id", &what)?.map(str::trim) {
            None | Some("") => None,
            Some(id) if id.eq_ignore_ascii_case("all") => {
                return Err(err(format!("{what}: 'all' cannot be an id, it is what clear takes to remove everything")));
            }
            Some(id) if id.chars().count() > 40 => return Err(err(format!("{what}: id is longer than 40 characters"))),
            Some(id) => Some(id.to_string()),
        };
        Ok(Self { kind, anchor: target, head, text, side, color, number, id })
    }
}

impl Request {
    pub fn parse(args: &Value) -> Result<Self> {
        let clear = match field(args, "clear") {
            None | Some(Value::Bool(false)) => Clear::Nothing,
            Some(Value::Bool(true)) => Clear::All,
            Some(Value::String(name)) => Self::clear_named(std::slice::from_ref(name)),
            Some(Value::Array(names)) => {
                let names: Option<Vec<String>> =
                    names.iter().map(|name| name.as_str().map(str::to_string)).collect();
                Self::clear_named(&names.ok_or_else(|| err("clear must list annotation ids or group names, or \"all\""))?)
            }
            Some(_) => return Err(err("clear must list annotation ids or group names, or \"all\"")),
        };
        let specs = match field(args, "annotations") {
            None => Vec::new(),
            Some(Value::Array(items)) => {
                if items.len() > MAX_PER_CALL {
                    return Err(err(format!(
                        "{} annotations is more than the {MAX_PER_CALL} one call may add — add them over several calls",
                        items.len()
                    )));
                }
                items.iter().enumerate().map(|(index, item)| Spec::parse(item, index + 1)).collect::<Result<_>>()?
            }
            Some(_) => return Err(err("annotations must be a list of annotation objects")),
        };
        if specs.is_empty() && clear == Clear::Nothing {
            return Err(err(
                "nothing to draw: give annotations (a list of {kind, element_id or x and y, text}), or clear to remove some",
            ));
        }
        let mut ids: Vec<&str> = specs.iter().filter_map(|spec| spec.id.as_deref()).collect();
        ids.sort_unstable();
        if let Some(pair) = ids.windows(2).find(|pair| pair[0] == pair[1]) {
            return Err(err(format!("two annotations in this call have the id '{}'", pair[0])));
        }
        let group = string(args, "group", "annotate")?.map(str::trim).filter(|group| !group.is_empty());
        if group.is_some_and(|group| group.eq_ignore_ascii_case("all") || group.chars().count() > 40) {
            return Err(err("group must be a name of at most 40 characters other than 'all'"));
        }
        let expire = match field(args, "seconds") {
            None => None,
            Some(value) => match value.as_f64() {
                Some(seconds) if seconds.is_finite() && seconds > 0.0 => {
                    Some(Duration::from_secs_f64(seconds.min(3600.0)))
                }
                _ => return Err(err("seconds must be a positive number")),
            },
        };
        let stagger = match field(args, "stagger_ms") {
            None => Duration::from_millis(300),
            Some(value) => Duration::from_millis(
                value
                    .as_u64()
                    .filter(|ms| *ms <= 2000)
                    .ok_or_else(|| err("stagger_ms must be a whole number from 0 to 2000"))?,
            ),
        };
        Ok(Self { clear, specs, group: group.map(str::to_string), expire, stagger })
    }

    fn clear_named(names: &[String]) -> Clear {
        let names: Vec<String> =
            names.iter().map(|name| name.trim().to_string()).filter(|name| !name.is_empty()).collect();
        if names.iter().any(|name| name.eq_ignore_ascii_case("all")) {
            Clear::All
        } else if names.is_empty() {
            Clear::Nothing
        } else {
            Clear::Named(names)
        }
    }
}

// ----------------------------------------------------------------- layout

/// A caption to place: what it describes and where it may go.
#[derive(Clone, Copy, Debug)]
pub struct CaptionAsk {
    /// What the caption describes, with its own mark (outline, circle): the
    /// caption never covers it.
    pub keep_clear: Rect,
    /// The rectangle whose edges the caption's line ends on: the mark, or
    /// the element itself under a badge.
    pub reach: Rect,
    /// The middle of the target. A caption beside it is level with this
    /// point; one above or below it is centred on it.
    pub center: (f64, f64),
    pub side: Side,
    /// The display area the caption must stay inside.
    pub area: Rect,
    pub scale: f64,
}

/// Where an elbow turns, between the caption and its target.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Turn {
    /// Half way.
    #[default]
    Middle,
    /// Right beside the target: the line leaves it, turns at once and runs
    /// past whatever stands next to the target.
    Target,
    /// Right beside the caption.
    Caption,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub rect: Rect,
    /// The side of its target it went on.
    pub side: Side,
    /// Where its line turns, when it is an elbow.
    pub turn: Turn,
    /// Its text, wrapped at the width that fitted.
    pub mask: TextMask,
    /// False when no free place was left and the caption overlaps another
    /// caption or its own target.
    pub clean: bool,
    /// False when the caption or its line lies over a control or another
    /// annotation's shape: no place clear of them was left.
    pub clear: bool,
}

/// What captions are laid out around.
#[derive(Clone, Copy, Debug, Default)]
pub struct Surroundings<'a> {
    /// The captions already on screen: never covered.
    pub taken: &'a [Rect],
    /// Those captions' lines, as thin rectangles: never covered, and crossed
    /// only when nothing else is free.
    pub lines: &'a [Rect],
    /// What the annotations mark: covered only when nothing else is free.
    pub marks: &'a [Rect],
    /// The app's other controls, as the last read listed them (disabled
    /// ones too): neither a caption nor its line goes over one when there
    /// is a place where they do not, even outside the window.
    pub content: &'a [Rect],
}

/// The widths a caption's text is wrapped at, in 96-dpi pixels. The first,
/// unless the caption is then too tall to sit level with its target between
/// its neighbours: a wider one has fewer lines.
const WRAP_WIDTHS: [f64; 5] = [280.0, 380.0, 480.0, 620.0, 780.0];
/// How far from its target a caption is tried, in 96-dpi pixels.
const GAPS: [f64; 7] = [12.0, 28.0, 52.0, 84.0, 124.0, 172.0, 232.0];
/// The sides in the order they are preferred.
const SIDES: [Side; 4] = [Side::Right, Side::Left, Side::Below, Side::Above];
/// What each wider wrap costs: less than the next side.
const WIDER: f64 = 4.0;
/// What each later side costs.
const NEXT_SIDE: f64 = 18.0;
/// What a caption off to one side of its target, joined by an elbow, costs:
/// more than any free place level with the target.
const ELBOW: f64 = 120.0;
/// What a side other than the one asked for costs: more than an elbow on the
/// side asked for, less than anything that is in the way.
const OTHER_SIDE: f64 = 170.0;
/// What a caption or a line over something costs, at least: a control it
/// does not describe (and more for another annotation's shape). A place that
/// costs this much is taken only when no clear one is left.
const IN_THE_WAY: f64 = 300.0;
/// What a line that meets another caption's line costs: more than striking
/// through a control, since it can no longer be told which caption is whose.
const CROSSED_LINES: f64 = IN_THE_WAY + 200.0;
/// What an elbow costs that takes a caption past another annotation's mark:
/// beside that one, it reads as that one's.
const PAST_ANOTHER: f64 = 130.0;

/// The line that joins a caption to what it describes, from the caption's
/// edge to the target's: straight when the caption is level with (or
/// centred on) its target, a right-angle elbow otherwise, turning where
/// `turn` says. Never slanted. None when the two touch.
pub fn connector(
    side: Side,
    turn: Turn,
    caption: &Rect,
    reach: &Rect,
    center: (f64, f64),
    scale: f64,
) -> Option<Vec<(f64, f64)>> {
    let (cx, cy) = caption.center();
    let (from, to, across) = match side {
        Side::Left => ((caption.right, cy), (reach.left, center.1), true),
        Side::Above => ((cx, caption.bottom), (center.0, reach.top), false),
        Side::Below => ((cx, caption.top), (center.0, reach.bottom), false),
        Side::Right | Side::Auto => ((caption.left, cy), (reach.right, center.1), true),
    };
    let off = if across { from.1 - to.1 } else { from.0 - to.0 };
    if off.abs() < 0.75 {
        // Level to within the pixel the caption was rounded to.
        let to = if across { (to.0, from.1) } else { (from.0, to.1) };
        return (distance(from, to) >= 4.0 * scale).then(|| vec![from, to]);
    }
    // Where the elbow turns, along the axis from the caption to the target.
    let turn_at = |from: f64, to: f64| {
        let stub = 6.0 * scale;
        if (from - to).abs() < 2.0 * stub {
            return (from + to) / 2.0;
        }
        match turn {
            Turn::Middle => (from + to) / 2.0,
            Turn::Target => to + (from - to).signum() * stub,
            Turn::Caption => from - (from - to).signum() * stub,
        }
    };
    Some(if across {
        let turn = turn_at(from.0, to.0);
        vec![from, (turn, from.1), (turn, to.1), to]
    } else {
        let turn = turn_at(from.1, to.1);
        vec![from, (from.0, turn), (to.0, turn), to]
    })
}

/// A connector as thin rectangles, one a segment, for telling what it
/// crosses: the line with a little air on either side.
fn line_rects(path: &[(f64, f64)], scale: f64) -> Vec<Rect> {
    path.windows(2).map(|pair| Rect::new(pair[0].0, pair[0].1, pair[1].0, pair[1].1).inflate(3.0 * scale)).collect()
}

/// The part of its display a caption may use: all of it but a margin, so
/// that the screen's edge never cuts into a caption's.
fn room(ask: &CaptionAsk) -> Rect {
    ask.area.inflate(-8.0 * ask.scale)
}

/// A caption's place level with its target on one side, `gap` away.
fn level_place(ask: &CaptionAsk, side: Side, gap: f64, (width, height): (f64, f64)) -> Rect {
    let (cx, cy) = ask.center;
    let clear = ask.keep_clear;
    // On whole pixels, so its edges and text are sharp.
    let (left, top) = match side {
        Side::Left => (clear.left - gap - width, cy - height / 2.0),
        Side::Above => (cx - width / 2.0, clear.top - gap - height),
        Side::Below => (cx - width / 2.0, clear.bottom + gap),
        Side::Right | Side::Auto => (clear.right + gap, cy - height / 2.0),
    };
    Rect::sized(left.round(), top.round(), width, height)
}

/// `level_place` slid `by` pixels along its side and kept on the display.
fn offset_place(ask: &CaptionAsk, side: Side, gap: f64, size: (f64, f64), by: f64) -> Rect {
    let level = level_place(ask, side, gap, size);
    let (width, height) = size;
    let room = room(ask);
    match side {
        Side::Above | Side::Below => {
            let left = (level.left + by).clamp(room.left, (room.right - width).max(room.left));
            Rect::sized(left.round(), level.top, width, height)
        }
        _ => {
            let top = (level.top + by).clamp(room.top, (room.bottom - height).max(room.top));
            Rect::sized(level.left, top.round(), width, height)
        }
    }
}

/// How far along its side an elbowed caption is tried from level, nearest
/// first: a little, to step past a control beside the target, then by half
/// the caption's own size at a time.
fn offsets(ask: &CaptionAsk, side: Side, (width, height): (f64, f64)) -> Vec<f64> {
    let s = ask.scale;
    let step = match side {
        Side::Above | Side::Below => (width * 0.25).max(24.0 * s),
        _ => (height + 8.0 * s) * 0.5,
    };
    let mut by: Vec<f64> = [20.0, 28.0, 36.0, 48.0, 60.0].iter().map(|near| near * s).collect();
    by.extend((1..=6).map(|steps| f64::from(steps) * step));
    by.sort_by(|a, b| a.total_cmp(b));
    // Up (or left) before down (or right) at each distance, so a column of
    // them all steps the same way.
    by.into_iter().flat_map(|far| [-far, far]).collect()
}

/// A place found for a caption.
#[derive(Clone, Copy)]
struct Spot {
    rect: Rect,
    side: Side,
    turn: Turn,
    /// The width its text is wrapped at.
    wrap: f64,
    cost: f64,
    /// How much of the cost is for wrapping wider than the call started at.
    widened: f64,
    /// How much of it is for what the caption or its line lies over.
    over: f64,
}

impl Spot {
    /// Not placed yet: it takes no room.
    const NOWHERE: Spot = Spot {
        rect: Rect { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 },
        side: Side::Right,
        turn: Turn::Middle,
        wrap: 0.0,
        cost: 0.0,
        widened: 0.0,
        over: 0.0,
    };
}

struct Layout<'a> {
    asks: &'a [CaptionAsk],
    around: Surroundings<'a>,
    wrap: &'a mut dyn FnMut(usize, f64) -> TextMask,
    /// A caption's text at a wrap width, rendered once.
    masks: std::collections::HashMap<(usize, i64), TextMask>,
    /// The captions, and their lines, by ask; `Spot::NOWHERE` and no line
    /// for one that is not placed yet.
    spots: Vec<Spot>,
    lines: Vec<Vec<Rect>>,
}

/// Where each caption goes. Beside its target and level with it (or centred
/// above or below it), joined by a straight line, on the side asked for or
/// the first of right, left, below and above where neither it nor its line
/// lies over its own target, another caption or its line, another
/// annotation's shape, or a control the app lists there. A caption too tall
/// to sit level between its neighbours is first wrapped wider, then tried on
/// the other sides; when no place level with the target is clear it goes off
/// to one side, joined by a right-angle elbow that steps round what is in
/// the way; a side other than the one asked for comes after that. Only when
/// nothing is clear does a caption or a line go over a control, and the
/// result says so (`Placed::clear`). Captions are placed one at a time, each
/// avoiding those before it, in the order given and also from the bottom up
/// and from the top down, and the best of these is kept: one with no room
/// level with its target, at the screen's edge, needs its neighbours to make
/// way, or its line has to cross theirs. The captions of one column then take one wrap
/// width and one edge, so that the column lines up.
///
/// `wrap(i, width)` renders caption `i` wrapped at `width` pixels.
pub fn place_captions(
    asks: &[CaptionAsk],
    around: Surroundings,
    wrap: &mut dyn FnMut(usize, f64) -> TextMask,
) -> Vec<Placed> {
    let mut layout = Layout { asks, around, wrap, masks: Default::default(), spots: Vec::new(), lines: Vec::new() };
    let given: Vec<usize> = (0..asks.len()).collect();
    let mut down = given.clone();
    down.sort_by(|a, b| {
        let (a, b) = (asks[*a].center, asks[*b].center);
        a.1.total_cmp(&b.1).then(a.0.total_cmp(&b.0))
    });
    let mut orders = vec![given, down.iter().rev().copied().collect(), down];
    orders.dedup();
    // Each caption alone would be wrapped only as wide as it needs, and one
    // that still does not fit beside a tall neighbour would change sides.
    // So the whole call is also tried from each wider wrap, and the first
    // that leaves the fewest captions off their side or off level is kept.
    let ideal = asks.len() as f64 * GAPS[0] * 0.6;
    let mut kept: Option<(Vec<Spot>, Vec<bool>, f64)> = None;
    'tried: for base in 0..WRAP_WIDTHS.len() {
        for order in &orders {
            layout.spots = vec![Spot::NOWHERE; asks.len()];
            layout.lines = vec![Vec::new(); asks.len()];
            let mut clean = vec![false; asks.len()];
            let mut score = 0.0;
            for &index in order {
                let (spot, free) = layout.place(index, base);
                score += if free { spot.cost - spot.widened } else { 10_000.0 };
                layout.lines[index] = layout.line(index, &spot.rect, spot.side, spot.turn);
                layout.spots[index] = spot;
                clean[index] = free;
            }
            if kept.as_ref().is_none_or(|(_, _, least)| score < least - 1e-6) {
                kept = Some((layout.spots.clone(), clean, score));
            }
            if score <= ideal + 1e-6 {
                break 'tried;
            }
        }
    }
    let (spots, clean, _) = kept.unwrap_or_default();
    layout.lines = spots.iter().enumerate().map(|(index, spot)| layout.line(index, &spot.rect, spot.side, spot.turn)).collect();
    layout.spots = spots;
    layout.align_columns(&clean);
    (0..asks.len())
        .map(|index| {
            let spot = layout.spots[index];
            Placed {
                rect: spot.rect,
                side: spot.side,
                turn: spot.turn,
                mask: layout.mask(index, spot.wrap),
                clean: clean[index],
                clear: spot.over < IN_THE_WAY,
            }
        })
        .collect()
}

impl Layout<'_> {
    fn key(index: usize, wrap: f64) -> (usize, i64) {
        (index, wrap.round() as i64)
    }

    /// The caption's size with its text wrapped at `wrap`.
    fn size(&mut self, index: usize, wrap: f64) -> (f64, f64) {
        let key = Self::key(index, wrap);
        if !self.masks.contains_key(&key) {
            let mask = (self.wrap)(index, wrap);
            self.masks.insert(key, mask);
        }
        let mask = &self.masks[&key];
        let (pad_x, pad_y) = caption_padding(self.asks[index].scale);
        (mask.width as f64 + 2.0 * pad_x, mask.height as f64 + 2.0 * pad_y)
    }

    fn mask(&self, index: usize, wrap: f64) -> TextMask {
        self.masks.get(&Self::key(index, wrap)).cloned().unwrap_or_default()
    }

    fn line(&self, index: usize, rect: &Rect, side: Side, turn: Turn) -> Vec<Rect> {
        let ask = &self.asks[index];
        connector(side, turn, rect, &ask.reach, ask.center, ask.scale)
            .map(|path| line_rects(&path, ask.scale))
            .unwrap_or_default()
    }

    /// Whether a caption may go there: on its display, off its own target,
    /// and neither it nor its line on another caption or another's line.
    fn free(&self, index: usize, rect: &Rect, side: Side, turn: Turn) -> bool {
        let ask = &self.asks[index];
        let breathing = 5.0 * ask.scale;
        let line = self.line(index, rect, side, turn);
        let apart = |other: &Rect| rect.inflate(breathing).overlap(other) == 0.0 && line.iter().all(|part| part.overlap(other) == 0.0);
        room(ask).holds(rect)
            && rect.overlap(&ask.keep_clear) == 0.0
            && self.around.taken.iter().all(apart)
            && self.around.lines.iter().all(|part| rect.overlap(part) == 0.0)
            && self.spots.iter().enumerate().all(|(other, spot)| other == index || apart(&spot.rect))
            && self.lines.iter().enumerate().all(|(other, parts)| other == index || parts.iter().all(|part| rect.overlap(part) == 0.0))
    }

    /// What it costs to put a caption there for what it and its line would
    /// lie over: nothing when both are clear, `IN_THE_WAY` or more for a
    /// control the caption does not describe, more again for another
    /// annotation's shape or another caption's line.
    fn covering(&self, index: usize, rect: &Rect, side: Side, turn: Turn) -> f64 {
        let ask = &self.asks[index];
        let area = (rect.width() * rect.height()).max(1.0);
        let line = self.line(index, rect, side, turn);
        let crossed = |other: &Rect| line.iter().any(|part| part.overlap(other) > 0.0);
        let mut cost = 0.0;
        for mark in self.around.marks {
            let over = rect.overlap(mark);
            if over > 0.0 {
                cost += 1000.0 + 200.0 * over / area;
            } else if *mark != ask.keep_clear && crossed(mark) {
                cost += IN_THE_WAY + 100.0;
            }
        }
        let others = self.lines.iter().enumerate().filter(|(other, _)| *other != index).flat_map(|(_, parts)| parts);
        if others.chain(self.around.lines).any(crossed) {
            cost += CROSSED_LINES;
        }
        // A line over a control strikes it through; a caption over one hides
        // it, which is worse.
        let (mut under, mut hidden, mut struck) = (0.0, 0.0, 0.0);
        for control in self.around.content {
            // What the target is, sits in or holds is not beside it.
            if ask.keep_clear.inflate(1.0).holds(control) || control.holds(&ask.reach) {
                continue;
            }
            let over = rect.overlap(control);
            // A control standing beside the target, on the caption's side:
            // the caption starts past it, rather than tucked above or below
            // it, so a column of captions clears what stands in that column.
            let clear = &ask.keep_clear;
            let beside = match side {
                Side::Above | Side::Below => {
                    control.left < clear.right
                        && control.right > clear.left
                        && rect.top < control.bottom
                        && rect.bottom > control.top
                }
                _ => {
                    control.top < clear.bottom
                        && control.bottom > clear.top
                        && rect.left < control.right
                        && rect.right > control.left
                }
            };
            if over > 0.0 {
                under += over / area;
                hidden += 1.0;
            } else if beside || crossed(control) {
                struck += 1.0;
            }
        }
        if hidden + struck > 0.0 {
            let worst = if hidden > 0.0 { IN_THE_WAY + 150.0 } else { IN_THE_WAY };
            cost += (worst + 20.0 * (hidden + struck - 1.0) + 60.0 * under).min(800.0);
        }
        cost
    }

    /// The widths to wrap caption `index` at, narrowest first: the usual
    /// ones from `base` on, and what is free beside its target up to the
    /// display's edge.
    fn wraps(&self, index: usize, base: usize) -> Vec<f64> {
        let ask = &self.asks[index];
        let s = ask.scale;
        let (pad_x, _) = caption_padding(s);
        let edge = 2.0 * pad_x + GAPS[0] * s + 4.0 * s;
        let mut wraps: Vec<f64> = WRAP_WIDTHS.iter().map(|width| width * s).collect();
        let room = room(ask);
        for free in [room.right - ask.keep_clear.right - edge, ask.keep_clear.left - room.left - edge] {
            if free > wraps[0] && free < wraps[wraps.len() - 1] && wraps.iter().all(|width| (width - free).abs() > 24.0 * s) {
                wraps.push(free.floor());
            }
        }
        wraps.sort_by(|a, b| a.total_cmp(b));
        let least = WRAP_WIDTHS[base.min(WRAP_WIDTHS.len() - 1)] * s - 0.5;
        wraps.retain(|width| *width >= least);
        wraps
    }

    fn place(&mut self, index: usize, base: usize) -> (Spot, bool) {
        let ask = self.asks[index];
        let wraps = self.wraps(index, base);
        // The sides, each with what going there costs: in order, or the one
        // asked for and then the others, which come after an elbow on it.
        let sides: Vec<(Side, f64)> = SIDES
            .iter()
            .enumerate()
            .map(|(rank, side)| match ask.side {
                Side::Auto => (*side, rank as f64 * NEXT_SIDE),
                asked if asked == *side => (*side, 0.0),
                _ => (*side, OTHER_SIDE + rank as f64 * NEXT_SIDE),
            })
            .collect();
        if let Some(spot) = self.best(index, &sides, &wraps) {
            return (spot, true);
        }
        // Nowhere free: on the display, covering as little as it can.
        let wrap = wraps[0];
        let size = self.size(index, wrap);
        let crowding = |layout: &Self, rect: &Rect| {
            4.0 * rect.overlap(&ask.keep_clear)
                + layout.around.taken.iter().map(|other| rect.overlap(other)).sum::<f64>()
                + layout.spots.iter().map(|spot| rect.overlap(&spot.rect)).sum::<f64>()
        };
        let mut best: Option<(Rect, Side, f64)> = None;
        for side in SIDES {
            for gap in GAPS {
                for by in std::iter::once(0.0).chain(offsets(&ask, side, size)) {
                    let rect = offset_place(&ask, side, gap * ask.scale, size, by);
                    if !ask.area.holds(&rect) {
                        continue;
                    }
                    let crowd = crowding(self, &rect) + by.abs() / 100.0;
                    if best.is_none_or(|(_, _, least)| crowd < least) {
                        best = Some((rect, side, crowd));
                    }
                }
            }
        }
        let (rect, side, _) = best.unwrap_or_else(|| (Rect::sized(ask.area.left, ask.area.top, size.0, size.1), Side::Right, 0.0));
        (Spot { rect, side, turn: Turn::Middle, wrap, cost: f64::INFINITY, widened: 0.0, over: f64::INFINITY }, false)
    }

    /// The cheapest free place on `sides` (each with its own cost), if there is one.
    fn best(&mut self, index: usize, sides: &[(Side, f64)], wraps: &[f64]) -> Option<Spot> {
        let ask = self.asks[index];
        let s = ask.scale;
        let mut best: Option<Spot> = None;
        let keep = |best: &mut Option<Spot>, spot: Spot| {
            if best.is_none_or(|least| spot.cost < least.cost) {
                *best = Some(spot);
            }
        };
        let mut tried: Vec<(usize, f64)> = Vec::new();
        let mut last = None;
        for (level, wrap) in wraps.iter().enumerate() {
            // A wider caption is worth trying only while the best place so
            // far costs more than widening does.
            let widened = level as f64 * WIDER;
            if level > 0 && best.is_some_and(|spot| spot.cost <= widened + GAPS[0] * 0.6) {
                break;
            }
            let size = self.size(index, *wrap);
            if last == Some(size) {
                // It no longer wraps any differently.
                break;
            }
            last = Some(size);
            tried.push((level, *wrap));
            for (side, aside) in sides {
                for gap in GAPS {
                    let rect = level_place(&ask, *side, gap * s, size);
                    if self.free(index, &rect, *side, Turn::Middle) {
                        let over = self.covering(index, &rect, *side, Turn::Middle);
                        let cost = aside + gap * 0.6 + widened + over;
                        keep(&mut best, Spot { rect, side: *side, turn: Turn::Middle, wrap: *wrap, cost, widened, over });
                    }
                }
            }
        }
        // Nothing level with the target is clear: off to one side, joined
        // by an elbow that turns where its line stays clear.
        if best.is_none_or(|spot| spot.cost > ELBOW) {
            let ends: Vec<(usize, f64)> = match (tried.first(), tried.last()) {
                (Some(first), Some(last)) if first.0 != last.0 => vec![*first, *last],
                (Some(first), _) => vec![*first],
                _ => Vec::new(),
            };
            for (level, wrap) in ends {
                let size = self.size(index, wrap);
                let widened = level as f64 * WIDER;
                for (side, aside) in sides {
                    // From the second gap: an elbow needs room to turn.
                    for gap in &GAPS[1..] {
                        for by in offsets(&ask, *side, size) {
                            let rect = offset_place(&ask, *side, gap * s, size, by);
                            let mut base = ELBOW + aside + rect.gap_to(&ask.keep_clear) / s * 0.6 + by.abs() / s * 0.15 + widened;
                            let span = rect.union(&ask.reach);
                            if self.around.marks.iter().any(|mark| {
                                let (x, y) = mark.center();
                                *mark != ask.keep_clear && span.holds(&Rect::at(x, y))
                            }) {
                                base += PAST_ANOTHER;
                            }
                            if best.is_some_and(|spot| spot.cost <= base) {
                                continue;
                            }
                            for turn in [Turn::Middle, Turn::Target, Turn::Caption] {
                                if self.free(index, &rect, *side, turn) {
                                    let over = self.covering(index, &rect, *side, turn);
                                    keep(&mut best, Spot { rect, side: *side, turn, wrap, cost: base + over, widened, over });
                                }
                            }
                        }
                    }
                }
            }
        }
        best
    }

    /// Make a column read as a column. The captions beside targets whose
    /// edges line up (on the same side, level with them) take one wrap
    /// width, the widest any of them needed; then one edge, as far out as
    /// the furthest of them had to go to clear what stands beside its
    /// target; and those of them that fill most of the column's width take
    /// all of it. Each step is dropped for a caption, or a column, where the
    /// result would not fit or would lie over more than before.
    fn align_columns(&mut self, clean: &[bool]) {
        // (right side?, the targets' edge) of every caption that can line up.
        let mut edges: Vec<(bool, f64, usize)> = Vec::new();
        // Which of them are level with their target, joined by a straight line.
        let mut level = vec![false; self.spots.len()];
        for (index, spot) in self.spots.iter().enumerate() {
            let ask = &self.asks[index];
            level[index] = connector(spot.side, spot.turn, &spot.rect, &ask.reach, ask.center, ask.scale).is_none_or(|path| path.len() == 2);
            if !clean[index] {
                continue;
            }
            match spot.side {
                Side::Right => edges.push((true, ask.keep_clear.right, index)),
                Side::Left => edges.push((false, ask.keep_clear.left, index)),
                _ => {}
            }
        }
        edges.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut columns: Vec<(bool, Vec<usize>)> = Vec::new();
        let mut first_edge = f64::NAN;
        for (right, edge, index) in edges {
            let near = 8.0 * self.asks[index].scale;
            match columns.last_mut() {
                Some((side, members)) if *side == right && (edge - first_edge).abs() <= near => members.push(index),
                _ => {
                    columns.push((right, vec![index]));
                    first_edge = edge;
                }
            }
        }
        for (right, members) in columns {
            if members.len() < 2 {
                continue;
            }
            let side = if right { Side::Right } else { Side::Left };
            // Put `rect` in place of caption `index`'s if it is free there and
            // lies over no more than the caption did.
            let swap = |layout: &mut Self, index: usize, rect: Rect, wrap: f64| {
                let old = layout.spots[index];
                let over = layout.covering(index, &rect, side, old.turn);
                if layout.free(index, &rect, side, old.turn) && over <= old.over {
                    layout.lines[index] = layout.line(index, &rect, side, old.turn);
                    layout.spots[index] = Spot { rect, wrap, over, ..old };
                }
            };
            let widest = members.iter().map(|index| self.spots[*index].wrap).fold(0.0, f64::max);
            for index in &members {
                let old = self.spots[*index];
                // An elbowed caption keeps its wrap: its place was chosen for its height.
                if old.wrap >= widest || !level[*index] {
                    continue;
                }
                let size = self.size(*index, widest);
                if size == (old.rect.width(), old.rect.height()) {
                    self.spots[*index].wrap = widest;
                    continue;
                }
                let gap = if right { old.rect.left - self.asks[*index].keep_clear.right } else { self.asks[*index].keep_clear.left - old.rect.right };
                let rect = level_place(&self.asks[*index], side, gap, size);
                swap(self, *index, rect, widest);
            }
            // One edge for the whole column, or none of it moves.
            let edge = if right {
                members.iter().map(|index| self.spots[*index].rect.left).fold(f64::MIN, f64::max)
            } else {
                members.iter().map(|index| self.spots[*index].rect.right).fold(f64::MAX, f64::min)
            };
            let (before_spots, before_lines) = (self.spots.clone(), self.lines.clone());
            for index in &members {
                let old = self.spots[*index];
                let left = if right { edge } else { edge - old.rect.width() };
                let rect = Rect::sized(left, old.rect.top, old.rect.width(), old.rect.height());
                self.lines[*index] = self.line(*index, &rect, side, old.turn);
                self.spots[*index] = Spot { rect, ..old };
            }
            let fits = members.iter().all(|index| {
                let spot = self.spots[*index];
                self.free(*index, &spot.rect, side, spot.turn)
                    && self.covering(*index, &spot.rect, side, spot.turn) <= before_spots[*index].over
            });
            if fits {
                for index in &members {
                    let spot = self.spots[*index];
                    self.spots[*index].over = self.covering(*index, &spot.rect, side, spot.turn);
                }
            } else {
                self.spots = before_spots;
                self.lines = before_lines;
            }
            // Those that fill most of the column's width take all of it; a
            // short one stays as short as its text.
            let across = members.iter().map(|index| self.spots[*index].rect.width()).fold(0.0, f64::max);
            for index in &members {
                let old = self.spots[*index];
                let width = old.rect.width();
                if width >= across || width < across * 0.6 {
                    continue;
                }
                let rect = if right {
                    Rect::sized(old.rect.left, old.rect.top, across, old.rect.height())
                } else {
                    Rect::sized(old.rect.right - across, old.rect.top, across, old.rect.height())
                };
                swap(self, *index, rect, old.wrap);
            }
        }
    }
}

// ------------------------------------------------------------------- scene

/// Rendered text: how much of each pixel the glyphs cover. The platform draws
/// it (fonts are the system's); everything else is drawn here.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextMask {
    pub width: usize,
    pub height: usize,
    pub alpha: Vec<u8>,
}

/// The platform's text renderer.
pub trait TextEngine {
    /// `text` wrapped to `max_width` pixels in a font `size` pixels tall.
    fn render(&self, text: &str, max_width: f64, size: f64, bold: bool) -> TextMask;
}

#[derive(Clone, Debug)]
pub struct Caption {
    pub rect: Rect,
    pub mask: TextMask,
    /// The side of the target it is on.
    pub side: Side,
    /// Where its line turns, when it is an elbow.
    pub turn: Turn,
}

/// One annotation on screen.
#[derive(Clone, Debug)]
pub struct Item {
    pub id: String,
    pub group: Option<String>,
    pub kind: Kind,
    /// What it marks. A point target is an empty rectangle at the point.
    pub target: Rect,
    pub point: bool,
    /// An arrow's head: its target and whether that is a point.
    pub head: Option<(Rect, bool)>,
    pub color: Color,
    /// Pixels per 96-dpi pixel on the display the target is on.
    pub scale: f64,
    pub badge: Option<(u32, TextMask)>,
    pub caption: Option<Caption>,
    /// A highlight's or a circle's shape, fitted among its neighbours
    /// (`fit_outlines`); None for the other kinds, and before fitting.
    pub outline: Option<Outline>,
    /// The native window the target is in, for the platform to watch.
    pub window: Option<isize>,
    /// The display the target is on, taskbar included when the target is there.
    pub display: Rect,
    /// Which annotate call added it.
    pub batch: u64,
    pub start: Instant,
    pub expires: Option<Instant>,
    pub removing: Option<Instant>,
    /// Its target is behind another app's window right now: not drawn.
    pub covered: bool,
}

/// A circle is drawn round a target at most this many times as long as it is
/// wide (or as tall as it is wide)...
const CIRCLE_ASPECT: f64 = 2.5;
/// ...and only up to this many 96-dpi pixels across. Anything else gets
/// highlight's rounded outline.
const CIRCLE_ACROSS: f64 = 100.0;

/// How long a shape takes to be traced.
const TRACE: Duration = Duration::from_millis(420);
/// How long a caption's leader takes to reach its target.
const LEADER: Duration = Duration::from_millis(160);
const FADE_IN: Duration = Duration::from_millis(200);
const FADE_OUT: Duration = Duration::from_millis(180);

/// How much of an annotation is drawn at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stage {
    /// How far the shape is traced, 0 to 1.
    pub shape: f64,
    pub leader: f64,
    /// The caption's (and a badge's) opacity.
    pub caption: f64,
    /// Everything's opacity: below 1 while the annotation fades away.
    pub opacity: f64,
}

fn ease(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn ratio(elapsed: Duration, of: Duration) -> f64 {
    (elapsed.as_secs_f64() / of.as_secs_f64().max(1e-6)).clamp(0.0, 1.0)
}

impl Item {
    fn stroke(&self) -> f64 {
        3.0 * self.scale
    }

    fn halo(&self) -> f64 {
        1.25 * self.scale
    }

    /// When the caption starts to appear, after the annotation's own start.
    fn caption_delay(&self) -> Duration {
        match self.kind {
            Kind::Caption => Duration::ZERO,
            Kind::Badge => FADE_IN / 2,
            _ => TRACE.mul_f64(0.6),
        }
    }

    /// How long the whole draw-in takes.
    pub fn draw_time(&self) -> Duration {
        let shape = match self.kind {
            Kind::Caption => Duration::ZERO,
            Kind::Badge => FADE_IN,
            _ => TRACE,
        };
        match self.caption {
            Some(_) => shape.max(self.caption_delay() + LEADER + FADE_IN),
            None => shape,
        }
    }

    /// What to draw at `now`; None before its turn, while covered, and once
    /// it has faded away. `instant` skips every animation (reduce motion).
    pub fn stage(&self, now: Instant, instant: bool) -> Option<Stage> {
        if self.covered {
            return None;
        }
        let opacity = match self.removing {
            None => 1.0,
            Some(_) if instant => return None,
            Some(since) => 1.0 - ratio(now.saturating_duration_since(since), FADE_OUT),
        };
        if opacity <= 0.0 {
            return None;
        }
        if instant {
            return Some(Stage { shape: 1.0, leader: 1.0, caption: 1.0, opacity });
        }
        let elapsed = now.checked_duration_since(self.start)?;
        let shape = match self.kind {
            Kind::Badge => ease(ratio(elapsed, FADE_IN)),
            _ => ease(ratio(elapsed, TRACE)),
        };
        let since_caption = elapsed.saturating_sub(self.caption_delay());
        let (leader, caption) = if elapsed < self.caption_delay() {
            (0.0, 0.0)
        } else {
            (ease(ratio(since_caption, LEADER)), ratio(since_caption.saturating_sub(LEADER / 2), FADE_IN))
        };
        Some(Stage { shape, leader, caption, opacity })
    }

    /// Whether it is neither drawing in nor fading away.
    fn settled(&self, now: Instant, instant: bool) -> bool {
        if self.removing.is_some() {
            return self.gone(now, instant);
        }
        instant || now.checked_duration_since(self.start).is_some_and(|elapsed| elapsed >= self.draw_time())
    }

    /// Whether its removal has finished.
    fn gone(&self, now: Instant, instant: bool) -> bool {
        self.removing.is_some_and(|since| instant || now.saturating_duration_since(since) >= FADE_OUT)
    }

    /// The rectangle its own mark fills, which its caption stays clear of.
    pub fn mark(&self) -> Rect {
        let s = self.scale;
        match self.kind {
            Kind::Highlight | Kind::Circle => match self.outline.or_else(|| self.natural_outline()) {
                Some(Outline::Circle(radius)) => {
                    let (cx, cy) = self.target.center();
                    Rect::at(cx, cy).inflate(radius)
                }
                Some(Outline::Rounded([left, top, right, bottom])) => Rect {
                    left: self.target.left - left,
                    top: self.target.top - top,
                    right: self.target.right + right,
                    bottom: self.target.bottom + bottom,
                },
                None => self.target,
            },
            Kind::Badge => {
                let (cx, cy) = self.badge_center();
                // The element the badge numbers stays readable too.
                Rect::at(cx, cy).inflate(self.badge_radius()).union(&self.target)
            }
            Kind::Arrow => {
                let (tail, _) = self.arrow_ends();
                Rect::at(tail.0, tail.1).inflate(4.0 * s)
            }
            Kind::Caption => self.target.inflate(if self.point { 6.0 * s } else { 2.0 * s }),
        }
    }

    /// Whether it draws an outline round its target.
    fn outlined(&self) -> bool {
        matches!(self.kind, Kind::Highlight | Kind::Circle)
    }

    /// A rounded outline's padding with nothing near it.
    fn even_padding(&self) -> [f64; 4] {
        [if self.point { 18.0 } else { 4.0 } * self.scale; 4]
    }

    /// The smallest circle that still encloses the target: through its
    /// corners, or 10 px round a point.
    fn least_radius(&self) -> f64 {
        if self.point { 10.0 * self.scale } else { self.target.width().hypot(self.target.height()) / 2.0 }
    }

    /// The outline it gets with nothing near it. A `circle` is a true circle,
    /// centred on its target and enclosing all of it, never an ellipse, but
    /// only round a compact target: round one more than `CIRCLE_ASPECT`
    /// times as long as it is wide, or one whose circle would be more than
    /// `CIRCLE_ACROSS` pixels across, a circle would lie over the rows around
    /// it, and it gets highlight's rounded outline instead.
    fn natural_outline(&self) -> Option<Outline> {
        if !self.outlined() {
            return None;
        }
        let s = self.scale;
        if self.kind == Kind::Circle {
            if self.point {
                return Some(Outline::Circle(20.0 * s));
            }
            let (width, height) = (self.target.width(), self.target.height());
            let radius = (width.hypot(height) / 2.0 + 4.0 * s).max(14.0 * s);
            let compact = width.max(height) <= CIRCLE_ASPECT * width.min(height);
            if compact && 2.0 * radius <= CIRCLE_ACROSS * s {
                return Some(Outline::Circle(radius));
            }
        }
        Some(Outline::Rounded(self.even_padding()))
    }

    /// The radius of the circle it draws; None when it draws a rounded
    /// outline (and for every kind that draws neither).
    pub fn circle_radius(&self) -> Option<f64> {
        match self.outline.or_else(|| self.natural_outline()) {
            Some(Outline::Circle(radius)) => Some(radius),
            _ => None,
        }
    }

    /// The middle of what a caption describes: it sits level with this.
    fn center(&self) -> (f64, f64) {
        match self.kind {
            Kind::Arrow => self.arrow_ends().0,
            _ => self.target.center(),
        }
    }

    /// The rectangle whose edge a caption's line ends on: the mark, the
    /// element itself under a badge (the line would otherwise stop short of
    /// it, level with nothing), or just off the element a caption points at.
    fn reach(&self) -> Rect {
        match self.kind {
            Kind::Badge if !self.point => self.target,
            Kind::Arrow => {
                let (x, y) = self.arrow_ends().0;
                Rect::at(x, y)
            }
            Kind::Caption if self.point => self.target,
            Kind::Caption => self.target.inflate(3.0 * self.scale),
            _ => self.mark(),
        }
    }

    fn badge_radius(&self) -> f64 {
        12.0 * self.scale
    }

    /// A badge sits on its point, or on the top-left corner of its element,
    /// moved in from the edge of the display so its number can be read: on a
    /// sidebar at the screen's edge half the disc was cut off.
    fn badge_center(&self) -> (f64, f64) {
        let (x, y) = (self.target.left, self.target.top);
        let display = &self.display;
        let keep = self.badge_radius() + 1.5 * self.scale;
        let within = |at: f64, low: f64, high: f64| if high - low < 2.0 * keep { at } else { at.clamp(low + keep, high - keep) };
        (within(x, display.left, display.right), within(y, display.top, display.bottom))
    }

    /// An arrow's tail and tip: on the edge of an element (a little off it),
    /// or the point itself.
    fn arrow_ends(&self) -> ((f64, f64), (f64, f64)) {
        let gap = 5.0 * self.scale;
        let (head, head_is_point) = self.head.unwrap_or((self.target, true));
        let (from_center, to_center) = (self.target.center(), head.center());
        let end = |rect: &Rect, point: bool, toward: (f64, f64)| {
            if point { rect.center() } else { rect.inflate(gap).edge_toward(toward.0, toward.1) }
        };
        let (tail, tip) = (end(&self.target, self.point, to_center), end(&head, head_is_point, from_center));
        // Between neighbours there is no room for an arrow from edge to edge
        // (and overlapping ones would turn it round): it runs from inside
        // one to inside the other, clear of their middles.
        let short = distance(tail, tip) < 40.0 * self.scale
            || (tip.0 - tail.0) * (to_center.0 - from_center.0) + (tip.1 - tail.1) * (to_center.1 - from_center.1) <= 0.0;
        if short && !(self.point && head_is_point) {
            let inside = |center: (f64, f64), edge: (f64, f64)| {
                (center.0 + (edge.0 - center.0) * 0.5, center.1 + (edge.1 - center.1) * 0.5)
            };
            let from = if self.point { tail } else { inside(from_center, self.target.edge_toward(to_center.0, to_center.1)) };
            let to = if head_is_point { tip } else { inside(to_center, head.edge_toward(from_center.0, from_center.1)) };
            return (from, to);
        }
        (tail, tip)
    }

    /// A caption's line, from the caption's edge to what it describes:
    /// straight, or a right-angle elbow (see `connector`). None when they touch.
    pub fn leader(&self) -> Option<Vec<(f64, f64)>> {
        let caption = self.caption.as_ref()?;
        connector(caption.side, caption.turn, &caption.rect, &self.reach(), self.center(), self.scale)
    }

    /// Everything it draws, for sizing the overlay.
    pub fn bounds(&self) -> Rect {
        let grow = self.stroke() / 2.0 + self.halo() + 2.0;
        let mut bounds = match self.kind {
            Kind::Arrow => {
                let (tail, tip) = self.arrow_ends();
                Rect::new(tail.0, tail.1, tip.0, tip.1).inflate(8.0 * self.scale)
            }
            Kind::Caption => {
                let (x, y) = self.target.center();
                Rect::at(x, y)
            }
            _ => self.mark(),
        };
        if let Some(caption) = &self.caption {
            bounds = bounds.union(&caption.rect);
        }
        for point in self.leader().unwrap_or_default() {
            bounds = bounds.union(&Rect::at(point.0, point.1).inflate(6.0 * self.scale));
        }
        bounds.inflate(grow)
    }

    /// The shape and the caption's leader.
    fn draw_marks(&self, canvas: &mut Canvas, stage: &Stage) {
        let (s, width, halo) = (self.scale, self.stroke(), self.halo());
        let outlined = |canvas: &mut Canvas, path: &[(f64, f64)], width: f64, fraction: f64, opacity: f64| {
            canvas.stroke_path(path, width + 2.0 * halo, Color::BLACK, 0.6 * opacity, fraction);
            canvas.stroke_path(path, width, self.color, opacity, fraction);
        };
        match self.kind {
            Kind::Highlight | Kind::Circle => match self.circle_radius() {
                Some(radius) => {
                    let (cx, cy) = self.target.center();
                    outlined(canvas, &circle_path(cx, cy, radius), width, stage.shape, stage.opacity);
                }
                None => {
                    let mark = self.mark();
                    let radius = (7.0 * s).min(mark.width() / 2.0).min(mark.height() / 2.0);
                    canvas.fill_round_rect(mark, radius, self.color, 0.10 * stage.shape * stage.opacity);
                    outlined(canvas, &round_rect_path(mark, radius), width, stage.shape, stage.opacity);
                }
            },
            Kind::Arrow => {
                let (tail, tip) = self.arrow_ends();
                self.draw_arrow(canvas, tail, tip, width, stage.shape, stage.opacity);
            }
            Kind::Badge | Kind::Caption => {}
        }
        if let Some(path) = self.leader()
            && stage.leader > 0.0
        {
            let thin = 2.0 * s;
            let opacity = stage.opacity;
            let to = path[path.len() - 1];
            if self.kind == Kind::Caption {
                // A plain caption points at its target: the last stretch of
                // its line is an arrow, after any elbow.
                let (lead, last) = path.split_at(path.len() - 1);
                let before: f64 = lead.windows(2).map(|pair| distance(pair[0], pair[1])).sum();
                let end = distance(lead[lead.len() - 1], last[0]);
                let drawn = stage.leader * (before + end);
                if before > 0.0 {
                    outlined(canvas, lead, thin, (drawn / before).min(1.0), opacity);
                }
                if drawn > before && end > 0.0 {
                    self.draw_arrow(canvas, lead[lead.len() - 1], to, thin, (drawn - before) / end, opacity);
                }
            } else {
                outlined(canvas, &path, thin, stage.leader, opacity);
                if stage.leader >= 1.0 {
                    let dot = Rect::at(to.0, to.1);
                    canvas.fill_round_rect(dot.inflate(3.5 * s + halo), 99.0 * s, Color::BLACK, 0.6 * opacity);
                    canvas.fill_round_rect(dot.inflate(3.5 * s), 99.0 * s, self.color, opacity);
                }
            }
        }
    }

    /// A line that grows from `tail` towards `tip`, with its head at the end
    /// it has reached.
    fn draw_arrow(&self, canvas: &mut Canvas, tail: (f64, f64), tip: (f64, f64), width: f64, grown: f64, opacity: f64) {
        let length = distance(tail, tip);
        if length < 1.0 || grown <= 0.0 {
            return;
        }
        let halo = self.halo();
        let (ux, uy) = ((tip.0 - tail.0) / length, (tip.1 - tail.1) / length);
        let head = (width * 4.2).min(length * 0.6);
        let reach = length * grown;
        let end = (tail.0 + ux * reach, tail.1 + uy * reach);
        // The line stops inside the head, so its blunt end never shows at the tip.
        let shaft = (reach - head * 0.7).max(0.0);
        let shaft_end = (tail.0 + ux * shaft, tail.1 + uy * shaft);
        let triangle = |grow: f64| {
            let (length, half) = (head + grow * 1.6, head * 0.55 + grow);
            let back = (end.0 - ux * length + ux * grow * 0.6, end.1 - uy * length + uy * grow * 0.6);
            let point = (end.0 + ux * grow, end.1 + uy * grow);
            [point, (back.0 - uy * half, back.1 + ux * half), (back.0 + uy * half, back.1 - ux * half)]
        };
        if shaft > 0.5 {
            canvas.stroke_path(&[tail, shaft_end], width + 2.0 * halo, Color::BLACK, 0.6 * opacity, 1.0);
        }
        canvas.fill_convex(&triangle(halo), Color::BLACK, 0.6 * opacity);
        if shaft > 0.5 {
            canvas.stroke_path(&[tail, shaft_end], width, self.color, opacity, 1.0);
        }
        canvas.fill_convex(&triangle(0.0), self.color, opacity);
    }

    /// The caption and the badge, drawn over every mark.
    fn draw_labels(&self, canvas: &mut Canvas, stage: &Stage) {
        let s = self.scale;
        if let Some((_, digits)) = &self.badge {
            let (cx, cy) = self.badge_center();
            let opacity = stage.shape * stage.opacity;
            // Pops in: from 60% of its size.
            let radius = self.badge_radius() * (0.6 + 0.4 * stage.shape);
            let disc = Rect::at(cx, cy);
            canvas.fill_round_rect(disc.inflate(radius + 1.5 * s), 99.0 * s, self.color.ink(), 0.85 * opacity);
            canvas.fill_round_rect(disc.inflate(radius), 99.0 * s, self.color, opacity);
            canvas.blit_mask(
                digits,
                cx - digits.width as f64 / 2.0,
                cy - digits.height as f64 / 2.0,
                self.color.ink(),
                opacity,
            );
        }
        if let Some(caption) = &self.caption {
            let opacity = stage.caption * stage.opacity;
            if opacity <= 0.0 {
                return;
            }
            let radius = (9.0 * s).min(caption.rect.height() / 2.0);
            // The pointer's caption, inverted like the hand itself: a dark
            // pill with a thin edge in the annotation's colour.
            canvas.fill_round_rect(caption.rect.inflate(1.25 * s), radius + 1.25 * s, self.color, 0.9 * opacity);
            canvas.fill_round_rect(caption.rect, radius, Color { r: 16, g: 16, b: 18 }, opacity);
            let (pad_x, pad_y) = caption_padding(s);
            canvas.blit_mask(&caption.mask, caption.rect.left + pad_x, caption.rect.top + pad_y, Color::WHITE, opacity);
        }
    }
}

/// The space between a caption's text and its edge.
fn caption_padding(scale: f64) -> (f64, f64) {
    ((10.0 * scale).round(), (6.0 * scale).round())
}

/// What `clear` matches: everything, or annotations by id or group.
fn named_by(item: &Item, clear: &Clear) -> bool {
    match clear {
        Clear::Nothing => false,
        Clear::All => true,
        Clear::Named(names) => names.iter().any(|name| *name == item.id || item.group.as_deref() == Some(name.as_str())),
    }
}

/// Every annotation on screen.
#[derive(Default)]
pub struct Scene {
    pub items: Vec<Item>,
    next_id: u64,
    next_batch: u64,
    /// Skip draw-in and fades: the system's reduce-motion setting is on.
    pub instant: bool,
}

/// An annotation's target once the platform has found it on screen.
#[derive(Clone, Debug)]
pub struct Place {
    pub rect: Rect,
    pub point: bool,
    pub window: Option<isize>,
    /// How the result names it: e12, or (x, y).
    pub name: String,
}

/// A request's annotation with everything the platform resolved for it.
#[derive(Clone, Debug)]
pub struct Resolved {
    pub spec: Spec,
    pub place: Place,
    pub head: Option<Place>,
    pub scale: f64,
    /// The work area of the display the target is on.
    pub area: Rect,
}

/// What one annotate call did, for its result text.
#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub cleared: usize,
    /// (id, what it is and what it is on) of each annotation added.
    pub drawn: Vec<(String, String)>,
    /// Ids whose caption found no free place.
    pub crowded: Vec<String>,
    /// Ids whose caption or line lies over a control or another shape,
    /// because no place clear of them was left.
    pub in_the_way: Vec<String>,
    pub on_screen: usize,
    pub draw_in: Duration,
    pub expire: Option<Duration>,
    /// What else the caller should know: shapes left overlapping, and so on.
    pub notes: Vec<String>,
}

impl Scene {
    /// The annotations that are up and staying.
    pub fn live(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(|item| item.removing.is_none())
    }

    /// Start removing what `clear` names. Returns how many that is.
    pub fn clear(&mut self, clear: &Clear, now: Instant) -> usize {
        let mut cleared = 0;
        for item in self.items.iter_mut().filter(|item| item.removing.is_none()) {
            if named_by(item, clear) {
                item.removing = Some(now);
                cleared += 1;
            }
        }
        cleared
    }

    /// Start removing the annotations with these ids. Returns how many.
    pub fn remove_ids(&mut self, ids: &[String], now: Instant) -> usize {
        let mut removed = 0;
        for item in self.items.iter_mut().filter(|item| item.removing.is_none() && ids.contains(&item.id)) {
            item.removing = Some(now);
            removed += 1;
        }
        removed
    }

    /// Start removing the annotations in `window` that an annotate call up to
    /// `batch` added: its content moved under them. Returns how many.
    pub fn remove_window(&mut self, window: isize, batch: u64, now: Instant) -> usize {
        let mut removed = 0;
        for item in self.items.iter_mut() {
            if item.removing.is_none() && item.window == Some(window) && item.batch <= batch {
                item.removing = Some(now);
                removed += 1;
            }
        }
        removed
    }

    /// Start removing what has reached its expiry. True when something did.
    pub fn expire(&mut self, now: Instant) -> bool {
        let mut any = false;
        for item in self.items.iter_mut() {
            if item.removing.is_none() && item.expires.is_some_and(|at| at <= now) {
                item.removing = Some(now);
                any = true;
            }
        }
        any
    }

    /// Forget what has finished fading away.
    pub fn prune(&mut self, now: Instant) {
        let instant = self.instant;
        self.items.retain(|item| !item.gone(now, instant));
    }

    /// Whether a frame drawn at `now` differs from the next one.
    pub fn animating(&self, now: Instant) -> bool {
        // A covered annotation is not drawn, but its removal still has to end:
        // left out, it was never pruned and the overlay stayed up for good.
        self.items.iter().any(|item| (!item.covered || item.removing.is_some()) && !item.settled(now, self.instant))
    }

    /// When everything now drawing in will be drawn.
    pub fn settles_at(&self) -> Option<Instant> {
        self.live().map(|item| item.start + item.draw_time()).max()
    }

    /// The rectangle that holds everything drawn; None when nothing is up.
    pub fn bounds(&self) -> Option<Rect> {
        self.items.iter().map(Item::bounds).reduce(|all, next| all.union(&next))
    }

    pub fn render(&self, canvas: &mut Canvas, now: Instant) {
        let stages: Vec<(&Item, Stage)> =
            self.items.iter().filter_map(|item| item.stage(now, self.instant).map(|stage| (item, stage))).collect();
        for (item, stage) in &stages {
            item.draw_marks(canvas, stage);
        }
        for (item, stage) in &stages {
            item.draw_labels(canvas, stage);
        }
    }

    /// The number a badge gets when none is given: one more than the highest up.
    fn next_badge(&self) -> u32 {
        self.live().filter_map(|item| item.badge.as_ref().map(|(number, _)| *number)).max().map_or(1, |top| top + 1)
    }

    /// The next automatic id that no annotation up has, nor any the same call
    /// names (`taken`).
    fn fresh_id(&mut self, taken: &[String]) -> String {
        loop {
            self.next_id += 1;
            let id = format!("a{}", self.next_id);
            if !taken.contains(&id) && !self.live().any(|item| item.id == id) {
                return id;
            }
        }
    }

    /// Apply one annotate call: clear what it names, then add its annotations
    /// with their captions laid out around everything that stays. Nothing
    /// changes when the call would put more than `MAX_ON_SCREEN` up.
    ///
    /// `content` is what else the app shows (its other controls and text):
    /// captions go where they cover none of it when there is such a place.
    pub fn apply(
        &mut self,
        request: &Request,
        resolved: Vec<Resolved>,
        text: &dyn TextEngine,
        content: &[Rect],
        now: Instant,
    ) -> Result<Summary> {
        let staying = self
            .live()
            .filter(|item| !named_by(item, &request.clear))
            .filter(|item| !resolved.iter().any(|new| new.spec.id.as_deref() == Some(item.id.as_str())))
            .count();
        if staying + resolved.len() > MAX_ON_SCREEN {
            return Err(err(format!(
                "that would put {} annotations on screen and {MAX_ON_SCREEN} is the most — clear some first (clear: [\"all\"], or ids or a group); nothing was drawn or cleared",
                staying + resolved.len()
            )));
        }
        let cleared = self.clear(&request.clear, now);
        if self.live().next().is_none() {
            // An empty screen starts its automatic ids over.
            self.next_id = 0;
        }
        self.next_batch += 1;
        let batch = self.next_batch;
        let mut summary = Summary { cleared, expire: request.expire, ..Summary::default() };
        let mut next_badge = self.next_badge();
        let mut added: Vec<Item> = Vec::with_capacity(resolved.len());
        // Each caption's annotation, words, scale, side and display.
        let mut wording: Vec<(usize, String, f64, Side, Rect)> = Vec::new();
        let named: Vec<String> = resolved.iter().filter_map(|one| one.spec.id.clone()).collect();
        for (index, one) in resolved.into_iter().enumerate() {
            let Resolved { spec, mut place, head, scale, area } = one;
            // A rectangle drawn by eye round a control, or a run of them, is
            // fitted to what the app lists there, so its padding is even.
            let mut fitted = false;
            if matches!(spec.anchor, Anchor::Rect(_))
                && let Some(snug) = snapped(&place.rect, content, scale)
            {
                place.rect = snug;
                fitted = true;
            }
            // An annotation given the id of one that is up replaces it.
            if let Some(id) = &spec.id {
                self.items.retain(|item| item.id != *id);
            }
            let id = spec.id.clone().unwrap_or_else(|| self.fresh_id(&named));
            let badge = (spec.kind == Kind::Badge).then(|| {
                let number = spec.number.unwrap_or(next_badge);
                next_badge = next_badge.max(number + 1);
                (number, text.render(&number.to_string(), 200.0 * scale, 15.0 * scale, true))
            });
            let item = Item {
                id: id.clone(),
                group: request.group.clone(),
                kind: spec.kind,
                target: place.rect,
                point: place.point,
                head: head.as_ref().map(|head| (head.rect, head.point)),
                color: spec.color.unwrap_or(Color::WHITE),
                scale,
                badge,
                caption: None,
                outline: None,
                window: place.window,
                display: {
                    // `area` leaves out the taskbar, which the target may be on.
                    let (x, y) = place.rect.center();
                    area.union(&Rect::at(x, y))
                },
                batch,
                start: now + request.stagger * index as u32,
                expires: request.expire.map(|after| now + after),
                removing: None,
                covered: false,
            };
            if let Some(words) = &spec.text {
                wording.push((added.len(), words.clone(), scale, spec.side, area));
            }
            let on = match &head {
                Some(head) => format!("{} → {}", place.name, head.name),
                None => place.name.clone(),
            };
            let too_wide = spec.kind == Kind::Circle && item.circle_radius().is_none();
            summary.drawn.push((
                id,
                format!(
                    "{} {on}{}{}",
                    spec.kind.name(),
                    if fitted { " (fitted to the elements it encloses)" } else { "" },
                    if too_wide { " (drawn as a rounded outline: too wide or too large for a circle)" } else { "" }
                ),
            ));
            added.push(item);
        }
        // No outline lies over another annotation's or over a control it
        // does not mark; those already up are fitted again beside the new ones.
        let staying: Vec<String> = self.live().map(|item| item.id.clone()).collect();
        let fitting = {
            let mut all: Vec<&mut Item> =
                self.items.iter_mut().filter(|item| item.removing.is_none()).chain(added.iter_mut()).collect();
            fit_outlines(&mut all, content)
        };
        let name = |index: usize| match index.checked_sub(staying.len()) {
            Some(new) => summary.drawn[new].0.clone(),
            None => staying[index].clone(),
        };
        let mut notes: Vec<String> = Vec::new();
        let earlier: Vec<String> = fitting.squeezed.iter().filter(|index| **index < staying.len()).map(|index| name(*index)).collect();
        if !earlier.is_empty() {
            notes.push(format!(
                "{} {} now drawn as a rounded outline, to stay clear of what was added.",
                earlier.join(", "),
                if earlier.len() == 1 { "is" } else { "are" }
            ));
        }
        let crossing: Vec<String> = fitting
            .overlapping
            .iter()
            .filter(|(a, b)| *a >= staying.len() || *b >= staying.len())
            .map(|(a, b)| format!("{} and {}", name(*a), name(*b)))
            .collect();
        if !crossing.is_empty() {
            let more = crossing.len().saturating_sub(4);
            notes.push(format!(
                "Left overlapping, because their targets overlap: {}{}.",
                crossing[..crossing.len().min(4)].join("; "),
                if more > 0 { format!("; and {more} more") } else { String::new() }
            ));
        }
        for index in fitting.squeezed.iter().filter_map(|index| index.checked_sub(staying.len())) {
            summary.drawn[index].1.push_str(" (drawn as a rounded outline: no room for a circle beside its neighbours)");
        }
        summary.notes = notes;
        let asks: Vec<CaptionAsk> = wording
            .iter()
            .map(|(index, _, scale, side, area)| {
                let item = &added[*index];
                CaptionAsk { keep_clear: item.mark(), reach: item.reach(), center: item.center(), side: *side, area: *area, scale: *scale }
            })
            .collect();
        // Captions keep clear of the captions that stay, and prefer not to
        // cover what any annotation marks.
        let taken: Vec<Rect> = self.live().filter_map(|item| item.caption.as_ref().map(|caption| caption.rect)).collect();
        let lines: Vec<Rect> = self.live().filter_map(|item| Some(line_rects(&item.leader()?, item.scale))).flatten().collect();
        let marks: Vec<Rect> = self.live().chain(added.iter()).map(Item::mark).collect();
        let around = Surroundings { taken: &taken, lines: &lines, marks: &marks, content };
        let mut wrap = |caption: usize, width: f64| {
            let (_, words, scale, _, _) = &wording[caption];
            text.render(words, width, 15.0 * scale, false)
        };
        let placed = place_captions(&asks, around, &mut wrap);
        for ((index, ..), spot) in wording.iter().zip(placed) {
            if !spot.clean {
                summary.crowded.push(added[*index].id.clone());
            } else if !spot.clear {
                summary.in_the_way.push(added[*index].id.clone());
            }
            added[*index].caption = Some(Caption { rect: spot.rect, mask: spot.mask, side: spot.side, turn: spot.turn });
        }
        summary.draw_in = if self.instant {
            Duration::ZERO
        } else {
            added.iter().map(|item| (item.start + item.draw_time()).saturating_duration_since(now)).max().unwrap_or_default()
        };
        self.items.extend(added);
        summary.on_screen = self.live().count();
        Ok(summary)
    }
}

impl Summary {
    /// The tool's result text.
    pub fn text(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.cleared > 0 {
            parts.push(format!("cleared {} annotation{}", self.cleared, if self.cleared == 1 { "" } else { "s" }));
        }
        if !self.drawn.is_empty() {
            let list: Vec<String> = self.drawn.iter().map(|(id, what)| format!("{id} {what}")).collect();
            let mut drew = format!(
                "drew {} annotation{}: {}",
                self.drawn.len(),
                if self.drawn.len() == 1 { "" } else { "s" },
                list.join(", ")
            );
            if self.draw_in > Duration::from_millis(50) {
                drew.push_str(&format!(" (drawing in over {:.1}s)", self.draw_in.as_secs_f64()));
            }
            parts.push(drew);
        }
        if parts.is_empty() {
            parts.push("nothing matched clear, so nothing was removed".to_string());
        }
        let mut text = format!("{} — {} on screen now; no input was sent.", parts.join("; "), self.on_screen);
        if !self.drawn.is_empty() {
            match self.expire {
                Some(after) => {
                    let seconds = format!("{:.1}", after.as_secs_f64());
                    let seconds = seconds.strip_suffix(".0").unwrap_or(&seconds);
                    text.push_str(&format!(" These remove themselves after {seconds}s."));
                }
                None => text.push_str(
                    " They stay until annotate clears them (clear: [\"all\"], or ids or a group), and go by themselves when their window moves, is resized, minimized or closed, or its content scrolls.",
                ),
            }
        }
        for note in &self.notes {
            text.push(' ');
            text.push_str(note);
        }
        if !self.in_the_way.is_empty() {
            text.push_str(&format!(
                " No clear path was left for the caption of {}: it or its line lies over a control, a shape or another line — pass another side, shorten the text, or annotate fewer things at once.",
                self.in_the_way.join(", ")
            ));
        }
        if !self.crowded.is_empty() {
            text.push_str(&format!(
                " No free place was left for the caption of {}: it overlaps other annotations — clear some, shorten the text, or pass side.",
                self.crowded.join(", ")
            ));
        }
        text
    }
}

// ------------------------------------------------------------ outline fitting

/// How an outline (a highlight, or a circle) is drawn once it has been fitted
/// among its neighbours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outline {
    /// A true circle of this radius round the middle of the target.
    Circle(f64),
    /// A rounded rectangle this far off the target's left, top, right and
    /// bottom edges (a little inside an edge when a neighbour is very close).
    Rounded([f64; 4]),
}

/// The clear space left between two outlines, in 96-dpi pixels...
const OUTLINE_GAP: f64 = 4.0;
/// ...and between an outline and a control it does not mark.
const CONTROL_GAP: f64 = 2.0;
/// How far an outline's ink reaches past its line: half the stroke and its dark edge.
const INK: f64 = 2.75;
/// How far inside its target's edge an outline may go to leave that gap.
const INSET: f64 = 2.0;

/// What fitting changed, by index into the annotations it was given.
#[derive(Debug, Default, PartialEq)]
pub struct Fitting {
    /// Circles drawn as a rounded outline because a circle had no room.
    pub squeezed: Vec<usize>,
    /// Pairs left overlapping because their targets overlap.
    pub overlapping: Vec<(usize, usize)>,
}

/// Which edge of `rect` faces `other` (0 left, 1 top, 2 right, 3 bottom) and
/// how far apart the two are along that edge's axis; None when they overlap.
fn facing(rect: &Rect, other: &Rect) -> Option<(usize, f64)> {
    let gaps = [rect.left - other.right, rect.top - other.bottom, other.left - rect.right, other.top - rect.bottom];
    gaps.iter().copied().enumerate().filter(|(_, gap)| *gap >= 0.0).max_by(|a, b| a.1.total_cmp(&b.1))
}

/// How far a point is from a rectangle; 0 inside it.
fn reach_to(point: (f64, f64), rect: &Rect) -> f64 {
    let across = (rect.left - point.0).max(point.0 - rect.right).max(0.0);
    let down = (rect.top - point.1).max(point.1 - rect.bottom).max(0.0);
    across.hypot(down)
}

/// Give every outline on screen the shape and padding that keep it off the
/// other outlines and off the app's controls it does not mark (`content`).
///
/// A circle shrinks towards its target first (down to the circle through the
/// target's corners); one that still has no room is drawn as the rounded
/// outline instead. A rounded outline loses padding on the edge that faces a
/// neighbour, and as much on the edge across from it so that its target stays
/// in its middle, two of them sharing what is between their targets, so that
/// `OUTLINE_GAP` stays clear between outlines and `CONTROL_GAP` between an
/// outline and a control. Annotations whose targets themselves overlap (one
/// inside or across another) are left as they are and reported. One that was
/// already on screen only ever gets tighter: it does not swell back when a
/// later read lists fewer controls.
pub fn fit_outlines(items: &mut [&mut Item], content: &[Rect]) -> Fitting {
    let outlined: Vec<usize> = (0..items.len()).filter(|index| items[*index].outlined()).collect();
    let was: Vec<Option<Outline>> = items.iter().map(|item| item.outline).collect();
    let mut fit: Vec<Option<Outline>> = items.iter().map(|item| item.natural_outline()).collect();
    let mut fitting = Fitting::default();
    for &i in &outlined {
        match (was[i], fit[i]) {
            (Some(Outline::Rounded(_)), Some(Outline::Circle(_))) => fit[i] = Some(Outline::Rounded(items[i].even_padding())),
            (Some(Outline::Circle(before)), Some(Outline::Circle(now))) => fit[i] = Some(Outline::Circle(before.min(now))),
            _ => {}
        }
    }
    let apart = |a: &Item, b: &Item| {
        a.target.overlap(&b.target) == 0.0 && !a.target.holds(&b.target) && !b.target.holds(&a.target)
    };
    // A control beside the target: not the target itself, nothing inside it, nothing it is inside.
    let beside = |item: &Item, control: &Rect| item.target.overlap(control) == 0.0 && !control.holds(&item.target);
    for (place, &i) in outlined.iter().enumerate() {
        for &j in &outlined[place + 1..] {
            if !apart(&items[i], &items[j]) {
                fitting.overlapping.push((i, j));
            }
        }
    }
    // A circle as large as its neighbours allow, taking each other outline
    // at its smallest (its bare target).
    for &i in &outlined {
        let Some(Outline::Circle(natural)) = fit[i] else { continue };
        let item = &*items[i];
        let (s, center) = (item.scale, item.target.center());
        let mut most = natural;
        for control in content.iter().filter(|control| beside(item, control)) {
            most = most.min(reach_to(center, control) - (CONTROL_GAP + INK) * s);
        }
        for &j in &outlined {
            if j != i && apart(item, &items[j]) {
                most = most.min(reach_to(center, &items[j].target) - (OUTLINE_GAP + 2.0 * INK) * s);
            }
        }
        fit[i] = Some(if most >= item.least_radius() {
            Outline::Circle(most)
        } else {
            fitting.squeezed.push(i);
            Outline::Rounded(item.even_padding())
        });
    }
    // Two circles share what is between them; without room for both, the
    // larger, which spills further, becomes an outline.
    for (place, &i) in outlined.iter().enumerate() {
        for &j in &outlined[place + 1..] {
            let (Some(Outline::Circle(a)), Some(Outline::Circle(b))) = (fit[i], fit[j]) else { continue };
            if !apart(&items[i], &items[j]) {
                continue;
            }
            let s = items[i].scale.max(items[j].scale);
            let between = distance(items[i].target.center(), items[j].target.center());
            let over = a + b + (OUTLINE_GAP + 2.0 * INK) * s - between;
            if over <= 0.0 {
                continue;
            }
            let (give_a, give_b) = (a - items[i].least_radius(), b - items[j].least_radius());
            if over <= give_a + give_b {
                let share = over / (give_a + give_b);
                fit[i] = Some(Outline::Circle(a - give_a * share));
                fit[j] = Some(Outline::Circle(b - give_b * share));
            } else {
                let larger = if a >= b { i } else { j };
                fit[larger] = Some(Outline::Rounded(items[larger].even_padding()));
                fitting.squeezed.push(larger);
            }
        }
    }
    // A rounded outline gives up padding on the edge that faces a neighbour.
    for &i in &outlined {
        let Some(Outline::Rounded(mut pad)) = fit[i] else { continue };
        let item = &*items[i];
        let (s, target) = (item.scale, item.target);
        for control in content.iter().filter(|control| beside(item, control)) {
            if let Some((side, gap)) = facing(&target, control) {
                pad[side] = pad[side].min((gap - (CONTROL_GAP + INK) * s).max(0.0));
            }
        }
        for &j in &outlined {
            if j == i || !apart(item, &items[j]) {
                continue;
            }
            let clear = (OUTLINE_GAP + 2.0 * INK) * s;
            let (side, room) = match fit[j] {
                Some(Outline::Circle(radius)) => {
                    let center = items[j].target.center();
                    let round = Rect::at(center.0, center.1).inflate(radius);
                    let side = facing(&target, &round).map(|(side, _)| side).unwrap_or_else(|| {
                        let (cx, cy) = target.center();
                        let (dx, dy) = (center.0 - cx, center.1 - cy);
                        if dx.abs() >= dy.abs() { if dx < 0.0 { 0 } else { 2 } } else if dy < 0.0 { 1 } else { 3 }
                    });
                    (side, reach_to(center, &target) - radius - clear)
                }
                _ => match facing(&target, &items[j].target) {
                    Some((side, gap)) => (side, (gap - clear) / 2.0),
                    None => continue,
                },
            };
            pad[side] = pad[side].min(room.max(-INSET * s));
        }
        if let Some(Outline::Rounded(before)) = was[i] {
            for side in 0..4 {
                pad[side] = pad[side].min(before[side]);
            }
        }
        // The edge across from a neighbour gives up as much, or the target
        // sits off the middle of its outline: seen at once on a small icon.
        // Not past its own edge, which nothing stands against.
        for (one, other) in [(0, 2), (1, 3)] {
            let (a, b) = (pad[one], pad[other]);
            pad[one] = a.min(b.max(0.0));
            pad[other] = b.min(a.max(0.0));
        }
        fit[i] = Some(Outline::Rounded(pad));
    }
    for &i in &outlined {
        items[i].outline = fit[i];
    }
    fitting.squeezed.sort_unstable();
    fitting.squeezed.dedup();
    fitting
}

/// A rectangle given by coordinates that nearly matches what the app lists
/// there (one control, or a run of them: every side within 8 px of their
/// union) is drawn round a control by eye, and is rarely even. The union it
/// should have been; None when it matches nothing that closely.
fn snapped(rect: &Rect, content: &[Rect], scale: f64) -> Option<Rect> {
    let near = 8.0 * scale;
    let within = rect.inflate(near);
    let union = content
        .iter()
        .filter(|control| control.width() > 0.0 && control.height() > 0.0 && within.holds(control))
        .copied()
        .reduce(|all, control| all.union(&control))?;
    let close = (union.left - rect.left).abs() <= near
        && (union.top - rect.top).abs() <= near
        && (union.right - rect.right).abs() <= near
        && (union.bottom - rect.bottom).abs() <= near;
    (close && union != *rect).then_some(union)
}

// ------------------------------------------------------------------ canvas

/// A closed path around a rounded rectangle, clockwise from its top-left.
fn round_rect_path(rect: Rect, radius: f64) -> Vec<(f64, f64)> {
    let radius = radius.max(0.0);
    let corners = [
        (rect.right - radius, rect.top + radius, -90.0_f64),
        (rect.right - radius, rect.bottom - radius, 0.0),
        (rect.left + radius, rect.bottom - radius, 90.0),
        (rect.left + radius, rect.top + radius, 180.0),
    ];
    let mut path = vec![(rect.left + radius, rect.top)];
    for (cx, cy, from) in corners {
        for step in 0..=6 {
            let angle = (from + 15.0 * f64::from(step)).to_radians();
            path.push((cx + radius * angle.cos(), cy + radius * angle.sin()));
        }
    }
    path.push((rect.left + radius, rect.top));
    path
}

/// A closed path around a circle, clockwise from its upper left, the way a
/// hand circles something.
fn circle_path(cx: f64, cy: f64, radius: f64) -> Vec<(f64, f64)> {
    let steps = ((radius * std::f64::consts::TAU / 5.0) as usize).clamp(28, 180);
    (0..=steps)
        .map(|step| {
            let angle = -0.75 * std::f64::consts::PI + std::f64::consts::TAU * step as f64 / steps as f64;
            (cx + radius * angle.cos(), cy + radius * angle.sin())
        })
        .collect()
}

/// The first `fraction` of a path's length, as short segments.
fn leading_segments(path: &[(f64, f64)], fraction: f64) -> Vec<((f64, f64), (f64, f64))> {
    const LONGEST: f64 = 48.0;
    let total: f64 = path.windows(2).map(|pair| distance(pair[0], pair[1])).sum();
    let mut left = total * fraction.clamp(0.0, 1.0);
    let mut out = Vec::new();
    for pair in path.windows(2) {
        if left <= 0.0 {
            break;
        }
        let (from, to) = (pair[0], pair[1]);
        let length = distance(from, to);
        if length <= 0.0 {
            continue;
        }
        let part = (left / length).min(1.0);
        let end = (from.0 + (to.0 - from.0) * part, from.1 + (to.1 - from.1) * part);
        // Short pieces keep each one's pixel box small, however long the line.
        let pieces = ((length * part / LONGEST).ceil() as usize).max(1);
        for piece in 0..pieces {
            let (a, b) = (piece as f64 / pieces as f64, (piece + 1) as f64 / pieces as f64);
            out.push((
                (from.0 + (end.0 - from.0) * a, from.1 + (end.1 - from.1) * a),
                (from.0 + (end.0 - from.0) * b, from.1 + (end.1 - from.1) * b),
            ));
        }
        left -= length;
    }
    out
}

fn distance_to_segment(point: (f64, f64), from: (f64, f64), to: (f64, f64)) -> f64 {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let length_squared = dx * dx + dy * dy;
    let t = if length_squared <= 0.0 {
        0.0
    } else {
        (((point.0 - from.0) * dx + (point.1 - from.1) * dy) / length_squared).clamp(0.0, 1.0)
    };
    distance(point, (from.0 + dx * t, from.1 + dy * t))
}

/// The overlay's pixels: premultiplied BGRA, top row first, with the screen
/// position of its top-left pixel. Shapes are given in screen coordinates.
pub struct Canvas<'a> {
    pixels: &'a mut [u8],
    width: i32,
    height: i32,
    left: f64,
    top: f64,
}

impl<'a> Canvas<'a> {
    pub fn new(pixels: &'a mut [u8], width: usize, height: usize, origin: (f64, f64)) -> Self {
        assert!(pixels.len() >= width * height * 4, "canvas buffer too small");
        Self { pixels, width: width as i32, height: height as i32, left: origin.0, top: origin.1 }
    }

    pub fn clear(&mut self) {
        self.pixels.fill(0);
    }

    #[inline]
    fn blend(&mut self, x: i32, y: i32, color: Color, alpha: f64) {
        if alpha <= 0.0 || x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let alpha = alpha.min(1.0);
        let keep = 1.0 - alpha;
        let at = ((y * self.width + x) * 4) as usize;
        let pixel = &mut self.pixels[at..at + 4];
        pixel[0] = (f64::from(color.b) * alpha + f64::from(pixel[0]) * keep).round() as u8;
        pixel[1] = (f64::from(color.g) * alpha + f64::from(pixel[1]) * keep).round() as u8;
        pixel[2] = (f64::from(color.r) * alpha + f64::from(pixel[2]) * keep).round() as u8;
        pixel[3] = (255.0 * alpha + f64::from(pixel[3]) * keep).round() as u8;
    }

    /// The canvas pixels a screen rectangle touches: (x0, y0, x1, y1), end exclusive.
    fn pixel_box(&self, rect: Rect) -> Option<(i32, i32, i32, i32)> {
        let x0 = ((rect.left - self.left).floor() as i32).max(0);
        let y0 = ((rect.top - self.top).floor() as i32).max(0);
        let x1 = ((rect.right - self.left).ceil() as i32).min(self.width);
        let y1 = ((rect.bottom - self.top).ceil() as i32).min(self.height);
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
    }

    /// A filled rounded rectangle; a radius of half its height makes a pill
    /// or a disc.
    pub fn fill_round_rect(&mut self, rect: Rect, radius: f64, color: Color, opacity: f64) {
        if opacity <= 0.0 {
            return;
        }
        let Some((x0, y0, x1, y1)) = self.pixel_box(rect.inflate(1.0)) else { return };
        let radius = radius.min(rect.width() / 2.0).min(rect.height() / 2.0).max(0.0);
        let (cx, cy) = rect.center();
        let (half_x, half_y) = (rect.width() / 2.0 - radius, rect.height() / 2.0 - radius);
        for y in y0..y1 {
            let py = f64::from(y) + 0.5 + self.top;
            for x in x0..x1 {
                let px = f64::from(x) + 0.5 + self.left;
                let (qx, qy) = ((px - cx).abs() - half_x, (py - cy).abs() - half_y);
                let outside = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius;
                self.blend(x, y, color, (0.5 - outside).clamp(0.0, 1.0) * opacity);
            }
        }
    }

    /// The first `fraction` of a path, as a round-ended line `width` wide.
    pub fn stroke_path(&mut self, path: &[(f64, f64)], width: f64, color: Color, opacity: f64, fraction: f64) {
        if opacity <= 0.0 || fraction <= 0.0 || path.len() < 2 {
            return;
        }
        let segments = leading_segments(path, fraction);
        let half = width / 2.0;
        let reach = half + 1.0;
        let Some(all) = segments
            .iter()
            .map(|(from, to)| Rect::new(from.0, from.1, to.0, to.1))
            .reduce(|all, next| all.union(&next))
        else {
            return;
        };
        let Some((x0, y0, x1, y1)) = self.pixel_box(all.inflate(reach)) else { return };
        // Coverage is the most any piece gives a pixel, so joints are not
        // blended twice; it is then laid down once.
        let mask_width = (x1 - x0) as usize;
        let mut mask = vec![0u8; mask_width * (y1 - y0) as usize];
        let boxes: Vec<Option<(i32, i32, i32, i32)>> = segments
            .iter()
            .map(|(from, to)| self.pixel_box(Rect::new(from.0, from.1, to.0, to.1).inflate(reach)))
            .collect();
        for ((from, to), bounds) in segments.iter().zip(&boxes) {
            let Some((sx0, sy0, sx1, sy1)) = *bounds else { continue };
            for y in sy0..sy1 {
                let py = f64::from(y) + 0.5 + self.top;
                for x in sx0..sx1 {
                    let px = f64::from(x) + 0.5 + self.left;
                    let cover = (half + 0.5 - distance_to_segment((px, py), *from, *to)).clamp(0.0, 1.0);
                    let slot = &mut mask[(y - y0) as usize * mask_width + (x - x0) as usize];
                    *slot = (*slot).max((cover * 255.0).round() as u8);
                }
            }
        }
        for (sx0, sy0, sx1, sy1) in boxes.into_iter().flatten() {
            for y in sy0..sy1 {
                for x in sx0..sx1 {
                    let slot = &mut mask[(y - y0) as usize * mask_width + (x - x0) as usize];
                    if *slot > 0 {
                        self.blend(x, y, color, f64::from(*slot) / 255.0 * opacity);
                        // Taken: boxes overlap at joints.
                        *slot = 0;
                    }
                }
            }
        }
    }

    /// A filled convex polygon (an arrowhead).
    pub fn fill_convex(&mut self, corners: &[(f64, f64)], color: Color, opacity: f64) {
        if opacity <= 0.0 || corners.len() < 3 {
            return;
        }
        let Some(bounds) = corners.iter().map(|corner| Rect::at(corner.0, corner.1)).reduce(|all, next| all.union(&next))
        else {
            return;
        };
        let Some((x0, y0, x1, y1)) = self.pixel_box(bounds.inflate(1.0)) else { return };
        // Which way round the corners go decides which side of an edge is inside.
        let turn: f64 = (0..corners.len())
            .map(|index| {
                let (a, b) = (corners[index], corners[(index + 1) % corners.len()]);
                a.0 * b.1 - b.0 * a.1
            })
            .sum();
        let sign = if turn >= 0.0 { 1.0 } else { -1.0 };
        for y in y0..y1 {
            let py = f64::from(y) + 0.5 + self.top;
            for x in x0..x1 {
                let px = f64::from(x) + 0.5 + self.left;
                let mut inside = f64::INFINITY;
                for index in 0..corners.len() {
                    let (a, b) = (corners[index], corners[(index + 1) % corners.len()]);
                    let length = distance(a, b).max(1e-9);
                    let depth = sign * ((b.0 - a.0) * (py - a.1) - (b.1 - a.1) * (px - a.0)) / length;
                    inside = inside.min(depth);
                }
                self.blend(x, y, color, (inside + 0.5).clamp(0.0, 1.0) * opacity);
            }
        }
    }

    /// Text, with its top-left pixel at the screen point nearest (x, y).
    pub fn blit_mask(&mut self, mask: &TextMask, x: f64, y: f64, color: Color, opacity: f64) {
        if opacity <= 0.0 {
            return;
        }
        let (x0, y0) = ((x - self.left).round() as i32, (y - self.top).round() as i32);
        for row in 0..mask.height {
            for column in 0..mask.width {
                let cover = mask.alpha[row * mask.width + column];
                if cover > 0 {
                    self.blend(x0 + column as i32, y0 + row as i32, color, f64::from(cover) / 255.0 * opacity);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Text 8 px a character and 18 px a line, wrapped at whole characters.
    struct Monospace;

    impl TextEngine for Monospace {
        fn render(&self, text: &str, max_width: f64, _size: f64, _bold: bool) -> TextMask {
            let per_line = ((max_width / 8.0) as usize).max(1);
            let count = text.chars().count().max(1);
            let (width, height) = (count.min(per_line) * 8, count.div_ceil(per_line) * 18);
            TextMask { width, height, alpha: vec![255; width * height] }
        }
    }

    const DISPLAY: Rect = Rect { left: 0.0, top: 0.0, right: 1920.0, bottom: 1040.0 };

    fn resolved(spec: Spec, rect: Rect) -> Resolved {
        let point = rect.width() == 0.0;
        let head = match spec.head {
            Some(Anchor::Point(x, y)) => {
                Some(Place { rect: Rect::at(x, y), point: true, window: Some(7), name: format!("({x:.0}, {y:.0})") })
            }
            _ => None,
        };
        Resolved {
            spec,
            place: Place { rect, point, window: Some(7), name: "e1".into() },
            head,
            scale: 1.0,
            area: DISPLAY,
        }
    }

    fn request(value: Value) -> Request {
        Request::parse(&value).expect("parses")
    }

    fn refusal(value: Value) -> String {
        Request::parse(&value).expect_err("refused").to_string()
    }

    #[test]
    fn annotations_are_parsed_with_their_targets() {
        let parsed = request(json!({
            "annotations": [
                { "kind": "highlight", "element_id": "e12", "text": " Theme ", "color": "#ff9f0a", "side": "left", "id": "theme" },
                { "kind": "circle", "x": 40, "y": 60.5 },
                { "kind": "arrow", "x0": 10, "y0": 20, "x1": 110, "y1": 60, "to_element_id": "E7" },
                { "kind": "badge", "element_id": 3, "number": 4 },
                { "kind": "caption", "x": 5, "y": 6, "text": "Here" }
            ],
            "group": "page1",
            "seconds": 30,
            "stagger_ms": 0
        }));
        assert_eq!(parsed.specs.len(), 5);
        let first = &parsed.specs[0];
        assert_eq!((first.kind, first.anchor, first.side), (Kind::Highlight, Anchor::Element(12), Side::Left));
        assert_eq!(first.text.as_deref(), Some("Theme"));
        assert_eq!(first.color, Some(Color { r: 255, g: 159, b: 10 }));
        assert_eq!(first.id.as_deref(), Some("theme"));
        assert_eq!(parsed.specs[1].anchor, Anchor::Point(40.0, 60.5));
        assert_eq!(parsed.specs[2].anchor, Anchor::Rect(Rect::new(10.0, 20.0, 110.0, 60.0)));
        assert_eq!(parsed.specs[2].head, Some(Anchor::Element(7)));
        assert_eq!((parsed.specs[3].anchor, parsed.specs[3].number), (Anchor::Element(3), Some(4)));
        assert_eq!(parsed.group.as_deref(), Some("page1"));
        assert_eq!(parsed.expire, Some(Duration::from_secs(30)));
        assert_eq!(parsed.stagger, Duration::ZERO);
        assert_eq!(parsed.clear, Clear::Nothing);
        // Defaults: a 300 ms stagger, no expiry, automatic side and colour.
        let plain = request(json!({ "annotations": [{ "kind": "circle", "element_id": "e1" }] }));
        assert_eq!((plain.stagger, plain.expire), (Duration::from_millis(300), None));
        assert_eq!((plain.specs[0].side, plain.specs[0].color), (Side::Auto, None));
    }

    #[test]
    fn annotations_without_a_usable_target_or_kind_are_refused() {
        let one = |annotation: Value| refusal(json!({ "annotations": [annotation] }));
        assert!(one(json!({ "element_id": "e1" })).contains("kind must be caption, highlight, circle, arrow or badge"));
        assert!(one(json!({ "kind": "sparkle", "element_id": "e1" })).contains("not 'sparkle'"));
        assert!(one(json!({ "kind": "circle" })).contains("needs a target"));
        assert!(one(json!({ "kind": "circle", "x": 4 })).contains("give both x and y"));
        assert!(one(json!({ "kind": "circle", "x0": 1, "y0": 2, "x1": 3 })).contains("a rectangle needs all of x0, y0, x1, y1"));
        assert!(one(json!({ "kind": "circle", "x0": 1, "y0": 2, "x1": 1, "y1": 9 })).contains("is empty"));
        assert!(one(json!({ "kind": "circle", "element_id": "e1", "x": 1, "y": 2 })).contains("give one target only"));
        assert!(one(json!({ "kind": "circle", "element_id": "twelve" })).contains("is not an element id"));
        assert!(one(json!({ "kind": "circle", "x": "left", "y": 2 })).contains("x must be a number"));
        assert!(one(json!({ "kind": "arrow", "element_id": "e1" })).contains("needs where it points"));
        assert!(one(json!({ "kind": "circle", "element_id": "e1", "to_x": 1, "to_y": 2 })).contains("belong to an arrow"));
        assert!(one(json!({ "kind": "caption", "element_id": "e1", "text": "  " })).contains("needs text"));
        assert!(one(json!({ "kind": "circle", "element_id": "e1", "side": "diagonal" })).contains("side must be"));
        assert!(one(json!({ "kind": "circle", "element_id": "e1", "color": "mauve-ish" })).contains("is not a colour"));
        assert!(one(json!({ "kind": "badge", "element_id": "e1", "number": 1000 })).contains("from 0 to 999"));
        assert!(one(json!({ "kind": "circle", "element_id": "e1", "id": "all" })).contains("cannot be an id"));
        assert!(one(json!("circle")).contains("must be an object"));
    }

    #[test]
    fn a_call_is_refused_when_it_asks_for_nothing_or_too_much() {
        assert!(refusal(json!({})).contains("nothing to draw"));
        assert!(refusal(json!({ "annotations": [] })).contains("nothing to draw"));
        assert!(refusal(json!({ "annotations": "circle e1" })).contains("must be a list"));
        let many: Vec<Value> = (0..21).map(|n| json!({ "kind": "circle", "x": n, "y": 1 })).collect();
        assert!(refusal(json!({ "annotations": many })).contains("more than the 20 one call may add"));
        let twins = json!({ "annotations": [
            { "kind": "circle", "x": 1, "y": 1, "id": "a" }, { "kind": "circle", "x": 2, "y": 2, "id": "a" }
        ] });
        assert!(refusal(twins).contains("have the id 'a'"));
        let circle = json!([{ "kind": "circle", "x": 1, "y": 1 }]);
        assert!(refusal(json!({ "annotations": circle, "seconds": 0 })).contains("seconds must be a positive number"));
        assert!(refusal(json!({ "annotations": circle, "stagger_ms": 5000 })).contains("from 0 to 2000"));
        assert!(refusal(json!({ "annotations": circle, "group": "all" })).contains("group must be a name"));
        assert!(refusal(json!({ "clear": 3 })).contains("clear must list"));
    }

    #[test]
    fn clear_takes_everything_or_names() {
        assert_eq!(request(json!({ "clear": true })).clear, Clear::All);
        assert_eq!(request(json!({ "clear": "all" })).clear, Clear::All);
        assert_eq!(request(json!({ "clear": ["a1", "ALL"] })).clear, Clear::All);
        assert_eq!(request(json!({ "clear": ["a1", " page1 "] })).clear, Clear::Named(vec!["a1".into(), "page1".into()]));
        assert_eq!(request(json!({ "clear": "a2" })).clear, Clear::Named(vec!["a2".into()]));
    }

    #[test]
    fn long_captions_are_cut_at_the_limit() {
        let long = "x".repeat(TEXT_MAX + 40);
        let parsed = request(json!({ "annotations": [{ "kind": "caption", "x": 1, "y": 1, "text": long }] }));
        let text = parsed.specs[0].text.as_deref().unwrap();
        assert_eq!(text.chars().count(), TEXT_MAX);
        assert!(text.ends_with('…'));
        // Well past point_at's 80.
        let fits = "y".repeat(TEXT_MAX);
        let parsed = request(json!({ "annotations": [{ "kind": "caption", "x": 1, "y": 1, "text": fits }] }));
        assert_eq!(parsed.specs[0].text.as_deref().unwrap().chars().count(), TEXT_MAX);
    }

    #[test]
    fn colours_are_names_or_hex() {
        assert_eq!(Color::parse("Blue").unwrap(), Color { r: 10, g: 132, b: 255 });
        assert_eq!(Color::parse("#fff").unwrap(), Color::WHITE);
        assert_eq!(Color::parse("1e90ff").unwrap(), Color { r: 30, g: 144, b: 255 });
        assert!(Color::parse("#12345").is_err());
        assert_eq!(Color::WHITE.ink(), Color::BLACK);
        assert_eq!(Color::parse("purple").unwrap().ink(), Color::WHITE);
    }

    /// Captions of fixed sizes, whatever width they are wrapped at.
    fn place_sized(asks: &[CaptionAsk], sizes: &[(f64, f64)], around: Surroundings) -> Vec<Placed> {
        let mut wrap = |index: usize, _: f64| {
            let (width, height) = (sizes[index].0 as usize - 20, sizes[index].1 as usize - 12);
            TextMask { width, height, alpha: vec![255; width * height] }
        };
        place_captions(asks, around, &mut wrap)
    }

    /// Captions with real text, wrapped by the test's text engine.
    fn place_texts(asks: &[CaptionAsk], texts: &[&str], around: Surroundings) -> Vec<Placed> {
        let mut wrap = |index: usize, width: f64| Monospace.render(texts[index], width, 15.0, false);
        place_captions(asks, around, &mut wrap)
    }

    fn line_of(ask: &CaptionAsk, spot: &Placed) -> Vec<(f64, f64)> {
        connector(spot.side, spot.turn, &spot.rect, &ask.reach, ask.center, ask.scale).unwrap_or_default()
    }

    /// The rules every layout keeps: on the display, off its own target, no
    /// two captions over each other, and no slanted line.
    fn assert_laid_out(asks: &[CaptionAsk], placed: &[Placed], taken: &[Rect]) {
        for (index, (ask, spot)) in asks.iter().zip(placed).enumerate() {
            assert!(spot.clean, "caption {index} found no free place");
            assert!(ask.area.holds(&spot.rect), "caption {index} leaves its display: {:?}", spot.rect);
            assert_eq!(spot.rect.overlap(&ask.keep_clear), 0.0, "caption {index} covers what it describes");
            for (other_index, other) in placed.iter().enumerate().skip(index + 1) {
                assert_eq!(spot.rect.overlap(&other.rect), 0.0, "captions {index} and {other_index} overlap");
            }
            for other in taken {
                assert_eq!(spot.rect.overlap(other), 0.0, "caption {index} covers one that was there");
            }
            for pair in line_of(ask, spot).windows(2) {
                assert!(pair[0].0 == pair[1].0 || pair[0].1 == pair[1].1, "caption {index}'s line slants: {pair:?}");
            }
        }
    }

    /// Whether the caption is level with its target (or centred on it, above
    /// or below) and joined to it by one straight line.
    fn is_level(ask: &CaptionAsk, spot: &Placed) -> bool {
        let (cx, cy) = spot.rect.center();
        let centred = match spot.side {
            Side::Above | Side::Below => (cx - ask.center.0).abs() <= 0.5,
            _ => (cy - ask.center.1).abs() <= 0.5,
        };
        centred && line_of(ask, spot).len() <= 2
    }

    fn ask(target: Rect, side: Side) -> CaptionAsk {
        CaptionAsk { keep_clear: target, reach: target, center: target.center(), side, area: DISPLAY, scale: 1.0 }
    }

    /// A settings page's toggles: one a row, `apart` pixels from the next.
    fn toggles(count: u32, apart: f64) -> Vec<Rect> {
        (0..count).map(|row| Rect::sized(1000.0, 200.0 + apart * f64::from(row), 44.0, 24.0)).collect()
    }

    // The case that showed it: two toggles 60 px apart, a 2-line caption and a
    // 3-line one. The second was pushed down and its line ran diagonally.
    #[test]
    fn captions_in_consecutive_rows_stay_level_with_their_toggles() {
        let targets = toggles(2, 60.0);
        let texts = [
            "Mostra i numeri di riga accanto al testo dell'editor.",
            "Manda a capo le righe lunghe nell'editor. Alt+Z lo cambia per un solo file.",
        ];
        let asks: Vec<CaptionAsk> = targets.iter().map(|target| ask(*target, Side::Auto)).collect();
        // At the usual width they are 2 and 3 lines, too tall to sit level 60 px apart.
        let usual: Vec<TextMask> = texts.iter().map(|text| Monospace.render(text, 280.0, 15.0, false)).collect();
        assert_eq!((usual[0].height, usual[1].height), (36, 54));
        assert!((usual[0].height + usual[1].height) as f64 / 2.0 + 12.0 + 5.0 > 60.0);
        let placed = place_texts(&asks, &texts, Surroundings { marks: &targets, ..Surroundings::default() });
        assert_laid_out(&asks, &placed, &[]);
        for (index, (ask, spot)) in asks.iter().zip(&placed).enumerate() {
            assert_eq!(spot.side, Side::Right, "caption {index}");
            assert!(is_level(ask, spot), "caption {index} is not level with its toggle: {:?}", spot.rect);
            // One horizontal segment, from the caption's edge to the toggle's.
            let line = line_of(ask, spot);
            assert_eq!(line.len(), 2);
            assert_eq!(line[0].1, line[1].1, "caption {index}'s line is not horizontal");
            assert_eq!((line[0].0, line[1].0), (spot.rect.left, ask.reach.right));
        }
        // The second was wrapped wider, to two lines, and the first with it:
        // the column has one width and both left edges line up.
        assert_eq!(placed[1].mask.height, 36);
        assert_eq!(placed[0].rect.left, placed[1].rect.left);
        assert_eq!(placed[0].rect.width(), placed[1].rect.width());
        assert!(placed[1].rect.width() > 300.0);
    }

    #[test]
    fn a_column_of_toggles_gets_level_captions_of_one_width() {
        let targets = toggles(7, 60.0);
        let texts = [
            "Tema scuro.",
            "Mostra i numeri di riga accanto al testo dell'editor.",
            "Manda a capo le righe lunghe nell'editor. Alt+Z lo cambia per un solo file.",
            "Salva da solo.",
            "Evidenzia la riga su cui si trova il cursore, in tutta la larghezza dell'editor.",
            "Chiede conferma prima di chiudere una scheda con modifiche non salvate, anche quando chiudi la finestra.",
            "Ripristina le schede aperte all'avvio.",
        ];
        let asks: Vec<CaptionAsk> = targets.iter().map(|target| ask(*target, Side::Auto)).collect();
        let placed = place_texts(&asks, &texts, Surroundings { marks: &targets, ..Surroundings::default() });
        assert_laid_out(&asks, &placed, &[]);
        for (index, (ask, spot)) in asks.iter().zip(&placed).enumerate() {
            assert!(is_level(ask, spot), "caption {index} is not level with its toggle: {:?} {:?}", spot.side, spot.rect);
            assert_eq!(spot.side, Side::Right, "caption {index}");
        }
        // One column: the same left edge, and the same width for those that
        // wrap. A short one stays as short as its text.
        let wide: Vec<&Placed> = placed.iter().filter(|spot| spot.mask.height > 18).collect();
        assert!(wide.len() >= 3);
        assert!(placed.iter().all(|spot| spot.rect.left == placed[0].rect.left));
        assert!(wide.iter().all(|spot| spot.rect.width() == wide[0].rect.width()), "{:?}", wide.iter().map(|spot| spot.rect.width()).collect::<Vec<_>>());
        assert!(placed[0].rect.width() < 150.0, "{:?}", placed[0].rect);
    }

    #[test]
    fn a_caption_that_cannot_be_wider_goes_to_the_other_side() {
        // No room to widen on the right (the display ends 330 px away), and
        // room on the left: the second caption goes there, still level.
        let area = Rect::new(0.0, 0.0, 1374.0, 1040.0);
        let targets = toggles(2, 60.0);
        let texts = [
            "Mostra i numeri di riga accanto al testo dell'editor.",
            "Manda a capo le righe lunghe nell'editor. Alt+Z lo cambia per un solo file.",
        ];
        let asks: Vec<CaptionAsk> = targets.iter().map(|target| CaptionAsk { area, ..ask(*target, Side::Auto) }).collect();
        let placed = place_texts(&asks, &texts, Surroundings { marks: &targets, ..Surroundings::default() });
        assert_laid_out(&asks, &placed, &[]);
        assert_eq!((placed[0].side, placed[1].side), (Side::Right, Side::Left));
        assert!(is_level(&asks[0], &placed[0]) && is_level(&asks[1], &placed[1]));
    }

    #[test]
    fn a_caption_with_no_level_place_is_joined_by_an_elbow() {
        // Three long captions for rows 60 px apart, on a display with no room
        // to widen them and none on the left: level, they would overlap.
        let area = Rect::new(980.0, 0.0, 1390.0, 1040.0);
        let targets = toggles(3, 60.0);
        let long = "x".repeat(150);
        let texts = [long.as_str(), long.as_str(), long.as_str()];
        let asks: Vec<CaptionAsk> = targets.iter().map(|target| CaptionAsk { area, ..ask(*target, Side::Auto) }).collect();
        let placed = place_texts(&asks, &texts, Surroundings { marks: &targets, ..Surroundings::default() });
        assert_laid_out(&asks, &placed, &[]);
        // None covers a toggle, its own or another's.
        for spot in &placed {
            assert!(targets.iter().all(|target| spot.rect.overlap(target) == 0.0), "{:?}", spot.rect);
        }
        let elbows: Vec<Vec<(f64, f64)>> =
            asks.iter().zip(&placed).map(|(ask, spot)| line_of(ask, spot)).filter(|line| line.len() == 4).collect();
        assert!(!elbows.is_empty(), "every caption found a level place: {placed:?}");
        for line in &elbows {
            // Out of the caption sideways, up or down, then sideways into the target.
            assert_eq!(line[0].1, line[1].1);
            assert_eq!(line[1].0, line[2].0);
            assert_eq!(line[2].1, line[3].1);
            assert!(line[1].1 != line[2].1, "the elbow has no turn: {line:?}");
        }
        // The first still had a level place.
        assert!(is_level(&asks[0], &placed[0]));
    }

    #[test]
    fn captions_above_and_below_are_centred_on_their_target() {
        let target = Rect::sized(900.0, 500.0, 120.0, 40.0);
        for side in [Side::Above, Side::Below] {
            let asks = [ask(target, side)];
            let placed = place_sized(&asks, &[(200.0, 40.0)], Surroundings::default());
            assert_eq!(placed[0].side, side);
            assert!(is_level(&asks[0], &placed[0]), "{:?}", placed[0].rect);
            let line = line_of(&asks[0], &placed[0]);
            assert_eq!(line.len(), 2);
            assert_eq!((line[0].0, line[1].0), (960.0, 960.0), "the line is not vertical");
        }
    }

    #[test]
    fn captions_for_a_column_of_settings_do_not_overlap() {
        // Eight rows 44 px apart with captions too tall for that, which
        // cannot be made shorter: they take both sides, each level with its row.
        let targets: Vec<Rect> = (0..8).map(|row| Rect::sized(500.0, 120.0 + 44.0 * f64::from(row), 520.0, 36.0)).collect();
        let asks: Vec<CaptionAsk> = targets.iter().map(|target| ask(*target, Side::Auto)).collect();
        let sizes = vec![(296.0, 66.0); 8];
        let placed = place_sized(&asks, &sizes, Surroundings { marks: &targets, ..Surroundings::default() });
        assert_laid_out(&asks, &placed, &[]);
        // With room on the right, that is where a caption goes.
        assert_eq!(placed[0].side, Side::Right);
        assert!(placed.iter().any(|spot| spot.side == Side::Left));
        for (ask, spot) in asks.iter().zip(&placed) {
            assert!(is_level(ask, spot), "{:?} is not level with {:?}", spot.rect, ask.keep_clear);
        }
    }

    #[test]
    fn captions_in_a_crowded_grid_do_not_overlap() {
        // A calculator's keypad: 4 × 5 buttons with 4 px between them.
        let mut targets = Vec::new();
        for row in 0..5 {
            for column in 0..4 {
                targets.push(Rect::sized(800.0 + 82.0 * f64::from(column), 400.0 + 54.0 * f64::from(row), 78.0, 50.0));
            }
        }
        let asks: Vec<CaptionAsk> = targets.iter().map(|target| ask(*target, Side::Auto)).collect();
        let sizes = vec![(150.0, 30.0); targets.len()];
        let placed = place_sized(&asks, &sizes, Surroundings { marks: &targets, ..Surroundings::default() });
        assert_laid_out(&asks, &placed, &[]);
    }

    #[test]
    fn captions_go_where_they_cover_none_of_the_apps_controls() {
        // The same keypad, with three keys explained: beside each key is
        // another key, so their captions go outside the keypad, level with
        // their keys.
        let mut keys = Vec::new();
        for row in 0..5 {
            for column in 0..4 {
                keys.push(Rect::sized(800.0 + 82.0 * f64::from(column), 400.0 + 54.0 * f64::from(row), 78.0, 50.0));
            }
        }
        let keypad = keys.iter().fold(keys[0], |all, key| all.union(key));
        let explained = [keys[5], keys[10], keys[19]];
        let asks: Vec<CaptionAsk> = explained.iter().map(|target| ask(*target, Side::Auto)).collect();
        let sizes = [(150.0, 30.0); 3];
        let around = Surroundings { marks: &explained, content: &keys, ..Surroundings::default() };
        let placed = place_sized(&asks, &sizes, around);
        assert_laid_out(&asks, &placed, &[]);
        for (ask, spot) in asks.iter().zip(&placed) {
            assert_eq!(spot.rect.overlap(&keypad), 0.0, "{:?} covers keys", spot.rect);
            assert!(is_level(ask, spot), "{:?}", spot.rect);
        }
        // With no way out (the keypad fills its display), a caption still
        // finds a place, over keys that are not being explained.
        let cramped = CaptionAsk { area: keypad, ..asks[0] };
        let placed = place_sized(&[cramped], &sizes, around);
        assert!(placed[0].clean && keypad.holds(&placed[0].rect));
        assert!(explained.iter().all(|target| placed[0].rect.overlap(target) == 0.0), "{:?}", placed[0]);
    }

    #[test]
    fn captions_keep_clear_of_the_ones_already_up_and_stay_on_the_display() {
        // A target at the right edge of the display, one in its bottom-left corner.
        let targets = [Rect::sized(1800.0, 500.0, 100.0, 30.0), Rect::sized(10.0, 990.0, 90.0, 40.0)];
        let earlier = [Rect::sized(1480.0, 495.0, 300.0, 40.0)];
        let asks: Vec<CaptionAsk> = targets.iter().map(|target| ask(*target, Side::Auto)).collect();
        let sizes = [(300.0, 48.0); 2];
        let placed = place_sized(&asks, &sizes, Surroundings { taken: &earlier, marks: &targets, ..Surroundings::default() });
        assert_laid_out(&asks, &placed, &earlier);
        // A second display left of the first: the caption stays on it.
        let left_display = Rect::new(-1920.0, 0.0, 0.0, 1040.0);
        let there = CaptionAsk { area: left_display, ..ask(Rect::sized(-200.0, 300.0, 150.0, 30.0), Side::Auto) };
        let placed = place_sized(&[there], &sizes, Surroundings::default());
        assert!(placed[0].clean && left_display.holds(&placed[0].rect), "{:?}", placed[0]);
    }

    #[test]
    fn a_caption_goes_on_the_side_asked_for() {
        let target = Rect::sized(900.0, 500.0, 120.0, 40.0);
        let sizes = [(200.0, 40.0)];
        let side_of = |side| place_sized(&[ask(target, side)], &sizes, Surroundings::default())[0].rect;
        assert!(side_of(Side::Left).right <= target.left);
        assert!(side_of(Side::Right).left >= target.right);
        assert!(side_of(Side::Above).bottom <= target.top);
        assert!(side_of(Side::Below).top >= target.bottom);
        // No room on that side: another side, rather than off the display.
        let at_edge = Rect::sized(1850.0, 500.0, 60.0, 40.0);
        let placed = place_sized(&[ask(at_edge, Side::Right)], &sizes, Surroundings::default());
        assert!(placed[0].clean && DISPLAY.holds(&placed[0].rect) && placed[0].rect.overlap(&at_edge) == 0.0);
        assert_ne!(placed[0].side, Side::Right);
    }

    #[test]
    fn a_caption_with_nowhere_to_go_says_so() {
        let tiny = Rect::new(0.0, 0.0, 220.0, 60.0);
        let crowded = CaptionAsk { area: tiny, ..ask(Rect::sized(60.0, 10.0, 100.0, 40.0), Side::Auto) };
        let placed = place_sized(&[crowded], &[(200.0, 40.0)], Surroundings::default());
        assert!(!placed[0].clean);
        assert!(tiny.holds(&placed[0].rect));
    }

    fn spec(kind: &str, extra: Value) -> Spec {
        let mut item = json!({ "kind": kind, "x": 1, "y": 1 });
        for (key, value) in extra.as_object().unwrap() {
            item[key] = value.clone();
        }
        Spec::parse(&item, 1).expect("spec")
    }

    fn add(scene: &mut Scene, args: Value, specs: Vec<(Spec, Rect)>, now: Instant) -> Summary {
        let mut args = args;
        if args.get("annotations").is_none() && !specs.is_empty() {
            // The request only carries the call's own options here.
            args["annotations"] = json!([{ "kind": "circle", "x": 1, "y": 1 }]);
        }
        let request = Request::parse(&args).expect("request");
        let resolved = specs.into_iter().map(|(spec, rect)| resolved(spec, rect)).collect();
        scene.apply(&request, resolved, &Monospace, &[], now).expect("applies")
    }

    fn row(index: u32) -> Rect {
        Rect::sized(300.0, 100.0 + 60.0 * f64::from(index), 400.0, 40.0)
    }

    #[test]
    fn annotations_add_up_across_calls_and_get_ids() {
        let now = Instant::now();
        let mut scene = Scene::default();
        let first = add(
            &mut scene,
            json!({}),
            vec![
                (spec("highlight", json!({ "text": "The theme" })), row(0)),
                (spec("badge", json!({})), row(1)),
                (spec("badge", json!({})), row(2)),
            ],
            now,
        );
        assert_eq!(first.drawn.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["a1", "a2", "a3"]);
        assert_eq!(first.on_screen, 3);
        let second = add(&mut scene, json!({ "group": "more" }), vec![(spec("badge", json!({})), row(3))], now);
        assert_eq!((second.drawn[0].0.as_str(), second.on_screen, second.cleared), ("a4", 4, 0));
        // Badges count on from the highest one up.
        let numbers: Vec<u32> = scene.items.iter().filter_map(|item| item.badge.as_ref().map(|badge| badge.0)).collect();
        assert_eq!(numbers, [1, 2, 3]);
        // The captions of both calls keep clear of each other.
        add(&mut scene, json!({}), vec![(spec("circle", json!({ "text": "Another one" })), row(0))], now);
        let captions: Vec<Rect> = scene.items.iter().filter_map(|item| item.caption.as_ref().map(|caption| caption.rect)).collect();
        assert_eq!(captions.len(), 2);
        assert_eq!(captions[0].overlap(&captions[1]), 0.0);
        let text = first.text();
        assert!(text.starts_with("drew 3 annotations: a1 highlight e1, a2 badge e1, a3 badge e1"), "{text}");
        assert!(text.contains("3 on screen now; no input was sent"), "{text}");
        assert!(text.contains("stay until annotate clears them"), "{text}");
    }

    #[test]
    fn clear_removes_all_one_id_or_a_group() {
        let start = Instant::now();
        let mut scene = Scene::default();
        add(&mut scene, json!({ "group": "page1" }), vec![(spec("circle", json!({})), row(0)), (spec("circle", json!({})), row(1))], start);
        add(&mut scene, json!({}), vec![(spec("circle", json!({ "id": "keep" })), row(2)), (spec("circle", json!({})), row(3))], start);
        assert_eq!(scene.live().count(), 4);
        // One by id.
        let summary = add(&mut scene, json!({ "clear": ["a3"] }), vec![], start);
        assert_eq!((summary.cleared, summary.on_screen), (1, 3));
        assert!(summary.text().starts_with("cleared 1 annotation — 3 on screen now"), "{}", summary.text());
        // A group.
        let summary = add(&mut scene, json!({ "clear": ["page1"] }), vec![], start);
        assert_eq!((summary.cleared, summary.on_screen), (2, 1));
        assert_eq!(scene.live().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["keep"]);
        // A name nothing has.
        let summary = add(&mut scene, json!({ "clear": ["nope"] }), vec![], start);
        assert_eq!(summary.cleared, 0);
        assert!(summary.text().starts_with("nothing matched clear"), "{}", summary.text());
        // Everything, and new ones in the same call.
        let summary = add(&mut scene, json!({ "clear": ["all"] }), vec![(spec("circle", json!({})), row(0))], start);
        assert_eq!((summary.cleared, summary.on_screen), (1, 1));
        // What was cleared fades, then is forgotten; ids start over on an empty screen.
        assert_eq!(scene.items.len(), 5);
        scene.prune(start + Duration::from_secs(1));
        assert_eq!(scene.items.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["a1"]);
    }

    #[test]
    fn an_annotation_with_an_id_that_is_up_replaces_it() {
        let now = Instant::now();
        let mut scene = Scene::default();
        add(&mut scene, json!({}), vec![(spec("circle", json!({ "id": "focus" })), row(0))], now);
        let summary = add(&mut scene, json!({}), vec![(spec("highlight", json!({ "id": "focus" })), row(4))], now);
        assert_eq!(summary.on_screen, 1);
        assert_eq!((scene.items[0].kind, scene.items[0].target), (Kind::Highlight, row(4)));
    }

    #[test]
    fn annotations_expire_and_leave_with_their_window() {
        let start = Instant::now();
        let mut scene = Scene::default();
        add(&mut scene, json!({ "seconds": 5 }), vec![(spec("circle", json!({})), row(0))], start);
        add(&mut scene, json!({}), vec![(spec("circle", json!({})), row(1))], start);
        assert!(!scene.expire(start + Duration::from_secs(4)));
        assert!(scene.expire(start + Duration::from_secs(5)));
        assert_eq!(scene.live().count(), 1);
        // Content scrolled under the first call's annotations: a later call's stay.
        add(&mut scene, json!({}), vec![(spec("circle", json!({})), row(2))], start);
        let (older, newer) = (scene.items[1].batch, scene.items[2].batch);
        assert!(newer > older);
        assert_eq!(scene.remove_window(7, older, start), 1);
        assert_eq!(scene.live().map(|item| item.batch).collect::<Vec<_>>(), [newer]);
        assert_eq!(scene.remove_window(8, newer, start), 0, "another window's annotations stay");
        assert_eq!(scene.remove_window(7, newer, start), 1);
        assert!(scene.live().next().is_none());
    }

    #[test]
    fn no_more_than_the_limit_is_ever_on_screen() {
        let now = Instant::now();
        let mut scene = Scene::default();
        for _ in 0..3 {
            add(&mut scene, json!({}), (0..20).map(|n| (spec("circle", json!({})), row(n))).collect(), now);
        }
        assert_eq!(scene.live().count(), MAX_ON_SCREEN);
        let request = request(json!({ "annotations": [{ "kind": "circle", "x": 1, "y": 1 }] }));
        let one_more = vec![resolved(spec("circle", json!({})), row(0))];
        let refused = scene.apply(&request, one_more.clone(), &Monospace, &[], now).expect_err("refused").to_string();
        assert!(refused.contains("61 annotations on screen and 60 is the most"), "{refused}");
        assert_eq!(scene.live().count(), MAX_ON_SCREEN, "nothing changed");
        // Clearing in the same call makes room.
        let request = Request::parse(&json!({ "clear": ["all"], "annotations": [{ "kind": "circle", "x": 1, "y": 1 }] })).unwrap();
        assert_eq!(scene.apply(&request, one_more, &Monospace, &[], now).unwrap().on_screen, 1);
    }

    #[test]
    fn annotations_draw_in_one_after_another() {
        let start = Instant::now();
        let mut scene = Scene::default();
        let summary = add(
            &mut scene,
            json!({ "stagger_ms": 300 }),
            vec![(spec("circle", json!({})), row(0)), (spec("highlight", json!({ "text": "Second" })), row(1))],
            start,
        );
        let (first, second) = (&scene.items[0], &scene.items[1]);
        assert_eq!(second.start - first.start, Duration::from_millis(300));
        // The second waits its turn while the first is half traced.
        let early = start + Duration::from_millis(150);
        let stage = first.stage(early, false).expect("the first has started");
        assert!(stage.shape > 0.0 && stage.shape < 1.0, "{stage:?}");
        assert_eq!(second.stage(early, false), None);
        // Its caption comes after its outline is under way: leader first, then the text.
        let mid = second.start + Duration::from_millis(300);
        let stage = second.stage(mid, false).unwrap();
        assert!(stage.shape > 0.5 && stage.leader > 0.0 && stage.caption < 1.0, "{stage:?}");
        assert!(scene.animating(mid));
        let done = start + summary.draw_in;
        assert_eq!(second.stage(done, false), Some(Stage { shape: 1.0, leader: 1.0, caption: 1.0, opacity: 1.0 }));
        assert!(!scene.animating(done));
        assert_eq!(scene.settles_at(), Some(done));
        assert!(summary.text().contains("(drawing in over 0.9s)"), "{}", summary.text());
    }

    #[test]
    fn reduce_motion_draws_everything_at_once() {
        let start = Instant::now();
        let mut scene = Scene { instant: true, ..Scene::default() };
        let summary = add(
            &mut scene,
            json!({}),
            vec![(spec("circle", json!({})), row(0)), (spec("arrow", json!({ "to_x": 900, "to_y": 600 })), row(1))],
            start,
        );
        assert_eq!(summary.draw_in, Duration::ZERO);
        for item in &scene.items {
            assert_eq!(item.stage(start, true), Some(Stage { shape: 1.0, leader: 1.0, caption: 1.0, opacity: 1.0 }));
        }
        assert!(!scene.animating(start));
        // And removes without a fade.
        scene.clear(&Clear::All, start);
        assert!(scene.items.iter().all(|item| item.stage(start, true).is_none()));
        scene.prune(start);
        assert!(scene.items.is_empty());
    }

    // It was never pruned, and the invisible overlay stayed up with it.
    #[test]
    fn a_covered_annotation_still_finishes_going_away() {
        let now = Instant::now();
        let mut scene = Scene::default();
        add(&mut scene, json!({}), vec![(spec("circle", json!({})), row(0))], now);
        let later = now + Duration::from_secs(5);
        scene.items[0].covered = true;
        assert!(!scene.animating(later));
        scene.clear(&Clear::All, later);
        assert!(scene.animating(later), "a frame is still due, to forget it");
        scene.prune(later + FADE_OUT);
        assert!(scene.items.is_empty());
    }

    // [{"id": "a1"}, {}] named both a1: clearing one took both.
    #[test]
    fn an_automatic_id_is_never_one_the_same_call_gives() {
        let now = Instant::now();
        for named_first in [true, false] {
            let mut scene = Scene::default();
            let mut specs =
                vec![(spec("circle", json!({ "id": "a1" })), row(0)), (spec("circle", json!({})), row(1))];
            if !named_first {
                specs.reverse();
            }
            add(&mut scene, json!({}), specs, now);
            let mut ids: Vec<&str> = scene.items.iter().map(|item| item.id.as_str()).collect();
            ids.sort_unstable();
            assert_eq!(ids, ["a1", "a2"], "named first: {named_first}");
        }
    }

    #[test]
    fn a_badge_at_the_edge_of_the_display_is_drawn_whole() {
        let now = Instant::now();
        let mut scene = Scene { instant: true, ..Scene::default() };
        // A maximized window's frame starts off the display.
        let corner = Rect::new(DISPLAY.left - 8.0, DISPLAY.top - 8.0, DISPLAY.left + 200.0, DISPLAY.top + 40.0);
        let inside = Rect::new(DISPLAY.left + 300.0, DISPLAY.top + 200.0, DISPLAY.left + 400.0, DISPLAY.top + 240.0);
        add(&mut scene, json!({}), vec![(spec("badge", json!({})), corner), (spec("badge", json!({})), inside)], now);
        let (x, y) = scene.items[0].badge_center();
        let radius = scene.items[0].badge_radius();
        assert!(x - radius >= DISPLAY.left && y - radius >= DISPLAY.top, "({x}, {y})");
        assert_eq!(scene.items[1].badge_center(), (inside.left, inside.top), "elsewhere it sits on the corner");
    }

    #[test]
    fn an_arrow_is_removed_alone_when_what_it_points_at_goes() {
        let now = Instant::now();
        let mut scene = Scene::default();
        add(&mut scene, json!({}), vec![(spec("circle", json!({})), row(0)), (spec("circle", json!({})), row(1))], now);
        let first = scene.items[0].id.clone();
        assert_eq!(scene.remove_ids(std::slice::from_ref(&first), now), 1);
        assert_eq!(scene.remove_ids(&[first], now), 0, "already going");
        assert_eq!(scene.live().count(), 1);
    }

    #[test]
    fn a_covered_annotation_is_not_drawn() {
        let now = Instant::now();
        let mut scene = Scene { instant: true, ..Scene::default() };
        add(&mut scene, json!({}), vec![(spec("circle", json!({})), row(0))], now);
        scene.items[0].covered = true;
        assert_eq!(scene.items[0].stage(now, true), None);
        assert!(!scene.animating(now));
    }

    fn painted(scene: &Scene, bounds: Rect, now: Instant) -> (Vec<u8>, usize, usize) {
        let (width, height) = (bounds.width().ceil() as usize, bounds.height().ceil() as usize);
        let mut pixels = vec![0u8; width * height * 4];
        scene.render(&mut Canvas::new(&mut pixels, width, height, (bounds.left, bounds.top)), now);
        (pixels, width, height)
    }

    #[test]
    fn every_kind_draws_inside_its_bounds() {
        let now = Instant::now();
        let mut scene = Scene { instant: true, ..Scene::default() };
        add(
            &mut scene,
            json!({}),
            vec![
                (spec("highlight", json!({ "text": "An outline with a caption beside it" })), Rect::sized(300.0, 200.0, 240.0, 40.0)),
                (spec("circle", json!({ "color": "red", "text": "Circled" })), Rect::sized(300.0, 320.0, 80.0, 30.0)),
                (spec("arrow", json!({ "to_x": 760, "to_y": 520, "color": "blue" })), Rect::at(420.0, 430.0)),
                (spec("badge", json!({ "color": "green", "text": "Step one" })), Rect::sized(300.0, 560.0, 200.0, 30.0)),
                (spec("caption", json!({ "text": "Just a caption" })), Rect::at(900.0, 300.0)),
            ],
            now,
        );
        let bounds = scene.bounds().expect("bounds");
        // Drawn on a canvas a good deal larger than the bounds: nothing lands outside them.
        let wide = bounds.inflate(60.0);
        let (pixels, width, _) = painted(&scene, wide, now);
        let mut inked = 0;
        for (index, pixel) in pixels.chunks_exact(4).enumerate() {
            if pixel[3] == 0 {
                continue;
            }
            inked += 1;
            let (x, y) = ((index % width) as f64 + wide.left, (index / width) as f64 + wide.top);
            assert!(bounds.inflate(0.5).holds(&Rect::new(x, y, x + 1.0, y + 1.0)), "ink at ({x}, {y}) outside {bounds:?}");
            // Premultiplied: no channel exceeds alpha.
            assert!(pixel[0] <= pixel[3] && pixel[1] <= pixel[3] && pixel[2] <= pixel[3], "{pixel:?}");
        }
        assert!(inked > 2000, "only {inked} pixels drawn");
        // Each annotation left ink of its own colour.
        let has = |color: Color| pixels.chunks_exact(4).any(|pixel| pixel == [color.b, color.g, color.r, 255]);
        for name in ["white", "red", "blue", "green"] {
            assert!(has(Color::parse(name).unwrap()), "no {name} ink");
        }
        // The middle of the highlighted element stays see-through enough to read.
        let at = |x: f64, y: f64| {
            let index = ((y - wide.top) as usize * width + (x - wide.left) as usize) * 4;
            pixels[index + 3]
        };
        assert!(at(420.0, 220.0) < 40, "the highlight hides its element: alpha {}", at(420.0, 220.0));
        assert_eq!(at(302.0, 196.5), 255, "the outline is solid");
    }

    #[test]
    fn annotations_are_sized_by_their_display() {
        let now = Instant::now();
        let build = |scale: f64| {
            let mut scene = Scene { instant: true, ..Scene::default() };
            let request = request(json!({ "annotations": [{ "kind": "circle", "x": 1, "y": 1 }] }));
            let items = vec![
                (spec("highlight", json!({ "text": "Twice the size on a display scaled to 200%" })), Rect::sized(600.0, 400.0, 300.0, 60.0)),
                (spec("badge", json!({})), Rect::sized(600.0, 600.0, 300.0, 60.0)),
            ];
            let resolved = items.into_iter().map(|(spec, rect)| Resolved { scale, ..resolved(spec, rect) }).collect();
            scene.apply(&request, resolved, &Monospace, &[], now).unwrap();
            scene
        };
        let (plain, doubled) = (build(1.0), build(2.0));
        // The outline stands twice as far off its element, the badge is twice
        // as large and the lines twice as thick; the element is where it was.
        assert_eq!(plain.items[0].mark(), Rect::sized(596.0, 396.0, 308.0, 68.0));
        assert_eq!(doubled.items[0].mark(), Rect::sized(592.0, 392.0, 316.0, 76.0));
        assert_eq!((plain.items[1].badge_radius(), doubled.items[1].badge_radius()), (12.0, 24.0));
        assert_eq!((plain.items[0].stroke(), doubled.items[0].stroke()), (3.0, 6.0));
        // The caption's padding and its distance from the outline double too.
        let gap = |scene: &Scene| scene.items[0].caption.as_ref().unwrap().rect.gap_to(&scene.items[0].mark());
        assert_eq!((gap(&plain), gap(&doubled)), (12.0, 24.0));
        let padded = |scene: &Scene| {
            let caption = scene.items[0].caption.as_ref().unwrap();
            caption.rect.width() - caption.mask.width as f64
        };
        assert_eq!((padded(&plain), padded(&doubled)), (20.0, 40.0));
        // And everything still lands inside the bounds the overlay is sized by.
        let bounds = doubled.bounds().unwrap();
        let wide = bounds.inflate(40.0);
        let (pixels, width, _) = painted(&doubled, wide, now);
        for (index, pixel) in pixels.chunks_exact(4).enumerate() {
            let (x, y) = ((index % width) as f64 + wide.left, (index / width) as f64 + wide.top);
            assert!(pixel[3] == 0 || bounds.inflate(0.5).holds(&Rect::new(x, y, x + 1.0, y + 1.0)), "ink at ({x}, {y})");
        }
    }

    #[test]
    fn a_shape_is_traced_bit_by_bit() {
        let start = Instant::now();
        let mut scene = Scene::default();
        add(&mut scene, json!({}), vec![(spec("circle", json!({})), Rect::sized(300.0, 300.0, 200.0, 60.0))], start);
        let bounds = scene.bounds().unwrap();
        let ink = |at: Instant| painted(&scene, bounds, at).0.chunks_exact(4).filter(|pixel| pixel[3] > 0).count();
        let (before, early, half, done) = (
            ink(start - Duration::from_millis(1)),
            ink(start + Duration::from_millis(40)),
            ink(start + Duration::from_millis(150)),
            ink(start + Duration::from_millis(600)),
        );
        assert_eq!(before, 0);
        assert!(early > 0 && early < half && half < done, "{early} {half} {done}");
        // And fades away when cleared.
        scene.clear(&Clear::All, start + Duration::from_secs(2));
        let fading = start + Duration::from_millis(2090);
        assert!(scene.animating(fading));
        let strongest = |at: Instant| painted(&scene, bounds, at).0.chunks_exact(4).map(|pixel| pixel[3]).max().unwrap();
        assert!(strongest(fading) < 200 && strongest(fading) > 0);
        assert_eq!(strongest(start + Duration::from_secs(3)), 0);
    }

    #[test]
    fn an_arrow_runs_between_the_edges_of_its_elements() {
        let now = Instant::now();
        let mut scene = Scene { instant: true, ..Scene::default() };
        let (from, to) = (Rect::sized(100.0, 100.0, 100.0, 40.0), Rect::sized(500.0, 100.0, 100.0, 40.0));
        let request = request(json!({ "annotations": [{ "kind": "arrow", "element_id": "e1", "to_element_id": "e2" }] }));
        let mut one = resolved(request.specs[0].clone(), from);
        one.head = Some(Place { rect: to, point: false, window: Some(7), name: "e2".into() });
        let summary = scene.apply(&request, vec![one], &Monospace, &[], now).unwrap();
        assert_eq!(summary.drawn[0].1, "arrow e1 → e2");
        let (tail, tip) = scene.items[0].arrow_ends();
        assert_eq!((tail, tip), ((205.0, 120.0), (495.0, 120.0)));
        // Between neighbours it runs from inside one to inside the other,
        // long enough to read, and still the right way round.
        let below = Item { head: Some((Rect::sized(100.0, 144.0, 100.0, 40.0), false)), ..scene.items[0].clone() };
        assert_eq!(below.arrow_ends(), ((150.0, 130.0), (150.0, 154.0)));
        // Neither element is drawn over.
        let bounds = scene.bounds().unwrap();
        let (pixels, width, _) = painted(&scene, bounds, now);
        for (index, pixel) in pixels.chunks_exact(4).enumerate() {
            let x = (index % width) as f64 + bounds.left;
            assert!(pixel[3] == 0 || (x >= 200.0 && x <= 500.0), "ink over an element at x {x}");
        }
    }

    #[test]
    fn a_circle_is_round_or_it_is_an_outline() {
        let now = Instant::now();
        let mut scene = Scene { instant: true, ..Scene::default() };
        let summary = add(
            &mut scene,
            json!({}),
            vec![
                // A toggle, about 2:1: a true circle round it.
                (spec("circle", json!({})), Rect::sized(1000.0, 200.0, 44.0, 24.0)),
                // A search field, far wider than tall: a circle would cover the rows around it.
                (spec("circle", json!({})), Rect::sized(300.0, 400.0, 190.0, 26.0)),
                // A large square tile: its circle would be 121 px across.
                (spec("circle", json!({})), Rect::sized(300.0, 600.0, 80.0, 80.0)),
                // A small square button and a bare point.
                (spec("circle", json!({})), Rect::sized(600.0, 600.0, 32.0, 32.0)),
                (spec("circle", json!({})), Rect::at(900.0, 700.0)),
                (spec("highlight", json!({})), Rect::sized(300.0, 400.0, 190.0, 26.0)),
            ],
            now,
        );
        let round: Vec<Option<f64>> = scene.items.iter().map(Item::circle_radius).collect();
        let toggle = 44.0_f64.hypot(24.0) / 2.0 + 4.0;
        assert_eq!(round[0], Some(toggle));
        assert_eq!((round[1], round[2]), (None, None));
        assert_eq!(round[3], Some(32.0_f64.hypot(32.0) / 2.0 + 4.0));
        assert_eq!((round[4], round[5]), (Some(20.0), None));
        // Round means round: as wide as it is tall, centred on the toggle and
        // enclosing all of it.
        let mark = scene.items[0].mark();
        assert!((mark.width() - 2.0 * toggle).abs() < 1e-9 && (mark.height() - 2.0 * toggle).abs() < 1e-9, "{mark:?}");
        assert!((mark.center().0 - 1022.0).abs() < 1e-9 && (mark.center().1 - 212.0).abs() < 1e-9, "{mark:?}");
        assert!(mark.holds(&scene.items[0].target));
        // Too wide or too large: exactly what highlight draws.
        assert_eq!(scene.items[1].mark(), scene.items[5].mark());
        assert_eq!(scene.items[2].mark(), Rect::sized(296.0, 596.0, 88.0, 88.0));
        // The result says which it was.
        assert_eq!(summary.drawn[0].1, "circle e1");
        assert_eq!(summary.drawn[1].1, "circle e1 (drawn as a rounded outline: too wide or too large for a circle)");
        // On screen: ink at the same distance from the toggle's middle to its
        // right and above it, and none at the corners of the square around it.
        let bounds = scene.bounds().unwrap();
        let (pixels, width, _) = painted(&scene, bounds, now);
        let alpha = |x: f64, y: f64| pixels[((y - bounds.top) as usize * width + (x - bounds.left) as usize) * 4 + 3];
        assert_eq!(alpha(1022.0 + toggle - 0.5, 212.0), 255);
        assert_eq!(alpha(1022.0, 212.0 - toggle), 255);
        assert_eq!(alpha(1022.0 - toggle + 1.0, 212.0 - toggle + 1.0), 0);
        // The field's outline hugs it: ink on its edge, none 20 px above it.
        assert_eq!(alpha(395.0, 396.0), 255);
        assert_eq!(alpha(395.0, 376.0), 0);
    }

    #[test]
    fn a_caption_on_screen_is_joined_by_a_level_line() {
        let now = Instant::now();
        let mut scene = Scene { instant: true, ..Scene::default() };
        let rows = toggles(3, 60.0);
        add(
            &mut scene,
            json!({}),
            vec![
                (spec("circle", json!({ "text": "Mostra i numeri di riga accanto al testo dell'editor." })), rows[0]),
                (spec("badge", json!({ "text": "Manda a capo le righe lunghe nell'editor. Alt+Z lo cambia per un solo file." })), rows[1]),
                (spec("caption", json!({ "text": "Salva da solo." })), rows[2]),
            ],
            now,
        );
        for (item, row) in scene.items.iter().zip(&rows) {
            let caption = item.caption.as_ref().expect("a caption");
            let line = item.leader().expect("a line");
            assert_eq!(caption.side, Side::Right, "{}", item.id);
            assert_eq!(line.len(), 2, "{}: {line:?}", item.id);
            // Level with the middle of the toggle, whatever marks it.
            assert_eq!((line[0].1, line[1].1), (row.center().1, row.center().1), "{}", item.id);
            assert_eq!(caption.rect.center().1, row.center().1, "{}", item.id);
        }
        // The line starts on the circle, on the badge's element, and just off
        // the element a plain caption points at.
        let ends: Vec<f64> = scene.items.iter().map(|item| item.leader().unwrap()[1].0).collect();
        assert_eq!(ends, [1022.0 + (44.0_f64.hypot(24.0) / 2.0 + 4.0), 1044.0, 1047.0]);
    }

    fn add_among(scene: &mut Scene, specs: Vec<(Spec, Rect)>, content: &[Rect], now: Instant) -> Summary {
        let request = request(json!({ "annotations": [{ "kind": "circle", "x": 1, "y": 1 }] }));
        let resolved = specs.into_iter().map(|(spec, rect)| resolved(spec, rect)).collect();
        scene.apply(&request, resolved, &Monospace, content, now).expect("applies")
    }

    /// The clear space between two shapes' lines.
    fn apart_by(a: &Item, b: &Item) -> f64 {
        match (a.circle_radius(), b.circle_radius()) {
            (Some(ra), Some(rb)) => distance(a.target.center(), b.target.center()) - ra - rb,
            (Some(radius), None) => reach_to(a.target.center(), &b.mark()) - radius,
            (None, Some(radius)) => reach_to(b.target.center(), &a.mark()) - radius,
            (None, None) => a.mark().gap_to(&b.mark()),
        }
    }

    /// Between two outlines: the gap, and the ink each line has on its side of it.
    const BETWEEN_OUTLINES: f64 = 4.0 + 2.0 * 2.75;
    const NO_ROOM: &str = " (drawn as a rounded outline: no room for a circle beside its neighbours)";

    // Zeron's Providers page: a small settings icon and, 10 px to its right,
    // a toggle. Both circled, the two circles cut into each other.
    #[test]
    fn an_icon_and_the_toggle_beside_it_do_not_get_intersecting_circles() {
        let now = Instant::now();
        let icon = Rect::sized(1000.0, 202.0, 20.0, 20.0);
        let circled = |toggle: Rect| {
            let mut scene = Scene { instant: true, ..Scene::default() };
            let both = vec![(spec("circle", json!({})), icon), (spec("circle", json!({})), toggle)];
            let summary = add_among(&mut scene, both, &[icon, toggle], now);
            (scene, summary)
        };
        // 10 px apart there is no room for two circles, nor for one: both
        // get the outline, hugging their targets where they face each other.
        let toggle = Rect::sized(1030.0, 200.0, 44.0, 24.0);
        let (scene, summary) = circled(toggle);
        let (a, b) = (&scene.items[0], &scene.items[1]);
        assert_eq!((a.circle_radius(), b.circle_radius()), (None, None));
        assert_eq!(a.mark().overlap(&b.mark()), 0.0);
        assert!(apart_by(a, b) >= BETWEEN_OUTLINES - 1e-9, "{}", apart_by(a, b));
        assert!(a.mark().holds(&icon) && b.mark().holds(&toggle));
        // The facing edges gave up their padding, and the ones across from
        // them as much: each target is still in the middle.
        assert_eq!((a.mark().left, a.mark().top, a.mark().bottom), (999.75, 198.0, 226.0));
        assert_eq!((b.mark().right, b.mark().top, b.mark().bottom), (1074.25, 196.0, 228.0));
        assert_eq!((a.mark().center(), b.mark().center()), (icon.center(), toggle.center()));
        assert!(summary.drawn[0].1.ends_with(NO_ROOM) && summary.drawn[1].1.ends_with(NO_ROOM), "{:?}", summary.drawn);
        // On screen: clear pixels between the two outlines, ink on each.
        let bounds = scene.bounds().unwrap();
        let (pixels, width, _) = painted(&scene, bounds, now);
        let alpha = |x: f64, y: f64| pixels[((y - bounds.top) as usize * width + (x - bounds.left) as usize) * 4 + 3];
        assert_eq!(alpha(1025.0, 212.0), 0);
        assert!(alpha(a.mark().right, 212.0) > 200 && alpha(b.mark().left, 212.0) > 200);
        // 22 px apart both stay circles, each a little smaller than it would be alone.
        let (scene, summary) = circled(Rect::sized(1042.0, 200.0, 44.0, 24.0));
        let (a, b) = (&scene.items[0], &scene.items[1]);
        let (small, large) = (a.circle_radius().expect("a circle"), b.circle_radius().expect("a circle"));
        assert!(small < 20.0_f64.hypot(20.0) / 2.0 + 4.0 && small >= 20.0_f64.hypot(20.0) / 2.0, "{small}");
        assert!(large < 44.0_f64.hypot(24.0) / 2.0 + 4.0 && large >= 44.0_f64.hypot(24.0) / 2.0, "{large}");
        assert!(apart_by(a, b) >= BETWEEN_OUTLINES - 1e-9, "{}", apart_by(a, b));
        assert_eq!(summary.drawn[0].1, "circle e1");
        // Far enough apart, nothing changes.
        let (scene, _) = circled(Rect::sized(1090.0, 200.0, 44.0, 24.0));
        assert_eq!(scene.items[0].circle_radius(), Some(20.0_f64.hypot(20.0) / 2.0 + 4.0));
        assert_eq!(scene.items[1].circle_radius(), Some(44.0_f64.hypot(24.0) / 2.0 + 4.0));
    }

    // ChatGPT's sidebar: a round update button, another 4 px to its right, a
    // row 3 px above it. Its outline kept its padding on the left and below
    // only, and the button sat visibly off its middle.
    #[test]
    fn an_outline_squeezed_on_one_side_keeps_its_target_in_the_middle() {
        let update = Rect::new(174.0, 943.0, 210.0, 979.0);
        let around = [
            Rect::new(8.0, 910.0, 240.0, 940.0),
            Rect::new(8.0, 945.0, 166.0, 977.0),
            Rect::new(214.0, 943.0, 250.0, 979.0),
            Rect::new(14.0, 988.0, 244.0, 1020.0),
        ];
        let content: Vec<Rect> = around.iter().copied().chain([update]).collect();
        for kind in ["circle", "highlight"] {
            let mut scene = Scene { instant: true, ..Scene::default() };
            add_among(&mut scene, vec![(spec(kind, json!({ "text": "Aggiorna l'applicazione." })), update)], &content, Instant::now());
            let mark = scene.items[0].mark();
            assert_eq!(mark.center(), update.center(), "{kind}: {mark:?}");
            assert!(mark.holds(&update), "{kind}: {mark:?}");
            assert!(around.iter().all(|control| mark.overlap(control) == 0.0));
        }
    }

    // Zeron's Plugins page: a toggle with a settings icon just left of it.
    // The toggle's circle spilled over the icon, which was not annotated.
    #[test]
    fn a_shape_stays_off_the_control_beside_its_target() {
        let now = Instant::now();
        let toggle = Rect::sized(1030.0, 200.0, 44.0, 24.0);
        let beside = |kind: &str, icon: Rect| {
            let mut scene = Scene { instant: true, ..Scene::default() };
            let summary = add_among(&mut scene, vec![(spec(kind, json!({})), toggle)], &[icon, toggle], now);
            (scene.items.remove(0), summary)
        };
        // A control 10 px away: the circle shrinks towards the toggle until it is clear of it.
        let icon = Rect::sized(1000.0, 202.0, 20.0, 20.0);
        let (item, summary) = beside("circle", icon);
        let radius = item.circle_radius().expect("still a circle");
        assert!(radius < 44.0_f64.hypot(24.0) / 2.0 + 4.0 && radius >= 44.0_f64.hypot(24.0) / 2.0, "{radius}");
        assert!(reach_to(toggle.center(), &icon) - radius >= 2.0 + 2.75 - 1e-9);
        assert_eq!(summary.drawn[0].1, "circle e1");
        // 4 px away no circle fits: the outline, with no padding on that side, nor across from it.
        let close = Rect::sized(1006.0, 202.0, 20.0, 20.0);
        let (item, summary) = beside("circle", close);
        assert_eq!(item.circle_radius(), None);
        assert_eq!(item.mark(), Rect::new(1030.0, 196.0, 1074.0, 228.0));
        assert_eq!(item.mark().overlap(&close), 0.0);
        assert!(summary.drawn[0].1.ends_with(NO_ROOM), "{:?}", summary.drawn);
        // A highlight gives up the same padding.
        assert_eq!(beside("highlight", close).0.mark(), Rect::new(1030.0, 196.0, 1074.0, 228.0));
        // What the target sits in, and what sits in it, are not neighbours.
        let (row, knob) = (Rect::sized(600.0, 190.0, 500.0, 44.0), Rect::sized(1056.0, 204.0, 16.0, 16.0));
        let mut scene = Scene { instant: true, ..Scene::default() };
        add_among(&mut scene, vec![(spec("circle", json!({})), toggle)], &[row, knob, toggle], now);
        assert_eq!(scene.items[0].circle_radius(), Some(44.0_f64.hypot(24.0) / 2.0 + 4.0));
    }

    // A tall highlight round a column of buttons ended 6 px above the
    // highlight of the row below: with their padding the two outlines ran
    // into each other.
    #[test]
    fn stacked_highlights_keep_a_gap_between_them() {
        let now = Instant::now();
        let (column, below) = (Rect::new(500.0, 100.0, 600.0, 400.0), Rect::sized(480.0, 406.0, 200.0, 30.0));
        let mut scene = Scene { instant: true, ..Scene::default() };
        let highlights = vec![(spec("highlight", json!({})), column), (spec("highlight", json!({})), below)];
        let summary = add_among(&mut scene, highlights, &[], now);
        let (a, b) = (scene.items[0].mark(), scene.items[1].mark());
        assert_eq!(a.overlap(&b), 0.0);
        assert!((b.top - a.bottom - BETWEEN_OUTLINES).abs() < 1e-9, "{a:?} {b:?}");
        // The edges across from them hug their targets too; the sides keep their 4 px.
        assert_eq!((a.left, a.top, a.right), (496.0, 100.0, 604.0));
        assert_eq!((b.left, b.right, b.bottom), (476.0, 684.0, 436.0));
        assert!(summary.notes.is_empty(), "{:?}", summary.notes);
        // 30 px apart neither is touched.
        let mut scene = Scene { instant: true, ..Scene::default() };
        let far = Rect::sized(480.0, 430.0, 200.0, 30.0);
        add_among(&mut scene, vec![(spec("highlight", json!({})), column), (spec("highlight", json!({})), far)], &[], now);
        assert_eq!((scene.items[0].mark(), scene.items[1].mark()), (column.inflate(4.0), far.inflate(4.0)));
        // One added later trims the one that was up, too.
        let mut scene = Scene { instant: true, ..Scene::default() };
        add_among(&mut scene, vec![(spec("highlight", json!({})), column)], &[], now);
        assert_eq!(scene.items[0].mark(), column.inflate(4.0));
        add_among(&mut scene, vec![(spec("highlight", json!({})), below)], &[], now);
        assert!((scene.items[1].mark().top - scene.items[0].mark().bottom - BETWEEN_OUTLINES).abs() < 1e-9);
        // Targets that overlap themselves are left alone, and the result says so.
        let inside = Rect::sized(520.0, 150.0, 40.0, 40.0);
        let summary = add_among(&mut scene, vec![(spec("highlight", json!({})), inside)], &[], now);
        assert_eq!(scene.items[2].mark(), inside.inflate(4.0));
        assert_eq!(summary.notes, ["Left overlapping, because their targets overlap: a1 and a3."]);
        assert!(summary.text().contains("Left overlapping, because their targets overlap: a1 and a3."), "{}", summary.text());
    }

    // The icon's line ran over the toggle's circle to reach a caption on the right.
    #[test]
    fn a_captions_line_does_not_cross_another_shape() {
        let now = Instant::now();
        let (icon, toggle) = (Rect::sized(1000.0, 202.0, 20.0, 20.0), Rect::sized(1030.0, 200.0, 44.0, 24.0));
        let mut scene = Scene { instant: true, ..Scene::default() };
        let both = vec![
            (spec("circle", json!({ "text": "Apre le impostazioni del provider." })), icon),
            (spec("circle", json!({ "text": "Accende o spegne il provider." })), toggle),
        ];
        add_among(&mut scene, both, &[icon, toggle], now);
        for (index, item) in scene.items.iter().enumerate() {
            let other = &scene.items[1 - index];
            let line = item.leader().expect("a line");
            for pair in line.windows(2) {
                let part = Rect::new(pair[0].0, pair[0].1, pair[1].0, pair[1].1).inflate(2.0);
                assert_eq!(part.overlap(&other.mark()), 0.0, "{}'s line crosses {}'s shape: {line:?}", item.id, other.id);
                assert!(pair[0].0 == pair[1].0 || pair[0].1 == pair[1].1, "{}'s line slants", item.id);
            }
            assert_eq!(item.caption.as_ref().unwrap().rect.overlap(&other.mark()), 0.0);
        }
        // The toggle's caption is on its right, the icon's on the icon's free side.
        assert_eq!(scene.items[1].caption.as_ref().unwrap().side, Side::Right);
        assert_eq!(scene.items[0].caption.as_ref().unwrap().side, Side::Left);
    }

    // Zeron's Themes page: a caption asked for above a tab near the top of
    // the window was cut by the top of the screen.
    #[test]
    fn a_caption_above_a_target_near_the_top_stays_on_the_display() {
        let near_top = Rect::sized(600.0, 30.0, 120.0, 24.0);
        let asks = [ask(near_top, Side::Above)];
        let placed = place_sized(&asks, &[(200.0, 40.0)], Surroundings::default());
        assert_laid_out(&asks, &placed, &[]);
        // No room above it: another side, level with it, and off the screen's edge.
        assert_ne!(placed[0].side, Side::Above);
        assert!(is_level(&asks[0], &placed[0]), "{:?}", placed[0].rect);
        assert!(DISPLAY.inflate(-8.0).holds(&placed[0].rect), "{:?}", placed[0].rect);
        // A caption that would only just fit above is not left touching the edge.
        let tight = [ask(Rect::sized(600.0, 54.0, 120.0, 24.0), Side::Above)];
        let placed = place_sized(&tight, &[(200.0, 40.0)], Surroundings::default());
        assert!(placed[0].clean && placed[0].rect.top >= 8.0, "{:?}", placed[0].rect);
        // With room it goes where it was asked.
        let lower = [ask(Rect::sized(600.0, 80.0, 120.0, 24.0), Side::Above)];
        let placed = place_sized(&lower, &[(200.0, 40.0)], Surroundings::default());
        assert_eq!((placed[0].side, placed[0].rect.top), (Side::Above, 28.0));
        // And a tall one beside a target at the very top is joined by an elbow, on screen.
        let top = [ask(Rect::sized(600.0, 4.0, 120.0, 30.0), Side::Auto)];
        let placed = place_sized(&top, &[(300.0, 90.0)], Surroundings::default());
        assert_laid_out(&top, &placed, &[]);
        assert!(DISPLAY.inflate(-8.0).holds(&placed[0].rect), "{:?}", placed[0].rect);
    }

    #[test]
    fn a_rectangle_drawn_by_eye_is_fitted_to_what_it_encloses() {
        let now = Instant::now();
        // Seven "Install" buttons in a column, and a rectangle round them
        // that is tighter on the left than on the right.
        let buttons: Vec<Rect> = (0..7).map(|row| Rect::sized(900.0, 200.0 + 40.0 * f64::from(row), 80.0, 28.0)).collect();
        let column = Rect::new(900.0, 200.0, 980.0, 468.0);
        let by_eye = |edges: [f64; 4]| {
            let item = json!({ "kind": "highlight", "x0": edges[0], "y0": edges[1], "x1": edges[2], "y1": edges[3] });
            (Spec::parse(&item, 1).expect("spec"), Rect::new(edges[0], edges[1], edges[2], edges[3]))
        };
        let mut scene = Scene { instant: true, ..Scene::default() };
        let summary = add_among(&mut scene, vec![by_eye([897.0, 194.0, 986.0, 470.0])], &buttons, now);
        assert_eq!(scene.items[0].target, column);
        assert_eq!(scene.items[0].mark(), column.inflate(4.0));
        assert_eq!(summary.drawn[0].1, "highlight e1 (fitted to the elements it encloses)");
        // One that is not close to them on every side is drawn as given.
        let mut scene = Scene { instant: true, ..Scene::default() };
        let loose = by_eye([880.0, 180.0, 1000.0, 490.0]);
        let summary = add_among(&mut scene, vec![loose.clone()], &buttons, now);
        assert_eq!(scene.items[0].target, loose.1);
        assert_eq!(summary.drawn[0].1, "highlight e1");
        // So is one that takes in only part of the column...
        let mut scene = Scene { instant: true, ..Scene::default() };
        let part = by_eye([897.0, 194.0, 986.0, 300.0]);
        add_among(&mut scene, vec![part.clone()], &buttons, now);
        assert_eq!(scene.items[0].target, Rect::new(900.0, 200.0, 980.0, 308.0), "the three buttons it reaches");
        // ...and a target given as an element is never moved.
        let mut scene = Scene { instant: true, ..Scene::default() };
        let element = Rect::new(897.0, 194.0, 986.0, 470.0);
        add_among(&mut scene, vec![(spec("highlight", json!({})), element)], &buttons, now);
        assert_eq!(scene.items[0].target, element);
    }

    /// The parts of a caption's line, as the rectangles the ink fills.
    fn line_parts(item: &Item) -> Vec<Rect> {
        let line = item.leader().unwrap_or_default();
        for pair in line.windows(2) {
            assert!(pair[0].0 == pair[1].0 || pair[0].1 == pair[1].1, "{}'s line slants: {line:?}", item.id);
        }
        line.windows(2).map(|pair| Rect::new(pair[0].0, pair[0].1, pair[1].0, pair[1].1).inflate(2.25)).collect()
    }

    // Zeron's Plugins page: three rows, each a toggle with a small disabled
    // trash button 15 px to its right, highlighted with captions asked for
    // on the right. The lines ran straight over the trash buttons, one
    // caption sat on top of one, and the three started at three different x.
    #[test]
    fn captions_beside_a_column_of_toggles_clear_the_controls_next_to_them() {
        let now = Instant::now();
        let rows = toggles(3, 60.0);
        let trash: Vec<Rect> = rows.iter().map(|toggle| Rect::sized(toggle.right + 15.0, toggle.top, 24.0, 24.0)).collect();
        let content: Vec<Rect> = rows.iter().chain(&trash).copied().collect();
        let texts = [
            "Git: i comandi e la cronologia del repository, sempre attivo perch\u{e9} fa parte di Zeron.",
            "GitHub: richieste di pull, issue e controlli del repository collegato a questa cartella.",
            "Parallax scenes: sfondi animati per la finestra, da scegliere nella pagina dei temi.",
        ];
        let mut scene = Scene { instant: true, ..Scene::default() };
        let specs = rows.iter().zip(texts).map(|(row, text)| (spec("highlight", json!({ "text": text, "side": "right" })), *row)).collect();
        let summary = add_among(&mut scene, specs, &content, now);
        let captions: Vec<&Caption> = scene.items.iter().map(|item| item.caption.as_ref().expect("a caption")).collect();
        for (index, item) in scene.items.iter().enumerate() {
            let caption = captions[index];
            assert_eq!(caption.side, Side::Right, "{}", item.id);
            // Neither the caption nor its line is over a trash button or a toggle.
            for control in &content {
                assert_eq!(caption.rect.overlap(control), 0.0, "{}'s caption covers a control: {:?}", item.id, caption.rect);
                if *control != rows[index] {
                    for part in line_parts(item) {
                        assert_eq!(part.overlap(control), 0.0, "{}'s line crosses a control: {:?}", item.id, item.leader());
                    }
                }
            }
            for other in &captions[index + 1..] {
                assert_eq!(caption.rect.overlap(&other.rect), 0.0, "captions overlap");
            }
        }
        // One tidy column: the same left edge, past the trash buttons, and the same width.
        assert!(captions.iter().all(|caption| caption.rect.left == captions[0].rect.left), "{:?}", captions.iter().map(|c| c.rect.left).collect::<Vec<_>>());
        assert!(captions[0].rect.left > trash[0].right);
        assert!(captions.iter().all(|caption| caption.rect.width() == captions[0].rect.width()));
        // Each line steps round the trash button with a right-angle elbow.
        assert!(scene.items.iter().all(|item| item.leader().is_some_and(|line| line.len() == 4)));
        assert!(summary.in_the_way.is_empty() && summary.crowded.is_empty(), "{}", summary.text());
        // With no side asked for, the free side is simpler: straight lines on the left.
        let mut scene = Scene { instant: true, ..Scene::default() };
        let specs = rows.iter().zip(texts).map(|(row, text)| (spec("highlight", json!({ "text": text })), *row)).collect();
        add_among(&mut scene, specs, &content, now);
        for item in &scene.items {
            let caption = item.caption.as_ref().unwrap();
            assert_eq!((caption.side, item.leader().unwrap().len()), (Side::Left, 2), "{}", item.id);
        }
        let lefts: Vec<f64> = scene.items.iter().map(|item| item.caption.as_ref().unwrap().rect.right).collect();
        assert!(lefts.iter().all(|right| *right == lefts[0]), "{lefts:?}");
    }

    /// Whether two captions' lines meet anywhere.
    fn lines_meet(a: &Item, b: &Item) -> bool {
        line_parts(a).iter().any(|part| line_parts(b).iter().any(|other| part.overlap(other) > 0.0))
    }

    // Zeron's General page, its last toggle just above the taskbar: there was
    // no room level with it, so its caption went above the one before it, and
    // its line climbed across that one's.
    #[test]
    fn a_caption_at_the_bottom_of_the_screen_does_not_cross_the_one_above_it() {
        let now = Instant::now();
        let texts = [
            "Determina come vengono assegnati i nomi alle nuove conversazioni, in questo caso in base all'agente.",
            "Imposta un percorso personalizzato sul computer dove salvare i worktree di Git.",
            "Aggiunge zeronsh bot come coautore nei commit effettuati dagli agenti.",
        ];
        for side in ["auto", "right"] {
            for apart in [58.0, 64.0] {
                for up in [4.0, 10.0, 16.0] {
                    for listed in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
                        // A dropdown, then the two toggles, with the settings' own text left of them.
                        let last = DISPLAY.bottom - up - 24.0;
                        let toggle = |top: f64| Rect::sized(1500.0, top, 44.0, 24.0);
                        let rows = [Rect::sized(1240.0, last - 146.0 - apart, 304.0, 36.0), toggle(last - apart), toggle(last)];
                        let words = [Rect::new(500.0, 300.0, 1200.0, 1080.0), Rect::new(1200.0, last - apart - 20.0, 1470.0, 1080.0)];
                        let content: Vec<Rect> = rows.iter().chain(&words).copied().collect();
                        let mut scene = Scene { instant: true, ..Scene::default() };
                        let specs = listed.map(|row| (spec("circle", json!({ "text": texts[row], "side": side })), rows[row])).to_vec();
                        let summary = add_among(&mut scene, specs, &content, now);
                        let what = format!("side {side}, {apart} px apart, {up} px up, listed {listed:?}");
                        assert!(summary.in_the_way.is_empty() && summary.crowded.is_empty(), "{what}: {}", summary.text());
                        for (index, item) in scene.items.iter().enumerate() {
                            for other in &scene.items[index + 1..] {
                                assert!(!lines_meet(item, other), "{what}: {:?} meets {:?}", item.leader(), other.leader());
                            }
                        }
                        // The captions stand in the order of what they describe.
                        let mut tops: Vec<(f64, f64)> =
                            scene.items.iter().map(|item| (item.target.top, item.caption.as_ref().unwrap().rect.top)).collect();
                        tops.sort_by(|a, b| a.0.total_cmp(&b.0));
                        assert!(tops.windows(2).all(|pair| pair[0].1 < pair[1].1), "{what}: {tops:?}");
                    }
                }
            }
        }
    }

    // One call's captions keep off the lines an earlier call drew.
    #[test]
    fn a_later_calls_line_does_not_cross_one_already_up() {
        let now = Instant::now();
        let last = DISPLAY.bottom - 40.0;
        let rows = [last - 58.0, last].map(|top| Rect::sized(1500.0, top, 44.0, 24.0));
        let mut scene = Scene { instant: true, ..Scene::default() };
        for (row, text) in rows.iter().zip([
            "Imposta un percorso personalizzato sul computer dove salvare i worktree di Git.",
            "Aggiunge zeronsh bot come coautore nei commit effettuati dagli agenti.",
        ]) {
            add_among(&mut scene, vec![(spec("circle", json!({ "text": text })), *row)], &rows, now);
        }
        let (first, second) = (&scene.items[0], &scene.items[1]);
        assert!(!lines_meet(first, second), "{:?} meets {:?}", first.leader(), second.leader());
        for (item, other) in [(first, second), (second, first)] {
            let caption = item.caption.as_ref().unwrap().rect;
            assert!(line_parts(other).iter().all(|part| part.overlap(&caption) == 0.0));
        }
    }

    // The three captions started at x = 1546, 1498 and 1386: each as far out
    // as its own row needed.
    #[test]
    fn a_column_of_captions_starts_at_one_edge() {
        let now = Instant::now();
        let rows = toggles(3, 60.0);
        // A small button beside the first toggle, a wide one beside the second, nothing beside the third.
        let beside = [Rect::sized(1059.0, 200.0, 24.0, 24.0), Rect::sized(1059.0, 260.0, 60.0, 24.0)];
        let content: Vec<Rect> = rows.iter().chain(&beside).copied().collect();
        let mut scene = Scene { instant: true, ..Scene::default() };
        let specs = rows
            .iter()
            .zip(["Il primo.", "Il secondo.", "Il terzo."])
            .map(|(row, text)| (spec("highlight", json!({ "text": text, "side": "right" })), *row))
            .collect();
        let summary = add_among(&mut scene, specs, &content, now);
        let captions: Vec<&Caption> = scene.items.iter().map(|item| item.caption.as_ref().unwrap()).collect();
        // All on the right, starting where the furthest had to: past the wide button.
        assert!(captions.iter().all(|caption| caption.side == Side::Right));
        assert!(captions.iter().all(|caption| caption.rect.left == captions[0].rect.left), "{:?}", captions.iter().map(|c| c.rect.left).collect::<Vec<_>>());
        assert!(captions[0].rect.left > beside[1].right, "{:?}", captions[0].rect);
        for (index, item) in scene.items.iter().enumerate() {
            for control in &content {
                assert_eq!(captions[index].rect.overlap(control), 0.0, "{}'s caption covers a control", item.id);
                if *control != rows[index] {
                    for part in line_parts(item) {
                        assert_eq!(part.overlap(control), 0.0, "{}'s line crosses a control: {:?}", item.id, item.leader());
                    }
                }
            }
        }
        // The third, with nothing beside it, keeps its straight line, only longer.
        assert_eq!(scene.items[2].leader().unwrap().len(), 2);
        assert!(summary.in_the_way.is_empty(), "{}", summary.text());
    }

    // A key in the middle of a keypad: every way out crosses another key.
    #[test]
    fn the_result_says_when_no_clear_path_is_left() {
        let now = Instant::now();
        let mut keys = Vec::new();
        for row in 0..5 {
            for column in 0..4 {
                keys.push(Rect::sized(800.0 + 82.0 * f64::from(column), 400.0 + 54.0 * f64::from(row), 78.0, 50.0));
            }
        }
        let keypad = keys.iter().fold(keys[0], |all, key| all.union(key));
        let mut scene = Scene { instant: true, ..Scene::default() };
        let summary = add_among(&mut scene, vec![(spec("highlight", json!({ "text": "Il cinque." })), keys[9])], &keys, now);
        let caption = scene.items[0].caption.as_ref().unwrap();
        // The caption itself is clear of the keys; its line has to cross one.
        assert_eq!(caption.rect.overlap(&keypad), 0.0, "{:?}", caption.rect);
        assert_eq!(summary.in_the_way, ["a1"]);
        assert!(summary.text().contains("No clear path was left for the caption of a1"), "{}", summary.text());
        // A key on the edge has one.
        let mut scene = Scene { instant: true, ..Scene::default() };
        let summary = add_among(&mut scene, vec![(spec("highlight", json!({ "text": "Il sei." })), keys[11])], &keys, now);
        assert!(summary.in_the_way.is_empty(), "{}", summary.text());
    }

    #[test]
    fn rectangles_measure_and_meet() {
        let rect = Rect::new(110.0, 60.0, 10.0, 20.0);
        assert_eq!(rect, Rect { left: 10.0, top: 20.0, right: 110.0, bottom: 60.0 });
        assert_eq!((rect.width(), rect.height(), rect.center()), (100.0, 40.0, (60.0, 40.0)));
        assert_eq!(rect.overlap(&Rect::new(100.0, 50.0, 200.0, 200.0)), 100.0);
        assert_eq!(rect.overlap(&Rect::new(110.0, 20.0, 200.0, 60.0)), 0.0, "touching is not overlapping");
        assert_eq!(rect.gap_to(&Rect::new(113.0, 64.0, 200.0, 90.0)), 5.0);
        assert_eq!(rect.gap_to(&Rect::new(50.0, 30.0, 300.0, 35.0)), 0.0);
        assert_eq!(rect.edge_toward(1000.0, 40.0), (110.0, 40.0));
        assert_eq!(rect.edge_toward(60.0, -500.0), (60.0, 20.0));
        assert_eq!(rect.edge_toward(60.0, 40.0), (60.0, 40.0));
    }
}

