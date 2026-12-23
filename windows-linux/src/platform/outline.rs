//! Rules for the `get_app_state` outline that both backends share: what counts
//! as on screen, how a stale id is reported, and how OCR text joins the tree.
//!
//! Everything here is pure so it can be tested on any host. The wording of the
//! notes and errors is part of the tool contract and matches the macOS server
//! word for word, so a model sees one dialect everywhere.

use super::{DesktopError, Result};

/// A screen rectangle, in the coordinates click and hover take.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Bounds {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn from_edges(left: f64, top: f64, right: f64, bottom: f64) -> Self {
        Self {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        }
    }

    /// Zero-size elements have no area to be on or off screen. Web content
    /// routinely overflows zero-size wrappers, so those are never skipped.
    pub fn has_area(&self) -> bool {
        self.width > 0.0 && self.height > 0.0
    }

    pub fn overlaps(&self, other: &Bounds) -> bool {
        self.x < other.x + other.width
            && self.x + self.width > other.x
            && self.y < other.y + other.height
            && self.y + self.height > other.y
    }

    /// The overlap of two rectangles; empty (zero-size) when they do not meet.
    pub fn intersect(&self, other: &Bounds) -> Bounds {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        Bounds::new(left, top, (right - left).max(0.0), (bottom - top).max(0.0))
    }

    pub fn union(&self, other: &Bounds) -> Bounds {
        let left = self.x.min(other.x);
        let top = self.y.min(other.y);
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Bounds::from_edges(left, top, right, bottom)
    }

    pub fn center(&self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    /// Intersection over union: how much two detections are the same box.
    pub fn iou(&self, other: &Bounds) -> f64 {
        let overlap = self.intersect(other);
        let shared = overlap.width * overlap.height;
        if shared <= 0.0 {
            return 0.0;
        }
        let total = self.width * self.height + other.width * other.height - shared;
        if total <= 0.0 { 0.0 } else { shared / total }
    }
}

/// Narrow the visible area as the walk enters a scroll container (or the
/// window itself). Without bounds the clip is unchanged.
pub fn narrow_clip(clip: Option<Bounds>, bounds: Option<Bounds>) -> Option<Bounds> {
    match (clip, bounds.filter(Bounds::has_area)) {
        (Some(clip), Some(bounds)) => Some(clip.intersect(&bounds)),
        (None, bounds) => bounds,
        (clip, None) => clip,
    }
}

/// Whether the walk leaves an element (and its subtree) out as off screen:
/// the platform says it is scrolled away, or its rectangle lies wholly outside
/// the window and every scroll container around it. `exempt` covers menus,
/// popups and dialogs, which float outside their parents by design.
///
/// Zero-size elements are kept, since web content overflows zero-size
/// wrappers, with one exception: a list or tree `row` the platform reports
/// off screen. Classic list controls report a scrolled-out row as an empty
/// rectangle, and a row is an item, not a wrapper.
pub fn is_off_screen(
    bounds: Option<Bounds>,
    clip: Option<Bounds>,
    reported_offscreen: bool,
    exempt: bool,
    row: bool,
) -> bool {
    if exempt {
        return false;
    }
    let Some(bounds) = bounds.filter(Bounds::has_area) else {
        return row && reported_offscreen;
    };
    reported_offscreen || clip.is_some_and(|clip| !bounds.overlaps(&clip))
}

/// The line appended when the walk left anything out. `skipped` counts subtree
/// roots, not every descendant.
pub fn offscreen_line(skipped: usize) -> String {
    format!("… {skipped} off-screen elements skipped; scroll, or pass offscreen=true to list them")
}

/// `offscreen_line` for a read whose provider already left most off-screen
/// elements out, so only those the walk met itself were counted: the count
/// is a lower bound, and some may have been left out even when it is 0.
/// Only the Windows backend has such a provider filter.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn offscreen_line_at_least(skipped: usize) -> String {
    if skipped == 0 {
        return "… off-screen elements, if any, were skipped; scroll, or pass offscreen=true to list them".to_string();
    }
    format!("… at least {skipped} off-screen elements skipped; scroll, or pass offscreen=true to list them")
}

/// Header line when a modal dialog scoped the outline to its own controls.
pub const DIALOG_NOTE: &str = "note: a dialog is open — only its controls are listed; dismiss it (for example with Escape) to reach the window behind";

/// The dialog note naming the dialogs that scoped the outline (#44), so a
/// model can tell which dialog blocks the app before it dismisses anything,
/// and so the claim survives a `query` that matches none of its controls.
pub fn dialog_note(dialogs: &[String]) -> String {
    if dialogs.is_empty() {
        return DIALOG_NOTE.to_string();
    }
    format!(
        "note: a dialog is open — only its controls are listed: {}; dismiss it (for example with Escape) to reach the window behind",
        dialogs.join(", ")
    )
}

