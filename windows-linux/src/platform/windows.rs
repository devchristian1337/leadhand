//! Windows backend, built on UI Automation.
//!
//! UI Automation is the direct counterpart to the macOS Accessibility API: the
//! same tree of roles, names and values, and the same patterns (Invoke, Value,
//! Text) that let us press a button properly instead of guessing at pixels.
//! Coordinates remain available as a fallback for canvas-style UIs that expose
//! nothing useful.

use std::collections::HashMap;

use uiautomation::UIAutomation;
use uiautomation::UIElement;
use uiautomation::core::{UICacheRequest, UICondition, UITreeWalker};
use uiautomation::inputs::{Mouse, MouseButton};
use uiautomation::patterns::{
    UIExpandCollapsePattern, UIInvokePattern, UIRangeValuePattern, UIScrollItemPattern, UIScrollPattern,
    UISelectionItemPattern, UISelectionPattern, UITextPattern, UITogglePattern, UIValuePattern,
};
use uiautomation::types::{ControlType, Handle, Point as UIPoint, ScrollAmount, TreeScope, UIProperty};
use uiautomation::variants::Variant;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::core::BOOL;
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MonitorFromPoint, MonitorFromWindow, ScreenToClient,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    IsWindowEnabled, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC,
    MOUSE_EVENT_FLAGS, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL,
    GetKeyboardState, MOUSEINPUT, MapVirtualKeyW, SendInput, SetKeyboardState, VIRTUAL_KEY, VkKeyScanW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChildWindowFromPointEx, CWP_SKIPDISABLED, CWP_SKIPINVISIBLE, EnumThreadWindows, EnumWindows, GW_OWNER, GetClassNameW,
    GetClientRect,
    GA_ROOT, GA_ROOTOWNER, GetAncestor, GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible,
    GetForegroundWindow, GetLastActivePopup, MSG, PM_NOREMOVE, PeekMessageW, PostMessageW, SMTO_ABORTIFHUNG, SW_RESTORE,
    SendMessageTimeoutW, WM_NULL,
    SetForegroundWindow, ShowWindow, WindowFromPoint, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEHWHEEL,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, GWL_STYLE,
    GWL_EXSTYLE, GW_HWNDNEXT,
    WS_EX_LAYERED, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};

use super::agent_cursor::AgentCursor;
use super::outline::{self, Bounds, Fingerprint, Listed, OcrMode, OcrText, truncate};
use super::pointer_tie::{self, ElementNow};
use super::typed;
use super::{Button, Desktop, DesktopError, ElementAction, Mods, Point, Result, ScrollDirection, StateOptions, format_app_list};
use crate::desktop_extra::{count_suffix, describe_extras, menu_matches, menu_missing, menu_trail, unsupported_action};
use crate::apps;
use crate::identity;
use crate::keys::{self, Key, Named};

/// One wheel notch, as Windows defines it.
const WHEEL_DELTA: i32 = 120;

/// How long one UI Automation call may wait on an app that does not answer.
const UIA_TRANSACTION_TIMEOUT_MS: u32 = 3000;
/// How long UI Automation may wait to connect to an app's provider.
const UIA_CONNECTION_TIMEOUT_MS: u32 = 1000;

/// What an id from the latest `get_app_state` stands for.
enum Entry {
    /// An accessibility element, with what it was when listed and the
    /// top-level window it lives in.
    Element { element: UIElement, fingerprint: Fingerprint, window: HWND },
    /// A line of on-screen text OCR found in `window`, acted on at its centre.
    Ocr { center: (f64, f64), window: HWND },
}

/// A registry entry that passed the freshness check.
enum Target {
    Element { element: UIElement, window: HWND, minimized: bool },
    Ocr { x: f64, y: f64, window: HWND },
}

pub struct WindowsDesktop {
    automation: UIAutomation,
    /// Entries from the most recent `get_app_state`, keyed by the numeric
    /// part of the `e12` ids handed to the model.
    registry: HashMap<u32, Entry>,
    /// Fetches a parent's children with every property the walk reads in one
    /// cross-process call, instead of a round trip per property per element.
    /// `None` if the request could not be built; the walk then reads live.
    batch: Option<Batch>,
    /// Top-level window of the last click or focus, as a raw handle. Clicks are
    /// delivered in the background and leave the user's window in front, so
    /// keystrokes that follow are steered here instead of to the foreground.
    input_window: Option<KeyTarget>,
    /// Apps (pids) where a field read back while typing never changed: their
    /// later type_text calls answer "not read back" without the long watch.
    unfollowed: std::collections::HashSet<u32>,
    /// While a run_steps list runs: keep a window brought forward for keys
    /// in front until the list ends, rather than handing the foreground back
    /// after every step.
    keep_loan: bool,
    /// The loan being kept: where the foreground goes back to.
    kept_loan: Option<Lent>,
    /// Where the controls the last read listed were, disabled ones included.
    controls: Vec<Bounds>,
}

/// The window keystrokes without an element_id go to: the one the agent last
/// acted in, with what is needed to follow it to a dialog it opens, and back
/// once it closes.
#[derive(Clone, Copy, Debug)]
struct KeyTarget {
    window: isize,
    /// The window that owns it, for a dialog; itself otherwise.
    owner: isize,
    pid: u32,
    /// The dialog of `window` that was already in use when it was chosen: the
    /// agent went past that one on purpose.
    popup: Option<isize>,
}

/// Whether keys for a window go to the dialog of it that is in use now.
/// Always when the window is disabled, as a modal dialog leaves it, and when
/// the dialog opened after the window was chosen: Ctrl+F and the words to
/// find went to the document, because the Find box is a window of its own.
/// Not when the agent acted in the window with that dialog already open.
fn popup_takes_keys(popup: isize, known: Option<isize>, window_enabled: bool) -> bool {
    !window_enabled || known != Some(popup)
}

/// The foreground, lent to the agent's window by `borrow_foreground`.
struct Lent {
    previous: HWND,
    /// Dropped once the foreground is back, which replays the user's keys.
    _held: Option<super::user_keys::Hold>,
}

struct Batch {
    request: UICacheRequest,
    all: UICondition,
    /// Children of a scroll container minus the rows UIA reports scrolled
    /// away, so a long list costs its visible rows rather than all of them.
    without_hidden_rows: UICondition,
    /// Just those hidden rows, to count them without fetching their properties.
    hidden_rows: UICondition,
    /// A window's whole tree, in the same control view `request` walks, with
    /// the same properties, in one round trip. Walking it a level per request
    /// cost one cross-process call per element with children: about 200 calls
    /// for a File Explorer window. What is off screen is still left out by
    /// the walk, by the same rules; it is just already fetched.
    tree: UICacheRequest,
    /// `tree` without what UIA reports off screen, left out by the provider
    /// so it is never fetched: a long page or list costs its visible part.
    /// Menus, tooltips, windows and dialogs stay in even when they report
    /// off screen, as the walk never skips them. Used when the walk would
    /// prune off-screen elements anyway; the walk's own check still runs
    /// on what comes back. `None` if the condition could not be built.
    visible_tree: Option<UICacheRequest>,
    /// What `check_hit` reads of the element under a point and of each
    /// parent it steps through, cached so each step is one call.
    hit: Option<HitRequests>,
}

struct HitRequests {
    /// The element under the point: identity, bounds, and what to call it
    /// in a refusal.
    at_point: UICacheRequest,
    /// A parent on the way up: identity and bounds only.
    step: UICacheRequest,
}

/// The properties `Node::cached` reads.
const BATCHED: [UIProperty; 11] = [
    UIProperty::ControlType,
    UIProperty::Name,
    UIProperty::IsEnabled,
    UIProperty::IsOffscreen,
    UIProperty::BoundingRectangle,
    UIProperty::ValueValue,
    UIProperty::IsScrollPatternAvailable,
    UIProperty::IsWindowPatternAvailable,
    UIProperty::WindowIsModal,
    UIProperty::IsDialog,
    UIProperty::ClassName,
];

impl WindowsDesktop {
    pub fn new() -> Result<Self> {
        let automation = Self::automation().map_err(|error| {
            DesktopError::new(format!("failed to initialise UI Automation: {error}"))
        })?;
        let batch = Self::batch_request(&automation);
        Ok(Self {
            automation,
            registry: HashMap::new(),
            batch,
            input_window: None,
            unfollowed: std::collections::HashSet::new(),
            keep_loan: false,
            kept_loan: None,
            controls: Vec::new(),
        })
    }

