//! What the voice assistant can do on the computer: a short list of the
//! server's own tools, described briefly (a voice model is slowed by the full
//! 61), and the thread that runs them. Every call goes through `call_tool`,
//! so the user's app and site rules and the Escape stop hold here too.

use std::collections::HashSet;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use image::RgbaImage;
use serde_json::{Map, Value, json};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId};

use super::asked::Asked as Wanted;
use super::cover::{self, Cover};
use super::gemini::Call;
use super::marks::{self, Listed, PAGE_IDS, Page, listed, page_number};
use super::reach::{AtTheEnd, LettingGo, Reach, SESSION};
use super::spoken::Spoken;
use super::{eyes, lock};
use crate::annotate::Rect;
use crate::browser::BrowserBridge;
use crate::platform::Point;
use crate::platform::windows::WindowsDesktop;
use crate::capture::CaptureFrame;

/// A tool as the model is told of it.
pub struct Hand {
    pub name: &'static str,
    about: &'static str,
    /// Name, kind and description; a kind that ends in `!` is required.
    params: &'static [(&'static str, &'static str, &'static str)],
    /// Whether it changes anything, and so is left out of a look-only session.
    acts: bool,
    /// Whether the reply should carry the app's or the page's new state.
    state: bool,
}

const ELEMENT: (&str, &str, &str) = ("element_id", "string", "Element id such as e12, from the latest get_app_state or state of the app. Not a page's p12");
/// Marking something takes a page's ids too (`marks`).
const MARKED: (&str, &str, &str) =
    ("element_id", "string", "Id of the thing: e12 from the latest get_app_state, or a page's p12 from its latest list");
const X: (&str, &str, &str) =
    ("x", "number", "Only for what the app's reading does not list, instead of an element_id: position in the video image, 0 (left) to 1000 (right)");
const Y: (&str, &str, &str) = ("y", "number", "0 (top) to 1000 (bottom)");
const INDEX: (&str, &str, &str) = ("index", "string!", "The control's id on the page, such as p12, from the page's latest list");
const TAB: (&str, &str, &str) = ("tab_id", "integer!", "Tab id");

const HANDS: &[Hand] = &[
    Hand {
        name: "get_app_state",
        about: "Read an app's window: its controls and text, with the element ids the other tools take. Do this before acting. Each read replaces all earlier ids.",
        params: &[
            ("app", "string!", "App name, or \"frontmost\" for the app in front of the person"),
            ("query", "string", "List only elements whose name or value contains this"),
        ],
        acts: false,
        state: false,
    },
    Hand { name: "list_apps", about: "List the running apps.", params: &[], acts: false, state: false },
    Hand { name: "list_windows", about: "List the open windows.", params: &[], acts: false, state: false },
    Hand {
        name: "launch_app",
        about: "Open or focus an app, including Chrome itself, and read its window. Use browser_open_tab only for a URL, a search or a new tab.",
        params: &[("app", "string!", "App name"), ("open", "strings", "Files to open in it")],
        acts: true,
        state: true,
    },
    Hand {
        name: "activate_app",
        about: "Bring a running app to the front.",
        params: &[("app", "string!", "App name")],
        acts: true,
        state: false,
    },
    Hand {
        name: "set_window",
        about: "Minimize, maximize, restore or close one window. To minimize them all, use show_desktop.",
        params: &[
            ("window_id", "integer!", "The number after w in list_windows"),
            ("state", "string", "minimize, maximize, normal (restore) or close"),
        ],
        acts: true,
        state: false,
    },
    Hand {
        name: "click",
        about: "Click a control. By its name this needs no get_app_state first.",
        params: &[
            ("name", "string", "The control's name as it is written on screen, in the window in front, instead of an element_id"),
            ELEMENT,
            X,
            Y,
            ("times", "integer", "Press it this many times: 3 on a + button adds three. Use this for more than one press, in a single call, not several calls"),
            ("click_count", "integer", "2 for a double click, nothing else"),
        ],
        acts: true,
        state: true,
    },
    Hand {
        name: "right_click",
        about: "Right-click a control, to open its context menu.",
        params: &[ELEMENT, X, Y],
        acts: true,
        state: true,
    },
    Hand {
        name: "type_text",
        about: "Type text into a field, or where the keyboard focus is.",
        params: &[("text", "string!", "What to type"), ELEMENT, ("app", "string", "App the keys go to, without an element_id")],
        acts: true,
        state: true,
    },
    Hand {
        name: "set_value",
        about: "Replace a field's whole value.",
        params: &[("element_id", "string!", "Element id"), ("value", "string!", "The new value")],
        acts: true,
        state: true,
    },
    Hand {
        name: "press_key",
        about: "Press a key or a shortcut, such as key s with modifiers [ctrl].",
        params: &[
            ("key", "string!", "Key name: return, tab, escape, down, a, f5"),
            ("modifiers", "strings", "ctrl, shift, alt, win"),
            ("app", "string", "App the key goes to"),
        ],
        acts: true,
        state: true,
    },
    Hand {
        name: "scroll",
        about: "Scroll. With only a direction it scrolls the page in the middle of the window in front, which is nearly always what is meant. For a side list or another pane give one of the entries in it as element_id. It answers whether anything moved.",
        params: &[
            ("direction", "string", "up, down, left or right"),
            ("amount", "integer", "Notches: 5 is about half a screen, 10 a whole one"),
            ELEMENT,
            X,
            Y,
        ],
        acts: true,
        state: true,
    },
    Hand {
        name: "drag",
        about: "Drag from one place to another.",
        params: &[
            ("from_element_id", "string", "Where to start"),
            ("to_element_id", "string", "Where to drop"),
            ("from_x", "number", "0 to 1000 in the video image, without an element"),
            ("from_y", "number", "0 to 1000"),
            ("to_x", "number", "0 to 1000"),
            ("to_y", "number", "0 to 1000"),
        ],
        acts: true,
        state: true,
    },
    Hand {
        name: "perform_action",
        about: "Run a control's own action.",
        params: &[
            ("element_id", "string!", "Element id"),
            ("action", "string!", "press, expand, collapse, toggle, select, increment, decrement or scroll_into_view"),
        ],
        acts: true,
        state: true,
    },
    Hand {
        name: "invoke_menu",
        about: "Choose from an app's menu bar.",
        params: &[("app", "string!", "App name"), ("path", "strings!", "Menu path, such as File, Export")],
        acts: true,
        state: true,
    },
    Hand {
        name: "wait_for",
        about: "Wait until an element appears in an app, or is gone.",
        params: &[
            ("app", "string!", "App name"),
            ("query", "string!", "Text of the element"),
            ("state", "string", "appear or gone"),
        ],
        acts: false,
        state: false,
    },
    Hand {
        name: "point_at",
        about: "Show the person where one thing is: your pointer goes there for a few seconds, with a short caption. It presses nothing and draws nothing: for an annotation, a mark, a circle or an arrow use annotate.",
        params: &[MARKED, X, Y, ("label", "string", "Caption of a few words, in the person's language")],
        acts: false,
        state: false,
    },
    Hand {
        name: "annotate",
        about: "Draw on the person's screen, on one thing or up to 20 in one call: outlines, circles and arrows, each with a caption that explains it. This is what they mean by an annotation, a mark or a circle, also on a single thing. The drawings stay until cleared or until their page scrolls.",
        params: &[
            ("annotations", "annotations", "What to draw"),
            ("clear", "strings", "Remove earlier ones first: [\"all\"]"),
        ],
        acts: false,
        state: false,
    },
    Hand {
        name: "browser_list_tabs",
        about: "List the tabs of the person's Chrome, with their ids.",
        params: &[("all", "boolean", "true for the person's own tabs too")],
        acts: false,
        state: false,
    },
    Hand {
        name: "browser_use_tab",
        about: "Take over one of the person's Chrome tabs, to read and act in it.",
        params: &[TAB],
        acts: true,
        state: false,
    },
    Hand {
        name: "browser_open_tab",
        about: "Open a URL or new tab in Chrome. Starts Chrome if needed. Set show=true to bring it to the front in this same call.",
        params: &[("url", "string", "Address"), ("show", "boolean", "True when asked to open or show it to the person")],
        acts: true,
        state: false,
    },
    Hand {
        name: "browser_navigate",
        about: "Go to a web address in a tab.",
        params: &[TAB, ("url", "string!", "Address")],
        acts: true,
        state: true,
    },
    Hand {
        name: "browser_snapshot",
        about: "List the controls of a tab's page, with ids such as p12, for the browser tools, point_at and annotate.",
        params: &[TAB, ("query", "string", "List only controls that contain this")],
        acts: false,
        state: false,
    },
    Hand {
        name: "browser_read",
        about: "Read the text of a tab's page.",
        params: &[TAB, ("query", "string", "Keep only lines that contain this")],
        acts: false,
        state: false,
    },
    Hand {
        name: "browser_click",
        about: "Click a control of a tab's page.",
        params: &[TAB, INDEX],
        acts: true,
        state: true,
    },
    Hand {
        name: "browser_fill",
        about: "Replace a field's value in a tab's page.",
        params: &[TAB, INDEX, ("text", "string!", "The new value")],
        acts: true,
        state: true,
    },
    Hand {
        name: "browser_press_key",
        about: "Press a key in a tab.",
        params: &[TAB, ("key", "string!", "Key name"), ("modifiers", "strings", "ctrl, shift, alt")],
        acts: true,
        state: true,
    },
    Hand {
        name: "browser_scroll",
        about: "Scroll a page. For a normal scroll use direction alone. Omit to unless explicitly asked for the beginning or end.",
        params: &[TAB, ("direction", "string", "up or down"), ("to", "string", "Only for a jump to the very top or bottom, instead of direction")],
        acts: true,
        state: true,
    },
    Hand {
        name: "browser_release_tab",
        about: "Give a tab back to the person when you are done with it.",
        params: &[TAB],
        acts: true,
        state: false,
    },
];

/// Minimizing everything is one thing to a person, so it is one call here: it
/// is the voice assistant's own, not among the server's tools. Without it the
/// assistant told people that Windows does not allow it.
const SHOW_DESKTOP: Hand = Hand {
    name: "show_desktop",
    about: "Show the desktop: minimize every open window at once. With restore true, put them back as they were.",
    params: &[("restore", "boolean", "true to bring the minimized windows back")],
    acts: true,
    state: false,
};

/// The server's browser_select_tab leaves the person on their own tab unless
/// it is forced, and refuses their tabs: right for an agent that works in the
/// background, wrong for someone who asked to be shown a page. Without this
/// the assistant said it had changed tab, and Chrome stayed where it was.
const SHOW_TAB: Hand = Hand {
    name: "browser_show_tab",
    about: "Bring a Chrome tab, yours or the person's, in front of them. This is how you change tab, in this one call: name the tab by its position or by its title, without listing the tabs first.",
    params: &[
        ("position", "integer", "Counted from the left in the window in front: 1 is the first tab, 2 the second, -1 the last"),
        ("title", "string", "Instead: part of the tab's title or address, such as Claude"),
        ("tab_id", "integer", "Instead: its id, where you have it already"),
    ],
    acts: true,
    state: false,
};

/// The server's browser_close_tab hands a person's tab back instead of closing
/// it: right for an agent, wrong for someone who asked for just that. Without
/// this the assistant said three times that it had closed them.
const CLOSE_TABS: Hand = Hand {
    name: "browser_close_tabs",
    about: "Close Chrome tabs, yours or the person's, in one call: either the ones in tab_ids, or, for \"close all but this one\", every other tab of the window with except_tab_ids. Ids come from browser_list_tabs with all true, which lists the tabs from left to right. The answer says what was closed and what is still open.",
    params: &[
        ("tab_ids", "integers", "The tabs to close. Leave except_tab_ids out then"),
        ("except_tab_ids", "integers", "Instead of tab_ids: the tabs to keep"),
    ],
    acts: true,
    state: false,
};

/// The two tools the session answers itself to go through a program part by
/// part (`tour`).
pub const START_TOUR: Hand = Hand {
    name: "start_tour",
    about: "Call this first when the person wants a whole program, extension or site explained, or shown around, step by step, or how something is done tried out and explained: anything with more than the one screen in front of them. It has you go on from part to part by yourself, so they never have to say \"go on\". Call it again to add parts you find on the way.",
    params: &[
        ("parts", "strings", "In order, every tab, section, panel or toolbar to explain, by its name on screen, one name in each entry"),
        ("try_out", "strings", "What is then done for real: whenever they ask for a test, a trial or an example, or to learn how to use it. One step in each entry, such as: choose the method, fill in the address, press Send, open Headers of the response"),
    ],
    acts: true,
    state: false,
};
const END_TOUR: Hand = Hand {
    name: "end_tour",
    about: "Stop the tour, when the person wants it to stop or wants something else.",
    params: &[],
    acts: true,
    state: false,
};

/// Whether the session answers this call: it is about the conversation, and
/// not about the computer.
pub fn of_the_session(call: &Call) -> bool {
    [END_SESSION, START_TOUR.name, END_TOUR.name].contains(&call.name.as_str())
}

/// What follows the drawings where no tour is on: it explained one screen of
/// a program, and took that for all of it.
const ONE_SCREEN: &str = "\n\nIf they asked to have a whole program or several sections explained, this is only one of them: call \
start_tour now with all of them. If they asked only about what is on screen, explain it and that is all.";

/// What follows a reading on a tour: it read a section, and then said nothing.
const NOW_EXPLAIN: &str = "\n\nGo on with this part now: open it if it is not open yet, annotate what is in it, and explain that aloud.";

/// Close tabs, and have an extension from before this could be done named as
/// what is wrong: the assistant would try again and again.
pub fn close_tabs(args: &Value, close: impl FnOnce(&Value) -> Result<String, String>) -> Result<String, String> {
    let (mut these, mut keep) = (args["tab_ids"].clone(), args["except_tab_ids"].clone());
    // The model likes to give both, the tabs to close and the one to keep,
    // which the extension refuses: then the first list is what is meant.
    if let (Some(close), Some(kept)) = (these.as_array_mut(), keep.as_array())
        && !close.is_empty()
    {
        close.retain(|tab| !kept.contains(tab));
        if close.is_empty() {
            return Err("nothing was closed: every tab in tab_ids is also in except_tab_ids".into());
        }
        keep = Value::Null;
    }
    // Under the name its own tabs were opened with: without it they counted as
    // another agent's, and the three it had just opened could not be closed.
    close(&json!({ "tab_ids": these, "except_tab_ids": keep, "session_id": SESSION })).map_err(|error| {
        if error.contains("unknown command") {
            "error: no tab was closed. The Leadhand extension in Chrome is an older one that cannot do it: the person has \
to press the reload arrow on it once, at chrome://extensions. Tell them so, and do not try another way"
                .to_string()
        } else {
            format!("error: {error}")
        }
    })
}

