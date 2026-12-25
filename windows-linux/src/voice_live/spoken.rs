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
    /// Which part it is showing them while on a tour (`tour`).
    pub part: Option<usize>,
    /// What that part is called, if it is a section to be opened.
    pub section: Option<String>,
    /// What they said when they asked for something to be tried out.
    pub example: Option<String>,
    /// The names of what the panels of that part list besides (`cover`).
    pub left: Vec<String>,
    /// How much the assistant has said, in letters: more than before when it
    /// has spoken since.
    pub told: usize,
    /// They want to be taught, and had to be asked something first.
    owed: bool,
    /// The request that was seen to.
    settled: Option<u64>,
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

/// Beginnings of the words that ask to be taught something.
const TEACH: [&str; 16] = [
    "spieg", "guidam", "insegn", "illustra", "annot", "capire", "impar", "explain", "teach", "tutorial", "learn", "expliq", "explic", "erklär", "enseñ",
    "ensin",
];
/// And of those that say it is not about one thing.
const ALL_OF_IT: [&str; 24] = [
    "tutt", "ogni", "passo", "passi", "piano", "inter", "complet", "prova", "esempio", "every", "whole", "all", "entire", "step", "example", "todo", "toda",
    "cada", "paso", "tout", "chaque", "étape", "alles", "schritt",
];
const GO_ON: [&str; 6] = ["continu", "prosegu", "weiter", "keep going", "go on", "vai avanti"];

/// "Una chiamata di test", "a sample request": what is made, and what for.
const MADE: [&str; 5] = ["chiamat", "richiest", "request", "call", "llamad"];
const TRIED: [&str; 9] = ["test", "prova", "provar", "esempi", "example", "sample", "demo", "trial", "ejemplo"];

/// Whether a trial call is spoken of, as something to do. "Non hai fatto una
/// chiamata di prova" is a complaint: `asked` leaves that out.
fn trial_call(text: &str, asked: bool) -> bool {
    let words = words(text);
    let starts = |at: usize, stems: &[&str]| stems.iter().any(|stem| words[at].starts_with(stem));
    (0..words.len()).filter(|at| starts(*at, &MADE)).any(|at| {
        let near = at.saturating_sub(2)..words.len().min(at + 3);
        let negated = (at.saturating_sub(5)..at).any(|before| {
            let complains = words.get(before + 1).is_some_and(|next| ["hai", "have", "has"].contains(&next.as_str()));
            NOT.contains(&words[before].as_str()) && (asked || !complains) || asked && ["didn't", "didn’t", "haven't", "haven’t"].contains(&words[before].as_str())
        });
        !negated && near.into_iter().any(|other| starts(other, &TRIED))
    })
}

