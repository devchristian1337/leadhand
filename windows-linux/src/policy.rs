//! The user's Computer Use policy: which apps and sites the agent may use.
//!
//! A JSON file — `COMPUTER_USE_POLICY` if set, else `policy.json` in the
//! support directory — shaped like
//!
//! ```json
//! { "apps":  { "Keychain Access": "block", "Messages": "ask" },
//!   "sites": { "bank.example": "block", "mail.google.com": "ask", "*": "allow" } }
//! ```
//!
//! `"foreground"` (one rule, not a map) says whether the agent may take the
//! screen from the user: bring a window to the front, borrow the foreground
//! for a keystroke, move the real pointer, or raise a Chrome tab's window.
//! Under `block` those calls refuse with `foreground_required` and work that
//! runs in the background still goes ahead; a tool argument cannot override it.
//!
//! Each rule is `allow`, `ask` (the user approves once per server process) or
//! `block`. Apps match their name or id exactly, ignoring case; sites match a
//! host and its subdomains, and the most specific pattern wins. `*` sets the
//! default, which is otherwise `allow`. The file is re-read whenever it
//! changes, so an edit applies to servers that are already running.
//!
//! Site rules are enforced by the Chrome extension, which knows what page a tab
//! is on at the moment of the action; this side only forwards them. A file that
//! does not parse blocks everything it could have covered rather than being
//! ignored: a typo must not quietly turn a block into an allow.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use serde_json::{Value, json};

use crate::platform::{DesktopError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    Allow,
    Ask,
    Block,
}

impl Rule {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "allow" => Some(Self::Allow),
            "ask" => Some(Self::Ask),
            "block" => Some(Self::Block),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Block => "block",
        }
    }
}

#[derive(Debug, Default)]
pub struct Policy {
    apps: Vec<(String, Rule)>,
    sites: Vec<(String, Rule)>,
    /// Taking the foreground or the real pointer; unset means allow.
    foreground: Option<Rule>,
    /// browser_evaluate: `allow` or `block`; unset means block.
    evaluate: Option<Rule>,
    /// Why the file could not be used, when it exists but is not valid.
    error: Option<String>,
}

impl Policy {
    pub fn parse(text: &str) -> std::result::Result<Self, String> {
        let root: Value = serde_json::from_str(text).map_err(|error| format!("not valid JSON: {error}"))?;
        let Some(root) = root.as_object() else {
            return Err("the top level must be an object with \"apps\", \"sites\", \"foreground\" and/or \"evaluate\"".into());
        };
        let section = |key: &str| -> std::result::Result<Vec<(String, Rule)>, String> {
            match root.get(key) {
                None | Some(Value::Null) => Ok(Vec::new()),
                Some(Value::Object(map)) => map
                    .iter()
                    .map(|(pattern, rule)| {
                        rule.as_str()
                            .and_then(Rule::parse)
                            .map(|rule| (pattern.trim().to_lowercase(), rule))
                            .ok_or_else(|| format!("\"{key}\".\"{pattern}\" must be \"allow\", \"ask\" or \"block\""))
                    })
                    .collect(),
                Some(_) => Err(format!("\"{key}\" must be an object of pattern → rule")),
            }
        };
        let foreground = match root.get("foreground") {
            None | Some(Value::Null) => None,
            Some(rule) => Some(
                rule.as_str()
                    .and_then(Rule::parse)
                    .ok_or("\"foreground\" must be \"allow\", \"ask\" or \"block\"")?,
            ),
        };
        // Only allow or block: an approval prompt for each script would be
        // approving code the user cannot be expected to read.
        let evaluate = match root.get("evaluate") {
            None | Some(Value::Null) => None,
            Some(rule) => Some(
                rule.as_str()
                    .and_then(Rule::parse)
                    .filter(|rule| *rule != Rule::Ask)
                    .ok_or("\"evaluate\" must be \"allow\" or \"block\"")?,
            ),
        };
        Ok(Self { apps: section("apps")?, sites: section("sites")?, foreground, evaluate, error: None })
    }

