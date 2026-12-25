//! Windows agent-cursor overlay.
//!
//! Flies like `macos/Sources/AgentCursor.swift`:
//! curved Bezier flight, fade in and out. The pointer itself is a pixel-art
//! hand (see `cursor_rgba`), drawn upright with no glow; the macOS arrow turns
//! with its flight. On a press the finger dips and waves run out from its tip
//! (`draw_waves`). Disabled with `COMPUTER_USE_AGENT_CURSOR=0`.
//!
//! Fade is driven by Computer Use `tools/call` activity (see
//! `note_desktop_tool_*`), not a wall-clock idle after the last move.
//!
//! The pointer is tied to what it was put on (`pointer_tie`): its window and,
//! for an action on an element, the element. The annotation watcher's thread
//! looks at both every quarter second (`follow`), and the pointer moves with
//! them, is taken off screen while the spot cannot be seen, and goes once
//! what it pointed at is gone. point_at's caption goes where the pointer goes.

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER,
    BLENDFUNCTION, CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    DEFAULT_CHARSET, DIB_RGB_COLORS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_TOP, DeleteDC,
    DeleteObject, DrawTextW, GdiFlush, GetDC, GetDeviceCaps, GetMonitorInfoW, GetTextExtentPoint32W,
    HBITMAP, HDC, HGDIOBJ, LOGPIXELSY, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    OUT_DEFAULT_PRECIS, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetWindowRect, IsIconic, IsWindow,
    IsWindowVisible, KillTimer, MSG,
    PostMessageW, PostQuitMessage, RegisterClassExW, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WM_DESTROY, WM_TIMER,
    WM_USER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::platform::outline::Fingerprint;
use crate::platform::pointer_tie::{self, ElementNow, Hold, Tie, Verdict, Whereabouts, WindowNow};
use crate::platform::windows::WindowsDesktop;

const SIDE: i32 = 112;
const HOTSPOT: f64 = 56.0;
const WM_AGENT_MOVE: u32 = WM_USER + 40;
const WM_AGENT_PRESS: u32 = WM_USER + 41;
const WM_AGENT_HIDE: u32 = WM_USER + 42;
/// Show, replace or remove point_at's caption (text in `PENDING_LABEL`).
const WM_AGENT_LABEL: u32 = WM_USER + 43;
/// The watcher's word on the resting pointer: show it at the point in lparam
/// (wparam 0), or take it off screen until it can be shown again (wparam 1).
const WM_AGENT_REST: u32 = WM_USER + 44;
/// How long the pointer is left alone once it has landed, whatever happens to
/// what it is on: a press that closes its own target is still seen landing.
const DWELL: Duration = Duration::from_millis(650);
/// How long the pointer that did a scroll stays where the scrolling was done.
const SCROLL_DWELL: Duration = Duration::from_millis(1200);
/// Brief grace after the last desktop tools/call before fading — cancelled if
/// another tools/call starts. Override with `COMPUTER_USE_AGENT_CURSOR_TASK_FADE_SECS`.
const DEFAULT_TASK_FADE: Duration = Duration::from_secs(8);
const FADE_OUT_MS: f64 = 350.0;
const FADE_IN_MS: f64 = 500.0;
const TICK_MS: u32 = 16; // ~60fps
/// The same for a pointer that comes up to press at once.
const PRESS_FADE_IN_MS: f64 = 110.0;
/// A press, in seconds from the landing: the finger is down after `DIP`, which
/// is when the click is made and the first wave starts, and up after `RISE`
/// more. The second wave follows the first by `WAVE_GAP`.
const DIP: f64 = 0.07;
const RISE: f64 = 0.15;
const WAVE: f64 = 0.42;
const WAVE_GAP: f64 = 0.11;
/// How far a wave gets from the fingertip.
const WAVE_REACH: f64 = 26.0;
/// How much of its size the hand loses while the finger is down.
const DIPPED: f64 = 0.18;
/// How much later than expected the finger may be down before the click is
/// made without it: the pointer is only a visual.
const PRESS_LATE: Duration = Duration::from_millis(150);

static ENABLED: AtomicBool = AtomicBool::new(true);
/// Goes up each time the finger is down.
static FINGER_DOWN: AtomicU64 = AtomicU64::new(0);
static HWND_PTR: AtomicIsize = AtomicIsize::new(0);
static CURSOR: OnceLock<AgentCursor> = OnceLock::new();
static LAST_POINT: Mutex<Option<(f64, f64)>> = Mutex::new(None);
static TASK_HIDE_GEN: AtomicU64 = AtomicU64::new(0);
/// Generation that should trigger hide when `FADE_DEADLINE_MS` elapses.
static FADE_TARGET_GEN: AtomicU64 = AtomicU64::new(0);
/// Deadline (ms since unix epoch) for the single fade watcher thread.
static FADE_DEADLINE_MS: AtomicU64 = AtomicU64::new(0);
static FADE_WATCHER_STARTED: AtomicBool = AtomicBool::new(false);
static CAPTION_HWND_PTR: AtomicIsize = AtomicIsize::new(0);
/// The caption the next `WM_AGENT_LABEL` shows; None removes it.
static PENDING_LABEL: Mutex<Option<String>> = Mutex::new(None);
/// A caption is on screen, so the next plain move must take it down.
static CAPTION_UP: AtomicBool = AtomicBool::new(false);
/// point_at keeps the pointer up until at least this time (ms since the epoch).
static HOLD_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

/// The element whose centre the pointer is about to be put on (`aim`).
struct Aim {
    at: (f64, f64),
    window: isize,
    read: Whereabouts,
    listed: Option<Fingerprint>,
    made: Instant,
}

/// What the pointer on screen is tied to, for the watcher.
struct Resting {
    /// Which placement this is: a look that took a while must not speak for
    /// the pointer of a later action.
    serial: u64,
    tie: Tie,
    window: isize,
    read: Option<Whereabouts>,
    /// What the element was listed as, to find it again under a new handle.
    listed: Option<Fingerprint>,
    /// At coordinates, and what is under them has not been looked for yet.
    unprobed: bool,
    /// No look before this (see `DWELL`).
    settled: Instant,
    /// Off screen for now.
    veiled: bool,
    /// Where the overlay was last told to be.
    at: (f64, f64),
}

static AIMS: Mutex<Vec<Aim>> = Mutex::new(Vec::new());
static RESTING: Mutex<Option<Resting>> = Mutex::new(None);
static REST_SERIAL: AtomicU64 = AtomicU64::new(0);
/// The pointer is off screen until its spot shows again.
static VEILED: AtomicBool = AtomicBool::new(false);

fn resting() -> std::sync::MutexGuard<'static, Option<Resting>> {
    RESTING.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub struct AgentCursor;