/// Whether they want to be taken through something from beginning to end.
fn teaches(text: &str) -> bool {
    let words = words(text);
    let asks = |stems: &[&str]| {
        words.iter().enumerate().any(|(at, word)| {
            stems.iter().any(|stem| word.starts_with(stem)) && !words[at.saturating_sub(2)..at].iter().any(|before| NOT.contains(&before.as_str()))
        })
    };
    let (alone, together): (Vec<&str>, Vec<&str>) = GO_ON.iter().partition(|stem| !stem.contains(' '));
    asks(&TEACH) && asks(&ALL_OF_IT) || asks(&alone) || together.iter().any(|said| words.join(" ").contains(said))
}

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
            if self.part.is_none() {
                self.example = None;
            }
            self.before = std::mem::take(&mut self.since);
            self.person.clear();
            self.request += 1;
        }
        self.person.push_str(text);
        self.times += 1;
        let words = words(&self.person);
        let tried = words.iter().any(|word| TRIED.iter().any(|stem| word.starts_with(stem)));
        if trial_call(&self.person, false) || tried && teaches(&self.person) {
            self.example = Some(self.person.trim().to_string());
        }
    }

    pub fn said(&mut self, text: &str) {
        self.since.push_str(text);
        self.told += text.trim().len();
    }

    /// It goes on by itself with something else: a yes from now on does not
    /// answer what it said before, and still begins a new request.
    pub fn went_on(&mut self) {
        self.since = " ".into();
    }

    /// Whether they asked for a trial call to be made: that is the yes to
    /// sending it.
    pub fn wants_a_call(&self) -> bool {
        trial_call(&self.person, true)
    }

    /// The last thing it said is a question, not answered yet.
    fn asks(&self) -> bool {
        self.since.trim_end().ends_with('?')
    }

    /// Whether they asked to be taught something from beginning to end, and
    /// got one answer. True once for each request: the model may see that
    /// there is nothing more to it.
    pub fn owes_more(&mut self) -> bool {
        if self.settled == Some(self.request) || self.since.trim().is_empty() {
            return false;
        }
        self.owed = teaches(&self.person) || trial_call(&self.person, false) || self.owed && self.agrees();
        // Then what they say to that comes first.
        let more = self.owed && !self.asks();
        if more {
            self.settle();
        }
        more
    }

    pub fn settle(&mut self) {
        self.settled = Some(self.request);
        self.owed = false;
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

    // As it happened on 25 December 2026.
    #[test]
    fn who_wants_to_be_taught_is_not_left_after_one_answer() {
        for all in [
            "Devi continuare, non ti devi fermare, devi continuare a spiegarmi tutto.",
            "Ora voglio che mi annoti tutto quanto qui l'estensione, quindi guidami passo passo.",
            "Explain the whole app to me",
            "Ok, vai avanti",
        ] {
            assert!(teaches(all), "{all}");
        }
        for other in ["Apri Chrome", "Spiegami questo pulsante", "Chiudi tutte le schede", "Non spiegarmi tutto", "Non continuare", ""] {
            assert!(!teaches(other), "{other}");
        }
        let mut spoken = Spoken::default();
        spoken.heard("Fai una prova con una richiesta di esempio. Devi spiegarmi le cose passo passo.");
        assert!(!spoken.owes_more(), "not answered yet");
        spoken.said("Per farlo ho bisogno del tuo consenso: posso procedere?");
        assert!(!spoken.owes_more() && !spoken.owes_more(), "it waits for them");
        spoken.heard("Sì, procedi.");
        assert!(!spoken.owes_more());
        spoken.said("La richiesta è andata a buon fine.");
        assert!(spoken.owes_more());
        assert!(!spoken.owes_more(), "once");
        spoken.heard("Spiegami tutto");
        spoken.said("Vuoi che apra la risposta?");
        assert!(!spoken.owes_more());
        spoken.heard("No, apri Chrome");
        spoken.said("Fatto.");
        assert!(!spoken.owes_more(), "something else now");
    }

    // As it happened on 26 December 2026.
    #[test]
    fn a_trial_call_that_was_asked_for_is_known() {
        let calls = |text: &str| (trial_call(text, true), trial_call(text, false));
        for asked in ["voglio che mi fai una chiamata di test e mi spieghi tutto", "Fai una richiesta di esempio", "make a sample request", "Send a test call"] {
            assert_eq!(calls(asked), (true, true), "{asked}");
        }
        assert_eq!(calls("Sì, ma non hai fatto una una chiamata di prova, non hai cambiato metodo."), (false, true));
        for other in ["Non fare chiamate di prova", "Prova a scrivere a Marco la mia richiesta", "Chiama Marco", "Apri la scheda Tests", ""] {
            assert_eq!(calls(other), (false, false), "{other}");
        }
        let mut spoken = Spoken::default();
        spoken.heard("Spiegami tutto dalla A alla Z e fai ");
        assert!(spoken.example.is_none());
        spoken.heard("una chiamata di test");
        spoken.part = Some(0);
        spoken.said("Ecco.");
        spoken.heard("Ok");
        assert!(spoken.example.is_some(), "still to be done on this tour");
        spoken.part = None;
        spoken.said("Ecco.");
        spoken.heard("Apri Chrome");
        assert!(spoken.example.is_none());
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
