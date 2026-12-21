//! Running-application discovery, shared by the Windows and Linux backends.
//!
//! Both platforms can enumerate windows through `xcap`, and a window list is
//! exactly what `list_apps` reports: an app with no window is not something the
//! model can drive, so grouping windows by pid gives the right answer on both
//! without touching Win32 or X11 directly.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use xcap::Window;

use crate::platform::{AppInfo, DesktopError, Result};

struct Group {
    name: String,
    pid: u32,
    windows: usize,
    focused: bool,
    /// The window that best identifies this instance, ranked by `title_rank`.
    title: String,
    title_rank: (bool, bool, u64),
}

fn grouped_windows() -> Result<Vec<Group>> {
    // xcap's `Window::all` enumerates via X11/`xcb` when `DISPLAY` is set — no
    // process-wide `WAYLAND_DISPLAY` mutation needed (that is UB with threads).
    // Same panic hazard as capture: xcap aborts on compositors it cannot read.
    let windows = std::panic::catch_unwind(Window::all)
        .map_err(|_| DesktopError::new("window enumeration is not supported by this display server"))?
        .map_err(|error| DesktopError::new(format!("failed to enumerate windows: {error}")))?;

    let mut groups: HashMap<u32, Group> = HashMap::new();
    for window in windows {
        let pid = window.pid().unwrap_or(0);
        if pid == 0 {
            continue;
        }
        // Some compositors report zero-sized shadow windows; they are not
        // something a model can act on and would inflate the window count.
        if window.width().unwrap_or(0) == 0 || window.height().unwrap_or(0) == 0 {
            continue;
        }

        let name = window
            .app_name()
            .ok()
            .map(|name| readable_app_name(&name))
            .filter(|name| !name.is_empty())
            .or_else(|| window.title().ok().filter(|title| !title.is_empty()))
            .unwrap_or_else(|| format!("pid {pid}"));
        let focused = window.is_focused().unwrap_or(false);
        // Two instances of one app share a name; their main window titles are
        // what tells them apart. Prefer the focused window, then the largest
        // one that is not minimized; untitled popups never win.
        let title = window.title().unwrap_or_default();
        let area = u64::from(window.width().unwrap_or(0)) * u64::from(window.height().unwrap_or(0));
        let rank = if title.trim().is_empty() {
            (false, false, 0)
        } else {
            (focused, !window.is_minimized().unwrap_or(false), area)
        };

        let group = groups.entry(pid).or_insert(Group {
            name,
            pid,
            windows: 0,
            focused: false,
            title: String::new(),
            title_rank: (false, false, 0),
        });
        group.windows += 1;
        group.focused |= focused;
        if group.title.is_empty() || rank > group.title_rank {
            group.title = title;
            group.title_rank = rank;
        }
    }

    Ok(groups.into_values().collect())
}

/// xcap names a Windows app by its executable's file description, and by the
/// executable's full path when it cannot read that, as for packaged apps under
/// `C:\Program Files\WindowsApps` (Notepad, Terminal). A path is no name to
/// ask for an app by, so keep its file name without the `.exe`.
/// An app's display name from what xcap reports (see `readable_app_name`).
pub fn readable_name(name: &str) -> String {
    readable_app_name(name)
}

fn readable_app_name(name: &str) -> String {
    let name = name.trim();
    if !name.contains(['\\', '/']) {
        return name.to_string();
    }
    let file = name.rsplit(['\\', '/']).next().unwrap_or(name);
    match file.len().checked_sub(4) {
        Some(stem) if file.is_char_boundary(stem) && file[stem..].eq_ignore_ascii_case(".exe") => file[..stem].to_string(),
        _ => file.to_string(),
    }
}

pub fn list_apps() -> Result<Vec<AppInfo>> {
    Ok(grouped_windows()
        .map(|groups| {
            groups
                .into_iter()
                .map(|group| AppInfo {
                    id: group.name.to_lowercase().replace(' ', "-"),
                    name: group.name,
                    pid: group.pid,
                    windows: group.windows,
                    frontmost: group.focused,
                    title: group.title,
                })
                .collect()
        })?)
}

/// Resolve an app query to a pid.
///
/// Accepts a literal pid, an exact name, or a unique case-insensitive substring.
/// An ambiguous substring is an error listing the candidates rather than a guess,
/// because silently driving the wrong window is worse than asking again.
pub fn resolve_pid(query: &str) -> Result<u32> {
    let query = query.trim();
    if query.is_empty() {
        return Err(DesktopError::new(
            "app query is empty — call list_apps, or pass a numeric pid",
        ));
    }
    if let Ok(pid) = query.parse::<u32>() {
        return Ok(pid);
    }
    let key = query.to_lowercase();
    if let Some(pid) = cached_pid(&key) {
        return Ok(pid);
    }
    let pid = resolve_by_enumeration(query)?;
    remember_pid(key, pid);
    Ok(pid)
}

