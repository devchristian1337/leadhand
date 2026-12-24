//! launch_app: start an installed app that is not running yet.
//!
//! Windows finds apps the way its Start menu lists them (`Get-StartApps`,
//! which covers both desktop programs and packaged apps such as Calculator)
//! and starts one through `shell:AppsFolder`, exactly as clicking its Start
//! menu entry would. An app that is only pinned to the taskbar or on the
//! desktop is found, and started, by that shortcut. Linux reads the freedesktop `.desktop` entries that app
//! launchers list and runs the entry's `Exec` line. The macOS server does the
//! same through Launch Services (`toolLaunchApp` in main.swift).
//!
//! Whether the launch worked is judged by what appears: a running app with a
//! window that was not there before, read the same way `list_apps` reads it.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::platform::{AppInfo, DesktopError, Result};

/// How long launch_app waits for the new app's first window by default.
pub const DEFAULT_WAIT_SECS: f64 = 10.0;
pub const MAX_WAIT_SECS: f64 = 30.0;

/// An installed app, as the system's app list names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    /// What starts it: a Start menu AppID or a shortcut's path on Windows, the `.desktop` file id on Linux.
    pub id: String,
    /// The command line on Linux (from `Exec`, field codes removed). On Windows
    /// the program and the arguments its shortcut gives it, as one string, for
    /// an app that is started with arguments that way (see `shell_execute`).
    pub command: Vec<String>,
}

/// The installed apps, remembered. Asking Windows for its Start menu starts a
/// PowerShell, about a second each time, and the list changes only when the
/// person installs or removes something.
static REMEMBERED: std::sync::Mutex<Option<Vec<Installed>>> = std::sync::Mutex::new(None);
/// Held while the list is being read, so two readers do not both ask.
static READING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn remembered() -> Option<Vec<Installed>> {
    REMEMBERED.lock().unwrap_or_else(|poison| poison.into_inner()).clone()
}

/// Ask the system for the list and remember it. With `unless_known`, a list
/// another reader remembered while this one waited its turn is used as it is.
fn read_and_remember(unless_known: bool) -> Result<Vec<Installed>> {
    let _reading = READING.lock().unwrap_or_else(|poison| poison.into_inner());
    if unless_known && let Some(list) = remembered() {
        return Ok(list);
    }
    let fresh = installed()?;
    *REMEMBERED.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(fresh.clone());
    Ok(fresh)
}

/// Read the list ahead of the first launch_app, on a thread of its own, so
/// that launch does not wait for it either. Called once, as the server starts.
pub fn warm() {
    let _ = std::thread::Builder::new().name("installed-apps".into()).spawn(|| {
        let _ = read_and_remember(true);
    });
}

/// Drop the remembered list: a launch from it failed, so it may be stale.
pub fn forget() {
    *REMEMBERED.lock().unwrap_or_else(|poison| poison.into_inner()) = None;
}

/// The installed app `query` names (see `choose`), from the remembered list.
/// A name that list does not settle (missing, or ambiguous) is looked up
/// afresh, so an app installed a moment ago is still found.
pub fn find(query: &str) -> Result<Installed> {
    // A read in flight finishes first: waiting for it beats asking twice.
    drop(READING.lock().unwrap_or_else(|poison| poison.into_inner()));
    if let Some(list) = remembered()
        && let Ok(app) = choose(query, &list)
    {
        return Ok(app.clone());
    }
    let fresh = read_and_remember(false)?;
    choose(query, &fresh).cloned()
}

