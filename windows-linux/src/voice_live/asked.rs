//! Whether a press was asked for. Told to click on an extension, the assistant
//! clicked on it, saw the page that opened, and pressed Uninstall there; the
//! next time it went on to the maker's website. The model's word is not enough
//! for that, so a press is held against what the person said.

use std::collections::HashSet;
use std::time::Duration;

use super::spoken::{Spoken, words};

/// Things that are lost, seen by others or paid for when a button does them:
/// beginnings of the words for each, on buttons and in what people say.
const RISKS: [&[&str]; 4] = [
    &[
        "uninstall", "disinstall", "delete", "deleting", "elimin", "cancella", "remov", "rimuov", "rimoz", "discard", "scart", "erase", "svuot",
        "wipe", "formatta", "reset", "desinstal", "désinstall", "borra", "supprim", "deinstall", "lösch", "exclui", "togli", "butta",
    ],
    &["send", "invia", "invio", "inoltr", "manda", "spedi", "submit", "publish", "pubblica", "envia", "envio", "envío", "envoy", "publier", "publicar"],
    &["buy", "acquist", "compra", "pay", "paga", "purchase", "checkout", "subscribe", "abbona", "ordina", "achet", "kauf", "bezahl"],
    &["logout", "signout", "disconnet", "scolleg", "deactivat", "disattiva"],
];
/// Kinds that do something themselves. A message called "Delete the old
/// files" in a list is only opened by a click.
const DOES: [&str; 9] = ["button", "splitbutton", "menuitem", "hyperlink", "a", "input", "summary", "div", "span"];
/// Words in most sentences, which say nothing about which control is meant.
const COMMON: [&str; 30] = [
    "che", "con", "per", "del", "della", "dei", "delle", "sul", "sulla", "nel", "nella", "una", "uno", "the", "and", "for", "with", "this", "that",
    "questo", "questa", "ora", "poi", "clicca", "click", "premi", "apri", "open", "press", "pulsante",
];

/// `Button "Uninstall" (disabled)`: its kind and its name.
fn parts(control: &str) -> (String, &str) {
    let kind = control.split([' ', '"']).next().unwrap_or_default().to_lowercase();
    let name = control.split_once('"').map_or("", |(_, rest)| rest.rsplit_once('"').map_or(rest, |(name, _)| name));
    (kind, name)
}

/// What is at stake when this control is pressed, if anything.
fn risk(control: &str) -> Option<&'static [&'static str]> {
    let (kind, name) = parts(control);
    let named = words(name);
    if !DOES.contains(&kind.as_str()) || named.len() > 5 {
        return None;
    }
    let joined = named.concat();
    RISKS.into_iter().find(|stems| {
        stems.iter().any(|stem| named.iter().any(|word| word.starts_with(stem)) || stem.len() > 5 && joined.starts_with(stem))
    })
}

/// How many letters have to be changed to make one word of the other.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (at, letter) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = at + 1;
        for (index, other) in b.iter().enumerate() {
            let changed = corner + usize::from(letter != *other);
            corner = row[index + 1];
            row[index + 1] = changed.min(corner + 1).min(row[index] + 1);
        }
    }
    row[b.len()]
}

/// The same word, as far as names that reach us by ear go: "Capuccin" is
/// Catppuccin, and "estensioni" Extensions.
fn alike(heard: &str, written: &str) -> bool {
    let short = heard.chars().count().min(written.chars().count());
    heard == written || short >= 5 && distance(heard, written) <= if short >= 8 { 2 } else { 1 }
}

/// The words of what they said that name this control.
fn naming(said: &str, control: &str) -> HashSet<String> {
    let said = words(said);
    let written = words(parts(control).1);
    let telling = |word: &str| word.chars().count() >= 3 && !COMMON.contains(&word);
    let mut found: HashSet<String> =
        said.iter().filter(|word| telling(word) && written.iter().any(|name| alike(word, name))).cloned().collect();
    // "VS Code" is written VSCode.
    for pair in said.windows(2) {
        if telling(&pair.concat()) && written.contains(&pair.concat()) {
            found.extend(pair.iter().cloned());
        }
    }
    found
}