    /// The UI Automation client. The crate makes the Windows 7 `CUIAutomation`;
    /// `CUIAutomation8` (Windows 8 and later) hands over a window's whole tree
    /// about a fifth faster: a File Explorer window's 264 elements in 98 ms
    /// instead of 122 ms, and that one request is nearly all of get_app_state.
    /// Its defaults match the old client's (focus is still set before a
    /// pattern call), so acting is unchanged. The crate's client stays as the
    /// fallback.
    ///
    /// The newer client also takes shorter timeouts (`IUIAutomation2`): a
    /// hung app answers a call in at most 3 s instead of UIA's default 20 s,
    /// and one that never connects gives up after 1 s instead of 2 s. A whole
    /// tree request that runs out of time falls back to smaller requests.
    fn automation() -> uiautomation::Result<UIAutomation> {
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
        use windows::Win32::UI::Accessibility::{CUIAutomation8, IUIAutomation, IUIAutomation2};
        use windows::core::Interface;
        // Initialises COM for this thread (multithreaded) as before.
        let fallback = UIAutomation::new()?;
        let newer: windows::core::Result<IUIAutomation> =
            unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) };
        if let Ok(newer) = &newer
            && let Ok(timeouts) = newer.cast::<IUIAutomation2>()
        {
            unsafe {
                let _ = timeouts.SetTransactionTimeout(UIA_TRANSACTION_TIMEOUT_MS);
                let _ = timeouts.SetConnectionTimeout(UIA_CONNECTION_TIMEOUT_MS);
            }
        }
        Ok(newer.map(UIAutomation::from).unwrap_or(fallback))
    }

    fn property_request(automation: &UIAutomation) -> Option<UICacheRequest> {
        let request = automation.create_cache_request().ok()?;
        for property in BATCHED {
            // IsDialog needs Windows 10 1809; older systems just go without it.
            if request.add_property(property).is_err() && property != UIProperty::IsDialog {
                return None;
            }
        }
        Some(request)
    }

    fn tree_request(automation: &UIAutomation) -> Option<UICacheRequest> {
        let request = Self::property_request(automation)?;
        request.set_tree_scope(TreeScope::Subtree).ok()?;
        Some(request)
    }

    /// `tree_request` filtered to the control view minus what reports off
    /// screen (see `Batch::visible_tree`).
    fn visible_tree_request(automation: &UIAutomation) -> Option<UICacheRequest> {
        let request = Self::tree_request(automation)?;
        let control_type = |id: i32| automation.create_property_condition(UIProperty::ControlType, Variant::from(id), None);
        let on_screen = automation.create_property_condition(UIProperty::IsOffscreen, Variant::from(false), None).ok()?;
        // Menu, ToolTip and Window, as `Node::floats` lists them.
        let floats = automation.create_or_condition(
            automation.create_or_condition(control_type(50009).ok()?, control_type(50022).ok()?).ok()?,
            control_type(50032).ok()?,
        ).ok()?;
        let mut kept = automation.create_or_condition(on_screen, floats).ok()?;
        // IsDialog needs Windows 10 1809; without it, dialogs that are not
        // windows go the way of any other element.
        if let Ok(dialog) = automation.create_property_condition(UIProperty::IsDialog, Variant::from(true), None) {
            kept = automation.create_or_condition(kept, dialog).ok()?;
        }
        let filter = automation.create_and_condition(automation.get_control_view_condition().ok()?, kept).ok()?;
        request.set_tree_filter(filter).ok()?;
        Some(request)
    }

    fn hit_requests(automation: &UIAutomation) -> Option<HitRequests> {
        let request = |properties: &[UIProperty]| -> Option<UICacheRequest> {
            let request = automation.create_cache_request().ok()?;
            // The raw view, as the walker that steps through it.
            request.set_tree_filter(automation.create_true_condition().ok()?).ok()?;
            for property in properties {
                request.add_property(*property).ok()?;
            }
            Some(request)
        };
        Some(HitRequests {
            at_point: request(&[
                UIProperty::RuntimeId,
                UIProperty::BoundingRectangle,
                UIProperty::Name,
                UIProperty::LocalizedControlType,
            ])?,
            step: request(&[UIProperty::RuntimeId, UIProperty::BoundingRectangle])?,
        })
    }

    fn batch_request(automation: &UIAutomation) -> Option<Batch> {
        let request = Self::property_request(automation)?;
        // Rows as `Node::is_row` defines them: ListItem, TreeItem, DataItem.
        let row_type = |id: i32| automation.create_property_condition(UIProperty::ControlType, Variant::from(id), None);
        let rows = automation.create_or_condition(
            automation.create_or_condition(row_type(50007).ok()?, row_type(50024).ok()?).ok()?,
            row_type(50029).ok()?,
        ).ok()?;
        let offscreen = || automation.create_property_condition(UIProperty::IsOffscreen, Variant::from(true), None);
        let hidden_rows = automation.create_and_condition(offscreen().ok()?, rows).ok()?;
        let without_hidden_rows = automation.create_not_condition(hidden_rows.clone()).ok()?;
        Some(Batch {
            request,
            tree: Self::tree_request(automation)?,
            visible_tree: Self::visible_tree_request(automation),
            hit: Self::hit_requests(automation),
            all: automation.create_true_condition().ok()?,
            without_hidden_rows,
            hidden_rows,
        })
    }

    /// Resolve an id, rechecking that the element is still what was listed:
    /// acting on whatever now sits at a stale handle is worse than failing.
    fn resolve(&self, id: u32) -> Result<Target> {
        let entry = self.registry.get(&id).ok_or_else(|| {
            DesktopError::new(format!(
                "element e{id} is not in the current snapshot — call get_app_state again, ids are per-snapshot"
            ))
        })?;
        match entry {
            Entry::Ocr { center, window } => Ok(Target::Ocr { x: center.0, y: center.1, window: *window }),
            Entry::Element { element, fingerprint, window } => {
                // A destroyed window's controls can still answer from a
                // proxy's cache, so check the window itself first.
                let alive = unsafe { IsWindow(Some(*window)) }.as_bool();
                let current = if alive { Self::fingerprint(element) } else { None };
                let element = match outline::check_fresh(id, fingerprint, current.as_ref()) {
                    Ok(()) => element.clone(),
                    // The handle went stale; the control may not have. XAML
                    // and web apps rebuild their elements as a page settles,
                    // so the one the agent read can live on under a new
                    // handle. It is taken only when the window holds exactly
                    // one element with the role and name that were listed.
                    // One of several listed alike is not looked for: with
                    // the first of two "Delete" buttons gone, the only one
                    // left is the other one.
                    Err(stale) => match (alive && !self.listed_twice(id)).then(|| self.find_again(*window, fingerprint)).flatten() {
                        Some(found) => found,
                        None => return Err(stale),
                    },
                };
                Ok(Target::Element {
                    element,
                    window: *window,
                    minimized: unsafe { IsIconic(*window) }.as_bool(),
                })
            }
        }
    }

    /// Whether the snapshot listed another element of the same window with
    /// this one's role and name.
    fn listed_twice(&self, id: u32) -> bool {
        let Some(Entry::Element { fingerprint, window, .. }) = self.registry.get(&id) else { return false };
        let listed = self.registry.iter().filter_map(|(id, entry)| match entry {
            Entry::Element { fingerprint, window: at, .. } if at == window => Some((*id, fingerprint)),
            _ => None,
        });
        outline::has_double(id, fingerprint, listed)
    }

    /// The one element in `window` that is what `wanted` was listed as, for
    /// an id whose own handle no longer is. None when it has no name to go
    /// by, when nothing matches, or when several do: a guess between two
    /// "Delete" buttons would be worse than the stale-id error.
    fn find_again(&self, window: HWND, wanted: &Fingerprint) -> Option<UIElement> {
        Self::find_like(&self.automation, window, wanted)
    }

    /// `find_again` with the caller's UI Automation client (the agent
    /// pointer's watcher has its own, on its own thread).
    fn find_like(automation: &UIAutomation, window: HWND, wanted: &Fingerprint) -> Option<UIElement> {
        if wanted.name.trim().is_empty() {
            return None;
        }
        let root = automation.element_from_handle(Handle::from(window.0 as isize)).ok()?;
        let named = automation
            .create_property_condition(UIProperty::Name, Variant::from(wanted.name.as_str()), None)
            .ok()?;
        let found = root.find_all(TreeScope::Descendants, &named).ok()?;
        let mut same = found.into_iter().filter(|element| Self::fingerprint(element).as_ref() == Some(wanted));
        let only = same.next()?;
        same.next().is_none().then_some(only)
    }

    /// The element's role and name as it is now; `None` once it is gone.
    fn fingerprint(element: &UIElement) -> Option<Fingerprint> {
        let role = element.get_control_type().ok()?;
        let name = element.get_name().ok()?;
        Some(Fingerprint { role: format!("{role:?}"), name })
    }

    /// Where a coordinate action aims at a resolved target.
    fn target_point(&self, id: u32, target: &Target) -> Result<(f64, f64)> {
        let (x, y, window) = match target {
            Target::Ocr { x, y, window } => (*x, *y, *window),
            // A minimized window's controls sit far off screen: a click there
            // would land on whatever is actually at those coordinates.
            Target::Element { minimized: true, .. } => return Err(outline::minimized_error(id)),
            Target::Element { element, window, .. } => {
                let (mut x, mut y) = Self::center(element)?;
                // Out of view, or something else in front: let the control
                // scroll itself into view once, then measure again.
                let on_screen = Self::check_on_screen(id, *window, x, y);
                let visible = on_screen.is_ok();
                let mut placed = on_screen.and_then(|()| self.check_hit(id, element, *window, x, y));
                // On screen, yet something else answers at its centre: a page
                // that is still sliding in puts its controls where they will
                // be a moment before they are there (Settings' colour page
                // refused a point at its mode menu 240 ms after the click
                // that opened it). Look again for a little while before
                // calling the control covered.
                let started = std::time::Instant::now();
                while visible && placed.is_err() && started.elapsed() < std::time::Duration::from_millis(600) {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    if let Ok(now) = Self::center(element) {
                        (x, y) = now;
                    }
                    placed = Self::check_on_screen(id, *window, x, y).and_then(|()| self.check_hit(id, element, *window, x, y));
                }
                if let Err(error) = placed {
                    let scrolled = element
                        .get_pattern::<UIScrollItemPattern>()
                        .and_then(|pattern| pattern.scroll_into_view())
                        .is_ok();
                    if !scrolled {
                        return Err(error);
                    }
                    (x, y) = Self::await_scrolled(id, *window, element, (x, y))?;
                    Self::check_on_screen(id, *window, x, y)?;
                    self.check_hit(id, element, *window, x, y)?;
                }
                self.aim_pointer(id, element, *window, x, y);
                (x, y, *window)
            }
        };
        Self::check_uncovered(id, window, x, y)?;
        Ok((x, y))
    }

    /// Tell the agent pointer that (`x`, `y`), where it is about to be put,
    /// is the centre of this element: the pointer then stays with the element
    /// rather than with the place on screen (see `pointer_tie`).
    fn aim_pointer(&self, id: u32, element: &UIElement, window: HWND, x: f64, y: f64) {
        let listed = match self.registry.get(&id) {
            Some(Entry::Element { fingerprint, .. }) => Some(fingerprint.clone()),
            _ => None,
        };
        let name = listed.as_ref().map(|listed| listed.name.clone());
        // Found again by role and name only when they single it out.
        let listed = listed.filter(|_| !self.listed_twice(id));
        AgentCursor::shared().aim(x, y, window.0 as isize, Self::whereabouts(element.clone(), name), listed);
    }

    /// Reads what has become of an element the agent pointer rests on: where
    /// it is, that it is out of view, or that it is gone. A row that a
    /// virtualized list reuses for another item is gone too: it has another
    /// name and sits somewhere else. A control that only changed its name
    /// where it is (Play to Pause) is still the control.
    fn whereabouts(element: UIElement, name: Option<String>) -> pointer_tie::Whereabouts {
        // UI Automation elements are free-threaded proxies in this process's
        // multithreaded apartment, so the watcher thread may ask this one.
        struct Followed(UIElement);
        unsafe impl Send for Followed {}
        let followed = Followed(element);
        let mut name = name;
        let mut last: Option<pointer_tie::Edges> = None;
        Box::new(move || {
            let followed = &followed;
            let Ok(rect) = followed.0.get_bounding_rectangle() else { return ElementNow::Gone };
            let edges = (
                f64::from(rect.get_left()),
                f64::from(rect.get_top()),
                f64::from(rect.get_right()),
                f64::from(rect.get_bottom()),
            );
            if let Some(listed) = name.as_mut() {
                match followed.0.get_name() {
                    Err(_) => return ElementNow::Gone,
                    Ok(now) if now != *listed => {
                        if last.is_some_and(|was| pointer_tie::slid(&was, &edges)) {
                            return ElementNow::Gone;
                        }
                        *listed = now;
                    }
                    Ok(_) => {}
                }
            }
            last = Some(edges);
            if edges.2 - edges.0 < 1.0 || edges.3 - edges.1 < 1.0 || followed.0.is_offscreen().unwrap_or(false) {
                return ElementNow::Away;
            }
            ElementNow::At(edges)
        })
    }

    /// The agent pointer's watcher asks the app from its own thread, with
    /// its own UI Automation client.
    fn with_watcher_automation<T>(ask: impl FnOnce(&UIAutomation) -> Option<T>) -> Option<T> {
        thread_local! {
            static AUTOMATION: Option<UIAutomation> = WindowsDesktop::automation().ok();
        }
        AUTOMATION.with(|automation| ask(automation.as_ref()?))
    }

    /// A reader and where its element is, when that is on screen.
    fn placed(mut read: pointer_tie::Whereabouts) -> Option<(pointer_tie::Whereabouts, pointer_tie::Edges)> {
        match read() {
            ElementNow::At(edges) => Some((read, edges)),
            _ => None,
        }
    }

    /// The accessibility element under a point, for the agent pointer's
    /// watcher: something to see the content scroll by, for a pointer that
    /// was put at coordinates.
    pub(crate) fn element_under(x: f64, y: f64) -> Option<(pointer_tie::Whereabouts, pointer_tie::Edges)> {
        Self::with_watcher_automation(|automation| {
            let hit = automation.element_from_point(UIPoint::new(x.round() as i32, y.round() as i32)).ok()?;
            // Never one of this process's own overlays.
            if hit.get_process_id().ok() == Some(std::process::id()) {
                return None;
            }
            Self::placed(Self::whereabouts(hit, None))
        })
    }

    /// The element the agent pointer was on, found again in its window after
    /// its handle went stale (XAML and web apps rebuild their controls), by
    /// the rule ids are found again by: the one element there with the role
    /// and name that were listed.
    pub(crate) fn element_like(window: isize, listed: &Fingerprint) -> Option<(pointer_tie::Whereabouts, pointer_tie::Edges)> {
        Self::with_watcher_automation(|automation| {
            let found = Self::find_like(automation, HWND(window as *mut _), listed)?;
            Self::placed(Self::whereabouts(found, Some(listed.name.clone())))
        })
    }

    /// After ScrollIntoView: the element's centre once it is on screen and
    /// has held still for one 20 ms step, or wherever it is after 300 ms.
    /// Scrolling is animated in many apps, and a fixed pause was either
    /// longer than needed or too short.
    fn await_scrolled(id: u32, window: HWND, element: &UIElement, before: (f64, f64)) -> Result<(f64, f64)> {
        const STEP: std::time::Duration = std::time::Duration::from_millis(20);
        const MOST: std::time::Duration = std::time::Duration::from_millis(300);
        let started = std::time::Instant::now();
        let mut last = before;
        loop {
            std::thread::sleep(STEP);
            let now = Self::center(element)?;
            let still = (now.0 - last.0).abs() < 0.5 && (now.1 - last.1).abs() < 0.5;
            if (still && Self::check_on_screen(id, window, now.0, now.1).is_ok()) || started.elapsed() >= MOST {
                return Ok(now);
            }
            last = now;
        }
    }

    /// What a press at the point would land on, from UI Automation's own hit
    /// test. An element's bounds say where it would be; inside a scrolled
    /// page or list that point can belong to a sticky header, a dialog or
    /// another checkbox, and clicking it there acts on that instead. Accepts
    /// the element, anything inside it, or a small wrapper around it; refuses
    /// anything else. A hit test that does not answer changes nothing.
    ///
    /// Identity is the runtime id, and the element under the point and each
    /// parent are fetched with it (and their bounds) in one cached call per
    /// step, so a typical check costs a handful of calls instead of up to
    /// about seventy. Going up from the hit stops once a parent no longer
    /// covers the point (the element, whose centre it is, would), and after
    /// 25 steps. Without the cached requests or runtime ids it falls back to
    /// `check_hit_live`.
    ///
    /// One answer is not believed: a childless element that spans the whole
    /// window (`hit_is_empty_layer`). An app can keep such a layer on top of
    /// its content for dialogs it is not showing, and its hit test then
    /// answers with the layer at every point of the window.
    fn check_hit(&self, id: u32, element: &UIElement, window: HWND, x: f64, y: f64) -> Result<()> {
        let Some(requests) = self.batch.as_ref().and_then(|batch| batch.hit.as_ref()) else {
            return self.check_hit_live(id, element, window, x, y);
        };
        let Ok(target) = element.get_runtime_id() else {
            return self.check_hit_live(id, element, window, x, y);
        };
        let point = UIPoint::new(x.round() as i32, y.round() as i32);
        let Ok(hit) = self.automation.element_from_point_build_cache(point, &requests.at_point) else {
            return Ok(());
        };
        let Some(hit_id) = cached_runtime_id(&hit) else {
            return self.check_hit_live(id, element, window, x, y);
        };
        if hit_id == target {
            return Ok(());
        }
        let Ok(walker) = self.automation.get_raw_view_walker() else {
            return Ok(());
        };
        let covers = |node: &UIElement| {
            bounds_of(node.get_cached_bounding_rectangle())
                .filter(Bounds::has_area)
                .is_none_or(|bounds| bounds.contains(x, y))
        };
        // The element itself, or something inside it.
        let mut at = hit.clone();
        for _ in 0..25 {
            let Ok(parent) = walker.get_parent_build_cache(&at, &requests.step) else { break };
            if cached_runtime_id(&parent).as_ref() == Some(&target) {
                return Ok(());
            }
            if !covers(&parent) {
                break;
            }
            at = parent;
        }
        // A small wrapper around the element.
        let area = |bounds: Option<Bounds>| bounds.map_or(f64::MAX, |bounds| bounds.width * bounds.height);
        let mut at = element.clone();
        for _ in 0..8 {
            let Ok(parent) = walker.get_parent_build_cache(&at, &requests.step) else { break };
            if cached_runtime_id(&parent).as_ref() == Some(&hit_id) {
                let own = area(bounds_of(element.get_bounding_rectangle()));
                if area(bounds_of(hit.get_cached_bounding_rectangle())) <= own.max(48.0 * 48.0) * 4.0 {
                    return Ok(());
                }
                break;
            }
            at = parent;
        }
        if Self::hit_is_empty_layer(&walker, &hit, bounds_of(hit.get_cached_bounding_rectangle()), window) {
            return self.check_unclipped(id, element, x, y);
        }
        let kind = hit.get_cached_localized_control_type().unwrap_or_default();
        let name = hit.get_cached_name().unwrap_or_default();
        Err(Self::covered_error(id, x, y, kind, name))
    }

    /// Where the hit test names only the app's empty layer, ask the element's
    /// ancestors instead (`outline::press_verdict`): a point outside one of
    /// them is scrolled out of that container, and what shows there is
    /// something else. A few calls into the app, made only for such an app.
    fn check_unclipped(&self, id: u32, element: &UIElement, x: f64, y: f64) -> Result<()> {
        let Ok(walker) = self.automation.get_raw_view_walker() else {
            return Ok(());
        };
        let mut ancestors: Vec<UIElement> = Vec::new();
        let mut at = element.clone();
        for _ in 0..30 {
            let Ok(parent) = walker.get_parent(&at) else { break };
            ancestors.push(parent.clone());
            at = parent;
        }
        let bounds: Vec<Option<Bounds>> = ancestors.iter().map(|ancestor| bounds_of(ancestor.get_bounding_rectangle())).collect();
        let outline::Press::Clipped(index) = outline::press_verdict(outline::Hit::EmptyLayer, (x, y), &bounds) else {
            return Ok(());
        };
        let container = &ancestors[index];
        let kind = container.get_localized_control_type().unwrap_or_default();
        let name = container.get_name().unwrap_or_default();
        let what = match (kind.trim().is_empty(), name.trim().is_empty()) {
            (false, false) => format!("{kind} \"{}\"", name.trim().chars().take(50).collect::<String>()),
            (false, true) => kind,
            (true, false) => format!("\"{}\"", name.trim().chars().take(50).collect::<String>()),
            (true, true) => "its container".to_string(),
        };
        Err(outline::clipped_error(id, x, y, &what))
    }

    /// Whether what the hit test answered with is an empty layer over the
    /// whole window (see `outline::empty_window_layer`), which says nothing
    /// about what is at the point.
    fn hit_is_empty_layer(walker: &UITreeWalker, hit: &UIElement, bounds: Option<Bounds>, window: HWND) -> bool {
        let Some(bounds) = bounds else { return false };
        let mut client = RECT::default();
        let mut origin = POINT::default();
        let measured = unsafe { GetClientRect(window, &mut client).is_ok() && ClientToScreen(window, &mut origin).as_bool() };
        if !measured {
            return false;
        }
        let client = Bounds::new(
            f64::from(origin.x),
            f64::from(origin.y),
            f64::from(client.right - client.left),
            f64::from(client.bottom - client.top),
        );
        // The size first: looking for a child is a call into the app.
        outline::empty_window_layer(&bounds, true, &client) && walker.get_first_child(hit).is_err()
    }

    fn covered_error(id: u32, x: f64, y: f64, kind: String, name: String) -> DesktopError {
        let what = match (kind.is_empty(), name.trim().is_empty()) {
            (_, false) => format!("{} \"{}\"", if kind.is_empty() { "an element" } else { kind.as_str() }, name.trim().chars().take(50).collect::<String>()),
            (false, true) => kind,
            (true, true) => "another element".to_string(),
        };
        DesktopError::new(format!(
            "not clicked: e{id} is covered at ({x:.0}, {y:.0}) by {what}, or is scrolled out of view, so nothing was \
             pressed. Scroll it into view or close what is in front, then call get_app_state again"
        ))
    }

    /// `check_hit` through live calls, one per property per step.
    fn check_hit_live(&self, id: u32, element: &UIElement, window: HWND, x: f64, y: f64) -> Result<()> {
        let Ok(hit) = self.automation.element_from_point(UIPoint::new(x.round() as i32, y.round() as i32)) else {
            return Ok(());
        };
        let Ok(walker) = self.automation.get_raw_view_walker() else {
            return Ok(());
        };
        let same = |a: &UIElement, b: &UIElement| self.automation.compare_elements(a, b).unwrap_or(false);
        let mut at = Some(hit.clone());
        for _ in 0..60 {
            let Some(node) = at else { break };
            if same(&node, element) {
                return Ok(());
            }
            at = walker.get_parent(&node).ok();
        }
        let area = |el: &UIElement| {
            el.get_bounding_rectangle()
                .map(|rect| f64::from(rect.get_right() - rect.get_left()) * f64::from(rect.get_bottom() - rect.get_top()))
                .unwrap_or(f64::MAX)
        };
        let mut at = walker.get_parent(element).ok();
        for _ in 0..8 {
            let Some(node) = at else { break };
            if same(&node, &hit) {
                if area(&hit) <= area(element).max(48.0 * 48.0) * 4.0 {
                    return Ok(());
                }
                break;
            }
            at = walker.get_parent(&node).ok();
        }
        if Self::hit_is_empty_layer(&walker, &hit, bounds_of(hit.get_bounding_rectangle()), window) {
            return self.check_unclipped(id, element, x, y);
        }
        let kind = hit.get_localized_control_type().unwrap_or_default();
        let name = hit.get_name().unwrap_or_default();
        Err(Self::covered_error(id, x, y, kind, name))
    }

    /// A control can be listed with bounds far outside its window: an input
    /// kept off screen on purpose (Google Docs' "Edit document" sits near
    /// y = -9850), or content scrolled away and listed with offscreen. Pointer
    /// input aimed there reaches whatever the clamped cursor lands on, so
    /// refuse instead of reporting a click that never reached the control (#32).
    fn check_on_screen(id: u32, window: HWND, x: f64, y: f64) -> Result<()> {
        let mut rect = RECT::default();
        let in_window = unsafe { GetWindowRect(window, &mut rect) }.is_ok()
            && point_in_rect(x, y, &rect);
        if in_window && on_display(x, y) {
            return Ok(());
        }
        Err(DesktopError::new(format!(
            "e{id} has no on-screen point to click: its centre ({x:.0}, {y:.0}) lies outside its window{}, so \
             nothing was clicked and keyboard focus did not move. It is scrolled out of view or kept off screen \
             on purpose (such as a hidden text input behind a canvas). Scroll it into view and call get_app_state \
             again, click the visible content it belongs to, or reach it through accessibility: type_text or \
             set_value with element_id focus the control itself",
            if on_display(x, y) { "" } else { " and off every display" }
        )))
    }

    /// A coordinate action reaches whatever window is on top at the point:
    /// the real cursor clicks it, and posted messages go to it. When another
    /// app's window covers the target there, refuse rather than act on it,
    /// and say which window that is (#50).
    fn check_uncovered(id: u32, window: HWND, x: f64, y: f64) -> Result<()> {
        let owner = |hwnd: HWND| {
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            pid
        };
        let Some(at) = Self::window_at(POINT { x: x.round() as i32, y: y.round() as i32 }) else {
            return Ok(());
        };
        let root = unsafe { GetAncestor(at, GA_ROOT) };
        let top = owner(root);
        if top == owner(window) || top == std::process::id() {
            return Ok(());
        }
        // A Windows Security prompt (a firewall or credential prompt) lays an
        // invisible layer over the whole screen that takes every click until
        // it is answered, which activating the app cannot get past.
        let class = Self::class_name(root);
        if class.starts_with("Shell_SystemDim") {
            return Err(outline::system_prompt_error(id));
        }
        let ex_style = unsafe { GetWindowLongW(root, GWL_EXSTYLE) } as u32;
        let foreground = unsafe { GetForegroundWindow() };
        let cover = outline::Cover {
            program: crate::bridge_diag::process_exe(owner(root))
                .and_then(|path| path.file_name().map(|name| name.to_string_lossy().into_owned())),
            class,
            topmost: ex_style & WS_EX_TOPMOST.0 != 0,
            target_in_front: !foreground.0.is_null() && owner(foreground) == owner(window),
        };
        Err(outline::covered_error(id, x, y, &cover))
    }

    fn class_name(hwnd: HWND) -> String {
        let mut buf = [0u16; 128];
        let len = unsafe { GetClassNameW(hwnd, &mut buf) };
        String::from_utf16_lossy(&buf[..len.max(0) as usize])
    }

    /// The window a press at `point` reaches: WindowFromPoint's, looking past
    /// top-level windows that are on top but not there for input. Those are
    /// click-through overlays (another agent's pointer, a recorder's frame)
    /// and windows DWM keeps cloaked (apps on another virtual desktop,
    /// suspended Store apps). Below one, the answer is a top-level window.
    pub(crate) fn window_at(point: POINT) -> Option<HWND> {
        let at = unsafe { WindowFromPoint(point) };
        if at.0.is_null() {
            return None;
        }
        let mut root = unsafe { GetAncestor(at, GA_ROOT) };
        if !Self::passes_input(root) {
            return Some(at);
        }
        for _ in 0..64 {
            root = Self::next_window_at(root, point)?;
            if !Self::passes_input(root) {
                return Some(root);
            }
        }
        None
    }

    /// Whether input at any point of `hwnd` goes through it to the window below.
    fn passes_input(hwnd: HWND) -> bool {
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if ex_style & WS_EX_TRANSPARENT.0 != 0 && ex_style & WS_EX_LAYERED.0 != 0 {
            return true;
        }
        Self::is_cloaked(hwnd)
    }

    /// The next visible top-level window below `hwnd` in z-order whose frame
    /// holds `point`.
    fn next_window_at(hwnd: HWND, point: POINT) -> Option<HWND> {
        let mut at = hwnd;
        for _ in 0..4096 {
            at = unsafe { GetWindow(at, GW_HWNDNEXT) }.ok()?;
            if at.0.is_null() {
                return None;
            }
            if !unsafe { IsWindowVisible(at) }.as_bool() || unsafe { IsIconic(at) }.as_bool() {
                continue;
            }
            let mut rect = RECT::default();
            if unsafe { GetWindowRect(at, &mut rect) }.is_ok()
                && point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom
            {
                return Some(at);
            }
        }
        None
    }

    /// Centre of an element in screen coordinates.
    fn center(element: &UIElement) -> Result<(f64, f64)> {
        let rect = element.get_bounding_rectangle().map_err(|error| {
            DesktopError::new(format!("element has no on-screen bounds: {error}"))
        })?;
        let width = rect.get_right() - rect.get_left();
        let height = rect.get_bottom() - rect.get_top();
        if width <= 0 || height <= 0 {
            return Err(DesktopError::new(
                "element is not visible on screen — scroll it into view first",
            ));
        }
        Ok((
            f64::from(rect.get_left()) + f64::from(width) / 2.0,
            f64::from(rect.get_top()) + f64::from(height) / 2.0,
        ))
    }

    fn point_coordinates(&self, target: Point) -> Result<(f64, f64)> {
        match target {
            Point::Screen(x, y) => {
                check_display_point(x, y)?;
                Ok((x, y))
            }
            Point::Element(id) => self.target_point(id, &self.resolve(id)?),
        }
    }

    /// Press an element through its own patterns rather than a pointer. Invoke
    /// is the control's own click handler. A minimized window cannot take a
    /// pointer click at all, so there Toggle and SelectionItem stand in for
    /// the click on checkboxes, list rows and tabs.
    fn press_through_patterns(&self, id: u32, element: &UIElement, window: HWND, minimized: bool) -> Option<String> {
        if let Ok(invoke) = element.get_pattern::<UIInvokePattern>() {
            // Show the agent pointer heading there. Invoke needs no pointer,
            // so its flight is only a visual and is not waited for, except at
            // `smooth`: that pace is for a person watching, who should see the
            // pointer arrive before the control reacts.
            if !minimized && let Ok((x, y)) = Self::center(element) {
                self.aim_pointer(id, element, window, x, y);
                if crate::speed::current() == crate::speed::Speed::Smooth {
                    AgentCursor::shared().press(x, y);
                } else {
                    AgentCursor::shared().glide(x, y);
                }
            }
            if invoke.invoke().is_ok() {
                return Some(format!("pressed e{id}"));
            }
        }
        if minimized {
            if let Ok(toggle) = element.get_pattern::<UITogglePattern>()
                && toggle.toggle().is_ok()
            {
                return Some(format!("toggled e{id}"));
            }
            if let Ok(item) = element.get_pattern::<UISelectionItemPattern>()
                && item.select().is_ok()
            {
                return Some(format!("selected e{id}"));
            }
        }
        None
    }

    /// The control keystrokes will reach: the focused element, once the
    /// target is in front.
    fn typing_field(&self) -> Option<UIElement> {
        self.automation.get_focused_element().ok()
    }

    /// A password field the agent must not write into (UIA `IsPassword`),
    /// unless the user opted in.
    fn refuses_secure_input(element: &UIElement) -> bool {
        !super::secure_field_input_allowed() && element.is_password().unwrap_or(false)
    }

    /// Whether DWM keeps the window off screen: on another virtual desktop,
    /// or a suspended or not yet shown UWP frame. It is visible to Win32 but
    /// shows nothing and takes no input.
    pub(crate) fn is_cloaked(hwnd: HWND) -> bool {
        let mut cloaked = 0u32;
        unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        }
        .is_ok()
            && cloaked != 0
    }

    /// Top-level visible windows belonging to `pid`, leaving out cloaked and
    /// zero-sized ones, which show nothing to read or click. The window the
    /// user is in comes first when it is one of them, otherwise the largest
    /// one that is not minimized; the rest keep their z-order.
    fn top_level_windows(pid: u32) -> Vec<HWND> {
        let mut found = Self::enum_windows_of(pid);
        found.retain(|window| {
            let mut rect = RECT::default();
            let sized = unsafe { GetWindowRect(*window, &mut rect) }.is_ok()
                && rect.right > rect.left
                && rect.bottom > rect.top;
            sized && !Self::is_cloaked(*window)
        });
        let foreground = unsafe { GetForegroundWindow() };
        let area = |window: HWND| {
            if unsafe { IsIconic(window) }.as_bool() {
                return 0i64;
            }
            let mut rect = RECT::default();
            if unsafe { GetWindowRect(window, &mut rect) }.is_err() {
                return 0;
            }
            i64::from(rect.right - rect.left) * i64::from(rect.bottom - rect.top)
        };
        let first = found.iter().position(|window| window.0 == foreground.0).or_else(|| {
            // The first of equally large windows keeps its place.
            let mut best: Option<(usize, i64)> = None;
            for (index, window) in found.iter().enumerate() {
                let size = area(*window);
                if size > 0 && best.is_none_or(|(_, most)| size > most) {
                    best = Some((index, size));
                }
            }
            best.map(|(index, _)| index)
        });
        if let Some(index) = first {
            let window = found.remove(index);
            found.insert(0, window);
        }
        found
    }

    /// The windows `app`, resolved to `pid`, means: all of the process's, or
    /// for a Store app asked for by name its own among those of the frame host.
    fn app_windows(app: &str, pid: u32) -> Vec<HWND> {
        let mut windows = Self::top_level_windows(pid);
        if let Some(own) = crate::desktop_extra::scoped_windows(app, pid) {
            windows.retain(|window| own.contains(&(window.0 as usize as u64)));
        }
        windows
    }

    /// Whether the process shows web pages the way Chrome, Edge and Electron
    /// apps do.
    pub(crate) fn shows_pages(pid: u32) -> bool {
        Self::enum_windows_of(pid).into_iter().any(|window| Self::class_name(window) == "Chrome_WidgetWin_1")
    }

    /// Top-level visible windows belonging to `pid`, in z-order.
    fn enum_windows_of(pid: u32) -> Vec<HWND> {
        struct Search {
            pid: u32,
            found: Vec<HWND>,
        }

        unsafe extern "system" fn visit(window: HWND, param: LPARAM) -> BOOL {
            // SAFETY: `param` is the `&mut Search` handed to EnumWindows below,
            // which outlives the enumeration.
            let search = unsafe { &mut *(param.0 as *mut Search) };
            let mut owner = 0u32;
            unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
            if owner == search.pid && unsafe { IsWindowVisible(window) }.as_bool() {
                search.found.push(window);
            }
            // Non-zero keeps the enumeration going.
            BOOL(1)
        }

        let mut search = Search {
            pid,
            found: Vec::new(),
        };
        let _ = unsafe {
            EnumWindows(
                Some(visit),
                LPARAM(&mut search as *mut Search as isize),
            )
        };
        search.found
    }

    /// Pack client coordinates into an `lParam` for mouse window messages.
    fn pack_client_lparam(x: i32, y: i32) -> LPARAM {
        let lo = (x as u16) as u32;
        let hi = (y as u16) as u32;
        LPARAM(((hi << 16) | lo) as isize)
    }

    /// Resolve the deepest visible child HWND under a screen point.
    fn hwnd_at_screen(x: i32, y: i32) -> Option<HWND> {
        let point = POINT { x, y };
        let mut hwnd = Self::window_at(point)?;
        // Walk into nested children — a single ChildWindowFromPointEx only
        // returns the immediate child, which misses grandchildren (Bot: nested
        // Win32 controls).
        loop {
            let mut client = point;
            if !unsafe { ScreenToClient(hwnd, &mut client) }.as_bool() {
                break;
            }
            let child = unsafe {
                ChildWindowFromPointEx(hwnd, client, CWP_SKIPINVISIBLE | CWP_SKIPDISABLED)
            };
            if child.0.is_null() || child.0 == hwnd.0 {
                break;
            }
            hwnd = child;
        }
        Some(hwnd)
    }

    /// Only post mouse messages to control classes known to honor them.
    /// Everything else (Chromium, Qt, DirectInput, unknown) falls through to
    /// the real cursor path so we never report a false click success.
    fn accepts_posted_mouse(hwnd: HWND) -> bool {
        let mut buf = [0u16; 256];
        let len = unsafe { GetClassNameW(hwnd, &mut buf) };
        if len == 0 {
            return false;
        }
        let class = String::from_utf16_lossy(&buf[..len as usize]);
        if class.starts_with("Chrome_") || class.starts_with("Chrome_WidgetWin") {
            return false;
        }
        if class == "Static" {
            // Static labels ignore mouse messages unless SS_NOTIFY is set.
            const SS_NOTIFY: i32 = 0x0001_0000;
            let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
            return style & SS_NOTIFY != 0;
        }
        matches!(
            class.as_str(),
            "Button"
                | "Edit"
                | "ComboBox"
                | "ComboLBox"
                | "ListBox"
                | "SysListView32"
                | "SysTreeView32"
                | "SysTabControl32"
                | "ToolbarWindow32"
                | "msctls_trackbar32"
                | "msctls_updown32"
                | "ScrollBar"
                | "#32770"
        ) || class.starts_with("WindowsForms")
    }

    /// Top-level window under a screen point, unless it is one of ours (the
    /// agent pointer overlay).
    pub(crate) fn root_at(x: f64, y: f64) -> Option<HWND> {
        let at = Self::window_at(POINT { x: x.round() as i32, y: y.round() as i32 })?;
        let root = unsafe { GetAncestor(at, GA_ROOT) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(root, Some(&mut pid)) };
        (!root.0.is_null() && pid != std::process::id()).then_some(root)
    }

    /// The top-level window the person's pointer is over, where a wheel
    /// turned "at the pointer" lands.
    fn window_under_cursor() -> Option<isize> {
        let mut at = POINT::default();
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut at) }.ok()?;
        Self::root_at(f64::from(at.x), f64::from(at.y)).map(|root| root.0 as isize)
    }

    /// Send the keystrokes that follow to `window`.
    fn aim_keys(&mut self, window: HWND) {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
        let owner = unsafe { GetAncestor(window, GA_ROOTOWNER) };
        self.input_window = Some(KeyTarget {
            window: window.0 as isize,
            owner: if owner.0.is_null() { window.0 as isize } else { owner.0 as isize },
            pid,
            popup: Self::popup_in_use(window).map(|popup| popup.0 as isize),
        });
    }

    /// `aim_keys` at the window under a point; at none when there is none.
    fn aim_keys_at(&mut self, x: f64, y: f64) {
        self.input_window = None;
        if let Some(root) = Self::root_at(x, y) {
            self.aim_keys(root);
        }
    }

    /// The dialog `window` owns that was last in use, when it can take keys.
    fn popup_in_use(window: HWND) -> Option<HWND> {
        let popup = unsafe { GetLastActivePopup(window) };
        let usable = !popup.0.is_null()
            && popup != window
            && unsafe { IsWindowVisible(popup) }.as_bool()
            && unsafe { IsWindowEnabled(popup) }.as_bool()
            && !Self::is_cloaked(popup);
        usable.then_some(popup)
    }

    /// Where keystrokes without an element_id go now: the window the agent
    /// last acted in, the dialog it has opened since, or, once that window
    /// has closed, the one it belonged to. None when nothing was targeted
    /// yet: the keys go wherever focus is. Never to whatever is in front
    /// because the target went away: that is the window the user is in.
    fn key_window(&mut self) -> Result<Option<HWND>> {
        let Some(target) = self.input_window else { return Ok(None) };
        let open = |raw: isize| {
            let window = HWND(raw as *mut _);
            (unsafe { IsWindow(Some(window)) }.as_bool() && unsafe { IsWindowVisible(window) }.as_bool()).then_some(window)
        };
        if let Some(window) = open(target.window) {
            let enabled = unsafe { IsWindowEnabled(window) }.as_bool();
            let popup = Self::popup_in_use(window)
                .filter(|popup| popup_takes_keys(popup.0 as isize, target.popup, enabled));
            return Ok(Some(popup.unwrap_or(window)));
        }
        let mut heir = open(target.owner);
        if heir.is_none() {
            // The app's other windows, unless they are other apps' in fact.
            heir = Self::top_level_windows(target.pid)
                .into_iter()
                .find(|window| Self::class_name(*window) != "ApplicationFrameWindow");
        }
        self.input_window = None;
        let Some(heir) = heir else {
            return Err(DesktopError::new(
                "the window the keys were going to has closed, so nothing was sent: they would have landed in the \
                 window the user is working in — pass app, or click where they should go",
            ));
        };
        self.aim_keys(heir);
        Ok(Some(Self::popup_in_use(heir).unwrap_or(heir)))
    }

    /// Set a value the way the user's window stays in front. UI Automation
    /// gives an element the focus before it sets its value, and that brings
    /// the element's window forward; the foreground is handed straight back.
    /// A user who keeps the agent in the background does not see even that:
    /// the focus is then left alone.
    fn without_taking_foreground<T>(&mut self, window: HWND, act: impl FnOnce() -> T) -> T {
        let previous = unsafe { GetForegroundWindow() };
        if identity::remote_control() || previous.0.is_null() || previous == window {
            return act();
        }
        let may_flash = crate::policy::current().foreground_rule() == crate::policy::Rule::Allow;
        if !may_flash {
            self.focus_before_patterns(false);
        }
        let done = act();
        if !may_flash {
            self.focus_before_patterns(true);
        }
        let now = unsafe { GetForegroundWindow() };
        let took_it = now != previous && {
            let owner = |hwnd: HWND| {
                let mut pid = 0u32;
                unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
                pid
            };
            now == window || owner(now) == owner(window)
        };
        if took_it {
            let held = super::user_keys::hold();
            self.return_loan(Lent { previous, _held: held }, 0);
        }
        done
    }

    /// Whether UI Automation focuses an element before a pattern call on it
    /// (its default).
    fn focus_before_patterns(&self, focus: bool) {
        use windows::Win32::UI::Accessibility::{IUIAutomation, IUIAutomation2};
        use windows::core::Interface;
        let client: &IUIAutomation = self.automation.as_ref();
        if let Ok(client) = client.cast::<IUIAutomation2>() {
            let _ = unsafe { client.SetAutoSetFocus(focus) };
        }
    }

    /// Whether the focused control is a password field the agent must not
    /// type into. Asked of UI Automation, and of the control itself when it
    /// is a classic edit, which knows even where the tree does not say.
    fn refuses_focused_field(field: Option<&UIElement>) -> bool {
        const ES_PASSWORD: u32 = 0x0020;
        if field.is_some_and(Self::refuses_secure_input) {
            return true;
        }
        !super::secure_field_input_allowed()
            && focused_window().is_some_and(|focus| {
                is_edit_class(&Self::class_name(focus))
                    && unsafe { GetWindowLongW(focus, GWL_STYLE) } as u32 & ES_PASSWORD != 0
            })
    }

    /// Put `window` in front for a keystroke. Returns the loan when the
    /// foreground was taken from another window, and so has to be given back;
    /// the user's keys are held until then. With no known target the keys go
    /// wherever focus already is, as before.
    fn borrow_foreground(&mut self, window: Option<HWND>, previous: HWND) -> Result<Option<Lent>> {
        let Some(window) = window else { return Ok(None) };
        if !unsafe { IsWindow(Some(window)) }.as_bool() {
            self.input_window = None;
            return Ok(None);
        }
        if window == previous {
            return Ok(None);
        }
        crate::policy::check_foreground("type into a window that is not in front, which has to be brought forward for the keystrokes")?;
        // Keys reaching the target from here on would be the user's, so hold
        // them until their window is back.
        let mut held = super::user_keys::hold();
        if !bring_forward(window) {
            // The UI Automation fallback can take seconds; do not keep the
            // user's typing back that long.
            drop(held.take());
            if !self.activate(window) {
                return Err(DesktopError::new(
                    "Windows would not bring the target window forward, and typing now would land \
                     in the window the user is working in — call activate_app, then try again",
                ));
            }
            held = super::user_keys::hold();
        }
        // Let the window finish activating so the first keys reach its focused control.
        settle_activation(window, 20);
        Ok(Some(Lent { previous, _held: held }))
    }

    /// `bring_forward`, then UI Automation's focus as a fallback: UIA can
    /// activate a window when the foreground lock refuses this process.
    fn activate(&self, window: HWND) -> bool {
        if bring_forward(window) {
            return true;
        }
        if let Ok(element) = self.automation.element_from_handle(Handle::from(window.0 as isize)) {
            let _ = element.set_focus();
        }
        unsafe { GetForegroundWindow() == window }
    }

    /// Return the foreground to the window the user had, once the keystrokes
    /// have been routed. Input is routed to whichever window is in front when
    /// it is processed, not when it is sent, so switching back at once could
    /// deliver the tail of the burst to the user's window.
    /// The user's keys held meanwhile are replayed after, into their window.
    fn give_foreground_back(&self, lent: Lent, keys: usize) {
        // type_text passes 0: it has already waited for its keys to land.
        if keys > 0 {
            let settle = (40 + keys as u64 / 4).min(1500);
            std::thread::sleep(std::time::Duration::from_millis(settle));
        }
        if !lent.previous.0.is_null() && unsafe { IsWindow(Some(lent.previous)) }.as_bool() {
            if self.activate(lent.previous) {
                // Keys that reach a window before it has handled its
                // activation can be lost or land before its caret is restored;
                // keep holding the user's until it has.
                settle_activation(lent.previous, 80);
            }
        }
    }

    /// `give_foreground_back`, unless a run_steps list is running: then the
    /// target stays in front until the list ends (`keep_foreground(false)`).
    /// A command palette, a menu or a popup closes when its window loses the
    /// foreground, so handing it back between "open the palette" and "type
    /// the command" sent the command into the document; and a browser does
    /// not load or describe a page in a window that is covered.
    fn return_loan(&mut self, lent: Lent, keys: usize) {
        if !self.keep_loan {
            return self.give_foreground_back(lent, keys);
        }
        match self.kept_loan {
            None => self.kept_loan = Some(lent),
            // A second window brought forward in the same list: the first
            // loan already knows the user's window and holds their keys, and
            // dropping this hold would replay them into the agent's window.
            Some(_) => {
                if let Some(held) = lent._held {
                    std::mem::forget(held);
                }
            }
        }
    }

    /// Deliver a left/right click via posted mouse messages so the system
    /// cursor does not move. Only used for known-good Win32 classes; callers
    /// fall back to the cursor path when this returns false.
    fn background_click(x: f64, y: f64, right: bool) -> bool {
        Self::background_button(x, y, if right { Button::Right } else { Button::Left }, Mods::default())
    }

    /// Run `act` with `mods` down in the key state of `hwnd`'s thread, and put
    /// that state back after. Controls ask GetKeyState whether Ctrl or Shift
    /// is held (a list box's ctrl-click does), not the message's MK_ bits, and
    /// a thread's key state can only be set from a thread attached to its
    /// input. `act` must deliver synchronously (SendMessage), so the control
    /// reads the state while it is set. None if the thread cannot be attached.
    fn with_thread_mods<T>(hwnd: HWND, mods: Mods, act: impl FnOnce() -> T) -> Option<T> {
        if mods.is_empty() {
            return Some(act());
        }
        let theirs = unsafe { GetWindowThreadProcessId(hwnd, None) };
        let ours = unsafe { GetCurrentThreadId() };
        if theirs == 0 || theirs == ours || !unsafe { AttachThreadInput(ours, theirs, true) }.as_bool() {
            return None;
        }
        let mut saved = [0u8; 256];
        let read = unsafe { GetKeyboardState(&mut saved) }.is_ok();
        let mut held = saved;
        for (on, keys) in [
            (mods.shift, [VK_SHIFT, 0xA0]),
            (mods.ctrl, [VK_CONTROL, 0xA2]),
            (mods.alt, [VK_MENU, 0xA4]),
        ] {
            if on {
                for key in keys {
                    held[key as usize] |= 0x80;
                }
            }
        }
        let set = read && unsafe { SetKeyboardState(&held) }.is_ok();
        let result = set.then(act);
        if set {
            let _ = unsafe { SetKeyboardState(&saved) };
        }
        let _ = unsafe { AttachThreadInput(ours, theirs, false) };
        result
    }

    /// A mouse message delivered now, while a held key state is in place.
    fn send_now(hwnd: HWND, message: u32, wparam: usize, lparam: LPARAM) -> bool {
        unsafe { SendMessageTimeoutW(hwnd, message, WPARAM(wparam), lparam, SMTO_ABORTIFHUNG, 1000, None) }.0 != 0
    }

    /// `background_click` for any button, with modifier keys held (see
    /// `with_thread_mods`) and their MK_ bits in the messages.
    fn background_button(x: f64, y: f64, button: Button, mods: Mods) -> bool {
        let mk = mods.mk_bits();
        let sx = x.round() as i32;
        let sy = y.round() as i32;
        let Some(hwnd) = Self::hwnd_at_screen(sx, sy) else {
            return false;
        };
        if !Self::accepts_posted_mouse(hwnd) {
            return false;
        }
        let mut client = POINT { x: sx, y: sy };
        if !unsafe { ScreenToClient(hwnd, &mut client) }.as_bool() {
            return false;
        }
        let client = message_point(hwnd, client);
        let lp = Self::pack_client_lparam(client.x, client.y);
        // MK_LBUTTON = 0x0001, MK_RBUTTON = 0x0002, MK_MBUTTON = 0x0010
        let (down, up, held) = match button {
            Button::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, 0x0002usize),
            Button::Middle => (WM_MBUTTONDOWN, WM_MBUTTONUP, 0x0010usize),
            Button::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, 0x0001usize),
        };
        if !mods.is_empty() {
            return Self::with_thread_mods(hwnd, mods, || {
                let _ = Self::send_now(hwnd, WM_MOUSEMOVE, mk, lp);
                let down_ok = Self::send_now(hwnd, down, held | mk, lp);
                let up_ok = Self::send_now(hwnd, up, mk, lp);
                down_ok && up_ok
            })
            .unwrap_or(false);
        }
        // Prime hover state; some controls ignore down without a prior move.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_MOUSEMOVE, WPARAM(mk), lp) };
        let down_ok = unsafe { PostMessageW(Some(hwnd), down, WPARAM(held | mk), lp) }.is_ok();
        let up_ok = unsafe { PostMessageW(Some(hwnd), up, WPARAM(mk), lp) }.is_ok();
        down_ok && up_ok
    }

    /// Remote control puts the real cursor exactly where the viewer's pointer
    /// is, at once. uiautomation's `move_to` glides there over 500 ms, which
    /// left every streamed pointer move half a second behind the viewer and
    /// queued the rest behind it; it also normalises absolute coordinates
    /// against the primary screen only, so a second monitor was unreachable.
    /// `SetCursorPos` takes virtual-desktop coordinates and posts the
    /// mouse-move itself, so hover states still follow. Every path that moves
    /// the real cursor uses it for the same reason: `move_to`, `click`,
    /// `right_click` and `drag_to` all clamp to the primary display.
    fn jump_cursor(x: f64, y: f64) -> Result<()> {
        // The last resort after background delivery; the user's policy may
        // keep the agent off their pointer (#55).
        crate::policy::check_foreground("act there with the real pointer, since input sent in the background did not reach it")?;
        Mouse::set_cursor_pos(&UIPoint::new(x.round() as i32, y.round() as i32)).map_err(|error| {
            // SetCursorPos is refused while an elevated window is in front or
            // under the point, and its last error is then unrelated noise
            // ("the system cannot find the file specified"): name the cause.
            match Self::uipi_block_near(x, y) {
                Some(reason) => DesktopError::new(format!("could not move the pointer there: {reason}")),
                None => DesktopError::new(format!("could not move cursor: {error}")),
            }
        })
    }

    /// Why Windows refuses input at a screen point: the window under it or
    /// the foreground window belongs to a higher-integrity (elevated) app.
    fn uipi_block_near(x: f64, y: f64) -> Option<String> {
        let owner = |window: HWND| {
            let mut pid = 0u32;
            if !window.0.is_null() {
                unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
            }
            (pid != 0).then_some(pid)
        };
        let under = Self::hwnd_at_screen(x.round() as i32, y.round() as i32).and_then(owner);
        let front = owner(unsafe { GetForegroundWindow() });
        under.into_iter().chain(front).find_map(super::session::uipi_block)
    }

    /// Where the person's pointer is, before a click that has to use it: an
    /// app that ignores background input (a Store app such as Settings) only
    /// takes a real click, which used to leave their pointer on the control.
    /// None under remote control, where the pointer is the viewer's to move.
    fn borrow_pointer() -> Option<UIPoint> {
        if identity::remote_control() {
            return None;
        }
        Mouse::get_cursor_pos().ok()
    }

    /// Put the person's pointer back where `borrow_pointer` found it, once
    /// the click has been taken off the input queue with its own position.
    /// Returns what the result adds to "via cursor".
    fn return_pointer(borrowed: Option<UIPoint>) -> &'static str {
        let Some(at) = borrowed else { return "" };
        std::thread::sleep(std::time::Duration::from_millis(40));
        match Mouse::set_cursor_pos(&at) {
            Ok(()) => ", and the pointer was put back where it was",
            Err(_) => "",
        }
    }

    /// Press or release a mouse button where the cursor already is.
    fn mouse_button(flags: MOUSE_EVENT_FLAGS) -> Result<()> {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 },
            },
        };
        if unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) } == 0 {
            return Err(DesktopError::new(
                "the system rejected the synthetic mouse button — a higher-integrity window may have focus",
            ));
        }
        Ok(())
    }

    /// Hold modifier keys with real input around `act`, releasing them whatever
    /// happens so none is left down.
    fn with_held_mods<T>(mods: Mods, act: impl FnOnce() -> Result<T>) -> Result<T> {
        let mut keys = Vec::new();
        if mods.shift {
            keys.push(VK_SHIFT);
        }
        if mods.ctrl {
            keys.push(VK_CONTROL);
        }
        if mods.alt {
            keys.push(VK_MENU);
        }
        if keys.is_empty() {
            return act();
        }
        let down: Vec<INPUT> = keys.iter().map(|vk| vk_input(*vk, false, false)).collect();
        send_inputs(&down)?;
        let result = act();
        let up: Vec<INPUT> = keys.iter().rev().map(|vk| vk_input(*vk, false, true)).collect();
        let released = send_inputs(&up);
        let value = result?;
        released?;
        Ok(value)
    }

    fn control_condition(&self, control: ControlType) -> Result<UICondition> {
        self.automation
            .create_property_condition(UIProperty::ControlType, Variant::from(control as i32), None)
            .map_err(|error| DesktopError::new(format!("UI Automation refused a query: {error}")))
    }

    fn menu_items_under(&self, container: &UIElement) -> Vec<UIElement> {
        let Ok(items) = self.control_condition(ControlType::MenuItem) else { return Vec::new() };
        container.find_all(TreeScope::Children, &items).unwrap_or_default()
    }

    /// The menu a menu item opened: the item itself when its entries are its
    /// children (WinForms, WPF), a menu under it, or a menu window the app
    /// opened at the top level (classic Win32 menus), not one already walked.
    fn submenu_of(&self, item: &UIElement, pid: u32, title: &str, seen: &[Vec<i32>]) -> Option<UIElement> {
        let menus = self.control_condition(ControlType::Menu).ok()?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
        loop {
            if !self.menu_items_under(item).is_empty() {
                return Some(item.clone());
            }
            if let Ok(menu) = item.find_first(TreeScope::Children, &menus)
                && !self.menu_items_under(&menu).is_empty()
            {
                return Some(menu);
            }
            if let Ok(root) = self.automation.get_root_element() {
                let popups: Vec<UIElement> = root
                    .find_all(TreeScope::Children, &menus)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|popup| popup.get_process_id().ok() == Some(pid))
                    .filter(|popup| popup.get_runtime_id().map_or(true, |id| !seen.contains(&id)))
                    .filter(|popup| !self.menu_items_under(popup).is_empty())
                    .collect();
                if let Some(named) = popups.iter().find(|popup| popup.get_name().is_ok_and(|name| menu_matches(&name, title))) {
                    return Some(named.clone());
                }
                if let Some(first) = popups.into_iter().next() {
                    return Some(first);
                }
            }
            if std::time::Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
    }

    /// A classic slider, scroll bar or spin control's own window, for stepping
    /// it with arrow keys sent to that window when it exposes no RangeValue
    /// pattern (a WinForms TrackBar does not). Up/down for spinners.
    fn stepper_window(element: &UIElement) -> Option<(HWND, bool)> {
        let control = element.get_control_type().ok()?;
        let vertical = match control {
            ControlType::Slider | ControlType::ScrollBar => false,
            ControlType::Spinner => true,
            _ => return None,
        };
        let window: HWND = element.get_native_window_handle().ok()?.into();
        (!window.0.is_null()).then_some((window, vertical))
    }

    /// The portable actions an element's patterns support.
    /// The expand/collapse pattern for an element: its own, or, for a header
    /// button inside an expander, the expander's (up to two levels up).
    fn expand_collapse_owner(&self, element: &UIElement) -> Option<UIExpandCollapsePattern> {
        if let Ok(pattern) = element.get_pattern::<UIExpandCollapsePattern>() {
            return Some(pattern);
        }
        element.get_pattern::<UITogglePattern>().ok()?;
        let walker = self.automation.get_control_view_walker().ok()?;
        let mut at = walker.get_parent(element).ok();
        for _ in 0..2 {
            let node = at?;
            if let Ok(pattern) = node.get_pattern::<UIExpandCollapsePattern>() {
                return Some(pattern);
            }
            at = walker.get_parent(&node).ok();
        }
        None
    }

    fn supported_actions(element: &UIElement) -> Vec<ElementAction> {
        let mut supported = Vec::new();
        if element.get_pattern::<UIInvokePattern>().is_ok() {
            supported.push(ElementAction::Press);
        }
        if element.get_pattern::<UITogglePattern>().is_ok() {
            supported.push(ElementAction::Toggle);
        }
        if element.get_pattern::<UIExpandCollapsePattern>().is_ok() {
            supported.extend([ElementAction::Expand, ElementAction::Collapse]);
        }
        if element.get_pattern::<UISelectionItemPattern>().is_ok() {
            supported.push(ElementAction::Select);
        }
        if element.get_pattern::<UIRangeValuePattern>().is_ok() || Self::stepper_window(element).is_some() {
            supported.extend([ElementAction::Increment, ElementAction::Decrement]);
        }
        if element.get_pattern::<UIScrollItemPattern>().is_ok() {
            supported.push(ElementAction::ScrollIntoView);
        }
        supported.push(ElementAction::Raise);
        supported
    }

    /// Drag with the real cursor: press at `from`, move there in steps, release
    /// at `to`. The button is always released, even if a move fails, so it is
    /// never left held down.
    fn cursor_drag(from: (f64, f64), to: (f64, f64)) -> Result<()> {
        Self::jump_cursor(from.0, from.1)?;
        Self::mouse_button(MOUSEEVENTF_LEFTDOWN)?;
        let steps = 12;
        let mut moved = Ok(());
        for step in 1..=steps {
            std::thread::sleep(std::time::Duration::from_millis(10));
            let t = f64::from(step) / f64::from(steps);
            moved = Self::jump_cursor(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            if moved.is_err() {
                break;
            }
        }
        let released = Self::mouse_button(MOUSEEVENTF_LEFTUP);
        moved.and(released)
    }

    /// Hover counterpart of `background_click`: prime the window under the point
    /// with a mouse-move so it paints hover state, without touching the cursor.
    fn background_hover(x: f64, y: f64) -> bool {
        let sx = x.round() as i32;
        let sy = y.round() as i32;
        let Some(hwnd) = Self::hwnd_at_screen(sx, sy) else {
            return false;
        };
        if !Self::accepts_posted_mouse(hwnd) {
            return false;
        }
        let mut client = POINT { x: sx, y: sy };
        if !unsafe { ScreenToClient(hwnd, &mut client) }.as_bool() {
            return false;
        }
        let client = message_point(hwnd, client);
        let lp = Self::pack_client_lparam(client.x, client.y);
        unsafe { PostMessageW(Some(hwnd), WM_MOUSEMOVE, WPARAM(0), lp) }.is_ok()
    }

    /// Drag inside one classic Win32 control with posted messages, so the
    /// user's cursor stays put. Both ends must land in the same window.
    fn background_drag(from: (f64, f64), to: (f64, f64)) -> bool {
        Self::background_drag_with(from, to, Mods::default())
    }

    /// `background_drag` with modifier keys held (see `with_thread_mods`).
    fn background_drag_with(from: (f64, f64), to: (f64, f64), mods: Mods) -> bool {
        let mk = mods.mk_bits();
        let start = (from.0.round() as i32, from.1.round() as i32);
        let end = (to.0.round() as i32, to.1.round() as i32);
        let Some(hwnd) = Self::hwnd_at_screen(start.0, start.1) else {
            return false;
        };
        if !Self::accepts_posted_mouse(hwnd)
            || Self::hwnd_at_screen(end.0, end.1).map(|other| other.0) != Some(hwnd.0)
        {
            return false;
        }
        let client = |x: i32, y: i32| {
            let mut point = POINT { x, y };
            unsafe { ScreenToClient(hwnd, &mut point) }.as_bool().then(|| {
                let point = message_point(hwnd, point);
                Self::pack_client_lparam(point.x, point.y)
            })
        };
        let (Some(down_at), Some(up_at)) = (client(start.0, start.1), client(end.0, end.1)) else {
            return false;
        };
        const MK_LBUTTON: usize = 0x0001;
        if !mods.is_empty() {
            return Self::with_thread_mods(hwnd, mods, || {
                let mut delivered = Self::send_now(hwnd, WM_MOUSEMOVE, mk, down_at)
                    && Self::send_now(hwnd, WM_LBUTTONDOWN, MK_LBUTTON | mk, down_at);
                let steps = 12;
                for step in 1..=steps {
                    let t = f64::from(step) / f64::from(steps);
                    let x = start.0 + ((end.0 - start.0) as f64 * t).round() as i32;
                    let y = start.1 + ((end.1 - start.1) as f64 * t).round() as i32;
                    if let Some(at) = client(x, y) {
                        delivered &= Self::send_now(hwnd, WM_MOUSEMOVE, MK_LBUTTON | mk, at);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                delivered && Self::send_now(hwnd, WM_LBUTTONUP, mk, up_at)
            })
            .unwrap_or(false);
        }
        let post = |message, wparam: usize, lparam| unsafe {
            PostMessageW(Some(hwnd), message, WPARAM(wparam), lparam)
        }
        .is_ok();
        let mut delivered = post(WM_MOUSEMOVE, mk, down_at) && post(WM_LBUTTONDOWN, MK_LBUTTON | mk, down_at);
        let steps = 12;
        for step in 1..=steps {
            let t = f64::from(step) / f64::from(steps);
            let x = start.0 + ((end.0 - start.0) as f64 * t).round() as i32;
            let y = start.1 + ((end.1 - start.1) as f64 * t).round() as i32;
            if let Some(at) = client(x, y) {
                delivered &= post(WM_MOUSEMOVE, MK_LBUTTON | mk, at);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        delivered && post(WM_LBUTTONUP, mk, up_at)
    }

    /// Scroll through UI Automation: the nearest ScrollPattern at or above the
    /// element that can move along the requested axis. No input is synthesised.
    fn uia_scroll(&self, element: &UIElement, horizontal: i32, vertical: i32) -> bool {
        let Ok(walker) = self.automation.create_tree_walker() else {
            return false;
        };
        // Wheel deltas are positive for up/right; ScrollPattern increments move
        // down/right, so the vertical sign flips.
        let amount = |delta: i32, invert: bool| match (delta.signum(), invert) {
            (0, _) => ScrollAmount::NoAmount,
            (1, false) | (-1, true) => ScrollAmount::SmallIncrement,
            _ => ScrollAmount::SmallDecrement,
        };
        let (h, v) = (amount(horizontal, false), amount(vertical, true));
        let steps = horizontal.unsigned_abs().max(vertical.unsigned_abs());
        let mut node = Some(element.clone());
        for _ in 0..24 {
            let Some(current) = node else { break };
            if let Ok(pattern) = current.get_pattern::<UIScrollPattern>()
                && pattern.scroll(h, v).is_ok()
            {
                for _ in 1..steps {
                    if pattern.scroll(h, v).is_err() {
                        break;
                    }
                }
                return true;
            }
            node = walker.get_parent(&current).ok();
        }
        false
    }

    /// Post wheel messages to the classic Win32 control under a point, one per
    /// notch, without moving the cursor. Wheel messages carry screen coordinates.
    fn post_wheel(x: f64, y: f64, horizontal: i32, vertical: i32) -> bool {
        Self::post_wheel_with(x, y, horizontal, vertical, Mods::default())
    }

    /// `post_wheel` with modifier keys held (see `with_thread_mods`).
    fn post_wheel_with(x: f64, y: f64, horizontal: i32, vertical: i32, mods: Mods) -> bool {
        let mk = mods.mk_bits();
        let (sx, sy) = (x.round() as i32, y.round() as i32);
        let Some(hwnd) = Self::hwnd_at_screen(sx, sy) else {
            return false;
        };
        if !Self::accepts_posted_mouse(hwnd) {
            // A winit window (GPUI-style and other Rust apps) scrolls what is
            // under the pointer position it last heard of, not the point the
            // wheel message carries: tell it the pointer is on the target
            // first. Both are posted, so the person's pointer stays put.
            if !mods.is_empty() || !Self::is_winit_window(hwnd) {
                return false;
            }
            let mut client = POINT { x: sx, y: sy };
            if !unsafe { ScreenToClient(hwnd, &mut client) }.as_bool() {
                return false;
            }
            let client = message_point(hwnd, client);
            let moved = unsafe {
                PostMessageW(Some(hwnd), WM_MOUSEMOVE, WPARAM(0), Self::pack_client_lparam(client.x, client.y))
            };
            if moved.is_err() {
                return false;
            }
        }
        let lparam = Self::pack_client_lparam(sx, sy);
        let (message, delta) = if horizontal != 0 {
            (WM_MOUSEHWHEEL, horizontal)
        } else {
            (WM_MOUSEWHEEL, vertical)
        };
        let notch = (delta.signum() * WHEEL_DELTA) as i16 as u16 as usize;
        if !mods.is_empty() {
            return Self::with_thread_mods(hwnd, mods, || {
                (0..delta.unsigned_abs()).all(|_| Self::send_now(hwnd, message, (notch << 16) | mk, lparam))
            })
            .unwrap_or(false);
        }
        (0..delta.unsigned_abs()).all(|_| {
            unsafe { PostMessageW(Some(hwnd), message, WPARAM((notch << 16) | mk), lparam) }.is_ok()
        })
    }

    /// Whether `hwnd` is a winit window: its class is winit's, and its
    /// thread owns winit's event target window.
    fn is_winit_window(hwnd: HWND) -> bool {
        unsafe extern "system" fn find_event_target(hwnd: HWND, found: LPARAM) -> BOOL {
            if WindowsDesktop::class_name(hwnd) == "Winit Thread Event Target" {
                unsafe { *(found.0 as *mut bool) = true };
                return BOOL(0);
            }
            BOOL(1)
        }
        if Self::class_name(hwnd) != "Window Class" {
            return false;
        }
        let thread = unsafe { GetWindowThreadProcessId(hwnd, None) };
        let mut found = false;
        unsafe {
            let _ = EnumThreadWindows(thread, Some(find_event_target), LPARAM(&mut found as *mut bool as isize));
        }
        found
    }

    /// Last resort for a scroll: the wheel goes to whatever is under the real
    /// pointer, so the pointer has to move there, and goes back. Returns what
    /// became of the pointer.
    fn wheel_with_pointer(x: f64, y: f64, horizontal: i32, vertical: i32) -> Result<String> {
        let borrowed = Self::borrow_pointer();
        Self::jump_cursor(x, y)?;
        let wheeled = (|| {
            if horizontal != 0 {
                Self::scroll_wheel(true, horizontal)?;
            }
            if vertical != 0 {
                Self::scroll_wheel(false, vertical)?;
            }
            Ok(())
        })();
        let back = Self::return_pointer(borrowed);
        wheeled?;
        AgentCursor::shared().scrolled(None, true);
        Ok(back.to_string())
    }

    fn scroll_wheel(horizontal: bool, notches: i32) -> Result<()> {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: (notches * WHEEL_DELTA) as u32,
                    dwFlags: if horizontal {
                        MOUSEEVENTF_HWHEEL
                    } else {
                        MOUSEEVENTF_WHEEL
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        if sent == 0 {
            return Err(DesktopError::new(
                "the system rejected synthetic scrolling — another app may be holding an input grab",
            ));
        }
        Ok(())
    }

    /// The children of `node`, with their properties: from the cache when
    /// its window's tree was fetched whole, otherwise one request. In that
    /// case, with `skip_hidden_rows`, rows UIA reports scrolled away are left
    /// out on the provider's side and only counted; the second number is that
    /// count.
    fn children(&self, node: &Node, skip_hidden_rows: bool) -> (Vec<Node>, usize) {
        let element = &node.element;
        if node.in_tree {
            // Fetched with the window. Hidden rows are among them, and the
            // walk skips and counts them one by one.
            let found = element.get_cached_children().map(|found| found.into_iter().map(Node::in_tree).collect());
            return (found.unwrap_or_default(), 0);
        }
        if let Some(batch) = &self.batch {
            if skip_hidden_rows
                && let Ok(found) = element.find_all_build_cache(TreeScope::Children, &batch.without_hidden_rows, &batch.request)
            {
                // Counting needs no properties, which is what makes it cheap:
                // 3,000 ListBox rows count in about a fifth of the time it
                // takes to fetch them.
                let hidden = element.find_all(TreeScope::Children, &batch.hidden_rows).map_or(0, |rows| rows.len());
                return (found.into_iter().map(Node::cached).collect(), hidden);
            }
            // A provider that cannot answer FindAll has no children to offer
            // a walker either.
            let found = element
                .find_all_build_cache(TreeScope::Children, &batch.all, &batch.request)
                .map(|found| found.into_iter().map(Node::cached).collect())
                .unwrap_or_default();
            return (found, 0);
        }
        let Ok(walker) = self.automation.create_tree_walker() else {
            return (Vec::new(), 0);
        };
        let mut nodes = Vec::new();
        let mut child = walker.get_first_child(element).ok();
        while let Some(current) = child {
            child = walker.get_next_sibling(&current).ok();
            nodes.push(Node::live(current));
        }
        (nodes, 0)
    }

    /// The whole-tree request a walk uses: without the off-screen part when
    /// it will `prune` that anyway. The flag says the off-screen part was
    /// left out.
    fn tree_for(&self, prune: bool) -> Option<(&UICacheRequest, bool)> {
        let batch = self.batch.as_ref()?;
        match &batch.visible_tree {
            Some(visible) if prune => Some((visible, true)),
            _ => Some((&batch.tree, false)),
        }
    }

    /// A top-level window as the root of a walk, with its whole tree when
    /// the provider can hand it over in one go; without its off-screen part
    /// when the walk will `prune` it. The flag says that part was left out.
    fn window_node(&self, window: HWND, prune: bool) -> Option<(Node, bool)> {
        let handle = Handle::from(window.0 as isize);
        if let Some((tree, filtered)) = self.tree_for(prune)
            && filtered
            && let Ok(element) = self.automation.element_from_handle_build_cache(handle, tree)
        {
            // A window that reports itself off screen as a whole (some
            // providers do while it is partly outside the display) would
            // come back empty; read it whole instead.
            if element.get_cached_children().is_ok_and(|children| !children.is_empty()) {
                return Some((Node::in_tree(element), true));
            }
        }
        self.whole_window_node(window).map(|node| (node, false))
    }

    /// `window_node` with nothing left out.
    fn whole_window_node(&self, window: HWND) -> Option<Node> {
        let handle = Handle::from(window.0 as isize);
        if let Some(batch) = &self.batch {
            if let Ok(element) = self.automation.element_from_handle_build_cache(handle, &batch.tree) {
                return Some(Node::in_tree(element));
            }
            if let Ok(element) = self.automation.element_from_handle_build_cache(handle, &batch.request) {
                return Some(Node::cached(element));
            }
        }
        self.automation.element_from_handle(Handle::from(window.0 as isize)).ok().map(Node::live)
    }

    /// Render one element as an outline row, registering it when it is
    /// interactive enough to be worth an id.
    fn describe(&mut self, walk: &mut Walk, node: &Node, depth: usize, window: HWND, chrome: bool) -> Option<String> {
        let control_type = node.control_type.as_str();
        // Rows with nothing to say are noise in an already large tree.
        if node.name.is_empty() && node.value.is_none() && control_type == "Pane" {
            return None;
        }

        let enabled = node.enabled.unwrap_or(false);
        // A control by its role, whether or not it can be used right now.
        let control = matches!(
                control_type,
                "Button"
                    | "CheckBox"
                    | "ComboBox"
                    | "Edit"
                    | "Document"
                    | "Hyperlink"
                    | "ListItem"
                    | "MenuItem"
                    | "RadioButton"
                    | "Slider"
                    | "SplitButton"
                    | "Tab"
                    | "TabItem"
                    | "Text"
                    | "Tree"
                    | "TreeItem"
            );
        let interactive = enabled && control;
        if !chrome && is_app_control(control_type, &node.name, enabled) {
            walk.app_control = true;
        }
        // A drop-down that is not editable has no Value: what it is set to is
        // its selected item. Without it Settings' "Scegli la modalità" read
        // as a bare ComboBox, and nothing said the theme was already dark.
        let selected = (control_type == "ComboBox" && node.value.is_none()).then(|| selected_name(&node.element)).flatten();
        let value = node.value.as_ref().or(selected.as_ref());
        // What annotate keeps its captions, lines and outlines off: every
        // control the read lists, disabled ones included (they get no id,
        // and are as much in the way), and pictures.
        if let Some(bounds) = node.bounds
            && !chrome
            && (control || control_type == "Image")
            && bounds.has_area()
        {
            walk.controls.push(bounds);
        }
        if let Some(bounds) = node.bounds {
            walk.listed.push(Listed {
                bounds,
                name: node.name.clone(),
                value: value.cloned().unwrap_or_default(),
                chrome: control_type == "TitleBar",
            });
        }

        let mut row = "  ".repeat(depth);
        if interactive {
            walk.next_id += 1;
            row.push_str(&format!("[e{}] ", walk.next_id));
            self.registry.insert(
                walk.next_id,
                Entry::Element {
                    element: node.element.clone(),
                    fingerprint: Fingerprint { role: node.control_type.clone(), name: node.name.clone() },
                    window,
                },
            );
        }
        row.push_str(control_type);
        if !node.name.is_empty() {
            row.push_str(&format!(" \"{}\"", truncate(&node.name, 120)));
        }
        if let Some(value) = value {
            row.push_str(&format!(" = \"{}\"", outline::truncate_value(value, 120)));
        }
        if !node.enabled.unwrap_or(true) {
            row.push_str(" (disabled)");
        }
        Some(row)
    }

    /// Walk one top-level window, or a dialog inside one.
    fn walk_root(&mut self, walk: &mut Walk, root: &Node, window: &WindowInfo) {
        // A minimized window reports every control as off screen, so nothing
        // is left out of one.
        let clip = if window.minimized { None } else { root.bounds.filter(Bounds::has_area) };
        self.walk(walk, root, 0, clip, window, false);
    }

    /// `clip` is the visible part of the window and the scroll containers
    /// around `node`. Children outside it are skipped with their subtrees,
    /// unless `offscreen` asked for everything.
    fn walk(&mut self, walk: &mut Walk, node: &Node, depth: usize, clip: Option<Bounds>, window: &WindowInfo, chrome: bool) {
        let limits = walk.options;
        if depth > limits.max_depth || walk.rows.len() >= limits.max_elements {
            return;
        }
        if let Some(row) = self.describe(walk, node, depth, window.hwnd, chrome) {
            walk.rows.push(row);
        }
        // At max_depth we still describe this node, but skip child enumeration —
        // walking siblings would only waste UIA work with no lines added.
        if depth == limits.max_depth {
            walk.cut_short = true;
            return;
        }

        let chrome = chrome || node.control_type == "TitleBar";
        let clip = if node.floats() {
            node.bounds.filter(Bounds::has_area)
        } else if node.scrolls {
            outline::narrow_clip(clip, node.bounds)
        } else {
            clip
        };
        let prune = !limits.offscreen && !window.minimized;
        // Long lists live in scroll containers. Without the whole tree in
        // hand, leave their hidden rows to the provider rather than fetching
        // every one.
        let (children, hidden_rows) = self.children(node, prune && node.scrolls);
        walk.skipped += hidden_rows;
        for child in children {
            if walk.rows.len() >= limits.max_elements {
                walk.rows.push(format!(
                    "{}… truncated at {} elements — raise max_elements or target a child",
                    "  ".repeat(depth + 1),
                    limits.max_elements
                ));
                return;
            }
            if prune && outline::is_off_screen(child.bounds, clip, child.offscreen, child.floats(), child.is_row()) {
                walk.skipped += 1;
                continue;
            }
            if walk.find_dialogs && child.dialog {
                walk.dialogs.push((window.clone(), child.element.clone()));
            }
            self.walk(walk, &child, depth + 1, clip, window, chrome);
        }
    }

    /// Top-level dialogs that disable the window that owns them, the way a
    /// modal dialog does: its owner is one of the app's windows and no longer
    /// takes input.
    fn blocking_dialogs(windows: &[HWND]) -> Vec<HWND> {
        windows
            .iter()
            .copied()
            .filter(|window| {
                let Ok(owner) = (unsafe { GetWindow(*window, GW_OWNER) }) else {
                    return false;
                };
                !owner.0.is_null()
                    && windows.iter().any(|other| other.0 == owner.0)
                    && !unsafe { IsWindowEnabled(owner) }.as_bool()
            })
            .collect()
    }

    /// A dialog found during the walk, read again with its whole tree, when
    /// it still blocks its window: it still exists, is still a modal dialog,
    /// and is on screen inside the window. UIA trees (Chrome's above all,
    /// right after a tab switch) can hand back a dialog that is already gone
    /// or hidden; that one must not scope the read to nothing (#44). One
    /// cached request both checks it and fetches what the second pass walks.
    fn refresh_dialog(&self, window: HWND, dialog: &UIElement, prune: bool) -> Option<Node> {
        let cached = || {
            let batch = self.batch.as_ref()?;
            let (tree, filtered) = self.tree_for(prune)?;
            if let Ok(element) = dialog.build_updated_cache(tree) {
                return Some(Node::in_tree(element));
            }
            if filtered && let Ok(element) = dialog.build_updated_cache(&batch.tree) {
                return Some(Node::in_tree(element));
            }
            dialog.build_updated_cache(&batch.request).ok().map(Node::cached)
        };
        let fresh = cached().unwrap_or_else(|| Node::live(dialog.clone()));
        Self::dialog_still_blocks(window, &fresh).then_some(fresh)
    }

    /// Whether a freshly read dialog blocks its window (see `refresh_dialog`).
    fn dialog_still_blocks(window: HWND, dialog: &Node) -> bool {
        if !dialog.dialog || dialog.offscreen {
            return false;
        }
        let Some(bounds) = dialog.bounds.filter(Bounds::has_area) else {
            return false;
        };
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(window, &mut rect) }.is_err() {
            return true;
        }
        let frame = Bounds::from_edges(
            f64::from(rect.left),
            f64::from(rect.top),
            f64::from(rect.right),
            f64::from(rect.bottom),
        );
        bounds.overlaps(&frame)
    }

    /// The condition `search_windows` hands the provider: a control-view
    /// element whose name or value contains `query`, ignoring case.
    fn search_condition(&self, query: &str) -> Option<UICondition> {
        let automation = &self.automation;
        let flags = Some(uiautomation::types::PropertyConditionFlags::All);
        let name = automation.create_property_condition(UIProperty::Name, Variant::from(query), flags).ok()?;
        let value = automation.create_property_condition(UIProperty::ValueValue, Variant::from(query), flags).ok()?;
        let either = automation.create_or_condition(name, value).ok()?;
        automation.create_and_condition(automation.get_control_view_condition().ok()?, either).ok()
    }

    /// Modal dialogs inside a window, found by the provider, that still block
    /// it (`dialog_still_blocks`), as the walk's first pass would find them.
    fn search_dialogs(&self, root: &UIElement, window: HWND, batch: &Batch) -> Option<Vec<Node>> {
        let automation = &self.automation;
        let modal_window = automation.create_and_condition(
            automation.create_property_condition(UIProperty::ControlType, Variant::from(50032), None).ok()?,
            automation.create_property_condition(UIProperty::WindowIsModal, Variant::from(true), None).ok()?,
        ).ok()?;
        let candidates = match automation.create_property_condition(UIProperty::IsDialog, Variant::from(true), None) {
            Ok(dialog) => automation.create_or_condition(modal_window, dialog).ok()?,
            Err(_) => modal_window,
        };
        let found = root.find_all_build_cache(TreeScope::Descendants, &candidates, &batch.request).ok()?;
        Some(
            found
                .into_iter()
                .map(Node::cached)
                .filter(|node| Self::dialog_still_blocks(window, node))
                .collect(),
        )
    }

    /// `get_app_state` for a query the provider can search (see
    /// `Desktop::search_app_state`): the same windows and dialog scoping,
    /// but only the matching elements are fetched, registered and printed,
    /// and those off screen are counted rather than listed. `None` when the
    /// provider cannot run the search, so the caller reads the app whole.
    fn search_windows(&mut self, app: &str, pid: u32, all: &[HWND], options: &StateOptions, query: &str) -> Option<SearchResult> {
        let batch = self.batch.as_ref()?;
        let condition = self.search_condition(query)?;
        let request = batch.request.clone();
        let blocking = Self::blocking_dialogs(all);
        let mut scoped = !blocking.is_empty();
        let windows: Vec<WindowInfo> = if scoped { blocking } else { all.to_vec() }
            .into_iter()
            .enumerate()
            .map(|(index, hwnd)| WindowInfo { hwnd, index, title: String::new(), minimized: unsafe { IsIconic(hwnd) }.as_bool() })
            .collect();

        // What to search in each window: the window itself, or the dialogs
        // that block it.
        let mut scopes: Vec<(WindowInfo, Node, Option<String>)> = Vec::new();
        let mut blockers: Vec<String> = Vec::new();
        for window in &windows {
            let Ok(root) = self.automation.element_from_handle_build_cache(Handle::from(window.hwnd.0 as isize), &request) else {
                continue;
            };
            let root = Node::cached(root);
            let window = WindowInfo { title: root.name.clone(), ..window.clone() };
            if scoped {
                blockers.push(outline::dialog_label("Window", &window.title, Some(&format!("window_id={}", window_id(window.hwnd)))));
                scopes.push((window, root, None));
                continue;
            }
            let dialogs = self.search_dialogs(&root.element, window.hwnd, batch)?;
            if dialogs.is_empty() {
                scopes.push((window, root, None));
                continue;
            }
            for dialog in dialogs {
                blockers.push(outline::dialog_label(
                    &dialog.control_type,
                    &dialog.name,
                    Some(&format!("window {} (window_id={})", window.index, window_id(window.hwnd))),
                ));
                let label = truncate(&dialog.name, 120);
                scopes.push((window.clone(), dialog, Some(label)));
            }
        }
        // A dialog inside a window scopes the read just as a blocking window does.
        scoped = scoped || scopes.iter().any(|(_, _, dialog)| dialog.is_some());

        let mut walk = Walk::new(*options, false);
        let mut sections: Vec<(String, usize)> = Vec::new();
        let mut hits = 0usize;
        // Matches left out as off screen.
        let mut skipped = 0usize;
        for (window, scope, dialog) in &scopes {
            let found = scope.element.find_all_build_cache(TreeScope::Subtree, &condition, &request).ok()?;
            let mut header = outline::window_header(window.index, &window.title, window_id(window.hwnd), window.minimized);
            if let Some(dialog) = dialog {
                header.push_str(&format!(" — dialog \"{dialog}\""));
            }
            sections.push((header, walk.rows.len()));
            let prune = !options.offscreen && !window.minimized;
            let clip = if window.minimized { None } else { scope.bounds.filter(Bounds::has_area) };
            for element in found {
                let node = Node::cached(element);
                if prune && outline::is_off_screen(node.bounds, clip, node.offscreen, node.floats(), node.is_row()) {
                    skipped += 1;
                    continue;
                }
                hits += 1;
                if let Some(row) = self.describe(&mut walk, &node, 1, window.hwnd, false) {
                    walk.rows.push(row);
                }
            }
        }

        let mut lines = vec![format!("{app} (pid {pid}), {} window(s)", all.len())];
        if scoped {
            lines.push(outline::dialog_note(&blockers));
        }
        for (index, (header, start)) in sections.iter().enumerate() {
            let end = sections.get(index + 1).map_or(walk.rows.len(), |next| next.1);
            lines.push(String::new());
            lines.push(header.clone());
            lines.extend(walk.rows[*start..end].iter().cloned());
        }
        // A search lists only what matched: add it to what the whole read
        // before it found, rather than forget the rest of the screen.
        self.controls.append(&mut walk.controls);
        if skipped > 0 {
            lines.push(format!(
                "… {skipped} matching off-screen element{} skipped; scroll, or pass offscreen=true to list them",
                if skipped == 1 { "" } else { "s" }
            ));
        }
        Some(SearchResult { outline: lines.join("\n"), hits })
    }

    /// Run OCR on one of `pid`'s windows (the largest when `window` is None).
    fn read_text(pid: u32, window: Option<HWND>) -> std::result::Result<Vec<OcrText>, String> {
        let wanted = window.map(|window| window.0 as usize as u32);
        let (image, frame) = crate::capture::capture_window_image(pid, wanted).map_err(|error| error.0)?;
        super::ocr::recognize(&image, &frame)
    }
}

/// What `search_windows` found: the outline, and how many matches it lists.
struct SearchResult {
    outline: String,
    hits: usize,
}

/// One element's properties, read in a batch (`cached`) or one by one (`live`).
#[derive(Clone)]
struct Node {
    element: UIElement,
    control_type: String,
    name: String,
    value: Option<String>,
    enabled: Option<bool>,
    /// UIA's IsOffscreen: scrolled out of view or collapsed away.
    offscreen: bool,
    bounds: Option<Bounds>,
    /// Has a ScrollPattern, so it clips its children to its own bounds.
    scrolls: bool,
    /// A modal window or dialog: blocks the window it is in.
    dialog: bool,
    /// Fetched with its window's whole tree: its children are in the cache.
    in_tree: bool,
}

/// Whether an element inside a window blocks the rest of it. A modal window
/// does. So does an element that calls itself a dialog, unless its
/// WindowPattern says it is not modal: Chrome exposes every web
/// `role="dialog"` that way, and a cookie banner or a toast that is a
/// non-modal dialog blocks nothing, so it must not hide the page (#44).
///
/// The bars Chrome shows above a page ("… started debugging this browser")
/// call themselves dialogs too, and the page under them works as before: while
/// an agent drove a tab, the reading was that bar and nothing else. Theirs is
/// the only class told apart here, and only without a WindowPattern: a page
/// may give any class to a dialog of its own, which has one.
fn is_blocking_dialog(control_type: &str, window_pattern: bool, modal: bool, is_dialog: bool, class: &str) -> bool {
    if window_pattern {
        modal && (control_type == "Window" || is_dialog)
    } else {
        is_dialog && !is_browser_bar(class)
    }
}

/// Chromium's bars above the page: `ConfirmInfoBar`,
/// `ConfirmInfoBarWithStyledLabel`, `AlertInfoBar`…
fn is_browser_bar(class: &str) -> bool {
    class.contains("InfoBar")
}

/// What a list-like control is set to: the name of its selected item (its
/// first, for a multiple selection), through the Selection pattern.
fn selected_name(element: &UIElement) -> Option<String> {
    let chosen = element.get_pattern::<UISelectionPattern>().ok()?.get_selection().ok()?;
    let name = chosen.first()?.get_name().ok()?;
    (!name.trim().is_empty()).then_some(name)
}

/// An element's runtime id from its cache (`UIProperty::RuntimeId`).
fn cached_runtime_id(element: &UIElement) -> Option<Vec<i32>> {
    let value = element.get_cached_property_value(UIProperty::RuntimeId).ok()?;
    match value.get_value().ok()? {
        uiautomation::variants::Value::ArrayI4(ids) => Some(ids),
        uiautomation::variants::Value::SAFEARRAY(array) => array.try_into().ok(),
        _ => None,
    }
    .filter(|ids: &Vec<i32>| !ids.is_empty())
}

fn variant_bool(value: uiautomation::Result<Variant>) -> bool {
    value.ok().and_then(|value| TryInto::<bool>::try_into(value).ok()).unwrap_or(false)
}

fn bounds_of(rect: uiautomation::Result<uiautomation::types::Rect>) -> Option<Bounds> {
    rect.ok().map(|rect| {
        Bounds::from_edges(
            f64::from(rect.get_left()),
            f64::from(rect.get_top()),
            f64::from(rect.get_right()),
            f64::from(rect.get_bottom()),
        )
    })
}

impl Node {
    fn cached(element: UIElement) -> Self {
        let control_type = element
            .get_cached_control_type()
            .map(|kind| format!("{kind:?}"))
            .unwrap_or_else(|_| "Unknown".to_string());
        let dialog = is_blocking_dialog(
            &control_type,
            variant_bool(element.get_cached_property_value(UIProperty::IsWindowPatternAvailable)),
            variant_bool(element.get_cached_property_value(UIProperty::WindowIsModal)),
            variant_bool(element.get_cached_property_value(UIProperty::IsDialog)),
            &element.get_cached_classname().unwrap_or_default(),
        );
        Self {
            name: element.get_cached_name().unwrap_or_default(),
            value: element
                .get_cached_property_value(UIProperty::ValueValue)
                .ok()
                .and_then(|value| TryInto::<String>::try_into(value).ok())
                .filter(|value| !value.is_empty()),
            enabled: element.is_cached_enabled().ok(),
            offscreen: element.is_cached_offscreen().unwrap_or(false),
            bounds: bounds_of(element.get_cached_bounding_rectangle()),
            scrolls: variant_bool(element.get_cached_property_value(UIProperty::IsScrollPatternAvailable)),
            dialog,
            in_tree: false,
            control_type,
            element,
        }
    }

    fn in_tree(element: UIElement) -> Self {
        Self { in_tree: true, ..Self::cached(element) }
    }

    fn live(element: UIElement) -> Self {
        let control_type = element
            .get_control_type()
            .map(|kind| format!("{kind:?}"))
            .unwrap_or_else(|_| "Unknown".to_string());
        let dialog = is_blocking_dialog(
            &control_type,
            variant_bool(element.get_property_value(UIProperty::IsWindowPatternAvailable)),
            variant_bool(element.get_property_value(UIProperty::WindowIsModal)),
            element.is_dialog().unwrap_or(false),
            &element.get_classname().unwrap_or_default(),
        );
        Self {
            name: element.get_name().unwrap_or_default(),
            value: element
                .get_pattern::<UIValuePattern>()
                .ok()
                .and_then(|pattern| pattern.get_value().ok())
                .filter(|value| !value.is_empty()),
            enabled: element.is_enabled().ok(),
            offscreen: element.is_offscreen().unwrap_or(false),
            bounds: bounds_of(element.get_bounding_rectangle()),
            scrolls: variant_bool(element.get_property_value(UIProperty::IsScrollPatternAvailable)),
            dialog,
            in_tree: false,
            control_type,
            element,
        }
    }

    fn is_row(&self) -> bool {
        matches!(self.control_type.as_str(), "ListItem" | "TreeItem" | "DataItem")
    }

    /// Menus, tooltips, popups and dialogs float outside their parents, so
    /// they are never skipped as off screen and start a clip of their own.
    fn floats(&self) -> bool {
        self.dialog || matches!(self.control_type.as_str(), "Menu" | "ToolTip" | "Window")
    }
}

#[cfg(test)]
mod dialog_tests {
    use super::is_blocking_dialog;

    #[test]
    fn a_dialog_that_says_it_is_not_modal_blocks_nothing() {
        // Chrome: <dialog> opened with showModal(), or role=dialog aria-modal=true.
        assert!(is_blocking_dialog("Window", true, true, true, ""));
        // Chrome: role=dialog without aria-modal (a cookie banner) — #44.
        assert!(!is_blocking_dialog("Window", true, false, true, ""));
        // A modal window that does not set IsDialog still blocks.
        assert!(is_blocking_dialog("Window", true, true, false, ""));
        // A provider without WindowPattern: IsDialog is all there is to go on.
        assert!(is_blocking_dialog("Pane", false, false, true, ""));
        assert!(!is_blocking_dialog("Pane", false, false, false, ""));
    }

    // "Leadhand ha iniziato il debug del browser": with it up, the reading of
    // Chrome was its text and its Annulla button, and no page.
    #[test]
    fn a_bar_above_the_page_blocks_nothing() {
        // As Chrome 159 exposes it: a Window without WindowPattern, IsDialog set.
        assert!(!is_blocking_dialog("Window", false, false, true, "ConfirmInfoBarWithStyledLabel"));
        assert!(!is_blocking_dialog("Window", false, false, true, "ConfirmInfoBar"));
        assert!(is_blocking_dialog("Window", false, false, true, "Chrome_WidgetWin_1"));
        // A page's own modal dialog, whatever it calls itself.
        assert!(is_blocking_dialog("Window", true, true, true, "myInfoBar"));
    }
}

/// The top-level window a walk is in.
#[derive(Clone)]
struct WindowInfo {
    hwnd: HWND,
    index: usize,
    title: String,
    minimized: bool,
}

/// Running totals of one `get_app_state` walk.
struct Walk {
    options: StateOptions,
    next_id: u32,
    rows: Vec<String>,
    /// Subtree roots left out as off screen.
    skipped: usize,
    /// Every listed element with bounds, so OCR does not repeat them.
    listed: Vec<Listed>,
    /// The bounds of every listed control, with an id or without.
    controls: Vec<Bounds>,
    /// A labelled control of the app itself was listed (`ocr: auto`).
    app_control: bool,
    /// max_depth stopped the walk somewhere, so controls may lie deeper:
    /// too little is known to call the app inaccessible (`ocr: auto`).
    cut_short: bool,
    /// Collect modal dialogs met inside windows (first pass only).
    find_dialogs: bool,
    dialogs: Vec<(WindowInfo, UIElement)>,
}

impl Walk {
    fn new(options: StateOptions, find_dialogs: bool) -> Self {
        Self {
            options,
            next_id: 0,
            rows: Vec::new(),
            skipped: 0,
            listed: Vec::new(),
            controls: Vec::new(),
            app_control: false,
            cut_short: false,
            find_dialogs,
            dialogs: Vec::new(),
        }
    }
}

/// Whether an element is a control of the app itself, for `ocr: auto`: an
/// enabled control with a label (text inputs need none). Static text and bare
/// groups or panes do not count, and the caller leaves out the title bar's
/// own buttons.
fn is_app_control(control_type: &str, name: &str, enabled: bool) -> bool {
    enabled
        && match control_type {
            "Edit" | "Document" => true,
            "Button" | "CheckBox" | "ComboBox" | "DataItem" | "Hyperlink" | "ListItem" | "MenuItem"
            | "RadioButton" | "Slider" | "Spinner" | "SplitButton" | "TabItem" | "TreeItem" => {
                !name.trim().is_empty()
            }
            _ => false,
        }
}

/// What one `press_key` call sends, before it becomes `SendInput` records.
///
/// Built directly from virtual-key codes rather than the `uiautomation` key
/// syntax: that syntax only knows a few dozen names (anything else was typed as
/// literal text, so `pageup` typed "pageup") and treats `{`, `}`, `(` and `)` as
/// markup. Virtual keys have neither problem.
#[derive(Debug, PartialEq, Eq)]
struct KeyPlan {
    /// Virtual keys held for the duration of the press, in press order.
    modifiers: Vec<u16>,
    stroke: Stroke,
}

#[derive(Debug, PartialEq, Eq)]
enum Stroke {
    /// A virtual key; `extended` sets KEYEVENTF_EXTENDEDKEY, which navigation
    /// keys need so they are not read as their numeric-keypad twins.
    Vk { vk: u16, extended: bool },
    /// A character the active layout has no key for; sent as KEYEVENTF_UNICODE.
    Unicode(char),
}

const VK_SHIFT: u16 = 0x10;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12;
const VK_LWIN: u16 = 0x5B;

/// Translate the tool's modifier names into virtual keys.
///
/// `cmd` maps to Win rather than failing: models trained on macOS reach for it
/// constantly, and Win is the closest analogue.
///
/// Unknown modifiers are rejected (except `fn`, which has no synthetic
/// equivalent and is intentionally ignored) so a typo like `ctl` cannot
/// silently send the bare key while reporting success.
/// 5 → "5", 2.5 → "2.5": a range value as the result says it.
fn trim_number(value: f64) -> String {
    let text = format!("{value:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn modifier_vks(modifiers: &[String]) -> Result<Vec<u16>> {
    let mut held = Vec::new();
    for modifier in modifiers {
        let vk = match modifier.to_lowercase().as_str() {
            "cmd" | "command" | "win" | "super" | "meta" => VK_LWIN,
            "ctrl" | "control" => VK_CONTROL,
            "alt" | "option" => VK_MENU,
            "shift" => VK_SHIFT,
            // `fn` has no synthetic equivalent on Windows; dropping it is better
            // than refusing an otherwise valid chord.
            "fn" => continue,
            other => {
                return Err(DesktopError::new(format!(
                    "unsupported modifier '{other}' — use ctrl, shift, alt, or cmd"
                )));
            }
        };
        if !held.contains(&vk) {
            held.push(vk);
        }
    }
    Ok(held)
}

/// Virtual key for a named key, and whether it is an extended key.
fn named_vk(named: Named) -> Option<(u16, bool)> {
    Some(match named {
        Named::Return => (0x0D, false),
        Named::Tab => (0x09, false),
        Named::Escape => (0x1B, false),
        Named::Space => (0x20, false),
        Named::Backspace => (0x08, false),
        Named::Delete | Named::ForwardDelete => (0x2E, true),
        Named::PageUp => (0x21, true),
        Named::PageDown => (0x22, true),
        Named::End => (0x23, true),
        Named::Home => (0x24, true),
        Named::Left => (0x25, true),
        Named::Up => (0x26, true),
        Named::Right => (0x27, true),
        Named::Down => (0x28, true),
        Named::Insert => (0x2D, true),
        // VK_F1 is 0x70 and F1–F24 are contiguous.
        Named::F(n) if (1..=24).contains(&n) => (0x70 + u16::from(n) - 1, false),
        Named::F(_) => return None,
        Named::Numpad(digit) if digit <= 9 => (0x60 + u16::from(digit), false),
        Named::Numpad(_) => return None,
        Named::NumpadMultiply => (0x6A, false),
        Named::NumpadAdd => (0x6B, false),
        Named::NumpadSubtract => (0x6D, false),
        Named::NumpadDecimal => (0x6E, false),
        Named::NumpadDivide => (0x6F, true),
        // The keypad Enter is VK_RETURN flagged as extended.
        Named::NumpadEnter => (0x0D, true),
        // PC keypads have no equals key.
        Named::NumpadEquals => return None,
    })
}

/// Resolve a character through the active keyboard layout: its virtual key plus
/// the shift/ctrl/alt state VkKeyScanW says produces it. `None` when the layout
/// has no key for it.
fn layout_vk(character: char) -> Option<(u16, Vec<u16>)> {
    let mut units = [0u16; 2];
    let encoded = character.encode_utf16(&mut units);
    if encoded.len() != 1 {
        return None;
    }
    let scan = unsafe { VkKeyScanW(encoded[0]) };
    if scan == -1 {
        return None;
    }
    let vk = (scan as u16) & 0xFF;
    let state = ((scan as u16) >> 8) & 0xFF;
    let mut extra = Vec::new();
    if state & 0x01 != 0 {
        extra.push(VK_SHIFT);
    }
    if state & 0x02 != 0 {
        extra.push(VK_CONTROL);
    }
    if state & 0x04 != 0 {
        extra.push(VK_MENU);
    }
    Some((vk, extra))
}

/// Whether Windows itself answers the shortcut, whatever window has the keys:
/// Win+D, Win+E, Win+Tab, Win+1… Not Win+arrow and the like, which act on the
/// window in front.
fn for_the_system(plan: &KeyPlan) -> bool {
    const TAB: u16 = 0x09;
    let Stroke::Vk { vk, .. } = plan.stroke else { return false };
    plan.modifiers.contains(&VK_LWIN)
        && (vk == TAB || u8::try_from(vk).is_ok_and(|key| b"ADEIMNQRSWX0123456789".contains(&key)))
}

fn key_plan(
    key: &str,
    modifiers: &[String],
    layout: impl Fn(char) -> Option<(u16, Vec<u16>)>,
) -> Result<KeyPlan> {
    let mut held = modifier_vks(modifiers)?;
    let parsed = keys::parse(key).ok_or_else(|| {
        DesktopError::new(format!(
            "unsupported key '{key}' — use a single character or a named key (enter, pageup, f5, comma, numpad1, …)"
        ))
    })?;
    let stroke = match parsed {
        Key::Named(named) => {
            let (vk, extended) = named_vk(named).ok_or_else(|| {
                DesktopError::new(format!("'{key}' has no equivalent key on Windows"))
            })?;
            Stroke::Vk { vk, extended }
        }
        Key::Char(character) => {
            // A chord names the key, not the character: ctrl+S means ctrl+s,
            // matching macOS, rather than ctrl+shift+s.
            let character = if held.is_empty() {
                character
            } else {
                character.to_ascii_lowercase()
            };
            match layout(character) {
                Some((vk, extra)) => {
                    for modifier in extra {
                        if !held.contains(&modifier) {
                            held.push(modifier);
                        }
                    }
                    Stroke::Vk { vk, extended: false }
                }
                None if held.is_empty() => Stroke::Unicode(character),
                None => {
                    return Err(DesktopError::new(format!(
                        "'{key}' is not on the current keyboard layout, so it cannot be combined with modifiers"
                    )));
                }
            }
        }
    };
    Ok(KeyPlan { modifiers: held, stroke })
}

fn keyboard_input(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: super::user_keys::AGENT_INPUT,
            },
        },
    }
}

fn vk_input(vk: u16, extended: bool, up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) } as u16;
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if extended || vk == VK_LWIN {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    keyboard_input(vk, scan, flags)
}

/// Send a plan as one `SendInput` batch, so the user's own keystrokes cannot
/// interleave with the chord and modifiers are always released. Returns how
/// many key events that was, for `user_keys::wait_routed`.
fn send_key_plan(plan: &KeyPlan) -> Result<usize> {
    let inputs = key_plan_inputs(plan);
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(DesktopError::new(
            "the system rejected the synthetic key press — a higher-integrity window (an elevated \
             app or UAC prompt) may have focus",
        ));
    }
    Ok(inputs.len())
}

