//! What the agent pointer rests on, and what becomes of the pointer when that
//! changes.
//!
//! The pointer is drawn at a screen position, but it means "the agent acted
//! here": on a control, in a window. Left at the position alone it goes on
//! pointing there after another app's window has come in front, after its
//! window has moved, and after the content has scrolled, at whatever happens
//! to be under it by then. So each time the pointer is put somewhere it is
//! tied to the window it is over and, when the action named an element, to
//! that element; a watcher then looks at both a few times a second and asks
//! `decide` what to do with the pointer.
//!
//! The rules:
//! - the window is closed: the pointer goes (`Drop`);
//! - the window is minimized, hidden or on another virtual desktop, or
//!   another app's window covers the spot: the pointer is taken off screen
//!   until the spot shows again (`Hide`);
//! - the window moved: the pointer moves with it;
//! - the pointer was put on an element: it stays at the element's centre,
//!   wherever the element goes (scrolling, a resize, a layout change), is
//!   hidden while the element is out of view, and goes when the element is
//!   gone;
//! - the pointer was put at coordinates: it goes once the content is known
//!   to have scrolled (Leadhand's own scroll, or the accessibility element
//!   found under the point sliding away), and is hidden while the window has
//!   another size than it had, unless that element says the spot held still.
//!
//! Only decisions live here, so they can be tested without a desktop; reading
//! the window and the element is the platform's (`agent_cursor_windows.rs`).

/// A rectangle on screen: left, top, right, bottom.
pub type Edges = (f64, f64, f64, f64);

/// How far something may sit from where it was before it counts as moved: a
/// pixel or two of rounding is not a scroll. The same as annotate's.
pub const DRIFT: f64 = 3.0;

/// Reads what has become of the element a pointer rests on. Called from the
/// watcher's thread.
pub type Whereabouts = Box<dyn FnMut() -> ElementNow + Send>;

/// What the pointer was put on.
#[derive(Clone, Debug, PartialEq)]
pub struct Tie {
    /// Where the pointer was put, on screen.
    pub point: (f64, f64),
    /// Its window's frame at that moment.
    pub frame: Edges,
    pub hold: Hold,
    /// The window's content is known to have scrolled under the pointer since.
    pub scrolled: bool,
}

/// How the pointer was aimed.
#[derive(Clone, Debug, PartialEq)]
pub enum Hold {
    /// At an element, by its id: the pointer sits at the element's centre.
    Element,
    /// At screen coordinates. `under` is where the accessibility element
    /// found under the point was, measured from the window's corner; None
    /// when none was found (or it was too large to say anything).
    Spot { under: Option<Edges> },
}

/// The pointer's window, as the watcher finds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WindowNow {
    /// Closed.
    Gone,
    /// Minimized, hidden, or on another virtual desktop.
    Hidden,
    /// On screen, with this frame.
    At(Edges),
}

/// The pointer's element, as the watcher finds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ElementNow {
    /// There is none to read (or it was not read this time).
    Unread,
    /// It no longer exists, or has become something else.
    Gone,
    /// It exists but is out of view (scrolled away, collapsed).
    Away,
    /// On screen, with these bounds.
    At(Edges),
}

/// What to do with the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    /// Show it here.
    Show(f64, f64),
    /// Take it off screen for now: it may come back.
    Hide,
    /// Take it away for good: what it pointed at is not coming back.
    Drop,
}

fn size(edges: &Edges) -> (f64, f64) {
    (edges.2 - edges.0, edges.3 - edges.1)
}

/// Whether `now` is `was` moved somewhere else: the same size, in another
/// place. A control that only changed its size (a new label) did not go
/// anywhere.
pub fn slid(was: &Edges, now: &Edges) -> bool {
    let (was_size, now_size) = (size(was), size(now));
    let same_size = (was_size.0 - now_size.0).abs() <= DRIFT && (was_size.1 - now_size.1).abs() <= DRIFT;
    same_size && ((was.0 - now.0).abs() > DRIFT || (was.1 - now.1).abs() > DRIFT)
}