/// What the person's last request has led to so far.
#[derive(Default)]
pub struct Asked {
    request: u64,
    /// The words that named a control which was pressed.
    used: HashSet<String>,
    refused: Option<String>,
}

/// Why a press is not made, and how long what they said may take to arrive:
/// it is written down a moment after the model has heard it.
pub struct Refusal {
    pub why: String,
    pub wait: Duration,
}

impl Asked {
    fn follow(&mut self, spoken: &Spoken) {
        if self.request != spoken.request {
            *self = Self { request: spoken.request, ..Self::default() };
        }
    }

    /// None when the press may be made. One that something is lost by is made
    /// only when they said so. Any other is questioned once, when the control
    /// they named was pressed already and this one they did not name: on the
    /// way to a thing there may be others, but not behind it. Shown around a
    /// program, they want to see what is behind each of its parts.
    pub fn refuses(&mut self, spoken: &Spoken, control: &str) -> Option<Refusal> {
        self.follow(spoken);
        let name = parts(control).1;
        if let Some(stems) = risk(control) {
            // "Fai una chiamata di test" is made with a button called Send.
            let trial = stems.contains(&"send") && spoken.wants_a_call();
            return (!trial && !spoken.wants(stems)).then(|| Refusal {
                why: format!(
                    "not done: they did not ask for \"{name}\", and it may not be possible to undo. Do not look for another way to do \
it. If what they asked for is done already, stop here and tell them; if it does need this, ask them and wait for their yes"
                ),
                wait: Duration::from_millis(800),
            });
        }
        if spoken.part.is_some() || self.used.is_empty() || self.refused.as_deref() == Some(control) || !naming(&spoken.person, control).is_subset(&self.used) {
            return None;
        }
        Some(Refusal {
            why: format!(
                "not done: what they named was pressed already, and they did not ask for \"{name}\". Stop here and tell them that it is \
done. Only if what they asked for is not reached without this, call again"
            ),
            wait: Duration::from_millis(300),
        })
    }

    pub fn refused(&mut self, control: &str) {
        self.refused = Some(control.to_string());
    }

    pub fn pressed(&mut self, spoken: &Spoken, control: &str) {
        self.follow(spoken);
        self.used.extend(naming(&spoken.person, control));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str) -> Spoken {
        let mut spoken = Spoken::default();
        spoken.heard(text);
        spoken
    }

    const AYU: &str = "ListItem \"Ayu, 1.6.0, Verified Publisher Ayu Theme, A simple";
    const CATPPUCCIN: &str = "ListItem \"Catppuccin for VSCode, 3.19.0, Verified Publisher ";

    // As it happened on 23 December 2026.
    #[test]
    fn what_opens_when_they_click_on_a_thing_is_not_pressed_too() {
        let (mut asked, spoken) = (Asked::default(), said("clicca su Ayu"));
        assert!(asked.refuses(&spoken, AYU).is_none());
        asked.pressed(&spoken, AYU);
        for button in ["Button \"Uninstall\"", "Button \"Uninstall\""] {
            assert!(asked.refuses(&spoken, button).unwrap().why.contains("did not ask for \"Uninstall\""));
            asked.refused(button);
        }
        let spoken = said("Ora apri Capuccin for VS Code.");
        let mut asked = Asked::default();
        assert!(asked.refuses(&spoken, CATPPUCCIN).is_none());
        asked.pressed(&spoken, CATPPUCCIN);
        let site = "Button \"Catppuccin ¥ catppuccin.com\"";
        assert!(asked.refuses(&spoken, site).is_some(), "the same words name it, and are spent");
        asked.refused(site);
        assert!(asked.refuses(&spoken, site).is_none(), "insisted on, with nothing to lose");
    }

