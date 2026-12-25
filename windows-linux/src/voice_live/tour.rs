//! Showing the person around a whole program, one part after the other.
//!
//! The model ends its turn once it has explained what is on screen, and then
//! nothing makes it go on: asked to explain an extension "piano piano", it
//! stopped after the first annotations, and again after each "vai avanti". So
//! it says at the start which parts there are, and the session tells it to go
//! on with the next one whenever it has finished one.

use std::time::{Duration, Instant};

use serde_json::Value;

/// The silence between two parts: enough to take it in, or to say something.
const BREATH: Duration = Duration::from_millis(1500);
/// After the person talked, they may be about to say more.
const AFTER_THEM: Duration = Duration::from_secs(4);
/// After it asked them something. It may also ask what it was told not to,
/// whether to go on, and then they need not say.
const FOR_AN_ANSWER: Duration = Duration::from_secs(12);
/// Their words are written down a moment after the model has heard them: the
/// request for the tour itself is not an interruption of it.
const WRITTEN_WITHIN: Duration = Duration::from_secs(2);
const MOST_PARTS: usize = 30;
/// How often it is sent back to what a part has besides.
const MOST_ROUNDS: u8 = 3;
/// How often in a row it may do nothing when told to go on.
const MOST_SILENT: u8 = 3;
const LONGEST_NAME: usize = 80;

const HOW: &str = "If it is a section, open it if it is not on screen and read the app, without a query; if it is a step, do it and read what \
came of it. Then draw on everything in it, each field, button, list, tab and result, with one annotate call that clears the earlier ones: \
the tab or button that opened it is not enough. Then explain each aloud to somebody who has never seen it: what it is for, when and how \
one uses it, with a small example. Take several sentences for that. Keep to the language you have been speaking, say nothing of this message, and \
do not ask whether to go on";

/// What the model is told when nothing is going on.
#[derive(Debug, PartialEq)]
pub enum Next {
    GoOn(String),
    /// That was all of it.
    Finish(String),
    /// It was told several times and did nothing.
    GiveUp,
}

#[derive(Debug)]
pub struct Tour {
    parts: Vec<String>,
    at: usize,
    began: Instant,
    /// What it did since it was last told to go on.
    shown: bool,
    said: bool,
    /// It was told a second time to do this part.
    again: bool,
    /// How often it was sent back to this part for what it had left out.
    rounds: u8,
    silent: u8,
    /// What earlier parts were sent back for.
    offered: Vec<String>,
    /// The same for this one.
    offering: Vec<String>,
    /// The person talked since.
    talked: bool,
    /// The last thing it said is a question.
    asked: bool,
}

impl Tour {
    pub fn new(args: &Value, now: Instant) -> Result<Self, String> {
        let mut tour = Self { parts: Vec::new(), at: 0, began: now, shown: false, said: false, again: false, rounds: 0, silent: 0, offered: Vec::new(), offering: Vec::new(), talked: false, asked: false };
        tour.add(args);
        if tour.parts.is_empty() {
            return Err("say in parts which sections there are to explain, in order".into());
        }
        Ok(tour)
    }

    /// Put parts at the end that are not in it yet.
    fn add(&mut self, args: &Value) {
        for part in args["parts"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let part: String = part.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(LONGEST_NAME).collect();
            let known = self.parts.iter().any(|known| known.to_lowercase() == part.to_lowercase());
            if !part.is_empty() && !known && self.parts.len() < MOST_PARTS {
                self.parts.push(part);
            }
        }
    }

    /// Asked for once more: a new one if the person said something since, and
    /// otherwise the same one, with the parts it has found on the way. Begun
    /// anew each time, it would never end.
    pub fn asked_again(&mut self, args: &Value, now: Instant) -> Result<(), String> {
        if self.talked {
            *self = Self::new(args, now)?;
        } else {
            self.add(args);
        }
        Ok(())
    }

    /// "part 2 of 5, Collections"
    pub fn place(&self) -> String {
        format!("part {} of {}, {}", self.at + 1, self.parts.len(), self.parts[self.at])
    }

