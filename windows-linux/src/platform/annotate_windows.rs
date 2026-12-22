//! annotate on Windows: one click-through, always-on-top layered window that
//! shows every annotation (`crate::annotate` decides what and where).
//!
//! The window takes no input (`WS_EX_TRANSPARENT`), never activates and moves
//! nobody's pointer. A watcher thread keeps the drawing honest: annotations
//! go when their window moves, is resized, minimized or closed or when the
//! element they mark moves (the content scrolled), hide while another app's
//! window covers their target, and expire. Leadhand's own captures leave the
//! overlay out unless asked (`hide_from_capture` / `show_in_capture`): it is
//! excluded from capture for the moment of the capture only, so the person's
//! own screen recording or share still shows the diagram.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, BitBlt,
    CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS,
    DT_CALCRECT, DT_EDITCONTROL, DT_LEFT, DT_NOPREFIX, DT_TOP, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW,
    GdiFlush, GetDC, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint,
    OUT_DEFAULT_PRECIS, ReleaseDC, SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GA_ROOT, GetAncestor, GetMessageW, GetWindowRect,
    GetWindowThreadProcessId, HWND_TOPMOST, IsIconic, IsWindow, IsWindowVisible, KillTimer, MSG, PostMessageW,
    PostQuitMessage, RegisterClassExW, SMTO_ABORTIFHUNG, SPI_GETCLIENTAREAANIMATION, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SendMessageTimeoutW, SetTimer, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, SystemParametersInfoW,
    TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_DESTROY, WM_TIMER,
    WM_USER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP,
};

use super::windows::WindowsDesktop;
use super::{Desktop, DesktopError, Follow, Result};
use crate::annotate::{Anchor, Canvas, Clear, Place, Rect, Request, Resolved, Scene, TextEngine, TextMask};

/// The scene changed: draw it.
const WM_ANNOTATE_REFRESH: u32 = WM_USER + 60;
/// Leave the overlay out of screen captures (wparam 1) or put it back (0).
const WM_ANNOTATE_AFFINITY: u32 = WM_USER + 61;
const FRAME_TIMER: usize = 1;
const FRAME_MS: u32 = 16;
/// How often the watcher looks at the annotated windows.
const WATCH_EVERY: Duration = Duration::from_millis(250);
/// The most element positions one look reads, so a screen full of
/// annotations does not question its app sixty times every quarter second.
const FOLLOWED_PER_LOOK: usize = 12;
/// How far an element may sit from where it was drawn before its window's
/// annotations count as stale: a pixel or two of rounding is not a scroll.
const DRIFT: f64 = 3.0;
/// The largest overlay, in pixels: several 4K displays' worth.
const MOST_PIXELS: i64 = 48_000_000;

static SCENE: LazyLock<Mutex<Scene>> = LazyLock::new(|| Mutex::new(Scene::default()));
static TRACKED: LazyLock<Mutex<HashMap<String, Tracked>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static OVERLAY: AtomicIsize = AtomicIsize::new(0);
static STARTING: Mutex<()> = Mutex::new(());
/// The overlay is on screen.
static VISIBLE: AtomicBool = AtomicBool::new(false);
static WATCHING: AtomicBool = AtomicBool::new(false);
/// The overlay is left out of screen captures right now.
static EXCLUDED: AtomicBool = AtomicBool::new(false);
/// Until when it stays left out, in milliseconds on `clock`'s scale.
static EXCLUDED_UNTIL: AtomicU64 = AtomicU64::new(0);
/// Where the last look stopped among the followed elements.
static LOOK_FROM: AtomicUsize = AtomicUsize::new(0);

/// What the watcher knows about one annotation.
struct Tracked {
    /// Which annotate call added it.
    batch: u64,
    target: Option<Watched>,
    /// An arrow's head, which can go away, scroll or be covered on its own.
    head: Option<Watched>,
}

/// One place an annotation was drawn at, and what it takes to see it change.
struct Watched {
    window: isize,
    /// Where the window was when the annotation was drawn.
    window_rect: (i32, i32, i32, i32),
    /// The middle of the target, where another app's window may cover it.
    anchor: (f64, f64),
    /// Reads where the target element is now.
    follow: Option<Follow>,
    /// Where the element was when the annotation was drawn.
    drawn_at: (f64, f64, f64, f64),
}