/// A tab found by what the person called it.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub id: i64,
    title: String,
    /// Its place in its window from the left, 1 for the first, and how many
    /// tabs that window has.
    place: (usize, usize),
}

/// The tab that is meant, among `tabs` as the extension lists them: window by
/// window, from left to right. Asked for the first tab, the assistant had to
/// list them and then show one, said that it was doing it, and stopped after
/// the list. `front` is the title of the Chrome window in front.
pub fn find_tab(args: &Value, tabs: &[Value], front: Option<&str>) -> Result<Found, String> {
    let window = |tab: &Value| tab["windowId"].as_i64();
    let title = |tab: &Value| tab["title"].as_str().unwrap_or_default().to_string();
    let shows = |tab: &&Value| tab["active"] == true && front.is_some_and(|front| !title(tab).is_empty() && front.starts_with(&title(tab)));
    let in_front = tabs.iter().find(shows).or(tabs.first()).and_then(window);
    let found = |tab: &Value| {
        let row: Vec<&Value> = tabs.iter().filter(|other| window(other) == window(tab)).collect();
        let at = row.iter().position(|other| other["tabId"] == tab["tabId"]).unwrap_or(0) + 1;
        Found { id: tab["tabId"].as_i64().unwrap_or(-1), title: title(tab), place: (at, row.len()) }
    };
    let row: Vec<&Value> = tabs.iter().filter(|tab| window(tab) == in_front).collect();
    if let Some(id) = args["tab_id"].as_i64() {
        return tabs.iter().find(|tab| tab["tabId"] == id).map(found).ok_or(format!("no tab has the id {id}: name it by position or title"));
    }
    if let Some(position) = args["position"].as_i64() {
        let index = if position < 0 { row.len() as i64 + position } else { position - 1 };
        let tab = usize::try_from(index).ok().and_then(|index| row.get(index));
        return tab.map(|tab| found(tab)).ok_or(format!("there is no tab {position}: the window in front has {}", row.len()));
    }
    let wanted = args["title"].as_str().unwrap_or_default().trim().to_lowercase();
    if wanted.is_empty() {
        return Err("say which tab: position, title or tab_id".into());
    }
    let named = |tab: &&&Value| title(tab).to_lowercase().contains(&wanted);
    let there = |tab: &&&Value| tab["url"].as_str().is_some_and(|url| url.to_lowercase().contains(&wanted));
    let all: Vec<&Value> = tabs.iter().collect();
    // The window in front first, and a title before an address.
    for choices in [
        row.iter().filter(named).collect::<Vec<_>>(),
        all.iter().filter(named).collect(),
        row.iter().filter(there).collect(),
        all.iter().filter(there).collect(),
    ] {
        match choices.as_slice() {
            [] => {}
            [tab] => return Ok(found(tab)),
            several => {
                let list: Vec<String> = several.iter().map(|tab| found(tab)).map(|tab| format!("position {} \"{}\"", tab.place.0, tab.title)).collect();
                return Err(format!("several tabs match \"{wanted}\": {}. Give the position of the one that is meant", list.join(", ")));
            }
        }
    }
    let list: Vec<String> = row.iter().enumerate().map(|(at, tab)| format!("{} \"{}\"", at + 1, title(tab))).collect();
    Err(format!("no tab matches \"{wanted}\". Those of the window in front, by position: {}", list.join(", ")))
}

/// Show the tab at a place through its button in Chrome's tab strip: the
/// extension may not take over Chrome's own pages, such as a new tab. None
/// where the strip does not list what the extension does. `chrome` is its
/// process id: by name, a second Chrome would make it ambiguous.
fn press_tab(found: &Found, chrome: u32, mut tool: impl FnMut(&str, Value) -> Result<String, String>) -> Option<Result<String, String>> {
    let state = tool("get_app_state", json!({ "app": chrome.to_string(), "query": "TabItem" })).ok()?;
    let start: String = found.title.chars().take(30).collect();
    let tabs: Vec<(&str, &str)> = state
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix('[')?.split_once("] "))
        .filter(|(_, control)| control.starts_with("TabItem "))
        .collect();
    let (id, control) = tabs.get(found.place.0 - 1).filter(|_| tabs.len() == found.place.1)?;
    if !control.contains(&start) {
        return None;
    }
    let pressed = tool("click", json!({ "element_id": id })).and_then(|_| tool("activate_app", json!({ "app": chrome.to_string() })));
    Some(pressed.map(|_| String::new()))
}

/// Put a tab in front, through the server's own `tool`s. One of the person's
/// is taken for the moment it takes, then given back.
fn show_tab(tab: i64, mut tool: impl FnMut(&str, Value) -> Result<String, String>) -> Result<String, String> {
    let select = |tool: &mut dyn FnMut(&str, Value) -> Result<String, String>| {
        let said = tool("browser_select_tab", json!({ "tab_id": tab, "bring_to_front": true }))?;
        if said.contains("NOT brought to front") { Err(said) } else { Ok(format!("the person now has tab {tab} in front")) }
    };
    match select(&mut tool) {
        Err(error) if error.contains(super::reach::NOT_OURS) => {}
        done => return done,
    }
    tool("browser_use_tab", json!({ "tab_id": tab })).map_err(|error| {
        format!("{error}. To show it, read Google Chrome with get_app_state, query TabItem, and click the tab there")
    })?;
    let done = select(&mut tool);
    let _ = tool("browser_release_tab", json!({ "tab_id": tab }));
    done
}

/// Open an app, and have one that was open already come to the front: told
/// only that Chrome was running, the assistant said that the person was
/// looking at it. `args` ask for the new state where it is wanted.
fn launch(args: Value, mut tool: impl FnMut(&str, Value) -> Result<String, String>) -> Result<String, String> {
    let state = args["return_state"].as_bool() == Some(true);
    let said = tool("launch_app", args)?;
    let line = said.lines().next().unwrap_or_default();
    let Some((name, rest)) = line.split_once(" is already running (pid ") else { return Ok(said) };
    let pid = rest.split(')').next().unwrap_or_default();
    tool("activate_app", json!({ "app": pid }))
        .map_err(|error| format!("{name} was open already, but it could NOT be brought to the front: {error}"))?;
    let mut text = format!("{name} was open already (pid {pid}); it is in front of the person now");
    if state && let Ok(now) = tool("get_app_state", json!({ "app": pid })) {
        text.push_str(&format!("\n\n{now}"));
    }
    Ok(text)
}

/// Presses of one control asked for together. The model asks for three either
/// as three clicks or as one with `times` 3, and at times as both at once:
/// three tabs became five. Of clicks on the same control in a row, one of
/// which names a number that covers them all, the last makes that many, and
/// the ids of the others are returned: they are counted in it.
pub fn count_together(calls: &mut [Call]) -> HashSet<String> {
    let number = |call: &Call| {
        let count = call.args["click_count"].as_i64().unwrap_or(1);
        call.args["times"].as_i64().unwrap_or(1).max(if count > 2 { count } else { 1 })
    };
    let target = |call: &Call| ["name", "element_id", "x", "y"].map(|key| call.args[key].clone());
    let mut counted = HashSet::new();
    let row = |a: &Call, b: &Call| a.name == "click" && b.name == "click" && target(a) == target(b);
    for presses in calls.chunk_by_mut(row) {
        let most = presses.iter().map(number).max().unwrap_or(1);
        let Some((last, others)) = presses.split_last_mut().filter(|(_, others)| !others.is_empty()) else { continue };
        if most > others.len() as i64 {
            last.args["times"] = json!(most);
            counted.extend(others.iter().map(|call| call.id.clone()));
        }
    }
    counted
}

/// One line on a call for the terminal: what was asked and how it went, but
/// not what was typed.
pub fn trace(call: &Call, outcome: &Result<String, String>) -> String {
    let marked = |one: &Value| match (&one["element_id"], &one["x"], &one["y"]) {
        (Value::String(id), ..) => id.clone(),
        (_, Value::Number(x), Value::Number(y)) => format!("({x}, {y})"),
        _ => "?".to_string(),
    };
    let mut asked: String = call
        .args
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| !matches!(name.as_str(), "text" | "value" | "annotations"))
        .map(|(name, value)| format!(" {name}={value}"))
        .collect();
    // What they say is left out, not what they are on.
    if let Some(all) = call.args["annotations"].as_array() {
        asked.push_str(&format!(" on {}", all.iter().map(marked).collect::<Vec<_>>().join(" ")));
    }
    let (mark, said) = match outcome {
        Ok(said) => ("", said),
        Err(error) => ("FAILED: ", error),
    };
    let short = |text: &str, most: usize| {
        let line = text.lines().next().unwrap_or_default();
        if line.chars().count() > most { format!("{}…", line.chars().take(most).collect::<String>()) } else { line.to_string() }
    };
    format!("  [{}{} → {mark}{}]", call.name, short(&asked, 120), short(said, 160))
}

/// What follows a list of tabs.
pub const LISTED: &str = "\n\nThis only lists them; nothing has changed yet. If the person asked for something to be done with a tab, call \
that tool now.";

/// What comes before a scroll's answer: "scorri in giù" was done twice.
/// Looking for something further down takes several, so it is not refused.
pub const SCROLLED: &str = "done: if they asked only to scroll, this was it, so tell them and do not scroll again.\n";

/// The most presses one call may ask for.
const MOST_TIMES: i64 = 20;

/// Click as many `times` as asked. Each press is a click of its own, which
/// finds the control where it is by then: asked for three tabs with Chrome's +
/// button, the assistant asked for one triple click, whose second and third
/// landed where the button had been, and said that there were three. A count
/// above a double click means the same.
pub fn click(mut args: Value, mut one: impl FnMut(Value) -> Result<String, String>) -> Result<String, String> {
    let count = args["click_count"].as_i64().unwrap_or(1);
    let times = args["times"].as_i64().unwrap_or(1).max(if count > 2 { count } else { 1 });
    if let Some(fields) = args.as_object_mut() {
        fields.remove("times");
        if count > 2 {
            fields.remove("click_count");
        }
    }
    if times > MOST_TIMES {
        return Err(format!("nothing was pressed: at most {MOST_TIMES} times in one call"));
    }
    let mut early = args.clone();
    if let Some(fields) = early.as_object_mut() {
        fields.remove("return_state");
    }
    for done in 1..times {
        one(early.clone()).map_err(|error| format!("pressed {} of {times} times, then: {error}", done - 1))?;
    }
    let last = one(args).map_err(|error| if times > 1 { format!("pressed {} of {times} times, then: {error}", times - 1) } else { error })?;
    Ok(if times > 1 { format!("pressed {times} times, which is all of them: do not press it again for this. The last: {last}") } else { last })
}

/// The Chrome window nearest the front: its title and process id.
fn chrome_in_front() -> Option<(String, u32)> {
    let rows = crate::desktop_extra::window_rows().ok()?;
    rows.into_iter().find(|row| row.app.contains("Chrome") && !row.minimized).map(|row| (row.title, row.pid))
}

/// How long a Chrome that was just started has to answer.
const CHROME_WITHIN: Duration = Duration::from_secs(12);

/// Open a tab, starting Chrome first when it is closed. The assistant used to
/// be told to start it, then that it was not connected yet, and tried until
/// the person had several windows.
fn open_tab(args: &Value, mut tool: impl FnMut(&str, Value) -> Result<String, String>) -> Result<String, String> {
    let unreachable = |answer: &Result<String, String>| answer.as_ref().is_err_and(|error| error.contains("could not reach Chrome"));
    let mut answer = tool("browser_open_tab", args.clone());
    if unreachable(&answer) {
        // Says it is running already when it is.
        tool("launch_app", json!({ "app": "Google Chrome" }))?;
        let until = Instant::now() + CHROME_WITHIN;
        while unreachable(&answer) && Instant::now() < until && !crate::user_stop::stopped() {
            thread::sleep(Duration::from_millis(80));
            answer = tool("browser_open_tab", args.clone());
        }
    }
    answer
}

/// Select only the id supplied by the bridge. Never infer it from a page's
/// title or URL. Selection goes through the foreground and stop checks.
fn open_and_show(args: &Value, shown: &Mutex<HashSet<i64>>, mut tool: impl FnMut(&str, Value) -> Result<String, String>) -> Result<String, String> {
    let opened = open_tab(args, &mut tool)?;
    if args["show"] != true {
        return Ok(opened);
    }
    let id = opened.strip_prefix("tab_id=").and_then(|s| s.split_once(' ')).and_then(|(id, _)| id.parse::<u32>().ok());
    let Some(id) = id else {
        return Ok(format!("{opened}. Opened in the background. Use browser_show_tab to show it."));
    };
    match tool("browser_select_tab", json!({"tab_id":id, "bring_to_front":true})) {
        Ok(result) if result.contains("is reported active by Chrome and its window was brought to front") => {
            lock(shown).insert(i64::from(id));
            Ok(format!("{opened}. Already shown in front. Do not open or select it again."))
        }
        Ok(reason) | Err(reason) => Ok(format!("{opened}. Opened but NOT shown: {reason}. Do not open another tab.")),
    }
}

fn hands(look_only: bool, browser: bool) -> impl Iterator<Item = &'static Hand> {
    HANDS.iter().filter(move |hand| !(look_only && hand.acts) && (browser || !hand.name.starts_with("browser_")))
}

