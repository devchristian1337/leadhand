//! start_recording / stop_recording: what the agent did, step by step.
//!
//! While a recording runs, every top-level tools/call is kept with its
//! arguments, result, timing and, for an action that worked, a screenshot of
//! the app or tab it acted on. stop_recording writes steps.json (everything)
//! and replay.json (what worked, as a run_steps list: batches unfolded, with
//! the reads their element ids come from) next to the images.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

/// The longest result text kept per step.
const TEXT_KEEP: usize = 4000;
/// Screenshots are scaled to this width.
pub const SHOT_WIDTH: u32 = 1280;

struct Recorder {
    dir: PathBuf,
    started: String,
    screenshots: bool,
    steps: Vec<Value>,
    shots: usize,
    /// The app named by the most recent call that named one: the window an
    /// element action acted on, for its screenshot.
    last_app: Option<String>,
}

static RECORDER: Mutex<Option<Recorder>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Option<Recorder>) -> R) -> R {
    f(&mut RECORDER.lock().unwrap_or_else(|e| e.into_inner()))
}

pub fn is_active() -> bool {
    with(|recorder| recorder.is_some())
}

/// Tools a recording never records (they drive it).
pub fn is_control(tool: &str) -> bool {
    matches!(tool, "start_recording" | "stop_recording")
}

/// start_recording.
pub fn start(args: &Value) -> Result<String, String> {
    if let Some(dir) = with(|recorder| recorder.as_ref().map(|r| r.dir.clone())) {
        return Err(format!("already recording to {}; stop_recording first", dir.display()));
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let dir = match args.get("dir").and_then(Value::as_str).map(str::trim).filter(|dir| !dir.is_empty()) {
        Some(dir) => expand_home(dir),
        None => crate::identity::get()
            .support_dir()
            .ok_or("no support directory to record into; pass dir")?
            .join("recordings")
            .join(stamp(local_secs(now))),
    };
    std::fs::create_dir_all(&dir).map_err(|error| format!("could not create {}: {error}", dir.display()))?;
    let screenshots = args.get("screenshots").and_then(Value::as_bool).unwrap_or(true);
    let text = format!(
        "recording to {}{}. Every tool call from now on is kept until stop_recording",
        dir.display(),
        if screenshots { ", with a screenshot after each action" } else { "" }
    );
    with(|recorder| {
        *recorder = Some(Recorder {
            dir,
            started: iso(now),
            screenshots,
            steps: Vec::new(),
            shots: 0,
            last_app: None,
        })
    });
    Ok(text)
}

/// Where the screenshot after a step comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum ShotTarget {
    /// One of the agent's Chrome tabs.
    Tab(i64),
    /// An app's window, by the name, id or pid the call used.
    App(String),
}

/// Note the app a call named, and say what to capture after it, if anything:
/// an action that succeeded, on a tab or an app we know.
pub fn after_call(tool: &str, args: &Value, is_error: bool) -> Option<ShotTarget> {
    with(|recorder| {
        let recorder = recorder.as_mut()?;
        // A batch names its app on one of its steps (press_key's app, say).
        let inner = args.get("steps").and_then(Value::as_array).filter(|_| tool == "run_steps");
        let named = inner
            .and_then(|steps| steps.iter().rev().find_map(|step| named_app(step.get("args")?)))
            .or_else(|| named_app(args));
        if let Some(app) = named {
            recorder.last_app = Some(app.to_string());
        }
        if !recorder.screenshots || is_error || crate::tools::is_read_only(tool) {
            return None;
        }
        shot_target(tool, args, recorder.last_app.as_deref())
    })
}

pub fn shot_target(tool: &str, args: &Value, last_app: Option<&str>) -> Option<ShotTarget> {
    if matches!(tool, "quit_app" | "speak" | "clipboard_write" | "run_script" | "browser_close_tab" | "browser_close_all_tabs") {
        return None;
    }
    if tool.starts_with("browser_") {
        return args.get("tab_id").and_then(Value::as_i64).map(ShotTarget::Tab);
    }
    let app = args.get("app").and_then(Value::as_str).filter(|app| !app.trim().is_empty()).or(last_app)?;
    Some(ShotTarget::App(app.to_string()))
}

