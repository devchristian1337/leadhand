//! Whether text `type_text` sent as keystrokes reached the field.
//!
//! Keystrokes are input events: the system accepting them (SendInput's count)
//! says nothing about what the app did with them. A slow page can still be
//! working through the burst when the foreground goes back to the user, and
//! the tail is lost (#47). Reading the field back is the only check, so the
//! result tells sent from verified, and a short field from both.
//!
//! The field's content is compared here and never returned, logged or put in
//! a message: only lengths leave this module.
#![cfg_attr(not(windows), allow(dead_code))]

/// What reading the field back after typing showed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypedCheck {
    /// The field now holds the typed text.
    Verified,
    /// The field could be read and does not hold the text. Lengths in
    /// characters, line breaks not counted.
    Incomplete { before: usize, after: usize, sent: usize },
    /// The field holds the typed text and more that was neither typed nor
    /// there before: an autocomplete (Chrome's address bar, a search box)
    /// finished it (#69). Pressing Return would use the completed value.
    Completed { before: usize, after: usize, sent: usize },
    /// A multi-line field holds the typed characters, but not the line breaks
    /// typed between them: `breaks` were sent. Windows 11 Notepad took "1\n2"
    /// as "12" while the read back, which never counted line breaks, called
    /// it verified.
    BreaksLost { breaks: usize },
    /// Nothing to compare against; the reason says why.
    Unverified(&'static str),
}

/// `text` with every line break one "\n", however it is written: "\r\n", a
/// lone "\r" (how a RichEdit ends a paragraph) or "\n".
fn unified_breaks(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// How many line breaks `text` holds, a "\r\n" counted once.
pub fn line_breaks(text: &str) -> usize {
    unified_breaks(text).matches('\n').count()
}

/// Whether a multi-line field that holds the typed characters also holds
/// their line breaks where they were typed. Only for fields that keep a
/// Return as text; a single-line one acts on it and is not asked.
pub fn breaks_kept(text: &str, after: &str) -> bool {
    line_breaks(text) == 0 || unified_breaks(after).contains(&unified_breaks(text))
}

/// Characters that count: line breaks are sent as Return, which a multi-line
/// field turns into "\n" or "\r\n" and a single-line one acts on instead.
fn comparable(text: &str) -> String {
    text.chars().filter(|c| *c != '\r' && *c != '\n').collect()
}

/// Compare a field before and after typing `text` into it. `None` is a field
/// that could not be read.
pub fn check_typed(text: &str, before: Option<&str>, after: Option<&str>) -> TypedCheck {
    if text.contains('\t') {
        return TypedCheck::Unverified("the text has a Tab, which moves focus out of the field");
    }
    let wanted = comparable(text);
    if wanted.is_empty() {
        return TypedCheck::Unverified("only line breaks were typed");
    }
    let Some(after) = after else {
        return TypedCheck::Unverified("the focused control does not expose its text");
    };
    let after = comparable(after);
    let before = before.map(comparable);
    let sent = wanted.chars().count();
    let after_len = after.chars().count();
    let before_len = before.as_deref().map_or(0, |b| b.chars().count());
    if after.contains(&wanted) {
        // Text the field already held proves nothing unless the field grew by it.
        let already = before.as_deref().is_some_and(|b| b.contains(&wanted));
        if !already || after_len >= before_len + sent {
            if !explained(&wanted, before.as_deref(), &after) {
                return TypedCheck::Completed { before: before_len, after: after_len, sent };
            }
            return TypedCheck::Verified;
        }
        return TypedCheck::Unverified("the field already held this text");
    }
    TypedCheck::Incomplete { before: before_len, after: after_len, sent }
}

/// Why a field whose text never moved while it was watched is unverified
/// rather than incomplete: VS Code and other Electron editors expose a Value
/// or Text pattern that does not follow the document.
pub const NEVER_CHANGED: &str = "the focused control's text never changed; this editor does not expose what it holds";

/// How long a field that has not changed at all is watched before it is taken
/// to not reflect what was typed.
pub const UNCHANGED_LIMIT: std::time::Duration = std::time::Duration::from_millis(800);

/// The same wait in an app where an earlier field never changed (VS Code and
/// other Electron editors): the answer is known, so every later type_text
/// there need not spend `UNCHANGED_LIMIT` finding it out again. A field that
/// does change within it is still checked in full.
pub const KNOWN_UNCHANGED_LIMIT: std::time::Duration = std::time::Duration::from_millis(120);

/// How long a field that grew by everything sent, yet does not hold the text,
/// must stay still before that is the answer: the app changed what arrived
/// (autocorrect, a dropped key replaced by a repeat), and waiting longer will
/// not make it right.
pub const STABLE_LIMIT: std::time::Duration = std::time::Duration::from_millis(200);

/// What watching a field shows so far.
pub struct Watched<'a> {
    /// The field now; None if it could not be read.
    pub after: Option<&'a str>,
    /// Whether the field has held anything but `before` since typing began.
    pub changed: bool,
    /// How long the field has held what it holds now.
    pub stable: std::time::Duration,
    /// How long it has been watched.
    pub elapsed: std::time::Duration,
    /// The longest it is watched.
    pub budget: std::time::Duration,
    /// How long a field that has not changed at all is watched:
    /// `UNCHANGED_LIMIT`, or `KNOWN_UNCHANGED_LIMIT` in an app whose fields
    /// have already shown they do not follow what is typed.
    pub unchanged_limit: std::time::Duration,
}