/// The tools as the model's function declarations.
pub fn declarations(look_only: bool) -> Vec<Value> {
    let mut declared: Vec<Value> = hands(look_only, crate::tools::browser_control_enabled()).map(declaration).collect();
    if !look_only {
        declared.push(declaration(&SHOW_DESKTOP));
        declared.push(declaration(&START_TOUR));
        declared.push(declaration(&END_TOUR));
        if crate::tools::browser_control_enabled() {
            declared.push(declaration(&SHOW_TAB));
            declared.push(declaration(&CLOSE_TABS));
        }
    }
    declared.push(json!({
        "name": END_SESSION,
        "description": "Close yourself: end this voice session and take your indicator off the screen. Use it when the person asks to close, quit or turn off Leadhand (you), or says goodbye to you. It closes no other app.",
        "behavior": "NON_BLOCKING"
    }));
    declared
}

/// Answered by the session too.
pub const END_SESSION: &str = "end_session";

fn declaration(hand: &Hand) -> Value {
    // NON_BLOCKING: the assistant goes on listening and talking meanwhile.
    let mut declared = json!({ "name": hand.name, "description": hand.about, "behavior": "NON_BLOCKING" });
    if hand.params.is_empty() {
        return declared;
    }
    let mut properties = Map::new();
    let mut required = Vec::new();
    for (name, kind, about) in hand.params {
        let plain = kind.trim_end_matches('!');
        if plain != *kind {
            required.push(*name);
        }
        let mut property = match plain {
            "strings" => json!({ "type": "ARRAY", "items": { "type": "STRING" } }),
            "integers" => json!({ "type": "ARRAY", "items": { "type": "INTEGER" } }),
            "annotations" => json!({ "type": "ARRAY", "items": annotation() }),
            other => json!({ "type": other.to_ascii_uppercase() }),
        };
        property["description"] = json!(about);
        properties.insert((*name).to_string(), property);
    }
    declared["parameters"] = json!({ "type": "OBJECT", "properties": properties });
    if !required.is_empty() {
        declared["parameters"]["required"] = json!(required);
    }
    declared
}

fn annotation() -> Value {
    let field = |kind: &str, about: &str| json!({ "type": kind, "description": about });
    json!({
        "type": "OBJECT",
        "properties": {
            "kind": field("STRING", "highlight (outline), circle (small controls), arrow, badge (a number) or caption"),
            "element_id": field("STRING", "What it marks: e12 of the window or p12 of a page, from the latest list"),
            "to_element_id": field("STRING", "For an arrow: what it points at"),
            "x": field("NUMBER", "Only for a single thing that no list has, instead of an element_id: 0 to 1000 in the video image"),
            "y": field("NUMBER", "0 to 1000"),
            "text": field("STRING", "Caption, in the person's language: what the thing does or changes, in one plain sentence, not just its name"),
            "color": field("STRING", "Colour name")
        },
        "required": ["kind"]
    })
}

/// The arguments as the tool takes them: positions in the video image become
/// screen coordinates, and the new state is asked for where the tool has one.
fn prepare(call: &Call, frame: Option<CaptureFrame>, last: bool) -> Result<Value, String> {
    let hand = HANDS.iter().find(|hand| hand.name == call.name).ok_or_else(|| format!("there is no tool '{}'", call.name))?;
    let mut args = call.args.clone();
    if call.name == "browser_scroll" && args["direction"].is_string() {
        // A direction is a relative scroll. A simultaneous jump would
        // override it in the extension, even in the opposite direction.
        args.as_object_mut().unwrap().remove("to");
    }
    own_ids(&call.name, &mut args)?;
    place(&mut args, frame)?;
    if hand.state && last {
        args["return_state"] = json!(true);
    }
    Ok(args)
}

/// The page's controls and the window's are numbered apart, [4] and [e4], and
/// the model took one for the other: for \"Aspetto\" on a page it pressed
/// Chrome's own fourth button. To it, a page's are p4. `tool` is who gets
/// them: to mark a thing, either will do.
pub fn own_ids(tool: &str, value: &mut Value) -> Result<(), String> {
    match value {
        Value::Array(items) => items.iter_mut().try_for_each(|item| own_ids(tool, item)),
        Value::Object(fields) => fields.iter_mut().try_for_each(|(name, field)| {
            let Some(id) = field.as_str().map(|id| id.trim().trim_matches(['[', ']']).to_lowercase()) else { return own_ids(tool, field) };
            if name == "index" {
                let number = id.strip_prefix('p').unwrap_or(&id).parse::<i64>();
                *field = json!(number.map_err(|_| format!("not done: {id} is no control of the page; {PAGE_IDS}"))?);
            } else if name.ends_with("element_id") && page_number(&id).is_some() && !marks_things(tool) {
                return Err(format!("not done: {id} is an id of the page, for the browser tools; {WINDOW_IDS}"));
            }
            Ok(())
        }),
        _ => Ok(()),
    }
}

fn marks_things(tool: &str) -> bool {
    matches!(tool, "annotate" | "point_at")
}

const WINDOW_IDS: &str = "here an element_id of the window is needed, which starts with e, from get_app_state";

/// The page's controls in a browser tool's answer, numbered p4 instead of 4.
fn page_ids(text: &str) -> String {
    let mark = |line: &str| {
        let digits = line.strip_prefix("  [")?.split_once("] ")?;
        digits.0.parse::<u32>().ok()?;
        Some(format!("  [p{}] {}", digits.0, digits.1))
    };
    let lines: Vec<String> = text.lines().map(|line| mark(line).unwrap_or_else(|| line.to_string())).collect();
    lines.join("\n")
}

/// What to read again after a call that failed for old or mistaken ids: left
/// to itself, the model tried the same id three times more. None when it
/// failed for something else. `page` is the tab whose controls it was given.
pub fn read_again(call: &Call, error: &str, page: Option<i64>) -> Option<(&'static str, Value)> {
    let old = [STALE, PAGE_IDS, WINDOW_IDS, "changed since get_app_state", "call get_app_state", "no longer on the page", "call browser_snapshot"];
    if !old.iter().any(|said| error.contains(said)) {
        return None;
    }
    if marks_things(&call.name) && error.contains(PAGE_IDS) {
        return page.map(|tab| ("browser_snapshot", json!({ "tab_id": tab })));
    }
    match call.args["tab_id"].as_i64() {
        Some(tab) if call.name.starts_with("browser_") => Some(("browser_snapshot", json!({ "tab_id": tab }))),
        _ if call.name.starts_with("browser_") => None,
        _ => Some(("get_app_state", json!({ "app": "frontmost" }))),
    }
}

fn place(value: &mut Value, frame: Option<CaptureFrame>) -> Result<(), String> {
    match value {
        Value::Array(items) => items.iter_mut().try_for_each(|item| place(item, frame)),
        Value::Object(fields) => fields.iter_mut().try_for_each(|(name, field)| {
            let across = matches!(name.as_str(), "x" | "from_x" | "to_x");
            if !across && !matches!(name.as_str(), "y" | "from_y" | "to_y") {
                return place(field, frame);
            }
            let Some(share) = field.as_f64() else { return Ok(()) };
            let frame = frame.ok_or("the screen has not been seen yet, so there is no position to act at; use an element_id")?;
            if !(0.0..=1000.0).contains(&share) {
                return Err(format!("{name} must be from 0 to 1000"));
            }
            // The last pixel, not the one after it.
            let at = |start: f64, size: f64| (start + (size - 1.0).max(0.0) * share / 1000.0).round();
            *field = json!(if across { at(frame.x, frame.width) } else { at(frame.y, frame.height) });
            Ok(())
        }),
        _ => Ok(()),
    }
}

/// Whether a call names a control by its place in a reading.
fn uses_ids(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(uses_ids),
        Value::Object(fields) => {
            fields.iter().any(|(name, field)| name.ends_with("element_id") || name == "index" || uses_ids(field))
        }
        _ => false,
    }
}

/// Whether a call is better run together with those that come right after it:
/// a click may be one of several meant as one (`count_together`), and ids are
/// good only until the next reading.
pub fn belongs_with_others(call: &Call) -> bool {
    call.name == "click" || uses_ids(&call.args)
}

/// The last thing done for the person, to notice when it is asked for again.
/// Told that a tab was in front, or a button pressed, the model called for the
/// same up to nine times more before it said so: each press a real one.
#[derive(Default)]
pub struct LastDone {
    /// What it was, how often the person had been heard by then, and the step.
    done: Option<(String, u64, u64)>,
    /// It was asked for again and not done: asked once more, it is meant, as
    /// Next is on every page of a wizard.
    refused: bool,
}

impl LastDone {
    /// What a call comes to, where doing it twice for one request is a
    /// mistake. `control` is what a click is on.
    pub fn what(call: &Call, control: Option<&str>) -> Option<String> {
        match call.name.as_str() {
            "browser_open_tab" if call.args["url"].as_str().is_some_and(|url| !url.is_empty() && url != "about:blank") => {
                Some(format!("browser_open_tab {}", call.args["url"]))
            }
            "show_desktop" => Some(format!("show_desktop {}", call.args["restore"] == true)),
            "launch_app" | "activate_app" | "browser_show_tab" => Some(format!("{} {}", call.name, call.args)),
            "click" | "browser_click" => control.map(|control| format!("click {}", marks::what(control))),
            _ => None,
        }
    }

    /// The answer to a call for what was just done, in an earlier step and for
    /// the same words. A click with several `times` is meant.
    pub fn again(&self, call: &Call, what: &str, heard: u64, step: u64) -> Option<String> {
        let (done, then, at) = self.done.as_ref()?;
        let several = call.args["times"].as_i64().is_some_and(|times| times > 1);
        if done != what || *then != heard || *at == step || several || self.refused {
            return None;
        }
        Some(
            "this was done already, by your call before, and was not done again now: tell them that it is done. Only if what they \
asked for really takes it once more, call again"
                .to_string(),
        )
    }

    pub fn refuse(&mut self) {
        self.refused = true;
    }

    pub fn did(&mut self, what: String, heard: u64, step: u64) {
        self.done = Some((what, heard, step));
        self.refused = false;
    }

    /// Something else was done: the same thing again may be the next step.
    pub fn other(&mut self) {
        self.done = None;
    }
}