impl AgentCursor {
    pub fn shared() -> &'static Self {
        CURSOR.get_or_init(|| {
            ENABLED.store(agent_cursor_enabled(), Ordering::Relaxed);
            if ENABLED.load(Ordering::Relaxed) {
                let _ = thread::Builder::new()
                    .name("leadhand-agent-cursor".into())
                    .spawn(ui_thread);
                thread::sleep(Duration::from_millis(120));
            }
            Self
        })
    }

    pub fn show(&self, x: f64, y: f64) {
        if ENABLED.load(Ordering::Relaxed) {
            move_and_wait(x, y, false);
        }
    }

    pub fn press(&self, x: f64, y: f64) {
        if ENABLED.load(Ordering::Relaxed) {
            move_and_wait(x, y, true);
        }
    }

    /// Non-blocking hop for mid-drag visuals (must not sleep while a button is down).
    pub fn glide(&self, x: f64, y: f64) {
        if ENABLED.load(Ordering::Relaxed) {
            move_no_wait(x, y, false);
        }
    }

    /// A press that is made without waiting for the pointer to show it.
    pub fn press_behind(&self, x: f64, y: f64) {
        if ENABLED.load(Ordering::Relaxed) {
            move_no_wait(x, y, true);
        }
    }

    /// Whether the overlay is on (not `COMPUTER_USE_AGENT_CURSOR=0`, not remote control).
    pub fn enabled(&self) -> bool {
        ENABLED.load(Ordering::Relaxed)
    }

    /// (`x`, `y`), where the pointer is about to be put, is the centre of an
    /// element of `window`: the move that follows ties the pointer to that
    /// element (`read` says what becomes of it) instead of to the spot.
    pub fn aim(&self, x: f64, y: f64, window: isize, read: Whereabouts, listed: Option<Fingerprint>) {
        if !ENABLED.load(Ordering::Relaxed) {
            return;
        }
        let mut aims = AIMS.lock().unwrap_or_else(|poison| poison.into_inner());
        aims.retain(|aim| aim.made.elapsed() < Duration::from_secs(5));
        // A drag aims twice before it moves; nothing aims more often.
        if aims.len() >= 4 {
            aims.remove(0);
        }
        aims.push(Aim { at: (x, y), window, read, listed, made: Instant::now() });
    }

    /// Leadhand scrolled something. With `own` the pointer was just put on
    /// what was scrolled: it has shown where, and goes after a moment, since
    /// the content under it is no longer what was there. Otherwise the wheel
    /// was turned in `window` without moving the pointer: one resting at
    /// coordinates in that window goes; one on an element follows its element.
    pub fn scrolled(&self, window: Option<isize>, own: bool) {
        let mut resting = resting();
        let Some(rest) = resting.as_mut() else { return };
        if own {
            rest.tie.scrolled = true;
            rest.settled += SCROLL_DWELL.saturating_sub(DWELL);
        } else if matches!(rest.tie.hold, Hold::Spot { .. }) && window == Some(rest.window) {
            rest.tie.scrolled = true;
        }
    }

    /// Tie the pointer anew to what is under it now: after a drag, which may
    /// have moved the very window the pointer was put on.
    pub fn retie(&self) {
        if !ENABLED.load(Ordering::Relaxed) {
            return;
        }
        let at = LAST_POINT.lock().ok().and_then(|last| *last);
        if let Some((x, y)) = at {
            let _ = rest(x, y, None);
        }
    }

    /// point_at: fly to a spot and stay there for `hold`, with an optional caption.
    pub fn point(&self, x: f64, y: f64, label: Option<&str>, hold: Duration) {
        if !ENABLED.load(Ordering::Relaxed) {
            return;
        }
        HOLD_UNTIL_MS.store(
            now_unix_ms().saturating_add(hold.as_millis() as u64),
            Ordering::SeqCst,
        );
        if let Ok(mut pending) = PENDING_LABEL.lock() {
            *pending = label.map(str::to_string);
        }
        move_and_wait_keeping_caption(x, y, false);
        post_label();
    }

    /// End point_at's hold early and take its caption down, once the person
    /// has done what it asked. The pointer then fades as after any action.
    pub fn unpoint(&self) {
        if !ENABLED.load(Ordering::Relaxed) {
            return;
        }
        HOLD_UNTIL_MS.store(0, Ordering::SeqCst);
        drop_caption();
    }

    pub fn hide(&self) {
        if !ENABLED.load(Ordering::Relaxed) {
            return;
        }
        TASK_HIDE_GEN.fetch_add(1, Ordering::Relaxed);
        HOLD_UNTIL_MS.store(0, Ordering::SeqCst);
        if let Ok(mut last) = LAST_POINT.lock() {
            *last = None;
        }
        *resting() = None;
        VEILED.store(false, Ordering::SeqCst);
        let hwnd = HWND(HWND_PTR.load(Ordering::Relaxed) as *mut _);
        if hwnd.0.is_null() {
            return;
        }
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_AGENT_HIDE, WPARAM(0), LPARAM(0));
        }
    }

    /// A Computer Use `tools/call` is starting — keep the pointer up.
    pub fn note_desktop_tool_started(&self) {
        if !ENABLED.load(Ordering::Relaxed) {
            return;
        }
        // Cancel any armed fade before bumping the generation so an expired
        // watcher cannot hide after this call.
        FADE_DEADLINE_MS.store(0, Ordering::SeqCst);
        TASK_HIDE_GEN.fetch_add(1, Ordering::SeqCst);
    }

    /// A Computer Use `tools/call` finished. Fade once tools stop for this task.
    pub fn note_desktop_tool_finished(&self) {
        if !ENABLED.load(Ordering::Relaxed) {
            return;
        }
        let used = LAST_POINT
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false);
        if !used {
            return;
        }
        let generation = TASK_HIDE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        let delay = task_fade_grace();
        FADE_TARGET_GEN.store(generation, Ordering::SeqCst);
        // A point_at hold outlasts the usual grace.
        let deadline = now_unix_ms()
            .saturating_add(delay.as_millis() as u64)
            .max(HOLD_UNTIL_MS.load(Ordering::SeqCst));
        FADE_DEADLINE_MS.store(deadline, Ordering::SeqCst);
        ensure_fade_watcher();
    }
}

fn now_unix_ms() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// One long-lived watcher thread — avoids spawning a sleeper per tools/call.
fn ensure_fade_watcher() {
    if FADE_WATCHER_STARTED
        .compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let _ = thread::Builder::new()
        .name("leadhand-agent-cursor-fade".into())
        .spawn(|| {
            loop {
                thread::sleep(Duration::from_millis(50));
                let deadline = FADE_DEADLINE_MS.load(Ordering::SeqCst);
                if deadline == 0 || now_unix_ms() < deadline {
                    continue;
                }
                let target = FADE_TARGET_GEN.load(Ordering::SeqCst);
                // Clear only if this deadline is still armed (a newer finish
                // may have replaced it while we slept).
                if FADE_DEADLINE_MS
                    .compare_exchange(deadline, 0, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    continue;
                }
                // Re-check after disarming: `note_desktop_tool_started` may have
                // bumped the generation between the load and the CAS.
                if TASK_HIDE_GEN.load(Ordering::SeqCst) == target {
                    AgentCursor::shared().hide();
                }
            }
        });
}

fn task_fade_grace() -> Duration {
    match crate::identity::env_var("AGENT_CURSOR_TASK_FADE_SECS").ok_or(()) {
        Ok(raw) => {
            if let Ok(secs) = raw.trim().parse::<f64>() {
                // from_secs_f64 panics on inf/NaN/overflow — reject those.
                if secs.is_finite() && (0.0..3600.0).contains(&secs) {
                    return Duration::from_secs_f64(secs);
                }
            }
            DEFAULT_TASK_FADE
        }
        Err(_) => DEFAULT_TASK_FADE,
    }
}

fn move_and_wait(x: f64, y: f64, press: bool) {
    drop_caption();
    move_and_wait_keeping_caption(x, y, press);
}

fn move_and_wait_keeping_caption(x: f64, y: f64, press: bool) {
    let (wait, from) = {
        let mut last = LAST_POINT.lock().unwrap_or_else(|e| e.into_inner());
        // A pointer that is off screen for now comes up where it is put, as
        // a new one does: there is no flight to wait for.
        let from = if VEILED.load(Ordering::SeqCst) { None } else { *last };
        let micros = travel_wait_micros(from, x, y);
        *last = Some((x, y));
        (micros, from)
    };
    let unseen = rest(x, y, from);
    let pressed = FINGER_DOWN.load(Ordering::SeqCst);
    post(
        if press {
            WM_AGENT_PRESS
        } else {
            WM_AGENT_MOVE
        },
        x,
        y,
    );
    if unseen {
        post_with(WM_AGENT_REST, 1, 0.0, 0.0);
    }
    if press && !unseen && crate::speed::shows_presses() {
        let until = Instant::now() + Duration::from_micros(wait) + Duration::from_secs_f64(DIP) + PRESS_LATE;
        while FINGER_DOWN.load(Ordering::SeqCst) == pressed && Instant::now() < until {
            thread::sleep(Duration::from_millis(2));
        }
        return;
    }
    if wait > 0 {
        thread::sleep(Duration::from_micros(wait));
    }
}