/// Choose the one installed app `query` names: an exact name or id first
/// (ignoring case), then a unique name that starts with it, then a unique name
/// that contains it, then one that differs only in accents, spaces and
/// punctuation, as a name that was heard does. Several candidates are an error that lists them, as an
/// ambiguous running app is, rather than a guess.
pub fn choose<'a>(query: &str, installed: &'a [Installed]) -> Result<&'a Installed> {
    let wanted = query.trim().to_lowercase();
    if wanted.is_empty() {
        return Err(DesktopError::new("missing required argument 'app'"));
    }
    let exact: Vec<&Installed> = installed
        .iter()
        .filter(|app| app.name.to_lowercase() == wanted || app.id.to_lowercase() == wanted)
        .collect();
    if let [one, ..] = exact.as_slice() {
        return Ok(one);
    }
    let starts = |name: &str| name.starts_with(&wanted);
    let contains = |name: &str| name.contains(&wanted);
    let tests: [(&dyn Fn(&str) -> bool, bool); 2] = [(&starts, false), (&contains, true)];
    for (test, loose) in tests {
        // A person names Windows' own apps in their language ("Calcolatrice",
        // "Blocco note"), and a Start menu does not always list them in it.
        // Such a name is the whole name of a known app, so it comes before a
        // name that merely contains the word: "Settings" is Windows' Settings
        // (listed as "Impostazioni"), not "WSL Settings".
        if loose && let Some(app) = built_in(&wanted, installed) {
            return Ok(app);
        }
        let found: Vec<&Installed> = installed.iter().filter(|app| test(&app.name.to_lowercase())).collect();
        match found.as_slice() {
            [] => continue,
            [one] => return Ok(one),
            several => {
                let mut names: Vec<&str> = several.iter().map(|app| app.name.as_str()).collect();
                names.sort_unstable();
                names.dedup();
                let shown = names.iter().take(10).map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(", ");
                let more = names.len().saturating_sub(10);
                return Err(DesktopError::new(format!(
                    "'{query}' matches {} installed apps: {shown}{} — pass the full name of the one you mean",
                    names.len(),
                    if more > 0 { format!(" and {more} more") } else { String::new() }
                )));
            }
        }
    }
    let mut same = installed.iter().filter(|app| crate::heard::same(query, &app.name));
    if let (Some(app), None) = (same.next(), same.next()) {
        return Ok(app);
    }
    let near = crate::heard::closest(query, installed.iter().map(|app| app.name.as_str()));
    let near = near.iter().map(|name| format!("\"{name}\"")).collect::<Vec<_>>().join(", ");
    Err(DesktopError::new(format!(
        "no installed app is named '{query}'{} — pass the name its {} lists, or call list_apps if it is already running",
        if near.is_empty() { String::new() } else { format!(" (close to it: {near})") },
        if cfg!(windows) { "Start menu, taskbar or desktop" } else { "app launcher" }
    )))
}

/// Windows' own apps by the start of their Start menu AppID, with what they
/// are called in English and other languages (lower case). The Start menu
/// lists each under one name only, and not always the display language's: an
/// Italian Windows listed "Calculator" and "Notepad" beside "Impostazioni",
/// so "Calcolatrice" and "Blocco note", the words its user asked with, named
/// no installed app.
const BUILT_IN: [(&str, &[&str]); 10] = [
    (
        "microsoft.windowscalculator_",
        &["calculator", "calcolatrice", "calculatrice", "calculadora", "rechner", "taschenrechner", "rekenmachine", "kalkulator"],
    ),
    (
        "microsoft.windowsnotepad_",
        &["notepad", "blocco note", "bloc-notes", "bloc notes", "bloc de notas", "bloco de notas", "kladblok", "notatnik"],
    ),
    (
        "windows.immersivecontrolpanel_",
        &[
            "settings", "impostazioni", "paramètres", "parametres", "configuración", "configuracion", "einstellungen",
            "definições", "configurações", "instellingen", "ustawienia",
        ],
    ),
    (
        "microsoft.windows.explorer",
        &[
            "file explorer", "explorer", "esplora file", "esplora risorse", "explorateur de fichiers",
            "explorador de archivos", "explorador de ficheiros", "datei-explorer", "verkenner",
        ],
    ),
    ("microsoft.paint_", &["paint"]),
    (
        "microsoft.screensketch_",
        &["snipping tool", "strumento di cattura", "outil capture d'écran", "herramienta recortes", "recortes"],
    ),
    ("microsoft.windowsterminal_", &["terminal", "terminale", "windows terminal"]),
    ("microsoft.windowsalarms_", &["clock", "orologio", "horloge", "reloj", "uhr", "relógio", "klok"]),
    ("microsoft.windowscamera_", &["camera", "fotocamera", "caméra", "cámara", "câmara", "kamera"]),
    ("microsoft.windows.photos_", &["photos", "foto", "fotos"]),
];

/// Every name the built-in app `query` goes by, in English and other
/// languages (lower case); empty when `query` is not the whole name of one.
/// Unlike `built_in_name` it needs no Start menu list, so it also answers
/// before anything was launched.
pub fn built_in_names(query: &str) -> &'static [&'static str] {
    let wanted = query.trim().to_lowercase();
    BUILT_IN.iter().find(|(_, names)| names.contains(&wanted.as_str())).map_or(&[], |(_, names)| names)
}

/// Every name (lower case) of the app with this AppID: what Windows' own apps
/// are called in each language, and what the Start menu lists it under when
/// that list was already read.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn names_of_id(id: &str) -> Vec<String> {
    let id = id.trim().to_lowercase();
    let mut names: Vec<String> = BUILT_IN
        .iter()
        .filter(|(prefix, _)| id.starts_with(prefix))
        .flat_map(|(_, names)| names.iter().map(|name| name.to_string()))
        .collect();
    names.extend(
        remembered().unwrap_or_default().iter().filter(|app| app.id.to_lowercase() == id).map(|app| app.name.to_lowercase()),
    );
    names.push(id);
    names
}

