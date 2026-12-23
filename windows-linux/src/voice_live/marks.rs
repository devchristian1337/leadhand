//! From a control of a page to its place on the person's screen. The model
//! gives a page's ids to annotate and to point_at every time, also after
//! being told not to: with none it could use, it placed ten marks by eye, and
//! nine were beside the panel they were for. So a page's ids are taken there:
//! the page says where its controls are, and the window's control at that
//! place is what is marked, which then follows it as any other.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetClassNameW, GetWindowRect, IsWindowVisible};
use windows::core::BOOL;

use super::reach::Reach;
use crate::annotate::Rect;
use crate::platform::{Desktop, Point};

pub const PAGE_IDS: &str = "those start with p, and browser_snapshot lists them";

/// The controls of a tab's page.
pub struct Page {
    pub tab: i64,
    /// Each by its number, `button "Aspetto" (checked)`, as the model was told.
    told: HashMap<i64, String>,
    /// And as the page was read last, which gives every control a new number.
    now: HashMap<i64, String>,
}

impl Page {
    /// From a browser tool's answer, whose ids are p4 (`page_ids`). None when
    /// it lists no control.
    pub fn read(tab: i64, text: &str) -> Option<Self> {
        let line = |line: &str| {
            let (id, control) = line.strip_prefix("  [p")?.split_once("] ")?;
            Some((id.parse::<i64>().ok()?, control.to_string()))
        };
        let told: HashMap<i64, String> = text.lines().filter_map(line).collect();
        (!told.is_empty()).then(|| Self { tab, now: told.clone(), told })
    }

    /// The control of this number, as the model was told of it.
    pub fn named(&self, index: i64) -> Option<&String> {
        self.told.get(&index)
    }

    /// Whether a number is another control by now than the model was told.
    pub fn moved(&self, index: i64) -> bool {
        self.told.get(&index).is_some_and(|told| self.now.get(&index).is_none_or(|now| what(now) != what(told)))
    }
}

/// A control's line without its state: a switch is the same one when it is on.
pub fn what(line: &str) -> &str {
    let line = line.trim_end_matches("  (scrolled out of view)");
    match line.rfind("\" (") {
        Some(at) => &line[..=at],
        None if line.contains('"') => line,
        None => line.split(' ').next().unwrap_or(line),
    }
}

/// A control as the page lists it now.
struct Spot {
    /// Its centre in the page's view, in the page's own pixels.
    at: (f64, f64),
    /// As a snapshot writes it, `button "Aspetto"`, and its label alone.
    line: String,
    label: String,
}

/// A control the app lists: its line in the reading (without the id), and where it is.
pub struct Listed {
    pub id: u32,
    pub line: String,
    pub rect: Rect,
}