    #[test]
    fn steps_on_the_way_and_the_next_thing_they_named_are_pressed() {
        // "Apri le impostazioni di Claude", behind the button with their name.
        let (mut asked, spoken) = (Asked::default(), said("Apri le impostazioni di Claude."));
        for control in ["button \"L Luca Max\"", "div \"Impostazioni Ctrl + Maiusc + ,\""] {
            assert!(asked.refuses(&spoken, control).is_none(), "{control}");
            asked.pressed(&spoken, control);
        }
        let (mut asked, mut spoken) = (Asked::default(), said("Clicca su File e poi su Salva"));
        for control in ["MenuItem \"File\"", "MenuItem \"Salva\""] {
            assert!(asked.refuses(&spoken, control).is_none(), "{control}");
            asked.pressed(&spoken, control);
        }
        // A new request starts over.
        spoken.said("Fatto.");
        spoken.heard("Attiva l'altro");
        assert!(asked.refuses(&spoken, "Button \"Enable\"").is_none());
    }

    // "Spiegami Thunder Client": only the first press was named.
    #[test]
    fn on_a_tour_the_parts_of_a_program_are_opened_but_nothing_is_lost() {
        let (mut asked, mut spoken) = (Asked::default(), said("Spiegami tutto Thunder Client"));
        asked.pressed(&spoken, "TabItem \"Thunder Client\"");
        assert!(asked.refuses(&spoken, "TabItem \"Collections\"").is_some());
        spoken.part = Some(1);
        assert!(asked.refuses(&spoken, "TabItem \"Collections\"").is_none());
        assert!(asked.refuses(&spoken, "Button \"Delete collection\"").is_some());
    }

    #[test]
    fn what_cannot_be_undone_is_pressed_only_when_they_said_so() {
        let refused = |text: &str, control: &str| Asked::default().refuses(&said(text), control).is_some();
        assert!(!refused("Disinstalla Ayu", "Button \"Uninstall\""));
        assert!(!refused("cancella questo file", "MenuItem \"Elimina\""));
        assert!(!refused("Invia il messaggio", "button \"Send now\" (focused)"));
        assert!(!refused("Esci dal mio account, scollegami", "a \"Sign out\""));
        assert!(refused("No, non ho detto di disinstallarla, ti ho chiesto di aprirla.", "Button \"Uninstall\""));
        assert!(!refused("Fammi una chiamata di test e spiegami tutto", "Button \"Send\""));
        assert!(refused("Fammi una chiamata di test", "Button \"Delete\""));
        assert!(refused("Apri il carrello", "button \"Buy now\""));
        assert!(refused("Scrivi ciao a Marco", "Button \"Invia\""));
        assert!(refused("Disinstalla Ayu", "Button \"Buy now\""), "another matter");
        // Nothing is lost by these.
        for control in ["Button \"Cancel\"", "ListItem \"Delete the old files\"", "Edit \"Send to\"", "Button \"Install\"", "Button \"Information\"", "MenuItem \"Formato\"", "Button \"Public\""] {
            assert!(!refused("apri la pagina", control), "{control}");
        }
        let mut spoken = said("Togli Ayu");
        spoken.said("Vuoi che la disinstalli?");
        spoken.heard("Sì");
        assert!(Asked::default().refuses(&spoken, "Button \"Uninstall\"").is_none(), "they were asked, and said yes");
        // Asked with a noun, their yes did not count, four times.
        let mut spoken = said("Fai una prova con una richiesta di esempio");
        spoken.said("Per procedere con l'invio della richiesta di prova, devo premere Invio. Sei d'accordo?");
        spoken.heard("Sì, procedi.");
        assert!(Asked::default().refuses(&spoken, "Button \"Send\"").is_none());
    }

    #[test]
    fn names_are_known_by_ear() {
        assert!(alike("capuccin", "catppuccin") && alike("request", "requests") && alike("estensioni", "extensions"));
        assert!(!alike("ayu", "any") && !alike("salva", "scala"));
        assert_eq!((distance("", "abc"), distance("abc", "abc"), distance("casa", "cosa")), (3, 0, 1));
    }
}