/// `LastDone::again`, for a request the model may have heard before it was
/// written down here.
fn done_already(last: &mut LastDone, call: &Call, what: &str, spoken: &Mutex<Spoken>, step: u64) -> Option<String> {
    let until = Instant::now() + Duration::from_millis(300);
    loop {
        let answer = last.again(call, what, lock(spoken).times, step)?;
        if Instant::now() >= until {
            last.refuse();
            return Some(answer);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Whether a call does something in an app, for a step that is to be done and
/// not described. To look elsewhere is not enough.
pub fn does_something(call: &Call) -> bool {
    let looks = ["scroll", "browser_scroll", "launch_app", "activate_app", "browser_use_tab", "browser_release_tab"];
    !looks.contains(&call.name.as_str()) && HANDS.iter().any(|hand| hand.name == call.name && hand.acts)
}

/// The ids an annotate call draws on.
pub fn drawn_on(call: &Call) -> Vec<&str> {
    fn id(one: &Value) -> Option<&str> {
        Some(one.get("element_id")?.as_str()?.trim_matches(['[', ']']))
    }
    call.args["annotations"].as_array().into_iter().flatten().filter_map(id).collect()
}

/// Whether a call presses the control it is on.
pub fn presses(call: &Call) -> bool {
    let quiet = ["scroll_into_view", "expand", "collapse"];
    match call.name.as_str() {
        "click" | "browser_click" | "invoke_menu" => true,
        "perform_action" => !call.args["action"].as_str().is_some_and(|action| quiet.contains(&action)),
        _ => false,
    }
}

/// Why this press is not made (`asked`), once what they said has had the time
/// to be written down.
pub fn not_asked(wanted: &mut Wanted, spoken: &Mutex<Spoken>, control: &str) -> Option<String> {
    let began = Instant::now();
    loop {
        let refusal = wanted.refuses(&lock(spoken), control)?;
        if began.elapsed() >= refusal.wait {
            wanted.refused(control);
            return Some(refusal.why);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Kinds that are not pressed themselves: a button's caption is a Text in it.
const NOT_PRESSED: [&str; 8] = ["Text", "Document", "Window", "Pane", "Group", "Image", "TitleBar", "ToolBar"];

/// The control called `name` in a reading: its id and its line. To press a
/// named button took two answers of the model, one to read the window and one
/// to choose the id, each most of a second. Only a name that is one control's
/// is taken, whole: "Elimina" is not "Elimina tutto", and which of two is
/// meant is the model's to say. The error has the window read again
/// (`read_again`), so then it is as if it had asked for that.
pub fn by_name(outline: &str, name: &str) -> Result<(String, String), String> {
    let wanted = name.trim().to_lowercase();
    let control = |line: &str| {
        let (id, control) = line.trim_start().strip_prefix("[e")?.split_once("] ")?;
        let (kind, rest) = control.split_once(" \"")?;
        // `Edit = "x"` has no name, only a value.
        if NOT_PRESSED.contains(&kind) || kind.contains(' ') {
            return None;
        }
        // Up to the quote that ends the name, whatever quotes are in it.
        let rest = rest.to_lowercase();
        let after = rest.strip_prefix(&wanted)?;
        let (more, _) = after.split_once('"')?;
        let whole = more.is_empty();
        // A shortcut or a count is no part of the name: "Cerca (Ctrl+F)".
        // And a row says all that is in it: "Ayu, 1.6.0, Verified Publisher".
        let row = ["ListItem", "DataItem", "TreeItem"].contains(&kind) && more.starts_with(", ");
        let beside = row || more.starts_with(" (") && more.ends_with(')') || !whole && !more.contains(char::is_alphabetic);
        (whole || beside).then(|| (whole, format!("e{id}"), control.chars().take(60).collect::<String>()))
    };
    let found: Vec<_> = if wanted.is_empty() { Vec::new() } else { outline.lines().filter_map(control).collect() };
    let exact: Vec<_> = found.iter().filter(|(whole, ..)| *whole).collect();
    let best = if exact.is_empty() { found.iter().collect() } else { exact };
    match best.as_slice() {
        [(_, id, line)] => Ok((id.clone(), line.clone())),
        [] => Err(format!("not done: nothing to press is called \"{name}\" in the window in front; call get_app_state and give the element_id")),
        several => Err(format!("not done: {} controls are called \"{name}\"; call get_app_state and give the element_id of the one that is meant", several.len())),
    }
}

/// The places on screen a call would act at by position alone: none for what
/// names a control, or may be anywhere (a scroll, a drag). Each annotation is
/// looked at by itself: an id on one says nothing for the others.
fn places(name: &str, args: &Value) -> Vec<(f64, f64)> {
    if !matches!(name, "click" | "right_click" | "point_at" | "annotate") {
        return Vec::new();
    }
    let place = |value: &Value| {
        let named = value.as_object()?.keys().any(|key| key.ends_with("element_id"));
        (!named).then_some((value["x"].as_f64()?, value["y"].as_f64()?))
    };
    let drawn = args["annotations"].as_array().into_iter().flatten();
    std::iter::once(args).chain(drawn).filter_map(place).collect()
}

/// How far from a place a control still counts as beside it, in 96-dpi pixels.
/// The model's eye was seen to be 45 off, a whole button.
const BESIDE: f64 = 130.0;

/// The controls beside a place, nearest first, each with where it is from there.
fn beside(controls: &[Listed], (x, y): (f64, f64), scale: f64, most: usize) -> Vec<String> {
    let spot = Rect::at(x, y);
    let mut near: Vec<(f64, &Listed)> = controls
        .iter()
        // A page or a whole panel is around the place, not at it.
        .filter(|control| control.rect.width() < 700.0 * scale && control.rect.height() < 160.0 * scale)
        .map(|control| (control.rect.gap_to(&spot), control))
        .filter(|(gap, _)| *gap <= BESIDE * scale)
        .collect();
    let area = |control: &Listed| control.rect.width() * control.rect.height();
    near.sort_by(|a, b| a.0.total_cmp(&b.0).then(area(a.1).total_cmp(&area(b.1))));
    near.truncate(most);
    near.iter()
        .map(|(gap, control)| {
            let (cx, cy) = control.rect.center();
            let from = match (cx - x, cy - y) {
                _ if *gap == 0.0 => "right there".to_string(),
                (dx, dy) if dy.abs() > dx.abs() => format!("{:.0} px {}", dy.abs(), if dy < 0.0 { "above" } else { "below" }),
                (dx, _) => format!("{:.0} px to the {}", dx.abs(), if dx < 0.0 { "left" } else { "right" }),
            };
            format!("e{} {} ({from})", control.id, control.line)
        })
        .collect()
}

/// Places the model was asked about, and when.
type Asked = Option<(Vec<(f64, f64)>, Instant)>;

/// Whether these are the places it was just asked about: it looked at the
/// controls there and means none of them.
fn insists(asked: &Asked, places: &[(f64, f64)]) -> bool {
    asked.as_ref().is_some_and(|(before, at)| {
        let same = |place: &(f64, f64)| before.iter().any(|old| (old.0 - place.0).hypot(old.1 - place.1) <= 40.0);
        at.elapsed() < Duration::from_secs(30) && places.iter().all(same)
    })
}

/// A place judged by eye is often the control beside the one that is meant:
/// asked to mark an app's update button, the assistant three times marked what
/// was next to it, while the app listed a button called "Aggiorna". So before
/// it acts at a place where the app lists controls, it is told which, and
/// chooses by name. None when there are none, and the place is all there is.
fn name_it(places: &[(f64, f64)], insisted: bool, read: impl FnOnce(u32) -> Vec<Listed>) -> Option<String> {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let owner = |place: &(f64, f64)| {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(WindowsDesktop::root_at(place.0, place.1)?, Some(&mut pid)) };
        (pid != 0).then_some(pid)
    };
    let pid = places.iter().find_map(owner)?;
    choose(places, insisted, &read(pid), |place| owner(place) == Some(pid))
}

/// The question of `name_it`. Several places at once are the controls of a
/// page or a panel, and were nine times out of ten beside them: those are not
/// taken by eye where there are controls near, however often it is asked, and
/// where there are none near they are asked about once.
fn choose(places: &[(f64, f64)], insisted: bool, controls: &[Listed], here: impl Fn(&(f64, f64)) -> bool) -> Option<String> {
    let several = places.len() > 1;
    if insisted && !several {
        return None;
    }
    let most = if several { 4 } else { 8 };
    let near: Vec<String> = places
        .iter()
        .enumerate()
        .filter(|(_, place)| here(place))
        .filter_map(|(index, place)| {
            let scale = crate::platform::annotate_overlay::display_at(place.0, place.1).map_or(1.0, |(scale, _)| scale);
            let near = beside(controls, *place, scale, most);
            let which = if places.len() > 1 { format!("At place {}:\n", index + 1) } else { String::new() };
            (!near.is_empty()).then(|| which + &near.join("\n"))
        })
        .collect();
    if several {
        let small = |control: &&Listed| !["Document", "Text"].iter().any(|kind| control.line.starts_with(kind));
        let names: Vec<String> = controls.iter().filter(small).take(80).map(|control| format!("e{} {}", control.id, control.line)).collect();
        let ask = !near.is_empty() || !insisted && names.len() >= places.len();
        return ask.then(|| {
            format!(
                "not done: several things at once are not placed by eye, as the marks end up beside them. Give each its \
element_id instead. The app lists these, with new ids:\n{}\nFor the controls of a page in Chrome the p ids of browser_snapshot do \
as well. What no list has is marked by x and y in a call of its own",
                names.join("\n")
            )
        });
    }
    (!near.is_empty()).then(|| {
        format!(
            "not done yet, choose first: a place judged by eye is often the control beside the right one. The app lists \
these there, with new ids:\n{}\nCall again with the element_id of the one that is meant, by its name. Only if it is none \
of them, call again with the same x and y",
            near.join("\n")
        )
    })
}

/// Run preparation on the same thread as the tools. It cannot change
/// the process being observed in the middle of an action.
#[derive(Debug)]
pub enum Work {
    Prepare,
    Run(Job),
}

fn prepare_front_window() {
    // Listen only for change notifications. Never cache ids or text that
    // could be stale by the time the model selects a control.
    let policy = crate::policy::current();
    if policy.has_app_rules() || policy.error().is_some() || crate::user_stop::stopped() {
        return;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    if pid != 0 && pid != std::process::id() {
        crate::settle::observe(pid);
    }
}

/// Calls the model asked for together.
#[derive(Debug)]
pub struct Job {
    pub calls: Vec<Call>,
    /// The connection that asked: a later one does not know the calls.
    pub link: u64,
    /// The reading (see `Done`) the model had when it asked.
    pub reading: u64,
}

/// Their outcomes, those that never ran included.
#[derive(Debug)]
pub struct Done {
    pub outcomes: Vec<(Call, Result<String, String>)>,
    pub link: u64,
    /// Every reading of an app or a page gives all controls new ids, and is
    /// counted: ids from one reading are not used on another.
    pub reading: u64,
}

const STALE: &str = "not done: the controls were read again since these ids were given, and they now belong to other \
controls. Take the ids from the latest state";

/// Run calls in order. Nothing is read between them, so the ids they were
/// asked with stay good; the last one brings the new state. The first that
/// fails stops the rest, which were meant for what it should have led to.
fn run_together(
    job: Job,
    reading: &mut u64,
    // Runs one call; `true` for the last. It counts a reading it takes itself.
    mut one: impl FnMut(&Call, bool, &mut u64) -> Option<Result<String, String>>,
) -> Vec<(Call, Result<String, String>)> {
    let count = job.calls.len();
    let mut failed = false;
    let mut outcomes = Vec::with_capacity(count);
    for (index, call) in job.calls.into_iter().enumerate() {
        let last = index + 1 == count;
        let outcome = if failed {
            Some(Err("not done: the step before it failed".to_string()))
        } else if uses_ids(&call.args) && job.reading != *reading {
            Some(Err(STALE.to_string()))
        } else {
            let outcome = one(&call, last, reading);
            let reads = matches!(call.name.as_str(), "get_app_state" | "wait_for" | "browser_snapshot");
            if outcome.is_some() && (reads || last && HANDS.iter().any(|hand| hand.name == call.name && hand.state)) {
                *reading += 1;
            }
            outcome
        };
        // None was withdrawn: nobody waits for an answer.
        let Some(outcome) = outcome else { continue };
        failed |= outcome.is_err();
        outcomes.push((call, outcome));
    }
    outcomes
}

/// Calls the server took back before they ran.
pub type Withdrawn = Arc<Mutex<HashSet<String>>>;

/// Start the thread that runs the tools, one after another in the order asked.
pub fn start(
    look_only: bool,
    seen: Arc<Mutex<Option<CaptureFrame>>>,
    withdrawn: Withdrawn,
    spoken: Arc<Mutex<Spoken>>,
    done: impl Fn(Done) + Send + 'static,
) -> (Sender<Work>, Option<thread::JoinHandle<()>>, LettingGo) {
    let (sender, jobs) = channel();
    let browser = if crate::tools::browser_control_enabled() { BrowserBridge::new() } else { BrowserBridge::inert() };
    let leaving = LettingGo::new(&browser);
    let end = AtTheEnd(leaving.clone());
    let thread = thread::Builder::new().name("leadhand-voice-hands".into()).spawn(move || {
        // Lets go when this thread ends, whatever ends it.
        let end = end;
        let reach = Reach::new(look_only, browser, end.0.clone());
        work(look_only, reach, &seen, &withdrawn, &spoken, &jobs, &done);
    });
    if !look_only {
        leaving.take_back();
    }
    (sender, thread.ok(), leaving)
}

const NOT_ASKED: &str = "not done: Escape closes what the person is looking at, and they did not ask for that. Nothing is in \
your way: leave it open and go on without it. If something really has to be closed first, ask them";
const OUR_BAR: &str = "not done: that is the bar with which Chrome says that you work in the tab. It covers nothing, and its button \
would cut you off from the page. Leave it and go on; it goes away by itself after browser_release_tab";

/// Escape alone, under any of its names.
fn is_escape(call: &Call) -> bool {
    let held = call.args["modifiers"].as_array().is_some_and(|held| !held.is_empty());
    let key = call.args["key"].as_str().unwrap_or_default();
    matches!(call.name.as_str(), "press_key" | "browser_press_key")
        && !held
        && crate::keys::parse(key.trim()) == Some(crate::keys::Key::Named(crate::keys::Named::Escape))
}

/// Whether the person asked for something to be closed. What they said is
/// written down a moment after the model has heard it, so a no waits for that.
fn asked_to_close(spoken: &Mutex<Spoken>, within: Duration) -> bool {
    let until = Instant::now() + within;
    loop {
        if lock(spoken).wants_closing() {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        thread::sleep(Duration::from_millis(40));
    }
}

fn work(
    look_only: bool,
    mut reach: Reach,
    seen: &Mutex<Option<CaptureFrame>>,
    withdrawn: &Mutex<HashSet<String>>,
    spoken: &Mutex<Spoken>,
    jobs: &Receiver<Work>,
    done: &impl Fn(Done),
) {
    crate::launch::warm();
    let mut reading = 0;
    let mut asked: Asked = None;
    let mut last_done = LastDone::default();
    let mut wanted = Wanted::default();
    let mut cover = Cover::default();
    let mut step = 0;
    let shown = reach.shown();
    while let Ok(work) = jobs.recv() {
        let Work::Run(mut job) = work else {
            if !look_only {
                prepare_front_window();
            }
            continue;
        };
        let began = Instant::now();
        step += 1;
        let link = job.link;
        let counted = count_together(&mut job.calls);
        let mut outcomes = run_together(job, &mut reading, |call, last, reading| {
            if lock(withdrawn).remove(&call.id) {
                return None;
            }
            if counted.contains(&call.id) {
                return Some(Ok("counted in: the click after it presses for all of these".to_string()));
            }
            // A click is looked at once it is known what it is on.
            let what = LastDone::what(call, None);
            if let Some(answer) = what.as_ref().and_then(|what| done_already(&mut last_done, call, what, spoken, step)) {
                return Some(Ok(answer));
            }
            match what {
                Some(what) => last_done.did(what, lock(spoken).times, step),
                None if call.name.ends_with("click") => {}
                None if HANDS.iter().any(|hand| hand.name == call.name && !hand.acts) => {}
                None => last_done.other(),
            }
            if call.name == SHOW_DESKTOP.name && !look_only {
                if crate::user_stop::stopped() {
                    return Some(Err(crate::user_stop::STOPPED_TEXT.to_string()));
                }
                let restore = call.args["restore"].as_bool() == Some(true);
                return Some(crate::desktop_extra::show_desktop(restore).map_err(|error| format!("error: {error}")));
            }
            if call.name == SHOW_TAB.name && !look_only {
                if !crate::tools::browser_control_enabled() {
                    return Some(Err("browser control is disabled in Leadhand's settings".to_string()));
                }
                let listed = match reach.browser.call_value("list_tabs", &json!({ "all": true })) {
                    Ok(listed) => listed,
                    Err(error) => return Some(Err(format!("error: {error}"))),
                };
                let tabs = listed["tabs"].as_array().cloned().unwrap_or_default();
                let front = chrome_in_front();
                let found = match find_tab(&call.args, &tabs, front.as_ref().map(|(title, _)| title.as_str())) {
                    Ok(found) => found,
                    Err(error) => return Some(Err(error)),
                };
                let mut tool = |name: &str, arguments: Value| reach.tool(name, arguments);
                let mut done = show_tab(found.id, &mut tool);
                if let Some((_, chrome)) = front
                    && done.as_ref().is_err_and(|error| error.contains("does not allow automating"))
                {
                    done = press_tab(&found, chrome, &mut tool).unwrap_or(done);
                    // Its reading replaced the ids the model has.
                    *reading += 1;
                }
                if done.is_ok() {
                    lock(&shown).insert(found.id);
                }
                let (at, of) = found.place;
                return Some(done.map(|_| format!("the person now has tab {at} of {of}, \"{}\", in front (tab_id={})", found.title, found.id)));
            }
            if call.name == CLOSE_TABS.name && !look_only && crate::tools::browser_control_enabled() {
                if crate::user_stop::stopped() {
                    return Some(Err(crate::user_stop::STOPPED_TEXT.to_string()));
                }
                return Some(close_tabs(&call.args, |args| reach.browser.call(crate::browser::CLOSE_USER_TABS, args)));
            }
            if call.name == "browser_open_tab" && !look_only {
                return Some(open_and_show(&call.args, &shown, |name, arguments| reach.tool(name, arguments)));
            }
            if !hands(look_only, true).any(|hand| hand.name == call.name) {
                return Some(Err(format!("there is no tool '{}'", call.name)));
            }
            if is_escape(call) && !asked_to_close(spoken, Duration::from_millis(800)) {
                return Some(Err(NOT_ASKED.to_string()));
            }
            Some(prepare(call, *lock(seen), last).and_then(|mut args| {
                let _pointer = crate::DesktopToolGuard::enter();
                let _stop = crate::StopCallGuard::enter();
                // What a click by name turned out to be.
                let mut chosen = None;
                if call.name == "click"
                    && let Some(name) = args.as_object_mut().and_then(|fields| fields.remove("name"))
                    && args["element_id"].is_null()
                    && args["x"].is_null()
                {
                    let name = name.as_str().unwrap_or_default();
                    let outline = reach.whole("get_app_state", json!({ "app": "frontmost", "query": name }))?;
                    *reading += 1;
                    let (id, line) = by_name(&outline, name)?;
                    args["element_id"] = json!(id);
                    chosen = Some(line);
                }
                let places = places(&call.name, &args);
                if !places.is_empty() && !crate::user_stop::stopped() {
                    let insisted = insists(&asked.take(), &places);
                    // One that was asked about is taken as it is.
                    if !insisted || places.len() > 1 {
                        let choose = name_it(&places, insisted, |pid| {
                            let outline = reach.whole("get_app_state", json!({ "app": pid.to_string() }));
                            *reading += 1;
                            match (outline, reach.desktop.as_deref_mut()) {
                                (Ok(outline), Some(desktop)) => listed(&outline, desktop),
                                _ => Vec::new(),
                            }
                        });
                        if let Some(choose) = choose {
                            asked = Some((places, Instant::now()));
                            return Err(choose);
                        }
                    }
                }
                let not_marked = if marks_things(&call.name) { marks::onto_the_screen(&mut args, &mut reach)? } else { String::new() };
                // Read by some call for itself since the model was told.
                let index = args["index"].as_i64();
                let other = index.is_some_and(|index| reach.page.as_ref().is_some_and(|page| args["tab_id"] == page.tab && page.moved(index)));
                if other || reach.moved(&call.args) {
                    return Err(STALE.to_string());
                }
                if matches!(call.name.as_str(), "click" | "right_click" | "perform_action")
                    && let Some(target) = target(&args)
                    && reach.desktop.as_deref_mut().is_some_and(|desktop| desktop.on_debugging_bar(target))
                {
                    return Err(OUR_BAR.to_string());
                }
                let on = match (args["element_id"].as_str(), args["index"].as_i64()) {
                    (Some(id), _) => chosen.clone().or_else(|| reach.named(id).cloned()),
                    (_, Some(index)) => reach.page.as_ref().and_then(|page| page.named(index)).cloned(),
                    _ if call.name == "invoke_menu" => args["path"].as_array().and_then(|path| path.last()?.as_str()).map(|last| format!("MenuItem \"{last}\"")),
                    _ => None,
                };
                let pressed = LastDone::what(call, on.as_deref()).filter(|_| call.name.ends_with("click"));
                if let Some(answer) = pressed.as_ref().and_then(|what| done_already(&mut last_done, call, what, spoken, step)) {
                    return Ok(answer);
                }
                let control = on.filter(|_| presses(call));
                if control.is_some() {
                    let (part, _, told) = lock(spoken).tour();
                    if let Some(why) = cover.hurries(part, told) {
                        return Err(why);
                    }
                }
                if let Some(why) = control.as_ref().and_then(|control| not_asked(&mut wanted, spoken, control)) {
                    return Err(why);
                }
                match pressed {
                    Some(pressed) => last_done.did(pressed, lock(spoken).times, step),
                    None if call.name.ends_with("click") => last_done.other(),
                    None => {}
                }
                let scrolled = (call.name == "scroll").then(|| scroll_area(&mut args, reach.desktop.as_deref_mut())).flatten();
                let before = scrolled.and_then(eyes::glance);
                let result = match call.name.as_str() {
                    // Says which control that was, should it be another
                    // than the one that was meant.
                    "click" => {
                        let id = args["element_id"].as_str().unwrap_or_default().to_string();
                        let name = chosen.or_else(|| reach.named(&id).cloned());
                        let pressed = click(args, |args| reach.tool("click", args));
                        match name {
                            Some(name) => pressed.map(|said| said.replacen(&format!("pressed {id}"), &format!("pressed {id}, {name}"), 1)),
                            None => pressed,
                        }
                    }
                    "launch_app" => launch(args, |name, args| reach.tool(name, args)),
                    // It has stopped after this list, having said that it
                    // was changing tab.
                    "browser_list_tabs" => reach.tool(&call.name, args).map(|list| list + LISTED),
                    "browser_read" => reach.tool(&call.name, args),
                    name if name.starts_with("browser_") => {
                        let tab = args["tab_id"].as_i64();
                        reach.tool(name, args).map(|said| page_read(&mut reach, tab, &said))
                    }
                    "get_app_state" => {
                        let more = if lock(spoken).part.is_some() { NOW_EXPLAIN } else { "" };
                        reach.tool("get_app_state", args).map(|said| said + more)
                    }
                    "annotate" => {
                        let (part, section, _) = lock(spoken).tour();
                        let ids = drawn_on(call);
                        if let Some(why) = cover.refuses(part, section.as_deref(), &reach.outline, &ids) {
                            return Err(why);
                        }
                        let more = if look_only || part.is_some() || ids.is_empty() { "" } else { ONE_SCREEN };
                        reach.tool("annotate", args).map(|said| {
                            let mut spoken = lock(spoken);
                            let left = cover.drew(part, &reach.outline, &ids, spoken.told);
                            spoken.left = cover::names(&left);
                            said + &not_marked + &cover::besides(&left) + more
                        })
                    }
                    name => reach.tool(name, args),
                }?;
                if let Some(control) = control {
                    let spoken = lock(spoken);
                    wanted.pressed(&spoken, &control);
                    cover.pressed(spoken.part, &control);
                }
                let result = if call.name.ends_with("scroll") { SCROLLED.to_string() + &result } else { result };
                match scrolled.zip(before) {
                    Some((area, before)) => seen_to_move(area, &before, result),
                    None => Ok(result),
                }
            }))
        });
        let failed = outcomes.iter_mut().find_map(|(call, outcome)| Some((outcome.as_mut().err()?, call)));
        if let Some((error, call)) = failed
            && !crate::user_stop::stopped()
            && let Some((name, args)) = read_again(call, error, reach.page.as_ref().map(|page| page.tab))
        {
            let tab = args["tab_id"].as_i64();
            if let Ok(state) = reach.tool(name, args) {
                let state = if name == "browser_snapshot" { page_read(&mut reach, tab, &state) } else { state };
                error.push_str(&format!("\n\nThis is how it is now, with new ids. Take the right control from here and go on:\n{state}"));
                reading += 1;
            }
        }
        for (_, outcome) in &outcomes {
            let (Ok(text) | Err(text)) = outcome;
            reach.tell(text);
        }
        if outcomes.iter().any(|(_, outcome)| outcome.is_err()) {
            // Trying again is right then.
            last_done.other();
        }
        if super::timings() {
            eprintln!("voice: {} tool(s), execution including state {} ms", outcomes.len(), began.elapsed().as_millis());
        }
        done(Done { outcomes, link, reading });
    }
}

/// A page tool's answer as the model gets it, and the controls in it kept.
fn page_read(reach: &mut Reach, tab: Option<i64>, said: &str) -> String {
    let text = page_ids(said);
    if let Some(page) = tab.and_then(|tab| Page::read(tab, &text)) {
        reach.page = Some(page);
    }
    text
}

/// What a click is aimed at.
fn target(args: &Value) -> Option<Point> {
    match args["element_id"].as_str() {
        Some(id) => crate::element_id(id).ok().map(Point::Element),
        None => Some(Point::Screen(args["x"].as_f64()?, args["y"].as_f64()?)),
    }
}

/// The window a scroll is about to move something in. With no place given it
/// is aimed at the middle of the window in front: the wheel would otherwise
/// turn wherever the person's own pointer happens to be.
fn scroll_area(args: &mut Value, desktop: Option<&mut (dyn crate::platform::Desktop + '_)>) -> Option<Rect> {
    let area = |window: HWND| {
        let mut rect = RECT::default();
        unsafe { GetWindowRect(window, &mut rect) }.ok()?;
        Some(Rect::new(f64::from(rect.left), f64::from(rect.top), f64::from(rect.right), f64::from(rect.bottom)))
    };
    if let Some(id) = args["element_id"].as_str() {
        let place = desktop?.element_place(crate::element_id(id).ok()?).ok()?;
        return area(HWND(place.window? as *mut _));
    }
    if let (Some(x), Some(y)) = (args["x"].as_f64(), args["y"].as_f64()) {
        return area(WindowsDesktop::root_at(x, y)?);
    }
    let front = area(unsafe { GetForegroundWindow() })?;
    let (x, y) = front.center();
    (args["x"], args["y"]) = (json!(x), json!(y));
    Some(front)
}

const DID_NOT_MOVE: &str = "nothing moved. If you gave an element or a position, it may have been the wrong part: scroll again \
with only the direction. Without one, the page is already at that end; say so";

/// A wheel turned is not a page scrolled: look whether the view changed.
fn seen_to_move(area: Rect, before: &RgbaImage, result: String) -> Result<String, String> {
    let deadline = Instant::now() + Duration::from_millis(600);
    loop {
        // Without a second look there is nothing to say against it.
        if eyes::glance(area).is_none_or(|after| eyes::moved(before, &after)) {
            return Ok(result);
        }
        if Instant::now() >= deadline {
            return Err(format!("{DID_NOT_MOVE}\n\n{}", result.trim_start_matches(SCROLLED)));
        }
        thread::sleep(Duration::from_millis(80));
    }
}

#[cfg(test)]
mod tests {
    use super::super::reach::{cut, whole_result};
    use super::*;
    use std::collections::HashMap;

    fn read_result(result: &Value) -> Result<String, String> {
        whole_result(result).map(cut).map_err(cut)
    }

    const FRAME: CaptureFrame = CaptureFrame { x: -1920.0, y: 0.0, width: 1920.0, height: 1080.0 };

    fn call(name: &str, args: Value) -> Call {
        Call { id: "1".into(), name: name.into(), args }
    }

    // The short descriptions are written by hand, so the server's own list
    // says whether what they promise exists.
    #[test]
    fn every_hand_is_a_real_tool_with_those_arguments() {
        let defs = crate::tools::tool_defs();
        let defs = defs.as_array().unwrap();
        for hand in HANDS {
            let tool = defs.iter().find(|tool| tool["name"] == hand.name).unwrap_or_else(|| panic!("no tool {}", hand.name));
            let schema = &tool["inputSchema"];
            for (name, kind, _) in hand.params {
                // The voice assistant's own: see `click` and `own_ids`.
                if matches!((hand.name, *name), ("click", "times" | "name") | ("browser_open_tab", "show")) || *name == "index" {
                    continue;
                }
                assert!(schema["properties"].get(*name).is_some(), "{} has no {name}", hand.name);
                let plain = match kind.trim_end_matches('!') {
                    "strings" | "annotations" => "array",
                    other => other,
                };
                assert_eq!(schema["properties"][*name]["type"], plain, "{}.{name}", hand.name);
            }
            for required in schema["required"].as_array().into_iter().flatten() {
                let ours = hand.params.iter().find(|(name, ..)| *name == required);
                assert!(ours.is_some_and(|(_, kind, _)| kind.ends_with('!')), "{} must require {required}", hand.name);
            }
            assert!(!hand.state || schema["properties"].get("return_state").is_some(), "{} has no return_state", hand.name);
            let looks = crate::tools::is_read_only(hand.name);
            // Drawing and pointing change nothing in any app.
            assert!(hand.acts != looks || hand.name == "annotate" || hand.name == "point_at", "{}: acts is wrong", hand.name);
        }
    }

    /// As the tools ask it: refused, told of it, answered, and let.
    #[test]
    fn a_refused_press_is_made_once_they_have_agreed() {
        let (mut wanted, spoken) = (Wanted::default(), Mutex::new(Spoken::default()));
        let send = "Button \"Send\"";
        lock(&spoken).heard("Fammi vedere che risposta arriva.");
        assert!(not_asked(&mut wanted, &spoken, send).unwrap().contains("in whatever words"));
        lock(&spoken).said("Posso procedere con l'invio della richiesta?");
        assert!(not_asked(&mut wanted, &spoken, send).is_some(), "not answered yet");
        lock(&spoken).heard("No, voglio che lo fai tu. Vai.");
        assert!(not_asked(&mut wanted, &spoken, send).is_none());
    }

    // The first drawing or press on a tour stopped the whole session for good:
    // what was said was locked twice in one statement. Neither of these gets
    // as far as an app, but both go through all that is asked before.
    #[test]
    fn drawing_and_pressing_on_a_tour_get_an_answer() {
        let browser = BrowserBridge::inert();
        for call in [
            call("annotate", json!({ "annotations": [{ "kind": "highlight", "element_id": "e1" }] })),
            call("invoke_menu", json!({ "app": "no app is called this", "path": ["Nothing"] })),
            call("get_app_state", json!({ "app": "no app is called this" })),
        ] {
            let name = call.name.clone();
            let spoken = Arc::new(Mutex::new(Spoken::default()));
            lock(&spoken).part = Some(0);
            lock(&spoken).section = Some("Env".into());
            let (jobs, work_in) = channel();
            let (answers, answered) = channel();
            let (heard, browser) = (Arc::clone(&spoken), browser.clone());
            thread::spawn(move || {
                let reach = Reach::new(false, browser.clone(), LettingGo::new(&browser));
                work(false, reach, &Mutex::new(None), &Mutex::default(), &heard, &work_in, &|done| drop(answers.send(done)));
            });
            jobs.send(Work::Run(Job { calls: vec![call], link: 1, reading: 0 })).unwrap();
            let done = answered.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|_| panic!("{name}: no answer"));
            assert!(done.outcomes[0].1.is_err(), "{name}: {:?}", done.outcomes);
            assert!(spoken.try_lock().is_ok(), "{name}");
        }
    }

    #[test]
    fn a_control_is_found_by_its_whole_name_and_only_when_it_is_the_one() {
        let window = "Impostazioni (pid 9), 1 window(s)\nfilter: x\n\n── window 0: \"Aspetto\"  window_id=3\n  [e1] Text \"Aspetto\"\n    [e2] Button \"Aspetto\"\n  \
                      [e3] Button \"Elimina tutto\"\n  [e4] Button \"Cerca (Ctrl+F)\"\n  [e5] Button \"Chiudi\"\n  [e6] Button \"Chiudi\"\n  [e7] TabItem \"Posta 12\" (selected)\n  \
                      [e8] Button \"Salva\"\n  [e9] Button \"Salva (tutto)\"\n  [e10] Edit = \"Aspetto\"";
        let id = |name: &str| by_name(window, name).map(|(id, _)| id);
        assert_eq!(by_name(window, " aspetto "), Ok(("e2".into(), "Button \"Aspetto\"".into())));
        let rows = "[e1] ListItem \"Ayu, 1.6.0, A theme\"\n[e2] ListItem \"Ayu Icons, 1.0\"\n[e3] Button \"Salva, con nome\"";
        assert_eq!(by_name(rows, "Ayu").map(|(id, _)| id), Ok("e1".into()));
        assert!(by_name(rows, "Salva").is_err());
        assert_eq!((id("Cerca"), id("Posta"), id("Salva")), (Ok("e4".into()), Ok("e7".into()), Ok("e8".into())));
        for unsure in ["Elimina", "Chiudi", "Annulla", "Asp", ""] {
            let error = id(unsure).unwrap_err();
            let again = read_again(&call("click", json!({ "name": unsure })), &error, None);
            assert_eq!(again.map(|(name, _)| name), Some("get_app_state"), "{unsure}: it is told what there is");
        }
        // Two different ones, asked for together, are two presses.
        let mut two = [call("click", json!({ "name": "Salva", "times": 2 })), call("click", json!({ "name": "Cerca" }))];
        assert!(count_together(&mut two).is_empty());
        assert!(belongs_with_others(&two[0]) && belongs_with_others(&call("type_text", json!({ "element_id": "e1" }))));
        assert!(!belongs_with_others(&call("launch_app", json!({ "app": "Chrome" }))));
    }

    #[test]
    fn default_desktop_action_is_not_a_new_request() {
        let key = |args| LastDone::what(&call("show_desktop", args), None).unwrap();
        assert_eq!(key(json!({})), key(json!({"restore":false})));
        assert_ne!(key(json!({})), key(json!({"restore":true})));
    }

    #[test]
    fn what_was_just_done_is_not_done_again_for_the_same_words() {
        let mut last = LastDone::default();
        let show = call("browser_show_tab", json!({ "position": 1 }));
        let what = LastDone::what(&show, None).unwrap();
        assert_eq!(last.again(&show, &what, 1, 1), None);
        last.did(what.clone(), 1, 1);
        assert!(last.again(&show, &what, 1, 2).unwrap().contains("done already"));
        assert_eq!(last.again(&show, &what, 2, 2), None, "they asked again");
        // The same button, whatever its id by now and whether it is lit.
        let press = |args: Value| call("click", args);
        let on = |state: &str| LastDone::what(&press(json!({})), Some(&format!("Button \"Nuova scheda\"{state}"))).unwrap();
        last.did(on(""), 2, 3);
        assert!(last.again(&press(json!({ "element_id": "e28" })), &on(" (focused)"), 2, 4).is_some());
        assert!(last.again(&press(json!({ "element_id": "e28", "times": 1 })), &on(""), 2, 4).is_some());
        assert_eq!(last.again(&press(json!({ "element_id": "e28", "times": 2 })), &on(""), 2, 4), None, "meant");
        assert_eq!(last.again(&press(json!({ "element_id": "e28" })), &on(""), 2, 3), None, "several of one step are counted elsewhere");
        last.refuse();
        assert_eq!(last.again(&press(json!({ "element_id": "e28" })), &on(""), 2, 5), None, "Next, on the next page");
        last.did(on(""), 2, 5);
        assert!(last.again(&press(json!({ "element_id": "e28" })), &on(""), 2, 6).is_some());
        last.other();
        assert_eq!(last.again(&press(json!({ "element_id": "e28" })), &on(""), 2, 6), None);
        // Three tabs may well be three calls.
        assert_eq!(LastDone::what(&call("browser_open_tab", json!({ "url": "about:blank" })), None), None);
        let tab = call("browser_open_tab", json!({"url":"https://example.org/"}));
        let key = LastDone::what(&tab, None).unwrap();
        let mut recent = LastDone::default();
        recent.did(key.clone(), 1, 1);
        assert!(recent.again(&tab, &key, 1, 2).is_some());
        assert!(recent.again(&tab, &key, 2, 2).is_none());
    }

    #[test]
    fn a_look_only_session_is_given_nothing_that_acts() {
        let names: Vec<&str> = hands(true, true).map(|hand| hand.name).collect();
        assert!(names.contains(&"get_app_state") && names.contains(&"annotate") && names.contains(&"browser_read"));
        assert!(!names.iter().any(|name| ["click", "type_text", "launch_app", "browser_click"].contains(name)));
        assert!(!hands(false, false).any(|hand| hand.name.starts_with("browser_")));
        for own in ["show_desktop", "browser_show_tab", "browser_close_tabs", "start_tour", "end_tour"] {
            let told = |look_only: bool| declarations(look_only).iter().any(|tool| tool["name"] == own);
            assert!(told(false) && !told(true), "{own}");
        }
    }

    #[test]
    fn declarations_are_in_the_models_schema() {
        let declared = declaration(HANDS.iter().find(|hand| hand.name == "invoke_menu").unwrap());
        assert_eq!(declared["behavior"], "NON_BLOCKING");
        assert_eq!(declared["parameters"]["type"], "OBJECT");
        assert_eq!(declared["parameters"]["properties"]["path"]["items"]["type"], "STRING");
        assert_eq!(declared["parameters"]["required"], json!(["app", "path"]));
        let bare = declaration(HANDS.iter().find(|hand| hand.name == "list_apps").unwrap());
        assert!(bare.get("parameters").is_none());
    }

    #[test]
    fn relative_scroll_does_not_jump_to_an_edge() {
        let scroll = |args| prepare(&call("browser_scroll", args), None, true).unwrap();
        let step = scroll(json!({"tab_id":3, "direction":"down", "to":"top"}));
        assert_eq!(step["direction"], "down");
        assert!(step.get("to").is_none());
        assert_eq!(scroll(json!({"tab_id":3, "to":"bottom"}))["to"], "bottom");
    }

    #[test]
    fn positions_in_the_image_become_screen_coordinates() {
        let args = prepare(&call("click", json!({ "x": 0, "y": 1000 })), Some(FRAME), true).unwrap();
        assert_eq!((args["x"].as_f64(), args["y"].as_f64()), (Some(-1920.0), Some(1079.0)));
        assert_eq!(args["return_state"], true);
        let drawn = json!({ "annotations": [{ "kind": "circle", "x": 500, "y": 500, "text": "x" }] });
        let args = prepare(&call("annotate", drawn), Some(FRAME), true).unwrap();
        assert_eq!(args["annotations"][0]["x"], -961.0);
        assert!(args.get("return_state").is_none());
        assert!(prepare(&call("click", json!({ "x": 1200, "y": 5 })), Some(FRAME), true).unwrap_err().contains("0 to 1000"));
        assert!(prepare(&call("click", json!({ "x": 1, "y": 5 })), None, true).unwrap_err().contains("element_id"));
        assert!(prepare(&call("click", json!({ "element_id": "e1" })), None, true).is_ok());
        assert!(prepare(&call("run_script", json!({})), None, true).is_err());
    }

    // Asked for 1 2 × 8 = in one go, it pressed 1 2 × 7 +: every click read
    // the app again, and the ids moved under the ones that followed.
    #[test]
    fn calls_asked_for_together_act_on_the_ids_they_were_asked_with() {
        let press = |id: &str| call("click", json!({ "element_id": id }));
        let mut reading = 4;
        let mut ran = Vec::new();
        let job = Job { calls: vec![press("e1"), press("e2"), press("e3")], link: 1, reading: 4 };
        let outcomes = run_together(job, &mut reading, |call, last, _| {
            ran.push((call.args["element_id"].clone(), last));
            Some(Ok("pressed".into()))
        });
        assert_eq!(ran, [(json!("e1"), false), (json!("e2"), false), (json!("e3"), true)], "only the last reads");
        assert!(outcomes.iter().all(|(_, outcome)| outcome.is_ok()));
        assert_eq!(reading, 5);
        assert!(prepare(&press("e1"), None, false).unwrap().get("return_state").is_none());

        // Asked before that last reading reached the model: its ids are old.
        let old = Job { calls: vec![press("e9")], link: 1, reading: 4 };
        let outcomes = run_together(old, &mut reading, |_, _, _| panic!("pressed something else"));
        assert!(outcomes[0].1.as_ref().unwrap_err().contains("latest state"));
        // What names no control is not affected.
        let typed = Job { calls: vec![call("press_key", json!({ "key": "return" }))], link: 1, reading: 4 };
        assert!(run_together(typed, &mut reading, |_, _, _| Some(Ok("sent".into())))[0].1.is_ok());
    }

    // "Cambiami tab": the weather page stayed behind Google's, three times.
    #[test]
    fn a_tab_is_found_by_its_place_or_its_name() {
        let tab = |id: i64, window: i64, title: &str, active: bool| {
            json!({ "tabId": id, "windowId": window, "title": title, "url": format!("https://{id}.example/"), "active": active })
        };
        let tabs = [
            tab(1, 10, "Posta", true),
            tab(2, 20, "Nuova sessione - Claude", false),
            tab(3, 20, "Meteo Roma", true),
            tab(4, 20, "Meteo Milano", false),
        ];
        let front = Some("Meteo Roma - Google Chrome");
        let find = |args: Value| find_tab(&args, &tabs, front);
        let first = find(json!({ "position": 1 })).unwrap();
        assert_eq!((first.id, first.place), (2, (1, 3)), "of the window in front");
        assert_eq!(find(json!({ "position": -1 })).unwrap().id, 4);
        assert!(find(json!({ "position": 4 })).unwrap_err().contains("has 3"));
        assert!(find(json!({ "position": 0 })).is_err() && find(json!({ "position": -4 })).is_err());
        assert_eq!(find(json!({ "title": "claude" })).unwrap().id, 2);
        assert_eq!(find(json!({ "title": "Posta" })).unwrap().id, 1, "in another window");
        assert_eq!(find(json!({ "title": "4.example" })).unwrap().id, 4, "by its address");
        let both = find(json!({ "title": "meteo" })).unwrap_err();
        assert!(both.contains("position 2 \"Meteo Roma\", position 3 \"Meteo Milano\""), "{both}");
        assert!(find(json!({ "title": "banca" })).unwrap_err().contains("1 \"Nuova sessione - Claude\""));
        assert_eq!(find(json!({ "tab_id": 1 })).unwrap().id, 1);
        assert!(find(json!({})).is_err());
        assert_eq!(find_tab(&json!({ "position": 1 }), &tabs, None).unwrap().id, 1, "no window known: the first listed");
        assert!(find_tab(&json!({ "position": 1 }), &[], None).is_err());
    }

    #[test]
    fn a_tab_with_a_page_of_chromes_own_is_shown_through_the_tab_strip() {
        let strip = "4242 (pid 4242)\n  [e11] Tab\n    [e12] TabItem \"Claude - Memoria utilizzata\"\n      [e13] Button \"Chiudi\"\n    [e14] TabItem \"Nuova scheda\"";
        let press = |title: &str, place: (usize, usize)| {
            let mut asked = Vec::new();
            let done = press_tab(&Found { id: 9, title: title.into(), place }, 4242, |name, args| {
                assert!(name == "click" || args["app"] == "4242");
                asked.push(format!("{name} {}", args["element_id"].as_str().unwrap_or("-")));
                Ok(if name == "get_app_state" { strip.into() } else { String::new() })
            });
            (done.map(|done| done.is_ok()), asked.join(", "))
        };
        assert_eq!(press("Nuova scheda", (2, 2)), (Some(true), "get_app_state -, click e14, activate_app -".into()));
        assert_eq!(press("Nuova scheda", (2, 5)).0, None, "another window's strip");
        assert_eq!(press("Nuova scheda", (1, 2)), (None, "get_app_state -".into()), "not the tab that is meant");
    }

    #[test]
    fn a_tab_is_put_in_front_whoever_it_belongs_to() {
        const THEIRS: &str = "error: tab 7 is not one of this agent's tabs";
        let run = |mine: bool, refused: &str| {
            let (mut held, mut asked) = (mine, Vec::new());
            let done = show_tab(7, |name, args| {
                assert_eq!(args["tab_id"], 7);
                asked.push(name.trim_start_matches("browser_").to_string());
                match name {
                    "browser_select_tab" if held => {
                        assert_eq!(args["bring_to_front"], true);
                        Ok("tab 7 is reported active by Chrome and its window was brought to front".into())
                    }
                    "browser_select_tab" => Err(THEIRS.into()),
                    "browser_use_tab" if !refused.is_empty() => Err(refused.into()),
                    _ => {
                        held = name == "browser_use_tab";
                        Ok(String::new())
                    }
                }
            });
            (done, asked.join(" "))
        };
        assert_eq!(run(true, ""), (Ok("the person now has tab 7 in front".into()), "select_tab".into()));
        assert_eq!(run(false, "").1, "select_tab use_tab select_tab release_tab");
        assert!(run(false, "").0.is_ok());
        let settings = run(false, "Chrome does not allow automating chrome://settings").0.unwrap_err();
        assert!(settings.contains("chrome://settings") && settings.contains("TabItem"), "{settings}");
        // No Chrome, or a tab that stayed behind, is said as it is.
        assert_eq!(show_tab(7, |_, _| Err("no Chrome".into())), Err("no Chrome".into()));
        assert!(show_tab(7, |_, _| Ok("tab 7 was NOT brought to front: …".into())).is_err());
    }

    #[test]
    fn a_control_is_pressed_as_often_as_asked_one_press_at_a_time() {
        let run = |args: Value, fails_at: usize| {
            let mut asked = Vec::new();
            let done = click(args, |args| {
                asked.push(args);
                if asked.len() == fails_at { Err("gone".into()) } else { Ok("pressed e5".into()) }
            });
            (done, asked)
        };
        let plain = json!({ "element_id": "e5" });
        let last = json!({ "element_id": "e5", "return_state": true });
        for asked in [json!({ "times": 3 }), json!({ "click_count": 3 })] {
            let mut args = last.clone();
            args.as_object_mut().unwrap().extend(asked.as_object().unwrap().clone());
            let (done, presses) = run(args, 0);
            assert_eq!(presses, [plain.clone(), plain.clone(), last.clone()], "the state is read once, at the end");
            assert!(done.unwrap().starts_with("pressed 3 times, which is all"));
        }
        // One press, and a double click, are what they were.
        assert_eq!(run(last.clone(), 0), (Ok("pressed e5".into()), vec![last.clone()]));
        let double = json!({ "element_id": "e5", "click_count": 2 });
        assert_eq!(run(double.clone(), 0).1, [double]);
        // What was done is said when a press fails.
        assert_eq!(run(json!({ "element_id": "e5", "times": 3 }), 2).0, Err("pressed 1 of 3 times, then: gone".into()));
        assert_eq!(run(json!({ "element_id": "e5", "times": 3 }), 3).0, Err("pressed 2 of 3 times, then: gone".into()));
        assert!(run(json!({ "element_id": "e5", "times": 500 }), 0).1.is_empty());
    }

    /// Presses the + of a Chrome three times, by the process id in `CHROME_PID`,
    /// and prints the answer: cargo test -- --ignored a_real_plus --nocapture
    #[test]
    #[ignore]
    fn a_real_plus_button_adds_three_tabs() {
        let app = std::env::var("CHROME_PID").expect("CHROME_PID");
        let mut desktop = crate::platform::backend().unwrap();
        let mut browser = crate::browser::BrowserBridge::inert();
        let mut tool = |name: &str, args: Value| {
            read_result(&crate::call_tool(&json!({ "name": name, "arguments": args }), Some(desktop.as_mut()), &mut browser))
        };
        let state = tool("get_app_state", json!({ "app": app, "query": "Nuova scheda" })).unwrap();
        let line = state.lines().find(|line| line.contains("Button") && line.contains("Nuova scheda")).expect("the + button");
        let id = line.split(['[', ']']).nth(1).unwrap().to_string();
        let done = click(json!({ "element_id": id, "click_count": 3 }), |args| tool("click", args));
        println!("{done:?}");
        assert!(done.unwrap().starts_with("pressed 3 times"));
    }

    #[test]
    fn clicks_asked_for_twice_over_are_made_once() {
        let made = |asked: &[Value]| {
            let calls = asked.iter().enumerate().map(|(id, args)| Call { id: id.to_string(), name: "click".into(), args: args.clone() });
            let mut calls: Vec<Call> = calls.collect();
            let counted = count_together(&mut calls);
            let presses = |call: &Call| call.args["times"].as_i64().or(call.args["click_count"].as_i64().filter(|n| *n > 2)).unwrap_or(1);
            calls.iter().filter(|call| !counted.contains(&call.id)).map(presses).sum::<i64>()
        };
        let one = json!({ "element_id": "e34" });
        let three = json!({ "element_id": "e34", "times": 3 });
        let triple = json!({ "element_id": "e34", "click_count": 3 });
        assert_eq!(made(&[three.clone(), one.clone(), one.clone()]), 3, "three tabs, not five");
        assert_eq!(made(&[one.clone(), one.clone(), triple.clone()]), 3);
        assert_eq!(made(&[three.clone(), three.clone(), three.clone()]), 3);
        assert_eq!(made(&[one.clone(), one.clone(), one.clone()]), 3, "each is one");
        assert_eq!(made(&[three.clone(), json!({ "element_id": "e9" }), one.clone()]), 5, "something else between them");
        assert_eq!(made(&[three]), 3);
    }

    #[test]
    fn an_app_that_is_open_already_comes_to_the_front() {
        let run = |said: &'static str, front: Result<String, String>| {
            let mut asked = Vec::new();
            let done = launch(json!({ "app": "Chrome", "return_state": true }), |name, args| {
                asked.push(format!("{name} {}", args["app"].as_str().unwrap()));
                match name {
                    "launch_app" => Ok(said.into()),
                    "activate_app" => front.clone(),
                    _ => Ok("its state".into()),
                }
            });
            (done, asked.join(", "))
        };
        let open = "Google Chrome is already running (pid 77) — nothing was started. Read it with …\n\nold state";
        let (done, asked) = run(open, Ok(String::new()));
        assert_eq!(asked, "launch_app Chrome, activate_app 77, get_app_state 77");
        assert_eq!(done.unwrap(), "Google Chrome was open already (pid 77); it is in front of the person now\n\nits state");
        assert!(run(open, Err("no window".into())).0.unwrap_err().contains("could NOT be brought to the front: no window"));
        // The words are the server's own.
        assert!(crate::already_running("Google Chrome", 77, true).contains(" is already running (pid 77)"));
        let started = "launched Calculator — it is running as Calculator (pid 5) with 1 window.";
        assert_eq!(run(started, Ok(String::new())), (Ok(started.into()), "launch_app Chrome".into()));
    }

    #[test]
    fn the_terminal_shows_what_was_done_but_not_what_was_typed() {
        let typed = call("type_text", json!({ "element_id": "e5", "text": "secret" }));
        assert_eq!(trace(&typed, &Ok("typed 6 characters\n\nstate".into())), "  [type_text element_id=\"e5\" → typed 6 characters]");
        let failed = trace(&call("click", json!({ "element_id": "e5" })), &Err("gone".into()));
        assert_eq!(failed, "  [click element_id=\"e5\" → FAILED: gone]");
        let marks = json!({ "annotations": [{ "element_id": "p14", "text": "secret" }, { "x": 700, "y": 95.5 }, {}], "clear": ["all"] });
        let drawn = trace(&call("annotate", marks), &Ok("drew 2 annotations".into()));
        assert_eq!(drawn, "  [annotate clear=[\"all\"] on p14 (700, 95.5) ? → drew 2 annotations]", "where, but not what they say");
    }

    #[test]
    fn tabs_are_closed_as_asked_and_an_old_extension_is_named() {
        let keep = json!({ "except_tab_ids": [7] });
        let done = close_tabs(&keep, |args| {
            assert_eq!((&args["except_tab_ids"], &args["tab_ids"]), (&json!([7]), &Value::Null));
            Ok("closed 2: …".into())
        });
        assert_eq!(done, Ok("closed 2: …".into()));
        // The tabs to close and the one to keep, both named: close those.
        let both = json!({ "tab_ids": [2, 3, 7], "except_tab_ids": [7] });
        let done = close_tabs(&both, |args| Ok(args.to_string()));
        assert_eq!(serde_json::from_str::<Value>(&done.unwrap()).unwrap(), json!({ "tab_ids": [2, 3], "except_tab_ids": null, "session_id": SESSION }));
        assert!(close_tabs(&json!({ "tab_ids": [7], "except_tab_ids": [7] }), |_| panic!("closes the one to keep")).is_err());
        let old = close_tabs(&keep, |_| Err("unknown command: close_user_tabs".into())).unwrap_err();
        assert!(old.contains("chrome://extensions") && old.contains("no tab was closed"), "{old}");
        assert_eq!(close_tabs(&keep, |_| Err("no Chrome".into())), Err("error: no Chrome".into()));
        // An agent that knows the name is refused.
        let mut browser = crate::browser::BrowserBridge::inert();
        let params = json!({ "name": "browser_close_user_tabs", "arguments": { "tab_ids": [7] } });
        let refused = read_result(&crate::call_tool(&params, None, &mut browser)).unwrap_err();
        assert!(refused.contains("there is no tool"), "{refused}");
    }

    /// Opens an empty tab in the real Chrome as the assistant does, and closes
    /// it again: cargo test -- --ignored a_real_tab_of_its_own --nocapture
    #[test]
    #[ignore = "acts on a real Chrome"]
    fn a_real_tab_of_its_own_is_closed() {
        let mut browser = BrowserBridge::new();
        let until = Instant::now() + Duration::from_secs(12);
        while !browser.is_connected() && Instant::now() < until {
            thread::sleep(Duration::from_millis(100));
        }
        let opened = browser.call_value("open_tab", &json!({ "url": "about:blank", "session_id": SESSION })).unwrap();
        let tab = opened["tabId"].as_i64().unwrap();
        let said = close_tabs(&json!({ "tab_ids": [tab] }), |args| browser.call(crate::browser::CLOSE_USER_TABS, args)).unwrap();
        println!("{}", said.lines().next().unwrap_or_default());
        assert!(said.starts_with("closed 1"), "{said}");
    }

    /// Shows a tab by the tab strip of the Chrome that is in front, which
    /// has as many as `TABS`: cargo test -- --ignored a_real_tab_strip --nocapture
    #[test]
    #[ignore]
    fn a_real_tab_strip_shows_the_tab_at_a_place() {
        let of: usize = std::env::var("TABS").expect("TABS").parse().unwrap();
        let mut desktop = crate::platform::backend().unwrap();
        let mut browser = crate::browser::BrowserBridge::inert();
        let mut tool = |name: &str, args: Value| {
            read_result(&crate::call_tool(&json!({ "name": name, "arguments": args }), Some(desktop.as_mut()), &mut browser))
        };
        for place in [2, of, 1] {
            let title = if place == 1 { "about:blank" } else { "Nuova scheda" };
            let done = press_tab(&Found { id: 0, title: title.into(), place: (place, of) }, chrome_in_front().unwrap().1, &mut tool);
            assert_eq!(done, Some(Ok(String::new())), "tab {place}");
            thread::sleep(Duration::from_millis(400));
            println!("tab {place}: {:?} in front", chrome_in_front());
            assert!(chrome_in_front().unwrap().0.starts_with(title));
        }
    }

    /// Opens a page behind the person's tab in this PC's Chrome, shows it, then
    /// shows theirs again: cargo test -- --ignored a_real_tab --nocapture
    #[test]
    #[ignore]
    fn a_real_tab_is_put_in_front() {
        let mut browser = crate::browser::BrowserBridge::new();
        let mut tool = |name: &str, args: Value| {
            read_result(&crate::call_tool(&json!({ "name": name, "arguments": args }), None, &mut browser))
        };
        let front = |list: &str| -> i64 {
            let line = list.lines().find(|line| line.starts_with("* tab_id=")).expect("a tab in front");
            line[9..].split(' ').next().unwrap().parse().unwrap()
        };
        let all = json!({ "all": true });
        let theirs = front(&tool("browser_list_tabs", all.clone()).unwrap());
        let opened = tool("browser_open_tab", json!({ "url": "https://example.com/" })).unwrap();
        let ours: i64 = opened.split("tab_id=").nth(1).unwrap().trim_end_matches(')').split(' ').next().unwrap().parse().unwrap();
        assert_eq!(front(&tool("browser_list_tabs", all.clone()).unwrap()), theirs, "it opens behind");
        for tab in [ours, theirs] {
            println!("{:?}", show_tab(tab, &mut tool));
            assert_eq!(front(&tool("browser_list_tabs", all.clone()).unwrap()), tab);
            println!("{}", crate::desktop_extra::list_windows(Some("Google Chrome")).unwrap());
        }
        let list = tool("browser_list_tabs", all).unwrap();
        println!("{list}");
        tool("browser_close_tab", json!({ "tab_id": ours })).unwrap();
    }

    #[test]
    fn only_a_requested_tab_is_shown_and_kept() {
        let shown = Mutex::new(HashSet::new());
        let open = |show: bool, allow: bool| open_and_show(&json!({"show":show}), &shown, |tool, args| match tool {
            "browser_open_tab" => Ok("tab_id=42 opened https://example.org/?tab_id=7".into()),
            "browser_select_tab" => {
                assert!(show);
                assert_eq!(args, json!({"tab_id":42,"bring_to_front":true}));
                if allow { Ok("tab 42 is reported active by Chrome and its window was brought to front".into()) } else { Err("foreground blocked".into()) }
            }
            _ => panic!("unexpected tool"),
        }).unwrap();
        assert!(!open(false, true).contains("shown"));
        assert!(open(true, false).contains("NOT shown"));
        assert!(lock(&shown).is_empty());
        assert!(open(true, true).contains("Already shown"));
        assert_eq!(*lock(&shown), HashSet::from([42]));
    }

    #[test]
    fn opening_a_page_starts_chrome_once_and_waits_for_it() {
        let run = |ready_after: usize| {
            let (mut tries, mut started) = (0, 0);
            let done = open_tab(&json!({ "url": "https://x.example" }), |name, args| {
                if name == "launch_app" {
                    started += 1;
                    return Ok("launched".into());
                }
                assert_eq!((name, args["url"].as_str()), ("browser_open_tab", Some("https://x.example")));
                tries += 1;
                if tries > ready_after { Ok("opened".into()) } else { Err("error: browser_open_tab could not reach Chrome: …".into()) }
            });
            (done, started)
        };
        assert_eq!(run(0), (Ok("opened".into()), 0), "Chrome is there");
        assert_eq!(run(3), (Ok("opened".into()), 1), "however often it has to ask");
        // Any other answer is final.
        let refused = open_tab(&json!({}), |name, _| {
            assert_eq!(name, "browser_open_tab");
            Err("error: blocked by the user's rules".into())
        });
        assert!(refused.unwrap_err().contains("blocked"));
    }

    /// With Chrome closed on this PC, opens a page and counts Chrome's windows:
    /// cargo test -- --ignored a_closed_chrome --nocapture
    #[test]
    #[ignore]
    fn a_page_opens_in_a_closed_chrome_in_one_window() {
        let mut browser = crate::browser::BrowserBridge::new();
        let mut tool = |name: &str, args: Value| {
            read_result(&crate::call_tool(&json!({ "name": name, "arguments": args }), None, &mut browser))
        };
        assert!(tool("browser_list_tabs", json!({})).is_err(), "close Chrome first");
        let began = Instant::now();
        println!("{:?} after {:?}", open_tab(&json!({ "url": "https://example.com/" }), &mut tool), began.elapsed());
        println!("{}", tool("browser_list_tabs", json!({ "all": true })).unwrap());
        let windows = crate::desktop_extra::list_windows(Some("Google Chrome")).unwrap();
        assert_eq!(windows.lines().count(), 1, "{windows}");
    }

    // ChatGPT's window, asked to mark its update button: the assistant marked
    // the "Invita i membri" button under it, by eye.
    #[test]
    fn a_place_judged_by_eye_is_answered_with_the_controls_there() {
        let listed = |id, line: &str, x, y, width, height| Listed { id, line: line.into(), rect: Rect::sized(x, y, width, height) };
        let controls = [
            listed(1, "Document \"ChatGPT\"", 0.0, 0.0, 1920.0, 1032.0),
            listed(36, "Button \"Apri menu del profilo\"", 8.0, 944.0, 160.0, 36.0),
            listed(37, "Button \"Aggiorna\"", 178.0, 948.0, 28.0, 28.0),
            listed(39, "Button \"Invita i membri del team\"", 14.0, 990.0, 230.0, 30.0),
            listed(48, "Edit \"Chiedi qualsiasi cosa\"", 730.0, 930.0, 700.0, 30.0),
        ];
        let near = beside(&controls, (205.0, 1005.0), 1.0, 8);
        assert_eq!(near[0], "e39 Button \"Invita i membri del team\" (right there)");
        assert_eq!(near[1], "e37 Button \"Aggiorna\" (43 px above)");
        assert_eq!(near.len(), 3, "neither the page nor what is far away: {near:?}");
        assert!(beside(&controls, (1000.0, 400.0), 1.0, 8).is_empty(), "a picture in the page has no control there");
    }

    // Ten marks for the settings of a page, all by eye: nine were in the
    // empty space beside the panel, on the toolbar and on the debugging bar.
    #[test]
    fn several_things_at_once_are_not_placed_by_eye_where_controls_are_listed() {
        let row = |id: u32, y: f64| Listed { id, line: format!("Button \"Voce {id}\""), rect: Rect::sized(1200.0, y, 90.0, 30.0) };
        let controls: Vec<Listed> = (1..=4).map(|id| row(id, f64::from(id) * 60.0)).collect();
        let ask = |places: &[(f64, f64)], insisted: bool| choose(places, insisted, &controls, |_| true);
        let empty = [(1700.0, 100.0), (1700.0, 700.0), (1700.0, 900.0)];
        let said = ask(&empty, false).unwrap();
        assert!(said.contains("e1 Button \"Voce 1\"") && said.contains("e4 ") && said.contains("p ids"), "{said}");
        assert_eq!(ask(&empty, true), None, "a picture has no controls: asked about once");
        let beside = [(1340.0, 75.0), (1700.0, 700.0)];
        assert!(ask(&beside, false).is_some() && ask(&beside, true).is_some(), "however often it insists");
        // One thing alone may be meant as it is.
        assert!(ask(&beside[..1], false).unwrap().contains("choose first") && ask(&beside[..1], true).is_none());
        assert!(choose(&empty, false, &[], |_| true).is_none(), "an app that lists nothing");
    }

    #[test]
    fn escape_is_pressed_only_when_the_person_asked() {
        for (name, key) in [("press_key", "escape"), ("press_key", "Esc"), ("browser_press_key", " Escape ")] {
            assert!(is_escape(&call(name, json!({ "key": key, "modifiers": [] }))), "{name} {key}");
        }
        assert!(!is_escape(&call("press_key", json!({ "key": "return" }))));
        assert!(!is_escape(&call("press_key", json!({ "key": "escape", "modifiers": ["ctrl"] }))), "the Start menu");
        let spoken = Arc::new(Mutex::new(Spoken::default()));
        lock(&spoken).heard("Annota tutte le impostazioni");
        assert!(!asked_to_close(&spoken, Duration::ZERO));
        // Written down only after the call has come.
        let late = Arc::clone(&spoken);
        let writing = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            lock(&late).heard(" e chiudi il pannello");
        });
        assert!(asked_to_close(&spoken, Duration::from_secs(5)));
        writing.join().unwrap();
    }

    #[test]
    fn only_a_place_without_an_element_is_asked_about_and_only_once() {
        assert_eq!(places("click", &json!({ "x": 5, "y": 6 })), [(5.0, 6.0)]);
        assert!(places("click", &json!({ "element_id": "e3" })).is_empty());
        assert!(places("scroll", &json!({ "x": 5, "y": 6 })).is_empty());
        let drawn = json!({ "annotations": [{ "kind": "circle", "x": 1, "y": 2 }, { "kind": "circle", "x": 300, "y": 4 }] });
        let two = places("annotate", &drawn);
        assert_eq!(two, [(1.0, 2.0), (300.0, 4.0)]);
        // An id on one is no excuse for the others.
        assert_eq!(places("annotate", &json!({ "annotations": [{ "element_id": "e1", "x": 9, "y": 9 }, { "x": 1, "y": 2 }] })), [(1.0, 2.0)]);
        let asked = Some((two.clone(), Instant::now()));
        assert!(insists(&asked, &two) && insists(&asked, &[(10.0, 12.0)]));
        assert!(!insists(&asked, &[(150.0, 4.0)]) && !insists(&None, &two));
    }

    /// The session that went wrong, on a real Chrome: shows a tab that is not
    /// this program's, reads it, runs the clicks in `CLICKS` (labels, by `|`),
    /// marks every control of the page by its p id, saves the screen to `OUT`
    /// and ends. Point `COMPUTER_USE_BRIDGE_SOCKET` at a throwaway Chrome's
    /// bridge, with the page in the tab called `TITLE`:
    /// cargo test -- --ignored a_real_page_is_marked --nocapture
    #[test]
    #[ignore = "acts on a real Chrome"]
    fn a_real_page_is_marked_control_by_control() {
        let var = |name: &str| std::env::var(name).unwrap_or_default();
        assert!(!var("COMPUTER_USE_BRIDGE_SOCKET").is_empty(), "not on the person's own Chrome");
        let (told, answers) = channel::<Done>();
        let (jobs, thread, _leaving) = start(false, Default::default(), Default::default(), Default::default(), move |done| {
            let _ = told.send(done);
        });
        let mut reading = 0;
        let mut ask = |name: &str, args: Value| {
            jobs.send(Work::Run(Job { calls: vec![call(name, args)], link: 1, reading })).unwrap();
            let done = answers.recv_timeout(Duration::from_secs(40)).unwrap();
            reading = done.reading;
            let (call, outcome) = done.outcomes.into_iter().next().unwrap();
            println!("{}", trace(&call, &outcome));
            outcome
        };
        // The extension joins a moment after the start.
        let until = Instant::now() + Duration::from_secs(15);
        while ask("browser_show_tab", json!({ "title": var("TITLE") })).is_err() {
            assert!(Instant::now() < until, "no such tab");
            thread::sleep(Duration::from_millis(500));
        }
        let front = ask("browser_show_tab", json!({ "title": var("TITLE") })).unwrap();
        let tab: i64 = front.rsplit("tab_id=").next().unwrap().trim_end_matches(')').parse().unwrap();
        let mut page = ask("browser_snapshot", json!({ "tab_id": tab })).expect("their tab, taken over");
        for label in var("CLICKS").split('|').filter(|label| !label.is_empty()) {
            let line = page.lines().find(|line| line.contains(&format!("\"{label}\""))).unwrap_or_else(|| panic!("no {label} in {page}"));
            let id = line.split(['[', ']']).nth(1).unwrap().to_string();
            page = ask("browser_click", json!({ "tab_id": tab, "index": id })).unwrap();
        }
        thread::sleep(Duration::from_millis(1200));
        let window = ask("get_app_state", json!({ "app": chrome_in_front().unwrap().1.to_string() })).unwrap();
        assert!(!window.contains("Leadhand\" ha"), "the bar is left out");
        assert!(ask("press_key", json!({ "key": "escape" })).unwrap_err().contains("did not ask"));
        let controls: Vec<(&str, &str)> = page.lines().filter_map(|line| line.strip_prefix("  [")?.split_once("] ")).collect();
        let marks: Vec<Value> = controls
            .iter()
            .take(20)
            .map(|(id, line)| json!({ "kind": "circle", "element_id": id, "text": line.split('"').nth(1).unwrap_or("?") }))
            .collect();
        let began = Instant::now();
        let drawn = ask("annotate", json!({ "annotations": marks }));
        println!("{:?}\n{}", began.elapsed(), drawn.as_ref().unwrap_or_else(|error| error));
        thread::sleep(Duration::from_millis(1500));
        if !var("OUT").is_empty() {
            let mut desktop = crate::platform::backend().unwrap();
            let shot = json!({ "name": "screenshot", "arguments": { "display": 0, "annotations": true, "max_width": 1920 } });
            let shot = crate::call_tool(&shot, Some(desktop.as_mut()), &mut BrowserBridge::inert());
            let image = shot["content"].as_array().unwrap().iter().find_map(|part| part["data"].as_str()).expect("a picture");
            use base64::Engine as _;
            std::fs::write(var("OUT"), base64::engine::general_purpose::STANDARD.decode(image).unwrap()).unwrap();
        }
        drop(jobs);
        let began = Instant::now();
        thread.unwrap().join().unwrap();
        println!("let go in {:?}", began.elapsed());
        assert!(drawn.is_ok());
    }

    /// Asks about a place in the window in front of this PC:
    /// cargo test -- --ignored the_controls_at_a_real_place --nocapture
    #[test]
    #[ignore]
    fn the_controls_at_a_real_place_are_named() {
        let at = std::env::var("PLACE").unwrap_or("205,1005".into());
        let (x, y) = at.split_once(',').unwrap();
        let place = (x.parse().unwrap(), y.parse().unwrap());
        let mut desktop = crate::platform::backend().unwrap();
        let mut browser = crate::browser::BrowserBridge::inert();
        let began = Instant::now();
        let choose = name_it(&[place], false, |pid| {
            let params = json!({ "name": "get_app_state", "arguments": { "app": pid.to_string() } });
            let outline = read_result(&crate::call_tool(&params, Some(&mut *desktop), &mut browser)).unwrap();
            listed(&outline, &mut *desktop)
        });
        println!("{:?}\n{}", began.elapsed(), choose.as_deref().unwrap_or("nothing there"));
    }

    #[test]
    fn a_failed_step_stops_the_ones_after_it() {
        let calls = vec![call("launch_app", json!({ "app": "x" })), call("type_text", json!({ "text": "secret" }))];
        let mut count = 0;
        let outcomes = run_together(Job { calls, link: 1, reading: 0 }, &mut 0, |_, _, _| {
            count += 1;
            Some(Err("no such app".into()))
        });
        assert_eq!((count, outcomes.len()), (1, 2), "every call is answered");
        assert!(outcomes[1].1.as_ref().unwrap_err().contains("not done"));
    }

    // Asked to annotate a page of settings, it gave the page's numbers as the
    // window's, pressed Chrome's own buttons, and tried an old number again
    // and again.
    #[test]
    fn a_pages_controls_are_not_taken_for_the_windows() {
        let page = "clicked in tab 5\n\nClaude  [https://claude.ai/]\n  [4] button \"Aspetto\"\n  [12] a \"[7] note\"\nplain [3] text";
        let marked = page_ids(page);
        assert!(marked.contains("\n  [p4] button \"Aspetto\"\n  [p12] a \"[7] note\"\nplain [3] text"), "{marked}");
        for index in [json!("p4"), json!("4"), json!("[p4]"), json!(4)] {
            let args = prepare(&call("browser_click", json!({ "tab_id": 5, "index": index })), None, false).unwrap();
            assert_eq!(args["index"], 4);
        }
        let window = prepare(&call("browser_click", json!({ "tab_id": 5, "index": "e4" })), None, false).unwrap_err();
        assert!(window.contains("start with p"), "{window}");
        let drawn = call("annotate", json!({ "annotations": [{ "kind": "circle", "element_id": "p4" }] }));
        assert_eq!(prepare(&drawn, None, false).unwrap(), drawn.args, "to mark it, the page's will do");
        assert!(prepare(&call("point_at", json!({ "element_id": "p4" })), None, false).is_ok());
        let gone = format!("not done: p4 is no longer on the page as it was; {PAGE_IDS}");
        assert_eq!(read_again(&drawn, &gone, Some(5)), Some(("browser_snapshot", json!({ "tab_id": 5 }))));
        let pressed = call("click", json!({ "element_id": "p4" }));
        let error = prepare(&pressed, None, false).unwrap_err();
        assert!(error.contains("starts with e"), "{error}");
        assert_eq!(read_again(&pressed, &error, Some(5)), Some(("get_app_state", json!({ "app": "frontmost" }))));
        assert!(prepare(&call("click", json!({ "element_id": "e4" })), None, false).is_ok());
    }

    #[test]
    fn old_ids_bring_the_state_as_it_is_now_and_other_failures_do_not() {
        let page = call("browser_click", json!({ "tab_id": 5, "index": "p77" }));
        let gone = "error: element 77 is no longer on the page";
        assert_eq!(read_again(&page, gone, None), Some(("browser_snapshot", json!({ "tab_id": 5 }))));
        assert_eq!(read_again(&page, STALE, None).unwrap().0, "browser_snapshot");
        let window = call("annotate", json!({}));
        assert_eq!(read_again(&window, "error: e15 changed since get_app_state (was …)", None).unwrap().0, "get_app_state");
        assert_eq!(read_again(&window, "error: annotate draws on Windows only", None), None);
        assert_eq!(read_again(&page, crate::user_stop::STOPPED_TEXT, None), None);
        for no in [NOT_ASKED, OUR_BAR] {
            assert_eq!(read_again(&window, no, Some(5)), None, "nothing to look up: {no}");
        }
        let named: HashMap<String, String> = super::super::reach::names("9736 (pid 9736)\n  [e4] Button \"Indietro\"\n    [e15] Button \"Luca\"\n  [p4] button");
        assert_eq!((named["e4"].as_str(), named.len()), ("Button \"Indietro\"", 2));
    }
}
