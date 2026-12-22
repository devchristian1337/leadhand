//! The indicator of a voice session: a small pill that stays on top of the
//! screen for as long as the assistant is there, and says whether it is
//! listening, thinking, speaking, working or off. It has two buttons
//! (microphone, close), can be dragged elsewhere, and never takes the keyboard
//! from the app the person is in.
//!
//! It is made of glass (`glass`): what is behind it shows through. To see
//! that, the pill itself has to stay out of every screen capture, so neither
//! screenshots nor recordings show it. With Windows' transparency effects
//! turned off it is solid, and captures show it again.

use std::cell::RefCell;
use std::collections::HashMap;
use std::f64::consts::TAU;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW,
    GetWindowDisplayAffinity, HWND_TOPMOST, IDC_ARROW, LoadCursorW, MA_NOACTIVATE, MSG, PostMessageW,
    PostQuitMessage, RegisterClassExW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetTimer,
    SetWindowDisplayAffinity, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, WDA_EXCLUDEFROMCAPTURE,
    WDA_NONE, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::glass::{self, Glass, SOFT_INK, Tone};
use super::lock;
use crate::annotate::{Canvas, Color, Rect, TextEngine, TextMask};
use crate::platform::annotate_overlay::{GdiText, Surface, display_at, reduce_motion, shapes};

const FRAME_MS: u32 = 33;
/// How often the pill puts itself back on top of other topmost windows, and
/// looks whether it may be see-through.
const RAISE_FRAMES: u64 = 60;

/// Once nothing behind the pill has changed for this many frames, it looks
/// there only every few, until something does.
const CALM_FRAMES: u32 = 30;
const CALM_EVERY: u32 = 3;

/// The window at 96 dpi: the pill, and room around it for its shadow.
const WIDTH: f64 = 428.0;
const HEIGHT: f64 = 92.0;
const MARGIN: f64 = 14.0;
/// Between the pill and the edges of the work area.
const GAP: f64 = 14.0;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Mood {
    #[default]
    Connecting,
    /// Waiting for the person to say something.
    Listening,
    /// The person is talking.
    Hearing,
    Thinking,
    Speaking,
    /// Running the tool of this name.
    Working(String),
    /// Escape was pressed twice.
    Stopped,
    Muted,
    Failed,
}

/// What the pill shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Status {
    pub mood: Mood,
    /// What is being said, or what went wrong. Empty for the mood's own hint.
    pub caption: String,
    pub muted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Press {
    Mute,
    Close,
}

/// How loud the person and the assistant are right now, 0 to 1.
pub type Levels = Box<dyn Fn() -> (f32, f32) + Send>;

// ------------------------------------------------------------------- words

fn italian() -> bool {
    // The primary language, whatever the country.
    (unsafe { GetUserDefaultUILanguage() }) & 0x3ff == 0x10
}

/// The title and, where nothing is being said, the line under it.
fn words(mood: &Mood, italian: bool) -> (&'static str, &'static str) {
    match (mood, italian) {
        (Mood::Connecting, false) => ("Connecting…", "You can already talk"),
        (Mood::Connecting, true) => ("Mi collego…", "Puoi già parlare"),
        (Mood::Listening, false) => ("Listening", "I can see your screen: go ahead"),
        (Mood::Listening, true) => ("Ti ascolto", "Vedo il tuo schermo: dimmi pure"),
        (Mood::Hearing, false) => ("I hear you…", ""),
        (Mood::Hearing, true) => ("Ti sento…", ""),
        (Mood::Thinking, false) => ("Thinking…", ""),
        (Mood::Thinking, true) => ("Sto pensando…", ""),
        (Mood::Speaking, false) => ("Speaking", ""),
        (Mood::Speaking, true) => ("Sto parlando", ""),
        (Mood::Working(tool), _) => (work(tool, italian), ""),
        (Mood::Stopped, false) => ("Stopped", "Tell me how to go on"),
        (Mood::Stopped, true) => ("Mi sono fermato", "Dimmi come continuare"),
        (Mood::Muted, false) => ("Microphone off", "I do not hear you or see the screen"),
        (Mood::Muted, true) => ("Microfono spento", "Non ti sento e non vedo lo schermo"),
        (Mood::Failed, false) => ("Something is wrong", ""),
        (Mood::Failed, true) => ("Qualcosa non va", ""),
    }
}

/// What a running tool looks like to the person.
fn work(tool: &str, italian: bool) -> &'static str {
    let action = tool.strip_prefix("browser_").unwrap_or(tool);
    let (english, translated) = match action {
        "click" | "right_click" | "perform_action" | "invoke_menu" => ("Clicking…", "Faccio clic…"),
        "type_text" | "set_value" | "fill" | "press_key" => ("Typing…", "Scrivo…"),
        "scroll" => ("Scrolling…", "Scorro…"),
        "drag" => ("Dragging…", "Trascino…"),
        "launch_app" | "activate_app" | "open_tab" | "navigate" => ("Opening…", "Apro…"),
        "show_tab" => ("Changing tab…", "Cambio scheda…"),
        "close_tabs" => ("Closing tabs…", "Chiudo le schede…"),
        "show_desktop" => ("Showing the desktop…", "Mostro il desktop…"),
        "set_window" => ("Arranging the window…", "Sistemo la finestra…"),
        "point_at" | "annotate" => ("Showing you…", "Ti mostro…"),
        "wait_for" => ("Waiting for the app…", "Aspetto l'app…"),
        _ => ("Reading the app…", "Leggo l'app…"),
    };
    if italian { translated } else { english }
}

