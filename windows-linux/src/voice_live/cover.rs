//! Whether a part of a tour was explained, or only the way into it. Shown
//! around Thunder Client, the assistant opened Activity, Collections and Env,
//! marked each time the tab it had just pressed, and left out what was in
//! them. So it is told what else the panel lists.

use std::collections::HashSet;

use super::marks;

/// Of what was left out, how many are named at once.
const MOST_NAMED: usize = 15;
/// What holds the controls of one panel.
const PANELS: [&str; 4] = ["Document", "Dialog", "Window", "Pane"];
/// Not something to explain by itself.
const QUIET: [&str; 7] = ["Text", "Document", "Group", "Pane", "Window", "Image", "TitleBar"];

/// What was drawn on in this part so far.
#[derive(Default)]
pub struct Cover {
    part: Option<usize>,
    /// The control pressed last.
    pressed: Option<String>,
    /// In the parts before this one too.
    marked: HashSet<String>,
    refused: bool,
    /// It was told to open the section first.
    sent_in: bool,
    /// It drew, and how much it had said by then.
    unsaid: Option<usize>,
}

/// A line of a reading: how far in it is, its id if it has one, and the
/// control as `reach::names` keeps it.
fn read(line: &str) -> (usize, Option<&str>, String) {
    let rest = line.trim_start();
    let depth = line.len() - rest.len();
    let (id, control) = match rest.strip_prefix('[').and_then(|rest| rest.split_once("] ")) {
        Some((id, control)) => (Some(id), control),
        None => (None, rest),
    };
    (depth, id, control.chars().take(60).collect())
}

fn kind(control: &str) -> &str {
    control.split(' ').next().unwrap_or_default()
}

/// The controls in the same panel as the one with this id, itself included:
/// their ids and lines, in order.
fn panel<'a>(outline: &'a str, id: &str) -> Vec<(&'a str, String)> {
    let lines: Vec<_> = outline.lines().map(read).collect();
    let Some(at) = lines.iter().position(|(_, one, _)| *one == Some(id)) else { return Vec::new() };
    let mut depth = lines[at].0;
    let mut top = at;
    for (index, (its, _, control)) in lines[..at].iter().enumerate().rev() {
        if *its < depth && !control.is_empty() {
            (depth, top) = (*its, index);
            if PANELS.contains(&kind(control)) {
                break;
            }
        }
    }
    let inside = lines[top + 1..].iter().take_while(|(its, ..)| *its > depth);
    inside
        .filter(|(_, _, control)| !QUIET.contains(&kind(control)) && (control.contains('"') || control.contains(" = ")))
        .filter_map(|(_, id, control)| Some(((*id)?, control.clone())))
        .collect()
}

/// The tab or entry that opens the section of this name, if one alone does and
/// it is not open: its id.
fn way_in(outline: &str, section: &str) -> Option<String> {
    let letters = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let wanted = letters(section);
    let tabs: Vec<_> = outline
        .lines()
        .filter(|line| ["TabItem", "ListItem", "TreeItem"].contains(&kind(&read(line).2)))
        .filter_map(|line| {
            let (_, id, control) = read(line);
            Some((id?.to_string(), letters(control.split_once('"')?.1.split('"').next()?), line.contains("(selected")))
        })
        .collect();
    let alone = |fits: &dyn Fn(&str) -> bool| match tabs.iter().filter(|(_, name, _)| fits(name)).collect::<Vec<_>>().as_slice() {
        [one] => Some((*one).clone()),
        _ => None,
    };
    // "Headers16" has a count; "Thunder Client (Ctrl+Shift+R)" a shortcut.
    let found = alone(&|name| name == wanted).or_else(|| alone(&|name| name.starts_with(&wanted) && name.len() < wanted.len() + 15));
    found.filter(|(_, _, open)| !wanted.is_empty() && !open).map(|(id, ..)| id)
}

impl Cover {
    fn follow(&mut self, part: Option<usize>) {
        if self.part != part {
            // What was explained once is not left out of the next part.
            let marked = if part.is_some() && self.part.is_some() { std::mem::take(&mut self.marked) } else { HashSet::new() };
            *self = Self { part, marked, ..Self::default() };
        }
    }