/// Keep one step. `shot` is the image after it (bytes, MIME type), or why
/// there is none.
pub fn record(tool: &str, args: &Value, result: &Value, ms: u128, shot: Option<Result<(Vec<u8>, String), String>>) {
    with(|recorder| {
        let Some(recorder) = recorder.as_mut() else { return };
        let number = recorder.steps.len() + 1;
        let is_error = result.get("isError").and_then(Value::as_bool) == Some(true);
        let mut step = json!({
            "n": number,
            "tool": tool,
            "args": scrub(args),
            "ms": ms as u64,
            "isError": is_error,
            "result": first_text(result),
        });
        match shot {
            Some(Ok((bytes, mime))) => {
                let name = format!("{number:03}-{tool}.{}", if mime.contains("jpeg") { "jpg" } else { "png" });
                match std::fs::write(recorder.dir.join(&name), bytes) {
                    Ok(()) => {
                        recorder.shots += 1;
                        step["screenshot"] = json!(name);
                    }
                    Err(error) => step["screenshotError"] = json!(format!("could not write {name}: {error}")),
                }
            }
            Some(Err(why)) => step["screenshotError"] = json!(why),
            None => {}
        }
        recorder.steps.push(step);
    });
}

/// stop_recording: write the files and say what they hold.
pub fn stop() -> Result<String, String> {
    let Some(recorder) = with(Option::take) else {
        return Err("not recording — start_recording first".into());
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let replay = replay_steps(&recorder.steps);
    let steps = json!({
        "version": crate::SERVER_VERSION,
        "started": recorder.started,
        "stopped": iso(now),
        "steps": recorder.steps,
    });
    write_json(&recorder.dir.join("steps.json"), &steps)?;
    write_json(&recorder.dir.join("replay.json"), &json!({ "steps": replay }))?;
    let count = recorder.steps.len();
    let mut line = format!(
        "stopped recording: {count} call{} in {} — steps.json, replay.json ({}), {} screenshot{}",
        plural(count),
        recorder.dir.display(),
        replay_summary(replay.len(), action_count(&replay)),
        recorder.shots,
        plural(recorder.shots)
    );
    if replay.len() > 20 {
        line.push_str(". replay.json holds more than the 20 steps one run_steps call takes: run it in parts");
    }
    // Asked for and not taken: say so here, not only inside steps.json.
    let missed: Vec<&str> = recorder
        .steps
        .iter()
        .filter_map(|step| step.get("screenshotError").and_then(Value::as_str))
        .collect();
    if let Some(first) = missed.first() {
        line.push_str(&format!(
            ". {} screenshot{} could not be taken ({})",
            missed.len(),
            plural(missed.len()),
            first.strip_prefix("error: ").unwrap_or(first)
        ));
    }
    Ok(line)
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// What replay.json holds, in its own numbers. The line used to give the
/// calls recorded and the actions among the replay's steps ("2 steps (5
/// actions)"), neither of which is the 7 steps the file then held: a batch is
/// unfolded there, and the reads its ids come from are added.
fn replay_summary(steps: usize, actions: usize) -> String {
    let others = steps.saturating_sub(actions);
    let detail = match (actions, others) {
        (0, 0) => String::new(),
        (_, 0) => format!(": {actions} action{}", plural(actions)),
        (0, _) => format!(": {others} read{} or wait{}", plural(others), plural(others)),
        _ => format!(": {actions} action{}, {others} read{} or wait{}", plural(actions), plural(others), plural(others)),
    };
    format!("{steps} step{}{detail}", plural(steps))
}

fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    std::fs::write(path, text).map_err(|error| format!("could not write {}: {error}", path.display()))
}

/// What worked, in order, as run_steps steps that can be run again.
///
/// A batch (run_steps) is unfolded into its own steps: an agent that follows
/// this server's advice does nearly everything in batches, and leaving them
/// out left a replay of "open Calculator, press 9 × 9 =" holding the launch
/// alone. Of a batch that stopped at a failing step, the steps before it are
/// kept.
///
/// Element ids come from a read, so the reads that numbered the app are part
/// of a replay too: get_app_state, wait_for and browser_snapshot stay, and an
/// action recorded with return_state (which run_steps only gives a batch's
/// last step) is followed by a get_app_state of the app it acted on. Without
/// them a replayed click named an id no read had handed out. The steps of a
/// lesson (point_at, wait) are kept as well. Other reads, credential prompts,
/// scripts and the recording's own calls are left out.
pub fn replay_steps(steps: &[Value]) -> Vec<Value> {
    let mut replay: Vec<Value> = Vec::new();
    // The app the latest call named: the one a return_state read.
    let mut app: Option<String> = None;
    for step in steps {
        let Some(tool) = step.get("tool").and_then(Value::as_str) else { continue };
        let failed = step.get("isError").and_then(Value::as_bool) == Some(true);
        let args = step.get("args").cloned().unwrap_or(json!({}));
        if tool == "run_steps" {
            let inner = args.get("steps").and_then(Value::as_array).cloned().unwrap_or_default();
            let done = steps_done(step.get("result").and_then(Value::as_str).unwrap_or(""), failed, inner.len());
            for part in inner.iter().take(done) {
                let Some(part_tool) = part.get("tool").and_then(Value::as_str) else { continue };
                let part_args = part.get("args").cloned().unwrap_or(json!({}));
                keep_step(&mut replay, &mut app, part_tool, &part_args, false);
            }
            if !failed && args.get("return_state").and_then(Value::as_bool) == Some(true) {
                push_read(&mut replay, app.as_deref());
            }
        } else if !failed {
            let stateful = args.get("return_state").and_then(Value::as_bool) == Some(true);
            keep_step(&mut replay, &mut app, tool, &args, stateful);
        }
    }
    replay
}

/// Add one recorded call to a replay, if it belongs there, and the read that
/// followed it when it was recorded with return_state.
fn keep_step(replay: &mut Vec<Value>, app: &mut Option<String>, tool: &str, args: &Value, stateful: bool) {
    if let Some(named) = named_app(args) {
        *app = Some(named.to_string());
    }
    if !replayable(tool) {
        return;
    }
    let mut args = args.clone();
    if let Some(map) = args.as_object_mut() {
        map.remove("return_state");
        map.remove("state_query");
    }
    replay.push(json!({ "tool": tool, "args": args }));
    if stateful && !is_read(tool) {
        push_read(replay, app.as_deref());
    }
}

/// The app a call names, when it names one a later read can ask for again.
fn named_app(args: &Value) -> Option<&str> {
    args.get("app").and_then(Value::as_str).filter(|app| !app.trim().is_empty() && *app != "frontmost")
}

/// The read a return_state stood for. Skipped when no call has named an app
/// yet, or when a read of that app is already the replay's last step.
fn push_read(replay: &mut Vec<Value>, app: Option<&str>) {
    let Some(app) = app else { return };
    let read = json!({ "tool": "get_app_state", "args": { "app": app } });
    if replay.last() != Some(&read) {
        replay.push(read);
    }
}

/// How many steps of a recorded batch ran and worked, from its summary line
/// (see `run_steps`): all of them, or those before the one that failed.
fn steps_done(result: &str, failed: bool, total: usize) -> usize {
    if !failed {
        return total;
    }
    let first = result.lines().next().unwrap_or("");
    let number = first
        .strip_prefix("stopped at step ")
        .or_else(|| first.strip_prefix("step "))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|number| number.parse::<usize>().ok());
    number.map_or(0, |failing| failing.saturating_sub(1).min(total))
}