/// The disc of a mood, dark enough for a white sign on it. None while nothing
/// goes on: its disc is plain glass.
fn color(mood: &Mood) -> Option<Color> {
    let (r, g, b) = match mood {
        Mood::Listening => (0, 152, 136),
        Mood::Hearing => (22, 162, 72),
        Mood::Thinking | Mood::Connecting => (204, 122, 0),
        Mood::Speaking => (98, 92, 235),
        Mood::Working(_) => (10, 128, 250),
        Mood::Stopped | Mood::Muted => return None,
        Mood::Failed => ALARM,
    };
    Some(Color { r, g, b })
}

const ALARM: (u8, u8, u8) = (240, 52, 46);

// ----------------------------------------------------------------- drawing

/// Text already rendered, so a frame that only moves the bars costs little.
#[derive(Default)]
struct Texts {
    masks: HashMap<(String, u32, bool), TextMask>,
}

impl Texts {
    fn line(&mut self, text: &str, size: f64, bold: bool) -> &TextMask {
        if self.masks.len() > 40 {
            self.masks.clear();
        }
        self.masks
            .entry((text.to_string(), (size * 10.0) as u32, bold))
            .or_insert_with(|| GdiText.render(text, 6000.0, size, bold))
    }

    /// `text` on one line no wider than `width`, keeping its end: of what is
    /// being said, that is the news.
    fn fit(&mut self, text: &str, size: f64, width: f64) -> String {
        let whole = text.split_whitespace().collect::<Vec<_>>().join(" ");
        // Far more than fits is not worth measuring piece by piece.
        let most = (width / size * 4.0) as usize;
        let skip = whole.chars().count().saturating_sub(most);
        let mut kept: String = whole.chars().skip(skip).collect();
        let mut cut = skip > 0;
        loop {
            let shown = if cut { format!("…{kept}") } else { kept.clone() };
            let measured = GdiText.render(&shown, 6000.0, size, false).width as f64;
            if measured <= width || kept.chars().count() < 2 {
                return shown;
            }
            cut = true;
            let drop = (((measured - width) / size) as usize).max(1);
            kept = kept.chars().skip(drop).collect();
            // From the start of a word, where one is near.
            if let Some(space) = kept.find(' ').filter(|&at| at < kept.len() / 2) {
                kept.drain(..=space);
            }
        }
    }
}

/// The corners of a work area the pill can stand in, the usual one first.
fn corners(area: Rect, scale: f64) -> [(f64, f64); 4] {
    let (left, right) = (area.left + (GAP - MARGIN) * scale, area.right - (WIDTH - MARGIN + GAP) * scale);
    let (top, bottom) = (area.top + (GAP - MARGIN) * scale, area.bottom - (HEIGHT - MARGIN + GAP) * scale);
    [(right, bottom), (left, bottom), (right, top), (left, top)]
}

/// Where the pill, usually at `home`, stands clear of what is drawn on the
/// screen; `home` too when no corner is clear.
fn clear_of(shapes: &[Rect], home: (f64, f64), area: Rect, scale: f64) -> (f64, f64) {
    let pill = Layout { scale }.pill();
    let free = |(left, top): (f64, f64)| {
        let there = Rect::sized(left + pill.left, top + pill.top, pill.width(), pill.height());
        shapes.iter().all(|shape| shape.overlap(&there) <= 0.0)
    };
    std::iter::once(home).chain(corners(area, scale)).find(|&spot| free(spot)).unwrap_or(home)
}

/// Where things are, in the window's own coordinates.
struct Layout {
    scale: f64,
}

impl Layout {
    fn pill(&self) -> Rect {
        Rect::new(
            MARGIN * self.scale,
            MARGIN * self.scale,
            (WIDTH - MARGIN) * self.scale,
            (HEIGHT - MARGIN) * self.scale,
        )
    }

    /// The middle of a button; both are as large as a finger needs.
    fn button(&self, press: Press) -> (f64, f64) {
        let pill = self.pill();
        let from_right = if press == Press::Close { 32.0 } else { 70.0 };
        (pill.right - from_right * self.scale, pill.center().1)
    }

    fn pressed(&self, x: f64, y: f64) -> Option<Press> {
        [Press::Mute, Press::Close].into_iter().find(|&press| {
            let (cx, cy) = self.button(press);
            (x - cx).hypot(y - cy) <= 19.0 * self.scale
        })
    }
}