    pub fn pressed(&mut self, part: Option<usize>, control: &str) {
        self.follow(part);
        let control = marks::what(control).to_string();
        // Opened, it needs no mark of its own.
        self.marked.insert(control.clone());
        self.pressed = Some(control);
    }

    /// Why the next thing is not opened yet: it once went through all the
    /// sections in ten seconds, drew in each, and said not a word. Said once
    /// for each drawing. `told` is how much it has said so far.
    pub fn hurries(&mut self, part: Option<usize>, told: usize) -> Option<String> {
        self.follow(part);
        let drawn = self.unsaid.take()?;
        (part.is_some() && told <= drawn).then(|| {
            "not done: they have not heard anything about what you have just drawn. Explain that aloud now, each thing in it, and only then go on"
                .to_string()
        })
    }

    /// What is in the panels of these and was not drawn on in this part.
    fn left(&self, outline: &str, ids: &[&str]) -> Vec<String> {
        let mut named = Vec::new();
        for (id, control) in ids.iter().flat_map(|id| panel(outline, id)) {
            let line = format!("{id} {control}");
            if !self.marked.contains(marks::what(&control)) && !named.contains(&line) {
                named.push(line);
            }
        }
        named.truncate(MOST_NAMED);
        named
    }

    /// Why this is not drawn: on a tour, it would be only on what opened the
    /// part. Said once for each part: there may be nothing else.
    /// A `section` that was not opened is to be opened first: it once went
    /// through a whole program without pressing anything.
    pub fn refuses(&mut self, part: Option<usize>, section: Option<&str>, outline: &str, ids: &[&str]) -> Option<String> {
        self.follow(part);
        if let Some(section) = section
            && part.is_some()
            && !ids.is_empty()
            && self.pressed.is_none()
            && !self.sent_in
            && let Some(id) = way_in(outline, section)
        {
            self.sent_in = true;
            return Some(format!(
                "not drawn: \"{section}\" is not open yet, and they want to see what is in it. Press {id} now, and then annotate what it shows"
            ));
        }
        let [id] = ids else { return None };
        let control = outline.lines().map(read).find(|(_, one, _)| one == &Some(*id))?.2;
        if part.is_none() || self.refused || self.pressed.as_deref() != Some(marks::what(&control)) {
            return None;
        }
        self.refused = true;
        let others: Vec<_> = self.left(outline, ids).into_iter().filter(|line| line.split(' ').next() != Some(*id)).collect();
        let what = if others.is_empty() { "Read the app without a query to see it.".into() } else { format!("The panel has:\n{}", others.join("\n")) };
        Some(format!(
            "not drawn: that is only what opens this part, and they want to know what is in it. It is open already, so do not press it again. \
Annotate everything that belongs to it in one call, an empty list too, and then explain each. {what}"
        ))
    }

    /// These were drawn on: what else the panel has.
    pub fn drew(&mut self, part: Option<usize>, outline: &str, ids: &[&str], told: usize) -> Vec<String> {
        self.follow(part);
        if part.is_none() || ids.is_empty() {
            return Vec::new();
        }
        self.unsaid = Some(told);
        let lines = outline.lines().map(read).filter(|(_, id, _)| id.is_some_and(|id| ids.contains(&id)));
        self.marked.extend(lines.map(|(.., control)| marks::what(&control).to_string()));
        self.left(outline, ids)
    }
}

/// `drew`, for the model.
pub fn besides(left: &[String]) -> String {
    if left.is_empty() {
        return String::new();
    }
    format!("\n\nExplain these aloud now. In the same panel and not explained yet, in case they belong to this part too:\n{}", left.join("\n"))
}