/// The answer once there is one, or None to keep watching. Verified and
/// Completed are final here; the caller may look once more for a late
/// autocomplete.
pub fn judge_typed(text: &str, before: Option<&str>, seen: &Watched) -> Option<TypedCheck> {
    let check = check_typed(text, before, seen.after);
    let TypedCheck::Incomplete { before: had, after, sent } = check else { return Some(check) };
    if !seen.changed && (seen.elapsed >= seen.unchanged_limit || seen.elapsed >= seen.budget) {
        return Some(TypedCheck::Unverified(NEVER_CHANGED));
    }
    if after >= had + sent && seen.stable >= STABLE_LIMIT {
        return Some(check);
    }
    (seen.elapsed >= seen.budget).then_some(check)
}

/// A field's length as the checks count it: line breaks left out.
pub fn comparable_len(text: &str) -> usize {
    text.chars().filter(|c| *c != '\r' && *c != '\n').count()
}

/// Whether everything in `after` besides the typed text was already in the
/// field: typing at a caret keeps the text on either side of it, and typing
/// over a selection keeps what was outside the selection. So the text before
/// the typed text must start the old content and the text after it must end
/// it. A field that could not be read before cannot be judged, and passes.
fn explained(wanted: &str, before: Option<&str>, after: &str) -> bool {
    let Some(before) = before else { return true };
    after.match_indices(wanted).any(|(at, _)| {
        let (lead, trail) = (&after[..at], &after[at + wanted.len()..]);
        lead.len() + trail.len() <= before.len() && before.starts_with(lead) && before.ends_with(trail)
    })
}