/// What the dialog note advises. Fine for an agent at work in the background;
/// the voice assistant leaves it out, as the dialog may be what the person is
/// looking at.
#[cfg(windows)]
pub const DISMISS: &str = "; dismiss it (for example with Escape) to reach the window behind";

/// Whether this is what Chrome says while Leadhand's extension drives a tab:
/// `"Leadhand" started debugging this browser`, in any language that begins
/// with the name.
#[cfg(windows)]
pub fn says_debugging(text: &str) -> bool {
    let text = text.trim_start();
    let named = text.trim_start_matches(|c: char| !c.is_alphanumeric());
    named != text && named.starts_with("Leadhand")
}

/// How a dialog is named in the dialog note: its role and name, and the window
/// it blocks.
pub fn dialog_label(role: &str, name: &str, window: Option<&str>) -> String {
    let name = name.trim();
    let mut label = if name.is_empty() {
        format!("an unnamed {role}")
    } else {
        let short: String = name.chars().take(80).collect();
        format!("{role} \"{short}{}\"", if short.len() < name.len() { "…" } else { "" })
    };
    if let Some(window) = window {
        label.push_str(&format!(" in {window}"));
    }
    label
}

/// What an id pointed at when `get_app_state` handed it out. Only the name is
/// kept, not the value, so typing into a field does not invalidate its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fingerprint {
    pub role: String,
    pub name: String,
}

/// Compare an element as registered with what it is now. `current` is `None`
/// when the element can no longer be read at all.
pub fn check_fresh(id: u32, recorded: &Fingerprint, current: Option<&Fingerprint>) -> Result<()> {
    let Some(current) = current else {
        return Err(DesktopError::new(format!(
            "e{id} no longer exists — the app changed; call get_app_state again"
        )));
    };
    if current == recorded {
        return Ok(());
    }
    Err(DesktopError::new(format!(
        "e{id} changed since get_app_state (was {} \"{}\", now {} \"{}\"); call get_app_state again",
        recorded.role,
        truncate(&recorded.name, 80),
        current.role,
        truncate(&current.name, 80)
    )))
}

/// Whether another of the `listed` elements has the role and name of `id`:
/// those then do not single it out, so it cannot be found again by them.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn has_double<'a>(id: u32, wanted: &Fingerprint, listed: impl IntoIterator<Item = (u32, &'a Fingerprint)>) -> bool {
    listed.into_iter().any(|(other, fingerprint)| other != id && fingerprint == wanted)
}

/// Whether an element that UI Automation's hit test answered with is an
/// empty layer over its whole window, not something in front of the target:
/// it has no children and covers the window's client area (95% of it or
/// more). An app can keep such a layer above its content, for dialogs it is
/// not showing at the moment, and its hit test then names the layer at every
/// point: Zeron answered with an empty dialog "Zeron" for each of its
/// controls, so every click, scroll and point_at by element id was refused as
/// "covered". A real dialog or sheet has content, and a sticky header or the
/// pane a scrolled-away element sits in does not span the window.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn empty_window_layer(hit: &Bounds, childless: bool, client: &Bounds) -> bool {
    if !childless || !client.has_area() {
        return false;
    }
    let width = (hit.x + hit.width).min(client.x + client.width) - hit.x.max(client.x);
    let height = (hit.y + hit.height).min(client.y + client.height) - hit.y.max(client.y);
    width > 0.0 && height > 0.0 && width * height >= 0.95 * client.width * client.height
}

/// What UI Automation's hit test answered with at the point an element is
/// about to be pressed at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// The backend settles the first two cases as it finds them and asks
// `press_verdict` about the third; the tests spell out all three.
#[allow(dead_code)]
pub enum Hit {
    /// The element itself, something inside it, or a small wrapper round it.
    Target,
    /// Another control: a sticky header, a dialog, a pinned button.
    Other,
    /// An empty layer over the whole window (`empty_window_layer`), which
    /// says nothing about what is at the point.
    EmptyLayer,
}

/// What becomes of a press aimed at an element's point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Press {
    /// The element shows there.
    Go,
    /// Something else answers there.
    Covered,
    /// The point lies outside this ancestor of the element (an index into
    /// the ancestors given): the element is scrolled out of the container
    /// it sits in, and something else shows at the point.
    Clipped(usize),
}