/// How long a name stays resolved without enumerating every window again.
/// Short, so a second instance launched meanwhile soon makes the name
/// ambiguous again, as it would be on a fresh lookup.
const PID_CACHE_TTL: Duration = Duration::from_secs(10);

static PID_CACHE: Mutex<Option<HashMap<String, (u32, Instant)>>> = Mutex::new(None);

/// The pid `key` resolved to recently, if that process still has a visible
/// top-level window. Enumerating every window through xcap costs far more
/// than that check, and one tool call can resolve the same name several
/// times (policy, the read, return_state).
fn cached_pid(key: &str) -> Option<u32> {
    let mut cache = PID_CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    let map = cache.get_or_insert_with(HashMap::new);
    let (pid, at) = *map.get(key)?;
    if at.elapsed() <= PID_CACHE_TTL && still_has_windows(pid) {
        return Some(pid);
    }
    map.remove(key);
    None
}

fn remember_pid(key: String, pid: u32) {
    let mut cache = PID_CACHE.lock().unwrap_or_else(|poison| poison.into_inner());
    let map = cache.get_or_insert_with(HashMap::new);
    map.retain(|_, (_, at)| at.elapsed() <= PID_CACHE_TTL);
    map.insert(key, (pid, Instant::now()));
}

/// The process is alive and has at least one visible top-level window.
#[cfg(windows)]
fn still_has_windows(pid: u32) -> bool {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible};
    use windows::core::BOOL;

    struct Search {
        pid: u32,
        found: bool,
    }
    unsafe extern "system" fn visit(window: HWND, param: LPARAM) -> BOOL {
        // SAFETY: `param` is the `&mut Search` passed to EnumWindows below,
        // which outlives the enumeration.
        let search = unsafe { &mut *(param.0 as *mut Search) };
        let mut owner = 0u32;
        unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
        if owner == search.pid && unsafe { IsWindowVisible(window) }.as_bool() {
            search.found = true;
            // Zero stops the enumeration (EnumWindows then reports an error,
            // which is ignored).
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut search = Search { pid, found: false };
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&mut search as *mut Search as isize)) };
    search.found
}