/// What stands on the glass, in one frame. `ink` is the colour that can be
/// read on it; `time` is in seconds and only moves things.
fn draw(
    canvas: &mut Canvas,
    ink: Color,
    layout: &Layout,
    status: &Status,
    (mic, out): (f64, f64),
    hover: Option<Press>,
    time: f64,
    texts: &mut Texts,
    italian: bool,
) {
    let scale = layout.scale;
    let pill = layout.pill();
    let middle = pill.center().1;
    let center = (pill.left + 34.0 * scale, middle);
    sign(canvas, center, scale, &status.mood, ink, (mic, out), time);

    let left = pill.left + 66.0 * scale;
    let room = layout.button(Press::Mute).0 - 22.0 * scale - left;
    let (title, hint) = words(&status.mood, italian);
    let caption = if status.caption.trim().is_empty() { hint } else { status.caption.as_str() };
    if status.mood == Mood::Failed && !caption.is_empty() {
        // What went wrong and what to do about it needs the room more than a
        // title does; the disc says that something is wrong.
        let size = 12.0 * scale;
        let mut shown = caption.to_string();
        let mut mask = GdiText.render(&shown, room, size, false);
        while mask.height as f64 > pill.height() - 8.0 * scale && shown.chars().count() > 20 {
            let kept = shown.chars().count() * 9 / 10;
            shown = format!("{}…", shown.chars().take(kept).collect::<String>().trim_end_matches('…'));
            mask = GdiText.render(&shown, room, size, false);
        }
        canvas.blit_mask(&mask, left, middle - mask.height as f64 / 2.0, ink, 1.0);
    } else if caption.is_empty() {
        let mask = texts.line(title, 15.0 * scale, true);
        canvas.blit_mask(mask, left, middle - mask.height as f64 / 2.0, ink, 1.0);
    } else {
        let mask = texts.line(title, 15.0 * scale, true);
        canvas.blit_mask(mask, left, middle - 21.0 * scale, ink, 1.0);
        let shown = texts.fit(caption, 13.0 * scale, room);
        let mask = texts.line(&shown, 13.0 * scale, false);
        canvas.blit_mask(mask, left, middle + 1.0 * scale, ink, SOFT_INK);
    }

    for press in [Press::Mute, Press::Close] {
        let (x, y) = layout.button(press);
        let off = press == Press::Mute && status.muted;
        let (fill, opacity) = match hover == Some(press) {
            hovered if off => (Color::WHITE, if hovered { 1.0 } else { 0.92 }),
            hovered => (ink, if hovered { 0.24 } else { 0.12 }),
        };
        glass::bead(canvas, (x, y), 17.0 * scale, scale, fill, opacity);
        match press {
            Press::Close => {
                let reach = 5.0 * scale;
                canvas.stroke_path(&[(x - reach, y - reach), (x + reach, y + reach)], 1.8 * scale, ink, 1.0, 1.0);
                canvas.stroke_path(&[(x - reach, y + reach), (x + reach, y - reach)], 1.8 * scale, ink, 1.0, 1.0);
            }
            Press::Mute => microphone(canvas, (x, y), scale, ink, status.muted),
        }
    }
}

fn microphone(canvas: &mut Canvas, (x, y): (f64, f64), scale: f64, ink: Color, off: bool) {
    let ink = if off { Color { r: ALARM.0, g: ALARM.1, b: ALARM.2 } } else { ink };
    let at = |dx: f64, dy: f64| (x + dx * scale, y + dy * scale);
    let body = Rect::new(x - 2.8 * scale, y - 8.0 * scale, x + 2.8 * scale, y + 1.8 * scale);
    canvas.fill_round_rect(body, 2.8 * scale, ink, 1.0);
    let cradle: Vec<(f64, f64)> = (0..=12)
        .map(|step| {
            let angle = TAU / 2.0 * f64::from(step) / 12.0;
            at(5.6 * angle.cos(), -0.8 + 5.6 * angle.sin())
        })
        .collect();
    canvas.stroke_path(&cradle, 1.5 * scale, ink, 1.0, 1.0);
    canvas.stroke_path(&[at(0.0, 4.8), at(0.0, 7.6)], 1.5 * scale, ink, 1.0, 1.0);
    if off {
        canvas.stroke_path(&[at(-7.5, -7.5), at(7.5, 7.5)], 4.2 * scale, Color::WHITE, 1.0, 1.0);
        canvas.stroke_path(&[at(-7.5, -7.5), at(7.5, 7.5)], 1.8 * scale, ink, 1.0, 1.0);
    }
}