/// Whether to press an element at `point`, from what the hit test answered
/// there and the bounds of the element's ancestors, nearest first (None for
/// one without bounds).
///
/// A hit test that names the element is believed, and so is one that names
/// another control. One that names only an empty layer over the whole
/// window knows nothing, and was at first taken as "nothing is in the way":
/// in Zeron a sidebar item scrolled below its list's visible area was then
/// pressed where it would have been, on the button pinned under the list.
/// The element's ancestors say what the hit test cannot: a point outside one
/// of them is clipped away by it. That is asked only here, since content may
/// rightly overflow an ancestor (a menu that drops out of its toolbar) and a
/// hit test that works already tells such a case from a clipped one.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn press_verdict(hit: Hit, point: (f64, f64), ancestors: &[Option<Bounds>]) -> Press {
    match hit {
        Hit::Target => Press::Go,
        Hit::Other => Press::Covered,
        Hit::EmptyLayer => ancestors
            .iter()
            .position(|bounds| bounds.is_some_and(|bounds| bounds.has_area() && !bounds.contains(point.0, point.1)))
            .map_or(Press::Go, Press::Clipped),
    }
}

/// What an action by element id answers when the element is scrolled out of
/// the container named by `what`: nothing was pressed.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn clipped_error(id: u32, x: f64, y: f64, what: &str) -> DesktopError {
    DesktopError::new(format!(
        "not clicked: e{id} is scrolled out of view: its point ({x:.0}, {y:.0}) lies outside {what}, the \
         container it sits in, and something else shows there, so nothing was pressed. Scroll it into view \
         (scroll with the element_id of an item of that container that is showing), then call get_app_state again"
    ))
}

/// Coordinate actions cannot reach a minimized window: its controls sit far
/// off screen, so a click there would land on something else. Names the tool
/// that restores it: "restore it" alone left the agent to guess which.
pub fn minimized_error(id: u32) -> DesktopError {
    DesktopError::new(format!(
        "e{id} is in a minimized window — restore it with activate_app (its ids stay valid), or use an action that works through accessibility"
    ))
}

/// A window's line in the outline. A minimized window says so, as it does on
/// macOS, and what that costs here: Notepad read back like any other window,
/// its New Tab button could be pressed, and the first type_text then failed.
pub fn window_header(index: usize, title: &str, window_id: usize, minimized: bool) -> String {
    let mut line = format!("── window {index}: \"{title}\"  window_id={window_id}");
    if minimized {
        line.push_str(" (minimized: typing and clicks by position need activate_app first)");
    }
    line
}

pub fn system_prompt_error(id: u32) -> DesktopError {
    DesktopError::new(format!(
        "e{id} cannot be clicked while a Windows Security prompt is open: it blocks clicks on every window until it is answered — ask the user to answer it, or use an action that works through accessibility"
    ))
}

/// A window from another app that is on top where a click would land.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cover {
    /// The covering window's program file, such as `PowerToys.exe`.
    pub program: Option<String>,
    /// Its window class: identifies an overlay without reading its title,
    /// which can hold private text.
    pub class: String,
    /// Always on top, so bringing the target forward cannot lift it above.
    pub topmost: bool,
    /// Whether the target's window is already the foreground window.
    pub target_in_front: bool,
}

/// Why a coordinate action was refused: which window covers the point, and
/// what can get past it (#50).
pub fn covered_error(id: u32, x: f64, y: f64, cover: &Cover) -> DesktopError {
    let program = cover.program.as_deref().unwrap_or("an app this server cannot identify");
    let what = format!(
        "{}window of {program} (class {})",
        if cover.topmost { "an always-on-top " } else { "a " },
        if cover.class.is_empty() { "unknown" } else { &cover.class }
    );
    let fix = if cover.topmost || cover.target_in_front {
        "its app is already in front, so activate_app will not help: move or close that window, or use an \
         action that works through accessibility (set_value, or type_text and press_key after focusing it)"
    } else {
        "bring its app forward with activate_app, or use an action that works through accessibility"
    };
    DesktopError::new(format!(
        "e{id} is covered at ({x:.0}, {y:.0}) by {what}, so nothing was clicked; {fix}"
    ))
}

/// When to read on-screen text with OCR (`get_app_state`'s `ocr`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OcrMode {
    /// Only when the app exposes no labelled controls to accessibility.
    #[default]
    Auto,
    Always,
    Never,
}

impl OcrMode {
    pub fn parse(raw: Option<&str>) -> Result<Self> {
        match raw
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref()
        {
            None | Some("") | Some("auto") => Ok(Self::Auto),
            Some("always") => Ok(Self::Always),
            Some("never") => Ok(Self::Never),
            Some(other) => Err(DesktopError::new(format!(
                "unknown ocr mode '{other}' — use auto, always, or never"
            ))),
        }
    }
}