/// The key events of one press of a plan: modifiers down, the key, modifiers up.
fn key_plan_inputs(plan: &KeyPlan) -> Vec<INPUT> {
    let mut inputs = Vec::new();
    for vk in &plan.modifiers {
        inputs.push(vk_input(*vk, false, false));
    }
    match plan.stroke {
        Stroke::Vk { vk, extended } => {
            inputs.push(vk_input(vk, extended, false));
            inputs.push(vk_input(vk, extended, true));
        }
        Stroke::Unicode(character) => {
            let mut units = [0u16; 2];
            for unit in character.encode_utf16(&mut units).iter() {
                inputs.push(keyboard_input(0, *unit, KEYEVENTF_UNICODE));
                inputs.push(keyboard_input(0, *unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
            }
        }
    }
    for vk in plan.modifiers.iter().rev() {
        inputs.push(vk_input(*vk, false, true));
    }
    inputs
}

/// Every character of `text` as a KEYEVENTF_UNICODE press, except line breaks
/// and tabs, which are sent as the Return and Tab keys because apps act on the
/// key, not the character. "\r\n" is one Return.
fn text_inputs(text: &str) -> Vec<INPUT> {
    let mut inputs = Vec::new();
    let mut previous = '\0';
    for character in text.chars() {
        let after_cr = previous == '\r';
        previous = character;
        let vk = match character {
            '\n' if after_cr => continue,
            '\r' | '\n' => 0x0D,
            '\t' => 0x09,
            _ => {
                let mut units = [0u16; 2];
                for unit in character.encode_utf16(&mut units).iter() {
                    inputs.push(keyboard_input(0, *unit, KEYEVENTF_UNICODE));
                    inputs.push(keyboard_input(0, *unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                }
                continue;
            }
        };
        inputs.push(vk_input(vk, false, false));
        inputs.push(vk_input(vk, false, true));
    }
    inputs
}

/// What a field holds, through UI Automation, for checking typed text. Never
/// a password field: its value is not read at all, let alone compared.
fn read_field(field: &UIElement) -> Option<String> {
    if field.is_password().unwrap_or(true) {
        return None;
    }
    if let Ok(value) = field.get_pattern::<UIValuePattern>().and_then(|pattern| pattern.get_value()) {
        return Some(value);
    }
    field
        .get_pattern::<UITextPattern>()
        .and_then(|pattern| pattern.get_document_range())
        .and_then(|range| range.get_text(-1))
        .ok()
}

/// Characters per run when typing. Win11 Notepad turned one uninterrupted
/// burst of "Benchmark munim fastest" into "Benchmark munim ttttttt": an app
/// can fall behind a burst and garble it, not only drop its tail.
const TYPING_RUN: usize = 12;

/// The longest one run waits to show up in the field before the next is sent.
const RUN_WAIT: std::time::Duration = std::time::Duration::from_millis(150);

/// `text` in runs of at most `size` whole characters. A char is never split
/// (so neither is a surrogate pair), nor is a "\r\n", which is one Return.
fn text_runs(text: &str, size: usize) -> Vec<&str> {
    let size = size.max(1);
    let mut runs = Vec::new();
    let (mut start, mut count) = (0, 0);
    let mut chars = text.char_indices().peekable();
    while let Some((at, character)) = chars.next() {
        count += 1;
        let end = at + character.len_utf8();
        let crlf = character == '\r' && chars.peek().is_some_and(|(_, next)| *next == '\n');
        if count >= size && !crlf {
            runs.push(&text[start..end]);
            (start, count) = (end, 0);
        }
    }
    if start < text.len() {
        runs.push(&text[start..]);
    }
    runs
}

/// Type `text` into the focused control a run at a time. After each run, wait
/// until the hook has seen its keys routed, then until `field` (read back as
/// `before` just now) shows it, polling briefly. A field that cannot be read,
/// or that never moves (an editor whose accessible value does not follow the
/// document), is paced by time instead: about a millisecond a character.
fn send_paced(text: &str, field: Option<&UIElement>, before: Option<&str>) -> Result<()> {
    use std::time::{Duration, Instant};
    // A Win32 Edit or RichEdit takes the characters themselves, in order and
    // one at a time: nothing to pace and nothing it can garble.
    if let Some(edit) = native_edit(text) {
        return send_chars(edit, text);
    }
    // A Tab moves focus out of the field, so the field cannot show what follows it.
    let mut watch = field.filter(|_| before.is_some() && !text.contains('\t'));
    let mut last = before.map(typed::comparable_len).unwrap_or(0);
    let mut last_value = before.map(str::to_string);
    let mut moved_once = false;
    for run in text_runs(text, TYPING_RUN) {
        let inputs = text_inputs(run);
        let mark = super::user_keys::agent_keys_mark();
        send_inputs(&inputs)?;
        if let Some(mark) = mark {
            let limit = Duration::from_millis((200 + inputs.len() as u64 * 2).min(1000));
            super::user_keys::wait_routed(mark, inputs.len() as u64, limit);
        }
        let Some(field) = watch else {
            std::thread::sleep(Duration::from_millis(run.chars().count() as u64));
            continue;
        };
        let target = last + typed::comparable_len(run);
        let start = Instant::now();
        let mut moved = false;
        loop {
            if let Some(now) = read_field(field) {
                let length = typed::comparable_len(&now);
                if last_value.as_deref() != Some(now.as_str()) {
                    moved = true;
                    last = length;
                    last_value = Some(now);
                }
                if length >= target {
                    break;
                }
            }
            if start.elapsed() >= RUN_WAIT {
                break;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        moved_once |= moved;
        if !moved_once {
            // Nothing typed so far has shown up: do not spend RUN_WAIT on
            // every run of an editor that never reports what it holds.
            watch = None;
        }
    }
    Ok(())
}

/// Whether a late autocomplete is worth a second look: only single-line
/// fields complete what is typed (an address bar, a search box, a combo box's
/// edit), not documents or multi-line edits.
fn single_line_field(field: &UIElement, value: Option<&str>) -> bool {
    if value.is_some_and(|value| value.contains(['\r', '\n'])) {
        return false;
    }
    match field.get_control_type() {
        Ok(ControlType::ComboBox) => true,
        Ok(ControlType::Edit) => {
            let hwnd: HWND = field.get_native_window_handle().map(Into::into).unwrap_or(HWND(std::ptr::null_mut()));
            // ES_MULTILINE on a Win32 or RichEdit control; elements without a
            // window of their own (browser inputs) are judged by the value.
            hwnd.0.is_null() || unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32 & 0x0004 == 0
        }
        _ => false,
    }
}

/// The focused control and the window in front, as its own thread sees them.
fn focused_window() -> Option<HWND> {
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.0.is_null() {
            return None;
        }
        let thread = GetWindowThreadProcessId(foreground, None);
        let mut info = windows::Win32::UI::WindowsAndMessaging::GUITHREADINFO {
            cbSize: std::mem::size_of::<windows::Win32::UI::WindowsAndMessaging::GUITHREADINFO>() as u32,
            ..Default::default()
        };
        windows::Win32::UI::WindowsAndMessaging::GetGUIThreadInfo(thread, &mut info).ok()?;
        (!info.hwndFocus.0.is_null()).then_some(info.hwndFocus)
    }
}

/// Whether a window class is a Win32 Edit or a RichEdit of any version
/// (RICHEDIT50W, RichEditD2DPT in Windows 11 Notepad, ...).
fn is_edit_class(class: &str) -> bool {
    let class = class.to_ascii_lowercase();
    class == "edit" || class.contains("richedit")
}

/// The focused control when `text` can go to it as characters (WM_CHAR)
/// rather than keystrokes: a Win32 Edit or RichEdit, and text that means the
/// same either way. A Tab is a key (it moves focus), other control characters
/// are shortcuts, and a line break is only text in a multi-line edit: in a
/// single-line one Return is the dialog's default button.
///
/// Windows 11 Notepad turned keystroke bursts into repeats of a later
/// character ("Benchmark munim harness" into "Benchmark uunim        ") when
/// they arrived while it was busy, however they were paced; characters sent
/// to the control itself arrive whole and in order.
fn native_edit(text: &str) -> Option<HWND> {
    if text.chars().any(|c| c.is_control() && c != '\r' && c != '\n') {
        return None;
    }
    let focus = focused_window()?;
    if !is_edit_class(&WindowsDesktop::class_name(focus)) {
        return None;
    }
    let style = unsafe { GetWindowLongW(focus, GWL_STYLE) } as u32;
    const ES_MULTILINE: u32 = 0x0004;
    const ES_READONLY: u32 = 0x0800;
    if style & ES_READONLY != 0 || (text.contains(['\r', '\n']) && style & ES_MULTILINE == 0) {
        return None;
    }
    Some(focus)
}

/// The WM_CHAR code units `text` is typed as: UTF-16, with every line break
/// (CR, LF or CRLF) one Return.
fn char_units(text: &str) -> Vec<u16> {
    let mut units = Vec::with_capacity(text.len());
    let mut previous = '\0';
    for character in text.chars() {
        let after_cr = previous == '\r';
        previous = character;
        match character {
            '\n' if after_cr => {}
            '\r' | '\n' => units.push(0x0D),
            _ => units.extend_from_slice(character.encode_utf16(&mut [0u16; 2])),
        }
    }
    units
}

/// The messages one unit of typed text goes to an Edit or RichEdit as:
/// (message, wParam, lParam). A character is a WM_CHAR. A line break is one
/// too in an Edit, which inserts it on the character; a RichEdit ends the
/// paragraph on the Return key going down and ignores the character, so
/// Windows 11 Notepad (RichEditD2DPT) dropped every line break sent as
/// WM_CHAR and wrote "1\n2\n3" as "123". There it is the key, down and up.
fn edit_messages(unit: u16, rich: bool) -> Vec<(u32, usize, isize)> {
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_KEYUP: u32 = 0x0101;
    const WM_CHAR: u32 = 0x0102;
    const VK_RETURN: usize = 0x0D;
    // Repeat count 1 and Return's scan code (0x1C); the key-up adds the
    // previous-state and transition bits.
    const RETURN_DOWN: isize = 0x001C_0001;
    const RETURN_UP: isize = 0xC01C_0001u32 as isize;
    if unit == 0x0D && rich {
        return vec![(WM_KEYDOWN, VK_RETURN, RETURN_DOWN), (WM_KEYUP, VK_RETURN, RETURN_UP)];
    }
    vec![(WM_CHAR, usize::from(unit), 1)]
}

/// Type `text` into an Edit or RichEdit as characters. Each is sent and
/// answered before the next, so the control cannot fall behind.
fn send_chars(edit: HWND, text: &str) -> Result<()> {
    let rich = WindowsDesktop::class_name(edit).to_ascii_lowercase().contains("richedit");
    for unit in char_units(text) {
        for (message, wparam, lparam) in edit_messages(unit, rich) {
            let answered = unsafe {
                SendMessageTimeoutW(edit, message, WPARAM(wparam), LPARAM(lparam), SMTO_ABORTIFHUNG, 2000, None)
            };
            if answered.0 == 0 {
                return Err(DesktopError::new(
                    "the app stopped answering while the text was being typed — look at the field before going on",
                ));
            }
        }
    }
    Ok(())
}

/// Let the thread that owns the focused control handle what is queued for it
/// (the focus change just made, say) before keys arrive. `borrow_foreground`
/// does this when it brings a window forward; this is for the window already
/// in front.
fn settle_focused() {
    unsafe {
        let foreground = GetForegroundWindow();
        if foreground.0.is_null() {
            return;
        }
        let thread = GetWindowThreadProcessId(foreground, None);
        let mut info = windows::Win32::UI::WindowsAndMessaging::GUITHREADINFO {
            cbSize: std::mem::size_of::<windows::Win32::UI::WindowsAndMessaging::GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let focused = windows::Win32::UI::WindowsAndMessaging::GetGUIThreadInfo(thread, &mut info).is_ok()
            && !info.hwndFocus.0.is_null();
        settle_activation(if focused { info.hwndFocus } else { foreground }, 10);
    }
}

/// The fixed pause the foreground used to be held for after a burst, now the
/// least time to watch a field that does not yet hold the text.
fn typing_settle(text: &str) -> std::time::Duration {
    std::time::Duration::from_millis((40 + text.chars().count() as u64 / 4).min(1500))
}

/// Watch `field` until it holds `text` or a budget scaled to the text runs
/// out. A field that sits still is not by itself the answer: a browser fills
/// in its accessibility tree only once the page's main thread is free, so
/// while a slow page works through the keys the value can sit still and then
/// jump to the whole text. Two cases end early (`typed::judge_typed`): a field
/// that has not changed at all for `typed::UNCHANGED_LIMIT` (VS Code and other
/// editors whose accessible value never follows the document), which is
/// unverified rather than incomplete; and one that grew by everything sent but
/// holds something else and has been still for `typed::STABLE_LIMIT`. Anything
/// short of verified waits at least `settle`, the fixed pause typing always had.
fn await_typed(
    field: Option<&UIElement>,
    text: &str,
    before: Option<&str>,
    settle: std::time::Duration,
    unfollowed: bool,
) -> typed::TypedCheck {
    use std::time::{Duration, Instant};
    let start = Instant::now();
    let unverified = |check| {
        if let Some(rest) = settle.checked_sub(start.elapsed()) {
            std::thread::sleep(rest);
        }
        check
    };
    let mut last = field.and_then(read_field);
    let (Some(field), Some(_)) = (field, &last) else {
        return unverified(typed::check_typed(text, before, None));
    };
    let budget = Duration::from_millis((1500 + text.chars().count() as u64 * 10).min(6000));
    // Changed from what the field held before typing, or from the first read
    // when it could not be read before.
    let baseline = before.map(str::to_string).or_else(|| last.clone());
    let mut changed = last != baseline;
    let mut still_since = start;
    loop {
        let seen = typed::Watched {
            after: last.as_deref(),
            changed,
            stable: still_since.elapsed(),
            elapsed: start.elapsed(),
            budget,
            unchanged_limit: if unfollowed { typed::KNOWN_UNCHANGED_LIMIT } else { typed::UNCHANGED_LIMIT },
        };
        match typed::judge_typed(text, before, &seen) {
            None => {}
            // An autocomplete fills in right after the keystroke that set it
            // off: look once more before calling the field exactly typed
            // (#69), in the single-line fields that complete.
            Some(check @ typed::TypedCheck::Verified) => {
                if !single_line_field(field, last.as_deref()) {
                    return confirm_line_breaks(field, text, last.as_deref());
                }
                std::thread::sleep(Duration::from_millis(80));
                let late = read_field(field).map(|now| typed::check_typed(text, before, Some(&now)));
                return match late {
                    Some(completed @ typed::TypedCheck::Completed { .. }) => completed,
                    _ => check,
                };
            }
            // Nothing waiting can change (a Tab in the text, say), or the
            // field never moved.
            Some(check @ typed::TypedCheck::Unverified(_)) => return unverified(check),
            Some(check) => return check,
        }
        std::thread::sleep(Duration::from_millis(20));
        // A read that fails now and then (a browser rebuilding its tree) is
        // not a change; keep the last value seen.
        if let Some(now) = read_field(field)
            && last.as_deref() != Some(now.as_str())
        {
            changed |= baseline.as_deref() != Some(now.as_str());
            last = Some(now);
            still_since = Instant::now();
        }
    }
}

/// A multi-line field holds the typed characters: does it hold their line
/// breaks too? The read back compares characters only, since a single-line
/// field acts on Return instead of keeping it, so a document that dropped
/// every Return still read as verified. A Return typed last can show a moment
/// after the characters before it, so the field is read again for a while
/// before the breaks are called lost.
fn confirm_line_breaks(field: &UIElement, text: &str, seen: Option<&str>) -> typed::TypedCheck {
    use std::time::{Duration, Instant};
    let breaks = typed::line_breaks(text);
    if breaks == 0 || seen.is_some_and(|seen| typed::breaks_kept(text, seen)) {
        return typed::TypedCheck::Verified;
    }
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(300) {
        std::thread::sleep(Duration::from_millis(20));
        if read_field(field).is_some_and(|now| typed::breaks_kept(text, &now)) {
            return typed::TypedCheck::Verified;
        }
    }
    typed::TypedCheck::BreaksLost { breaks }
}

/// Send keystrokes in as few `SendInput` calls as possible. Each call is
/// atomic: the user's own keys cannot land in the middle of it.
fn send_inputs(inputs: &[INPUT]) -> Result<()> {
    for chunk in inputs.chunks(2000) {
        let sent = unsafe { SendInput(chunk, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != chunk.len() {
            return Err(DesktopError::new(
                "the system rejected the synthetic keystrokes — a higher-integrity window (an \
                 elevated app or UAC prompt) may have focus",
            ));
        }
    }
    Ok(())
}

/// Wait until `window`'s thread has handled the messages its activation sent
/// it (a WM_NULL round trip is answered after them), plus a little time for
/// the focus and caret changes those post.
fn settle_activation(window: HWND, ms: u64) {
    unsafe {
        let _ = SendMessageTimeoutW(window, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 250, None);
    }
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

/// An unassigned virtual key. Sending it makes this process the source of the
/// last input event, which lets it take the foreground, and no app acts on it
/// (UI Automation's SetFocus sends the same key for the same reason).
pub(super) const UNLOCK_VK: u16 = 0xB9;

/// Make `window` the foreground window. Windows refuses that to a process
/// that does not own the foreground, so on refusal this sends `UNLOCK_VK` and
/// tries again, then briefly attaches to the foreground thread's input, which
/// also lifts the lock (AutoHotkey's WinActivate does the same).
fn bring_forward(window: HWND) -> bool {
    unsafe {
        if GetForegroundWindow() == window {
            return true;
        }
        if SetForegroundWindow(window).as_bool() && GetForegroundWindow() == window {
            return true;
        }
        let unlock = [vk_input(UNLOCK_VK, false, false), vk_input(UNLOCK_VK, false, true)];
        if SendInput(&unlock, std::mem::size_of::<INPUT>() as i32) == 2 {
            for _ in 0..5 {
                if SetForegroundWindow(window).as_bool() && GetForegroundWindow() == window {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        let foreground = GetForegroundWindow();
        let theirs = GetWindowThreadProcessId(foreground, None);
        let ours = GetCurrentThreadId();
        // AttachThreadInput fails for a thread with no message queue, and this
        // server's thread has none until it peeks.
        let mut message = MSG::default();
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
        if theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, true).as_bool() {
            let _ = SetForegroundWindow(window);
            let _ = AttachThreadInput(ours, theirs, false);
        }
        GetForegroundWindow() == window
    }
}

impl WindowsDesktop {
    /// Bring `window` forward with keyboard focus, and say which window is in
    /// front afterwards. `requested` is the window_id the caller asked for.
    fn bring_window_forward(&mut self, app: &str, pid: u32, window: HWND, requested: Option<u64>) -> Result<String> {
        crate::policy::check_foreground(&format!("bring {app} to the front"))?;
        // Asked for by name, this window is to stay in front: a loan kept for
        // a run_steps list must not put the earlier window back over it.
        self.kept_loan = None;
        // Only a minimized window needs restoring; SW_RESTORE on a maximized
        // one would shrink it back to its normal size.
        if unsafe { IsIconic(window) }.as_bool() {
            unsafe {
                let _ = ShowWindow(window, SW_RESTORE);
            }
        }
        // Judged by what is in front afterwards, not by SetForegroundWindow's
        // return value: a process that cannot reach the user's desktop is told
        // yes and changes nothing. The window's own popup coming forward (an
        // owned dialog taking activation) still counts; without a requested
        // window, any window of the app does.
        let raised = self.activate(window) || {
            let front = unsafe { GetForegroundWindow() };
            match requested {
                Some(_) => (unsafe { GetAncestor(front, GA_ROOTOWNER) }) == window,
                None => {
                    let mut owner = 0u32;
                    unsafe { GetWindowThreadProcessId(front, Some(&mut owner)) };
                    owner == pid
                }
            }
        };
        let warning = super::desktop_access_warning();
        if !raised {
            // Windows refuses foreground changes from background processes in
            // some states; say so rather than claim a success the model can see
            // is false in the next screenshot.
            return Err(DesktopError::new(match warning {
                Some(warning) => format!("{app} did not come forward — {warning}"),
                None => format!(
                    "Windows refused to bring {app} forward — click its taskbar button, or try again \
                     after interacting with the desktop"
                ),
            }));
        }
        self.aim_keys(window);
        // Name what is in front now, so focus-sensitive work (a global hotkey
        // reading the foreground window) can be checked before it runs (#33).
        let front = describe_window(unsafe { GetForegroundWindow() });
        Ok(match warning {
            Some(warning) => format!("activated {app} (pid {pid}); in front: {front}, but {warning}"),
            None => format!("activated {app} (pid {pid}); in front: {front}"),
        })
    }
}

/// See every coordinate in physical pixels (#31). A process that is not DPI
/// aware gets window, cursor and UI Automation coordinates scaled down by the
/// display scale, while captures, and the DWM frame bounds xcap reports for
/// them, stay physical: at 125% a point seen at screenshot pixel (600, 550)
/// had to be clicked at (480, 440). Per-monitor awareness puts screenshots,
/// element bounds, clicks and window lookups in one space. Call it before
/// this process creates a window; it fails harmlessly if a manifest already
/// set the awareness.
pub fn use_physical_pixels() {
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// The point to put in a mouse message posted to `hwnd`, from its physical
/// client coordinates. A window that is not per-monitor DPI aware reads mouse
/// messages in its own scaled coordinates, which Windows converts real input
/// into for it; posted messages are not converted, so do it here.
fn message_point(hwnd: HWND, client: POINT) -> POINT {
    let window_dpi = unsafe { GetDpiForWindow(hwnd) };
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
    if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_err() {
        return client;
    }
    scale_point(client, window_dpi, dpi_x)
}

/// A window's id as get_app_state lists it and activate_app takes it: its
/// handle, which stays the same for as long as the window exists.
fn window_id(window: HWND) -> usize {
    window.0 as usize
}

/// `"title" (window_id N)`, for results that say where focus or keys went.
fn describe_window(window: HWND) -> String {
    if window.0.is_null() {
        return "no window".to_string();
    }
    let mut buffer = [0u16; 256];
    let len = unsafe { GetWindowTextW(window, &mut buffer) }.max(0) as usize;
    let title = String::from_utf16_lossy(&buffer[..len]);
    format!("\"{}\" (window_id {})", truncate(&title, 80), window_id(window))
}

/// Whether a screen point is on an attached display. The real cursor is
/// clamped to the screens, so a point off them would click somewhere else.
fn on_display(x: f64, y: f64) -> bool {
    let point = POINT { x: x.round() as i32, y: y.round() as i32 };
    !unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) }.is_invalid()
}

fn check_display_point(x: f64, y: f64) -> Result<()> {
    if on_display(x, y) {
        return Ok(());
    }
    Err(DesktopError::new(format!(
        "({x:.0}, {y:.0}) is not on any display, so nothing was done. Take coordinates from a screenshot's \
         mapping line or from list_displays, or act on an element id from get_app_state"
    )))
}

/// Whether `(x, y)` lies inside `rect` (right and bottom edges excluded).
fn point_in_rect(x: f64, y: f64, rect: &RECT) -> bool {
    x >= f64::from(rect.left) && x < f64::from(rect.right) && y >= f64::from(rect.top) && y < f64::from(rect.bottom)
}

/// `point` scaled from `from_dpi` to `to_dpi`; unchanged when either is unknown.
fn scale_point(point: POINT, to_dpi: u32, from_dpi: u32) -> POINT {
    if to_dpi == 0 || from_dpi == 0 || to_dpi == from_dpi {
        return point;
    }
    let scale = |value: i32| (f64::from(value) * f64::from(to_dpi) / f64::from(from_dpi)).round() as i32;
    POINT { x: scale(point.x), y: scale(point.y) }
}

impl Desktop for WindowsDesktop {
    fn list_apps(&mut self) -> Result<String> {
        Ok(format_app_list(apps::list_apps()?))
    }

    fn resolve_pid(&mut self, app: &str) -> Result<u32> {
        apps::resolve_pid(app)
    }

    fn get_app_state(&mut self, app: &str, options: &StateOptions) -> Result<String> {
        // Ids are per-snapshot, so previous handles must not resolve — clear
        // before resolve_pid so a failed lookup cannot leave stale ids.
        self.registry.clear();
        let pid = apps::resolve_pid(app)?;
        // Hooked from here on, so return_state can tell background events apart.
        crate::settle::observe(pid);
        let all = Self::app_windows(app, pid);
        if all.is_empty() {
            return Err(DesktopError::new(format!(
                "{app} (pid {pid}) has no visible window"
            )));
        }

        // A modal dialog blocks the window that owns it: list only the dialog,
        // since nothing behind it takes input until it is dismissed.
        let blocking = Self::blocking_dialogs(&all);
        let mut scoped = !blocking.is_empty();
        let windows: Vec<WindowInfo> = if scoped { blocking } else { all.clone() }
            .into_iter()
            .enumerate()
            .map(|(index, hwnd)| WindowInfo {
                hwnd,
                index,
                title: String::new(),
                minimized: unsafe { IsIconic(hwnd) }.as_bool(),
            })
            .collect();

        // One shared walk across every window: its element budget caps the
        // whole outline, not each window.
        let mut walk = Walk::new(*options, !scoped);
        let mut sections: Vec<(String, usize)> = Vec::new();
        // Which dialogs scoped the read, named in the note (#44).
        let mut blockers: Vec<String> = Vec::new();
        // Whether the walk prunes what is off screen in a window (see `walk`),
        // so the provider may leave it out to begin with.
        let prune = |window: &WindowInfo| !options.offscreen && !window.minimized;
        // The provider left off-screen elements out of some window, so the
        // walk could not count them all.
        let mut filtered = false;
        // Each window's root with its tree, kept for a second pass.
        let mut roots: HashMap<isize, Node> = HashMap::new();
        for window in &windows {
            let Some((root, left_out)) = self.window_node(window.hwnd, prune(window)) else { continue };
            filtered |= left_out;
            roots.insert(window.hwnd.0 as isize, root.clone());
            let window = WindowInfo { title: root.name.clone(), ..window.clone() };
            if scoped {
                blockers.push(outline::dialog_label(
                    "Window",
                    &window.title,
                    Some(&format!("window_id={}", window_id(window.hwnd))),
                ));
            }
            sections.push((
                outline::window_header(window.index, &window.title, window_id(window.hwnd), window.minimized),
                walk.rows.len(),
            ));
            self.walk_root(&mut walk, &root, &window);
        }

        // A dialog inside a window (a XAML ContentDialog, a modal web dialog)
        // blocks that window the same way. Start again, listing only the
        // dialogs of each window that has one; the app's other windows (a
        // second Chrome window, say) take input as before and stay whole (#44).
        let mut ocr_window = scoped.then(|| windows[0].hwnd);
        let mut ocr_clip: Option<Bounds> = None;
        let dialogs: Vec<(WindowInfo, Node)> = std::mem::take(&mut walk.dialogs)
            .into_iter()
            .filter_map(|(window, dialog)| {
                let fresh = self.refresh_dialog(window.hwnd, &dialog, prune(&window))?;
                Some((window, fresh))
            })
            .collect();
        if !dialogs.is_empty() {
            self.registry.clear();
            walk = Walk::new(*options, false);
            sections.clear();
            blockers.clear();
            scoped = true;
            for window in &windows {
                let in_window: Vec<&(WindowInfo, Node)> =
                    dialogs.iter().filter(|(owner, _)| owner.hwnd == window.hwnd).collect();
                if in_window.is_empty() {
                    // Walked again from the tree the first pass fetched: no
                    // window is read twice.
                    let Some(root) = roots.get(&(window.hwnd.0 as isize)).cloned() else { continue };
                    let window = WindowInfo { title: root.name.clone(), ..window.clone() };
                    sections.push((
                        outline::window_header(window.index, &window.title, window_id(window.hwnd), window.minimized),
                        walk.rows.len(),
                    ));
                    self.walk_root(&mut walk, &root, &window);
                    continue;
                }
                for (window, root) in in_window {
                    // Read with its tree when it was checked.
                    let root = root.clone();
                    if ocr_window.is_none() {
                        ocr_window = Some(window.hwnd);
                        ocr_clip = root.bounds.filter(Bounds::has_area);
                    }
                    blockers.push(outline::dialog_label(
                        &root.control_type,
                        &root.name,
                        Some(&format!("window {} (window_id={})", window.index, window_id(window.hwnd))),
                    ));
                    sections.push((
                        format!(
                            "{} — dialog \"{}\"",
                            outline::window_header(window.index, &window.title, window_id(window.hwnd), window.minimized),
                            truncate(&root.name, 120)
                        ),
                        walk.rows.len(),
                    ));
                    self.walk_root(&mut walk, &root, window);
                }
            }
        }

        let mut notes = Vec::new();
        if scoped {
            notes.push(outline::dialog_note(&blockers));
        }
        let mut ocr_rows = Vec::new();
        let run_ocr = match options.ocr {
            OcrMode::Always => true,
            OcrMode::Never => false,
            OcrMode::Auto => !walk.app_control && !walk.cut_short,
        };
        if run_ocr {
            // Any of the app's windows identifies the pid for the covered check.
            let ocr_target = ocr_window.unwrap_or(all[0]);
            match Self::read_text(pid, ocr_window) {
                Ok(found) => {
                    let found = found
                        .into_iter()
                        .filter(|line| {
                            let (x, y) = line.bounds.center();
                            ocr_clip.is_none_or(|clip| clip.contains(x, y))
                        })
                        .collect();
                    for line in outline::dedupe_ocr(found, &walk.listed) {
                        walk.next_id += 1;
                        self.registry.insert(walk.next_id, Entry::Ocr { center: line.bounds.center(), window: ocr_target });
                        ocr_rows.push(outline::ocr_row(walk.next_id, &line.text));
                    }
                }
                Err(reason) if options.ocr == OcrMode::Always => notes.push(outline::ocr_unavailable_note(&reason)),
                // Under auto, OCR is a bonus: say nothing when it cannot run.
                Err(_) => {}
            }
        }

        self.controls = std::mem::take(&mut walk.controls);
        let mut lines = vec![format!("{app} (pid {pid}), {} window(s)", all.len())];
        lines.extend(notes);
        for (index, (header, start)) in sections.iter().enumerate() {
            let end = sections.get(index + 1).map_or(walk.rows.len(), |next| next.1);
            lines.push(String::new());
            lines.push(header.clone());
            lines.extend(walk.rows[*start..end].iter().cloned());
        }
        if filtered {
            lines.push(outline::offscreen_line_at_least(walk.skipped));
        } else if walk.skipped > 0 {
            lines.push(outline::offscreen_line(walk.skipped));
        }
        if !ocr_rows.is_empty() {
            lines.push(String::new());
            lines.push(outline::OCR_HEADER.to_string());
            lines.extend(ocr_rows);
        }

        if walk.next_id == 0 {
            lines.push(String::new());
            // A sandboxed or other-desktop process gets this same empty tree
            // for every app; say why instead of suggesting a screenshot that
            // will come back black too.
            // An elevated app (Task Manager on Windows 11) reads empty the same
            // way, and a click by coordinates there fails too.
            lines.push(match super::desktop_access_warning().or_else(|| super::session::uipi_block(pid)) {
                Some(warning) => format!("no interactive elements found — {warning}"),
                None => "no interactive elements found — the app may render its own UI, so use screenshot \
                         and click with coordinates"
                    .to_string(),
            });
        }
        Ok(lines.join("\n"))
    }

    fn search_app_state(&mut self, app: &str, options: &StateOptions, query: &str) -> Option<Result<String>> {
        // OCR text is pixels: only a full read can search it.
        if options.ocr == OcrMode::Always {
            return None;
        }
        self.registry.clear();
        let pid = match apps::resolve_pid(app) {
            Ok(pid) => pid,
            Err(error) => return Some(Err(error)),
        };
        crate::settle::observe(pid);
        let all = Self::app_windows(app, pid);
        if all.is_empty() {
            return Some(Err(DesktopError::new(format!("{app} (pid {pid}) has no visible window"))));
        }
        let found = self.search_windows(app, pid, &all, options, query);
        match found {
            // Under ocr auto a full read might still find the text on screen
            // when the tree has nothing; let it look.
            Some(SearchResult { hits: 0, .. }) if options.ocr == OcrMode::Auto => None,
            Some(result) => Some(Ok(result.outline)),
            None => {
                self.registry.clear();
                None
            }
        }
    }

    fn activate_app(&mut self, app: &str) -> Result<String> {
        let pid = apps::resolve_pid(app)?;
        let windows = Self::app_windows(app, pid);
        let window = *windows.first().ok_or_else(|| {
            DesktopError::new(format!("{app} (pid {pid}) has no window to activate"))
        })?;
        self.bring_window_forward(app, pid, window, None)
    }

    fn keep_foreground(&mut self, keep: bool) {
        self.keep_loan = keep;
        if !keep && let Some(lent) = self.kept_loan.take() {
            // The last keys may still be on their way to the target.
            self.give_foreground_back(lent, 1);
        }
    }

    fn target_app(&mut self, app: &str) -> Result<()> {
        let pid = apps::resolve_pid(app)?;
        let window = *Self::app_windows(app, pid).first().ok_or_else(|| {
            DesktopError::new(format!("{app} (pid {pid}) has no window to send keys to"))
        })?;
        if unsafe { IsIconic(window) }.as_bool() {
            // Keys only reach a window that is showing: restore it, as
            // activate_app would.
            self.bring_window_forward(app, pid, window, None)?;
        }
        // The app's window in use may be a dialog of that one.
        self.aim_keys(Self::popup_in_use(window).unwrap_or(window));
        Ok(())
    }

    fn activate_window(&mut self, app: &str, id: u64) -> Result<String> {
        let pid = apps::resolve_pid(app)?;
        let window = HWND(id as usize as *mut _);
        let mut owner = 0u32;
        let open = unsafe { IsWindow(Some(window)) }.as_bool()
            && unsafe { IsWindowVisible(window) }.as_bool()
            && {
                unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
                owner == pid
            }
            // A Store app's name does not reach the other apps' windows that
            // the same process frames.
            && crate::desktop_extra::scoped_windows(app, pid).is_none_or(|own| own.contains(&id));
        if !open {
            return Err(DesktopError::new(format!(
                "window_id {id} is not an open window of {app} (pid {pid}) — call get_app_state on {app} to see \
                 its windows and their window_id"
            )));
        }
        self.bring_window_forward(app, pid, window, Some(id))
    }

    fn click(&mut self, target: Point, click_count: u32) -> Result<String> {
        let (x, y) = match target {
            Point::Screen(x, y) => {
                check_display_point(x, y)?;
                self.aim_keys_at(x, y);
                (x, y)
            }
            Point::Element(id) => {
                let resolved = self.resolve(id)?;
                self.aim_keys(match &resolved {
                    Target::Element { window, .. } | Target::Ocr { window, .. } => *window,
                });
                // An element press goes through the control's own Invoke
                // handler, which is far more reliable than a synthetic click
                // landing on the right pixel. Remote control skips it: the
                // viewer is aiming at a pixel they can see, and an Invoke would
                // fire a different control than the one under them.
                if let Target::Element { element, window, minimized } = &resolved
                    && !identity::remote_control()
                    && click_count == 1
                    && let Some(done) = self.press_through_patterns(id, element, *window, *minimized)
                {
                    return Ok(done);
                }
                self.target_point(id, &resolved)?
            }
        };
        AgentCursor::shared().press(x, y);
        // Prefer window-message delivery so the user's cursor stays put --
        // unless this is remote control, where moving the cursor is the point.
        if !identity::remote_control() && click_count <= 1 && Self::background_click(x, y, false) {
            return Ok(format!("clicked at ({x:.0}, {y:.0}) in background"));
        }

        let mouse = Mouse::default();
        let borrowed = Self::borrow_pointer();
        Self::jump_cursor(x, y)?;
        let clicked = (0..click_count.max(1)).try_for_each(|_| {
            mouse
                .click_button(MouseButton::LEFT)
                .map_err(|error| DesktopError::new(format!("click failed: {error}")))
        });
        let back = Self::return_pointer(borrowed);
        clicked?;
        Ok(format!(
            "clicked at ({:.0}, {:.0}) via cursor{}{back}",
            x,
            y,
            if click_count > 1 {
                format!(" x{click_count}")
            } else {
                String::new()
            }
        ))
    }

    fn right_click(&mut self, target: Point) -> Result<String> {
        let (x, y) = self.point_coordinates(target)?;
        // Keys that follow (arrows and Return through the menu) belong to the
        // window that owns it.
        self.aim_keys_at(x, y);
        AgentCursor::shared().press(x, y);
        if !identity::remote_control() && Self::background_click(x, y, true) {
            return Ok(format!("right-clicked at ({x:.0}, {y:.0}) in background"));
        }
        let borrowed = Self::borrow_pointer();
        Self::jump_cursor(x, y)?;
        let clicked = Mouse::default()
            .click_button(MouseButton::RIGHT)
            .map_err(|error| DesktopError::new(format!("right click failed: {error}")));
        let back = Self::return_pointer(borrowed);
        clicked?;
        Ok(format!("right-clicked at ({x:.0}, {y:.0}) via cursor{back}"))
    }

    fn locate(&mut self, target: Point) -> Result<(f64, f64)> {
        self.point_coordinates(target)
    }

    fn element_place(&mut self, id: u32) -> Result<super::ElementPlace> {
        let (element, window) = match self.resolve(id)? {
            Target::Ocr { x, y, window } => {
                return Ok(super::ElementPlace { rect: (x, y, x, y), window: Some(window.0 as isize), follow: None });
            }
            Target::Element { minimized: true, .. } => return Err(outline::minimized_error(id)),
            Target::Element { element, window, .. } => (element, window),
        };
        let edges = |element: &UIElement| {
            let rect = element.get_bounding_rectangle().ok()?;
            Some((
                f64::from(rect.get_left()),
                f64::from(rect.get_top()),
                f64::from(rect.get_right()),
                f64::from(rect.get_bottom()),
            ))
        };
        let out_of_view = || {
            DesktopError::new(format!(
                "e{id} is not on screen (scrolled out of view, or collapsed), so there is nothing to draw beside — \
                 scroll it into view and call get_app_state again"
            ))
        };
        let (left, top, right, bottom) = edges(&element).ok_or_else(out_of_view)?;
        // What shows of it inside its window: an element half scrolled away
        // is marked where it can be seen.
        let mut frame = RECT::default();
        if unsafe { GetWindowRect(window, &mut frame) }.is_err() {
            return Err(out_of_view());
        }
        let (left, top) = (left.max(f64::from(frame.left)), top.max(f64::from(frame.top)));
        let (right, bottom) = (right.min(f64::from(frame.right)), bottom.min(f64::from(frame.bottom)));
        if right - left < 1.0 || bottom - top < 1.0 {
            return Err(out_of_view());
        }
        // In an app whose hit test names only its empty layer, an element
        // scrolled out of its container still has bounds inside the window:
        // drawn there, the annotation would mark whatever shows instead.
        let (cx, cy) = ((left + right) / 2.0, (top + bottom) / 2.0);
        if let Ok(walker) = self.automation.get_raw_view_walker()
            && let Ok(hit) = self.automation.element_from_point(UIPoint::new(cx.round() as i32, cy.round() as i32))
            && Self::hit_is_empty_layer(&walker, &hit, bounds_of(hit.get_bounding_rectangle()), window)
            && self.check_unclipped(id, &element, cx, cy).is_err()
        {
            return Err(out_of_view());
        }
        // UI Automation elements are free-threaded proxies in this process's
        // multithreaded apartment, so the watcher thread may ask this one
        // where it is.
        struct Followed(UIElement);
        unsafe impl Send for Followed {}
        let followed = Followed(element);
        let follow: super::Follow = Box::new(move || {
            let followed = &followed;
            let (l, t, r, b) = edges(&followed.0)?;
            // Clipped the same way, so a window edge does not read as movement.
            Some((l.max(f64::from(frame.left)), t.max(f64::from(frame.top)), r.min(f64::from(frame.right)), b.min(f64::from(frame.bottom))))
        });
        Ok(super::ElementPlace { rect: (left, top, right, bottom), window: Some(window.0 as isize), follow: Some(follow) })
    }

    fn element_rects(&mut self) -> Vec<(f64, f64, f64, f64)> {
        // As the read found them: no call into the app.
        self.controls
            .iter()
            .map(|bounds| (bounds.x, bounds.y, bounds.x + bounds.width, bounds.y + bounds.height))
            .collect()
    }

    fn on_debugging_bar(&mut self, target: Point) -> bool {
        let element = match target {
            Point::Element(id) => match self.resolve(id) {
                Ok(Target::Element { element, .. }) => element,
                _ => return false,
            },
            Point::Screen(x, y) => {
                let Ok(element) = self.automation.element_from_point(UIPoint::new(x.round() as i32, y.round() as i32)) else {
                    return false;
                };
                element
            }
        };
        let Ok(walker) = self.automation.get_raw_view_walker() else { return false };
        let mut at = Some(element);
        for _ in 0..8 {
            let Some(here) = at else { return false };
            if here.get_classname().is_ok_and(|class| is_browser_bar(&class))
                && here.get_control_type().is_ok_and(|kind| kind == ControlType::Window)
            {
                // Chrome has other bars, and the person may want those closed.
                let Ok(all) = self.automation.create_true_condition() else { return false };
                return here
                    .find_all(TreeScope::Descendants, &all)
                    .is_ok_and(|parts| parts.iter().any(|part| part.get_name().is_ok_and(|name| outline::says_debugging(&name))));
            }
            at = walker.get_parent(&here).ok();
        }
        false
    }

    fn locate_bounds(&mut self, target: Point) -> Option<(f64, f64, f64, f64)> {
        let Point::Element(id) = target else { return None };
        let Ok(Target::Element { element, .. }) = self.resolve(id) else { return None };
        let rect = element.get_bounding_rectangle().ok()?;
        (rect.get_right() > rect.get_left() && rect.get_bottom() > rect.get_top()).then(|| {
            (
                f64::from(rect.get_left()),
                f64::from(rect.get_top()),
                f64::from(rect.get_right()),
                f64::from(rect.get_bottom()),
            )
        })
    }

    fn hover(&mut self, target: Point) -> Result<String> {
        let (x, y) = self.point_coordinates(target)?;
        AgentCursor::shared().show(x, y);
        // A posted WM_MOUSEMOVE lets hover-revealed controls (menus, toolbars,
        // tooltips) react without moving the user's cursor.
        if !identity::remote_control() && Self::background_hover(x, y) {
            return Ok(format!(
                "hovering at ({x:.0}, {y:.0}) in background — call get_app_state or screenshot to see what appeared"
            ));
        }
        Self::jump_cursor(x, y)?;
        Ok(format!(
            "hovering at ({x:.0}, {y:.0}) via cursor — call get_app_state or screenshot to see what appeared"
        ))
    }

    fn drag(&mut self, from: Point, to: Point) -> Result<String> {
        let (from_x, from_y) = self.point_coordinates(from)?;
        let (to_x, to_y) = self.point_coordinates(to)?;
        self.aim_keys_at(to_x, to_y);
        AgentCursor::shared().show(from_x, from_y);
        if !identity::remote_control() && Self::background_drag((from_x, from_y), (to_x, to_y)) {
            AgentCursor::shared().press(to_x, to_y);
            return Ok(format!(
                "dragged ({from_x:.0}, {from_y:.0}) → ({to_x:.0}, {to_y:.0}) in background"
            ));
        }
        // Everything else (Chromium, WPF, UWP, drags between windows) only
        // responds to real mouse input, which moves the user's pointer.
        // Fly overlay to the end before the real drag starts (button still up).
        AgentCursor::shared().press(to_x, to_y);
        Self::cursor_drag((from_x, from_y), (to_x, to_y))
            .map_err(|error| DesktopError::new(format!("drag failed: {error}")))?;
        // The pointer was put there before the drag, which may have moved
        // the window it was put on.
        AgentCursor::shared().retie();
        Ok(format!(
            "dragged ({from_x:.0}, {from_y:.0}) → ({to_x:.0}, {to_y:.0}) via cursor"
        ))
    }

    fn click_with(&mut self, target: Point, click_count: u32, button: Button, mods: Mods) -> Result<String> {
        let (x, y) = self.point_coordinates(target)?;
        self.aim_keys_at(x, y);
        AgentCursor::shared().press(x, y);
        let what = match target {
            Point::Element(id) => format!("e{id}"),
            Point::Screen(..) => format!("at ({x:.0}, {y:.0})"),
        };
        let extras = format!("{}{}", count_suffix(click_count), describe_extras(button, mods));
        // Held keys go into the target thread's key state (with_thread_mods);
        // double clicks need real input.
        if !identity::remote_control()
            && click_count <= 1
            && Self::background_button(x, y, button, mods)
        {
            return Ok(format!("clicked {what} in background{extras}"));
        }
        let borrowed = Self::borrow_pointer();
        Self::jump_cursor(x, y)?;
        let (down, up) = match button {
            Button::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
            Button::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
            Button::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        };
        let clicked = Self::with_held_mods(mods, || {
            for _ in 0..click_count.max(1) {
                Self::mouse_button(down)?;
                Self::mouse_button(up)?;
            }
            Ok(())
        });
        let back = Self::return_pointer(borrowed);
        clicked?;
        Ok(format!("clicked {what} via cursor{extras}{back}"))
    }

    fn drag_with(&mut self, from: Point, to: Point, mods: Mods) -> Result<String> {
        if mods.is_empty() {
            return self.drag(from, to);
        }
        let (from_x, from_y) = self.point_coordinates(from)?;
        let (to_x, to_y) = self.point_coordinates(to)?;
        self.aim_keys_at(to_x, to_y);
        let extras = describe_extras(Button::Left, mods);
        AgentCursor::shared().show(from_x, from_y);
        if !identity::remote_control()
            && Self::background_drag_with((from_x, from_y), (to_x, to_y), mods)
        {
            AgentCursor::shared().press(to_x, to_y);
            return Ok(format!("dragged ({from_x:.0}, {from_y:.0}) → ({to_x:.0}, {to_y:.0}) in background{extras}"));
        }
        AgentCursor::shared().press(to_x, to_y);
        Self::with_held_mods(mods, || Self::cursor_drag((from_x, from_y), (to_x, to_y)))
            .map_err(|error| DesktopError::new(format!("drag failed: {error}")))?;
        AgentCursor::shared().retie();
        Ok(format!("dragged ({from_x:.0}, {from_y:.0}) → ({to_x:.0}, {to_y:.0}) via cursor{extras}"))
    }

    fn scroll_with(&mut self, direction: ScrollDirection, amount: i32, element: Option<u32>, mods: Mods) -> Result<String> {
        if mods.is_empty() {
            return self.scroll(direction, amount, element);
        }
        let (horizontal, vertical) = direction.deltas(amount);
        let label = format!("scrolled {direction:?} by {amount}").to_lowercase();
        let extras = describe_extras(Button::Left, mods);
        let wheel = || -> Result<()> {
            if horizontal != 0 {
                Self::scroll_wheel(true, horizontal)?;
            }
            if vertical != 0 {
                Self::scroll_wheel(false, vertical)?;
            }
            Ok(())
        };
        if let Some(id) = element {
            let resolved = self.resolve(id)?;
            let (x, y) = self.target_point(id, &resolved)?;
            AgentCursor::shared().show(x, y);
            if !identity::remote_control() && Self::post_wheel_with(x, y, horizontal, vertical, mods) {
                AgentCursor::shared().scrolled(None, true);
                return Ok(format!("{label} in background{extras}"));
            }
            Self::jump_cursor(x, y)?;
            Self::with_held_mods(mods, wheel)?;
            AgentCursor::shared().scrolled(None, true);
            return Ok(format!("{label} via cursor{extras}"));
        }
        Self::with_held_mods(mods, wheel)?;
        AgentCursor::shared().scrolled(Self::window_under_cursor(), false);
        Ok(format!("{label} at the pointer{extras}"))
    }

    fn perform_action(&mut self, id: u32, action: ElementAction) -> Result<String> {
        let Target::Element { element, window, .. } = self.resolve(id)? else {
            return Err(outline::ocr_id_error(id));
        };
        self.aim_keys(window);
        let role = element.get_control_type().map(|control| format!("{control:?}")).unwrap_or_default();
        let name = element.get_name().unwrap_or_default();
        // A WPF or WinUI expander lists its header as a toggle button; the
        // expand and collapse pattern is on the expander that holds it.
        let expander = self.expand_collapse_owner(&element);
        let unsupported = || {
            let mut supported = Self::supported_actions(&element);
            if expander.is_some() && !supported.contains(&ElementAction::Expand) {
                supported.extend([ElementAction::Expand, ElementAction::Collapse]);
            }
            unsupported_action(action, id, &role, &name, &supported)
        };
        let failed = |error: uiautomation::Error| DesktopError::new(format!("{} e{id} failed: {error}", action.name()));
        let done = |detail: String| format!("{} e{id}{detail}", action.past());
        match action {
            ElementAction::Press => {
                if let Ok(invoke) = element.get_pattern::<UIInvokePattern>() {
                    invoke.invoke().map_err(failed)?;
                } else if let Ok(toggle) = element.get_pattern::<UITogglePattern>() {
                    toggle.toggle().map_err(failed)?;
                } else if let Ok(item) = element.get_pattern::<UISelectionItemPattern>() {
                    item.select().map_err(failed)?;
                } else {
                    return Err(unsupported());
                }
                Ok(done(String::new()))
            }
            ElementAction::Toggle => {
                let toggle = element.get_pattern::<UITogglePattern>().map_err(|_| unsupported())?;
                toggle.toggle().map_err(failed)?;
                let now = toggle.get_toggle_state().map(|state| format!(" (now {})", format!("{state:?}").to_lowercase()));
                Ok(done(now.unwrap_or_default()))
            }
            ElementAction::Expand | ElementAction::Collapse => {
                let pattern = expander.as_ref().ok_or_else(unsupported)?;
                let want = if action == ElementAction::Expand { "Expanded" } else { "Collapsed" };
                if pattern.get_state().map(|state| format!("{state:?}")).is_ok_and(|state| state == want) {
                    return Ok(format!("e{id} is already {}", want.to_lowercase()));
                }
                if action == ElementAction::Expand { pattern.expand() } else { pattern.collapse() }.map_err(failed)?;
                Ok(done(String::new()))
            }
            ElementAction::Select => {
                element.get_pattern::<UISelectionItemPattern>().map_err(|_| unsupported())?.select().map_err(failed)?;
                Ok(done(String::new()))
            }
            ElementAction::ScrollIntoView => {
                element.get_pattern::<UIScrollItemPattern>().map_err(|_| unsupported())?.scroll_into_view().map_err(failed)?;
                Ok(done(String::new()))
            }
            ElementAction::Increment | ElementAction::Decrement if element.get_pattern::<UIRangeValuePattern>().is_err() => {
                let (control, vertical) = Self::stepper_window(&element).ok_or_else(unsupported)?;
                // VK_RIGHT/VK_LEFT, or VK_UP/VK_DOWN for a spinner.
                let key: usize = match (action == ElementAction::Increment, vertical) {
                    (true, false) => 0x27,
                    (false, false) => 0x25,
                    (true, true) => 0x26,
                    (false, true) => 0x28,
                };
                let sent = Self::send_now(control, 0x0100 /* WM_KEYDOWN */, key, LPARAM(1))
                    && Self::send_now(control, 0x0101 /* WM_KEYUP */, key, LPARAM((1 | (0xC000_0000u32 as i64)) as isize));
                if !sent {
                    return Err(DesktopError::new(format!("{} e{id} failed: its window did not take the key", action.name())));
                }
                let now = element.get_pattern::<UIValuePattern>().and_then(|value| value.get_value()).ok();
                Ok(done(now.filter(|now| !now.is_empty()).map(|now| format!(" (now {now})")).unwrap_or_default()))
            }
            ElementAction::Increment | ElementAction::Decrement => {
                let range = element.get_pattern::<UIRangeValuePattern>().map_err(|_| unsupported())?;
                let value = range.get_value().map_err(failed)?;
                let step = [range.get_small_change().unwrap_or(0.0), range.get_large_change().unwrap_or(0.0), 1.0]
                    .into_iter()
                    .find(|step| step.is_finite() && *step > 0.0)
                    .unwrap_or(1.0);
                let target = if action == ElementAction::Increment { value + step } else { value - step };
                let low = range.get_minimum().unwrap_or(f64::MIN);
                let high = range.get_maximum().unwrap_or(f64::MAX);
                let target = target.clamp(low.min(high), high.max(low));
                range.set_value(target).map_err(failed)?;
                let now = range.get_value().unwrap_or(target);
                Ok(done(format!(" to {}", trim_number(now))))
            }
            ElementAction::Raise => {
                crate::policy::check_foreground("bring a window to the front")?;
                if !bring_forward(window) {
                    return Err(DesktopError::new(format!("could not bring the window of e{id} forward")));
                }
                Ok(done(String::new()))
            }
            ElementAction::ShowMenu => Err(DesktopError::new(format!(
                "show_menu has no UI Automation equivalent on Windows — use right_click on e{id}"
            ))),
            ElementAction::Confirm | ElementAction::Cancel => Err(unsupported()),
        }
    }

    fn invoke_menu(&mut self, app: &str, path: &[String]) -> Result<String> {
        let pid = apps::resolve_pid(app)?;
        let bars = self.control_condition(ControlType::MenuBar)?;
        // A classic window has two menu bars: its title bar's system menu and
        // the app's own. Only the app's counts.
        let bar = Self::app_windows(app, pid).into_iter().find_map(|window| {
            let root = self.automation.element_from_handle(Handle::from(window.0 as isize)).ok()?;
            root.find_all(TreeScope::Descendants, &bars)
                .ok()?
                .into_iter()
                .find(|bar| !bar.get_name().unwrap_or_default().to_lowercase().contains("system"))
                .map(|bar| (window, bar))
        });
        if let Some((window, _)) = &bar {
            self.aim_keys(*window);
        }
        let mut container = bar.map(|(_, bar)| bar).ok_or_else(|| {
            DesktopError::new(format!(
                "{app} exposes no menu bar to UI Automation — use press_key with the item's keyboard shortcut, or click it"
            ))
        })?;
        let close = |opened: &[UIElement]| {
            for item in opened.iter().rev() {
                if let Ok(pattern) = item.get_pattern::<UIExpandCollapsePattern>() {
                    let _ = pattern.collapse();
                }
            }
        };
        let mut opened: Vec<UIElement> = Vec::new();
        let mut seen: Vec<Vec<i32>> = Vec::new();
        for (index, wanted) in path.iter().enumerate() {
            let items = self.menu_items_under(&container);
            let names: Vec<String> = items.iter().map(|item| item.get_name().unwrap_or_default()).collect();
            let Some(at) = names.iter().position(|name| menu_matches(name, wanted)) else {
                close(&opened);
                return Err(menu_missing(wanted, index.checked_sub(1).map(|parent| path[parent].as_str()), &names));
            };
            let item = items[at].clone();
            if !item.is_enabled().unwrap_or(true) {
                close(&opened);
                return Err(DesktopError::new(format!(
                    "\"{}\" is disabled right now — nothing was chosen",
                    names[at]
                )));
            }
            if index + 1 == path.len() {
                let chosen = if let Ok(invoke) = item.get_pattern::<UIInvokePattern>() {
                    invoke.invoke().is_ok()
                } else if let Ok(toggle) = item.get_pattern::<UITogglePattern>() {
                    toggle.toggle().is_ok()
                } else if let Ok(pattern) = item.get_pattern::<UIExpandCollapsePattern>() {
                    pattern.expand().is_ok()
                } else {
                    false
                };
                if !chosen {
                    close(&opened);
                    return Err(DesktopError::new(format!("\"{}\" could not be chosen", names[at])));
                }
                return Ok(format!("chose {}", menu_trail(path)));
            }
            let expanded = item.get_pattern::<UIExpandCollapsePattern>().and_then(|pattern| pattern.expand()).is_ok()
                || item.get_pattern::<UIInvokePattern>().and_then(|pattern| pattern.invoke()).is_ok();
            if !expanded {
                close(&opened);
                return Err(DesktopError::new(format!("\"{}\" did not open its menu", names[at])));
            }
            opened.push(item.clone());
            if let Ok(id) = container.get_runtime_id() {
                seen.push(id);
            }
            container = match self.submenu_of(&item, pid, &names[at], &seen) {
                Some(menu) => menu,
                None => {
                    close(&opened);
                    return Err(DesktopError::new(format!("\"{}\" opened no menu that could be read", names[at])));
                }
            };
        }
        Err(DesktopError::new("path is empty"))
    }

    fn type_text(&mut self, text: &str, element: Option<u32>) -> Result<String> {
        // Remote control types into whatever the viewer has focused: they
        // just clicked there, and nobody else is at this keyboard.
        if identity::remote_control() {
            let mut named = None;
            if let Some(id) = element
                && let Target::Element { element: target, .. } = self.resolve(id)?
            {
                if Self::refuses_secure_input(&target) {
                    let _ = target.set_focus();
                    return Ok(super::secure_field_handback(id));
                }
                let _ = target.set_focus();
                named = Some(target);
            }
            let focused = named.is_none();
            let field = named.or_else(|| self.typing_field());
            if focused && Self::refuses_focused_field(field.as_ref()) {
                return Ok(super::secure_field_refusal());
            }
            let before = field.as_ref().and_then(read_field);
            settle_focused();
            send_paced(text, field.as_ref(), before.as_deref())?;
            let check = await_typed(field.as_ref(), text, before.as_deref(), typing_settle(text), false);
            return Ok(typed::describe_typed(text.chars().count(), "", &check));
        }

        // Keystrokes only reach the foreground window, and that is usually the
        // one the user is typing in. So: wait for a pause in their typing,
        // bring the target forward, type in one uninterrupted burst, and hand
        // the foreground straight back.
        super::user_keys::wait_for_pause();
        let previous = unsafe { GetForegroundWindow() };
        let mut window = if element.is_none() { self.key_window()? } else { None };
        // The element the agent named is the field to check, not whatever
        // ends up focused: keys that land in another window must not read as
        // having reached it.
        let mut named = None;
        if let Some(id) = element {
            match self.resolve(id)? {
                // OCR text has no focus to take: click it, as a person would.
                ocr @ Target::Ocr { .. } => {
                    let (x, y) = self.target_point(id, &ocr)?;
                    self.click(Point::Screen(x, y), 1)?;
                    std::thread::sleep(std::time::Duration::from_millis(60));
                    window = self.key_window()?;
                }
                Target::Element { element: target, window: owner, minimized } => {
                    // Focusing a control in a window behind the user's can
                    // bring that window forward on its own.
                    if owner != previous && !minimized {
                        crate::policy::check_foreground("type into a window that is not in front, which has to be brought forward for the keystrokes")?;
                    }
                    if Self::refuses_secure_input(&target) {
                        let _ = target.set_focus();
                        return Ok(super::secure_field_handback(id));
                    }
                    // Keystrokes go to the foreground window, which a
                    // minimized one is not.
                    if minimized {
                        return Err(outline::minimized_error(id));
                    }
                    target
                        .set_focus()
                        .map_err(|error| DesktopError::new(format!("could not focus e{id}: {error}")))?;
                    self.aim_keys(owner);
                    window = Some(owner);
                    named = Some(target);
                }
            }
        }
        let lent = self.borrow_foreground(window, previous)?;
        let receiving = unsafe { GetForegroundWindow() };
        // Where the keys will land, read before and after: the system taking
        // the keystrokes is not the app having handled them (#47).
        let focused = named.is_none();
        let field = named.or_else(|| self.typing_field());
        // The usual way to fill a form is to click a field, then type: a
        // password field reached that way is refused as one named by its id.
        if focused && Self::refuses_focused_field(field.as_ref()) {
            if let Some(lent) = lent {
                self.return_loan(lent, 0);
            }
            return Ok(super::secure_field_refusal());
        }
        let before = field.as_ref().and_then(read_field);
        if lent.is_none() {
            // No window was brought forward, so nothing waited for the focus
            // just set to be handled before the keys arrive.
            settle_focused();
        }
        // A run at a time, each routed and shown in the field before the
        // next (see send_paced). Keep the target in front until every key has
        // been routed (the tail still being routed would go to the user's
        // window), then until its field holds the text: an app that loses the
        // foreground can drop keys it has not handled yet.
        let mut owner = 0u32;
        unsafe { GetWindowThreadProcessId(receiving, Some(&mut owner)) };
        // An app whose fields never follow what is typed is not watched run
        // by run, nor for long afterwards.
        let unfollowed = self.unfollowed.contains(&owner);
        let sent = send_paced(text, field.as_ref().filter(|_| !unfollowed), before.as_deref());
        let check = match &sent {
            Ok(()) => await_typed(field.as_ref(), text, before.as_deref(), typing_settle(text), unfollowed),
            Err(_) => typed::TypedCheck::Unverified("not sent"),
        };
        match &check {
            typed::TypedCheck::Unverified(why) if *why == typed::NEVER_CHANGED => {
                self.unfollowed.insert(owner);
            }
            typed::TypedCheck::Verified | typed::TypedCheck::Completed { .. } => {
                self.unfollowed.remove(&owner);
            }
            _ => {}
        }
        if let Some(lent) = lent {
            // await_typed already waited out the settle, or saw the text arrive.
            self.return_loan(lent, 0);
        }
        sent?;
        Ok(typed::describe_typed(text.chars().count(), &describe_window(receiving), &check))
    }

    fn press_key(&mut self, key: &str, modifiers: &[String]) -> Result<String> {
        self.press_key_repeat(key, modifiers, 1, &mut || true)
    }

    /// Every press within one loan of the foreground: bringing the target
    /// forward and handing it back costs over 100 ms, and paying it per press
    /// made `repeat` slow and flickered the user's window.
    fn press_key_repeat(
        &mut self,
        key: &str,
        modifiers: &[String],
        repeat: u32,
        between: &mut dyn FnMut() -> bool,
    ) -> Result<String> {
        let plan = key_plan(key, modifiers, layout_vk)?;
        let press_all = |between: &mut dyn FnMut() -> bool| -> (Result<()>, u64) {
            let mut events = 0u64;
            for at in 0..repeat.max(1) {
                if at > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                    if !between() {
                        break;
                    }
                }
                match send_key_plan(&plan) {
                    Ok(count) => events += count as u64,
                    Err(error) => return (Err(error), events),
                }
            }
            (Ok(()), events)
        };
        let combo = if modifiers.is_empty() { key.to_string() } else { format!("{}+{key}", modifiers.join("+")) };
        if for_the_system(&plan) && !identity::remote_control() {
            // It goes to no window, so none is brought forward for it. Sent
            // through the window the agent last typed in, Win+D was refused
            // once that had closed, and otherwise changed the order of the
            // windows, so that a second one did not bring them back.
            crate::policy::check_foreground(&format!("press {combo}, which changes what is in front"))?;
            super::user_keys::wait_for_pause();
            press_all(between).0?;
            return Ok(format!("pressed {combo}, a shortcut Windows itself answers"));
        }
        let receiving = if identity::remote_control() {
            press_all(between).0?;
            unsafe { GetForegroundWindow() }
        } else {
            super::user_keys::wait_for_pause();
            let window = self.key_window()?;
            let previous = unsafe { GetForegroundWindow() };
            let lent = self.borrow_foreground(window, previous)?;
            let receiving = unsafe { GetForegroundWindow() };
            let mark = super::user_keys::agent_keys_mark();
            let (sent, events) = press_all(between);
            if let Some(lent) = lent {
                // Once the hook has seen every key routed, they are in the
                // target's queue: a short pause lets it start on them, rather
                // than the fixed one a press without the hook still waits.
                let routed = mark.is_some_and(|mark| {
                    super::user_keys::wait_routed(mark, events, std::time::Duration::from_millis(500))
                });
                if routed {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
                self.return_loan(lent, if routed { 0 } else { repeat.max(1) as usize });
            }
            sent?;
            receiving
        };
        Ok(format!("pressed {combo} in {}", describe_window(receiving)))
    }

    fn scroll(
        &mut self,
        direction: ScrollDirection,
        amount: i32,
        element: Option<u32>,
    ) -> Result<String> {
        let (horizontal, vertical) = direction.deltas(amount);
        let label = format!("scrolled {direction:?} by {amount}").to_lowercase();
        if let Some(id) = element {
            let resolved = self.resolve(id)?;
            // Neither of these touches the user's cursor: the control's own
            // ScrollPattern first (which works in a minimized window too), then
            // wheel messages posted to its window. ScrollPattern needs no
            // point, so it is tried before the hit test that finding one takes.
            if !identity::remote_control()
                && let Target::Element { element: target, window, minimized } = &resolved
                && self.uia_scroll(target, horizontal, vertical)
            {
                // The pointer shows where the scrolling was done, then goes:
                // what is under it there is no longer what was.
                if !minimized && let Ok((x, y)) = Self::center(target) {
                    self.aim_pointer(id, target, *window, x, y);
                    AgentCursor::shared().glide(x, y);
                    AgentCursor::shared().scrolled(None, true);
                } else {
                    AgentCursor::shared().scrolled(Some(window.0 as isize), false);
                }
                return Ok(format!("{label} in background (UI Automation)"));
            }
            let point = self.target_point(id, &resolved);
            if let Ok((x, y)) = point {
                AgentCursor::shared().show(x, y);
            }
            if !identity::remote_control()
                && let Ok((x, y)) = point
                && Self::post_wheel(x, y, horizontal, vertical)
            {
                AgentCursor::shared().scrolled(None, true);
                return Ok(format!("{label} in background"));
            }
            let (x, y) = point?;
            return Self::wheel_with_pointer(x, y, horizontal, vertical).map(|back| format!("{label} via cursor{back}"));
        }
        // No element: scroll whatever is under the pointer where it already is.
        if horizontal != 0 {
            Self::scroll_wheel(true, horizontal)?;
        }
        if vertical != 0 {
            Self::scroll_wheel(false, vertical)?;
        }
        AgentCursor::shared().scrolled(Self::window_under_cursor(), false);
        Ok(format!("{label} at the pointer"))
    }

    fn scroll_at(&mut self, x: f64, y: f64, direction: ScrollDirection, amount: i32) -> Option<Result<String>> {
        // The remote viewer's own pointer was already put there.
        if identity::remote_control() {
            return None;
        }
        let (horizontal, vertical) = direction.deltas(amount);
        let label = format!("scrolled {direction:?} by {amount} at ({x:.0}, {y:.0})").to_lowercase();
        Some(check_display_point(x, y).and_then(|()| {
            AgentCursor::shared().show(x, y);
            if Self::post_wheel(x, y, horizontal, vertical) {
                AgentCursor::shared().scrolled(None, true);
                return Ok(format!("{label} in background"));
            }
            Self::wheel_with_pointer(x, y, horizontal, vertical).map(|back| format!("{label} via cursor{back}"))
        }))
    }

    fn set_value(&mut self, element: u32, value: &str) -> Result<String> {
        let Target::Element { element: target, window, .. } = self.resolve(element)? else {
            return Err(outline::ocr_id_error(element));
        };
        if Self::refuses_secure_input(&target) {
            let _ = target.set_focus();
            return Ok(super::secure_field_handback(element));
        }
        let pattern = target.get_pattern::<UIValuePattern>().map_err(|_| {
            DesktopError::new(format!(
                "e{element} does not accept a value directly — click it and use type_text"
            ))
        })?;
        // Return, or whatever keys follow, belongs to the field just set.
        self.aim_keys(window);
        self.without_taking_foreground(window, || pattern.set_value(value))
            .map_err(|error| DesktopError::new(format!("could not set e{element}: {error}")))?;
        // The pattern accepting the value is not the app keeping it: read it
        // back, a few times, since some controls apply it a moment later.
        let check = if target.is_password().unwrap_or(true) {
            typed::SetCheck::Unverified("a password field is not read back")
        } else {
            let start = std::time::Instant::now();
            loop {
                let check = typed::check_set(value, read_field(&target).as_deref());
                if !matches!(check, typed::SetCheck::Mismatch { .. })
                    || start.elapsed() >= std::time::Duration::from_millis(300)
                {
                    break check;
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
        };
        Ok(format!("set e{element} to \"{}\"{}", truncate(value, 80), typed::describe_set(&check)))
    }

    fn select_text(&mut self, element: u32, start: usize, length: Option<usize>) -> Result<String> {
        let Target::Element { element: target, window, .. } = self.resolve(element)? else {
            return Err(outline::ocr_id_error(element));
        };
        let pattern = target.get_pattern::<UITextPattern>().map_err(|_| {
            DesktopError::new(format!("e{element} does not expose selectable text"))
        })?;
        // type_text that replaces the selection has to reach this window.
        self.aim_keys(window);
        let document = pattern
            .get_document_range()
            .map_err(|error| DesktopError::new(format!("could not read e{element}: {error}")))?;
        let text = document.get_text(-1).map_err(|error| {
            DesktopError::new(format!("could not read e{element}: {error}"))
        })?;
        let total = text.chars().count();
        let start = start.min(total);
        let end = length.map_or(total, |count| (start + count).min(total));

        let range = document.clone();
        range
            .move_endpoint_by_unit(
                uiautomation::types::TextPatternRangeEndpoint::Start,
                uiautomation::types::TextUnit::Character,
                start as i32,
            )
            .and_then(|_| {
                range.move_endpoint_by_unit(
                    uiautomation::types::TextPatternRangeEndpoint::End,
                    uiautomation::types::TextUnit::Character,
                    -((total - end) as i32),
                )
            })
            .and_then(|_| range.select())
            .map_err(|error| DesktopError::new(format!("could not select in e{element}: {error}")))?;
        Ok(format!("selected {} characters in e{element}", end - start))
    }
}

/// Real pointer and keyboard input with no UI Automation, for the secure
/// desktop helper (secure_desktop.rs): UIA cannot reach the Winlogon desktop,
/// and a remote viewer aims at pixels anyway.
pub(crate) mod raw {
    use super::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::{MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP};

    pub(crate) fn hover(x: f64, y: f64) -> Result<String> {
        check_display_point(x, y)?;
        WindowsDesktop::jump_cursor(x, y)?;
        Ok(format!("hovering at ({x:.0}, {y:.0})"))
    }

    pub(crate) fn click(x: f64, y: f64, count: u32, right: bool) -> Result<String> {
        check_display_point(x, y)?;
        WindowsDesktop::jump_cursor(x, y)?;
        let (down, up) = if right {
            (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
        } else {
            (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
        };
        for _ in 0..count.max(1) {
            WindowsDesktop::mouse_button(down)?;
            WindowsDesktop::mouse_button(up)?;
        }
        Ok(format!("{} at ({x:.0}, {y:.0})", if right { "right-clicked" } else { "clicked" }))
    }

    pub(crate) fn drag(from: (f64, f64), to: (f64, f64)) -> Result<String> {
        check_display_point(from.0, from.1)?;
        check_display_point(to.0, to.1)?;
        WindowsDesktop::cursor_drag(from, to)?;
        Ok(format!("dragged ({:.0}, {:.0}) → ({:.0}, {:.0})", from.0, from.1, to.0, to.1))
    }

    pub(crate) fn scroll(at: Option<(f64, f64)>, direction: ScrollDirection, amount: i32) -> Result<String> {
        if let Some((x, y)) = at {
            check_display_point(x, y)?;
            WindowsDesktop::jump_cursor(x, y)?;
        }
        let (horizontal, vertical) = direction.deltas(amount);
        if horizontal != 0 {
            WindowsDesktop::scroll_wheel(true, horizontal)?;
        }
        if vertical != 0 {
            WindowsDesktop::scroll_wheel(false, vertical)?;
        }
        Ok(format!("scrolled {direction:?} by {amount}").to_lowercase())
    }

    pub(crate) fn press_key(key: &str, modifiers: &[String]) -> Result<String> {
        send_key_plan(&key_plan(key, modifiers, layout_vk)?)?;
        Ok(if modifiers.is_empty() { format!("pressed {key}") } else { format!("pressed {}+{key}", modifiers.join("+")) })
    }

    pub(crate) fn type_text(text: &str) -> Result<String> {
        send_inputs(&text_inputs(text))?;
        Ok(format!("typed {} characters", text.chars().count()))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        KeyPlan, Stroke, is_app_control, key_plan, on_display, point_in_rect, popup_takes_keys, scale_point, text_inputs,
        text_runs, truncate,
    };
    use windows::Win32::Foundation::{POINT, RECT};

    // Ctrl+F opened a Find window, and the words to find went to the document.
    #[test]
    fn keys_follow_a_dialog_opened_since_the_window_was_chosen() {
        assert!(popup_takes_keys(9, None, true), "opened since");
        assert!(popup_takes_keys(9, Some(4), true), "another one was open before");
        assert!(!popup_takes_keys(9, Some(9), true), "the agent acted in the window with it open");
        assert!(popup_takes_keys(9, Some(9), false), "a modal dialog: the window itself takes no keys");
    }

    // #32: the Docs input parked far above its window is not a click target.
    #[test]
    fn a_centre_outside_the_window_or_every_display_is_not_clickable() {
        let window = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        assert!(point_in_rect(592.0, 400.0, &window));
        assert!(!point_in_rect(592.0, -9850.0, &window));
        assert!(!point_in_rect(1920.0, 10.0, &window), "the right edge is outside");
        assert!(!on_display(592.0, -9850.0));
    }

    // #31: a DPI-unaware window at 125% reads physical (600, 550) as (480, 440).
    #[test]
    fn posted_points_follow_the_target_windows_dpi() {
        let scaled = scale_point(POINT { x: 600, y: 550 }, 96, 120);
        assert_eq!((scaled.x, scaled.y), (480, 440));
        let same = scale_point(POINT { x: 600, y: 550 }, 120, 120);
        assert_eq!((same.x, same.y), (600, 550), "a per-monitor aware window takes physical pixels");
        let unknown = scale_point(POINT { x: 7, y: 9 }, 0, 120);
        assert_eq!((unknown.x, unknown.y), (7, 9));
    }

    #[test]
    fn text_inputs_are_literal_and_break_lines_with_return() {
        let keys: Vec<(u16, u16, bool)> = text_inputs("f(x){}\r\nok\tz")
            .iter()
            .map(|input| {
                let ki = unsafe { input.Anonymous.ki };
                (ki.wVk.0, ki.wScan, ki.dwFlags.0 & 0x0004 != 0)
            })
            .collect();
        // Braces and parentheses go out as themselves, not as key markup.
        let typed: String = keys
            .iter()
            .filter(|(vk, _, unicode)| *unicode && *vk == 0)
            .step_by(2)
            .map(|(_, unit, _)| char::from_u32(u32::from(*unit)).unwrap())
            .collect();
        assert_eq!(typed, "f(x){}okz");
        // "\r\n" is a single Return, and the tab is the Tab key.
        let named: Vec<u16> = keys.iter().filter(|(vk, ..)| *vk != 0).map(|(vk, ..)| *vk).collect();
        assert_eq!(named, vec![0x0D, 0x0D, 0x09, 0x09]);
        assert_eq!(keys.len(), 2 * 9 + 4);
    }

    // Measured on Windows 11 Notepad (RichEditD2DPT): 'a', WM_CHAR 0x0D, 'b'
    // left "ab" on line 1; with the Return key instead, "b" was on line 2.
    #[test]
    fn a_line_break_is_a_character_in_an_edit_and_the_return_key_in_a_richedit() {
        use super::{char_units, edit_messages};
        assert_eq!(char_units("1\r\n2\n"), [0x31, 0x0D, 0x32, 0x0D]);
        assert_eq!(edit_messages(0x31, true), [(0x0102, 0x31, 1)]);
        assert_eq!(edit_messages(0x0D, false), [(0x0102, 0x0D, 1)], "an Edit inserts the break on WM_CHAR");
        let rich = edit_messages(0x0D, true);
        assert_eq!(rich.len(), 2);
        assert_eq!((rich[0].0, rich[0].1), (0x0100, 0x0D), "WM_KEYDOWN VK_RETURN");
        assert_eq!((rich[1].0, rich[1].1), (0x0101, 0x0D), "WM_KEYUP VK_RETURN");
        assert_eq!(rich[1].2 as u32 >> 30, 0b11, "the key-up carries the previous-state and transition bits");
    }

    #[test]
    fn typing_runs_keep_characters_and_line_breaks_whole() {
        assert_eq!(text_runs("Benchmark munim fastest", 12), vec!["Benchmark mu", "nim fastest"]);
        assert!(text_runs("", 12).is_empty());
        // An emoji is two UTF-16 units and stays in one run.
        assert_eq!(text_runs("ab😀cd", 3), vec!["ab😀", "cd"]);
        // "\r\n" is one Return and is never split across runs.
        assert_eq!(text_runs("ab\r\ncd", 3), vec!["ab\r\n", "cd"]);
        let text = "x".repeat(25) + "é😀\r\n";
        assert_eq!(text_runs(&text, 12).concat(), text);
        let keys: usize = text_runs(&text, 12).iter().map(|run| text_inputs(run).len()).sum();
        assert_eq!(keys, text_inputs(&text).len());
    }

    // Win+D after the app last typed in was closed: "the window the keys were
    // going to has closed, so nothing was sent".
    #[test]
    fn a_shortcut_windows_answers_itself_needs_no_window() {
        use super::for_the_system;
        let is = |key: &str, modifiers: &[&str]| for_the_system(&plan(key, modifiers));
        assert!(is("d", &["win"]) && is("M", &["win"]) && is("tab", &["cmd"]) && is("m", &["win", "shift"]));
        assert!(!is("d", &[]) && !is("d", &["ctrl"]), "the window's own");
        assert!(!is("left", &["win"]) && !is("up", &["win"]) && !is("f4", &["alt"]), "for the window in front");
    }

    /// A US layout stand-in so the tests do not depend on the machine's layout.
    fn us(character: char) -> Option<(u16, Vec<u16>)> {
        match character {
            'a'..='z' => Some((character.to_ascii_uppercase() as u16, vec![])),
            'A'..='Z' => Some((character as u16, vec![0x10])),
            '{' => Some((0xDB, vec![0x10])),
            '(' => Some((0x39, vec![0x10])),
            '/' => Some((0xBF, vec![])),
            ',' => Some((0xBC, vec![])),
            _ => None,
        }
    }

    fn plan(key: &str, modifiers: &[&str]) -> KeyPlan {
        let modifiers: Vec<String> = modifiers.iter().map(|m| m.to_string()).collect();
        key_plan(key, &modifiers, us).unwrap()
    }

    #[test]
    fn cmd_is_translated_to_the_windows_key() {
        // Models trained on macOS send cmd constantly; refusing it would make
        // every save and copy fail on Windows.
        assert_eq!(plan("s", &["cmd"]).modifiers, vec![0x5B]);
        assert_eq!(plan("s", &["ctrl"]).modifiers, vec![0x11]);
        assert_eq!(plan("s", &["ctrl"]).stroke, Stroke::Vk { vk: 'S' as u16, extended: false });
    }

    #[test]
    fn navigation_keys_are_virtual_keys_not_text() {
        assert_eq!(plan("pageup", &[]).stroke, Stroke::Vk { vk: 0x21, extended: true });
        assert_eq!(plan("pagedown", &[]).stroke, Stroke::Vk { vk: 0x22, extended: true });
        assert_eq!(plan("home", &[]).stroke, Stroke::Vk { vk: 0x24, extended: true });
        assert_eq!(plan("end", &[]).stroke, Stroke::Vk { vk: 0x23, extended: true });
        assert_eq!(plan("forwarddelete", &[]).stroke, Stroke::Vk { vk: 0x2E, extended: true });
        assert_eq!(plan("return", &[]).stroke, Stroke::Vk { vk: 0x0D, extended: false });
        assert_eq!(plan("Escape", &[]).stroke, Stroke::Vk { vk: 0x1B, extended: false });
    }

    #[test]
    fn function_and_numpad_keys_map_to_their_virtual_keys() {
        assert_eq!(plan("f1", &[]).stroke, Stroke::Vk { vk: 0x70, extended: false });
        assert_eq!(plan("F12", &[]).stroke, Stroke::Vk { vk: 0x7B, extended: false });
        assert_eq!(plan("f20", &[]).stroke, Stroke::Vk { vk: 0x83, extended: false });
        assert_eq!(plan("numpad0", &[]).stroke, Stroke::Vk { vk: 0x60, extended: false });
        assert_eq!(plan("numpadenter", &[]).stroke, Stroke::Vk { vk: 0x0D, extended: true });
        assert!(key_plan("numpadequals", &[], us).is_err());
    }

    #[test]
    fn key_syntax_characters_are_sent_as_keys() {
        // `{` and `(` were markup in the old key-sequence syntax.
        let brace = plan("{", &[]);
        assert_eq!(brace.stroke, Stroke::Vk { vk: 0xDB, extended: false });
        assert_eq!(brace.modifiers, vec![0x10]);
        assert_eq!(plan("(", &["ctrl"]).modifiers, vec![0x11, 0x10]);
        assert_eq!(plan("comma", &[]).stroke, Stroke::Vk { vk: 0xBC, extended: false });
    }

    #[test]
    fn a_chord_uses_the_unshifted_letter() {
        let chord = plan("S", &["ctrl"]);
        assert_eq!(chord.modifiers, vec![0x11]);
        // Without modifiers the capital is typed with shift.
        assert_eq!(plan("S", &[]).modifiers, vec![0x10]);
    }

    #[test]
    fn characters_off_the_layout_fall_back_to_unicode_only_without_modifiers() {
        assert_eq!(plan("é", &[]).stroke, Stroke::Unicode('é'));
        assert!(key_plan("é", &["ctrl".to_string()], us).is_err());
    }

    #[test]
    fn fn_modifier_is_dropped_rather_than_breaking_the_chord() {
        assert_eq!(plan("c", &["fn", "ctrl"]).modifiers, vec![0x11]);
    }

    #[test]
    fn unrecognized_modifiers_and_keys_are_rejected() {
        let error = key_plan("c", &["ctl".to_string()], us).unwrap_err();
        assert!(error.0.contains("unsupported modifier"));
        assert!(error.0.contains("ctl"));
        assert!(key_plan("pagedwn", &[], us).is_err());
    }

    #[test]
    fn only_labelled_enabled_controls_keep_ocr_away() {
        assert!(is_app_control("Button", "Play", true));
        // Unlabelled buttons and disabled ones say nothing about the app.
        assert!(!is_app_control("Button", "  ", true));
        assert!(!is_app_control("Button", "Play", false));
        // Text inputs need no label.
        assert!(is_app_control("Edit", "", true));
        // Static text, groups and panes are not controls.
        assert!(!is_app_control("Text", "Now playing", true));
        assert!(!is_app_control("Group", "Sidebar", true));
        assert!(!is_app_control("Pane", "Main", true));
    }

    #[test]
    fn truncation_collapses_newlines_and_marks_elision() {
        assert_eq!(truncate("one\ntwo", 40), "one two");
        let long = truncate(&"x".repeat(200), 10);
        assert_eq!(long.chars().count(), 11, "10 chars plus the ellipsis");
        assert!(long.ends_with('…'));
    }
}
