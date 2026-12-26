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
/// The same in a step that is to be done: it needs their yes, and asked three
/// times in half a minute instead of waiting for it.
const FOR_THEIR_YES: Duration = Duration::from_secs(45);
/// Their words are written down a moment after the model has heard them: the
/// request for the tour itself is not an interruption of it.
const WRITTEN_WITHIN: Duration = Duration::from_secs(2);
const MOST_PARTS: usize = 30;
/// How often it is sent back to what a part has besides.
const MOST_ROUNDS: u8 = 3;
/// How often in a row it may do nothing when told to go on.
const MOST_SILENT: u8 = 3;
/// How often it is told to do what it only talked about.
const MOST_URGED: u8 = 2;
const LONGEST_NAME: usize = 80;

const HOW: &str = "Open it if it is not on screen and read the app, without a query. Then draw on everything in it, each field, button, list, tab and result, with one annotate call that clears the earlier ones: \
the tab or button that opened it is not enough. Then explain each aloud to somebody who has never seen it: what it is for, when and how \
one uses it, with a small example. Take several sentences for that. Keep to the language you have been speaking, say nothing of this message, and \
do not ask whether to go on";

/// For a step that is to be done.
const DO: &str = "This is to be done for real, not described: work the app itself with your tools, choose from the list, fill in the field, press \
the button. Say in a sentence what you do and why, do it, read the app, and then draw on what came of it and explain that aloud to somebody \
who has never seen it. Use harmless values, such as a GET to the address that is there. If a tool says that it needs their yes, ask for it in \
one short question, and wait. To change what a field holds use set_value, and leave it when it is right already. Keep to the language you have been speaking, say nothing of this message, and do not ask whether to go on";

/// What the model is told when nothing is going on.
#[derive(Debug, PartialEq)]
pub enum Next {
    GoOn(String),
    /// That was all of it.
    Finish(String),
    /// It was told several times and did nothing.
    GiveUp,
}

#[derive(Debug, Clone, PartialEq)]
struct Part {
    name: String,
    /// Something to do, and not only to explain.
    step: bool,
}

#[derive(Debug)]
pub struct Tour {
    parts: Vec<Part>,
    at: usize,
    began: Instant,
    /// What it did since it was last told to go on.
    shown: bool,
    said: bool,
    /// It did something in this part.
    acted: bool,
    /// How often it was told to do the step it had only talked about.
    urged: u8,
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
    /// It was kept from ending this by itself.
    kept: bool,
}

impl Tour {
    pub fn new(args: &Value, now: Instant) -> Result<Self, String> {
        let mut tour = Self { parts: Vec::new(), at: 0, began: now, shown: false, said: false, acted: false, urged: 0, again: false, rounds: 0, silent: 0, offered: Vec::new(), offering: Vec::new(), talked: false, asked: false, kept: false };
        tour.add(args);
        if tour.parts.is_empty() {
            return Err("say in parts which sections there are to explain, in order, and in try_out what is to be done".into());
        }
        Ok(tour)
    }

    /// Put parts at the end that are not in it yet: what is explained before
    /// what is done.
    fn add(&mut self, args: &Value) {
        let named = |key: &str| args[key].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect::<Vec<_>>();
        // "Activity, Collections, Env" as one part was one sentence for three.
        for name in named("parts").iter().flat_map(|part| part.split([',', ';'])) {
            let first_step = self.parts.iter().position(|part| part.step).filter(|at| *at > self.at);
            self.put(first_step, name, false);
        }
        for name in named("try_out") {
            self.put(None, &name, true);
        }
    }

    fn put(&mut self, at: Option<usize>, name: &str, step: bool) {
        let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(LONGEST_NAME).collect();
        let known = self.parts.iter().any(|known| known.step == step && known.name.to_lowercase() == name.to_lowercase());
        if !name.is_empty() && !known && self.parts.len() < MOST_PARTS {
            self.parts.insert(at.unwrap_or(self.parts.len()), Part { name, step });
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
        format!("part {} of {}, {}", self.at + 1, self.parts.len(), self.parts[self.at].name)
    }

    fn how(&self) -> &'static str {
        if self.parts[self.at].step { DO } else { HOW }
    }

    /// The section this part is about, unless it is something to do.
    pub fn section(&self) -> Option<String> {
        Some(&self.parts[self.at]).filter(|part| !part.step).map(|part| part.name.clone())
    }

    /// The answer to the call that began it.
    pub fn begin(&self) -> String {
        format!("the tour is on. Now do {}. {}. After each part you are told to go on with the next", self.place(), self.how())
    }

    pub fn shown(&mut self) {
        self.shown = true;
    }

    pub fn acted(&mut self) {
        self.acted = true;
    }