impl Watched {
    /// None for a place in no window: there is nothing to watch.
    fn new(window: Option<isize>, rect: Rect, follow: Option<Follow>) -> Option<Self> {
        let window = window?;
        let mut frame = RECT::default();
        let _ = unsafe { GetWindowRect(HWND(window as *mut _), &mut frame) };
        Some(Self {
            window,
            window_rect: (frame.left, frame.top, frame.right, frame.bottom),
            anchor: rect.center(),
            follow,
            drawn_at: (rect.left, rect.top, rect.right, rect.bottom),
        })
    }

    /// Whether its window is still open and where it was.
    fn window_stayed(&self) -> bool {
        let window = HWND(self.window as *mut _);
        let mut rect = RECT::default();
        let there = unsafe {
            IsWindow(Some(window)).as_bool()
                && IsWindowVisible(window).as_bool()
                && !IsIconic(window).as_bool()
                && GetWindowRect(window, &mut rect).is_ok()
        };
        there && (rect.left, rect.top, rect.right, rect.bottom) == self.window_rect
    }

    /// Whether the element is no longer where it was drawn. Asks the app.
    fn element_moved(&mut self) -> bool {
        let Some(follow) = self.follow.as_mut() else { return false };
        let was = self.drawn_at;
        follow().is_none_or(|at| {
            (at.0 - was.0).abs() > DRIFT
                || (at.1 - was.1).abs() > DRIFT
                || (at.2 - was.2).abs() > DRIFT
                || (at.3 - was.3).abs() > DRIFT
        })
    }

    fn covered(&self) -> bool {
        is_covered(HWND(self.window as *mut _), self.anchor)
    }
}

fn scene() -> MutexGuard<'static, Scene> {
    SCENE.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn tracked() -> MutexGuard<'static, HashMap<String, Tracked>> {
    TRACKED.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn overlay() -> Option<HWND> {
    let raw = OVERLAY.load(Ordering::SeqCst);
    (raw != 0).then(|| HWND(raw as *mut _))
}

/// Milliseconds since the first call.
fn clock() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_millis() as u64
}

/// annotate: clear what the request names and draw what it adds. Nothing is
/// drawn or cleared when a target cannot be found.
pub fn run(request: &Request, desktop: &mut dyn Desktop) -> Result<String> {
    let mut resolved = Vec::with_capacity(request.specs.len());
    let mut follows = Vec::with_capacity(request.specs.len());
    for spec in &request.specs {
        let (place, follow) = locate(desktop, &spec.anchor)?;
        let (head, head_follow) = match &spec.head {
            Some(anchor) => {
                let (head, follow) = locate(desktop, anchor)?;
                // An arrow to a place far off every display made the overlay
                // too large to draw, and everything up vanished with it.
                let (x, y) = head.rect.center();
                if display_at(x, y).is_none() {
                    return Err(off_display(&head.name));
                }
                (Some(head), follow)
            }
            None => (None, None),
        };
        let (x, y) = place.rect.center();
        let (scale, area) = display_at(x, y).ok_or_else(|| off_display(&place.name))?;
        resolved.push(Resolved { spec: spec.clone(), place, head, scale, area });
        follows.push((follow, head_follow));
    }
    // The app's other controls, as the last read listed them: captions and
    // outlines keep off them, and a rectangle drawn by eye is fitted to
    // them. A pane that fills a good part of its display is a container,
    // not something to keep clear of.
    let content: Vec<Rect> = if resolved.is_empty() {
        Vec::new()
    } else {
        let largest = resolved.iter().map(|one| one.area.width() * one.area.height()).fold(0.0, f64::max) * 0.12;
        desktop
            .element_rects()
            .into_iter()
            .map(|(left, top, right, bottom)| Rect::new(left, top, right, bottom))
            .filter(|rect| rect.width() * rect.height() <= largest)
            .take(600)
            .collect()
    };
    if !resolved.is_empty() {
        start_overlay()?;
    }
    // What went stale since the last look goes first, so the new captions
    // are not laid out around it.
    look();
    let now = Instant::now();
    let head_windows: Vec<Option<isize>> =
        resolved.iter().map(|one| one.head.as_ref().and_then(|head| head.window)).collect();
    let (summary, added) = {
        let mut scene = scene();
        scene.instant = reduce_motion();
        let summary = scene.apply(request, resolved, &GdiText, &content, now)?;
        // `apply` may drop replaced annotations before it adds: the new ones are the last.
        let count = summary.drawn.len();
        let added: Vec<Added> = scene.items[scene.items.len() - count..]
            .iter()
            .map(|item| Added {
                id: item.id.clone(),
                batch: item.batch,
                window: item.window,
                target: item.target,
                head: item.head.map(|(rect, _)| rect),
            })
            .collect();
        (summary, added)
    };
    let new_ids: Vec<String> = added.iter().map(|new| new.id.clone()).collect();
    {
        let mut tracked = tracked();
        for ((new, head_window), (follow, head_follow)) in added.into_iter().zip(head_windows).zip(follows) {
            let entry = Tracked {
                batch: new.batch,
                target: Watched::new(new.window, new.target, follow),
                head: new.head.and_then(|head| Watched::new(head_window, head, head_follow)),
            };
            if entry.target.is_none() && entry.head.is_none() {
                tracked.remove(&new.id);
            } else {
                tracked.insert(new.id, entry);
            }
        }
    }
    // Whether another app's window is in front of what was just marked: the
    // person would see nothing, and the agent should know.
    look();
    refresh();
    if summary.on_screen > 0 || summary.cleared > 0 {
        start_watcher();
    }
    let hidden = scene().live().filter(|item| item.covered && new_ids.contains(&item.id)).count();
    let mut text = summary.text();
    if hidden > 0 {
        text.push_str(&format!(
            " {hidden} of the new ones {} hidden for now: another app's window covers what {} — bring the app forward with activate_app to show {}.",
            if hidden == 1 { "is" } else { "are" },
            if hidden == 1 { "it marks" } else { "they mark" },
            if hidden == 1 { "it" } else { "them" },
        ));
    }
    Ok(text)
}