/// Fire-and-forget move for mid-drag hops — never blocks with the button held.
fn move_no_wait(x: f64, y: f64, press: bool) {
    drop_caption();
    let from = LAST_POINT.lock().ok().and_then(|mut last| last.replace((x, y)));
    let unseen = rest(x, y, from.filter(|_| !VEILED.load(Ordering::SeqCst)));
    post(if press { WM_AGENT_PRESS } else { WM_AGENT_MOVE }, x, y);
    if unseen {
        post_with(WM_AGENT_REST, 1, 0.0, 0.0);
    }
}

/// Tie the pointer to what is at (`x`, `y`), where it is being put: the
/// element just aimed at there, or else the window under the point. `from` is
/// where the pointer flies in from, when it is on screen.
///
/// True when the spot cannot be seen right now: an element pressed through
/// its own action in a window that another app's window covers there. The
/// pointer is then kept off screen from the start, rather than shown for a
/// moment over the window in front, and comes up if the spot shows.
fn rest(x: f64, y: f64, from: Option<(f64, f64)>) -> bool {
    let aim = {
        let mut aims = AIMS.lock().unwrap_or_else(|poison| poison.into_inner());
        let here = |aim: &Aim| (aim.at.0 - x).abs() < 1.0 && (aim.at.1 - y).abs() < 1.0;
        // The latest aim at this point; earlier ones at it are spent too.
        let found = aims.iter().rposition(here).map(|index| aims.remove(index));
        aims.retain(|aim| !here(aim));
        found
    };
    let (window, read, listed, hold) = match aim {
        Some(aim) => (Some(aim.window), Some(aim.read), aim.listed, Hold::Element),
        None => (WindowsDesktop::root_at(x, y).map(|root| root.0 as isize), None, None, Hold::Spot { under: None }),
    };
    let frame = window.and_then(|window| frame_of(HWND(window as *mut _)));
    let unseen = matches!(hold, Hold::Element)
        && window.is_some_and(|window| crate::platform::annotate_overlay::is_covered(HWND(window as *mut _), (x, y)));
    let mut resting = resting();
    VEILED.store(false, Ordering::SeqCst);
    let (Some(window), Some(frame)) = (window, frame) else {
        // Over no window at all: nothing to tie it to.
        *resting = None;
        return false;
    };
    let flight = from.map_or(0.0, |from| crate::speed::current().flight_seconds((x - from.0).hypot(y - from.1)));
    *resting = Some(Resting {
        serial: REST_SERIAL.fetch_add(1, Ordering::SeqCst) + 1,
        tie: Tie { point: (x, y), frame, hold, scrolled: false },
        window,
        unprobed: read.is_none(),
        read,
        listed,
        settled: Instant::now() + Duration::from_secs_f64(flight) + DWELL,
        veiled: unseen,
        at: (x, y),
    });
    VEILED.store(unseen, Ordering::SeqCst);
    drop(resting);
    // Its thread looks at the pointer too (`follow`).
    crate::platform::annotate_overlay::start_watcher();
    unseen
}

/// Whether a pointer is tied to something the watcher should keep looking at.
pub(crate) fn tied() -> bool {
    resting().is_some()
}

fn frame_of(hwnd: HWND) -> Option<pointer_tie::Edges> {
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    Some((f64::from(rect.left), f64::from(rect.top), f64::from(rect.right), f64::from(rect.bottom)))
}

/// A window that was hidden without being minimized (a menu put away, an app
/// gone to the tray) counts as closed: what shows there next is something else.
fn window_now(hwnd: HWND) -> WindowNow {
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return WindowNow::Gone;
        }
        if IsIconic(hwnd).as_bool() || WindowsDesktop::is_cloaked(hwnd) {
            return WindowNow::Hidden;
        }
    }
    frame_of(hwnd).map_or(WindowNow::Gone, WindowNow::At)
}

/// One look at what the pointer rests on, from the annotation watcher's
/// thread: move the pointer with it, take it off screen while the spot cannot
/// be seen, or let it go. Sends no input and moves nobody's real pointer.
pub(crate) fn follow() {
    let (serial, mut tie, window, mut read, listed, mut unprobed) = {
        let mut resting = resting();
        let Some(rest) = resting.as_mut() else { return };
        if Instant::now() < rest.settled {
            return;
        }
        (rest.serial, rest.tie.clone(), rest.window, rest.read.take(), rest.listed.clone(), rest.unprobed)
    };
    // The app is asked about the element here, with nothing locked: a move of
    // the pointer never waits for an app that is slow to answer.
    let hwnd = HWND(window as *mut _);
    let window_now = window_now(hwnd);
    let covered = |x: f64, y: f64| crate::platform::annotate_overlay::is_covered(hwnd, (x, y));
    let mut element = ElementNow::Unread;
    if let WindowNow::At(frame) = window_now {
        match tie.hold {
            Hold::Element => {
                if let Some(reader) = read.as_mut() {
                    element = reader();
                }
                // XAML and web apps rebuild their controls: the one the
                // pointer is on may live on under a new handle.
                if element == ElementNow::Gone
                    && let Some(listed) = listed.as_ref()
                    && let Some((again, edges)) = WindowsDesktop::element_like(window, listed)
                {
                    read = Some(again);
                    element = ElementNow::At(edges);
                }
            }
            Hold::Spot { .. } => {
                if let Some(reader) = read.as_mut() {
                    element = reader();
                }
                let lost = read.is_some() && element == ElementNow::Gone;
                let same_size = (frame.2 - frame.0 - (tie.frame.2 - tie.frame.0)).abs() < 0.5
                    && (frame.3 - frame.1 - (tie.frame.3 - tie.frame.1)).abs() < 0.5;
                let carried = (tie.point.0 + frame.0 - tie.frame.0, tie.point.1 + frame.1 - tie.frame.1);
                // What is under the point, to see the content scroll by: read
                // once, and again when it went (the page changed, which is
                // not a scroll). Something that fills half the window is a
                // pane, which stays put whatever scrolls inside it.
                if (unprobed || lost) && same_size && !covered(carried.0, carried.1) {
                    unprobed = false;
                    read = None;
                    element = ElementNow::Unread;
                    tie.hold = Hold::Spot { under: None };
                    let half = (frame.2 - frame.0) * (frame.3 - frame.1) * 0.5;
                    if let Some((reader, edges)) = WindowsDesktop::element_under(carried.0, carried.1)
                        && (edges.2 - edges.0) * (edges.3 - edges.1) < half
                    {
                        tie.hold = Hold::Spot { under: Some(pointer_tie::within(&edges, &frame)) };
                        read = Some(reader);
                        element = ElementNow::At(edges);
                    }
                }
            }
        }
    }
    let verdict = pointer_tie::decide(&tie, &window_now, &element, covered);
    let mut resting = resting();
    // The pointer was put somewhere else meanwhile: this look is about the old place.
    let Some(rest) = resting.as_mut().filter(|rest| rest.serial == serial) else { return };
    rest.read = read;
    rest.tie.hold = tie.hold;
    rest.unprobed = unprobed;
    match verdict {
        Verdict::Show(x, y) => {
            if rest.veiled || (rest.at.0 - x).abs() >= 0.5 || (rest.at.1 - y).abs() >= 0.5 {
                rest.veiled = false;
                rest.at = (x, y);
                VEILED.store(false, Ordering::SeqCst);
                if let Ok(mut last) = LAST_POINT.lock()
                    && last.is_some()
                {
                    *last = Some((x, y));
                }
                post_with(WM_AGENT_REST, 0, x, y);
            }
        }
        Verdict::Hide => {
            if !rest.veiled {
                rest.veiled = true;
                VEILED.store(true, Ordering::SeqCst);
                post_with(WM_AGENT_REST, 1, 0.0, 0.0);
            }
        }
        Verdict::Drop => {
            drop(resting);
            AgentCursor::shared().hide();
        }
    }
}

/// How long an action waits for the pointer, by `COMPUTER_USE_SPEED`.
fn travel_wait_micros(from: Option<(f64, f64)>, x: f64, y: f64) -> u64 {
    crate::speed::current().wait_micros(from, x, y)
}

/// A plain move takes point_at's caption down first.
fn drop_caption() {
    if CAPTION_UP.load(Ordering::SeqCst) {
        if let Ok(mut pending) = PENDING_LABEL.lock() {
            *pending = None;
        }
        post_label();
    }
}

