//! Waiting for the person's own click, for point_at's `wait: "click"`.
//!
//! In a guided task the agent points at a control and the person presses it
//! themselves. Their mouse is read from the hardware state (`GetAsyncKeyState`
//! and `GetCursorPos` on Windows), the way user_stop reads Escape: there is no
//! hook, so nothing of theirs is delayed or swallowed. Linux has no reader
//! yet, and says so.

use std::time::{Duration, Instant};

/// How often the mouse is read. A physical click holds the button far longer.
const POLL: Duration = Duration::from_millis(10);
/// A bare point has no rectangle: a click this close to it counts.
pub const NEAR_RADIUS: f64 = 24.0;

/// Where a click counts as a click on the target, in screen coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Area {
    /// An element's rectangle.
    Rect { left: f64, top: f64, right: f64, bottom: f64 },
    /// A point given as coordinates, or text read by OCR.
    Near { x: f64, y: f64 },
}

impl Area {
    pub fn contains(self, x: f64, y: f64) -> bool {
        match self {
            Self::Rect { left, top, right, bottom } => x >= left && x < right && y >= top && y < bottom,
            Self::Near { x: cx, y: cy } => (x - cx).hypot(y - cy) <= NEAR_RADIUS,
        }
    }
}

/// Follows the primary mouse button across readings. A click is a press that
/// began on the target and was let go there. A button already held when the
/// wait started is not one, nor is a press that began elsewhere and was
/// dragged in, nor one dragged off before it was let go.
#[derive(Default)]
pub struct ClickWatch {
    seen_up: bool,
    pressed_inside: Option<bool>,
}

impl ClickWatch {
    /// One reading of the button and of whether the pointer is on the target.
    /// True once the person has clicked it.
    pub fn step(&mut self, down: bool, inside: bool) -> bool {
        match (down, self.pressed_inside) {
            (false, Some(began_inside)) => {
                self.pressed_inside = None;
                began_inside && inside
            }
            (false, None) => {
                self.seen_up = true;
                false
            }
            (true, None) if self.seen_up => {
                self.pressed_inside = Some(inside);
                false
            }
            (true, _) => false,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Clicked(Duration),
    TimedOut,
    /// The person pressed Escape twice.
    Stopped,
}

/// Whether this platform can read the person's mouse.
pub fn available() -> bool {
    read().is_some()
}

/// Block until the person clicks inside `area`, `limit` passes, or `stopped`
/// says they took over.
pub fn wait(area: Area, limit: Duration, stopped: &dyn Fn() -> bool) -> Outcome {
    let started = Instant::now();
    let mut watch = ClickWatch::default();
    loop {
        if stopped() {
            return Outcome::Stopped;
        }
        if let Some((down, x, y)) = read()
            && watch.step(down, area.contains(x, y))
        {
            return Outcome::Clicked(started.elapsed());
        }
        let left = limit.saturating_sub(started.elapsed());
        if left.is_zero() {
            return Outcome::TimedOut;
        }
        std::thread::sleep(POLL.min(left));
    }
}

/// The primary button's state and the pointer's position, in the coordinates
/// element rectangles use.
#[cfg(windows)]
fn read() -> Option<(bool, f64, f64)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SM_SWAPBUTTON};

    // GetAsyncKeyState names the physical buttons; with the buttons swapped
    // (left-handed), the one the person clicks with is the right one.
    let primary = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 { VK_RBUTTON } else { VK_LBUTTON };
    let down = unsafe { GetAsyncKeyState(i32::from(primary.0)) } < 0;
    let mut at = POINT::default();
    unsafe { GetCursorPos(&mut at) }.ok()?;
    Some((down, f64::from(at.x), f64::from(at.y)))
}

#[cfg(not(windows))]
fn read() -> Option<(bool, f64, f64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clicks(readings: &[(bool, bool)]) -> bool {
        let mut watch = ClickWatch::default();
        readings.iter().any(|&(down, inside)| watch.step(down, inside))
    }

    #[test]
    fn a_press_and_release_on_the_target_is_a_click() {
        assert!(clicks(&[(false, true), (true, true), (true, true), (false, true)]));
    }

    #[test]
    fn a_button_already_held_when_the_wait_starts_is_not_a_click() {
        assert!(!clicks(&[(true, true), (false, true)]));
        // The next full press is.
        assert!(clicks(&[(true, true), (false, true), (true, true), (false, true)]));
    }

    #[test]
    fn a_press_elsewhere_is_not_a_click_even_when_dragged_onto_the_target() {
        assert!(!clicks(&[(false, false), (true, false), (true, true), (false, true)]));
    }

    #[test]
    fn a_press_dragged_off_the_target_is_not_a_click() {
        assert!(!clicks(&[(false, true), (true, true), (true, false), (false, false)]));
    }

    #[test]
    fn hovering_without_pressing_is_not_a_click() {
        assert!(!clicks(&[(false, false), (false, true), (false, true)]));
    }

    #[test]
    fn a_rectangle_takes_its_inside_and_a_point_its_surroundings() {
        let rect = Area::Rect { left: 10.0, top: 20.0, right: 110.0, bottom: 60.0 };
        assert!(rect.contains(10.0, 20.0));
        assert!(rect.contains(109.0, 59.0));
        assert!(!rect.contains(110.0, 40.0));
        assert!(!rect.contains(50.0, 19.0));
        let near = Area::Near { x: 100.0, y: 100.0 };
        assert!(near.contains(110.0, 110.0));
        assert!(!near.contains(100.0, 100.0 + NEAR_RADIUS + 1.0));
    }

    #[test]
    fn the_wait_ends_on_a_stop_and_on_its_limit() {
        let area = Area::Near { x: -100_000.0, y: -100_000.0 };
        assert_eq!(wait(area, Duration::from_millis(30), &|| true), Outcome::Stopped);
        assert_eq!(wait(area, Duration::from_millis(30), &|| false), Outcome::TimedOut);
    }
}