    /// The rule for an app, matched on its name or id.
    pub fn app_rule(&self, name: &str, id: &str) -> Rule {
        if self.error.is_some() {
            return Rule::Block;
        }
        let (name, id) = (name.trim().to_lowercase(), id.trim().to_lowercase());
        self.apps
            .iter()
            .find(|(pattern, _)| pattern != "*" && (*pattern == name || *pattern == id))
            .or_else(|| self.apps.iter().find(|(pattern, _)| pattern == "*"))
            .map_or(Rule::Allow, |(_, rule)| *rule)
    }

    /// The rule for an app known by several names: a Store app's window title,
    /// what other languages call it, its AppID and the host that frames it.
    /// Any of them can be what the user wrote, and when several rules match
    /// the strictest holds.
    pub fn rule_for_names(&self, names: &[String]) -> Rule {
        if self.error.is_some() {
            return Rule::Block;
        }
        let names: Vec<String> = names.iter().map(|name| name.trim().to_lowercase()).collect();
        let strictness = |rule: Rule| match rule {
            Rule::Allow => 0,
            Rule::Ask => 1,
            Rule::Block => 2,
        };
        self.apps
            .iter()
            .filter(|(pattern, _)| pattern != "*" && names.contains(pattern))
            .map(|(_, rule)| *rule)
            .max_by_key(|rule| strictness(*rule))
            .or_else(|| self.apps.iter().find(|(pattern, _)| pattern == "*").map(|(_, rule)| *rule))
            .unwrap_or(Rule::Allow)
    }

    /// Whether anything about apps needs checking: rules, or a broken file.
    pub fn has_app_rules(&self) -> bool {
        !self.apps.is_empty() || self.error.is_some()
    }

    pub fn has_site_rules(&self) -> bool {
        !self.sites.is_empty()
    }

    pub fn sites_ask(&self) -> bool {
        self.sites.iter().any(|(_, rule)| *rule == Rule::Ask)
    }

    /// The site rules in the shape the extension takes.
    pub fn sites_json(&self) -> Value {
        Value::Array(
            self.sites
                .iter()
                .map(|(pattern, rule)| json!({ "pattern": pattern, "rule": rule.as_str() }))
                .collect(),
        )
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Whether browser_evaluate may run: only when the user set
    /// `"evaluate": "allow"`. A broken file blocks it like everything else.
    pub fn evaluate_allowed(&self) -> bool {
        self.error.is_none() && self.evaluate == Some(Rule::Allow)
    }

    /// Whether the agent may take the foreground or the real pointer. A broken
    /// file blocks it, like everything else the file could have covered.
    pub fn foreground_rule(&self) -> Rule {
        if self.error.is_some() {
            return Rule::Block;
        }
        self.foreground.unwrap_or(Rule::Allow)
    }
}

/// browser_evaluate's refusal while the user has not turned it on, naming the
/// file where they can.
pub fn evaluate_off_message() -> String {
    let path = policy_path().map_or_else(|| "policy.json".to_string(), |path| path.display().to_string());
    format!(
        "browser_evaluate is off. The user can turn it on by setting \"evaluate\": \"allow\" in policy.json ({path}); \
         site rules still apply."
    )
}

fn policy_path() -> Option<PathBuf> {
    if let Some(path) = crate::identity::env_var("POLICY").filter(|path| !path.trim().is_empty()) {
        return Some(PathBuf::from(path));
    }
    crate::identity::get().support_dir().map(|dir| dir.join("policy.json"))
}

struct Cached {
    path: Option<PathBuf>,
    stamp: Option<(SystemTime, u64)>,
    policy: Arc<Policy>,
}

/// The current policy, re-read only when the file's path, size or mtime moved.
pub fn current() -> Arc<Policy> {
    static CACHE: OnceLock<Mutex<Option<Cached>>> = OnceLock::new();
    let path = policy_path();
    let stamp = path
        .as_ref()
        .and_then(|path| std::fs::metadata(path).ok())
        .map(|meta| (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len()));
    let mut cache = CACHE.get_or_init(|| Mutex::new(None)).lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some(cached) = cache.as_ref()
        && cached.path == path
        && cached.stamp == stamp
    {
        return Arc::clone(&cached.policy);
    }
    let policy = match (&path, stamp) {
        (Some(path), Some(_)) => match std::fs::read_to_string(path) {
            Ok(text) => Policy::parse(&text).unwrap_or_else(|reason| Policy {
                error: Some(format!("the Computer Use policy file {} is invalid: {reason}", path.display())),
                ..Policy::default()
            }),
            Err(error) => Policy {
                error: Some(format!("the Computer Use policy file {} cannot be read: {error}", path.display())),
                ..Policy::default()
            },
        },
        _ => Policy::default(),
    };
    let policy = Arc::new(policy);
    *cache = Some(Cached { path, stamp, policy: Arc::clone(&policy) });
    policy
}

fn approved() -> &'static Mutex<HashSet<String>> {
    static APPROVED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    APPROVED.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Refuse an app the policy blocks, and ask the user about one it marks `ask`.
pub fn check_app(name: &str, id: &str) -> Result<()> {
    let policy = current();
    if let Some(error) = policy.error() {
        return Err(DesktopError::new(format!("{error} — fix it before using apps")));
    }
    enforce(policy.app_rule(name, id), name, id)
}

/// `check_app` for an app that goes by several names (see `rule_for_names`).
/// `name` is what the user is shown, `id` what an approval is remembered by.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn check_names(name: &str, id: &str, names: &[String]) -> Result<()> {
    let policy = current();
    if let Some(error) = policy.error() {
        return Err(DesktopError::new(format!("{error} — fix it before using apps")));
    }
    enforce(policy.rule_for_names(names), name, id)
}