    /// The answer to the call that began it.
    pub fn begin(&self) -> String {
        format!("the tour is on. Now do {}. {HOW}: after each part you are told to go on with the next", self.place())
    }

    pub fn shown(&mut self) {
        self.shown = true;
    }

    pub fn said(&mut self, text: &str) {
        self.said = true;
        if !text.trim().is_empty() {
            self.asked = text.trim_end().ends_with('?');
        }
    }

    /// Which part this is, from 0.
    pub fn at(&self) -> usize {
        self.at
    }

    /// The person was heard; `since` is when they last began to talk.
    pub fn talked(&mut self, since: Option<Instant>, now: Instant) {
        self.talked |= since.is_some_and(|since| since > self.began) || now.saturating_duration_since(self.began) > WRITTEN_WITHIN;
    }

    /// How long nothing has to go on before it is told to continue.
    pub fn pause(&self) -> Duration {
        match (self.talked, self.asked) {
            (true, false) => AFTER_THEM,
            (_, true) => FOR_AN_ANSWER,
            _ => BREATH,
        }
    }

    /// Of what the panels list besides, what no other part is about.
    fn own(&self, left: Vec<String>) -> Vec<String> {
        let other = |name: &str| {
            let name = name.to_lowercase();
            self.parts.iter().map(|part| part.to_lowercase()).any(|part| part.contains(&name) || part.len() > 2 && name.contains(&part))
        };
        left.into_iter().filter(|name| !other(name) && !self.offered.contains(name)).collect()
    }

    /// `left` is what the panels list that was not drawn on (`cover`).
    pub fn next(&mut self, left: Vec<String>) -> Next {
        let (shown, said) = (std::mem::take(&mut self.shown), std::mem::take(&mut self.said));
        let (talked, asked) = (std::mem::take(&mut self.talked), std::mem::take(&mut self.asked));
        let mut text = String::from("[tour] ");
        if talked {
            text.push_str("The person said something meanwhile. If they want you to stop, or something else instead, call end_tour and do that. If not: ");
        }
        // It also ends its turn between saying that it will and doing it.
        let done = shown && said || self.again && (shown || said) || asked;
        if asked {
            text.push_str("They have not answered your question. Do nothing that needs their yes, and go on without it: ");
        }
        if !done {
            self.silent = if said || shown || talked { 0 } else { self.silent + 1 };
            if self.silent >= MOST_SILENT {
                return Next::GiveUp;
            }
            if self.again && !talked {
                // It has had its chance, or had nothing to add.
                return self.pass(text);
            }
            self.again = !talked;
            text.push_str(&format!("you have not shown and explained {} yet. Do it now. {HOW}.", self.place()));
            return Next::GoOn(text);
        }
        let before = self.parts[self.at].clone();
        (self.again, self.silent) = (false, 0);
        let left = self.own(left);
        if shown && !left.is_empty() && self.rounds < MOST_ROUNDS {
            self.rounds += 1;
            text.push_str(&format!(
                "{before} is not finished: \"{}\" are there too and were not explained. Open those that are tabs or sections one at a \
time, draw on what is in each, and explain it aloud before the next; draw on and explain the others where they are. Leave out only \
what has nothing to do with {before}. Say nothing of this message.",
                left.join("\", \"")
            ));
            self.offering.extend(left);
            // It may see that none of them belongs to this.
            self.again = true;
            return Next::GoOn(text);
        }
        self.pass(text)
    }