/// The process is alive. Listing its windows would take the same X11
/// enumeration the cache saves, so a live pid is taken on trust for the
/// cache's short lifetime.
#[cfg(not(windows))]
fn still_has_windows(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// Whether the app `query` resolved to (`pid`) still has a window open. Taken
/// as open when the windows cannot be listed: "gone" is a claim, so it needs
/// to have been seen.
pub fn has_open_window(query: &str, pid: u32) -> bool {
    #[cfg(any(windows, target_os = "linux"))]
    {
        // A Store app's own window, not the frame host's, which outlives it.
        if let Some(windows) = crate::desktop_extra::scoped_windows(query, pid) {
            return !windows.is_empty();
        }
        still_has_windows(pid) && list_apps().map_or(true, |apps| apps.iter().any(|app| app.pid == pid))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (query, pid);
        true
    }
}

/// `resolve_pid` the slow way: enumerate every window and match the name.
fn resolve_by_enumeration(query: &str) -> Result<u32> {

    // Minimal window managers (WSLg among them) do not publish the EWMH
    // properties window enumeration needs. Keep the guidance rather than
    // surfacing an X11 property name the model can do nothing with.
    let apps = list_apps().map_err(|error| {
        DesktopError::new(format!(
            "cannot enumerate windows on this session ({}) — call list_apps, or pass a numeric pid",
            error.0
        ))
    })?;
    if let Some(pid) = find_running(query, &apps)? {
        return Ok(pid);
    }
    // One of Windows' own apps asked for by its name in another language
    // ("Calcolatrice"): it runs under the name its Start menu gives it.
    if let Some(name) = crate::launch::built_in_name(query)
        && let Some(pid) = find_running(&name, &apps)?
    {
        return Ok(pid);
    }
    let near = crate::heard::closest(query, apps.iter().map(|app| app.name.as_str()));
    if near.is_empty() {
        return pick_from_matches(query, &[]);
    }
    let near = near.iter().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(", ");
    Err(DesktopError::new(format!("no running app matches '{query}'; close to it: {near} — call list_apps to see what is open")))
}

/// The running app `query` names: by exact name or id, by a unique part of
/// its name, or, for a Store app, by its window behind the frame host. None
/// when nothing matches; several matches are an error that lists them.
fn find_running(query: &str, apps: &[AppInfo]) -> Result<Option<u32>> {
    let lowered = query.trim().to_lowercase();

    let exact: Vec<&AppInfo> = apps
        .iter()
        .filter(|app| app.name.to_lowercase() == lowered || app.id == lowered)
        .collect();
    if !exact.is_empty() {
        return pick_from_matches(query, &exact).map(Some);
    }

    let matches: Vec<&AppInfo> = apps
        .iter()
        .filter(|app| app.name.to_lowercase().contains(&lowered))
        .collect();
    if matches.is_empty() {
        if let Some(pid) = hosted_pid(&lowered, apps) {
            return Ok(Some(pid));
        }
        let heard: Vec<&AppInfo> = apps.iter().filter(|app| crate::heard::same(query, &app.name)).collect();
        return if heard.is_empty() { Ok(None) } else { pick_from_matches(query, &heard).map(Some) };
    }
    pick_from_matches(query, &matches).map(Some)
}

/// The id list_apps gives the process that shows packaged Windows apps.
pub const FRAME_HOST_ID: &str = "application-frame-host";

/// A Store app (Calculator, Settings, Photos) shows its window through
/// Application Frame Host, so list_apps names the host and no running app is
/// called "Calculator": launch_app said "launched Calculator" and the next
/// call that named it (a screenshot, a recording's capture, get_app_state)
/// answered "no running app matches 'Calculator'". Such an app is found by
/// its window's title instead: the host's pid, when one host window is titled
/// like the query. `windows` is every window's pid and title.
pub fn hosted_by_title(query: &str, apps: &[AppInfo], windows: &[(u32, String)]) -> Option<u32> {
    let wanted = query.trim().to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let hosts: Vec<u32> = apps.iter().filter(|app| app.id == FRAME_HOST_ID).map(|app| app.pid).collect();
    let titled = |exact: bool| -> Vec<u32> {
        let mut pids: Vec<u32> = windows
            .iter()
            .filter(|(pid, _)| hosts.contains(pid))
            .filter(|(_, title)| {
                let title = title.trim().to_lowercase();
                if exact { title == wanted } else { title.contains(&wanted) }
            })
            .map(|(pid, _)| *pid)
            .collect();
        pids.sort_unstable();
        pids.dedup();
        pids
    };
    // A window titled exactly like the app first; then one whose title
    // holds the name, as long as that settles on one host.
    match titled(true).as_slice() {
        [pid] => Some(*pid),
        _ => match titled(false).as_slice() {
            [pid] => Some(*pid),
            _ => None,
        },
    }
}

#[cfg(windows)]
fn hosted_pid(query: &str, apps: &[AppInfo]) -> Option<u32> {
    if !apps.iter().any(|app| app.id == FRAME_HOST_ID) {
        return None;
    }
    let windows: Vec<(u32, String)> = crate::desktop_extra::window_rows()
        .unwrap_or_default()
        .into_iter()
        .map(|row| (row.pid, row.title))
        .collect();
    hosted_by_title(query, apps, &windows)
}

#[cfg(not(windows))]
fn hosted_pid(_: &str, _: &[AppInfo]) -> Option<u32> {
    None
}

fn pick_from_matches(query: &str, matches: &[&AppInfo]) -> Result<u32> {
    match matches {
        [single] => Ok(single.pid),
        [] => Err(DesktopError::new(format!(
            "no running app matches '{query}' — call list_apps to see what is open"
        ))),
        several => Err(DesktopError::new(ambiguity_message(query, several))),
    }
}

/// Name every candidate well enough to choose from without another call: the
/// windows can change between list_apps and this lookup, so the error, not an
/// earlier inventory, has to carry each pid and what tells the instances apart.
fn ambiguity_message(query: &str, several: &[&AppInfo]) -> String {
    let candidates: Vec<String> = several
        .iter()
        .map(|app| {
            let mut detail = format!("{} window{}", app.windows, if app.windows == 1 { "" } else { "s" });
            if !app.title.trim().is_empty() {
                detail.push_str(&format!(", \"{}\"", crate::platform::outline::truncate(&app.title, 80)));
            }
            if app.frontmost {
                detail.push_str(", frontmost");
            }
            format!("pid {} ({detail})", app.pid)
        })
        .collect();
    let same_app = several.iter().all(|app| app.id == several[0].id);
    let what = if same_app {
        format!("{} running instances of {}", several.len(), several[0].name)
    } else {
        format!("{} apps", several.len())
    };
    format!(
        "'{query}' matches {what}: {} — pass the pid of the one you mean; list_apps lists each instance on its own row",
        candidates.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::{ambiguity_message, readable_app_name, resolve_pid};
    use crate::platform::AppInfo;

    fn chrome(pid: u32, title: &str, frontmost: bool) -> AppInfo {
        AppInfo {
            name: "Google Chrome".into(),
            id: "google-chrome".into(),
            pid,
            windows: 1,
            frontmost,
            title: title.into(),
        }
    }

    // #29: the error has to be enough to pick an instance on its own.
    #[test]
    fn an_ambiguous_alias_names_every_instance_with_its_pid_and_window() {
        let first = chrome(14756, "GitHub - Google Chrome", false);
        let second = chrome(28400, "New Tab - Google Chrome", true);
        let message = ambiguity_message("google-chrome", &[&first, &second]);
        assert!(message.contains("2 running instances of Google Chrome"), "{message}");
        assert!(message.contains("pid 14756 (1 window, \"GitHub - Google Chrome\")"), "{message}");
        assert!(message.contains("pid 28400 (1 window, \"New Tab - Google Chrome\", frontmost)"), "{message}");
        assert!(message.contains("pass the pid"), "{message}");
    }

    // launch_app said "launched Calculator", and the recording's screenshot of
    // "Calculator" then failed with "no running app matches 'Calculator'".
    #[test]
    fn a_store_app_is_found_by_its_window_behind_the_frame_host() {
        let mut host = chrome(19008, "Calculator", false);
        host.name = "Application Frame Host".into();
        host.id = super::FRAME_HOST_ID.into();
        let apps = [host, chrome(15840, "GitHub - Google Chrome", true)];
        let windows = [
            (19008, "Calculator".to_string()),
            (19008, "Impostazioni".to_string()),
            (15840, "Calculator - Google Search - Google Chrome".to_string()),
        ];
        assert_eq!(super::hosted_by_title("calculator", &apps, &windows), Some(19008));
        assert_eq!(super::hosted_by_title(" Impostazioni ", &apps, &windows), Some(19008));
        assert_eq!(super::hosted_by_title("impost", &apps, &windows), Some(19008), "part of a title");
        assert_eq!(super::hosted_by_title("photos", &apps, &windows), None);
        assert_eq!(super::hosted_by_title("", &apps, &windows), None);
        // A window titled like the app in an ordinary process is not a hosted app.
        assert_eq!(super::hosted_by_title("github", &apps, &windows), None);
    }

    #[test]
    fn a_numeric_query_is_taken_as_a_pid_without_enumerating() {
        // Must hold on a headless CI box where window enumeration returns nothing.
        assert_eq!(resolve_pid("4321").unwrap(), 4321);
        assert_eq!(resolve_pid("  4321  ").unwrap(), 4321);
    }

    #[test]
    fn an_unmatched_name_points_at_list_apps() {
        let error = resolve_pid("definitely-not-running-xyzzy").unwrap_err().0;
        assert!(error.contains("list_apps"), "unhelpful: {error}");
    }

    #[test]
    fn a_packaged_app_reported_by_path_is_named_by_its_file() {
        assert_eq!(
            readable_app_name(r"C:\Program Files\WindowsApps\Microsoft.WindowsNotepad_11.2607.14.0_x64__8wekyb3d8bbwe\Notepad\Notepad.exe"),
            "Notepad"
        );
        assert_eq!(readable_app_name("/usr/bin/gnome-calculator"), "gnome-calculator");
        assert_eq!(readable_app_name(r"C:\Tools\thing.EXE"), "thing");
        assert_eq!(readable_app_name("Google Chrome"), "Google Chrome", "a real name is kept");
        assert_eq!(readable_app_name("Setup.exe"), "Setup.exe", "only a path is shortened");
    }

    #[test]
    fn a_cached_name_whose_process_is_gone_is_looked_up_again() {
        super::remember_pid("ghost-app-xyzzy".into(), 0xFFFF_FFF0);
        assert_eq!(super::cached_pid("ghost-app-xyzzy"), None);
        let cache = super::PID_CACHE.lock().unwrap();
        assert!(!cache.as_ref().unwrap().contains_key("ghost-app-xyzzy"), "the stale entry is dropped");
    }

    #[test]
    fn whitespace_only_query_does_not_resolve_to_the_sole_app() {
        let error = resolve_pid("   ").unwrap_err().0;
        assert!(error.contains("empty"), "unhelpful: {error}");
    }
}