fn enforce(rule: Rule, name: &str, id: &str) -> Result<()> {
    match rule {
        Rule::Allow => Ok(()),
        Rule::Block => Err(DesktopError::new(format!(
            "{name} is blocked by the user's Computer Use policy — do not try to reach it another way"
        ))),
        Rule::Ask => {
            let key = id.trim().to_lowercase();
            if approved().lock().unwrap_or_else(|poison| poison.into_inner()).contains(&key) {
                return Ok(());
            }
            match confirm(
                "Computer Use",
                &format!("Let the agent use {name}?\n\nYour Computer Use policy asks before the agent reads or controls this app. Allowing it lasts until this agent session ends."),
            ) {
                Some(true) => {
                    approved().lock().unwrap_or_else(|poison| poison.into_inner()).insert(key);
                    Ok(())
                }
                Some(false) => Err(DesktopError::new(format!("the user declined to let the agent use {name}"))),
                None => Err(DesktopError::new(format!(
                    "{name} needs the user's approval under their Computer Use policy, and no approval prompt could be shown here — ask the user to change the rule to allow"
                ))),
            }
        }
    }
}

/// Check the user's `"foreground"` rule before `action` (what is about to take
/// the screen, in words) takes the foreground window or the real pointer. Called
/// before anything moves, so a refusal leaves the user's screen as it was.
/// Remote control is exempt: there the user is the one driving.
pub fn check_foreground(action: &str) -> Result<()> {
    if crate::identity::remote_control() {
        return Ok(());
    }
    let policy = current();
    match policy.foreground_rule() {
        Rule::Allow => Ok(()),
        Rule::Block => Err(foreground_required(action, policy.error())),
        Rule::Ask => {
            const KEY: &str = "\u{0}foreground";
            if approved().lock().unwrap_or_else(|poison| poison.into_inner()).contains(KEY) {
                return Ok(());
            }
            match confirm(
                "Computer Use",
                &format!(
                    "Let the agent take over the screen?\n\nTo {action}, it needs to bring a window to the front or move your pointer. Your Computer Use policy asks first. Allowing it lasts until this agent session ends."
                ),
            ) {
                Some(true) => {
                    approved().lock().unwrap_or_else(|poison| poison.into_inner()).insert(KEY.to_string());
                    Ok(())
                }
                Some(false) => Err(DesktopError::new(format!(
                    "foreground_required: the user declined to let the agent take over the screen to {action}; nothing was done. Keep to actions that work in the background, or ask the user to do this step"
                ))),
                None => Err(foreground_required(action, None)),
            }
        }
    }
}