fn post_label() {
    let hwnd = HWND(HWND_PTR.load(Ordering::Relaxed) as *mut _);
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_AGENT_LABEL, WPARAM(0), LPARAM(0));
    }
}

fn agent_cursor_enabled() -> bool {
    // Remote control steers the real pointer, so the overlay would be a second
    // cursor chasing the first one.
    if crate::identity::remote_control() {
        return false;
    }
    match crate::identity::env_var("AGENT_CURSOR").ok_or(()) {
        Ok(value) => {
            let v = value.trim();
            !(v == "0" || v.eq_ignore_ascii_case("false") || v.eq_ignore_ascii_case("off"))
        }
        Err(_) => true,
    }
}

fn post(msg: u32, x: f64, y: f64) {
    post_with(msg, 0, x, y);
}

fn post_with(msg: u32, wparam: usize, x: f64, y: f64) {
    let hwnd = HWND(HWND_PTR.load(Ordering::Relaxed) as *mut _);
    if hwnd.0.is_null() {
        return;
    }
    let xi = x.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16 as u16 as isize;
    let yi = y.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16 as u16 as isize;
    unsafe {
        let _ = PostMessageW(Some(hwnd), msg, WPARAM(wparam), LPARAM((yi << 16) | xi));
    }
}

struct Anim {
    current: Option<(f64, f64)>,
    target: (f64, f64),
    vel: (f64, f64),
    path_from: (f64, f64),
    path_c1: (f64, f64),
    path_c2: (f64, f64),
    path_to: (f64, f64),
    path_elapsed: f64,
    path_duration: f64,
    path_active: bool,
    arc_sign: f64,
    phase: f64,
    tilt: f64,
    alpha: f64,
    fading: bool,
    visible: bool,
    /// Off screen until the watcher says its spot shows again (`WM_AGENT_REST`):
    /// still the pointer, with its caption, just not drawn.
    veiled: bool,
    /// It is on its way to press.
    press_due: bool,
    /// Seconds since it landed to press; None when no press is shown.
    press: Option<f64>,
    fade_in_ms: f64,
    /// When the last frame was drawn: the timer's ticks are not 16 ms apart.
    drawn: Option<Instant>,
}

impl Anim {
    fn new() -> Self {
        Self {
            current: None,
            target: (0.0, 0.0),
            vel: (0.0, 0.0),
            path_from: (0.0, 0.0),
            path_c1: (0.0, 0.0),
            path_c2: (0.0, 0.0),
            path_to: (0.0, 0.0),
            path_elapsed: 0.0,
            path_duration: 0.0,
            path_active: false,
            arc_sign: 1.0,
            phase: 0.0,
            tilt: 0.0,
            alpha: 0.0,
            fading: false,
            visible: false,
            veiled: false,
            press_due: false,
            press: None,
            fade_in_ms: FADE_IN_MS,
            drawn: None,
        }
    }
}

struct Framebuf {
    bits: *mut u8,
    hdc: windows::Win32::Graphics::Gdi::HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
}

fn ui_thread() {
    unsafe {
        // Named after the identity so an embedding app's overlay is its own
        // window class (and title) rather than the standalone server's.
        let identity = crate::identity::get();
        let class_name = windows::core::HSTRING::from(format!("{}Overlay", identity.agent_cursor_name));
        let class = windows::core::PCWSTR(class_name.as_ptr());
        let title_text = if identity.agent_cursor_name == crate::identity::DEFAULT_AGENT_CURSOR_NAME {
            "Munim Agent Cursor".to_string()
        } else {
            identity.agent_cursor_name.clone()
        };
        let title = windows::core::HSTRING::from(title_text);
        let module = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: HINSTANCE(module.0),
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let hwnd = match CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            windows::core::PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            SIDE,
            SIDE,
            None,
            None,
            Some(HINSTANCE(module.0)),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(_) => return,
        };
        HWND_PTR.store(hwnd.0 as isize, Ordering::Relaxed);
        let _ = ShowWindow(hwnd, SW_HIDE);

        // point_at's caption: a second click-through layered window.
        let caption_class_name = windows::core::HSTRING::from(format!("{}Caption", identity.agent_cursor_name));
        let caption_class = windows::core::PCWSTR(caption_class_name.as_ptr());
        let caption_wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(caption_proc),
            hInstance: HINSTANCE(module.0),
            lpszClassName: caption_class,
            ..Default::default()
        };
        let _ = RegisterClassExW(&caption_wc);
        if let Ok(caption) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            caption_class,
            windows::core::PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(HINSTANCE(module.0)),
            None,
        ) {
            CAPTION_HWND_PTR.store(caption.0 as isize, Ordering::Relaxed);
            let _ = ShowWindow(caption, SW_HIDE);
        }

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        HWND_PTR.store(0, Ordering::Relaxed);
    }
}

thread_local! {
    static STATE: std::cell::RefCell<Anim> = std::cell::RefCell::new(Anim::new());
    static FB: std::cell::RefCell<Option<Framebuf>> = const { std::cell::RefCell::new(None) };
    static CAPTION: std::cell::RefCell<Option<Caption>> = const { std::cell::RefCell::new(None) };
}

unsafe extern "system" fn caption_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// point_at's rendered caption: a premultiplied BGRA pill in its own DC.
struct Caption {
    hdc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    width: i32,
    height: i32,
    /// The size the caption is placed by: its own, or the whole caption's
    /// while it is still being written out, so it does not change sides of
    /// the pointer as it grows.
    place: (i32, i32),
    shown: bool,
}

/// A caption being written out a character at a time, the way generated text
/// arrives, instead of appearing whole.
struct Typing {
    text: Vec<char>,
    /// How many characters are on screen.
    shown: usize,
    started: std::time::Instant,
    per_char: Duration,
    /// The whole caption's size (see `Caption::place`).
    full: (i32, i32),
}

thread_local! {
    static TYPING: std::cell::RefCell<Option<Typing>> = const { std::cell::RefCell::new(None) };
}

/// The timer that writes the caption out, beside the animation's timer 1.
const TYPE_TIMER: usize = 2;

/// The time one character of a caption takes to appear: 35 ms at most, and
/// less for a long caption, so that the longest (80 characters) is written
/// out in about 1.2 s and leaves the person time to read it.
fn type_pace(chars: usize) -> Duration {
    Duration::from_millis((1200 / chars.max(1) as u64).clamp(12, 35))
}

/// How many of `total` characters are written `elapsed` after the first.
fn typed_so_far(elapsed: Duration, per_char: Duration, total: usize) -> usize {
    ((elapsed.as_millis() / per_char.as_millis().max(1)) as usize).saturating_add(1).min(total)
}

fn caption_hwnd() -> Option<HWND> {
    let raw = CAPTION_HWND_PTR.load(Ordering::Relaxed);
    (raw != 0).then(|| HWND(raw as *mut _))
}

unsafe fn destroy_caption(caption: Caption) {
    unsafe {
        let _ = SelectObject(caption.hdc, caption.old);
        let _ = DeleteObject(caption.dib.into());
        let _ = DeleteDC(caption.hdc);
    }
}