/// What the watcher needs of an annotation just added.
struct Added {
    id: String,
    batch: u64,
    window: Option<isize>,
    target: Rect,
    head: Option<Rect>,
}

fn off_display(name: &str) -> DesktopError {
    DesktopError::new(format!("{name} is not on any display, so nothing was drawn"))
}

/// Take every annotation down: the person stopped the agent, or the server
/// is closing.
pub fn clear_all() {
    if overlay().is_none() {
        return;
    }
    scene().clear(&Clear::All, Instant::now());
    refresh();
}

/// What is drawn on screen right now: the shapes and the captions.
pub fn shapes() -> Vec<Rect> {
    let scene = scene();
    let shown = scene.live().filter(|item| !item.covered);
    shown.flat_map(|item| [Some(item.mark()), item.caption.as_ref().map(|caption| caption.rect)]).flatten().collect()
}

/// How many annotations are up, and how many of those are hidden right now
/// because another app's window covers what they mark.
pub fn on_screen() -> (usize, usize) {
    let scene = scene();
    (scene.live().count(), scene.live().filter(|item| item.covered).count())
}

/// Leave the overlay out of the screen capture that follows, and of any other
/// taken within `hold`. Returns once the compositor has taken it out.
pub fn hide_from_capture(hold: Duration) {
    let Some(hwnd) = overlay() else { return };
    if !VISIBLE.load(Ordering::SeqCst) {
        return;
    }
    EXCLUDED_UNTIL.fetch_max(clock() + hold.as_millis() as u64, Ordering::SeqCst);
    if !EXCLUDED.swap(true, Ordering::SeqCst) {
        set_affinity(hwnd, true);
        composed();
    }
}

/// Put the overlay in the screen capture that follows: wait until everything
/// has been drawn in, and undo `hide_from_capture`. False when nothing is up.
pub fn show_in_capture() -> bool {
    let Some(hwnd) = overlay() else { return false };
    let settles = scene().settles_at();
    let Some(settles) = settles else { return false };
    let wait = settles.saturating_duration_since(Instant::now()).min(Duration::from_secs(8));
    if !wait.is_zero() && !scene().instant {
        thread::sleep(wait + Duration::from_millis(40));
    }
    EXCLUDED_UNTIL.store(0, Ordering::SeqCst);
    if EXCLUDED.swap(false, Ordering::SeqCst) {
        set_affinity(hwnd, false);
    }
    composed();
    VISIBLE.load(Ordering::SeqCst)
}

fn set_affinity(hwnd: HWND, exclude: bool) {
    unsafe {
        let _ = SendMessageTimeoutW(
            hwnd,
            WM_ANNOTATE_AFFINITY,
            WPARAM(usize::from(exclude)),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            500,
            None,
        );
    }
}

