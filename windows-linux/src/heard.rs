//! App names as they are heard: a speech recogniser writes "Zerón" or "Disc
//! ord" for apps called Zeron and Discord. A name that differs only in
//! accents, spaces and punctuation is that app; one that merely comes close is
//! suggested, never opened on a guess.

/// `name` in lower case, without accents, spaces or punctuation.
pub fn fold(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ą' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ę' | 'ě' => 'e',
            'ì' | 'í' | 'î' | 'ï' | 'ī' => 'i',
            'ñ' | 'ń' | 'ň' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' => 'o',
            'š' | 'ś' => 's',
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' => 'u',
            'ý' | 'ÿ' => 'y',
            'ž' | 'ź' | 'ż' => 'z',
            other => other,
        })
        .collect()
}

/// Whether two names are the same but for accents, spaces and punctuation.
pub fn same(one: &str, other: &str) -> bool {
    let one = fold(one);
    !one.is_empty() && one == fold(other)
}

/// How many letters have to be added, dropped or changed between two words.
fn distance(one: &str, other: &str) -> usize {
    let other: Vec<char> = other.chars().collect();
    let mut row: Vec<usize> = (0..=other.len()).collect();
    for (index, a) in one.chars().enumerate() {
        let mut diagonal = std::mem::replace(&mut row[0], index + 1);
        for (at, b) in other.iter().enumerate() {
            let changed = diagonal + usize::from(a != *b);
            diagonal = row[at + 1];
            row[at + 1] = changed.min(diagonal + 1).min(row[at] + 1);
        }
    }
    row[other.len()]
}

/// The up to three names closest to `query`, nearest first; empty when none
/// is close enough to have been meant.
pub fn closest<'a>(query: &str, names: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let wanted = fold(query);
    let most = wanted.chars().count().div_ceil(3).min(3);
    let mut near: Vec<(usize, &str)> =
        names.map(|name| (distance(&wanted, &fold(name)), name)).filter(|(far, _)| *far <= most).collect();
    near.sort_unstable();
    near.dedup();
    near.into_iter().take(3).map(|(_, name)| name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accents_spaces_and_punctuation_do_not_make_another_name() {
        assert!(same("Zerón", "Zeron") && same("Disc ord", "Discord") && same("Bloc-notes", "bloc notes"));
        assert!(!same("Zeron", "Zero") && !same("--", "++"));
    }

    #[test]
    fn close_names_are_suggested_nearest_first() {
        let names = ["Discord", "Zeron", "Zoom", "Notepad"];
        assert_eq!(closest("Xerón", names.into_iter()), ["Zeron"]);
        assert_eq!(closest("diskord", names.into_iter()), ["Discord"]);
        assert!(closest("photoshop", names.into_iter()).is_empty());
        assert!(closest("", names.into_iter()).is_empty());
        assert_eq!((distance("abc", "abc"), distance("", "ab"), distance("kitten", "sitting")), (0, 2, 3));
    }
}