/// Take the caption down (and free it).
unsafe fn hide_caption() {
    CAPTION.with(|cell| {
        if let Some(caption) = cell.borrow_mut().take() {
            unsafe { destroy_caption(caption) };
        }
    });
    CAPTION_UP.store(false, Ordering::SeqCst);
    TYPING.with(|cell| *cell.borrow_mut() = None);
    if let Some(hwnd) = caption_hwnd() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

/// Take the caption off screen and keep it, for a pointer that is off screen
/// for now: it comes back with the pointer.
unsafe fn stow_caption() {
    CAPTION.with(|cell| {
        if let Some(caption) = cell.borrow_mut().as_mut() {
            caption.shown = false;
        }
    });
    if let Some(hwnd) = caption_hwnd() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

/// Draw `text` as a rounded black pill with white text. GDI leaves alpha at 0,
/// so text is drawn over the opaque pill colour and every pixel's alpha (and
/// premultiplied colour) is set afterwards from the pill's shape.
unsafe fn render_caption(text: &str) -> Option<Caption> {
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let dpi = GetDeviceCaps(Some(screen), LOGPIXELSY).max(96);
        let hdc = CreateCompatibleDC(Some(screen));
        let _ = ReleaseDC(None, screen);
        if hdc.is_invalid() {
            return None;
        }
        let scale = f64::from(dpi) / 96.0;
        let face = windows::core::HSTRING::from("Segoe UI");
        let font = CreateFontW(
            -((13.0 * scale * 96.0 / 72.0).round() as i32),
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            windows::core::PCWSTR(face.as_ptr()),
        );
        let old_font = SelectObject(hdc, HGDIOBJ(font.0));
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut extent = SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &wide, &mut extent);
        let pad_x = (10.0 * scale).round() as i32;
        let pad_y = (5.0 * scale).round() as i32;
        let width = (extent.cx + 2 * pad_x).clamp(1, 4000);
        let height = (extent.cy + 2 * pad_y).clamp(1, 400);

        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib = match CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(dib) if !bits.is_null() => dib,
            _ => {
                let _ = SelectObject(hdc, old_font);
                let _ = DeleteObject(font.into());
                let _ = DeleteDC(hdc);
                return None;
            }
        };
        let old = SelectObject(hdc, HGDIOBJ(dib.0));
        let len = (width * height * 4) as usize;
        let buf = std::slice::from_raw_parts_mut(bits as *mut u8, len);
        // A black pill under white text, stored BGRA.
        for pixel in buf.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[0, 0, 0, 0]);
        }
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, COLORREF(0x00FF_FFFF));
        let mut rect = RECT { left: pad_x, top: pad_y, right: width - pad_x + 2, bottom: height - pad_y + 2 };
        let _ = DrawTextW(hdc, &mut wide, &mut rect, DT_SINGLELINE | DT_LEFT | DT_TOP | DT_NOPREFIX);
        let _ = GdiFlush();
        let _ = SelectObject(hdc, old_font);
        let _ = DeleteObject(font.into());

        let radius = f64::from(height) / 2.0;
        for y in 0..height {
            for x in 0..width {
                let coverage = pill_coverage(f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(width), f64::from(height), radius);
                let i = ((y * width + x) * 4) as usize;
                let alpha = (coverage * 245.0).round() as u16;
                for channel in 0..3 {
                    buf[i + channel] = ((u16::from(buf[i + channel]) * alpha + 127) / 255) as u8;
                }
                buf[i + 3] = alpha as u8;
            }
        }
        Some(Caption { hdc, dib, old, width, height, place: (width, height), shown: false })
    }
}

/// How much of the pixel at (`x`, `y`) lies inside a `width`×`height` pill, with
/// a one-pixel soft edge.
fn pill_coverage(x: f64, y: f64, width: f64, height: f64, radius: f64) -> f64 {
    let cx = x.clamp(radius, (width - radius).max(radius));
    let cy = height / 2.0;
    let outside = (x - cx).hypot(y - cy) - radius;
    (0.5 - outside).clamp(0.0, 1.0)
}

/// The work area (left, top, right, bottom) of the display the pointer is on.
unsafe fn display_around(x: f64, y: f64) -> Option<(i32, i32, i32, i32)> {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    let point = POINT { x: x.round() as i32, y: y.round() as i32 };
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info).as_bool().then_some(())?;
    }
    let area = info.rcWork;
    Some((area.left, area.top, area.right, area.bottom))
}

/// How far right of the fingertip the caption starts: clear of the hand,
/// which reaches 13 px right of it.
const CAPTION_RIGHT: i32 = 20;
/// How far below the fingertip the caption's top edge is: beside the hand
/// (which reaches 23 px below it) and a little lower than the fingertip, so
/// the caption does not sit on the control being pointed at.
const CAPTION_BELOW: i32 = 18;

/// Where the caption's top-left corner goes for a pointer at `at`: to the
/// right of the hand and slightly below its fingertip (`CAPTION_RIGHT`,
/// `CAPTION_BELOW`). A caption that would run off the display's right edge goes to
/// the left of the fingertip instead (a target near that edge used to show
/// only the start of its caption), and one that fits on neither side is kept
/// on the display below the hand. Likewise at the bottom edge it goes above.
fn caption_origin(at: (f64, f64), size: (i32, i32), display: Option<(i32, i32, i32, i32)>) -> (i32, i32) {
    const MARGIN: i32 = 6;
    let (cx, cy) = (at.0.round() as i32, at.1.round() as i32);
    let (width, height) = size;
    let (mut x, mut y) = (cx + CAPTION_RIGHT, cy + CAPTION_BELOW);
    let Some((left, top, right, bottom)) = display else { return (x, y) };
    if x + width > right - MARGIN {
        let beside = cx - 8 - width;
        if beside >= left + MARGIN {
            x = beside;
        } else {
            // Wider than the room on either side: under the hand, as far
            // right as it fits.
            x = (right - MARGIN - width).max(left + MARGIN);
            y = cy + 34;
        }
    }
    if y + height > bottom - MARGIN {
        y = (cy - 8 - height).max(top + MARGIN);
    }
    (x, y)
}

/// Keep the caption beside the pointer, as visible as the pointer is.
unsafe fn present_caption(state: &Anim) {
    let Some(hwnd) = caption_hwnd() else { return };
    let Some((cx, cy)) = state.current else { return };
    // Off screen with its pointer (a caption still being written out would
    // otherwise show itself again).
    if state.veiled && state.alpha <= 0.0 {
        return;
    }
    CAPTION.with(|cell| {
        let mut slot = cell.borrow_mut();
        let Some(caption) = slot.as_mut() else { return };
        let src = POINT { x: 0, y: 0 };
        let size = SIZE { cx: caption.width, cy: caption.height };
        let (x, y) = caption_origin((cx, cy), caption.place, unsafe { display_around(cx, cy) });
        let dst = POINT { x, y };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (state.alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&dst),
                Some(&size),
                Some(caption.hdc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            if !caption.shown {
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                caption.shown = true;
            }
        }
    });
}