/// What the Start menu calls the built-in app `query` is another language's
/// name for, from the remembered list (no new read of the Start menu): the
/// name its running copy goes by, for get_app_state, screenshot and quit_app.
pub fn built_in_name(query: &str) -> Option<String> {
    let wanted = query.trim().to_lowercase();
    let list = remembered()?;
    let app = built_in(&wanted, &list)?;
    (!app.name.eq_ignore_ascii_case(&wanted)).then(|| app.name.clone())
}

/// The installed built-in app `wanted` (lower case) is another language's
/// name for. Only a whole name counts, and only after the Start menu's own
/// names matched nothing.
fn built_in<'a>(wanted: &str, installed: &'a [Installed]) -> Option<&'a Installed> {
    let (id, _) = BUILT_IN.iter().find(|(_, names)| names.contains(&wanted))?;
    installed.iter().find(|app| app.id.to_lowercase().starts_with(id))
}

/// A running app that is this installed app, matched by name or list_apps id.
pub fn already_running<'a>(app: &Installed, query: &str, running: &'a [AppInfo]) -> Option<&'a AppInfo> {
    let names = [app.name.to_lowercase(), query.trim().to_lowercase()];
    running
        .iter()
        .filter(|info| info.windows > 0)
        .find(|info| names.iter().any(|name| info.name.to_lowercase() == *name || info.id == name.replace(' ', "-")))
}

use crate::apps::FRAME_HOST_ID;

/// Packaged Windows apps (Calculator, Settings…) show their window through
/// Application Frame Host: list_apps names the host instead of the app, and
/// the host's pid is not new when another such app is already open. A copy of
/// `app` there is found by its window's title. `windows` is every window's
/// pid and title.
pub fn hosted<'a>(app: &Installed, running: &'a [AppInfo], windows: &[(u32, String)]) -> Option<&'a AppInfo> {
    let name = app.name.to_lowercase();
    running.iter().filter(|info| info.id == FRAME_HOST_ID).find(|info| {
        windows.iter().any(|(pid, title)| *pid == info.pid && title.trim().to_lowercase() == name)
    })
}

#[cfg(windows)]
fn hosted_now<'a>(app: &Installed, running: &'a [AppInfo]) -> Option<&'a AppInfo> {
    if !running.iter().any(|info| info.id == FRAME_HOST_ID) {
        return None;
    }
    let windows: Vec<(u32, String)> = crate::desktop_extra::window_rows()
        .unwrap_or_default()
        .into_iter()
        .map(|row| (row.pid, row.title))
        .collect();
    hosted(app, running, &windows)
}

#[cfg(not(windows))]
fn hosted_now<'a>(_: &Installed, _: &'a [AppInfo]) -> Option<&'a AppInfo> {
    None
}

/// A running copy of this installed app: by name or id, or behind the frame host.
pub fn running_copy<'a>(app: &Installed, query: &str, running: &'a [AppInfo]) -> Option<&'a AppInfo> {
    already_running(app, query, running).or_else(|| hosted_now(app, running))
}

/// The app that appeared after a launch: among apps whose pid is new, the one
/// whose name shares a word with what was launched, else the only new one.
pub fn newcomer<'a>(app: &Installed, before: &HashSet<u32>, now: &'a [AppInfo]) -> Option<&'a AppInfo> {
    let fresh: Vec<&AppInfo> = now.iter().filter(|info| info.windows > 0 && !before.contains(&info.pid)).collect();
    let words: Vec<String> = app
        .name
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.len() > 2)
        .map(str::to_string)
        .collect();
    fresh
        .iter()
        .copied()
        .find(|info| {
            let name = info.name.to_lowercase();
            words.iter().any(|word| name.contains(word.as_str()))
        })
        .or(match fresh.as_slice() {
            [only] => Some(*only),
            _ => None,
        })
}