fn foreground_required(action: &str, broken: Option<&str>) -> DesktopError {
    let why = match broken {
        Some(error) => format!("{error}, which keeps the agent in the background until it is fixed"),
        None => "the user's Computer Use policy keeps the agent in the background (\"foreground\" is not \"allow\")".to_string(),
    };
    DesktopError::new(format!(
        "foreground_required: to {action} the agent would have to take the foreground window or the real pointer, and {why}; nothing was done. Use an action that works in the background (an element_id click, set_value, the browser_* tools), or ask the user to do this step or change the rule"
    ))
}

/// Seconds an approval prompt waits before counting as a refusal.
#[cfg(any(windows, target_os = "linux"))]
const PROMPT_TIMEOUT_SECS: u64 = 120;
/// How often a prompt's answer, and whether it is still wanted, are looked at.
#[cfg(any(windows, target_os = "linux", test))]
const PROMPT_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Ask the user yes or no. `None` when no prompt can be shown on this system.
#[cfg(windows)]
fn confirm(title: &str, message: &str) -> Option<bool> {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        IDYES, MB_ICONQUESTION, MB_SETFOREGROUND, MB_SYSTEMMODAL, MB_TOPMOST, MB_YESNO, MessageBoxW,
    };
    use windows::core::{HSTRING, PCWSTR};
    let (title, message) = (HSTRING::from(title), HSTRING::from(message));
    let (sender, receiver) = std::sync::mpsc::channel();
    // A message box blocks its thread until answered; waiting on a channel lets
    // an unanswered prompt count as "no" instead of stalling the server.
    let thread = std::sync::Arc::new(AtomicU32::new(0));
    let box_thread = thread.clone();
    std::thread::spawn(move || {
        box_thread.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
        let answer = unsafe {
            MessageBoxW(
                None,
                PCWSTR(message.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_YESNO | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND | MB_SYSTEMMODAL,
            )
        };
        let _ = sender.send(answer == IDYES);
    });
    let deadline = Instant::now() + Duration::from_secs(PROMPT_TIMEOUT_SECS);
    // A prompt nobody waits for any more is taken down, or a "Yes" given to it
    // later would do nothing. The box may still be on its way up, so this is
    // tried for a moment.
    let give_up = deadline + Duration::from_secs(1);
    let mut dropped: Option<Instant> = None;
    loop {
        match receiver.recv_timeout(PROMPT_POLL) {
            Ok(answer) => return Some(answer),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Some(false),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        let now = Instant::now();
        if now < deadline && !crate::cancel::requested() {
            continue;
        }
        if now >= give_up || dropped.is_some_and(|since| now.duration_since(since) >= Duration::from_secs(1)) {
            return Some(false);
        }
        dropped.get_or_insert(now);
        answer_no(thread.load(Ordering::SeqCst));
    }
}

/// Press "No" in the message box `thread` shows. A Yes/No box ignores being
/// asked to close.
#[cfg(windows)]
fn answer_no(thread: u32) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, GetClassNameW, IDNO, PostMessageW, WM_COMMAND};
    use windows::core::BOOL;
    unsafe extern "system" fn press(window: HWND, _: LPARAM) -> BOOL {
        let mut class = [0u16; 16];
        let length = unsafe { GetClassNameW(window, &mut class) }.max(0) as usize;
        // The class of every dialog box.
        if String::from_utf16_lossy(&class[..length]) == "#32770" {
            let _ = unsafe { PostMessageW(Some(window), WM_COMMAND, WPARAM(IDNO.0 as usize), LPARAM(0)) };
        }
        true.into()
    }
    if thread != 0 {
        let _ = unsafe { EnumThreadWindows(thread, Some(press), LPARAM(0)) };
    }
}

#[cfg(target_os = "linux")]
fn confirm(title: &str, message: &str) -> Option<bool> {
    use std::process::{Command, Stdio};
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(PROMPT_TIMEOUT_SECS);
    let mut zenity = Command::new("zenity");
    zenity.args(["--question", "--title", title, "--text", message, "--no-wrap"]);
    let mut kdialog = Command::new("kdialog");
    kdialog.args(["--title", title, "--yesno", message]);
    let child = [zenity, kdialog].into_iter().find_map(|mut prompt| prompt.stdin(Stdio::null()).spawn().ok())?;
    Some(said_yes(child, deadline, &crate::cancel::requested))
}