/// Reads a replay needs: they hand out the ids its actions name.
fn is_read(tool: &str) -> bool {
    matches!(tool, "get_app_state" | "wait_for" | "browser_snapshot")
}

fn replayable(tool: &str) -> bool {
    if is_read(tool) || matches!(tool, "point_at" | "wait") {
        return true;
    }
    !crate::tools::is_read_only(tool)
        && !matches!(tool, "run_steps" | "run_script" | "browser_request_credentials" | "start_recording" | "stop_recording")
}

/// How many of a replay's steps act, rather than read or wait.
fn action_count(replay: &[Value]) -> usize {
    replay
        .iter()
        .filter_map(|step| step.get("tool").and_then(Value::as_str))
        .filter(|tool| !is_read(tool) && *tool != "wait")
        .count()
}

/// Arguments as recorded: any field named like a secret is left out.
pub fn scrub(args: &Value) -> Value {
    match args {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, _)| !matches!(key.to_ascii_lowercase().as_str(), "password" | "secret" | "token"))
                .map(|(key, value)| (key.clone(), scrub(value)))
                .collect::<Map<String, Value>>(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(scrub).collect()),
        other => other.clone(),
    }
}

fn first_text(result: &Value) -> String {
    let text = result
        .get("content")
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find_map(|item| item.get("text").and_then(Value::as_str)))
        .unwrap_or("");
    if text.chars().count() > TEXT_KEEP {
        format!("{}…", text.chars().take(TEXT_KEEP).collect::<String>())
    } else {
        text.to_string()
    }
}