/// Wait for the compositor to put two more frames on screen, so a change to
/// the overlay is in what a capture reads.
fn composed() {
    unsafe {
        let _ = DwmFlush();
        let _ = DwmFlush();
    }
}

/// Whether the person turned animations off (Settings › Accessibility ›
/// Visual effects › Animation effects).
pub(crate) fn reduce_motion() -> bool {
    let mut animations = windows::core::BOOL(1);
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut animations as *mut windows::core::BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && !animations.as_bool()
}

/// Find one target on screen: an element by its bounds (no hit test: nothing
/// is pressed, so what answers at its centre does not matter), or coordinates.
fn locate(desktop: &mut dyn Desktop, anchor: &Anchor) -> Result<(Place, Option<Follow>)> {
    let window_at = |x: f64, y: f64| WindowsDesktop::root_at(x, y).map(|root| root.0 as isize);
    match *anchor {
        Anchor::Element(id) => {
            let found = desktop.element_place(id)?;
            let (left, top, right, bottom) = found.rect;
            let rect = Rect::new(left, top, right, bottom);
            let point = rect.width() < 1.0 || rect.height() < 1.0;
            let rect = if point { Rect::at(rect.center().0, rect.center().1) } else { rect };
            Ok((Place { rect, point, window: found.window, name: format!("e{id}") }, found.follow))
        }
        Anchor::Point(x, y) => {
            Ok((Place { rect: Rect::at(x, y), point: true, window: window_at(x, y), name: format!("({x:.0}, {y:.0})") }, None))
        }
        Anchor::Rect(rect) => {
            let (x, y) = rect.center();
            let name = format!("({:.0}, {:.0})–({:.0}, {:.0})", rect.left, rect.top, rect.right, rect.bottom);
            Ok((Place { rect, point: false, window: window_at(x, y), name }, None))
        }
    }
}

/// The scale (pixels per 96-dpi pixel) and work area of the display a point
/// is on; None off every display.
pub(crate) fn display_at(x: f64, y: f64) -> Option<(f64, Rect)> {
    let point = POINT { x: x.round() as i32, y: y.round() as i32 };
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONULL) };
    if monitor.is_invalid() {
        return None;
    }
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool().then_some(())?;
    let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    let area = info.rcWork;
    Some((
        (f64::from(dpi_x.max(48)) / 96.0 * size_factor()).clamp(0.5, 6.0),
        Rect::new(f64::from(area.left), f64::from(area.top), f64::from(area.right), f64::from(area.bottom)),
    ))
}

/// `COMPUTER_USE_ANNOTATION_SCALE`: draw annotations this much larger (or
/// smaller) than the display's own scaling makes them, for a projector or a
/// screen recording. 0.5 to 3; 1 when unset.
fn size_factor() -> f64 {
    static FACTOR: LazyLock<f64> = LazyLock::new(|| {
        crate::identity::env_var("ANNOTATION_SCALE")
            .and_then(|raw| raw.trim().parse::<f64>().ok())
            .filter(|factor| factor.is_finite() && (0.5..=3.0).contains(factor))
            .unwrap_or(1.0)
    });
    *FACTOR
}

// -------------------------------------------------------------------- text

/// Captions and badge numbers in Segoe UI, drawn by GDI: white on black into
/// a bitmap of its own, whose brightness is the glyphs' coverage.
pub(crate) struct GdiText;

/// Text is drawn this many times too large and scaled down: GDI's own
/// antialiasing at caption sizes is coarse and snaps each letter to a whole
/// pixel, which leaves uneven gaps inside words.
const OVERSAMPLE: usize = 3;

impl TextEngine for GdiText {
    fn render(&self, text: &str, max_width: f64, size: f64, bold: bool) -> TextMask {
        let big = OVERSAMPLE as f64;
        let large = unsafe {
            render_text(text, (max_width * big).round().max(8.0) as i32, (size * big).round().max(6.0) as i32, bold)
        };
        large.map(|mask| shrink(&mask, OVERSAMPLE)).unwrap_or_default()
    }
}