/// The sentence `type_text` returns. `sent` is the requested character count;
/// `target` names where the keys went (a window, or empty).
pub fn describe_typed(sent: usize, target: &str, check: &TypedCheck) -> String {
    let into = if target.is_empty() { String::new() } else { format!(" into {target}") };
    match check {
        TypedCheck::Verified => format!("typed {sent} characters{into} (read back: the field holds them)"),
        TypedCheck::Unverified(why) => format!(
            "sent {sent} characters as keystrokes{into}; not read back ({why}), so check the field if it matters"
        ),
        TypedCheck::Completed { before, after, .. } => format!(
            "typed {sent} characters{into}, but the field now holds {after} characters (had {before}): text that was              not typed was added around them, as an autocomplete does (a browser address bar or a search box completing              the entry). Return would act on the completed value. Look at the field first: press Delete to drop a              selected completion, or use set_value to put exactly this text in it."
        ),
        TypedCheck::BreaksLost { breaks } => format!(
            "INCOMPLETE: typed {sent} characters{into} and the field holds them, but not the {breaks} line break{} \
             typed with them: Return was dropped, or did something else here. Look at the field before going on. \
             press_key return sends the key on its own, and set_value replaces a field's whole content in one step.",
            if *breaks == 1 { "" } else { "s" }
        ),
        TypedCheck::Incomplete { before, after, .. } => format!(
            "INCOMPLETE: sent {sent} characters as keystrokes{into}, but the field does not hold them — it has {after} \
             characters (had {before}). Keystrokes were dropped, the app changed the text or acted on a Return, or \
             it reports its content late. Look at the field before going on. Do not type the text again on top of what arrived: set_value \
             replaces a field's whole content in one step."
        ),
    }
}

/// What reading a field back after `set_value` showed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetCheck {
    /// The field holds exactly the value (line breaks however it stores them).
    Verified,
    /// The field could be read and holds something else. Lengths in
    /// characters, line breaks not counted.
    Mismatch { after: usize, sent: usize },
    /// Nothing to compare against; the reason says why.
    Unverified(&'static str),
}

/// Compare a field after `set_value` with the value set. `None` is a field
/// that could not be read.
pub fn check_set(value: &str, after: Option<&str>) -> SetCheck {
    let Some(after) = after else {
        return SetCheck::Unverified("the control does not expose its text");
    };
    let (wanted, after) = (comparable(value), comparable(after));
    if wanted == after {
        return SetCheck::Verified;
    }
    SetCheck::Mismatch { after: after.chars().count(), sent: wanted.chars().count() }
}