/// The names in such lines.
pub fn names(left: &[String]) -> Vec<String> {
    let name = |line: &String| line.split_once('"').map(|(_, rest)| rest.trim_end_matches('"').trim().chars().take(40).collect::<String>());
    left.iter().filter_map(name).filter(|name| !name.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // As VS Code lists it.
    const CODE: &str = "Window \"New Request - Visual Studio Code\"\n    [e4] Document \"Visual Studio Code\"\n      [e5] MenuItem \"File\"\n        Group\n          \
                        [e53] Document\n            [e54] Button \"New Request\"\n            List\n              [e56] ListItem \"Activity\"\n              \
                        [e58] ListItem \"Env\"\n            List\n              [e59] ListItem \"No Environments Available...\"\n        Group\n          [e64] Document\n            \
                        [e65] ComboBox = \"GET\"\n            [e67] Button \"Send\"\n            [e75] Text \"Status: \"\n            [e81] ListItem \"Response\"\n";

    #[test]
    fn marking_only_the_way_in_is_not_enough_once() {
        let mut cover = Cover::default();
        assert!(cover.refuses(None, None, CODE, &["e58"]).is_none());
        cover.pressed(Some(3), "ListItem \"Env\" (selected)");
        let why = cover.refuses(Some(3), None, CODE, &["e58"]).unwrap();
        assert!(why.contains("e59 ListItem \"No Environments") && !why.contains("File") && !why.contains("Send") && !why.contains("e58"), "{why}");
        assert!(cover.refuses(Some(3), None, CODE, &["e58"]).is_none(), "there may be nothing else");
        cover.pressed(Some(4), "ListItem \"Env\"");
        assert!(cover.refuses(Some(4), None, CODE, &["e58", "e59"]).is_none());
        assert!(cover.refuses(Some(4), None, CODE, &["e59"]).is_none(), "that is in it");
        assert!(cover.refuses(Some(4), None, "", &["e58"]).is_none(), "not in the reading");
    }

    // Activity, Collections and Env were annotated without opening one.
    #[test]
    fn a_section_is_opened_before_it_is_explained() {
        let mut cover = Cover::default();
        let why = cover.refuses(Some(1), Some("Activity"), CODE, &["e56", "e58"]).unwrap();
        assert!(why.contains("Press e56"), "{why}");
        assert!(cover.refuses(Some(1), Some("Activity"), CODE, &["e56", "e58"]).is_none(), "once");
        cover.pressed(Some(2), "ListItem \"Env\"");
        assert!(cover.refuses(Some(2), Some("Env"), CODE, &["e59", "e54"]).is_none(), "it is open");
        assert!(cover.refuses(Some(3), Some("Metodo e URL"), CODE, &["e65"]).is_none(), "nothing opens that");
        assert!(way_in("[e1] TabItem \"Headers16\"", "Headers").is_some());
        assert!(way_in("[e1] TabItem \"Headers16\" (selected)", "Headers").is_none());
        assert!(way_in("[e1] TabItem \"Headers16\"\n[e2] TabItem \"Headers 2\"", "Headers").is_none(), "which?");
    }

    #[test]
    fn what_was_left_out_is_named_until_it_is_drawn_on() {
        let mut cover = Cover::default();
        let left = besides(&cover.drew(Some(0), CODE, &["e65"], 0));
        assert!(left.contains("e67 Button \"Send\"\ne81 ListItem \"Response\"") && !left.contains("e65") && !left.contains("Status") && !left.contains("Activity"), "{left}");
        assert_eq!(names(&cover.drew(Some(0), CODE, &["e81"], 0)), ["Send"], "counted over several calls");
        assert!(cover.drew(Some(0), CODE, &["e67"], 0).is_empty());
        cover.pressed(Some(1), "ListItem \"Response\"");
        assert!(cover.drew(Some(1), CODE, &["e67"], 0).is_empty(), "explained in the part before");
        assert!(cover.drew(None, CODE, &["e65"], 0).is_empty() && besides(&[]).is_empty());
        cover.pressed(Some(0), "ListItem \"Response\"");
        assert_eq!(cover.drew(Some(0), CODE, &["e67"], 0), ["e65 ComboBox = \"GET\""], "another tour, and what was opened is known");
    }

    #[test]
    fn what_was_drawn_is_explained_before_the_next_thing_is_opened() {
        let mut cover = Cover::default();
        assert!(cover.hurries(Some(0), 0).is_none(), "nothing was drawn");
        cover.drew(Some(0), CODE, &["e65"], 10);
        assert!(cover.hurries(Some(0), 10).is_some());
        assert!(cover.hurries(Some(0), 10).is_none(), "once");
        cover.drew(Some(0), CODE, &["e65"], 10);
        assert!(cover.hurries(Some(0), 50).is_none(), "it has spoken");
        cover.drew(Some(0), CODE, &["e65"], 50);
        assert!(cover.hurries(None, 50).is_none(), "the tour is over");
    }
}