/// The disc on the left: what the assistant is doing, without reading.
fn sign(canvas: &mut Canvas, (x, y): (f64, f64), scale: f64, mood: &Mood, ink: Color, levels: (f64, f64), time: f64) {
    let radius = 21.0 * scale;
    let (fill, opacity, accent) = match color(mood) {
        Some(fill) => (fill, 0.94, Color::WHITE),
        None => (ink, 0.14, ink),
    };
    glass::bead(canvas, (x, y), radius, scale, fill, opacity);
    let bar = |canvas: &mut Canvas, dx: f64, half: f64, width: f64| {
        let rect = Rect::new(x + (dx - width / 2.0) * scale, y - half * scale, x + (dx + width / 2.0) * scale, y + half * scale);
        canvas.fill_round_rect(rect, width / 2.0 * scale, accent, 1.0);
    };
    match mood {
        Mood::Listening | Mood::Hearing | Mood::Speaking => {
            // Speech is quiet as a level goes: the root opens it up.
            let level = if *mood == Mood::Speaking { levels.1 } else { levels.0 };
            let level = (level * 4.0).sqrt().min(1.0);
            for (index, share) in [0.55, 0.85, 1.0, 0.75, 0.5].into_iter().enumerate() {
                let sway = (time * 7.0 + index as f64 * 1.7).sin() * 0.5 + 0.5;
                let breath = (time * 1.6 + index as f64 * 0.5).sin() * 0.5 + 0.5;
                let half = 2.2 + breath * 1.1 + 10.5 * level * share * (0.55 + 0.45 * sway);
                bar(canvas, (index as f64 - 2.0) * 5.4, half, 3.2);
            }
        }
        Mood::Thinking | Mood::Connecting => {
            for index in 0..3 {
                let beat = ((time * 5.0 - f64::from(index) * 0.8).sin() * 0.5 + 0.5).powi(2);
                let dot = Rect::at(x + f64::from(index - 1) * 9.0 * scale, y - beat * 3.0 * scale).inflate(3.0 * scale);
                canvas.fill_round_rect(dot, 3.0 * scale, accent, 0.45 + 0.55 * beat);
            }
        }
        Mood::Working(_) => {
            let arc = |from: f64, share: f64| -> Vec<(f64, f64)> {
                (0..=24)
                    .map(|step| {
                        let angle = from + TAU * share * f64::from(step) / 24.0;
                        (x + 11.0 * scale * angle.cos(), y + 11.0 * scale * angle.sin())
                    })
                    .collect()
            };
            canvas.stroke_path(&arc(0.0, 1.0), 3.0 * scale, accent, 0.25, 1.0);
            canvas.stroke_path(&arc(time * 5.0, 0.3), 3.0 * scale, accent, 1.0, 1.0);
        }
        Mood::Stopped => {
            canvas.fill_round_rect(Rect::at(x, y).inflate(6.5 * scale), 2.0 * scale, accent, 1.0);
        }
        Mood::Muted => {
            for index in 0..5 {
                bar(canvas, f64::from(index - 2) * 5.4, 1.6, 3.2);
            }
        }
        Mood::Failed => {
            let stem = Rect::new(x - 1.7 * scale, y - 9.0 * scale, x + 1.7 * scale, y + 3.0 * scale);
            canvas.fill_round_rect(stem, 1.7 * scale, accent, 1.0);
            canvas.fill_round_rect(Rect::at(x, y + 7.8 * scale).inflate(2.0 * scale), 2.0 * scale, accent, 1.0);
        }
    }
}

// ------------------------------------------------------------------ window

/// Where the pill is on screen, for the pictures the model gets.
static PLACE: Mutex<Option<Rect>> = Mutex::new(None);

pub fn place() -> Option<Rect> {
    *lock(&PLACE)
}

struct Pill {
    status: Arc<Mutex<Status>>,
    levels: Levels,
    press: Box<dyn Fn(Press) + Send>,
    surface: Option<Surface>,
    /// The glass it is made of, and whether one sees through it.
    pane: Option<Pane>,
    clear: bool,
    texts: Texts,
    scale: f64,
    left: i32,
    top: i32,
    /// Where it stands when nothing is drawn there: its usual corner, or
    /// where the person dragged it.
    home: (f64, f64),
    /// The display it is on, less the taskbar.
    area: Rect,
    /// Where the button went down, on screen and from the window's corner,
    /// and whether the pointer moved far enough since to drag the pill.
    held: Option<(POINT, (i32, i32), bool)>,
    began: Instant,
    frames: u64,
    title: String,
    /// Levels as shown: up at once, down slowly.
    shown: (f64, f64),
    /// What the last frame showed, to leave a still pill alone.
    drawn: Option<(Status, Option<Press>)>,
    still: bool,
    italian: bool,
}

/// The glass as last drawn, and what is behind it.
struct Pane {
    lens: Glass,
    /// Takes the picture of what is behind the pill.
    behind: Surface,
    /// That picture as it was in the last frame.
    seen: Vec<u8>,
    drawn: Vec<u8>,
    tone: Option<Tone>,
    /// Nothing would change if it were drawn again.
    settled: bool,
    /// Where it last looked, and for how many frames nothing changed there.
    place: (i32, i32),
    calm: u32,
}

impl Pane {
    fn new(width: i32, height: i32, scale: f64) -> Option<Self> {
        let behind = unsafe { Surface::new(width, height) }?;
        let lens = Glass::new(width as usize, height as usize, Layout { scale }.pill(), scale);
        let size = (width * height * 4) as usize;
        Some(Self { lens, behind, seen: Vec::new(), drawn: vec![0; size], tone: None, settled: false, place: (0, 0), calm: 0 })
    }