/// Write out the characters of the caption that are due. False once the
/// caption is whole, or gone, and the timer can stop.
unsafe fn type_step() -> bool {
    // (the text so far, the whole caption's size, whether that is all of it)
    let due = TYPING.with(|cell| {
        let mut slot = cell.borrow_mut();
        let typing = slot.as_mut()?;
        let target = typed_so_far(typing.started.elapsed(), typing.per_char, typing.text.len());
        if target <= typing.shown {
            return Some(None);
        }
        typing.shown = target;
        let so_far: String = typing.text[..target].iter().collect();
        let (full, done) = (typing.full, target == typing.text.len());
        if done {
            *slot = None;
        }
        Some(Some((so_far, full, done)))
    });
    let Some(due) = due else { return false };
    let Some((so_far, full, done)) = due else { return true };
    if let Some(mut caption) = unsafe { render_caption(&so_far) } {
        caption.place = full;
        CAPTION.with(|cell| {
            let mut slot = cell.borrow_mut();
            if let Some(old) = slot.take() {
                caption.shown = old.shown;
                unsafe { destroy_caption(old) };
            }
            *slot = Some(caption);
        });
        STATE.with(|cell| unsafe { present_caption(&cell.borrow()) });
    }
    !done
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_AGENT_MOVE | WM_AGENT_PRESS => {
                let x = (lparam.0 & 0xFFFF) as i16 as f64;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f64;
                let popping = msg == WM_AGENT_PRESS;
                STATE.with(|cell| {
                    let mut state = cell.borrow_mut();
                    begin(&mut state, x, y, popping);
                    ensure_shown(hwnd, &state);
                });
                FB.with(|cell| {
                    let mut slot = cell.borrow_mut();
                    if slot.is_none() {
                        *slot = make_framebuf(hwnd);
                    }
                });
                let _ = SetTimer(Some(hwnd), 1, TICK_MS, None);
                STATE.with(|state_cell| {
                    FB.with(|fb_cell| {
                        let mut state = state_cell.borrow_mut();
                        let mut fb = fb_cell.borrow_mut();
                        tick(hwnd, &mut state, fb.as_mut());
                    });
                });
                LRESULT(0)
            }
            WM_AGENT_LABEL => {
                let label = PENDING_LABEL.lock().ok().and_then(|pending| pending.clone());
                hide_caption();
                let _ = KillTimer(Some(hwnd), TYPE_TIMER);
                // Measured whole first (where it goes depends on its full
                // width), then written out from its first character.
                if let Some(text) = label
                    && let Some(whole) = render_caption(&text)
                {
                    let full = (whole.width, whole.height);
                    let chars: Vec<char> = text.chars().collect();
                    let first: String = chars.iter().take(1).collect();
                    let caption = if chars.len() > 1 { render_caption(&first) } else { None };
                    let caption = match caption {
                        Some(mut started) => {
                            destroy_caption(whole);
                            started.place = full;
                            TYPING.with(|cell| {
                                *cell.borrow_mut() = Some(Typing {
                                    per_char: type_pace(chars.len()),
                                    text: chars,
                                    shown: 1,
                                    started: std::time::Instant::now(),
                                    full,
                                });
                            });
                            let _ = SetTimer(Some(hwnd), TYPE_TIMER, TICK_MS, None);
                            started
                        }
                        None => whole,
                    };
                    CAPTION.with(|cell| *cell.borrow_mut() = Some(caption));
                    CAPTION_UP.store(true, Ordering::SeqCst);
                    STATE.with(|cell| present_caption(&cell.borrow()));
                }
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TYPE_TIMER => {
                if !type_step() {
                    let _ = KillTimer(Some(hwnd), TYPE_TIMER);
                }
                LRESULT(0)
            }
            WM_AGENT_HIDE => {
                STATE.with(|cell| {
                    let mut state = cell.borrow_mut();
                    state.fading = true;
                });
                let _ = SetTimer(Some(hwnd), 1, TICK_MS, None);
                LRESULT(0)
            }
            WM_AGENT_REST => {
                let x = (lparam.0 & 0xFFFF) as i16 as f64;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f64;
                let up = STATE.with(|cell| {
                    let mut state = cell.borrow_mut();
                    // Faded out meanwhile: it stays gone.
                    if !state.visible || state.fading || state.current.is_none() {
                        return false;
                    }
                    if wparam.0 == 1 {
                        state.veiled = true;
                    } else {
                        // What it is on moved: it is there at once, with no flight.
                        state.veiled = false;
                        state.target = (x, y);
                        if state.path_active {
                            state.path_to = (x, y);
                        } else {
                            state.current = Some((x, y));
                        }
                    }
                    true
                });
                if up {
                    let _ = SetTimer(Some(hwnd), 1, TICK_MS, None);
                }
                LRESULT(0)
            }
            WM_TIMER => {
                let keep = STATE.with(|state_cell| {
                    FB.with(|fb_cell| {
                        let mut state = state_cell.borrow_mut();
                        let mut fb = fb_cell.borrow_mut();
                        tick(hwnd, &mut state, fb.as_mut())
                    })
                });
                if !keep {
                    let _ = KillTimer(Some(hwnd), 1);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                FB.with(|cell| {
                    if let Some(fb) = cell.borrow_mut().take() {
                        destroy_framebuf(fb);
                    }
                });
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn begin(state: &mut Anim, x: f64, y: f64, pressing: bool) {
    state.target = (x, y);
    state.veiled = false;
    state.press_due = pressing;
    state.press = None;
    // The time it stood still is no part of this movement.
    state.drawn = None;
    let fresh = state.current.is_none() || !state.visible || state.alpha < 0.05;
    if fresh {
        state.current = Some((x, y));
        state.vel = (0.0, 0.0);
        state.path_active = false;
        state.tilt = 0.0;
        // Fade in — never pop to full opacity.
        state.alpha = 0.0;
        state.fade_in_ms = if pressing { PRESS_FADE_IN_MS } else { FADE_IN_MS };
        state.fading = false;
        state.visible = true;
        return;
    }

    let from = state.current.unwrap_or((x, y));
    let dx = x - from.0;
    let dy = y - from.1;
    let dist = dx.hypot(dy);
    state.alpha = 1.0;
    state.fading = false;
    state.visible = true;

    if dist < 2.0 {
        state.current = Some((x, y));
        state.vel = (0.0, 0.0);
        state.path_active = false;
        state.tilt = 0.0;
        return;
    }

    // Cubic flight: bank through cruise, flare upright into the target.
    state.arc_sign *= -1.0;
    let handle = (dist * 0.35).clamp(40.0, 180.0);
    let nx = -dy / dist;
    let ny = dx / dist;
    let start_dir = if state.tilt.abs() > 0.05 {
        let ang = -state.tilt;
        (ang.sin(), -ang.cos())
    } else {
        (dx / dist, dy / dist)
    };
    let depart = handle.min(dist * 0.45);
    state.path_from = from;
    state.path_to = (x, y);
    state.path_c1 = (
        from.0 + start_dir.0 * depart + nx * (dist * 0.18).min(90.0) * state.arc_sign,
        from.1 + start_dir.1 * depart + ny * (dist * 0.18).min(90.0) * state.arc_sign,
    );
    let approach = (handle * 0.9).min((dist * 0.28).max(28.0));
    state.path_c2 = (x, y + approach);
    state.path_duration = crate::speed::current().flight_seconds(dist);
    state.path_elapsed = 0.0;
    state.path_active = true;
    state.vel = (0.0, 0.0);
}

fn cubic_bezier(
    p0: (f64, f64),
    p1: (f64, f64),
    p2: (f64, f64),
    p3: (f64, f64),
    t: f64,
) -> (f64, f64) {
    let o = 1.0 - t;
    let o2 = o * o;
    let t2 = t * t;
    (
        o2 * o * p0.0 + 3.0 * o2 * t * p1.0 + 3.0 * o * t2 * p2.0 + t2 * t * p3.0,
        o2 * o * p0.1 + 3.0 * o2 * t * p1.1 + 3.0 * o * t2 * p2.1 + t2 * t * p3.1,
    )
}

fn cubic_bezier_tangent(
    p0: (f64, f64),
    p1: (f64, f64),
    p2: (f64, f64),
    p3: (f64, f64),
    t: f64,
) -> (f64, f64) {
    let o = 1.0 - t;
    (
        3.0 * o * o * (p1.0 - p0.0) + 6.0 * o * t * (p2.0 - p1.0) + 3.0 * t * t * (p3.0 - p2.0),
        3.0 * o * o * (p1.1 - p0.1) + 6.0 * o * t * (p2.1 - p1.1) + 3.0 * t * t * (p3.1 - p2.1),
    )
}

unsafe fn ensure_shown(hwnd: HWND, state: &Anim) {
    if let Some((cx, cy)) = state.current {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                (cx - HOTSPOT).round() as i32,
                (cy - HOTSPOT).round() as i32,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
}

/// Returns false when the animation can sleep (timer may stop).
unsafe fn tick(hwnd: HWND, state: &mut Anim, fb: Option<&mut Framebuf>) -> bool {
    let mut busy = false;
    // A thread held up for a moment does not make the pointer jump.
    let dt = state.drawn.replace(Instant::now()).map_or(0.0, |drawn| drawn.elapsed().as_secs_f64()).clamp(0.001, 0.05);
    let passed_ms = dt * 1000.0;

    if state.fading {
        state.alpha = (state.alpha - passed_ms / FADE_OUT_MS).max(0.0);
        busy = state.alpha > 0.0;
        if state.alpha <= 0.0 {
            state.visible = false;
            state.veiled = false;
            state.current = None;
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
                hide_caption();
            }
            return false;
        }
    } else if state.veiled {
        // Off screen until its spot shows again: faded out, then kept as it
        // is with the timer stopped.
        state.alpha = (state.alpha - passed_ms / FADE_OUT_MS).max(0.0);
        if state.alpha <= 0.0 {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
                stow_caption();
            }
            return false;
        }
        busy = true;
    } else if state.visible && state.alpha < 1.0 {
        // Fade in on first appear (and after a prior fade-out).
        state.alpha = (state.alpha + passed_ms / state.fade_in_ms).min(1.0);
        busy = true;
    }

    if let Some(mut cur) = state.current {
        if state.path_active {
            state.path_elapsed += dt;
            let u = (state.path_elapsed / state.path_duration.max(0.001)).min(1.0);
            let t = u * u * (3.0 - 2.0 * u);
            let pos = cubic_bezier(
                state.path_from,
                state.path_c1,
                state.path_c2,
                state.path_to,
                t,
            );
            let tan = cubic_bezier_tangent(
                state.path_from,
                state.path_c1,
                state.path_c2,
                state.path_to,
                t,
            );
            state.vel = ((pos.0 - cur.0) / dt, (pos.1 - cur.1) / dt);
            cur = pos;
            state.current = Some(cur);

            let tan_len = tan.0.hypot(tan.1);
            if tan_len > 0.001 {
                let desired = -tan.0.atan2(-tan.1);
                let mut delta = desired - state.tilt;
                while delta > std::f64::consts::PI {
                    delta -= std::f64::consts::TAU;
                }
                while delta < -std::f64::consts::PI {
                    delta += std::f64::consts::TAU;
                }
                let follow = ((0.12 + t * 0.55) + dt * 6.0).min(1.0);
                state.tilt += delta * follow;
            }

            if u >= 1.0 {
                state.current = Some(state.path_to);
                state.vel = (0.0, 0.0);
                state.tilt = 0.0; // path flared upright
                state.path_active = false;
            }
            busy = true;

            unsafe {
                let (cx, cy) = state.current.unwrap_or(cur);
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    (cx - HOTSPOT).round() as i32,
                    (cy - HOTSPOT).round() as i32,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        } else {
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    (cur.0 - HOTSPOT).round() as i32,
                    (cur.1 - HOTSPOT).round() as i32,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    }

    if let Some(since) = state.press {
        let now = since + dt;
        if since < DIP && now >= DIP {
            FINGER_DOWN.fetch_add(1, Ordering::SeqCst);
        }
        state.press = (now < DIP + WAVE_GAP + WAVE).then_some(now);
    } else if state.press_due && !state.path_active && state.alpha >= 0.9 {
        state.press_due = false;
        state.press = Some(0.0);
    }

    if state.visible && state.alpha > 0.05 {
        state.phase += 0.08;
        busy = true;
    }

    if let Some(fb) = fb {
        unsafe {
            render(fb, state);
            present(hwnd, fb, state.alpha);
        }
    }
    unsafe { present_caption(state) };

    busy || state.visible
}

unsafe fn make_framebuf(hwnd: HWND) -> Option<Framebuf> {
    unsafe {
        let screen = GetDC(Some(hwnd));
        if screen.is_invalid() {
            return None;
        }
        let hdc = CreateCompatibleDC(Some(screen));
        let _ = ReleaseDC(Some(hwnd), screen);
        if hdc.is_invalid() {
            return None;
        }

        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIDE,
                biHeight: -SIDE, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let dib = match CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(dib) if !bits.is_null() => dib,
            _ => {
                let _ = DeleteDC(hdc);
                return None;
            }
        };
        let old = SelectObject(hdc, HGDIOBJ(dib.0));
        Some(Framebuf {
            bits: bits as *mut u8,
            hdc,
            dib,
            old,
        })
    }
}

unsafe fn destroy_framebuf(fb: Framebuf) {
    unsafe {
        let _ = SelectObject(fb.hdc, fb.old);
        let _ = DeleteObject(fb.dib.into());
        let _ = DeleteDC(fb.hdc);
    }
}

unsafe fn present(hwnd: HWND, fb: &Framebuf, alpha: f64) {
    unsafe {
        let mut src = POINT { x: 0, y: 0 };
        let mut size = SIZE {
            cx: SIDE,
            cy: SIDE,
        };
        let mut dst = POINT { x: 0, y: 0 };
        let mut rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rect);
        dst.x = rect.left;
        dst.y = rect.top;

        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(
            hwnd,
            None,
            Some(&dst),
            Some(&size),
            Some(fb.hdc),
            Some(&src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
    }
}

fn put_px(buf: &mut [u8], x: i32, y: i32, r: u8, g: u8, b: u8, a: u8) {
    if x < 0 || y < 0 || x >= SIDE || y >= SIDE || a == 0 {
        return;
    }
    let i = ((y * SIDE + x) * 4) as usize;
    // Premultiplied BGRA for UpdateLayeredWindow
    let af = a as u16;
    let dst_b = buf[i] as u16;
    let dst_g = buf[i + 1] as u16;
    let dst_r = buf[i + 2] as u16;
    let dst_a = buf[i + 3] as u16;
    let inv = 255u16.saturating_sub(af);
    let out_a = af + (dst_a * inv + 127) / 255;
    let out_b = (b as u16 * af + dst_b * inv + 127) / 255;
    let out_g = (g as u16 * af + dst_g * inv + 127) / 255;
    let out_r = (r as u16 * af + dst_r * inv + 127) / 255;
    buf[i] = out_b.min(255) as u8;
    buf[i + 1] = out_g.min(255) as u8;
    buf[i + 2] = out_r.min(255) as u8;
    buf[i + 3] = out_a.min(255) as u8;
}

unsafe fn render(fb: &mut Framebuf, state: &Anim) {
    let len = (SIDE * SIDE * 4) as usize;
    let buf = unsafe { std::slice::from_raw_parts_mut(fb.bits, len) };
    draw(buf, state.press);
}

/// One frame: the hand, and what a press this long ago still shows.
fn draw(buf: &mut [u8], press: Option<f64>) {
    buf.fill(0);
    if let Some(since) = press {
        draw_waves(buf, since);
    }
    blit_cursor_png(buf, 1.0 - DIPPED * press.map_or(0.0, dip));
}

/// How far the finger is down, 0 to 1.
fn dip(since: f64) -> f64 {
    let down = if since < DIP { since / DIP } else { 1.0 - (since - DIP) / RISE };
    let down = down.clamp(0.0, 1.0);
    down * down * (3.0 - 2.0 * down)
}

/// Two thin rings that run out from the fingertip and fade: a light touch, in
/// a grey that shows on a dark window and on a white one.
fn draw_waves(buf: &mut [u8], since: f64) {
    for start in [DIP, DIP + WAVE_GAP] {
        let age = (since - start) / WAVE;
        if !(0.0..1.0).contains(&age) {
            continue;
        }
        let out = 1.0 - (1.0 - age).powi(3);
        let fade = 0.8 * (1.0 - age * age);
        let radius = 4.0 + (WAVE_REACH - 4.0) * out;
        for y in 0..SIDE {
            for x in 0..SIDE {
                let from = (f64::from(x) + 0.5 - HOTSPOT).hypot(f64::from(y) + 0.5 - HOTSPOT);
                let off = (from - radius).abs();
                let line = (0.6 - off + 0.5).clamp(0.0, 1.0);
                put_px(buf, x, y, 140, 140, 140, (line * fade * 255.0).round() as u8);
            }
        }
    }
}

/// The pointer's artwork: "Bold Cartoon Pixel - Link" by JosiElPro, released
/// under CC0 (public domain), from cursors-4u.com. The 32 px frame of the .cur
/// sits on a 112 px canvas with the fingertip at the centre.
fn cursor_rgba() -> &'static [(u8, u8, u8, u8)] {
    use std::sync::OnceLock;
    static PIXELS: OnceLock<Vec<(u8, u8, u8, u8)>> = OnceLock::new();
    PIXELS.get_or_init(|| {
        let bytes = include_bytes!("cursor_hand_112.png");
        let img = image::load_from_memory(bytes)
            .expect("cursor_hand_112.png")
            .into_rgba8();
        assert_eq!(img.width(), SIDE as u32);
        assert_eq!(img.height(), SIDE as u32);
        img.pixels()
            .map(|p| {
                let [r, g, b, a] = p.0;
                (r, g, b, a)
            })
            .collect()
    })
}

/// Copy the hand onto the frame, upright. At rest it is unscaled, so the pixel
/// art stays crisp; a finger going down draws it a little smaller for a
/// moment. Its fingertip is the sprite's centre, the window's hotspot, and
/// stays where it is.
fn blit_cursor_png(buf: &mut [u8], scale: f64) {
    let hand = cursor_rgba();
    let source = |at: i32| ((f64::from(at) + 0.5 - HOTSPOT) / scale + HOTSPOT).floor() as i32;
    for y in 0..SIDE {
        for x in 0..SIDE {
            let (from_x, from_y) = (source(x), source(y));
            if (0..SIDE).contains(&from_x) && (0..SIDE).contains(&from_y) {
                let (r, g, b, a) = hand[(from_y * SIDE + from_x) as usize];
                put_px(buf, x, y, r, g, b, a);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A landing at the clock's pace, without a window.
    #[test]
    fn a_press_dips_the_finger_and_sends_out_waves() {
        let frame = |press: Option<f64>| {
            let mut buf = vec![0; (SIDE * SIDE * 4) as usize];
            draw(&mut buf, press);
            buf
        };
        let rest = frame(None);
        for (pixel, &(_, _, _, a)) in rest.chunks_exact(4).zip(cursor_rgba()) {
            assert_eq!(pixel[3], a, "at rest it is the artwork as it is");
        }
        assert_eq!((dip(0.0), dip(DIP), dip(DIP + RISE)), (0.0, 1.0, 0.0));
        assert_ne!(frame(Some(DIP)), rest);
        // How far left of the fingertip anything is drawn: the hand is not.
        let reach = |press: f64| {
            let row = (HOTSPOT as i32 * SIDE * 4) as usize;
            let buf = frame(Some(press));
            (0..HOTSPOT as usize).find(|x| buf[row + x * 4 + 3] > 0).map_or(0, |x| HOTSPOT as usize - x)
        };
        assert!(reach(DIP + 0.05) < reach(DIP + 0.15) && reach(DIP + 0.15) < reach(DIP + 0.3), "it runs out");
        for press in 0..60 {
            let buf = frame(Some(f64::from(press) / 100.0));
            let edge = |at: i32| at == 0 || at == SIDE - 1;
            let cut = (0..SIDE * SIDE).any(|i| (edge(i % SIDE) || edge(i / SIDE)) && buf[(i * 4 + 3) as usize] > 0);
            assert!(!cut, "cut off at the window's edge after {press} cs");
        }
        assert_eq!(frame(Some(DIP + WAVE_GAP + WAVE)), rest);
    }

    /// Shows three presses on this screen, without clicking anything, and says
    /// how long each would have held the click up; OUT gets a picture of one:
    /// OUT=press.png cargo test -- --ignored a_press_is_waited_for --nocapture
    #[test]
    #[ignore = "draws on this screen"]
    fn a_press_is_waited_for_only_when_somebody_watches() {
        let cursor = AgentCursor::shared();
        let took = |x: f64, y: f64, press: fn(&AgentCursor, f64, f64)| {
            let (began, before) = (Instant::now(), FINGER_DOWN.load(Ordering::SeqCst));
            press(cursor, x, y);
            (began.elapsed(), FINGER_DOWN.load(Ordering::SeqCst) > before)
        };
        let (behind, _) = took(300.0, 300.0, AgentCursor::press_behind);
        assert!(behind < Duration::from_millis(20), "{behind:?}");
        thread::sleep(Duration::from_millis(900));
        crate::speed::start_voice();
        for (x, y) in [(900.0, 500.0), (960.0, 520.0), (960.0, 520.0)] {
            let before = FINGER_DOWN.load(Ordering::SeqCst);
            let (held, down) = took(x, y, AgentCursor::press);
            println!("held for {held:?}");
            if crate::speed::shows_presses() {
                assert!(down && held < Duration::from_millis(850));
            } else {
                assert!(held < Duration::from_millis(40), "{held:?}");
                thread::sleep(Duration::from_millis(450));
                assert!(FINGER_DOWN.load(Ordering::SeqCst) > before, "the finger still presses");
            }
        }
        thread::sleep(Duration::from_millis(170));
        if let Ok(out) = std::env::var("OUT") {
            let shot = xcap::Monitor::all().unwrap()[0].capture_image().unwrap();
            image::imageops::crop_imm(&shot, 880, 440, 160, 160).to_image().save(out).unwrap();
        }
        thread::sleep(Duration::from_millis(500));
        cursor.hide();
        thread::sleep(Duration::from_millis(500));
    }

    /// Writes a press as a strip of frames, on white and on dark, to look at:
    /// OUT=strip.png cargo test -- --ignored a_press_to_look_at
    #[test]
    #[ignore = "writes a picture"]
    fn a_press_to_look_at() {
        let times = [0.0, 0.035, 0.07, 0.12, 0.18, 0.25, 0.33, 0.42, 0.52];
        let side = SIDE as u32;
        let mut strip = image::RgbaImage::new(side * times.len() as u32, side * 2);
        for (at, since) in times.iter().enumerate() {
            let mut buf = vec![0; (SIDE * SIDE * 4) as usize];
            draw(&mut buf, Some(*since));
            for (row, ground) in [255u32, 32].into_iter().enumerate() {
                for (i, px) in buf.chunks_exact(4).enumerate() {
                    let over = |c: u8| (u32::from(c) + ground * (255 - u32::from(px[3])) / 255).min(255) as u8;
                    let (x, y) = (i as u32 % side + at as u32 * side, i as u32 / side + row as u32 * side);
                    strip.put_pixel(x, y, image::Rgba([over(px[2]), over(px[1]), over(px[0]), 255]));
                }
            }
        }
        strip.save(std::env::var("OUT").expect("OUT")).unwrap();
    }

    const DISPLAY: Option<(i32, i32, i32, i32)> = Some((0, 0, 1920, 1040));

    #[test]
    fn a_caption_sits_right_of_the_hand_when_it_fits() {
        assert_eq!(caption_origin((400.0, 300.0), (300, 34), DISPLAY), (420, 318));
        // No display to measure against: the old place.
        assert_eq!(caption_origin((1900.0, 300.0), (300, 34), None), (1920, 318));
    }

    #[test]
    fn a_caption_near_the_right_edge_goes_left_of_the_fingertip() {
        // The Settings combo box of the dark-mode lesson: x 1529, a 420 px caption.
        let (x, y) = caption_origin((1529.0, 301.0), (420, 34), DISPLAY);
        assert_eq!((x, y), (1529 - 8 - 420, 319));
        assert!(x >= 0 && x + 420 <= 1920, "the whole caption is on the display");
    }

    #[test]
    fn a_caption_wider_than_either_side_goes_below_and_stays_on_the_display() {
        let (x, y) = caption_origin((1000.0, 500.0), (1500, 34), DISPLAY);
        assert_eq!(y, 534, "under the hand");
        assert!(x >= 0 && x + 1500 <= 1920, "{x}");
        // On a second display left of the primary one.
        let left = Some((-1920, 0, 0, 1040));
        let (x, _) = caption_origin((-30.0, 500.0), (400, 34), left);
        assert_eq!(x, -30 - 8 - 400);
    }

    #[test]
    fn a_caption_is_written_out_a_character_at_a_time() {
        use super::{type_pace, typed_so_far};
        use std::time::Duration;
        let ms = Duration::from_millis;
        // Short captions take 35 ms a character; the longest is done in about 1.2 s.
        assert_eq!(type_pace(8), ms(35));
        assert_eq!(type_pace(56), ms(21));
        assert_eq!(type_pace(80), ms(15));
        assert!(type_pace(80) * 80 <= ms(1250));
        assert_eq!(type_pace(0), ms(35));
        // The first character is there at once, the rest one pace apart, never past the end.
        assert_eq!(typed_so_far(ms(0), ms(21), 56), 1);
        assert_eq!(typed_so_far(ms(20), ms(21), 56), 1);
        assert_eq!(typed_so_far(ms(21), ms(21), 56), 2);
        assert_eq!(typed_so_far(ms(630), ms(21), 56), 31);
        assert_eq!(typed_so_far(ms(60_000), ms(21), 56), 56);
    }

    #[test]
    fn a_caption_at_the_bottom_edge_goes_above_the_pointer() {
        let (_, y) = caption_origin((400.0, 1030.0), (300, 34), DISPLAY);
        assert_eq!(y, 1030 - 8 - 34);
    }
}
