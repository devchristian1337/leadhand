//! How the voice assistant's tools reach the computer: every call to the
//! server goes through here, and what comes back is put as a person's
//! assistant needs it. A tab of the person's is taken over when a page tool
//! is pointed at it, and let go of however the session ends.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::core::BOOL;

use super::lock;
use super::marks::Page;
use crate::browser::BrowserBridge;
use crate::platform::Desktop;
use crate::platform::outline::{DISMISS, says_debugging};

/// The longest result handed to the model.
pub const MOST_TEXT: usize = 12_000;
/// Of a longer one, how much of its beginning is kept. The rest is its end:
/// that is where a dialog over the page is listed.
const HEAD_TEXT: usize = 5_000;

/// The voice assistant's name for its browser work. The same in every
/// session: that is how the next one can let go of what a session that was
/// killed still held (`take_back`).
pub const SESSION: &str = "leadhand-voice";

/// The tools that work in a page, and so take over the person's tab they are
/// pointed at. The others name a tab to do something with the tab itself.
const IN_A_PAGE: [&str; 7] = [
    "browser_snapshot",
    "browser_read",
    "browser_navigate",
    "browser_click",
    "browser_fill",
    "browser_press_key",
    "browser_scroll",
];

pub const NOT_OURS: &str = "not one of this agent's tabs";

pub struct Reach {
    pub desktop: Option<Box<dyn Desktop>>,
    pub browser: BrowserBridge,
    look_only: bool,
    leaving: LettingGo,
    /// The window's controls by id, as they were read last. Not always what
    /// the model was told last: some calls read the window for themselves.
    now: HashMap<String, String>,
    told: HashMap<String, String>,
    /// The reading the model was given last, with what is in what.
    pub outline: String,
    /// The page whose controls the model was given last.
    pub page: Option<Page>,
}

impl Reach {
    pub fn new(look_only: bool, browser: BrowserBridge, leaving: LettingGo) -> Self {
        let desktop = crate::platform::backend().map_err(|error| eprintln!("leadhand: voice: {error}")).ok();
        Self { desktop, browser, look_only, leaving, now: HashMap::new(), told: HashMap::new(), outline: String::new(), page: None }
    }

    /// Run one of the server's tools, and give its whole answer.
    pub fn whole(&mut self, name: &str, args: Value) -> Result<String, String> {
        if self.leaving.over() {
            return Err("not done: the session is over".into());
        }
        let look_only = self.look_only;
        let (desktop, browser) = (&mut self.desktop, &mut self.browser);
        let said = taking_over(name, args, look_only, |name, mut args| {
            if name.starts_with("browser_") {
                args["session_id"] = json!(SESSION);
            }
            whole_result(&crate::call_tool(&json!({ "name": name, "arguments": args }), desktop.as_deref_mut(), browser))
        });
        let tidy = |text: String| without_own_bar(&text).replace(DISMISS, "");
        let said = said.map(tidy).map_err(tidy);
        if !name.starts_with("browser_") {
            let (Ok(text) | Err(text)) = &said;
            let read = names(text);
            if !read.is_empty() {
                self.now = read;
            }
        }
        said
    }

    /// The same, cut to what a voice model should have to read.
    pub fn tool(&mut self, name: &str, args: Value) -> Result<String, String> {
        self.whole(name, args).map(cut).map_err(cut)
    }

    /// Tabs the person was shown (`LettingGo::shown`).
    pub fn shown(&self) -> Arc<Mutex<HashSet<i64>>> {
        Arc::clone(&self.leaving.shown)
    }

    /// What the window's control of this id is, as the model was told.
    pub fn named(&self, id: &str) -> Option<&String> {
        self.told.get(id)
    }

    /// The model is about to be given this.
    pub fn tell(&mut self, text: &str) {
        let read = names(text);
        if !read.is_empty() {
            self.told = read;
            self.outline = text.to_string();
        }
    }

    /// Whether an id of the window in `args` is another control by now than
    /// the one the model was told of.
    pub fn moved(&self, args: &Value) -> bool {
        match args {
            Value::Array(items) => items.iter().any(|item| self.moved(item)),
            Value::Object(fields) => fields.iter().any(|(name, field)| match field.as_str() {
                Some(id) if name.ends_with("element_id") => {
                    // What it holds may have changed since; what it is may not.
                    let what = |names: &HashMap<String, String>| names.get(id).map(|line| line.split(" = ").next().unwrap_or(line).to_string());
                    what(&self.told).is_some_and(|told| what(&self.now).is_none_or(|now| now != told))
                }
                Some(_) => false,
                None => self.moved(field),
            }),
            _ => false,
        }
    }
}