    /// Look behind the pill at (left, top), and draw the glass if that or
    /// its tone changed. Returns the colour to write on it with.
    fn draw(&mut self, place: (i32, i32), clear: bool, at_once: bool) -> Color {
        self.calm = if place == self.place { self.calm.saturating_add(1) } else { 0 };
        self.place = place;
        if self.settled && self.calm > CALM_FRAMES && !self.calm.is_multiple_of(CALM_EVERY) {
            return self.ink();
        }
        // A picture that fails (a locked screen) leaves the last one.
        if !clear || (!unsafe { self.behind.grab(place.0, place.1) } && self.seen.is_empty()) {
            let Color { r, g, b } = glass::SOLID;
            self.behind.pixels().chunks_exact_mut(4).for_each(|pixel| pixel.copy_from_slice(&[b, g, r, 0]));
        }
        let behind = self.behind.pixels();
        let same = self.seen == behind;
        if !same {
            self.seen.clear();
            self.seen.extend_from_slice(behind);
            self.calm = 0;
        }
        if !same || !self.settled {
            let tone = self.lens.render(&self.seen, self.tone, at_once, &mut self.drawn);
            self.settled = same && self.tone == Some(tone);
            self.tone = Some(tone);
        }
        self.ink()
    }

    fn ink(&self) -> Color {
        self.tone.map_or(Color::WHITE, |tone| tone.ink())
    }
}

/// Whether the person has Windows' transparency effects on (Settings ›
/// Personalization › Colors).
fn transparency() -> bool {
    let (mut on, mut size) = (1u32, 4u32);
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut on as *mut u32).cast()),
            Some(&mut size),
        )
    };
    read.is_err() || on != 0
}

/// Leave the window out of screen captures, so that what is behind it can be
/// seen, or put it back. Returns whether it is left out: Windows before 10
/// 2004 would show a black window instead.
fn leave_out(hwnd: HWND, out: bool) -> bool {
    let mut now = 0;
    unsafe {
        let _ = SetWindowDisplayAffinity(hwnd, if out { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE });
        let left_out = GetWindowDisplayAffinity(hwnd, &mut now).is_ok() && now == WDA_EXCLUDEFROMCAPTURE.0;
        if out && !left_out {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
        }
        left_out
    }
}

thread_local! {
    static PILL: RefCell<Option<Pill>> = const { RefCell::new(None) };
}

fn class_name() -> HSTRING {
    HSTRING::from(format!("{}Voice", crate::identity::get().agent_cursor_name))
}

/// Close the session that is already running, if there is one.
pub fn close_running() -> bool {
    let class = class_name();
    match unsafe { FindWindowW(PCWSTR(class.as_ptr()), None) } {
        Ok(window) => unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok(),
        Err(_) => false,
    }
}

/// Put the pill up, on the display the person's mouse is on. It stays until
/// the process ends.
pub fn start(status: Arc<Mutex<Status>>, levels: Levels, press: impl Fn(Press) + Send + 'static) {
    let _ = thread::Builder::new().name("leadhand-voice-indicator".into()).spawn(move || {
        PILL.with(|cell| {
            *cell.borrow_mut() = Some(Pill {
                status,
                levels,
                press: Box::new(press),
                surface: None,
                pane: None,
                clear: false,
                texts: Texts::default(),
                scale: 1.0,
                left: 0,
                top: 0,
                home: (0.0, 0.0),
                area: Rect::at(0.0, 0.0),
                held: None,
                began: Instant::now(),
                frames: 0,
                title: String::new(),
                shown: (0.0, 0.0),
                drawn: None,
                still: reduce_motion(),
                italian: italian(),
            });
        });
        unsafe { message_loop() };
    });
}

unsafe fn message_loop() {
    unsafe {
        let class_name = class_name();
        let class = PCWSTR(class_name.as_ptr());
        let module = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(pill_proc),
            hInstance: HINSTANCE(module.0),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        let title = HSTRING::from(crate::SERVER_TITLE);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(HINSTANCE(module.0)),
            None,
        ) else {
            eprintln!("leadhand: voice: could not open the indicator");
            return;
        };
        let mut pointer = POINT::default();
        let _ = GetCursorPos(&mut pointer);
        with(|pill| {
            pill.settle(f64::from(pointer.x), f64::from(pointer.y));
            pill.clear = transparency() && leave_out(hwnd, true);
            pill.frame(hwnd);
        });
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), 1, FRAME_MS, None);
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn with<T>(work: impl FnOnce(&mut Pill) -> T) -> Option<T> {
    // A message sent while another is handled finds the pill in use.
    PILL.with(|cell| cell.try_borrow_mut().ok().and_then(|mut pill| pill.as_mut().map(work)))
}

impl Pill {
    /// The pill's usual place, in the lower right corner of the display a
    /// point is on: the lower middle is where chats and prompts are typed.
    fn settle(&mut self, x: f64, y: f64) {
        let Some((scale, area)) = display_at(x, y).or_else(|| display_at(0.0, 0.0)) else { return };
        if scale != self.scale {
            let pane = self.pane.take().map(|pane| pane.behind);
            self.surface.take().into_iter().chain(pane).for_each(|surface| unsafe { surface.free() });
        }
        self.scale = scale;
        self.area = area;
        self.home = corners(area, scale)[0];
        (self.left, self.top) = (self.home.0.round() as i32, self.home.1.round() as i32);
        self.drawn = None;
    }