/// `edges` measured from the corner of `frame`.
pub fn within(edges: &Edges, frame: &Edges) -> Edges {
    (edges.0 - frame.0, edges.1 - frame.1, edges.2 - frame.0, edges.3 - frame.1)
}

/// What becomes of a pointer tied to `tie`, given its window and element as
/// they are now. `covered` says whether another app's window is in front of
/// the tied window at a point; it is asked about the one point the pointer
/// would be shown at.
pub fn decide(tie: &Tie, window: &WindowNow, element: &ElementNow, covered: impl Fn(f64, f64) -> bool) -> Verdict {
    let frame = match window {
        WindowNow::Gone => return Verdict::Drop,
        WindowNow::Hidden => return Verdict::Hide,
        WindowNow::At(frame) => frame,
    };
    if tie.scrolled {
        return Verdict::Drop;
    }
    let (was, now) = (size(&tie.frame), size(frame));
    let resized = (was.0 - now.0).abs() > 0.5 || (was.1 - now.1).abs() > 0.5;
    // Where the window carried the point to.
    let carried = (tie.point.0 + frame.0 - tie.frame.0, tie.point.1 + frame.1 - tie.frame.1);
    let at = match (&tie.hold, element) {
        (Hold::Element, ElementNow::At(edges)) => ((edges.0 + edges.2) / 2.0, (edges.1 + edges.3) / 2.0),
        (Hold::Element, ElementNow::Gone) => return Verdict::Drop,
        (Hold::Element, ElementNow::Away) => return Verdict::Hide,
        // An element that cannot be followed (text read by OCR) is a spot.
        (Hold::Element, ElementNow::Unread) => {
            if resized {
                return Verdict::Hide;
            }
            carried
        }
        (Hold::Spot { under }, now) => {
            let held_still = match (under, now) {
                (Some(_), ElementNow::Away) => return Verdict::Drop,
                (Some(was), ElementNow::At(edges)) => {
                    if slid(was, &within(edges, frame)) {
                        return Verdict::Drop;
                    }
                    true
                }
                _ => false,
            };
            // A window of another size lays its content out again: only what
            // was under the point can say the point still means the same.
            if resized && !held_still {
                return Verdict::Hide;
            }
            carried
        }
    };
    let inside = at.0 >= frame.0 && at.0 < frame.2 && at.1 >= frame.1 && at.1 < frame.3;
    if !inside || covered(at.0, at.1) {
        return Verdict::Hide;
    }
    Verdict::Show(at.0, at.1)
}

#[cfg(test)]
mod tests {
    use super::{ElementNow, Hold, Tie, Verdict, WindowNow, decide, slid, within};

    const FRAME: (f64, f64, f64, f64) = (100.0, 100.0, 900.0, 700.0);
    /// A sidebar item of the window, and the pointer at its centre.
    const ITEM: (f64, f64, f64, f64) = (110.0, 400.0, 310.0, 440.0);
    const POINT: (f64, f64) = (210.0, 420.0);

    fn on_element() -> Tie {
        Tie { point: POINT, frame: FRAME, hold: Hold::Element, scrolled: false }
    }

    fn on_spot(under: Option<(f64, f64, f64, f64)>) -> Tie {
        Tie { point: POINT, frame: FRAME, hold: Hold::Spot { under }, scrolled: false }
    }

    fn moved(edges: (f64, f64, f64, f64), dx: f64, dy: f64) -> (f64, f64, f64, f64) {
        (edges.0 + dx, edges.1 + dy, edges.2 + dx, edges.3 + dy)
    }

    const CLEAR: fn(f64, f64) -> bool = |_, _| false;
    const COVERED: fn(f64, f64) -> bool = |_, _| true;

    #[test]
    fn a_pointer_stays_where_it_was_put_while_nothing_changes() {
        let window = WindowNow::At(FRAME);
        assert_eq!(decide(&on_element(), &window, &ElementNow::At(ITEM), CLEAR), Verdict::Show(210.0, 420.0));
        assert_eq!(decide(&on_spot(None), &window, &ElementNow::Unread, CLEAR), Verdict::Show(210.0, 420.0));
        let under = Some(within(&ITEM, &FRAME));
        assert_eq!(decide(&on_spot(under), &window, &ElementNow::At(ITEM), CLEAR), Verdict::Show(210.0, 420.0));
    }