/// Wait for a prompt run as a program: yes is a clean exit. One left without
/// an answer, or no longer wanted, is ended and counts as no.
#[cfg(any(target_os = "linux", test))]
fn said_yes(mut prompt: std::process::Child, deadline: std::time::Instant, unwanted: &dyn Fn() -> bool) -> bool {
    loop {
        match prompt.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if std::time::Instant::now() < deadline && !unwanted() => std::thread::sleep(PROMPT_POLL),
            _ => {
                let _ = prompt.kill();
                let _ = prompt.wait();
                return false;
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn confirm(_title: &str, _message: &str) -> Option<bool> {
    None
}

#[cfg(test)]
mod tests {
    use super::{Policy, Rule};

    /// Not a test of its own: the prompt `a_prompt_run_as_a_program…` starts.
    #[test]
    fn prompt_stand_in() {
        if let Ok(seconds) = std::env::var("LEADHAND_TEST_PROMPT_SECS") {
            std::thread::sleep(std::time::Duration::from_secs(seconds.parse().unwrap()));
        }
    }

    // On Linux the prompt held the server until it was answered, also once the
    // client had cancelled the request it was for.
    #[test]
    fn a_prompt_run_as_a_program_ends_when_it_is_not_wanted() {
        use std::time::{Duration, Instant};
        let prompt = |seconds: &str| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "policy::tests::prompt_stand_in"])
                .env("LEADHAND_TEST_PROMPT_SECS", seconds)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        };
        let far = || Instant::now() + Duration::from_secs(60);
        assert!(super::said_yes(prompt("0"), far(), &|| false), "a clean exit is a yes");
        let began = Instant::now();
        assert!(!super::said_yes(prompt("30"), far(), &|| true));
        assert!(!super::said_yes(prompt("30"), Instant::now(), &|| false));
        assert!(began.elapsed() < Duration::from_secs(10), "took {:?}", began.elapsed());
    }

    #[test]
    fn apps_match_name_or_id_ignoring_case_and_fall_back_to_star() {
        let policy = Policy::parse(r#"{"apps": {"Keychain Access": "block", "com.apple.MobileSMS": "ask", "*": "allow"}}"#).unwrap();
        assert_eq!(policy.app_rule("keychain access", "com.apple.keychainaccess"), Rule::Block);
        assert_eq!(policy.app_rule("Messages", "com.apple.mobilesms"), Rule::Ask);
        assert_eq!(policy.app_rule("Notes", "com.apple.notes"), Rule::Allow);
    }

    #[test]
    fn star_can_make_block_the_default() {
        let policy = Policy::parse(r#"{"apps": {"*": "block", "Notes": "allow"}}"#).unwrap();
        assert_eq!(policy.app_rule("Notes", "notes"), Rule::Allow);
        assert_eq!(policy.app_rule("Terminal", "terminal"), Rule::Block);
    }

    // "Calculator": "block" did nothing: a Store app's window belongs to
    // Application Frame Host, and only that name was looked up.
    #[test]
    fn a_store_app_is_ruled_by_any_of_its_names_and_the_strictest_rule() {
        let names: Vec<String> = ["Calculator", "calcolatrice", "Application Frame Host"].map(String::from).to_vec();
        let rule = |text: &str| Policy::parse(text).unwrap().rule_for_names(&names);
        assert_eq!(rule(r#"{"apps": {"Calculator": "block"}}"#), Rule::Block);
        assert_eq!(rule(r#"{"apps": {"Calcolatrice": "ask"}}"#), Rule::Ask, "its name in another language");
        assert_eq!(rule(r#"{"apps": {"*": "block", "Calculator": "allow"}}"#), Rule::Allow, "an allow-list");
        assert_eq!(rule(r#"{"apps": {"Application Frame Host": "allow", "Calculator": "block"}}"#), Rule::Block);
        assert_eq!(rule(r#"{"apps": {"Settings": "block"}}"#), Rule::Allow, "another Store app's rule");
        let broken = Policy { error: Some("bad".into()), ..Policy::default() };
        assert_eq!(broken.rule_for_names(&names), Rule::Block);
    }

    #[test]
    fn no_rules_means_allow() {
        let policy = Policy::parse("{}").unwrap();
        assert_eq!(policy.app_rule("Anything", "anything"), Rule::Allow);
        assert!(!policy.has_site_rules());
    }

    #[test]
    fn an_unknown_rule_is_rejected_rather_than_ignored() {
        let error = Policy::parse(r#"{"apps": {"Terminal": "deny"}}"#).unwrap_err();
        assert!(error.contains("\"allow\", \"ask\" or \"block\""), "{error}");
        assert!(Policy::parse("[]").is_err());
        assert!(Policy::parse("{not json").is_err());
    }

    #[test]
    fn foreground_is_one_rule_that_defaults_to_allow() {
        assert_eq!(Policy::parse("{}").unwrap().foreground_rule(), Rule::Allow);
        assert_eq!(Policy::parse(r#"{"foreground": "block"}"#).unwrap().foreground_rule(), Rule::Block);
        assert_eq!(Policy::parse(r#"{"foreground": "Ask", "apps": {}}"#).unwrap().foreground_rule(), Rule::Ask);
        let error = Policy::parse(r#"{"foreground": "never"}"#).unwrap_err();
        assert!(error.contains("\"foreground\" must be"), "{error}");
        assert!(Policy::parse(r#"{"foreground": {"Chrome": "block"}}"#).is_err());
        // A broken file keeps the agent in the background too.
        let broken = Policy { error: Some("bad".into()), ..Policy::default() };
        assert_eq!(broken.foreground_rule(), Rule::Block);
        let message = super::foreground_required("bring Chrome to the front", None).to_string();
        assert!(message.starts_with("foreground_required: to bring Chrome to the front"), "{message}");
    }

    #[test]
    fn evaluate_is_off_unless_the_user_allows_it() {
        assert!(!Policy::parse("{}").unwrap().evaluate_allowed());
        assert!(!Policy::parse(r#"{"evaluate": "block"}"#).unwrap().evaluate_allowed());
        assert!(!Policy::parse(r#"{"evaluate": null}"#).unwrap().evaluate_allowed());
        assert!(Policy::parse(r#"{"evaluate": "allow"}"#).unwrap().evaluate_allowed());
        assert!(Policy::parse(r#"{"evaluate": " Allow ", "sites": {"*": "allow"}}"#).unwrap().evaluate_allowed());
        // ask is not offered for code, and anything else makes the file invalid.
        let ask = Policy::parse(r#"{"evaluate": "ask"}"#).unwrap_err();
        assert!(ask.contains("\"evaluate\" must be \"allow\" or \"block\""), "{ask}");
        assert!(Policy::parse(r#"{"evaluate": true}"#).is_err());
        assert!(Policy::parse(r#"{"evaluate": {"*": "allow"}}"#).is_err());
        // A broken file blocks it even if it once said allow.
        let broken = Policy { error: Some("bad".into()), evaluate: Some(Rule::Allow), ..Policy::default() };
        assert!(!broken.evaluate_allowed());
        let message = super::evaluate_off_message();
        assert!(message.starts_with("browser_evaluate is off. The user can turn it on by setting \"evaluate\": \"allow\" in policy.json ("), "{message}");
        assert!(message.ends_with("site rules still apply."), "{message}");
    }

    #[test]
    fn an_invalid_file_blocks_instead_of_allowing() {
        let policy = Policy { error: Some("bad".into()), ..Policy::default() };
        assert_eq!(policy.app_rule("Notes", "notes"), Rule::Block);
    }

    #[test]
    fn site_rules_are_forwarded_lowercased() {
        let policy = Policy::parse(r#"{"sites": {"Bank.Example": "block", "mail.google.com": "ask"}}"#).unwrap();
        assert!(policy.has_site_rules());
        assert!(policy.sites_ask());
        let rules = policy.sites_json();
        assert!(rules.as_array().unwrap().iter().any(|rule| rule["pattern"] == "bank.example" && rule["rule"] == "block"));
    }
}