/// Section header for OCR text, printed after the accessibility tree.
pub const OCR_HEADER: &str = "── on-screen text (OCR)";

pub fn ocr_unavailable_note(reason: &str) -> String {
    format!("note: OCR unavailable: {reason}")
}

pub fn ocr_row(id: u32, text: &str) -> String {
    format!("  [e{id}] Text \"{}\"", truncate(text, 120))
}

/// set_value and select_text need an accessibility element; OCR text is pixels.
pub fn ocr_id_error(id: u32) -> DesktopError {
    DesktopError::new(format!(
        "e{id} is text read by OCR — click it, then use type_text"
    ))
}

/// One line of text OCR found, in screen coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct OcrText {
    pub text: String,
    pub bounds: Bounds,
}

/// An element the outline already lists, for dropping OCR text that repeats it.
#[derive(Clone, Debug)]
pub struct Listed {
    pub bounds: Bounds,
    pub name: String,
    pub value: String,
    /// Window chrome (the title bar): any OCR text centred in it is dropped,
    /// such as the glyphs on the minimize and close buttons.
    pub chrome: bool,
}

/// Case- and punctuation-insensitive text, so `Save…` and `save` compare equal.
pub fn normalize(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|character| {
            if character.is_alphanumeric() {
                character.to_lowercase().next().unwrap_or(character)
            } else {
                ' '
            }
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `normalize`, with the characters OCR confuses in UI fonts made equal, so
/// "Count O" and "row I" read off a button or a row still match "Count 0" and
/// "row 1".
fn ocr_fold(text: &str) -> String {
    normalize(text)
        .chars()
        .map(|character| match character {
            'o' => '0',
            'i' | 'l' | '|' => '1',
            other => other,
        })
        .collect()
}

/// Merge overlapping OCR detections of the same text (IoU at least 0.55), keeping
/// the longer reading, then drop text the outline already lists: a line centred
/// inside an element whose name contains it, or whose value it mostly covers,
/// and anything on the title bar.
/// A document's value holds all of its text, so its individual lines stay
/// targetable through OCR. Lines read top to bottom, left to right.
pub fn dedupe_ocr(lines: Vec<OcrText>, listed: &[Listed]) -> Vec<OcrText> {
    let mut ordered: Vec<OcrText> = lines
        .into_iter()
        .filter(|line| !line.text.trim().is_empty())
        .collect();
    ordered.sort_by_key(|line| std::cmp::Reverse(line.text.chars().count()));
    let mut kept: Vec<OcrText> = Vec::new();
    for candidate in ordered {
        if let Some(existing) = kept
            .iter_mut()
            .find(|existing| existing.bounds.iou(&candidate.bounds) >= 0.55)
        {
            existing.bounds = existing.bounds.union(&candidate.bounds);
            continue;
        }
        kept.push(candidate);
    }

    let listed: Vec<(Bounds, String, String, bool)> = listed
        .iter()
        .filter(|element| element.bounds.has_area())
        .map(|element| {
            (
                element.bounds,
                ocr_fold(&element.name),
                ocr_fold(&element.value),
                element.chrome,
            )
        })
        .collect();
    kept.retain(|line| {
        let text = ocr_fold(&line.text);
        let (cx, cy) = line.bounds.center();
        !listed.iter().any(|(bounds, name, value, chrome)| {
            bounds.contains(cx, cy)
                && (*chrome
                    || (text.chars().count() >= 3
                        && (name.contains(&text)
                            || (value.contains(&text) && 2 * text.len() >= value.len()))))
        })
    });
    reading_order(kept)
}

/// Top to bottom, then left to right within a row. A line joins the current
/// row when its top is within half a line of the row's first line.
fn reading_order(mut lines: Vec<OcrText>) -> Vec<OcrText> {
    lines.sort_by(|left, right| left.bounds.y.total_cmp(&right.bounds.y));
    let mut ordered = Vec::with_capacity(lines.len());
    let mut row: Vec<OcrText> = Vec::new();
    for line in lines {
        if let Some(first) = row.first()
            && line.bounds.y - first.bounds.y > first.bounds.height.min(line.bounds.height) / 2.0
        {
            row.sort_by(|left, right| left.bounds.x.total_cmp(&right.bounds.x));
            ordered.append(&mut row);
        }
        row.push(line);
    }
    row.sort_by(|left, right| left.bounds.x.total_cmp(&right.bounds.x));
    ordered.append(&mut row);
    ordered
}

pub fn truncate(value: &str, limit: usize) -> String {
    let cleaned = value.replace(['\n', '\r'], " ");
    if cleaned.chars().count() <= limit {
        return cleaned;
    }
    cleaned.chars().take(limit).collect::<String>() + "…"
}

/// `truncate` for an element's value, which can hold several lines: each line
/// break is shown as ⏎ instead of a space. A document holding "1", "2", "3"
/// on three lines read `"1 2 3"`, the same as one line with spaces in it.
pub fn truncate_value(value: &str, limit: usize) -> String {
    let marked = value.replace("\r\n", "⏎").replace(['\n', '\r'], "⏎");
    if marked.chars().count() <= limit {
        return marked;
    }
    marked.chars().take(limit).collect::<String>() + "…"
}

#[cfg(test)]
mod tests {
    // A hit test that names an empty layer over the whole window says nothing
    // about what is at the point; anything smaller, or with content, does.
    #[test]
    fn an_empty_layer_over_the_whole_window_does_not_cover_its_elements() {
        use super::{Bounds, empty_window_layer};
        let client = Bounds::new(0.0, 0.0, 1920.0, 1032.0);
        // Zeron's empty dialog "Zeron", the last child of its window.
        assert!(empty_window_layer(&Bounds::new(0.0, 0.0, 1920.0, 1032.0), true, &client));
        // A maximized window's layer can reach past the client area.
        assert!(empty_window_layer(&Bounds::new(-8.0, -8.0, 1936.0, 1048.0), true, &client));
        // A dialog with content in it is in front.
        assert!(!empty_window_layer(&Bounds::new(0.0, 0.0, 1920.0, 1032.0), false, &client));
        // So is a childless pane that is only part of the window: the sidebar
        // a scrolled-away row sits in, a sticky header, a canvas under a toolbar.
        assert!(!empty_window_layer(&Bounds::new(0.0, 0.0, 280.0, 1032.0), true, &client));
        assert!(!empty_window_layer(&Bounds::new(0.0, 0.0, 1920.0, 64.0), true, &client));
        assert!(!empty_window_layer(&Bounds::new(0.0, 110.0, 1920.0, 922.0), true, &client));
        // Another window's element, or a window that cannot be measured.
        assert!(!empty_window_layer(&Bounds::new(2000.0, 0.0, 1920.0, 1032.0), true, &client));
        assert!(!empty_window_layer(&Bounds::new(0.0, 0.0, 1920.0, 1032.0), true, &Bounds::new(0.0, 0.0, 0.0, 0.0)));
    }

    // Zeron's settings sidebar: TabItem "About & updates" at (14, 987)-(268, 1015),
    // scrolled below the visible part of its list, which ends at y = 980.
    // Under it at (141, 1001) shows the button "Local", pinned below the list.
    #[test]
    fn an_element_is_pressed_only_where_it_shows() {
        use super::{Bounds, Hit, Press, press_verdict};
        let at = (141.0, 1001.0);
        let tab = Some(Bounds::from_edges(14.0, 119.0, 268.0, 1015.0));
        let list = Some(Bounds::from_edges(14.0, 119.0, 268.0, 980.0));
        let window = Some(Bounds::from_edges(0.0, 0.0, 1920.0, 1032.0));
        let ancestors = [tab, list, window];
        // An element that is fully in view: the hit test names it, or (in an
        // app whose hit test names only its empty layer) every ancestor holds the point.
        assert_eq!(press_verdict(Hit::Target, (141.0, 159.0), &ancestors), Press::Go);
        assert_eq!(press_verdict(Hit::EmptyLayer, (141.0, 159.0), &ancestors), Press::Go);
        // One clipped by its list, with another control showing at the
        // point: a hit test that works names that control...
        assert_eq!(press_verdict(Hit::Other, at, &ancestors), Press::Covered);
        // ...and where it names only the empty layer, the list (the second
        // ancestor) says the point is outside it. Nothing is pressed.
        assert_eq!(press_verdict(Hit::EmptyLayer, at, &ancestors), Press::Clipped(1));
        // An ancestor with no bounds, or none at all, has nothing to say.
        assert_eq!(press_verdict(Hit::EmptyLayer, at, &[None, Some(Bounds::new(0.0, 0.0, 0.0, 0.0)), window]), Press::Go);
        assert_eq!(press_verdict(Hit::EmptyLayer, at, &[]), Press::Go);
        // A hit test that works is not second-guessed: a menu that drops out
        // of its toolbar lies outside it and is still the element named.
        assert_eq!(press_verdict(Hit::Target, (500.0, 300.0), &[Some(Bounds::from_edges(0.0, 0.0, 1920.0, 40.0))]), Press::Go);
        let message = super::clipped_error(57, 141.0, 1001.0, "regione").to_string();
        assert!(message.starts_with("not clicked: e57 is scrolled out of view: its point (141, 1001) lies outside regione"), "{message}");
        assert!(message.contains("nothing was pressed"), "{message}");
    }

    #[test]
    fn a_minimized_window_says_so_on_its_line() {
        assert_eq!(window_header(0, "ciao - Notepad", 40371470, false), "── window 0: \"ciao - Notepad\"  window_id=40371470");
        assert_eq!(
            window_header(1, "ciao - Notepad", 7, true),
            "── window 1: \"ciao - Notepad\"  window_id=7 (minimized: typing and clicks by position need activate_app first)"
        );
    }

    // Thirty numbers typed one per line read back as "1 2 3 …".
    #[test]
    fn a_value_keeps_its_line_breaks() {
        assert_eq!(truncate_value("1\r\n2\n3\r4", 40), "1⏎2⏎3⏎4");
        assert_eq!(truncate_value("10\r20\r", 40), "10⏎20⏎");
        assert_eq!(truncate_value("one line", 40), "one line");
        assert_eq!(truncate_value("a\nb\nc", 3), "a⏎b…");
        assert_eq!(truncate("a\nb", 10), "a b", "names stay on one line");
    }

    #[test]
    fn a_covered_click_names_the_window_on_top() {
        let cover = Cover { program: Some("Overlay.exe".into()), class: "OverlayWnd".into(), topmost: true, target_in_front: true };
        let message = covered_error(9, 1840.0, 62.4, &cover).to_string();
        assert!(message.starts_with("e9 is covered at (1840, 62) by an always-on-top window of Overlay.exe (class OverlayWnd)"), "{message}");
        assert!(message.contains("activate_app will not help"), "{message}");
        let behind = Cover { program: None, class: String::new(), topmost: false, target_in_front: false };
        let message = covered_error(3, 10.0, 20.0, &behind).to_string();
        assert!(message.contains("a window of an app this server cannot identify (class unknown)"), "{message}");
        assert!(message.contains("bring its app forward with activate_app"), "{message}");
    }

    use super::*;

    fn b(x: f64, y: f64, w: f64, h: f64) -> Bounds {
        Bounds::new(x, y, w, h)
    }

    #[test]
    fn elements_outside_the_clip_are_off_screen() {
        let window = Some(b(0.0, 0.0, 800.0, 600.0));
        assert!(!is_off_screen(
            Some(b(10.0, 10.0, 50.0, 20.0)),
            window,
            false,
            false,
            false
        ));
        // Partly visible still counts as on screen.
        assert!(!is_off_screen(
            Some(b(780.0, 590.0, 50.0, 20.0)),
            window,
            false,
            false,
            false
        ));
        assert!(is_off_screen(
            Some(b(10.0, 900.0, 50.0, 20.0)),
            window,
            false,
            false,
            false
        ));
        // Touching edges do not overlap.
        assert!(is_off_screen(
            Some(b(800.0, 0.0, 50.0, 20.0)),
            window,
            false,
            false,
            false
        ));
        // The platform's own flag wins even inside the clip.
        assert!(is_off_screen(
            Some(b(10.0, 10.0, 50.0, 20.0)),
            window,
            true,
            false,
            false
        ));
    }

    #[test]
    fn zero_size_and_exempt_elements_are_never_skipped() {
        let window = Some(b(0.0, 0.0, 800.0, 600.0));
        // Web content overflows zero-size wrappers.
        assert!(!is_off_screen(
            Some(b(5000.0, 5000.0, 0.0, 0.0)),
            window,
            true,
            false,
            false
        ));
        assert!(!is_off_screen(None, window, true, false, false));
        // Menus and dialogs float outside their parents.
        assert!(!is_off_screen(
            Some(b(900.0, 0.0, 200.0, 300.0)),
            window,
            true,
            true,
            false
        ));
        // A list row scrolled out of a classic list control has no rectangle.
        assert!(is_off_screen(
            Some(b(0.0, 0.0, 0.0, 0.0)),
            window,
            true,
            false,
            true
        ));
        assert!(!is_off_screen(
            Some(b(0.0, 0.0, 0.0, 0.0)),
            window,
            false,
            false,
            true
        ));
    }

    #[test]
    fn scroll_containers_narrow_the_clip() {
        let window = Some(b(0.0, 0.0, 800.0, 600.0));
        let list = narrow_clip(window, Some(b(100.0, 100.0, 300.0, 200.0)));
        assert_eq!(list, Some(b(100.0, 100.0, 300.0, 200.0)));
        // A row below the list's viewport is off screen though inside the window.
        assert!(is_off_screen(
            Some(b(100.0, 320.0, 300.0, 20.0)),
            list,
            false,
            false,
            false
        ));
        // A zero-size container does not collapse the clip.
        assert_eq!(narrow_clip(window, Some(b(5.0, 5.0, 0.0, 0.0))), window);
        assert_eq!(
            narrow_clip(None, Some(b(1.0, 2.0, 3.0, 4.0))),
            Some(b(1.0, 2.0, 3.0, 4.0))
        );
        // Disjoint rectangles intersect to nothing, which then overlaps nothing.
        let none = b(0.0, 0.0, 10.0, 10.0).intersect(&b(20.0, 20.0, 5.0, 5.0));
        assert!(!none.has_area());
    }

    #[test]
    fn the_offscreen_line_and_dialog_note_match_the_macos_wording() {
        assert_eq!(
            offscreen_line(42),
            "… 42 off-screen elements skipped; scroll, or pass offscreen=true to list them"
        );
        assert!(DIALOG_NOTE.starts_with("note: a dialog is open — only its controls are listed"));
        assert_eq!(dialog_note(&[]), DIALOG_NOTE);
        #[cfg(windows)]
        {
            use super::{DISMISS, says_debugging};
            assert!(DIALOG_NOTE.ends_with(DISMISS) && dialog_note(&["x".into()]).ends_with(DISMISS));
            assert!(says_debugging("\"Leadhand\" ha iniziato il debug del browser"));
            assert!(says_debugging("„Leadhand“ hat mit dem Debuggen dieses Browsers begonnen"));
            assert!(!says_debugging("Rimuovere \"Leadhand\"?") && !says_debugging("Leadhand"));
        }
        let label = dialog_label("Window", "Confirm discard", Some("window 0 (window_id=12)"));
        assert_eq!(label, "Window \"Confirm discard\" in window 0 (window_id=12)");
        assert_eq!(
            dialog_note(&[label]),
            "note: a dialog is open — only its controls are listed: Window \"Confirm discard\" in window 0 (window_id=12); \
             dismiss it (for example with Escape) to reach the window behind"
        );
        assert_eq!(dialog_label("Dialog", "  ", None), "an unnamed Dialog");
    }

    #[test]
    fn freshness_compares_role_and_name_only() {
        let saved = Fingerprint {
            role: "Button".into(),
            name: "Save".into(),
        };
        assert!(check_fresh(3, &saved, Some(&saved.clone())).is_ok());

        let gone = check_fresh(3, &saved, None).unwrap_err().0;
        assert_eq!(
            gone,
            "e3 no longer exists — the app changed; call get_app_state again"
        );

        let renamed = Fingerprint {
            role: "Button".into(),
            name: "Save As".into(),
        };
        let changed = check_fresh(3, &saved, Some(&renamed)).unwrap_err().0;
        assert_eq!(
            changed,
            "e3 changed since get_app_state (was Button \"Save\", now Button \"Save As\"); call get_app_state again"
        );

        let retyped = Fingerprint {
            role: "MenuItem".into(),
            name: "Save".into(),
        };
        assert!(
            check_fresh(3, &saved, Some(&retyped))
                .unwrap_err()
                .0
                .contains("now MenuItem \"Save\"")
        );
    }

    // The first of two "Delete" buttons went away, and its id pressed the second.
    #[test]
    fn an_element_listed_beside_its_double_is_not_singled_out_by_its_name() {
        let named = |name: &str| Fingerprint { role: "Button".into(), name: name.into() };
        let (delete, close) = (named("Delete"), named("Close"));
        let listed = [(5, &delete), (6, &delete), (7, &close)];
        assert!(has_double(5, &delete, listed) && has_double(6, &delete, listed));
        assert!(!has_double(7, &close, listed));
        assert!(!has_double(5, &delete, [(5, &delete)]), "itself does not count");
    }

    #[test]
    fn ocr_modes_parse_with_auto_as_the_default() {
        assert_eq!(OcrMode::parse(None).unwrap(), OcrMode::Auto);
        assert_eq!(OcrMode::parse(Some("Always")).unwrap(), OcrMode::Always);
        assert_eq!(OcrMode::parse(Some("never")).unwrap(), OcrMode::Never);
        assert!(OcrMode::parse(Some("sometimes")).is_err());
    }

    fn line(text: &str, x: f64, y: f64, w: f64, h: f64) -> OcrText {
        OcrText {
            text: text.into(),
            bounds: b(x, y, w, h),
        }
    }

    #[test]
    fn overlapping_detections_merge_into_the_longer_reading() {
        let lines = vec![
            line("Get Luck", 100.0, 100.0, 80.0, 20.0),
            line("Get Lucky", 101.0, 101.0, 82.0, 20.0),
            line("Daft Punk", 100.0, 130.0, 80.0, 20.0),
        ];
        let kept = dedupe_ocr(lines, &[]);
        let texts: Vec<&str> = kept.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["Get Lucky", "Daft Punk"]);
        assert_eq!(kept[0].bounds, b(100.0, 100.0, 83.0, 21.0));
    }

    #[test]
    fn ocr_text_an_element_already_lists_is_dropped() {
        let listed = [
            Listed {
                bounds: b(0.0, 0.0, 200.0, 40.0),
                name: "Save document".into(),
                value: String::new(),
                chrome: false,
            },
            Listed {
                bounds: b(0.0, 100.0, 400.0, 300.0),
                name: String::new(),
                value: "first line\nsecond line\nthird line".into(),
                chrome: false,
            },
        ];
        let lines = vec![
            // Inside the button and contained in its name (OCR often truncates).
            line("Save", 10.0, 10.0, 40.0, 20.0),
            // Same words, but outside the button: kept.
            line("Save", 300.0, 10.0, 40.0, 20.0),
            // One line of a document whose value holds all of its text: kept.
            line("second line", 10.0, 150.0, 100.0, 20.0),
            // Too short to judge.
            line("OK", 20.0, 20.0, 20.0, 10.0),
        ];
        let kept = dedupe_ocr(lines, &listed);
        let texts: Vec<&str> = kept.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["Save", "OK", "second line"]);

        // Digits OCR read as letters still match the element's name.
        let rows = [
            Listed {
                bounds: b(0.0, 0.0, 200.0, 20.0),
                name: "row 1".into(),
                value: String::new(),
                chrome: false,
            },
            Listed {
                bounds: b(0.0, 40.0, 200.0, 20.0),
                name: "Count 10".into(),
                value: String::new(),
                chrome: false,
            },
        ];
        let read = vec![line("row I", 5.0, 2.0, 40.0, 16.0), line("Count IO", 5.0, 42.0, 60.0, 16.0)];
        assert!(dedupe_ocr(read, &rows).is_empty());

        // A field whose whole value the OCR line covers is a duplicate.
        let field = [Listed {
            bounds: b(0.0, 0.0, 200.0, 30.0),
            name: String::new(),
            value: "hello world".into(),
            chrome: false,
        }];
        assert!(dedupe_ocr(vec![line("Hello, world", 5.0, 5.0, 100.0, 20.0)], &field).is_empty());

        // The close button's glyph on the title bar is chrome, however short.
        let title = [Listed {
            bounds: b(0.0, 0.0, 600.0, 30.0),
            name: "Player".into(),
            value: String::new(),
            chrome: true,
        }];
        let kept = dedupe_ocr(
            vec![
                line("x", 580.0, 8.0, 10.0, 12.0),
                line("Now playing", 10.0, 50.0, 90.0, 20.0),
            ],
            &title,
        );
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].text, "Now playing");
    }

    #[test]
    fn ocr_rows_read_top_to_bottom_then_left_to_right() {
        let kept = dedupe_ocr(
            vec![
                line("right", 200.0, 12.0, 40.0, 20.0),
                line("below", 0.0, 60.0, 40.0, 20.0),
                line("left", 0.0, 10.0, 40.0, 20.0),
            ],
            &[],
        );
        let texts: Vec<&str> = kept.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["left", "right", "below"]);
        assert_eq!(ocr_row(40, "Get Lucky"), "  [e40] Text \"Get Lucky\"");
        assert_eq!(
            ocr_id_error(40).0,
            "e40 is text read by OCR — click it, then use type_text"
        );
        assert_eq!(
            minimized_error(7).0,
            "e7 is in a minimized window — restore it with activate_app (its ids stay valid), or use an action that works through accessibility"
        );
    }

    #[test]
    fn iou_is_zero_for_disjoint_boxes_and_one_for_equal_ones() {
        let a = b(0.0, 0.0, 10.0, 10.0);
        assert_eq!(a.iou(&a), 1.0);
        assert_eq!(a.iou(&b(20.0, 0.0, 10.0, 10.0)), 0.0);
        assert!((a.iou(&b(5.0, 0.0, 10.0, 10.0)) - 50.0 / 150.0).abs() < 1e-9);
    }
}