    #[test]
    fn another_apps_window_over_the_spot_hides_the_pointer_until_it_is_gone() {
        let window = WindowNow::At(FRAME);
        for tie in [on_element(), on_spot(None)] {
            let element = if tie.hold == Hold::Element { ElementNow::At(ITEM) } else { ElementNow::Unread };
            assert_eq!(decide(&tie, &window, &element, COVERED), Verdict::Hide);
            // The same tie, once the other window is out of the way: back where it was.
            assert_eq!(decide(&tie, &window, &element, CLEAR), Verdict::Show(210.0, 420.0));
        }
        // Covered is asked about the point the pointer would be shown at.
        let asked = std::cell::Cell::new((0.0, 0.0));
        let _ = decide(&on_element(), &window, &ElementNow::At(moved(ITEM, 0.0, -100.0)), |x, y| {
            asked.set((x, y));
            false
        });
        assert_eq!(asked.get(), (210.0, 320.0));
    }

    #[test]
    fn a_minimized_window_hides_the_pointer_and_restoring_it_brings_the_pointer_back() {
        for tie in [on_element(), on_spot(None)] {
            assert_eq!(decide(&tie, &WindowNow::Hidden, &ElementNow::Unread, CLEAR), Verdict::Hide);
        }
        assert_eq!(decide(&on_element(), &WindowNow::At(FRAME), &ElementNow::At(ITEM), CLEAR), Verdict::Show(210.0, 420.0));
        // Restored somewhere else: the pointer is where the window put the spot.
        let elsewhere = WindowNow::At(moved(FRAME, 50.0, -20.0));
        assert_eq!(decide(&on_spot(None), &elsewhere, &ElementNow::Unread, CLEAR), Verdict::Show(260.0, 400.0));
    }

    #[test]
    fn a_closed_window_takes_the_pointer_with_it() {
        for tie in [on_element(), on_spot(None)] {
            assert_eq!(decide(&tie, &WindowNow::Gone, &ElementNow::Unread, CLEAR), Verdict::Drop);
        }
    }

    #[test]
    fn the_pointer_moves_with_its_window() {
        let window = WindowNow::At(moved(FRAME, 300.0, 40.0));
        assert_eq!(decide(&on_spot(None), &window, &ElementNow::Unread, CLEAR), Verdict::Show(510.0, 460.0));
        // On an element, it is the element's new place that counts.
        let element = ElementNow::At(moved(ITEM, 300.0, 40.0));
        assert_eq!(decide(&on_element(), &window, &element, CLEAR), Verdict::Show(510.0, 460.0));
        // What was under a spot moved along with the window: it held still.
        let under = Some(within(&ITEM, &FRAME));
        assert_eq!(decide(&on_spot(under), &window, &element, CLEAR), Verdict::Show(510.0, 460.0));
    }

    #[test]
    fn a_resized_window_keeps_a_pointer_on_its_element_and_hides_one_on_a_spot() {
        let wider = WindowNow::At((100.0, 100.0, 1300.0, 700.0));
        // The element was laid out again 80 px to the right.
        let element = ElementNow::At(moved(ITEM, 80.0, 0.0));
        assert_eq!(decide(&on_element(), &wider, &element, CLEAR), Verdict::Show(290.0, 420.0));
        // Coordinates say nothing about where the content went.
        assert_eq!(decide(&on_spot(None), &wider, &ElementNow::Unread, CLEAR), Verdict::Hide);
        // Back at its size, the spot means what it meant.
        assert_eq!(decide(&on_spot(None), &WindowNow::At(FRAME), &ElementNow::Unread, CLEAR), Verdict::Show(210.0, 420.0));
        // Unless what was under the spot is still exactly there (a sidebar
        // item when the window grew to the right)...
        let under = Some(within(&ITEM, &FRAME));
        assert_eq!(decide(&on_spot(under), &wider, &ElementNow::At(ITEM), CLEAR), Verdict::Show(210.0, 420.0));
        // ...and when it went elsewhere, so did what the pointer meant.
        assert_eq!(decide(&on_spot(under), &wider, &element, CLEAR), Verdict::Drop);
    }