/// Call a tool, and once more when it works in a page of a tab that is the
/// person's: taken over in between. Shown their tab, which was handed back at
/// once, the assistant was refused when it went on to read it.
fn taking_over(
    name: &str,
    args: Value,
    look_only: bool,
    mut tool: impl FnMut(&str, Value) -> Result<String, String>,
) -> Result<String, String> {
    let said = tool(name, args.clone());
    match &said {
        Err(error) if error.contains(NOT_OURS) && IN_A_PAGE.contains(&name) && !look_only => {}
        _ => return said,
    }
    match tool("browser_use_tab", json!({ "tab_id": args["tab_id"] })) {
        Ok(_) => tool(name, args),
        // Closed since: the first answer says by whom.
        Err(error) if error.contains("there is no open tab") => said,
        Err(error) => Err(error),
    }
}

/// The window's controls in a reading, by id: `Button "Indietro"`.
pub fn names(text: &str) -> HashMap<String, String> {
    let line = |line: &str| {
        let (id, control) = line.trim_start().strip_prefix('[')?.split_once("] ")?;
        id.strip_prefix('e')?.parse::<u32>().ok()?;
        Some((id.to_string(), control.chars().take(60).collect()))
    };
    text.lines().filter_map(line).collect()
}

/// A reading without the bar that Chrome shows while a tab is driven. Asked to
/// annotate a page, the assistant pressed the bar's "Annulla" to have it out
/// of the way, which cut it off from the page.
pub fn without_own_bar(text: &str) -> String {
    if !text.lines().any(|line| line.contains("Leadhand")) {
        return text.to_string();
    }
    let lines: Vec<&str> = text.lines().collect();
    let depth = |line: &str| line.len() - line.trim_start().len();
    let mut kept = Vec::with_capacity(lines.len());
    let mut at = 0;
    while at < lines.len() {
        let line = lines[at];
        let inside = lines[at + 1..].iter().take_while(|inner| !inner.trim().is_empty() && depth(inner) > depth(line)).count();
        let bar = line.trim_start().starts_with("Window \"")
            && inside <= 12
            // Not a window that has the bar in it.
            && !lines[at + 1..=at + inside].iter().any(|inner| inner.contains("Window \"") || inner.contains("Document"))
            && lines[at + 1..=at + inside].iter().any(|inner| {
                inner.split_once("Text \"").and_then(|(_, rest)| rest.strip_suffix('"')).is_some_and(says_debugging)
            });
        if bar {
            at += inside + 1;
        } else {
            kept.push(line);
            at += 1;
        }
    }
    kept.join("\n")
}

/// A tool result's text.
pub fn whole_result(result: &Value) -> Result<String, String> {
    let texts: Vec<&str> =
        result["content"].as_array().into_iter().flatten().filter_map(|item| item["text"].as_str()).collect();
    let text = texts.join("\n");
    if result["isError"].as_bool() == Some(true) { Err(text) } else { Ok(text) }
}

pub fn cut(text: String) -> String {
    let count = text.chars().count();
    if count <= MOST_TEXT {
        return text;
    }
    let head: String = text.chars().take(HEAD_TEXT).collect();
    let tail: String = text.chars().skip(count - (MOST_TEXT - HEAD_TEXT)).collect();
    format!("{head}\n… cut here: pass query to read what is missing …\n{tail}")
}

// ---------------------------------------------------------------- letting go

/// How long the end of a session may wait for Chrome. Windows gives a program
/// whose console is closed five seconds.
const LET_GO_WITHIN: Duration = Duration::from_millis(4500);
/// How long after the start the extension may take to answer.
const JOINS_WITHIN: Duration = Duration::from_secs(12);

/// Gives the person's tabs back. The tools' thread did this when it ended,
/// but it does not end while a call is running, nor when the terminal is
/// closed or Ctrl+C pressed: so whoever ends the session does it.
#[derive(Clone)]
pub struct LettingGo {
    browser: BrowserBridge,
    /// Tabs the person was shown: theirs to keep when the session ends.
    pub shown: Arc<Mutex<HashSet<i64>>>,
    over: Arc<AtomicBool>,
    /// Held while it is being done; true once it was.
    done: Arc<Mutex<bool>>,
}

impl LettingGo {
    pub fn new(browser: &BrowserBridge) -> Self {
        Self { browser: browser.clone(), shown: Arc::default(), over: Arc::default(), done: Arc::default() }
    }

    pub fn over(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }

    /// End the session's work in Chrome. Does nothing the second time, and
    /// what Chrome has not answered in time it does by itself: the extension
    /// has been told.
    pub fn now(&self) {
        self.over.store(true, Ordering::SeqCst);
        let mut done = lock(&self.done);
        if std::mem::replace(&mut *done, true) || !self.browser.is_connected() {
            return;
        }
        let mut browser = self.browser.clone();
        let shown: Vec<i64> = lock(&self.shown).drain().collect();
        let (told, finished) = channel();
        let _ = thread::Builder::new().name("leadhand-voice-let-go".into()).spawn(move || {
            hand_back(shown, |command, args| browser.call(command, &args));
            let _ = told.send(());
        });
        let _ = finished.recv_timeout(LET_GO_WITHIN);
    }