/// A mask `by` times smaller: each pixel the mean of a `by` × `by` block.
fn shrink(mask: &TextMask, by: usize) -> TextMask {
    let (width, height) = (mask.width.div_ceil(by), mask.height.div_ceil(by));
    let mut alpha = vec![0u8; width * height];
    for (index, slot) in alpha.iter_mut().enumerate() {
        let (x, y) = (index % width * by, index / width * by);
        let mut sum = 0usize;
        for row in y..(y + by).min(mask.height) {
            for column in x..(x + by).min(mask.width) {
                sum += usize::from(mask.alpha[row * mask.width + column]);
            }
        }
        *slot = (sum / (by * by)) as u8;
    }
    TextMask { width, height, alpha }
}

unsafe fn render_text(text: &str, max_width: i32, size: i32, bold: bool) -> Option<TextMask> {
    unsafe {
        let hdc = CreateCompatibleDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let face = windows::core::HSTRING::from("Segoe UI");
        let font = CreateFontW(
            -size,
            0,
            0,
            0,
            if bold { 700 } else { 600 },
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
        // Wrapped at words, and inside a word too long for a line.
        let format = DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX | DT_LEFT | DT_TOP;
        let mut measured = RECT { left: 0, top: 0, right: max_width, bottom: 0 };
        let _ = DrawTextW(hdc, &mut wide, &mut measured, format | DT_CALCRECT);
        let width = measured.right.clamp(1, max_width.max(1)) + 1;
        let height = measured.bottom.clamp(1, 4000);
        let done = |mask: Option<TextMask>| {
            let _ = SelectObject(hdc, old_font);
            let _ = DeleteObject(font.into());
            let _ = DeleteDC(hdc);
            mask
        };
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
            _ => return done(None),
        };
        let old_bitmap = SelectObject(hdc, HGDIOBJ(dib.0));
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u8, (width * height * 4) as usize);
        pixels.fill(0);
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, COLORREF(0x00FF_FFFF));
        let mut rect = RECT { left: 0, top: 0, right: width, bottom: height };
        let _ = DrawTextW(hdc, &mut wide, &mut rect, format);
        let _ = GdiFlush();
        let alpha: Vec<u8> = pixels.chunks_exact(4).map(|pixel| pixel[0].max(pixel[1]).max(pixel[2])).collect();
        let _ = SelectObject(hdc, old_bitmap);
        let _ = DeleteObject(dib.into());
        done(Some(TextMask { width: width as usize, height: height as usize, alpha }))
    }
}

// ------------------------------------------------------------------ window

/// A layered window's pixels: the DIB section it is updated from.
pub(crate) struct Surface {
    hdc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

thread_local! {
    static SURFACE: RefCell<Option<Surface>> = const { RefCell::new(None) };
}

impl Surface {
    pub(crate) unsafe fn new(width: i32, height: i32) -> Option<Self> {
        unsafe {
            let hdc = CreateCompatibleDC(None);
            if hdc.is_invalid() {
                return None;
            }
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
                    let _ = DeleteDC(hdc);
                    return None;
                }
            };
            let old = SelectObject(hdc, HGDIOBJ(dib.0));
            Some(Self { hdc, dib, old, bits: bits as *mut u8, width, height })
        }
    }

    /// The pixels as `Canvas` draws them: premultiplied BGRA, top row first.
    pub(crate) fn pixels(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.width * self.height * 4) as usize) }
    }

    /// Take the pixels from the screen instead, from (left, top) on. Windows
    /// left out of captures are not in them.
    pub(crate) unsafe fn grab(&mut self, left: i32, top: i32) -> bool {
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return false;
            }
            let taken = BitBlt(self.hdc, 0, 0, self.width, self.height, Some(screen), left, top, SRCCOPY).is_ok();
            let _ = GdiFlush();
            ReleaseDC(None, screen);
            taken
        }
    }

    /// Put the pixels on screen as `hwnd`, with its top left corner at (left, top).
    pub(crate) unsafe fn present(&self, hwnd: HWND, left: i32, top: i32) {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&POINT { x: left, y: top }),
                Some(&SIZE { cx: self.width, cy: self.height }),
                Some(self.hdc),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    pub(crate) unsafe fn free(self) {
        unsafe {
            let _ = SelectObject(self.hdc, self.old);
            let _ = DeleteObject(self.dib.into());
            let _ = DeleteDC(self.hdc);
        }
    }
}