/// Start `app`, then wait up to `wait` for its window. The reply names the
/// running app to use with get_app_state, or says the launch is still loading.
pub fn launch_and_wait(app: &Installed, wait: Duration, extra: &[String]) -> Result<String> {
    let before: HashSet<u32> = crate::apps::list_apps().unwrap_or_default().into_iter().map(|info| info.pid).collect();
    start(app, extra)?;
    let deadline = Instant::now() + wait;
    loop {
        // Listing the apps takes a millisecond or two, so look often: the
        // window is acted on as soon as it is up.
        std::thread::sleep(Duration::from_millis(50));
        let now = crate::apps::list_apps().unwrap_or_default();
        if let Some(info) = newcomer(app, &before, &now).or_else(|| hosted_now(app, &now)) {
            return Ok(format!(
                "launched {} — it is running as {} (pid {}) with {} window{}. Read it with get_app_state app=\"{}\"",
                app.name,
                info.name,
                info.pid,
                info.windows,
                if info.windows == 1 { "" } else { "s" },
                info.pid
            ));
        }
        if Instant::now() >= deadline || crate::cancel::requested() {
            return Ok(format!(
                "asked the system to start {}, but no new window appeared within {:.0} s — it may still be loading, or it \
                 opened in a copy that was already running. Call wait, then list_apps",
                app.name,
                wait.as_secs_f64()
            ));
        }
    }
}

/// Have an app that is already running open files or URLs: the same launch
/// with the items as arguments, which single-instance apps hand to the copy
/// that is running.
pub fn open_in(app: &Installed, items: &[String]) -> Result<()> {
    start(app, items)
}

// ── Windows ─────────────────────────────────────────────────────────────────

/// Prints what `parse_installed` reads. The apps are what `Get-StartApps`
/// lists, read from the same folder of the shell, with what each one's Start
/// menu shortcut starts; the shortcuts are the programs pinned to the taskbar
/// and on the desktop.
#[cfg(windows)]
const LIST_APPS: &str = "
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$folder = (New-Object -ComObject Shell.Application).Namespace('shell:AppsFolder')
$apps = @(foreach ($item in $folder.Items()) {
    [pscustomobject]@{ Name = $item.Name; AppID = $item.Path
        Target = $item.ExtendedProperty('System.Link.TargetParsingPath'); Arguments = $item.ExtendedProperty('System.Link.Arguments') }
})
$shortcuts = @()
try {
    $shell = New-Object -ComObject WScript.Shell
    $known = { param($name) [Environment]::GetFolderPath($name) }
    $pinned = (& $known 'ApplicationData') + '\\Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar'
    foreach ($folder in $pinned, (& $known 'DesktopDirectory'), (& $known 'CommonDesktopDirectory')) {
        if (-not $folder) { continue }
        foreach ($file in Get-ChildItem -LiteralPath $folder -Filter *.lnk -File -ErrorAction SilentlyContinue) {
            $link = $shell.CreateShortcut($file.FullName)
            if ($link.TargetPath -like '*.exe' -and (Test-Path -LiteralPath $link.TargetPath)) {
                $shortcuts += [pscustomobject]@{ Name = $file.BaseName; AppID = $file.FullName; Target = $link.TargetPath; Arguments = $link.Arguments }
            }
        }
    }
} catch { }
[pscustomobject]@{ Apps = $apps; Shortcuts = $shortcuts } | ConvertTo-Json -Compress -Depth 3
";