    /// On to the next part.
    fn pass(&mut self, mut text: String) -> Next {
        let before = &self.parts[self.at];
        (self.again, self.rounds) = (false, 0);
        self.offered.append(&mut self.offering);
        text.push_str(&format!("if something in {before} is still left, further down too, explain that first. "));
        if self.at + 1 == self.parts.len() {
            text.push_str("That was the last part: clear the annotations, and say in one sentence that this was all of it.");
            return Next::Finish(text);
        }
        self.at += 1;
        text.push_str(&format!("Then go on by yourself with {}. {HOW}.", self.place()));
        Next::GoOn(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tour(parts: &[&str]) -> Tour {
        Tour::new(&json!({ "parts": parts }), Instant::now()).unwrap()
    }

    fn told(next: Next) -> String {
        match next {
            Next::GoOn(text) => text,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn each_part_is_followed_by_the_next_until_the_last() {
        let mut tour = tour(&["Activity", "Collections"]);
        assert!(tour.begin().contains("part 1 of 2, Activity"));
        tour.shown();
        tour.said("È lo storico.");
        assert!(told(tour.next(Vec::new())).contains("part 2 of 2, Collections"));
        tour.shown();
        tour.said("È lo storico.");
        assert!(matches!(tour.next(Vec::new()), Next::Finish(_)));
    }

    #[test]
    fn a_part_only_announced_is_asked_for_once_more_and_never_forever() {
        let mut tour = tour(&["Activity", "Collections", "Env"]);
        tour.said("È lo storico.");
        assert!(told(tour.next(Vec::new())).contains("not shown and explained part 1 of 3"));
        tour.said("È lo storico.");
        assert!(told(tour.next(Vec::new())).contains("part 2 of 3"), "it has had its chance");
        assert!(told(tour.next(Vec::new())).contains("not shown and explained part 2 of 3"));
        assert!(told(tour.next(Vec::new())).contains("part 3 of 3"));
        assert_eq!(tour.next(Vec::new()), Next::GiveUp);
    }

    #[test]
    fn the_person_can_talk_in_between() {
        let mut tour = tour(&["Activity", "Collections"]);
        let began = tour.began;
        tour.talked(Some(began - Duration::from_secs(1)), began + Duration::from_millis(300));
        assert_eq!(tour.pause(), BREATH, "that was the request itself");
        tour.talked(Some(began + Duration::from_millis(500)), began + Duration::from_secs(1));
        assert_eq!(tour.pause(), AFTER_THEM);
        let text = told(tour.next(Vec::new()));
        assert!(text.contains("end_tour") && text.contains("part 1 of 2"), "{text}");
        assert_eq!(tour.pause(), BREATH);
        assert!(!told(tour.next(Vec::new())).contains("end_tour"));
    }

    // Of a response it explained the first tab, and named the others.
    #[test]
    fn a_part_is_finished_before_the_next() {
        let mut tour = tour(&["Activity", "Result"]);
        let left = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        let explained = |tour: &mut Tour| {
            tour.shown();
            tour.said("Ecco.");
        };
        explained(&mut tour);
        let text = told(tour.next(left(&["Result", "Headers", "Cookies"])));
        assert!(text.contains("Activity is not finished: \"Headers\", \"Cookies\" are"), "{text}");
        assert!(told(tour.next(Vec::new())).contains("part 2 of 2"), "none of it belonged there");
        for _ in 0..MOST_ROUNDS {
            explained(&mut tour);
            assert!(told(tour.next(left(&["Cookies", "Docs"]))).contains("finished: \"Docs\" are"), "Cookies were left out once already");
        }
        explained(&mut tour);
        assert!(matches!(tour.next(left(&["Docs"])), Next::Finish(_)), "not forever");
    }

    #[test]
    fn a_question_is_waited_for_but_not_forever() {
        let mut tour = tour(&["Send a request", "Headers"]);
        tour.said("Posso inviare la richiesta");
        tour.said("?");
        assert_eq!(tour.pause(), FOR_AN_ANSWER);
        let text = told(tour.next(Vec::new()));
        assert!(text.contains("not answered") && text.contains("part 2 of 2"), "{text}");
        assert_eq!(tour.pause(), BREATH);
    }

    #[test]
    fn asked_for_again_it_goes_on_and_does_not_start_over() {
        let mut tour = tour(&["Activity", " activity ", ""]);
        assert_eq!(tour.parts, ["Activity"]);
        tour.shown();
        tour.asked_again(&json!({ "parts": ["Activity", "Env"] }), Instant::now()).unwrap();
        tour.said("È lo storico.");
        assert!(told(tour.next(Vec::new())).contains("part 2 of 2, Env"));
        tour.talked = true;
        tour.asked_again(&json!({ "parts": ["Settings"] }), Instant::now()).unwrap();
        assert_eq!(tour.place(), "part 1 of 1, Settings");
        assert!(Tour::new(&json!({}), Instant::now()).is_err());
    }
}