/// The controls a reading lists, with where each is.
pub fn listed(outline: &str, desktop: &mut (dyn Desktop + '_)) -> Vec<Listed> {
    let until = Instant::now() + Duration::from_millis(1500);
    outline
        .lines()
        .filter_map(|line| {
            let (id, rest) = line.trim_start().strip_prefix("[e")?.split_once("] ")?;
            Some((id.parse::<u32>().ok()?, rest))
        })
        .map_while(|(id, rest)| (Instant::now() < until).then_some((id, rest)))
        .filter_map(|(id, rest)| {
            let (left, top, right, bottom) = desktop.locate_bounds(Point::Element(id))?;
            let line: String = rest.chars().take(90).collect();
            Some(Listed { id, line, rect: Rect::new(left, top, right, bottom) })
        })
        .collect()
}

/// The number in an id of the page: 4 for p4.
pub fn page_number(id: &str) -> Option<i64> {
    id.trim().trim_matches(['[', ']']).to_lowercase().strip_prefix('p')?.parse().ok()
}

/// The page's ids among those a call would mark, in order.
fn wanted(value: &Value) -> Vec<i64> {
    match value {
        Value::Array(items) => items.iter().flat_map(wanted).collect(),
        Value::Object(fields) => {
            let one = |(name, field): (&String, &Value)| match field.as_str() {
                Some(id) if name.ends_with("element_id") => page_number(id).into_iter().collect(),
                Some(_) => Vec::new(),
                None => wanted(field),
            };
            fields.iter().flat_map(one).collect()
        }
        _ => Vec::new(),
    }
}

/// Give a call the window's ids for the page's. Returns what could not be
/// found on screen, in words for the model; empty when all was.
pub fn onto_the_screen(args: &mut Value, reach: &mut Reach) -> Result<String, String> {
    let numbers = wanted(args);
    if numbers.is_empty() {
        return Ok(String::new());
    }
    let tab = reach.page.as_ref().map(|page| page.tab).ok_or_else(|| format!("not done: no page was read yet; {PAGE_IDS}"))?;
    let tabs = reach.browser.call_value("list_tabs", &json!({ "all": true })).map_err(|error| format!("error: {error}"))?;
    let shown = tabs["tabs"].as_array().into_iter().flatten().any(|row| row["tabId"] == tab && row["active"] == true);
    if !shown {
        return Err(format!(
            "not done: tab {tab}, whose controls these are, is behind another tab. Bring it in front with browser_show_tab, tab_id {tab}, and call again"
        ));
    }
    let session = super::reach::SESSION;
    let ask = json!({ "tab_id": tab, "session_id": session });
    let mut snapshot = reach.browser.call_value("snapshot", &ask);
    if snapshot.as_ref().is_err_and(|error| error.contains(super::reach::NOT_OURS)) {
        // Let go of since: `whole` takes it over again.
        reach.whole("browser_snapshot", json!({ "tab_id": tab }))?;
        snapshot = reach.browser.call_value("snapshot", &ask);
    }
    let snapshot = snapshot.map_err(|error| format!("error: {error}"))?;
    let page = reach.page.as_mut().ok_or("not done: the page is gone")?;
    let mut spots = spots(&snapshot, &numbers, page)?;
    // Small and rough: only its measures are wanted, and no other call gives
    // the size of the page's view.
    let size = reach
        .browser
        .call_value("screenshot", &json!({ "tab_id": tab, "session_id": session, "format": "jpeg", "quality": 1, "max_width": 32 }))
        .map_err(|error| format!("error: {error}"))?;
    let view = (size["cssWidth"].as_f64().unwrap_or(0.0), size["cssHeight"].as_f64().unwrap_or(0.0));
    if view.0 < 1.0 || view.1 < 1.0 {
        return Err("not done: Chrome did not say how large the page is; read the window with get_app_state and use its e ids".into());
    }

    // The window that shows the page: by its title, and of several the one
    // whose controls are where the page says.
    let title = snapshot["title"].as_str().unwrap_or_default();
    let mut best: Option<HashMap<i64, u32>> = None;
    let mut read: Option<(u32, Vec<Listed>)> = None;
    for (pid, area) in views(title) {
        if read.as_ref().is_none_or(|(of, _)| *of != pid) {
            let outline = reach.whole("get_app_state", json!({ "app": pid.to_string() }))?;
            let controls = reach.desktop.as_deref_mut().map(|desktop| listed(&outline, desktop)).unwrap_or_default();
            read = Some((pid, controls));
        }
        let controls = read.as_ref().map(|(_, controls)| controls.as_slice()).unwrap_or_default();
        let found = pair(&numbers, &spots, controls, view, &area);
        if best.as_ref().is_none_or(|best| found.len() > best.len()) {
            best = Some(found);
        }
    }
    let found = best.unwrap_or_default();
    let missing: Vec<String> = numbers
        .iter()
        .filter(|number| !found.contains_key(number))
        .filter_map(|number| Some(format!("p{number} {}", spots.remove(number)?.line)))
        .collect();
    rename(args, &found);
    if found.is_empty() {
        return Err(format!(
            "not done: none of these is in view on the screen: {}. Scroll the page to them with browser_scroll and call again",
            missing.join(", ")
        ));
    }
    if missing.is_empty() {
        return Ok(String::new());
    }
    Ok(format!(
        "\nNOT marked, as they are not in view: {}. Go through the marked ones first; then clear, scroll to these and annotate them",
        missing.join(", ")
    ))
}

/// The controls that are meant, as the page has them now. It may have moved
/// on since the model read it: then they are found by what they are.
fn spots(snapshot: &Value, numbers: &[i64], page: &mut Page) -> Result<HashMap<i64, Spot>, String> {
    let element = |element: &Value| {
        let label = element["label"].as_str().unwrap_or_default().to_string();
        let tag = element["tag"].as_str().unwrap_or("?");
        let line = if label.is_empty() { tag.to_string() } else { format!("{tag} \"{label}\"") };
        Some((element["i"].as_i64()?, Spot { at: (element["x"].as_f64()?, element["y"].as_f64()?), line, label }))
    };
    let mut now: Vec<(i64, Spot)> = snapshot["elements"].as_array().into_iter().flatten().filter_map(element).collect();
    page.now = now.iter().map(|(number, spot)| (*number, spot.line.clone())).collect();
    let mut spots = HashMap::new();
    for number in numbers {
        if spots.contains_key(number) {
            continue;
        }
        let told = page.told.get(number).ok_or_else(|| format!("not done: the page's list has no p{number}; {PAGE_IDS}"))?;
        let same = |(_, spot): &&(i64, Spot)| what(&spot.line) == what(told);
        let alike: Vec<usize> = now.iter().enumerate().filter(|(_, one)| same(one)).map(|(at, _)| at).collect();
        let at = match alike.as_slice() {
            [only] => *only,
            several => *several
                .iter()
                .find(|at| now[**at].0 == *number)
                .ok_or_else(|| format!("not done: p{number} {told} is no longer on the page as it was; {PAGE_IDS}"))?,
        };
        let spot = &mut now[at].1;
        spots.insert(*number, Spot { at: spot.at, line: spot.line.clone(), label: spot.label.clone() });
    }
    Ok(spots)
}

/// The window's control for each of the page's that is on screen. `view` is
/// the size of the page's view in its own pixels, `area` where it is on the
/// screen: between them are the display's scale and the page's zoom.
fn pair(numbers: &[i64], spots: &HashMap<i64, Spot>, controls: &[Listed], view: (f64, f64), area: &Rect) -> HashMap<i64, u32> {
    let scale = area.width() / view.0;
    let inside: Vec<&Listed> = controls.iter().filter(|control| area.gap_to(&control.rect) == 0.0 && !control.line.starts_with("Document")).collect();
    let mut found: HashMap<i64, u32> = HashMap::new();
    let mut taken: HashSet<u32> = HashSet::new();
    // The surest first, so that a guess never takes what is another's.
    for way in 0..4 {
        for number in numbers {
            let Some(spot) = spots.get(number).filter(|_| !found.contains_key(number)) else { continue };
            let (x, y) = (area.left + spot.at.0 * scale, area.top + spot.at.1 * scale);
            let place = Rect::at(x, y);
            let choice = inside
                .iter()
                .filter(|control| !taken.contains(&control.id))
                .filter_map(|control| {
                    let (cx, cy) = control.rect.center();
                    let (off, gap) = ((cx - x).hypot(cy - y), control.rect.gap_to(&place));
                    let (text, alike) = (control.line.starts_with("Text"), alike(&spot.label, &control.line));
                    let fits = match way {
                        // Right there, by its place and its name.
                        0 => off <= 12.0 * scale && alike && !text,
                        // Right there under another name: a picture's, a label's.
                        1 => off <= 12.0 * scale && !text,
                        // Around the place, or a part of the page's control.
                        2 => gap == 0.0 && alike,
                        _ => gap <= 60.0 * scale && alike,
                    };
                    fits.then_some((if way < 2 { off } else { gap + control.rect.width() * control.rect.height() / 1e6 }, control.id))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((_, id)) = choice {
                taken.insert(id);
                found.insert(*number, id);
            }
        }
    }
    found
}

/// Whether a page's label and the window's line name the same thing.
fn alike(label: &str, line: &str) -> bool {
    let plain = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let name = line.split_once('"').map_or("", |(_, rest)| rest.split("\" = ").next().unwrap_or(rest));
    let (label, name) = (plain(label), plain(name));
    label.chars().count() >= 2 && name.chars().count() >= 2 && (label.contains(&name) || name.contains(&label))
}

/// Put the window's ids in the place of the page's; an annotation whose
/// control was not found is left out.
fn rename(value: &mut Value, found: &HashMap<i64, u32>) {
    let lost = |item: &Value| wanted(item).iter().any(|number| !found.contains_key(number));
    match value {
        Value::Array(items) => {
            items.retain(|item| !lost(item));
            items.iter_mut().for_each(|item| rename(item, found));
        }
        Value::Object(fields) => {
            for (name, field) in fields.iter_mut() {
                match field.as_str().filter(|_| name.ends_with("element_id")).and_then(page_number) {
                    Some(number) => {
                        if let Some(id) = found.get(&number) {
                            *field = json!(format!("e{id}"));
                        }
                    }
                    None => rename(field, found),
                }
            }
        }
        _ => {}
    }
}

/// Where Chrome draws pages: the process and the area on screen of every page
/// in a window that shows this title; of all windows when none does.
fn views(title: &str) -> Vec<(u32, Rect)> {
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
        let found = unsafe { &mut *(found.0 as *mut Vec<Rect>) };
        let mut class = [0u16; 64];
        let length = unsafe { GetClassNameW(window, &mut class) }.max(0) as usize;
        let mut rect = RECT::default();
        if String::from_utf16_lossy(&class[..length]) == "Chrome_RenderWidgetHostHWND"
            && unsafe { IsWindowVisible(window) }.as_bool()
            && unsafe { GetWindowRect(window, &mut rect) }.is_ok()
            && rect.right > rect.left
            && rect.bottom > rect.top
        {
            found.push(Rect::new(f64::from(rect.left), f64::from(rect.top), f64::from(rect.right), f64::from(rect.bottom)));
        }
        BOOL(1)
    }
    let rows = crate::desktop_extra::window_rows().unwrap_or_default();
    let of = |named: bool| -> Vec<(u32, Rect)> {
        rows.iter()
            .filter(|row| !row.minimized && (!named || !title.is_empty() && row.title.starts_with(title)))
            .flat_map(|row| {
                let mut areas: Vec<Rect> = Vec::new();
                let _ = unsafe { EnumChildWindows(Some(HWND(row.id as usize as *mut _)), Some(each), LPARAM(&raw mut areas as isize)) };
                areas.into_iter().map(|area| (row.pid, area)).collect::<Vec<_>>()
            })
            .collect()
    };
    let named = of(true);
    if named.is_empty() { of(false) } else { named }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(id: u32, line: &str, x: f64, y: f64, width: f64, height: f64) -> Listed {
        Listed { id, line: line.into(), rect: Rect::sized(x, y, width, height) }
    }

    fn page(lines: &str) -> Page {
        Page::read(5, lines).unwrap()
    }

    #[test]
    fn the_pages_ids_are_found_wherever_a_call_names_them() {
        let drawn = json!({ "annotations": [{ "element_id": "p4" }, { "element_id": "e9" }, { "element_id": "e1", "to_element_id": "[P6]" }, { "text": "p7" }] });
        assert_eq!(wanted(&drawn), [4, 6]);
        assert_eq!(wanted(&json!({ "element_id": "p12" })), [12]);
        let mut args = drawn;
        rename(&mut args, &HashMap::from([(4, 31)]));
        assert_eq!(args["annotations"], json!([{ "element_id": "e31" }, { "element_id": "e9" }, { "text": "p7" }]), "what was not found is not drawn");
    }

    // The appearance settings of claude.ai: switches in one column, two
    // drop-downs that both say "Sistema", and more below the panel's edge.
    #[test]
    fn a_pages_control_is_the_windows_control_at_its_place() {
        // The view is 1000 by 500 of the page's pixels, drawn at 150 %.
        let area = Rect::sized(-1500.0, 200.0, 1500.0, 750.0);
        let on_screen = |x: f64, y: f64| (-1500.0 + x * 1.5, 200.0 + y * 1.5);
        let at = |id: u32, line: &str, x: f64, y: f64, width: f64, height: f64| {
            let (x, y) = on_screen(x - width / 2.0, y - height / 2.0);
            control(id, line, x, y, width * 1.5, height * 1.5)
        };
        let controls = [
            control(1, "Button \"Sistema\"", -1450.0, 20.0, 60.0, 30.0),
            at(2, "Document \"Claude\"", 500.0, 250.0, 1000.0, 500.0),
            at(3, "Button \"Contrasto\"", 800.0, 100.0, 90.0, 30.0),
            at(4, "Text \"Sistema\"", 790.0, 100.0, 50.0, 20.0),
            at(5, "Button \"Sistema\"", 800.0, 150.0, 90.0, 30.0),
            at(6, "Button \"Suoni\"", 820.0, 200.0, 40.0, 22.0),
            at(7, "Text \"Impostazioni\"", 120.0, 300.0, 90.0, 20.0),
        ];
        let spot = |label: &str, x: f64, y: f64| Spot { at: (x, y), line: format!("button \"{label}\""), label: label.into() };
        let spots = HashMap::from([
            (10, spot("Sistema", 800.0, 100.0)),
            (11, spot("Sistema", 800.0, 150.0)),
            (12, spot("", 820.0, 200.0)),
            (13, spot("Impostazioni Ctrl ,", 150.0, 300.0)),
            (14, spot("Sistema", 800.0, 470.0)),
        ]);
        let found = pair(&[10, 11, 12, 13, 14], &spots, &controls, (1000.0, 500.0), &area);
        assert_eq!(found, HashMap::from([(10, 3), (11, 5), (12, 6), (13, 7)]), "the last one is scrolled out of its panel");
        // At another zoom the same numbers are other places.
        assert!(pair(&[12], &spots, &controls, (2000.0, 1000.0), &area).is_empty());
    }

    #[test]
    fn a_page_that_moved_on_is_noticed() {
        let mut told = page("Claude  [https://claude.ai/]\n  [p1] button \"Generale\"\n  [p2] button \"Suoni\" (checked)\n  [p3] a \"Altro\"\n  [p4] a \"Altro\"  (scrolled out of view)");
        let row = |i: i64, tag: &str, label: &str| json!({ "i": i, "tag": tag, "label": label, "x": i, "y": 0 });
        // Something new came first, and everything moved down by one.
        let now = json!({ "elements": [row(1, "button", "Novità"), row(2, "button", "Generale"), row(3, "button", "Suoni"), row(4, "a", "Altro"), row(5, "a", "Altro")] });
        let found = spots(&now, &[1, 2], &mut told).unwrap();
        assert_eq!((found[&1].at.0, found[&2].at.0), (2.0, 3.0), "by what they are");
        assert!(told.moved(1) && told.moved(2) && !told.moved(4) && !told.moved(99));
        // Which of two alike is meant can only be told by its number.
        assert_eq!(spots(&now, &[4], &mut told).unwrap()[&4].at.0, 4.0);
        for lost in [3, 50] {
            assert!(spots(&now, &[lost], &mut told).err().unwrap().contains(PAGE_IDS));
        }
        assert!(Page::read(5, "scrolled down").is_none());
    }

    #[test]
    fn names_are_compared_by_their_letters() {
        assert!(alike("Predefinito · Anthropic Sans", "Button \"Predefinito · Anthropic Sans\""));
        assert!(alike("⚙ Impostazioni Ctrl + ,", "MenuItem \"Impostazioni\""));
        assert!(!alike("Sistema", "Button \"Chiaro\"") && !alike("", "Button \"Chiaro\"") && !alike("Suoni", "Button"));
    }
}