    pub fn said(&mut self, text: &str) {
        self.said = true;
        if !text.trim().is_empty() {
            self.asked = text.trim_end().ends_with('?');
        }
    }

    /// Asked by the model to end although nobody spoke: whether it goes on
    /// instead. Once: it may know better.
    pub fn goes_on(&mut self) -> bool {
        !self.talked && !std::mem::replace(&mut self.kept, true)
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
            (_, true) if self.parts[self.at].step => FOR_THEIR_YES,
            (_, true) => FOR_AN_ANSWER,
            _ => BREATH,
        }
    }

    /// Of what the panels list besides, what no other part is about.
    fn own(&self, left: Vec<String>) -> Vec<String> {
        let other = |name: &str| {
            let name = name.to_lowercase();
            self.parts.iter().map(|part| part.name.to_lowercase()).any(|part| part.contains(&name) || part.len() > 2 && name.contains(&part))
        };
        left.into_iter().filter(|name| !other(name) && !self.offered.contains(name)).collect()
    }

    /// `left` is what the panels list that was not drawn on (`cover`), and
    /// `example` what they said when they asked for something to be tried out.
    pub fn next(&mut self, left: Vec<String>, example: Option<String>) -> Next {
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
        let step = self.parts[self.at].step;
        if step && !self.acted && !asked && (said || shown) && self.urged < MOST_URGED {
            (self.urged, self.silent) = (self.urged + 1, 0);
            text.push_str(&format!("you have only talked about {}, and nothing was done in the app. {DO}.", self.place()));
            return Next::GoOn(text);
        }
        // What was done needs no drawing once it was explained.
        let done = done || step && self.acted && said;
        if !done {
            self.silent = if said || shown || talked { 0 } else { self.silent + 1 };
            if self.silent >= MOST_SILENT {
                return Next::GiveUp;
            }
            if self.again && !talked {
                // It has had its chance, or had nothing to add.
                return self.pass(text, example);
            }
            self.again = !talked;
            text.push_str(&format!("you have not shown and explained {} yet. Do it now. {}.", self.place(), self.how()));
            return Next::GoOn(text);
        }
        let before = self.parts[self.at].name.clone();
        (self.again, self.silent) = (false, 0);
        let left = self.own(left);
        // Of the steps, only the last leaves something to look at.
        let looks = !step || self.at + 1 == self.parts.len();
        if shown && looks && !left.is_empty() && self.rounds < MOST_ROUNDS {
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
        self.pass(text, example)
    }

    /// On to the next part.
    fn pass(&mut self, mut text: String, example: Option<String>) -> Next {
        // They asked for a test call, and it was only explained how to.
        if let Some(words) = example.filter(|_| self.at + 1 == self.parts.len() && !self.parts.iter().any(|part| part.step)) {
            text.push_str(&format!("they also asked for something to be tried out, and that was not done yet: \"{}\". ", words.replace('"', "'")));
            self.put(None, "set up the example they asked for", true);
            self.put(None, "carry it out, with the button that runs it", true);
            self.put(None, "its result", false);
        }
        let before = &self.parts[self.at].name;
        (self.again, self.rounds, self.acted, self.urged) = (false, 0, false, 0);
        self.offered.append(&mut self.offering);
        text.push_str(&format!("if something in {before} is still left, further down too, explain that first. "));
        if self.at + 1 == self.parts.len() {
            text.push_str("That was the last part: clear the annotations, and say in one sentence that this was all of it.");
            return Next::Finish(text);
        }
        self.at += 1;
        text.push_str(&format!("Then go on by yourself with {}. {}.", self.place(), self.how()));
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
        assert!(told(tour.next(Vec::new(), None)).contains("part 2 of 2, Collections"));
        tour.shown();
        tour.said("È lo storico.");
        assert!(matches!(tour.next(Vec::new(), None), Next::Finish(_)));
    }

    #[test]
    fn a_part_only_announced_is_asked_for_once_more_and_never_forever() {
        let mut tour = tour(&["Activity", "Collections", "Env"]);
        tour.said("È lo storico.");
        assert!(told(tour.next(Vec::new(), None)).contains("not shown and explained part 1 of 3"));
        tour.said("È lo storico.");
        assert!(told(tour.next(Vec::new(), None)).contains("part 2 of 3"), "it has had its chance");
        assert!(told(tour.next(Vec::new(), None)).contains("not shown and explained part 2 of 3"));
        assert!(told(tour.next(Vec::new(), None)).contains("part 3 of 3"));
        assert_eq!(tour.next(Vec::new(), None), Next::GiveUp);
    }

    #[test]
    fn the_person_can_talk_in_between() {
        let mut tour = tour(&["Activity", "Collections"]);
        let began = tour.began;
        tour.talked(Some(began - Duration::from_secs(1)), began + Duration::from_millis(300));
        assert_eq!(tour.pause(), BREATH, "that was the request itself");
        tour.talked(Some(began + Duration::from_millis(500)), began + Duration::from_secs(1));
        assert_eq!(tour.pause(), AFTER_THEM);
        let text = told(tour.next(Vec::new(), None));
        assert!(text.contains("end_tour") && text.contains("part 1 of 2"), "{text}");
        assert_eq!(tour.pause(), BREATH);
        assert!(!told(tour.next(Vec::new(), None)).contains("end_tour"));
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
        let text = told(tour.next(left(&["Result", "Headers", "Cookies"]), None));
        assert!(text.contains("Activity is not finished: \"Headers\", \"Cookies\" are"), "{text}");
        assert!(told(tour.next(Vec::new(), None)).contains("part 2 of 2"), "none of it belonged there");
        for _ in 0..MOST_ROUNDS {
            explained(&mut tour);
            assert!(told(tour.next(left(&["Cookies", "Docs"]), None)).contains("finished: \"Docs\" are"), "Cookies were left out once already");
        }
        explained(&mut tour);
        assert!(matches!(tour.next(left(&["Docs"]), None), Next::Finish(_)), "not forever");
    }

    // "Pulsante Send" was a part, and nothing was sent.
    #[test]
    fn what_is_to_be_tried_out_is_done_and_not_described() {
        let parts = json!({ "parts": ["Activity, Env"], "try_out": ["Choose a method, such as GET", "Press Send"] });
        let mut tour = Tour::new(&parts, Instant::now()).unwrap();
        assert_eq!(tour.parts.len(), 4, "{:?}", tour.parts);
        assert_eq!(tour.section().as_deref(), Some("Activity"));
        let talk = |tour: &mut Tour| {
            tour.shown();
            tour.said("Ecco.");
            told(tour.next(Vec::new(), Some("fai una prova".into())))
        };
        assert!(talk(&mut tour).contains("part 2 of 4, Env"));
        let text = talk(&mut tour);
        assert!(text.contains("part 3 of 4") && text.contains("for real"), "{text}");
        assert_eq!(tour.section(), None);
        tour.said("Posso premere Invia?");
        assert_eq!(tour.pause(), FOR_THEIR_YES);
        assert!(talk(&mut tour).contains("only talked about part 3 of 4"));
        tour.acted();
        assert!(talk(&mut tour).contains("part 4 of 4, Press Send"));
        assert!(talk(&mut tour).contains("only talked about") && talk(&mut tour).contains("only talked about"));
        tour.shown();
        tour.said("Ecco.");
        assert!(matches!(tour.next(Vec::new(), None), Next::Finish(_)), "not forever");
    }

    #[test]
    fn an_example_that_was_asked_for_and_left_out_is_put_at_the_end() {
        let mut tour = tour(&["Activity"]);
        tour.shown();
        tour.said("Ecco.");
        let text = told(tour.next(Vec::new(), Some("fammi una chiamata di test".into())));
        assert!(text.contains("chiamata di test") && text.contains("part 2 of 4, set up"), "{text}");
        tour.acted();
        tour.said("Ecco.");
        assert!(told(tour.next(Vec::new(), Some("x".into()))).contains("part 3 of 4, carry it out"));
        // Sections found on the way come before what is still to be done.
        tour.asked_again(&json!({ "parts": ["Cookies"] }), Instant::now()).unwrap();
        assert_eq!(tour.parts.last().unwrap().name, "Cookies");
    }

    #[test]
    fn a_question_is_waited_for_but_not_forever() {
        let mut tour = tour(&["Send a request", "Headers"]);
        tour.said("Posso inviare la richiesta");
        tour.said("?");
        assert_eq!(tour.pause(), FOR_AN_ANSWER);
        let text = told(tour.next(Vec::new(), None));
        assert!(text.contains("not answered") && text.contains("part 2 of 2"), "{text}");
        assert_eq!(tour.pause(), BREATH);
    }

    #[test]
    fn asked_for_again_it_goes_on_and_does_not_start_over() {
        let mut tour = tour(&["Activity", " activity ", ""]);
        assert_eq!(tour.parts, [Part { name: "Activity".into(), step: false }]);
        tour.shown();
        tour.asked_again(&json!({ "parts": ["Activity", "Env"] }), Instant::now()).unwrap();
        tour.said("È lo storico.");
        assert!(told(tour.next(Vec::new(), None)).contains("part 2 of 2, Env"));
        tour.talked = true;
        tour.asked_again(&json!({ "parts": ["Settings"] }), Instant::now()).unwrap();
        assert_eq!(tour.place(), "part 1 of 1, Settings");
        assert!(Tour::new(&json!({}), Instant::now()).is_err());
    }
}