/// Every app the Start menu lists, desktop programs and packaged apps alike,
/// then those only pinned to the taskbar or on the desktop: an app can be
/// there and not in the Start menu, as Visual Studio Code was on the PC where
/// launch_app said it was not installed.
#[cfg(windows)]
pub fn installed() -> Result<Vec<Installed>> {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", LIST_APPS])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| DesktopError::new(format!("could not read the Start menu's app list: {error}")))?;
    if !output.status.success() {
        return Err(DesktopError::new(format!(
            "could not read the Start menu's app list: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(parse_installed(&String::from_utf8_lossy(&output.stdout)))
}

/// `LIST_APPS`' output: the Start menu's apps, then each shortcut that starts
/// something else. One that starts what a Start menu entry already does, or
/// has its name, is the same app, and would only make that name ambiguous.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_installed(json: &str) -> Vec<Installed> {
    let value: serde_json::Value = serde_json::from_str(json.trim().trim_start_matches('\u{feff}')).unwrap_or_default();
    let text = |item: &serde_json::Value, key: &str| item.get(key).and_then(|text| text.as_str()).unwrap_or_default().trim().to_string();
    let entry = |item: &serde_json::Value| {
        // With file extensions shown in File Explorer, Windows lists a
        // shortcut as "Zeron.lnk", which is nobody's name for the app.
        let name = text(item, "Name");
        let name = name.strip_suffix(".lnk").unwrap_or(&name).trim_end().to_string();
        let id = text(item, "AppID");
        let (target, own) = (text(item, "Target"), text(item, "Arguments"));
        let direct = target.to_lowercase().ends_with(".exe") && (!own.is_empty() || id.to_lowercase().ends_with(".lnk"));
        let command = if direct { vec![target, own] } else { Vec::new() };
        (!name.is_empty() && !id.is_empty()).then_some(Installed { name, id, command })
    };
    let list = |key: &str| value.get(key).and_then(|items| items.as_array()).cloned().unwrap_or_default();
    let mut apps: Vec<Installed> = list("Apps").iter().filter_map(entry).collect();
    let mut targets: HashSet<String> = list("Apps").iter().map(|item| text(item, "Target").to_lowercase()).collect();
    for item in list("Shortcuts") {
        let Some(app) = entry(&item) else { continue };
        let named = apps.iter().any(|other| other.name.to_lowercase() == app.name.to_lowercase());
        if targets.insert(text(&item, "Target").to_lowercase()) && !named {
            apps.push(app);
        }
    }
    apps
}

/// Whether the app is known by a shortcut's path, not by a Start menu AppID.
#[cfg(windows)]
fn is_shortcut(app: &Installed) -> bool {
    app.id.to_lowercase().ends_with(".lnk")
}

/// Start it the way its Start menu entry does: through the shell's app folder,
/// which handles desktop programs and packaged apps alike.
#[cfg(windows)]
fn start(app: &Installed, extra: &[String]) -> Result<()> {
    use std::os::windows::process::CommandExt as _;
    if !extra.is_empty() {
        return shell_execute(app, extra);
    }
    // Explorer starts it, so the app is Explorer's child and not this
    // server's: started from here, Visual Studio Code wrote its log into the
    // terminal `leadhand voice` runs in. Quoted, as a path may hold a comma,
    // which Explorer would read as the end of it.
    let item = if is_shortcut(app) { format!("\"{}\"", app.id) } else { format!("shell:AppsFolder\\{}", app.id) };
    let mut command = std::process::Command::new("explorer.exe");
    if is_shortcut(app) { command.raw_arg(item) } else { command.arg(item) }
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|error| DesktopError::new(format!("could not start {}: {error}", app.name)))
}

/// Start the Start menu entry with arguments: ShellExecuteEx on its
/// `shell:AppsFolder` item passes them on, to a desktop program's command line
/// or a packaged app's activation alike. (explorer.exe would drop them.)
///
/// But the item drops them too when the app's shortcut has arguments of its
/// own, as Chrome's does: asked to open an address, a running Chrome got none
/// and opened an empty window, one more each time. Such an app, and one known
/// by a shortcut alone, is started by its program with both.
#[cfg(windows)]
fn shell_execute(app: &Installed, extra: &[String]) -> Result<()> {
    use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;
    let wide = |text: &str| text.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let extra = crate::desktop_extra::windows_command_line(extra);
    let (file, parameters) = match app.command.as_slice() {
        [program, own] => (program.clone(), format!("{own} {extra}").trim_start().to_string()),
        _ => (format!("shell:AppsFolder\\{}", app.id), extra),
    };
    let (file, parameters) = (wide(&file), wide(&parameters));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }
        .map_err(|error| DesktopError::new(format!("could not start {}: {error}", app.name)))
}

// ── Linux ───────────────────────────────────────────────────────────────────

/// Every app an app launcher would list: the `.desktop` entries in the XDG
/// data directories, the user's own first, hidden and terminal ones left out.
#[cfg(target_os = "linux")]
pub fn installed() -> Result<Vec<Installed>> {
    let home = std::env::var("HOME").unwrap_or_default();
    let data_home = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|dir| !dir.is_empty())
        .unwrap_or_else(|| format!("{home}/.local/share"));
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for dir in std::iter::once(data_home.as_str()).chain(data_dirs.split(':')) {
        let root = std::path::Path::new(dir).join("applications");
        collect_desktop_entries(&root, &root, 0, &mut seen, &mut apps);
    }
    Ok(apps)
}

#[cfg(target_os = "linux")]
fn collect_desktop_entries(
    root: &std::path::Path,
    dir: &std::path::Path,
    depth: usize,
    seen: &mut HashSet<String>,
    apps: &mut Vec<Installed>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth < 3 {
                collect_desktop_entries(root, &path, depth + 1, seen, apps);
            }
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("desktop") {
            continue;
        }
        // The desktop file id: its path under applications/, with / as -.
        let Some(id) = path
            .strip_prefix(root)
            .ok()
            .and_then(|relative| relative.to_str())
            .map(|relative| relative.trim_end_matches(".desktop").replace('/', "-"))
        else {
            continue;
        };
        // An earlier directory's entry with the same id overrides this one.
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Some(app) = parse_desktop_entry(&id, &text)
        {
            apps.push(app);
        }
    }
}