    /// Glide out from over something the assistant marked on the screen, and
    /// back once that is gone.
    fn make_way(&mut self) {
        if self.held.is_some() {
            return;
        }
        let (x, y) = clear_of(&shapes(), self.home, self.area, self.scale);
        let step = |from: i32, to: f64| {
            let left = to - f64::from(from);
            if left.abs() < 2.0 || self.still { to.round() as i32 } else { from + (left * 0.3).round() as i32 }
        };
        let next = (step(self.left, x), step(self.top, y));
        if next != (self.left, self.top) {
            (self.left, self.top) = next;
            self.drawn = None;
        }
    }

    fn hover(&self, pointer: POINT) -> Option<Press> {
        Layout { scale: self.scale }.pressed(f64::from(pointer.x - self.left), f64::from(pointer.y - self.top))
    }

    fn frame(&mut self, hwnd: HWND) {
        self.frames += 1;
        if self.frames.is_multiple_of(RAISE_FRAMES) {
            let _ = unsafe { SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
            let clear = transparency();
            if clear != self.clear {
                self.clear = leave_out(hwnd, clear);
            }
        }
        self.make_way();
        let status = lock(&self.status).clone();
        let mut pointer = POINT::default();
        let _ = unsafe { GetCursorPos(&mut pointer) };
        let hover = self.hover(pointer);
        let (mic, out) = (self.levels)();
        let follow = |shown: f64, now: f32| f64::from(now).max(shown * 0.82);
        self.shown = (follow(self.shown.0, mic), follow(self.shown.1, out));
        let quiet = matches!(status.mood, Mood::Muted | Mood::Stopped | Mood::Failed);
        let now = (status, hover);
        let (width, height) = ((WIDTH * self.scale).round() as i32, (HEIGHT * self.scale).round() as i32);
        if self.surface.is_none() {
            self.surface = unsafe { Surface::new(width, height) };
        }
        if self.pane.is_none() {
            self.pane = Pane::new(width, height, self.scale);
        }
        let (Some(surface), Some(pane)) = (self.surface.as_mut(), self.pane.as_mut()) else { return };
        let ink = pane.draw((self.left, self.top), self.clear, self.still);
        if quiet && pane.settled && self.drawn.as_ref() == Some(&now) {
            return;
        }
        surface.pixels().copy_from_slice(&pane.drawn);
        let layout = Layout { scale: self.scale };
        let time = if self.still { 0.0 } else { self.began.elapsed().as_secs_f64() };
        let mut canvas = Canvas::new(surface.pixels(), width as usize, height as usize, (0.0, 0.0));
        draw(&mut canvas, ink, &layout, &now.0, self.shown, hover, time, &mut self.texts, self.italian);
        unsafe { surface.present(hwnd, self.left, self.top) };
        let (left, top) = (f64::from(self.left), f64::from(self.top));
        let pill = layout.pill();
        *lock(&PLACE) = Some(Rect::sized(left + pill.left, top + pill.top, pill.width(), pill.height()));
        // For screen readers, and for anything that looks the window up.
        let title = format!("{}: {}", crate::SERVER_TITLE, words(&now.0.mood, self.italian).0);
        if title != self.title {
            let _ = unsafe { SetWindowTextW(hwnd, &HSTRING::from(title.as_str())) };
            self.title = title;
        }
        self.drawn = Some(now);
    }

    fn moved(&mut self, hwnd: HWND, pointer: POINT) {
        let Some((from, grip, dragging)) = self.held else { return };
        let far = (pointer.x - from.x).abs().max((pointer.y - from.y).abs());
        if dragging || f64::from(far) > 5.0 * self.scale {
            self.held = Some((from, grip, true));
            (self.left, self.top) = (pointer.x - grip.0, pointer.y - grip.1);
            self.home = (f64::from(self.left), f64::from(self.top));
            if let Some((_, area)) = display_at(f64::from(pointer.x), f64::from(pointer.y)) {
                self.area = area;
            }
            self.drawn = None;
            self.frame(hwnd);
        }
    }

    fn released(&mut self, pointer: POINT) {
        if let Some((from, _, false)) = self.held.take()
            && let Some(press) = self.hover(pointer)
            && self.hover(from) == Some(press)
        {
            (self.press)(press);
        }
    }
}

unsafe extern "system" fn pill_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let pointer = || {
        let mut point = POINT::default();
        let _ = unsafe { GetCursorPos(&mut point) };
        point
    };
    unsafe {
        match msg {
            WM_TIMER => {
                with(|pill| pill.frame(hwnd));
                LRESULT(0)
            }
            // A click on the pill leaves the keyboard where it is.
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_LBUTTONDOWN => {
                SetCapture(hwnd);
                let at = pointer();
                with(|pill| pill.held = Some((at, (at.x - pill.left, at.y - pill.top), false)));
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                with(|pill| pill.moved(hwnd, pointer()));
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                with(|pill| pill.released(pointer()));
                LRESULT(0)
            }
            WM_DISPLAYCHANGE => {
                with(|pill| {
                    let (x, y) = (f64::from(pill.left) + WIDTH * pill.scale / 2.0, f64::from(pill.top));
                    pill.settle(x, y);
                });
                LRESULT(0)
            }
            WM_CLOSE => {
                with(|pill| (pill.press)(Press::Close));
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                *lock(&PLACE) = None;
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Dwm::DwmFlush;

    use super::*;

    fn moods() -> Vec<Mood> {
        vec![
            Mood::Connecting,
            Mood::Listening,
            Mood::Hearing,
            Mood::Thinking,
            Mood::Speaking,
            Mood::Working("click".into()),
            Mood::Stopped,
            Mood::Muted,
            Mood::Failed,
        ]
    }

    /// Things a pill may stand over: a wallpaper, a white page of text and
    /// dark code. BGRA, as the screen is read.
    fn scenes(width: usize, height: usize, scale: f64) -> [Vec<u8>; 3] {
        let paint = |color: &dyn Fn(f64, f64) -> [f64; 3]| -> Vec<u8> {
            let at = |index: usize| ((index % width) as f64 / scale, (index / width) as f64 / scale);
            let pixels = (0..width * height).map(|index| color(at(index).0, at(index).1));
            pixels.flat_map(|[r, g, b]| [b as u8, g as u8, r as u8, 0]).collect()
        };
        let line = |x: f64, y: f64| y % 18.0 < 9.0 && (x * 0.9 + (y / 18.0).floor() * 31.0) % 46.0 < 37.0 && x % 7.0 < 4.0;
        [
            paint(&|x, y| {
                let wave = ((x + y * 1.6) / 42.0).sin() * 0.5 + 0.5;
                let sun = (1.0 - (x - 330.0).hypot(y - 30.0) / 90.0).max(0.0);
                [20.0 + 60.0 * wave + 170.0 * sun, 80.0 + 110.0 * wave + 50.0 * sun, 215.0 - 60.0 * wave - 90.0 * sun]
            }),
            paint(&|x, y| if line(x, y) { [60.0; 3] } else { [252.0; 3] }),
            paint(&|x, y| match line(x, y) {
                true if (y / 18.0) as i32 % 2 == 0 => [230.0, 150.0, 90.0],
                true => [120.0, 190.0, 240.0],
                false => [24.0, 25.0, 30.0],
            }),
        ]
    }

    /// Every mood drawn one under the other, over each of the scenes.
    /// `LEADHAND_PILL_PNG` keeps the pictures, to look at after changing how
    /// the pill is drawn.
    #[test]
    fn every_mood_is_drawn_and_looks_different() {
        for (scale, name) in [(1.0, "1x"), (1.5, "150")] {
            let layout = Layout { scale };
            let (width, height) = ((WIDTH * scale) as usize, (HEIGHT * scale) as usize);
            let lens = Glass::new(width, height, layout.pill(), scale);
            let mut texts = Texts::default();
            for (scene, behind) in scenes(width, height, scale).into_iter().enumerate() {
                let mut glass = vec![0u8; width * height * 4];
                let ink = lens.render(&behind, None, true, &mut glass).ink();
                let mut sheet: Vec<u8> = Vec::new();
                let mut seen: Vec<Vec<u8>> = Vec::new();
                for mood in moods() {
                    let caption = match mood {
                        Mood::Hearing => "Come faccio a cambiare la lingua di questo programma senza perdere le impostazioni che ho",
                        Mood::Speaking => "Certo: apri le impostazioni in alto a destra.",
                        Mood::Failed => "nessun microfono: controlla che sia collegato e che Windows permetta di usarlo",
                        _ => "",
                    };
                    let status = Status { muted: mood == Mood::Muted, mood, caption: caption.into() };
                    let mut pixels = glass.clone();
                    let mut canvas = Canvas::new(&mut pixels, width, height, (0.0, 0.0));
                    let hover = (status.mood == Mood::Listening).then_some(Press::Close);
                    draw(&mut canvas, ink, &layout, &status, (0.12, 0.12), hover, 1.3, &mut texts, true);
                    assert!(pixels != glass, "{:?} drew nothing", status.mood);
                    assert!(!seen.contains(&pixels), "{:?} looks like another mood", status.mood);
                    // Over the scene, in RGB order.
                    sheet.extend(pixels.chunks_exact(4).zip(behind.chunks_exact(4)).flat_map(|(p, under)| {
                        let over = |i: usize| (u32::from(p[i]) + u32::from(under[i]) * (255 - u32::from(p[3])) / 255) as u8;
                        [over(2), over(1), over(0), 255]
                    }));
                    seen.push(pixels);
                }
                if let Ok(folder) = std::env::var("LEADHAND_PILL_PNG") {
                    let image = image::RgbaImage::from_raw(width as u32, (height * seen.len()) as u32, sheet).unwrap();
                    image.save(format!("{folder}/pill-{name}-{scene}.png")).unwrap();
                }
            }
        }
    }

    #[test]
    fn a_white_sign_can_be_seen_on_every_disc() {
        let light = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        };
        for mood in moods() {
            let Some(disc) = color(&mood) else { continue };
            let contrast = 1.05 / (0.2126 * light(disc.r) + 0.7152 * light(disc.g) + 0.0722 * light(disc.b) + 0.05);
            assert!(contrast >= 3.0, "{mood:?}: {contrast}");
        }
    }

    /// The real pill on the real screen, for two seconds. By hand:
    /// `LEADHAND_PILL_PNG=folder cargo test --release on_the_real_screen -- --ignored --nocapture`
    /// keeps what a capture shows there, and what the person sees.
    #[test]
    #[ignore = "opens a window on this screen"]
    fn on_the_real_screen() {
        let status = Arc::new(Mutex::new(Status { mood: Mood::Listening, ..Default::default() }));
        start(Arc::clone(&status), Box::new(|| (0.1, 0.1)), |_| {});
        thread::sleep(std::time::Duration::from_millis(1500));
        let place = place().expect("the pill is up");
        let class = class_name();
        let window = unsafe { FindWindowW(PCWSTR(class.as_ptr()), None) }.expect("its window");
        let mut affinity = 0;
        unsafe { GetWindowDisplayAffinity(window, &mut affinity) }.unwrap();
        assert_eq!(affinity == WDA_EXCLUDEFROMCAPTURE.0, transparency(), "see-through only when left out of captures");
        let (width, height) = (place.width() as i32 + 80, place.height() as i32 + 60);
        let mut shot = unsafe { Surface::new(width, height) }.unwrap();
        let began = Instant::now();
        (0..30).for_each(|_| assert!(unsafe { shot.grab(place.left as i32 - 40, place.top as i32 - 30) }));
        println!("place {place:?}; one look behind it takes {:?}", began.elapsed() / 30);
        let Ok(folder) = std::env::var("LEADHAND_PILL_PNG") else { return };
        let mut keep = |name: &str| {
            assert!(unsafe { shot.grab(place.left as i32 - 40, place.top as i32 - 30) });
            let rgba = shot.pixels().chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
            let image = image::RgbaImage::from_raw(width as u32, height as u32, rgba).unwrap();
            image.save(format!("{folder}/{name}.png")).unwrap();
        };
        keep("captured");
        // Let into captures only until the next frame that looks behind it.
        unsafe {
            let _ = SetWindowDisplayAffinity(window, WDA_NONE);
            let _ = DwmFlush();
            let _ = DwmFlush();
        }
        keep("seen");
    }

    #[test]
    fn a_long_caption_keeps_its_end_from_a_whole_word() {
        let mut texts = Texts::default();
        let long = "uno due tre quattro cinque sei sette otto nove dieci undici dodici tredici quattordici quindici";
        let shown = texts.fit(long, 13.0, 180.0);
        assert!(shown.starts_with('…') && shown.ends_with("quindici"), "{shown}");
        assert!(long.contains(&format!(" {}", shown.trim_start_matches('…'))), "{shown}");
        assert!(GdiText.render(&shown, 6000.0, 13.0, false).width <= 180);
        assert_eq!(texts.fit("ciao\n  a tutti", 13.0, 180.0), "ciao a tutti");
    }

    #[test]
    fn the_pill_stands_clear_of_what_is_marked() {
        let area = Rect::new(0.0, 0.0, 1920.0, 1032.0);
        let usual = corners(area, 1.0)[0];
        assert_eq!(clear_of(&[], usual, area, 1.0), usual);
        let mark = Rect::new(1800.0, 960.0, 1850.0, 980.0);
        let there = clear_of(&[mark], usual, area, 1.0);
        assert_eq!(there, corners(area, 1.0)[1], "the lower left corner");
        assert_eq!(clear_of(&[mark], (600.0, 300.0), area, 1.0), (600.0, 300.0), "dragged elsewhere, it stays");
        assert_eq!(clear_of(&[area], usual, area, 1.0), usual, "nowhere to go");
    }

    #[test]
    fn the_buttons_are_where_they_are_drawn() {
        for scale in [1.0, 2.25] {
            let layout = Layout { scale };
            for press in [Press::Mute, Press::Close] {
                let (x, y) = layout.button(press);
                assert_eq!(layout.pressed(x + 10.0 * scale, y), Some(press));
            }
            assert_eq!(layout.pressed(60.0 * scale, HEIGHT / 2.0 * scale), None);
        }
    }

    #[test]
    fn every_mood_has_words_in_both_languages() {
        for mood in moods() {
            assert!(!words(&mood, true).0.is_empty());
            assert_ne!(words(&mood, true).0, words(&mood, false).0);
        }
        assert_eq!(work("browser_fill", false), "Typing…");
        assert_eq!(work("get_app_state", true), "Leggo l'app…");
    }
}