    #[test]
    fn a_pointer_on_an_element_follows_it_when_the_content_scrolls() {
        let window = WindowNow::At(FRAME);
        let scrolled = ElementNow::At(moved(ITEM, 0.0, -180.0));
        assert_eq!(decide(&on_element(), &window, &scrolled, CLEAR), Verdict::Show(210.0, 240.0));
        // Scrolled out of view: hidden, and back when it is scrolled into view again.
        assert_eq!(decide(&on_element(), &window, &ElementNow::Away, CLEAR), Verdict::Hide);
        assert_eq!(decide(&on_element(), &window, &scrolled, CLEAR), Verdict::Show(210.0, 240.0));
        // Bounds beyond the window's edge are out of view too, whatever the app says.
        let below = ElementNow::At(moved(ITEM, 0.0, 400.0));
        assert_eq!(decide(&on_element(), &window, &below, CLEAR), Verdict::Hide);
        // The element is no more (its page went, or its row now shows something else).
        assert_eq!(decide(&on_element(), &window, &ElementNow::Gone, CLEAR), Verdict::Drop);
    }

    #[test]
    fn a_pointer_on_a_spot_goes_once_the_content_is_known_to_have_scrolled() {
        let window = WindowNow::At(FRAME);
        // Leadhand's own scroll says so.
        let mut tie = on_spot(None);
        tie.scrolled = true;
        assert_eq!(decide(&tie, &window, &ElementNow::Unread, CLEAR), Verdict::Drop);
        // So does the element that was under the point, by sliding away or out of view.
        let under = Some(within(&ITEM, &FRAME));
        assert_eq!(decide(&on_spot(under), &window, &ElementNow::At(moved(ITEM, 0.0, -60.0)), CLEAR), Verdict::Drop);
        assert_eq!(decide(&on_spot(under), &window, &ElementNow::Away, CLEAR), Verdict::Drop);
        // With nothing to read under the point, a scroll by the person is not seen.
        assert_eq!(decide(&on_spot(None), &window, &ElementNow::Unread, CLEAR), Verdict::Show(210.0, 420.0));
        // What was under the point going away altogether is not a scroll.
        assert_eq!(decide(&on_spot(under), &window, &ElementNow::Gone, CLEAR), Verdict::Show(210.0, 420.0));
    }

    #[test]
    fn the_pointer_that_did_the_scrolling_goes_too() {
        // scroll puts the pointer on the list it scrolls: the list holds still
        // while everything in it moves under the pointer.
        let mut tie = on_element();
        tie.scrolled = true;
        assert_eq!(decide(&tie, &WindowNow::At(FRAME), &ElementNow::At(ITEM), CLEAR), Verdict::Drop);
    }

    #[test]
    fn an_element_that_cannot_be_followed_is_kept_like_a_spot() {
        let tie = on_element();
        assert_eq!(decide(&tie, &WindowNow::At(FRAME), &ElementNow::Unread, CLEAR), Verdict::Show(210.0, 420.0));
        let moved_window = WindowNow::At(moved(FRAME, -40.0, 10.0));
        assert_eq!(decide(&tie, &moved_window, &ElementNow::Unread, CLEAR), Verdict::Show(170.0, 430.0));
        assert_eq!(decide(&tie, &WindowNow::At((100.0, 100.0, 1300.0, 700.0)), &ElementNow::Unread, CLEAR), Verdict::Hide);
    }

    #[test]
    fn sliding_is_the_same_size_somewhere_else() {
        let was = (10.0, 300.0, 210.0, 340.0);
        assert!(!slid(&was, &was));
        assert!(!slid(&was, &moved(was, 2.0, -3.0)), "rounding is not a scroll");
        assert!(slid(&was, &moved(was, 0.0, -4.0)));
        assert!(slid(&was, &moved(was, 12.0, 0.0)));
        // A button whose label grew did not go anywhere.
        assert!(!slid(&was, &(0.0, 300.0, 220.0, 340.0)));
    }
}
