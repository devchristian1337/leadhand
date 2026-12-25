//! What was said last, for the tools: some things are done only when the
//! person asked for them, and the model's word is not enough for that.

/// The last exchange, as it is written down.
#[derive(Debug, Default)]
pub struct Spoken {
    /// What the person said, since the assistant last spoke.
    pub person: String,
    /// What the assistant said before that: they may be answering it.
    before: String,
    /// What it has said since.
    since: String,
    /// Goes up whenever the person is heard to say something.
    pub times: u64,
    /// Which request this is: a new one begins when they talk after the
    /// assistant did.
    pub request: u64,
    /// It is showing them around a program (`tour`).
    pub touring: bool,
}

/// Beginnings of words that ask for something to be closed.
const CLOSING: [&str; 36] = [
    "esc", "escape", "chiud", "chius", "annull", "togli", "leva", "esci", "uscire", "clos", "dismiss", "cancel", "exit", "quit", "hide", "nascond",
    "cierr", "cerr", "sal", "salir", "quita", "ferm", "annul", "échap", "schließ", "schliess", "abbrech", "fech", "sair", "sluit", "zamkn", "закр",
    "닫", "閉じ", "关闭", "關閉",
];
/// Of those, the ones that are whole words: "sal" is not "salva".
const WHOLE: [&str; 7] = ["esc", "leva", "esci", "sal", "salir", "hide", "sair"];
const NOT: [&str; 14] = ["non", "not", "don't", "don’t", "dont", "never", "senza", "without", "no", "nicht", "ne", "não", "niet", "mai"];
const YES: [&str; 20] = [
    "sì", "si", "sí", "yes", "yeah", "yep", "ok", "okay", "certo", "vai", "bene", "sure", "please", "ja", "oui", "sim", "fallo", "네", "да", "はい",
];

pub fn words(text: &str) -> Vec<String> {
    let edge = |c: char| !c.is_alphanumeric();
    text.split_whitespace().map(|word| word.trim_matches(edge).to_lowercase()).filter(|word| !word.is_empty()).collect()
}

fn closes(text: &str) -> bool {
    let words = words(text);
    words.iter().enumerate().any(|(at, word)| {
        let asks = CLOSING.iter().any(|start| {
            if WHOLE.contains(start) {
                word == start
            } else if start.is_ascii() {
                word.starts_with(start)
            } else {
                // No spaces between words in some of these languages.
                word.contains(start)
            }
        });
        asks && !words[at.saturating_sub(2)..at].iter().any(|before| NOT.contains(&before.as_str()))
    })
}

impl Spoken {
    pub fn heard(&mut self, text: &str) {
        if !self.since.is_empty() {
            self.before = std::mem::take(&mut self.since);
            self.person.clear();
            self.request += 1;
        }
        self.person.push_str(text);
        self.times += 1;
    }

    pub fn said(&mut self, text: &str) {
        self.since.push_str(text);
    }

    /// It goes on by itself with something else: a yes from now on does not
    /// answer what it said before, and still begins a new request.
    pub fn went_on(&mut self) {
        self.since = " ".into();
    }

    /// Whether the person asked for one of these things, given by the
    /// beginnings of their words, or said yes when they were asked about it.
    pub fn wants(&self, stems: &[&str]) -> bool {
        let names = |text: &str| {
            let words = words(text);
            words.iter().enumerate().any(|(at, word)| {
                // "Non ho detto di disinstallarla."
                stems.iter().any(|stem| word.starts_with(stem)) && !words[at.saturating_sub(5)..at].iter().any(|before| NOT.contains(&before.as_str()))
            })
        };
        names(&self.person) || self.agrees() && names(&self.before)
    }

    /// A short yes to a question.
    fn agrees(&self) -> bool {
        let words = words(&self.person);
        words.len() <= 5 && words.iter().any(|word| YES.contains(&word.as_str())) && !words.iter().any(|word| word == "no") && self.before.contains('?')
    }

    /// Whether the person asked for something to be closed, or said yes when
    /// they were asked about that.
    pub fn wants_closing(&self) -> bool {
        closes(&self.person) || self.agrees() && closes(&self.before)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_person_can_ask_for_something_to_be_closed() {
        let wants = |person: &str| {
            let mut spoken = Spoken::default();
            spoken.heard(person);
            spoken.wants_closing()
        };
        for asked in ["Premi Esc.", "Chiudi questo pannello", "press escape", "Close it, please", "이 창 닫아 줘", "Togli questa finestra!", "Annulla"] {
            assert!(wants(asked), "{asked}");
        }
        for other in [
            "Adesso voglio che mi annoti tutte le impostazioni che vedi.",
            "Vai su Aspetto",
            "Non chiudere niente",
            "Non lo chiudere",
            "Salva il documento",
            "What does this describe?",
            "",
        ] {
            assert!(!wants(other), "{other}");
        }
    }

    #[test]
    fn a_yes_counts_for_what_was_asked() {
        let mut spoken = Spoken::default();
        spoken.heard("Annota ");
        spoken.heard("tutto");
        assert_eq!(spoken.person, "Annota tutto");
        // What the assistant says it will do is not what the person asked.
        spoken.said("C'è un avviso, devo chiuderlo prima.");
        assert!(!spoken.wants_closing());
        spoken.heard("Sì");
        assert!(!spoken.wants_closing(), "it was not a question");
        spoken.said("C'è una finestra davanti. ");
        spoken.said("La chiudo?");
        assert!(!spoken.wants_closing(), "not answered yet");
        spoken.heard("Sì, vai");
        assert!(spoken.wants_closing());
        spoken.said("Fatto. La chiudo?");
        spoken.heard("No, ok così");
        assert!(!spoken.wants_closing());
        spoken.said("Lo chiudo?");
        spoken.went_on();
        let request = spoken.request;
        spoken.heard("Sì");
        assert!(!spoken.wants_closing() && spoken.request == request + 1, "that was in another part");
        spoken.heard("");
    }
}