fn expand_home(dir: &str) -> PathBuf {
    if let Some(rest) = dir.strip_prefix("~/").or_else(|| dir.strip_prefix("~\\"))
        && let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(dir)
}

/// Days since 1970-01-01 → (year, month, day), proleptic Gregorian.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Civil date → days since 1970-01-01, the inverse of `civil`.
#[cfg_attr(not(windows), allow(dead_code))]
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let mp = (i64::from(month) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// How far this computer's clock is from UTC at `now`, in seconds east.
#[cfg(windows)]
fn local_offset(_now: u64) -> i64 {
    use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    let seconds = |time: windows::Win32::Foundation::SYSTEMTIME| {
        days_from_civil(i64::from(time.wYear), u32::from(time.wMonth), u32::from(time.wDay)) * 86_400
            + i64::from(time.wHour) * 3600
            + i64::from(time.wMinute) * 60
            + i64::from(time.wSecond)
    };
    let offset = seconds(unsafe { GetLocalTime() }) - seconds(unsafe { GetSystemTime() });
    // The two clocks are read one after the other: a second may tick between.
    (offset + 30).div_euclid(60) * 60
}

#[cfg(unix)]
fn local_offset(now: u64) -> i64 {
    let time = now as libc::time_t;
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&time, &mut local) }.is_null() {
        return 0;
    }
    local.tm_gmtoff as i64
}

#[cfg(not(any(windows, unix)))]
fn local_offset(_now: u64) -> i64 {
    0
}

/// `now` moved to this computer's local time, for `stamp`. The folder was
/// named in UTC, an hour (or several) off the clock the person reads, and off
/// the macOS server, which names it in local time.
fn local_secs(now: u64) -> u64 {
    (now as i64 + local_offset(now)).max(0) as u64
}

/// `20261217-093015`: the default recording folder's name, from seconds the
/// caller has already moved to local time.
pub fn stamp(secs: u64) -> String {
    let (y, m, d) = civil((secs / 86_400) as i64);
    let t = secs % 86_400;
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", t / 3600, t / 60 % 60, t % 60)
}