/// One `.desktop` file's launchable app, or None for one that is hidden, not
/// an application, needs a terminal, or has no command.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_desktop_entry(id: &str, text: &str) -> Option<Installed> {
    let mut in_entry = false;
    let (mut name, mut exec, mut kind) = (None, None, None);
    let (mut hidden, mut terminal) = (false, false);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        match key.trim() {
            "Name" => name = Some(value.trim().to_string()),
            "Exec" => exec = Some(value.trim().to_string()),
            "Type" => kind = Some(value.trim().to_string()),
            "Hidden" | "NoDisplay" => hidden |= value.trim().eq_ignore_ascii_case("true"),
            "Terminal" => terminal = value.trim().eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    if hidden || terminal || kind.as_deref() != Some("Application") {
        return None;
    }
    let command = exec_command(&exec?)?;
    Some(Installed { name: name?, id: id.to_string(), command })
}

/// An `Exec` value as argv: quoted arguments unquoted, escapes undone, and the
/// field codes (`%f`, `%U`, …) that stand for files to open dropped, since
/// launch_app opens none.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn exec_command(exec: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut has_arg = false;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                has_arg = true;
            }
            '\\' if quoted => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            ' ' | '\t' if !quoted => {
                if has_arg {
                    args.push(std::mem::take(&mut current));
                    has_arg = false;
                }
            }
            '%' => match chars.next() {
                Some('%') => {
                    current.push('%');
                    has_arg = true;
                }
                // Field codes expand to nothing here.
                Some(_) | None => {}
            },
            _ => {
                current.push(c);
                has_arg = true;
            }
        }
    }
    if has_arg {
        args.push(current);
    }
    args.retain(|arg| !arg.is_empty());
    (!args.is_empty() && !quoted).then_some(args)
}