/// Start the overlay's thread and wait for its window.
fn start_overlay() -> Result<()> {
    let _starting = STARTING.lock().unwrap_or_else(|poison| poison.into_inner());
    if overlay().is_some() {
        return Ok(());
    }
    let (ready, opened) = std::sync::mpsc::channel();
    thread::Builder::new()
        .name("leadhand-annotations".into())
        .spawn(move || overlay_thread(ready))
        .map_err(|error| DesktopError::new(format!("could not start the annotation overlay: {error}")))?;
    match opened.recv_timeout(Duration::from_secs(3)) {
        Ok(true) => Ok(()),
        _ => Err(DesktopError::new("could not open the annotation overlay window, so nothing was drawn")),
    }
}

fn overlay_thread(ready: std::sync::mpsc::Sender<bool>) {
    unsafe {
        // Named after the identity, like the agent pointer's window.
        let identity = crate::identity::get();
        let class_name = windows::core::HSTRING::from(format!("{}Annotations", identity.agent_cursor_name));
        let class = windows::core::PCWSTR(class_name.as_ptr());
        let title = windows::core::HSTRING::from(format!("{} annotations", crate::SERVER_TITLE));
        let module = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(overlay_proc),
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
            1,
            1,
            None,
            None,
            Some(HINSTANCE(module.0)),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(_) => {
                let _ = ready.send(false);
                return;
            }
        };
        let _ = ShowWindow(hwnd, SW_HIDE);
        OVERLAY.store(hwnd.0 as isize, Ordering::SeqCst);
        let _ = ready.send(true);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        OVERLAY.store(0, Ordering::SeqCst);
        VISIBLE.store(false, Ordering::SeqCst);
    }
}