/// What `set_value` adds to its sentence. Like `describe_typed`, it carries
/// lengths only, never what the field holds.
pub fn describe_set(check: &SetCheck) -> String {
    match check {
        SetCheck::Verified => " (read back: the field holds it)".to_string(),
        SetCheck::Unverified(why) => format!("; not read back ({why}), so check the field if it matters"),
        SetCheck::Mismatch { after, sent } => format!(
            ", but MISMATCH on read back: the field holds {after} characters, not the {sent} set. The app \
             rejected, reformatted or completed the value; look at the field before going on."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        NEVER_CHANGED, SetCheck, TypedCheck, Watched, check_set, check_typed, comparable_len, describe_set,
        describe_typed, judge_typed,
    };
    use std::time::Duration;

    #[test]
    fn set_value_is_read_back_without_echoing_the_field() {
        assert_eq!(check_set("hello", Some("hello")), SetCheck::Verified);
        assert_eq!(check_set("a\nb", Some("a\r\nb")), SetCheck::Verified);
        assert_eq!(check_set("", Some("")), SetCheck::Verified);
        assert!(matches!(check_set("hello", None), SetCheck::Unverified(_)));
        let check = check_set("5", Some("5.00 secret"));
        assert_eq!(check, SetCheck::Mismatch { after: 11, sent: 1 });
        let message = describe_set(&check);
        assert!(message.contains("MISMATCH") && message.contains("11 characters"), "{message}");
        assert!(!message.contains("secret"), "the field's content must not reach the message: {message}");
        assert!(describe_set(&SetCheck::Verified).contains("read back"));
    }

    fn watched(after: Option<&str>, changed: bool, stable_ms: u64, elapsed_ms: u64) -> Watched<'_> {
        Watched {
            after,
            changed,
            stable: Duration::from_millis(stable_ms),
            elapsed: Duration::from_millis(elapsed_ms),
            budget: Duration::from_millis(1600),
            unchanged_limit: super::UNCHANGED_LIMIT,
        }
    }

    // VS Code: a Value pattern that never follows the document.
    #[test]
    fn a_field_that_never_changes_is_unverified_not_incomplete() {
        let before = Some("untitled");
        assert_eq!(judge_typed("hello", before, &watched(before, false, 300, 300)), None, "too soon to tell");
        assert_eq!(
            judge_typed("hello", before, &watched(before, false, 800, 800)),
            Some(TypedCheck::Unverified(NEVER_CHANGED))
        );
        // A budget shorter than the limit ends the same way.
        let short = Watched { budget: Duration::from_millis(500), ..watched(before, false, 500, 500) };
        assert_eq!(judge_typed("hello", before, &short), Some(TypedCheck::Unverified(NEVER_CHANGED)));
        assert!(!describe_typed(5, "", &TypedCheck::Unverified(NEVER_CHANGED)).contains("INCOMPLETE"));
        // An app already known not to follow what is typed answers sooner,
        // and a field there that does change is still checked in full.
        let known = |changed, after, ms| Watched {
            unchanged_limit: super::KNOWN_UNCHANGED_LIMIT,
            ..watched(after, changed, ms, ms)
        };
        assert_eq!(judge_typed("hello", before, &known(false, before, 60)), None);
        assert_eq!(
            judge_typed("hello", before, &known(false, before, 120)),
            Some(TypedCheck::Unverified(NEVER_CHANGED))
        );
        assert_eq!(judge_typed("hello", before, &known(true, Some("untitledhe"), 150)), None);
        assert_eq!(judge_typed("hello", before, &known(true, Some("untitledhello"), 150)), Some(TypedCheck::Verified));
    }

    #[test]
    fn a_partial_or_different_change_is_still_incomplete() {
        // Part of it arrived and then nothing more: wait out the budget.
        assert_eq!(judge_typed("hello", Some(""), &watched(Some("hel"), true, 900, 900)), None);
        assert_eq!(
            judge_typed("hello", Some(""), &watched(Some("hel"), true, 1600, 1600)),
            Some(TypedCheck::Incomplete { before: 0, after: 3, sent: 5 })
        );
        // Notepad's garbled burst: as long as the text, not the text, and still.
        let garbled = "Benchmark munim ttttttt";
        assert_eq!(judge_typed("Benchmark munim fastest", Some(""), &watched(Some(garbled), true, 100, 300)), None);
        assert_eq!(
            judge_typed("Benchmark munim fastest", Some(""), &watched(Some(garbled), true, 200, 300)),
            Some(TypedCheck::Incomplete { before: 0, after: 23, sent: 23 })
        );
        // The whole text arrived.
        assert_eq!(judge_typed("hello", Some(""), &watched(Some("hello"), true, 0, 50)), Some(TypedCheck::Verified));
        assert_eq!(comparable_len("a\r\nb"), 2);
    }

    #[test]
    fn a_field_holding_the_text_is_verified() {
        assert_eq!(check_typed("hello", Some(""), Some("hello")), TypedCheck::Verified);
        // Typed after what was there, and into a field that could not be read before.
        assert_eq!(check_typed("world", Some("hello "), Some("hello world")), TypedCheck::Verified);
        assert_eq!(check_typed("world", None, Some("hello world")), TypedCheck::Verified);
    }

    #[test]
    fn line_breaks_compare_however_the_field_stores_them() {
        let note = "Hi Alex,\nloved your talk.\n\nBest,\nSam";
        assert_eq!(check_typed(note, Some(""), Some("Hi Alex,\r\nloved your talk.\r\n\r\nBest,\r\nSam")), TypedCheck::Verified);
        assert_eq!(check_typed(note, Some(""), Some(note)), TypedCheck::Verified);
        // A single-line field acts on Return and keeps the rest.
        assert_eq!(check_typed("query\n", Some(""), Some("query")), TypedCheck::Verified);
    }

    // Windows 11 Notepad: "1\n" … "10\n" arrived as "12345678910" on one line,
    // and each call still answered "read back: the field holds them".
    #[test]
    fn line_breaks_a_multi_line_field_dropped_are_noticed() {
        use super::{breaks_kept, line_breaks};
        assert_eq!(line_breaks("1\n2\r\n3\r4"), 3);
        assert_eq!(line_breaks("plain"), 0);
        // A RichEdit ends a paragraph with "\r", an Edit with "\r\n".
        assert!(breaks_kept("1\n2", "1\r2"));
        assert!(breaks_kept("1\n", "0\r\n1\r\n"));
        assert!(breaks_kept("no breaks", "no breaks"));
        assert!(!breaks_kept("1\n", "1"));
        assert!(!breaks_kept("1\n2", "12"));
        // The characters alone still compare as before.
        assert_eq!(check_typed("1\n2", Some(""), Some("12")), TypedCheck::Verified);
        let message = describe_typed(2, "\"Untitled - Notepad\"", &TypedCheck::BreaksLost { breaks: 1 });
        assert!(message.starts_with("INCOMPLETE: typed 2 characters into \"Untitled - Notepad\""), "{message}");
        assert!(message.contains("not the 1 line break typed"), "{message}");
    }

    #[test]
    fn a_short_field_is_incomplete_with_lengths_only() {
        // #47: 235 characters sent, the field showed 165.
        let note: String = "Long multiline note, ".repeat(11) + "and the end";
        let arrived: String = note.chars().take(165).collect();
        let check = check_typed(&note, Some(""), Some(&arrived));
        assert_eq!(check, TypedCheck::Incomplete { before: 0, after: 165, sent: note.chars().count() });
        let message = describe_typed(note.chars().count(), "\"LinkedIn\" (chrome)", &check);
        assert!(message.starts_with("INCOMPLETE: sent 242 characters"), "{message}");
        assert!(message.contains("it has 165 characters (had 0)"), "{message}");
        assert!(!message.contains("Long multiline"), "the field's content must not reach the message: {message}");
    }

    // #69: Chrome's address bar completes a typed URL to one it has visited.
    #[test]
    fn text_an_autocomplete_added_is_reported() {
        let url = "https://fathom.video/calls/48213";
        let old = "https://example.com/inbox";
        let check = check_typed(url, Some(old), Some("https://fathom.video/calls/482137790"));
        assert_eq!(check, TypedCheck::Completed { before: 25, after: 36, sent: 32 });
        let message = describe_typed(32, "\"Fathom\" (chrome)", &check);
        assert!(message.starts_with("typed 32 characters into \"Fathom\" (chrome), but the field now holds 36"), "{message}");
        assert!(!message.contains("fathom.video"), "the field's content must not reach the message: {message}");
        // Typed over the whole selection, nothing added: verified.
        assert_eq!(check_typed(url, Some(old), Some(url)), TypedCheck::Verified);
        // Typed at a caret in the middle, or over part of the text: the rest was there.
        assert_eq!(check_typed("big ", Some("a cat"), Some("a big cat")), TypedCheck::Verified);
        assert_eq!(check_typed("dog", Some("a cat sat"), Some("a dog sat")), TypedCheck::Verified);
        // A field that could not be read before cannot be judged.
        assert_eq!(check_typed(url, None, Some("https://fathom.video/calls/482137790")), TypedCheck::Verified);
    }

    #[test]
    fn text_already_there_is_not_proof() {
        assert_eq!(check_typed("ok", Some("ok"), Some("ok")), TypedCheck::Unverified("the field already held this text"));
        assert_eq!(check_typed("ok", Some("ok"), Some("okok")), TypedCheck::Verified);
    }

    #[test]
    fn what_cannot_be_compared_is_unverified_not_failed() {
        assert!(matches!(check_typed("a\tb", Some(""), Some("a")), TypedCheck::Unverified(_)));
        assert!(matches!(check_typed("\n", Some(""), Some("")), TypedCheck::Unverified(_)));
        assert!(matches!(check_typed("abc", Some(""), None), TypedCheck::Unverified(_)));
        let message = describe_typed(3, "", &TypedCheck::Unverified("the focused control does not expose its text"));
        assert!(message.starts_with("sent 3 characters as keystrokes; not read back"), "{message}");
    }
}
