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

/// A yes in more words than one: "ti do il consenso, procedi".
const CONSENT: [&str; 14] = [
    "consens", "acconsent", "autorizz", "permess", "conferm", "proced", "proceed", "confirm", "permission", "consent", "authoriz", "autoris", "d'accord",
    "agree",
];
/// How a sentence goes that has a yes in it and still is none.
const NOT_YET: [&str; 14] = ["ma", "però", "but", "aspetta", "wait", "prima", "first", "dopo", "later", "invece", "instead", "pero", "mais", "aber"];
/// "No, voglio che lo fai tu": a no to doing it themselves.
const YOU_DO_IT: [&str; 9] = ["tu", "fallo", "falla", "farlo", "farla", "procedi", "you", "tú", "toi"];
/// Beginnings of other words that are for it.
const FOR_IT: [&str; 10] = ["prem", "pure", "assolut", "cert", "vogl", "press", "absolut", "want", "claro", "natur"];
/// They want it left alone.
const LEAVE_IT: [&str; 12] = ["ferm", "basta", "stop", "annull", "lascia", "smett", "cancel", "leave", "niente", "nothing", "faccio", "fatto"];
/// "Effettua una chiamata": the words beside it that ask for one.
const MAKE: [&str; 14] = [
    "effettu", "fai", "fammi", "fare", "facci", "esegu", "lancia", "manda", "invia", "make", "run", "send", "do", "execute",
];
/// The most words a yes has.
const LONGEST_YES: usize = 12;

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

    /// The part, its section and how much was said, all at once: locked for
    /// each in one statement, the second waits for the first forever.
    pub fn tour(&self) -> (Option<usize>, Option<String>, usize) {
        (self.part, self.section.clone(), self.told)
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
    /// sending it, also when they have said something else since on the same
    /// tour. There, any call they ask for is one: "effettua una chiamata".
    pub fn wants_a_call(&self) -> bool {
        let words = words(&self.person);
        let starts = |word: &String, stems: &[&str]| stems.iter().any(|stem| word.starts_with(stem));
        let asks = || {
            words.iter().enumerate().any(|(at, word)| {
                let before = &words[at.saturating_sub(5)..at];
                starts(word, &MADE) && before.iter().any(|word| starts(word, &MAKE)) && !before.iter().any(|word| NOT.contains(&word.as_str()))
            })
        };
        trial_call(&self.person, true) || self.part.is_some() && (asks() || self.example.as_ref().is_some_and(|said| trial_call(said, true)) && !self.objects())
    }

    /// Whether what they said last is a no, a question, or not yet.
    fn objects(&self) -> bool {
        let words = words(&self.person);
        let is = |word: &String, list: &[&str]| list.contains(&word.as_str());
        // "No" to doing it themselves is a yes.
        let rest = match words.split_first() {
            Some((no, rest)) if no == "no" && rest.iter().any(|word| is(word, &YOU_DO_IT)) => rest,
            _ => &words,
        };
        self.person.trim_end().ends_with('?')
            || rest.iter().any(|word| is(word, &NOT) || is(word, &NOT_YET) || LEAVE_IT.iter().any(|stem| word.starts_with(stem)))
    }

    /// Whether their answer to being told that something needs their yes lets
    /// it be done. What a yes sounds like is the model's to hear: it asks for
    /// the same thing again. Here it is only made sure that they were told of
    /// this, by the beginnings of its words, and did not object. Not to object
    /// is enough only for the call of a tour: for all else they are for it.
    pub fn lets(&self, stems: &[&str]) -> bool {
        let a_call = self.part.is_some() && stems.contains(&"send");
        let for_it = words(&self.person).iter().any(|word| {
            YES.contains(&word.as_str()) || YOU_DO_IT.contains(&word.as_str()) || FOR_IT.iter().chain(&CONSENT).any(|stem| word.starts_with(stem))
        });
        let told = words(&self.before).iter().any(|word| stems.iter().chain(&CONSENT).any(|stem| word.starts_with(stem)));
        told && (for_it || a_call) && !self.person.trim().is_empty() && !self.objects()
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

    /// A yes to a question. A short one may be any of these words; a longer one
    /// has to begin with it or to speak of consent, and take nothing back.
    fn agrees(&self) -> bool {
        let words = words(&self.person);
        let yes = |word: &String| YES.contains(&word.as_str());
        let consents = words.iter().any(|word| CONSENT.iter().any(|stem| word.starts_with(stem)));
        let short = words.len() <= 5 && (words.iter().any(yes) || consents);
        let long = words.len() <= LONGEST_YES && (consents || words.first().is_some_and(yes));
        let but = words.iter().any(|word| NOT.contains(&word.as_str()) || NOT_YET.contains(&word.as_str()));
        (short || long) && !but && self.before.contains('?')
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

    // Told "Sì, ti do il consenso, procedi", it was refused twice: six words.
    #[test]
    fn a_yes_may_be_a_whole_sentence_but_takes_nothing_back() {
        let sends = |question: &str, answer: &str| {
            let mut spoken = Spoken::default();
            spoken.heard("Spiegami Thunder Client");
            spoken.said(question);
            spoken.heard(answer);
            spoken.wants(&["send", "invia"])
        };
        let asked = "Provo a inviare la richiesta al server, ma ho bisogno del tuo consenso per procedere: mi dai l'autorizzazione?";
        for yes in ["Sì, ti do il consenso, procedi.", "Sì", "Procedi pure", "Hai il mio permesso", "Certo, vai avanti e fai pure la prova", "Yes, you have my permission"] {
            assert!(sends(asked, yes), "{yes}");
        }
        for no in [
            "No, non ti do il consenso",
            "Non procedere",
            "Sì, ma prima spiegami il metodo",
            "Aspetta, non ho ancora deciso",
            "Dimmi prima che cosa fa",
            "Sì adesso però voglio vedere le raccolte e poi anche gli ambienti e tutto il resto",
        ] {
            assert!(!sends(asked, no), "{no}");
        }
        assert!(!sends("Vuoi che apra le raccolte?", "Sì, ti do il consenso, procedi."), "to something else");
        assert!(!sends("Il pulsante serve a inviare la richiesta.", "Sì, procedi."), "it was not asked");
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