    /// Do it as well when the terminal is closed, on Ctrl+C, and at sign-out.
    pub fn also_with_the_console(&self) {
        static ENDING: OnceLock<LettingGo> = OnceLock::new();
        unsafe extern "system" fn ended(_: u32) -> BOOL {
            if let Some(leaving) = ENDING.get() {
                leaving.now();
            }
            // Not handled: the program ends as it would have.
            BOOL(0)
        }
        if ENDING.set(self.clone()).is_ok() {
            let _ = unsafe { SetConsoleCtrlHandler(Some(ended), true) };
        }
    }

    /// Let go of what a session that was killed still holds: with no other
    /// Leadhand running, nobody has told Chrome that it is gone.
    pub fn take_back(&self) {
        let (mut browser, leaving) = (self.browser.clone(), self.clone());
        let _ = thread::Builder::new().name("leadhand-voice-take-back".into()).spawn(move || {
            let until = Instant::now() + JOINS_WITHIN;
            while !browser.is_connected() {
                if leaving.over() || Instant::now() >= until {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
            let Ok(listed) = browser.call_value("list_tabs", &json!({ "all": true, "session_id": SESSION })) else { return };
            for tab in left_behind(&listed) {
                let args = json!({ "tab_id": tab, "session_id": SESSION });
                if browser.call("use_tab", &args).is_ok() {
                    let _ = browser.call("release_tab", &args);
                }
            }
        });
    }
}

/// Lets go when it goes out of scope, a panic included.
pub struct AtTheEnd(pub LettingGo);

impl Drop for AtTheEnd {
    fn drop(&mut self) {
        self.0.now();
    }
}

fn hand_back(shown: Vec<i64>, mut browser: impl FnMut(&str, Value) -> Result<String, String>) {
    for tab in shown {
        // Fails for one that was theirs, or is closed already.
        let _ = browser("release_tab", json!({ "tab_id": tab, "session_id": SESSION }));
    }
    let _ = browser("close_client_tabs", json!({}));
}

/// The tabs an earlier session of the voice assistant never let go of.
fn left_behind(listed: &Value) -> Vec<i64> {
    let tabs = listed["tabs"].as_array().into_iter().flatten();
    tabs.filter(|tab| tab["sameSession"] == true).filter_map(|tab| tab["tabId"].as_i64()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Chrome 159, a page of settings with the bar up.
    const READING: &str = "9736 (pid 9736), 1 window(s)\n\n── window 0: \"Prova - Google Chrome\"  window_id=33\nWindow \"Prova - Google Chrome\"\n    Pane\n      [e4] Button \"Indietro\"\n      Group\n        Window \"Barra delle informazioni\"\n            [e5] Text \"\"Leadhand\" ha iniziato il debug del browser\"\n              [e6] Text \"\"Leadhand\" ha iniziato il debug del browser\"\n            [e7] Button \"Annulla\"\n            [e8] Button \"Chiudi\"\n      [e9] Document \"Prova\"\n        [e10] Button \"Annulla\"";

    #[test]
    fn the_bar_that_says_a_tab_is_driven_is_left_out() {
        let kept = without_own_bar(READING);
        assert!(!kept.contains("Leadhand") && !kept.contains("[e7]") && !kept.contains("[e8]"), "{kept}");
        assert!(kept.contains("[e4]") && kept.ends_with("[e9] Document \"Prova\"\n        [e10] Button \"Annulla\""), "{kept}");
        // Chrome's other questions are the person's to answer.
        for other in [
            "Window \"Rimuovere l'estensione?\"\n  [e1] Text \"Rimuovere \"Leadhand\"?\"\n  [e2] Button \"Annulla\"",
            "Window \"Barra delle informazioni\"\n  [e1] Text \"Ripristinare le pagine?\"\n  [e2] Button \"Ripristina\"\nWindow \"Leadhand\"",
        ] {
            assert_eq!(without_own_bar(other), other);
        }
    }

    // "Vai nel primo tab": shown, handed back, and then it could not be read.
    #[test]
    fn a_page_tool_takes_over_the_persons_tab_it_is_pointed_at() {
        let run = |name: &str, look_only: bool, refused: &str| {
            let (mut held, mut asked) = (false, Vec::new());
            let done = taking_over(name, json!({ "tab_id": 7, "index": 4 }), look_only, |name, args| {
                assert_eq!(args["tab_id"], 7);
                asked.push(name.trim_start_matches("browser_").to_string());
                match name {
                    "browser_use_tab" if refused.is_empty() => {
                        held = true;
                        Ok(String::new())
                    }
                    "browser_use_tab" => Err(refused.into()),
                    _ if held => Ok("done".into()),
                    _ => Err(format!("error: tab 7 is {NOT_OURS}")),
                }
            });
            (done, asked.join(" "))
        };
        assert_eq!(run("browser_snapshot", false, ""), (Ok("done".into()), "snapshot use_tab snapshot".into()));
        assert_eq!(run("browser_click", false, "").1, "click use_tab click");
        assert_eq!(run("browser_release_tab", false, "").1, "release_tab", "nothing to work in");
        assert_eq!(run("browser_select_tab", false, "").1, "select_tab", "showing it hands it back by itself");
        assert_eq!(run("browser_snapshot", true, "").1, "snapshot", "a session that only looks takes nothing");
        // Another agent's, or a page Chrome keeps to itself: said as it is.
        assert_eq!(run("browser_read", false, "in use by another agent").0, Err("in use by another agent".into()));
        assert!(run("browser_read", false, "there is no open tab with id 7").0.unwrap_err().contains(NOT_OURS));
        // Any other failure is not made better by a second try.
        let mut tries = 0;
        let failed = taking_over("browser_click", json!({ "tab_id": 7 }), false, |_, _| {
            tries += 1;
            Err("no longer on the page".into())
        });
        assert!(failed.is_err() && tries == 1);
    }

    #[test]
    fn an_id_that_became_another_control_is_noticed() {
        let inert = BrowserBridge::inert();
        let leaving = LettingGo::new(&inert);
        let mut reach = Reach { desktop: None, browser: inert, look_only: false, leaving, now: HashMap::new(), told: HashMap::new(), outline: String::new(), page: None };
        reach.tell("[e1] Button \"Indietro\"\n[e2] Edit \"Nome\" = \"a\"\n[e3] Button \"Invia\"");
        reach.now = names("[e1] Button \"Indietro\"\n[e2] Edit \"Nome\" = \"abc\"\n[e3] Button \"Elimina\"");
        assert!(!reach.moved(&json!({ "element_id": "e1" })) && !reach.moved(&json!({ "element_id": "e2" })));
        assert!(reach.moved(&json!({ "annotations": [{ "element_id": "e1" }, { "element_id": "e3" }] })));
        assert!(!reach.moved(&json!({ "element_id": "e77" })), "left for the tool to answer");
        reach.tell("done, nothing read");
        assert_eq!(reach.named("e1").map(String::as_str), Some("Button \"Indietro\""));
    }

    #[test]
    fn at_the_end_the_tabs_go_back_once_and_no_tool_runs_after() {
        let mut asked = Vec::new();
        hand_back(vec![4], |command, args| {
            asked.push(format!("{command} {}", args["tab_id"]));
            Err("already closed".into())
        });
        assert_eq!(asked, ["release_tab 4", "close_client_tabs null"], "one that fails does not stop the rest");

        let inert = BrowserBridge::inert();
        let leaving = LettingGo::new(&inert);
        let mut reach = Reach { desktop: None, browser: inert, look_only: false, leaving: leaving.clone(), now: HashMap::new(), told: HashMap::new(), outline: String::new(), page: None };
        let panicked = thread::spawn({
            let leaving = leaving.clone();
            move || {
                let _end = AtTheEnd(leaving);
                panic!("a tool went wrong (this test means it to)");
            }
        });
        assert!(panicked.join().is_err() && leaving.over() && *lock(&leaving.done), "let go after a panic too");
        assert!(reach.whole("browser_use_tab", json!({ "tab_id": 4 })).unwrap_err().contains("session is over"));
        leaving.now();
    }

    #[test]
    fn what_a_killed_session_held_is_found_again() {
        let tabs = json!({ "tabs": [
            { "tabId": 1, "sameSession": false, "otherAgent": true },
            { "tabId": 2, "sameSession": true, "otherAgent": true },
            { "tabId": 3, "owned": true }
        ] });
        assert_eq!(left_behind(&tabs), [2]);
        assert!(left_behind(&json!({})).is_empty());
    }

    #[test]
    fn results_are_text_and_not_too_much_of_it() {
        let read = |text: String, error: bool| whole_result(&crate::text_result(text, error)).map(cut).map_err(cut);
        assert_eq!(read("done".into(), false), Ok("done".into()));
        assert_eq!(read("error: no".into(), true), Err("error: no".into()));
        let long = read("è".repeat(MOST_TEXT + 5), false).unwrap();
        assert!(long.contains("cut here") && long.chars().count() < MOST_TEXT + 100);
        let dialog = format!("window\n{}\ndialog", "x\n".repeat(MOST_TEXT));
        let long = read(dialog, false).unwrap();
        assert!(long.starts_with("window") && long.ends_with("dialog"), "a dialog is listed last");
    }
}
