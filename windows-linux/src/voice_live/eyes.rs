//! What the voice assistant sees: once a second, the display the person's
//! mouse is on, with their pointer drawn in (captures leave it out, and "what
//! is this?" is asked with it). A picture that did not change is not sent
//! again, except now and then so that it stays in the model's memory.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use image::RgbaImage;
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
use xcap::Monitor;

use super::{indicator, lock};
use crate::annotate::{Canvas, Color, Rect};
use crate::capture::{self, Capture, CaptureFormat, CaptureFrame};
use crate::live::{self, LiveError};

/// The model takes at most one picture a second.
const EVERY: Duration = Duration::from_secs(1);
const REMIND: Duration = Duration::from_secs(20);
const FORMAT: CaptureFormat = CaptureFormat::Jpeg(70);

/// Start looking. `wanted` turns it on and off; `seen` is told where the last
/// picture was taken, and `send` gets it as a JPEG.
pub fn start(
    wanted: Arc<AtomicBool>,
    seen: Arc<Mutex<Option<CaptureFrame>>>,
    send: impl Fn(Vec<u8>) + Send + 'static,
) {
    let _ = thread::Builder::new().name("leadhand-voice-eyes".into()).spawn(move || {
        let mut last: Option<(Vec<u8>, Instant)> = None;
        let mut failing = false;
        loop {
            if !wanted.load(Ordering::SeqCst) {
                // A new look starts with a new picture, whatever was sent before.
                last = None;
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            let began = Instant::now();
            match look() {
                Ok(capture) => {
                    failing = false;
                    *lock(&seen) = Some(capture.frame);
                    if last.as_ref().is_none_or(|(sent, at)| *sent != capture.bytes || at.elapsed() >= REMIND) {
                        last = Some((capture.bytes.clone(), Instant::now()));
                        send(capture.bytes);
                    }
                }
                Err(error) => {
                    if !failing {
                        eprintln!("leadhand: voice: cannot see the screen: {error}");
                    }
                    failing = true;
                }
            }
            thread::sleep(EVERY.saturating_sub(began.elapsed()));
        }
    });
}

fn look() -> Result<Capture, String> {
    let mut pointer = POINT::default();
    let _ = unsafe { GetCursorPos(&mut pointer) };
    let pointer = (f64::from(pointer.x), f64::from(pointer.y));
    let display = display_under(pointer);
    match live::painted(display, capture::DEFAULT_MAX_WIDTH, FORMAT, |image, frame| {
        paint(image, frame, pointer, indicator::place())
    }) {
        Ok(capture) => Ok(capture),
        Err(LiveError::Failed(error)) => Err(error),
        // No live capture here (HDR, a rotated display, a remote session): an
        // ordinary one, without the pointer.
        Err(LiveError::Unsupported) => {
            capture::capture_display(display, capture::DEFAULT_MAX_WIDTH, FORMAT).map_err(|error| error.to_string())
        }
    }
}

/// The part of the screen in `area` as it is now, small, to see whether
/// something in it moved. An ordinary capture: the live one belongs to the
/// thread that sends the pictures.
pub fn glance(area: Rect) -> Option<RgbaImage> {
    let monitors = Monitor::all().ok()?;
    let monitor = monitors.get(display_under(area.center()))?;
    capture::before_screen_read(Duration::from_millis(900));
    let mut image = monitor.capture_image().ok()?;
    let (left, top) = (f64::from(monitor.x().ok()?), f64::from(monitor.y().ok()?));
    if let Some(pill) = indicator::place() {
        let (width, height) = image.dimensions();
        let mut canvas = Canvas::new(&mut image, width as usize, height as usize, (left, top));
        canvas.fill_round_rect(pill.inflate(2.0), 0.0, Color::BLACK, 1.0);
    }
    let x = (area.left - left).clamp(0.0, f64::from(image.width())) as u32;
    let y = (area.top - top).clamp(0.0, f64::from(image.height())) as u32;
    let (width, height) = ((area.right - left) as u32, (area.bottom - top) as u32);
    let (width, height) = (width.min(image.width()).saturating_sub(x), height.min(image.height()).saturating_sub(y));
    (width > 8 && height > 8)
        .then(|| capture::downscale(image::imageops::crop_imm(&image, x, y, width, height).to_image(), 960))
}

/// Whether the view changed the way scrolling changes it. A blinking caret, a
/// clock, a control lighting up under the pointer are far less.
pub fn moved(before: &RgbaImage, after: &RgbaImage) -> bool {
    if before.dimensions() != after.dimensions() {
        return true;
    }
    let bright = |pixel: &image::Rgba<u8>| pixel.0[..3].iter().map(|&c| i32::from(c)).sum::<i32>() / 3;
    let changed = before.pixels().zip(after.pixels()).filter(|(a, b)| (bright(a) - bright(b)).abs() > 24).count();
    changed * 400 > before.pixels().len()
}

/// The index of the display a point is on, as the captures number them.
fn display_under((x, y): (f64, f64)) -> usize {
    let monitors = Monitor::all().unwrap_or_default();
    monitors
        .iter()
        .position(|monitor| {
            let (left, top) = (f64::from(monitor.x().unwrap_or(0)), f64::from(monitor.y().unwrap_or(0)));
            let (width, height) = (f64::from(monitor.width().unwrap_or(0)), f64::from(monitor.height().unwrap_or(0)));
            (left..left + width).contains(&x) && (top..top + height).contains(&y)
        })
        .unwrap_or(0)
}

/// Draw the pointer in, and cover the assistant's own indicator: it is not
/// what the person is asking about, and it never stops moving, so every
/// picture would count as new.
fn paint(image: &mut RgbaImage, frame: CaptureFrame, pointer: (f64, f64), indicator: Option<Rect>) {
    let (width, height) = image.dimensions();
    let scale = f64::from(width) / frame.width.max(1.0);
    let to_image = |x: f64, y: f64| ((x - frame.x) * scale, (y - frame.y) * scale);
    // Black, white and grey are the same in the canvas's BGRA and here.
    let mut canvas = Canvas::new(image, width as usize, height as usize, (0.0, 0.0));
    if let Some(rect) = indicator {
        let ((left, top), (right, bottom)) = (to_image(rect.left, rect.top), to_image(rect.right, rect.bottom));
        canvas.fill_round_rect(Rect::new(left, top, right, bottom), 0.0, Color { r: 32, g: 32, b: 32 }, 1.0);
    }
    // Large enough to be seen once the picture is scaled down.
    let size = (f64::from(width) / f64::from(capture::DEFAULT_MAX_WIDTH)).max(1.0) * 1.4;
    let (x, y) = to_image(pointer.0, pointer.1);
    let at = |dx: f64, dy: f64| (x + dx * size, y + dy * size);
    let outline = [
        at(0.0, 0.0),
        at(0.0, 17.0),
        at(4.0, 13.4),
        at(6.6, 19.2),
        at(9.4, 18.0),
        at(6.9, 12.4),
        at(12.2, 12.2),
        at(0.0, 0.0),
    ];
    canvas.stroke_path(&outline, 3.0 * size, Color::BLACK, 1.0, 1.0);
    canvas.fill_convex(&[outline[0], outline[1], outline[6]], Color::WHITE, 1.0);
    canvas.fill_convex(&[outline[2], outline[3], outline[4], outline[5]], Color::WHITE, 1.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_is_drawn_and_the_indicator_covered() {
        let green = image::Rgba([0, 200, 0, 255]);
        let mut image = RgbaImage::from_pixel(1400, 700, green);
        // A display at 2x, left of the main one.
        let frame = CaptureFrame { x: -700.0, y: 0.0, width: 700.0, height: 350.0 };
        paint(&mut image, frame, (-600.0, 100.0), Some(Rect::new(-400.0, 300.0, -300.0, 340.0)));
        assert_eq!(image.get_pixel(203, 210).0, [255, 255, 255, 255], "inside the arrow");
        assert_eq!(image.get_pixel(198, 210).0, [0, 0, 0, 255], "its outline");
        assert_eq!(image.get_pixel(700, 640).0, [32, 32, 32, 255], "the indicator");
        assert_eq!(*image.get_pixel(100, 100), green);
    }

    #[test]
    fn a_scrolled_page_is_told_from_a_blinking_caret() {
        // Lines of text on a dark page.
        let page = |offset: u32| {
            RgbaImage::from_fn(960, 500, |x, y| {
                let ink = (y + offset) % 20 < 6 && x % 7 < 3 && x < 300;
                image::Rgba(if ink { [220, 220, 220, 255] } else { [20, 20, 22, 255] })
            })
        };
        assert!(moved(&page(0), &page(9)));
        assert!(!moved(&page(0), &page(0)));
        let mut caret = page(0);
        (100..130).for_each(|y| (500..503).for_each(|x| caret.put_pixel(x, y, image::Rgba([255; 4]))));
        assert!(!moved(&page(0), &caret));
    }

    #[test]
    fn a_pointer_off_the_display_is_no_problem() {
        let mut image = RgbaImage::new(100, 50);
        let frame = CaptureFrame { x: 0.0, y: 0.0, width: 100.0, height: 50.0 };
        paint(&mut image, frame, (-5000.0, 9000.0), None);
        assert!(image.pixels().all(|pixel| pixel.0 == [0, 0, 0, 0]));
    }
}