/// Ask the overlay to draw the scene as it is now.
fn refresh() {
    if let Some(hwnd) = overlay() {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_ANNOTATE_REFRESH, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ANNOTATE_REFRESH => {
                if frame(hwnd) {
                    let _ = SetTimer(Some(hwnd), FRAME_TIMER, FRAME_MS, None);
                } else {
                    let _ = KillTimer(Some(hwnd), FRAME_TIMER);
                }
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == FRAME_TIMER => {
                if !frame(hwnd) {
                    let _ = KillTimer(Some(hwnd), FRAME_TIMER);
                }
                LRESULT(0)
            }
            WM_ANNOTATE_AFFINITY => {
                let affinity = if wparam.0 == 1 { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
                LRESULT(isize::from(SetWindowDisplayAffinity(hwnd, affinity).is_ok()))
            }
            WM_DESTROY => {
                SURFACE.with(|cell| {
                    if let Some(surface) = cell.borrow_mut().take() {
                        surface.free();
                    }
                });
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Draw the scene as it is at this moment. True while it is still changing
/// (drawing in or fading), so the next frame is due.
unsafe fn frame(hwnd: HWND) -> bool {
    let now = Instant::now();
    let mut scene = scene();
    scene.prune(now);
    let hide = |scene: MutexGuard<'static, Scene>| {
        drop(scene);
        VISIBLE.store(false, Ordering::SeqCst);
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        SURFACE.with(|cell| {
            if let Some(surface) = cell.borrow_mut().take() {
                unsafe { surface.free() };
            }
        });
        false
    };
    let Some(bounds) = scene.bounds() else { return hide(scene) };
    // Whole pixels, so text and lines land on the pixel grid.
    let (left, top) = (bounds.left.floor() as i32, bounds.top.floor() as i32);
    let (width, height) = ((bounds.right.ceil() as i32 - left).max(1), (bounds.bottom.ceil() as i32 - top).max(1));
    if i64::from(width) * i64::from(height) > MOST_PIXELS {
        return hide(scene);
    }
    SURFACE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.as_ref().is_some_and(|surface| surface.width != width || surface.height != height)
            && let Some(old) = slot.take()
        {
            unsafe { old.free() };
        }
        if slot.is_none() {
            *slot = unsafe { Surface::new(width, height) };
        }
        let Some(surface) = slot.as_mut() else { return false };
        let mut canvas = Canvas::new(surface.pixels(), width as usize, height as usize, (f64::from(left), f64::from(top)));
        canvas.clear();
        scene.render(&mut canvas, now);
        let animating = scene.animating(now);
        unsafe {
            surface.present(hwnd, left, top);
            if !VISIBLE.swap(true, Ordering::SeqCst) {
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        animating
    })
}

// ----------------------------------------------------------------- watcher

pub(super) fn start_watcher() {
    if WATCHING.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    let spawned = thread::Builder::new().name("leadhand-annotations-watch".into()).spawn(|| {
        // Element positions are read through UI Automation, which is COM.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        loop {
            thread::sleep(WATCH_EVERY);
            let idle = scene().items.is_empty() && !EXCLUDED.load(Ordering::SeqCst) && !super::agent_cursor::tied();
            if idle {
                WATCHING.store(false, Ordering::SeqCst);
                // An annotate call may have added something just now and
                // found this thread still marked as watching.
                if (scene().items.is_empty() && !super::agent_cursor::tied())
                    || WATCHING.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err()
                {
                    return;
                }
            }
            look();
            // The agent pointer is kept honest from here too.
            super::agent_cursor::follow();
        }
    });
    if spawned.is_err() {
        WATCHING.store(false, Ordering::SeqCst);
    }
}

/// One look at everything annotated: expire what is due, drop what its window
/// or its content moved away from, hide what another app covers, and put the
/// overlay back into screen captures once no capture needs it out.
fn look() {
    let now = Instant::now();
    let (live, expired): (HashSet<String>, bool) = {
        let mut scene = scene();
        let expired = scene.expire(now);
        (scene.live().map(|item| item.id.clone()).collect(), expired)
    };
    let mut stale: Vec<(isize, u64)> = Vec::new();
    // Arrows whose head went stale: they go with it, whatever window they
    // start in.
    let mut pointless: Vec<String> = Vec::new();
    let mut covered: HashMap<String, bool> = HashMap::new();
    {
        let mut tracked = tracked();
        tracked.retain(|id, _| live.contains(id));
        let mut followed = 0usize;
        let from = LOOK_FROM.load(Ordering::Relaxed);
        let mut seen_followers = 0usize;
        for (id, entry) in tracked.iter_mut() {
            let batch = entry.batch;
            let mut gone = false;
            for (place, is_head) in [(entry.target.as_mut(), false), (entry.head.as_mut(), true)] {
                let Some(place) = place else { continue };
                // Each annotation remembers where its own window was, so a
                // later call's annotations on the moved window stay.
                let mut moved = !place.window_stayed();
                if !moved && place.follow.is_some() {
                    seen_followers += 1;
                    if seen_followers > from && followed < FOLLOWED_PER_LOOK {
                        followed += 1;
                        moved = place.element_moved();
                    }
                }
                if moved {
                    gone = true;
                    stale.push((place.window, batch));
                    if is_head {
                        pointless.push(id.clone());
                    }
                }
            }
            if !gone {
                let hidden = [&entry.target, &entry.head].into_iter().flatten().any(Watched::covered);
                covered.insert(id.clone(), hidden);
            }
        }
        // Next look goes on from where this one stopped, or starts over.
        LOOK_FROM.store(if from + followed >= seen_followers { 0 } else { from + followed }, Ordering::Relaxed);
    }
    let mut changed = expired;
    {
        let mut scene = scene();
        for (window, batch) in stale {
            changed |= scene.remove_window(window, batch, now) > 0;
        }
        changed |= scene.remove_ids(&pointless, now) > 0;
        for item in scene.items.iter_mut() {
            if let Some(now_covered) = covered.get(&item.id)
                && item.covered != *now_covered
            {
                item.covered = *now_covered;
                changed = true;
            }
        }
    }
    if changed {
        refresh();
    }
    if EXCLUDED.load(Ordering::SeqCst)
        && clock() >= EXCLUDED_UNTIL.load(Ordering::SeqCst)
        && EXCLUDED.swap(false, Ordering::SeqCst)
        && let Some(hwnd) = overlay()
    {
        set_affinity(hwnd, false);
    }
}

/// Whether another app's window is in front of `window` at `anchor`, or the
/// window is on another virtual desktop: the annotation would float over
/// something it does not describe.
pub(super) fn is_covered(window: HWND, anchor: (f64, f64)) -> bool {
    if WindowsDesktop::is_cloaked(window) {
        return true;
    }
    let owner = |hwnd: HWND| {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        pid
    };
    let Some(top) = WindowsDesktop::window_at(POINT { x: anchor.0.round() as i32, y: anchor.1.round() as i32 }) else {
        return false;
    };
    let root = unsafe { GetAncestor(top, GA_ROOT) };
    let pid = owner(root);
    root != window && pid != owner(window) && pid != std::process::id()
}