/// Run the entry's command detached from this server: its own process group,
/// no shared stdio, so it outlives the server and never writes into MCP.
#[cfg(target_os = "linux")]
fn start(app: &Installed, extra: &[String]) -> Result<()> {
    use std::os::unix::process::CommandExt as _;
    let (program, rest) = app
        .command
        .split_first()
        .ok_or_else(|| DesktopError::new(format!("{} has no command to run", app.name)))?;
    std::process::Command::new(program)
        .args(rest)
        .args(extra)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        // Reap it when it exits: a child nobody waits for stays a zombie under
        // this server, listed by ps and holding its pid, for the server's life.
        .map(|mut child| {
            let _ = std::thread::Builder::new().name("launched-app-reaper".into()).spawn(move || {
                let _ = child.wait();
            });
        })
        .map_err(|error| DesktopError::new(format!("could not start {}: {error}", app.name)))
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn installed() -> Result<Vec<Installed>> {
    Err(DesktopError::new("launch_app is served by the macOS Swift server on macOS"))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn start(app: &Installed, _extra: &[String]) -> Result<()> {
    Err(DesktopError::new(format!("cannot start {} on this platform", app.name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, id: &str) -> Installed {
        Installed { name: name.into(), id: id.into(), command: Vec::new() }
    }

    fn running(name: &str, pid: u32) -> AppInfo {
        AppInfo { name: name.into(), id: name.to_lowercase().replace(' ', "-"), pid, windows: 1, frontmost: false, title: String::new() }
    }

    #[test]
    fn an_app_is_chosen_by_exact_name_then_prefix_then_substring() {
        let apps = [
            app("Calculator", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            app("Visual Studio Code", "Microsoft.VisualStudioCode"),
            app("Visual Studio Installer", "vsinstaller"),
            app("Notepad", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"),
            app("Notepad++", "notepad++"),
        ];
        assert_eq!(choose("calculator", &apps).unwrap().name, "Calculator");
        assert_eq!(choose("notepad", &apps).unwrap().name, "Notepad", "exact beats prefix");
        assert_eq!(choose("Microsoft.VisualStudioCode", &apps).unwrap().name, "Visual Studio Code");
        assert_eq!(choose("calc", &apps).unwrap().name, "Calculator");
        assert_eq!(choose("code", &apps).unwrap().name, "Visual Studio Code");
        let several = choose("visual", &apps).unwrap_err().0;
        assert!(several.contains("matches 2 installed apps") && several.contains("\"Visual Studio Installer\""), "{several}");
        assert!(choose("photoshop", &apps).unwrap_err().0.contains("no installed app is named 'photoshop'"));
        assert!(choose("  ", &apps).is_err());
        assert_eq!(choose("Visual-Stúdio Code", &apps).unwrap().name, "Visual Studio Code", "as it was heard");
        let near = choose("Kalculator", &apps).unwrap_err().0;
        assert!(near.contains("close to it: \"Calculator\""), "suggested, not opened: {near}");
    }

    // An Italian Windows whose Start menu lists "Calculator" and "Notepad".
    #[test]
    fn a_built_in_app_is_found_by_its_name_in_another_language() {
        let apps = [
            app("Calculator", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            app("Notepad", "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"),
            app("Notepad++", "notepad++"),
            app("Impostazioni", "windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel"),
            app("Esplora file", "Microsoft.Windows.Explorer"),
            app("Registry Editor", "regedit"),
            app("WSL Settings.lnk", "wsl-settings"),
            app("Paint 3D", "Microsoft.MSPaint_8wekyb3d8bbwe!Microsoft.MSPaint"),
        ];
        assert_eq!(choose("Calcolatrice", &apps).unwrap().name, "Calculator");
        assert_eq!(choose(" blocco note ", &apps).unwrap().name, "Notepad");
        assert_eq!(choose("Settings", &apps).unwrap().name, "Impostazioni");
        assert_eq!(choose("File Explorer", &apps).unwrap().name, "Esplora file");
        // "Settings" is Windows' own Settings, not the app whose name holds the
        // word: this launched "WSL Settings" on the PC it was found on.
        assert_eq!(choose("settings", &apps).unwrap().name, "Impostazioni");
        // A name the Start menu lists, whole or from its start, still comes first.
        assert_eq!(choose("WSL Settings.lnk", &apps).unwrap().name, "WSL Settings.lnk");
        assert_eq!(choose("wsl", &apps).unwrap().name, "WSL Settings.lnk");
        assert_eq!(choose("paint", &apps).unwrap().name, "Paint 3D", "the only app that starts with it");
        assert_eq!(choose("editor", &apps).unwrap().name, "Registry Editor");
        // A built-in app that is not installed is still not found.
        assert!(choose("Fotocamera", &apps).unwrap_err().0.contains("no installed app is named 'Fotocamera'"));
    }

    #[test]
    fn a_packaged_app_is_found_behind_the_frame_host_by_its_window_title() {
        let calc = app("Calculator", "x");
        let mut host = running("Application Frame Host", 10);
        host.id = "application-frame-host".into();
        let list = [host, running("Explorer", 4)];
        let windows = [(10, "Settings".to_string()), (10, " calculator ".to_string()), (4, "Calculator".to_string())];
        assert_eq!(hosted(&calc, &list, &windows).map(|info| info.pid), Some(10));
        assert!(hosted(&app("Clock", "c"), &list, &windows).is_none(), "another app's title is not this one");
        // A window titled like the app in an ordinary process is not a hosted copy.
        assert!(hosted(&calc, &list, &[(4, "Calculator".to_string())]).is_none());
    }

    #[test]
    fn a_running_copy_is_found_by_name_and_a_newcomer_by_its_new_pid() {
        let calc = app("Calculator", "x");
        let list = [running("Calculator", 40), running("Explorer", 4)];
        assert_eq!(already_running(&calc, "calc", &list).map(|info| info.pid), Some(40));
        assert!(already_running(&app("Notepad", "n"), "notepad", &list).is_none());

        let before: HashSet<u32> = [4].into();
        let after = [running("Explorer", 4), running("Windows Calculator", 41), running("Helper", 77)];
        assert_eq!(newcomer(&calc, &before, &after).map(|info| info.pid), Some(41), "the one sharing a word");
        let only = [running("Explorer", 4), running("CalculatorApp", 42)];
        assert_eq!(newcomer(&app("Calc", "x"), &before, &only).map(|info| info.pid), Some(42), "the only new one");
        assert!(newcomer(&calc, &before, &[running("Explorer", 4)]).is_none());
    }

    /// Reads this machine's real Start menu. Not run by default (a CI image
    /// may have no Start menu):  cargo test -- --ignored start_menu
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn start_menu_lists_installed_apps() {
        let apps = installed().expect("Get-StartApps answers");
        println!("{} Start menu apps, e.g. {:?}", apps.len(), apps.iter().take(5).map(|app| &app.name).collect::<Vec<_>>());
        assert!(apps.len() > 5, "{apps:?}");
        assert!(choose("notepad", &apps).is_ok() || choose("calculator", &apps).is_ok());
    }

    #[test]
    fn the_start_menus_apps_are_read_from_json() {
        let many = r#"{"Apps":[{"Name":"Calculator","AppID":"Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"},{"Name":"","AppID":"x"},{"Name":"Café","AppID":"{6D809377}\\cafe.exe"}],"Shortcuts":[]}"#;
        let apps = parse_installed(many);
        assert_eq!(apps.iter().map(|app| app.name.as_str()).collect::<Vec<_>>(), ["Calculator", "Café"]);
        assert_eq!(apps[1].id, "{6D809377}\\cafe.exe");
        assert!(parse_installed("not json").is_empty());
        let shown = parse_installed(r#"{"Apps":[{"Name":"Zeron.lnk","AppID":"z"},{"Name":"Zeron Beta.lnk","AppID":"b"}]}"#);
        assert_eq!(choose("zeron", &shown).unwrap().name, "Zeron", "with file extensions shown");
        assert_eq!(choose("Zerón", &shown).unwrap().id, "z");
    }

    // Visual Studio Code was on the taskbar and the desktop but not in the
    // Start menu: "no installed app is named 'Visual Studio Code'".
    #[test]
    fn an_app_only_on_the_taskbar_or_desktop_is_installed_too() {
        let json = r#"{
            "Apps": [{"Name":"Discord.lnk","AppID":"com.squirrel.Discord.Discord","Target":"C:\\Discord\\Update.exe","Arguments":null},
                     {"Name":"Google Chrome.lnk","AppID":"Chrome","Target":"C:\\Chrome\\Chrome.exe","Arguments":"--from=start"},
                     {"Name":"Visual Studio Installer.lnk","AppID":"Microsoft.VisualStudio.Installer"}],
            "Shortcuts": [{"Name":"Discord","AppID":"C:\\Pins\\Discord.lnk","Target":"C:\\Discord\\Discord.exe"},
                          {"Name":"Visual Studio Code","AppID":"C:\\Pins\\Visual Studio Code.lnk","Target":"C:\\VS Code\\Code.exe"},
                          {"Name":"Code - Shortcut","AppID":"C:\\Desktop\\Code - Shortcut.lnk","Target":"C:\\VS Code\\code.exe"},
                          {"Name":"Chrome (work)","AppID":"C:\\Desktop\\Chrome (work).lnk","Target":"C:\\Chrome\\chrome.exe","Arguments":"--profile=2"}]
        }"#;
        let apps = parse_installed(json);
        assert_eq!(choose("Visual Studio Code", &apps).unwrap().id, "C:\\Pins\\Visual Studio Code.lnk");
        assert_eq!(choose("code", &apps).unwrap().name, "Visual Studio Code", "listed once, whatever its shortcuts are called");
        // What the Start menu lists stays as it was, and as unambiguous.
        assert_eq!(choose("discord", &apps).unwrap().id, "com.squirrel.Discord.Discord");
        assert_eq!(choose("chrome", &apps).unwrap().id, "Chrome");
        assert_eq!(apps.len(), 4, "{apps:?}");
        // How each is started with a file or an address: the program itself
        // where the shell would drop it, with the shortcut's own arguments.
        assert_eq!(choose("chrome", &apps).unwrap().command, ["C:\\Chrome\\Chrome.exe", "--from=start"]);
        assert_eq!(choose("code", &apps).unwrap().command, ["C:\\VS Code\\Code.exe", ""]);
        assert!(choose("discord", &apps).unwrap().command.is_empty());
    }

    #[test]
    fn a_desktop_entry_becomes_a_command_without_its_field_codes() {
        let entry = "[Desktop Entry]\nType=Application\nName=Text Editor\nExec=gnome-text-editor --new-window %U\n\n[Desktop Action new]\nName=New\nExec=other\n";
        let app = parse_desktop_entry("org.gnome.TextEditor", entry).unwrap();
        assert_eq!(app.name, "Text Editor");
        assert_eq!(app.command, ["gnome-text-editor", "--new-window"]);
        let quoted = parse_desktop_entry("q", "[Desktop Entry]\nType=Application\nName=Q\nExec=\"/opt/My App/run\" --title \"a \\\"b\\\"\" 100%%\n").unwrap();
        assert_eq!(quoted.command, ["/opt/My App/run", "--title", "a \"b\"", "100%"]);
        assert!(parse_desktop_entry("t", "[Desktop Entry]\nType=Application\nName=Top\nExec=top\nTerminal=true\n").is_none());
        assert!(parse_desktop_entry("h", "[Desktop Entry]\nType=Application\nName=H\nExec=h\nNoDisplay=true\n").is_none());
        assert!(parse_desktop_entry("l", "[Desktop Entry]\nType=Link\nName=L\nURL=https://x\n").is_none());
        assert!(exec_command("\"unterminated").is_none());
    }
}