/// `2026-12-17T09:30:15Z`.
pub fn iso(secs: u64) -> String {
    let (y, m, d) = civil((secs / 86_400) as i64);
    let t = secs % 86_400;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", t / 3600, t / 60 % 60, t % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_format_in_utc() {
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(iso(1_797_498_015), "2026-12-17T09:00:15Z");
        assert_eq!(stamp(1_797_498_015), "20261217-090015");
        assert_eq!(iso(951_782_400), "2000-02-29T00:00:00Z");
    }

    // The recording made at 23:37 was in a folder named 22:37.
    #[test]
    fn the_folder_is_named_in_local_time() {
        for days in [0, 59, 60, 11_016, 11_017, 20_807, 20_808] {
            let (year, month, day) = civil(days);
            assert_eq!(days_from_civil(year, month, day), days);
        }
        let now = 1_797_806_234;
        let offset = local_offset(now);
        assert_eq!(offset % 60, 0, "whole minutes: {offset}");
        assert!((-12 * 3600..=14 * 3600).contains(&offset), "{offset}");
        assert_eq!(local_secs(now) as i64, now as i64 + offset);
    }

    #[test]
    fn the_summary_counts_what_replay_json_holds() {
        assert_eq!(replay_summary(7, 5), "7 steps: 5 actions, 2 reads or waits");
        assert_eq!(replay_summary(2, 1), "2 steps: 1 action, 1 read or wait");
        assert_eq!(replay_summary(1, 1), "1 step: 1 action");
        assert_eq!(replay_summary(1, 0), "1 step: 1 read or wait");
        assert_eq!(replay_summary(0, 0), "0 steps");
    }

    #[test]
    fn secrets_never_reach_a_recording() {
        let args = json!({ "text": "hi", "password": "x", "fields": [{ "name": "a", "Password": "y" }], "token": "t", "secret": 1 });
        assert_eq!(scrub(&args), json!({ "text": "hi", "fields": [{ "name": "a" }] }));
    }

    fn tools_of(replay: &[Value]) -> Vec<&str> {
        replay.iter().map(|step| step["tool"].as_str().unwrap()).collect()
    }

    #[test]
    fn replay_keeps_what_worked_with_the_reads_its_ids_come_from() {
        let steps = vec![
            json!({ "tool": "get_app_state", "args": { "app": "Calc" }, "isError": false }),
            json!({ "tool": "click", "args": { "element_id": "e3", "return_state": true, "state_query": "x" }, "isError": false }),
            json!({ "tool": "click", "args": { "element_id": "e9" }, "isError": true }),
            json!({ "tool": "run_steps", "args": { "steps": [
                { "tool": "type_text", "args": { "text": "1" } },
                { "tool": "screenshot", "args": {} },
                { "tool": "press_key", "args": { "key": "Return" } }
            ] }, "isError": false, "result": "ran all 3 steps" }),
            json!({ "tool": "browser_request_credentials", "args": { "tab_id": 1 }, "isError": false }),
            json!({ "tool": "run_script", "args": { "script": "1" }, "isError": false }),
        ];
        let replay = replay_steps(&steps);
        // The read that numbered the app, the click, the read its
        // return_state stood for, then the batch's own actions.
        assert_eq!(tools_of(&replay), ["get_app_state", "click", "get_app_state", "type_text", "press_key"]);
        assert_eq!(replay[1]["args"], json!({ "element_id": "e3" }));
        assert_eq!(replay[2]["args"], json!({ "app": "Calc" }));
        assert_eq!(action_count(&replay), 3);
    }

    // The recording of "open Calculator and work out 9 × 9" held the launch
    // alone: its four clicks were one run_steps call.
    #[test]
    fn a_batch_is_replayed_step_by_step() {
        let clicks = json!([
            { "tool": "click", "args": { "element_id": "e33" } },
            { "tool": "click", "args": { "element_id": "e20" } },
            { "tool": "click", "args": { "element_id": "e33" } },
            { "tool": "click", "args": { "element_id": "e23" } }
        ]);
        let steps = vec![
            json!({ "tool": "launch_app", "args": { "app": "Calculator", "return_state": true, "state_query": "Button" }, "isError": false }),
            json!({ "tool": "run_steps", "args": { "steps": clicks, "return_state": true, "state_query": "Display is" }, "isError": false,
                    "result": "ran all 4 steps\n1. click: pressed e33" }),
        ];
        let replay = replay_steps(&steps);
        assert_eq!(tools_of(&replay), ["launch_app", "get_app_state", "click", "click", "click", "click", "get_app_state"]);
        assert_eq!(replay[0]["args"], json!({ "app": "Calculator" }), "return_state is the batch's to give");
        assert_eq!(replay[1]["args"], json!({ "app": "Calculator" }), "the read the launch's return_state stood for");
        assert_eq!(replay[5]["args"], json!({ "element_id": "e23" }));
        assert_eq!(action_count(&replay), 5);
    }

    #[test]
    fn a_batch_that_stopped_keeps_the_steps_before_the_failure_and_a_lesson_keeps_its_captions() {
        let lesson = json!([
            { "tool": "point_at", "args": { "element_id": "e14", "label": "1/3 Open Personalisation", "wait": "read", "seconds": 3 } },
            { "tool": "click", "args": { "element_id": "e14" } },
            { "tool": "wait_for", "args": { "app": "Settings", "query": "Colours" } },
            { "tool": "click", "args": { "element_id": "e35" } }
        ]);
        let steps = vec![json!({ "tool": "run_steps", "args": { "steps": lesson }, "isError": true,
            "result": "stopped at step 4 of 4: click failed\n1. point_at: pointed" })];
        assert_eq!(tools_of(&replay_steps(&steps)), ["point_at", "click", "wait_for"]);
        assert_eq!(steps_done("step 2 of 2 (click) failed", true, 2), 1);
        assert_eq!(steps_done("stopped at step 2 of 4: click failed, so steps 3–4 did not run", true, 4), 1);
        assert_eq!(steps_done("error: step 1: unknown tool 'nope'; nothing was run", true, 3), 0);
        assert_eq!(steps_done("ran all 3 steps", false, 3), 3);
    }

    #[test]
    fn screenshots_follow_the_target() {
        assert_eq!(shot_target("browser_click", &json!({ "tab_id": 7 }), None), Some(ShotTarget::Tab(7)));
        assert_eq!(shot_target("click", &json!({ "element_id": "e1" }), Some("Calc")), Some(ShotTarget::App("Calc".into())));
        assert_eq!(shot_target("launch_app", &json!({ "app": "Paint" }), None), Some(ShotTarget::App("Paint".into())));
        assert_eq!(shot_target("click", &json!({}), None), None);
        assert_eq!(shot_target("quit_app", &json!({ "app": "Paint" }), None), None);
    }

    #[test]
    fn a_recording_writes_its_files() {
        let dir = std::env::temp_dir().join(format!("mcu-rec-test-{}", std::process::id()));
        let started = start(&json!({ "dir": dir.to_string_lossy(), "screenshots": true })).unwrap();
        assert!(started.contains("recording to"));
        assert!(start(&json!({})).unwrap_err().contains("already recording"));
        let ok = json!({ "isError": false, "content": [{ "type": "text", "text": "clicked" }] });
        assert_eq!(after_call("click", &json!({ "app": "Calc", "element_id": "e1" }), false), Some(ShotTarget::App("Calc".into())));
        record("click", &json!({ "app": "Calc", "element_id": "e1" }), &ok, 12, Some(Ok((vec![137, 80, 78, 71], "image/png".into()))));
        record("get_app_state", &json!({ "app": "Calc" }), &ok, 5, None);
        let summary = stop().unwrap();
        assert!(summary.starts_with("stopped recording: 2 calls in "), "{summary}");
        assert!(summary.contains("replay.json (2 steps: 1 action, 1 read or wait), 1 screenshot"), "{summary}");
        let steps: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("steps.json")).unwrap()).unwrap();
        assert_eq!(steps["steps"][0]["screenshot"], json!("001-click.png"));
        assert!(dir.join("001-click.png").is_file());
        let replay: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("replay.json")).unwrap()).unwrap();
        assert_eq!(replay["steps"].as_array().unwrap().len(), 2, "the click and the read that followed");
        assert!(stop().unwrap_err().contains("not recording"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
