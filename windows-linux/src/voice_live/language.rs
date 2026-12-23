//! The language of the person's Windows: the one the assistant starts in.

use windows::Win32::Globalization::{GetLocaleInfoEx, GetUserDefaultUILanguage, LCIDToLocaleName, LOCALE_SENGLISHLANGUAGENAME};
use windows::core::PCWSTR;

#[derive(Debug, Clone, PartialEq)]
pub struct Language {
    /// As BCP-47 has it: it-IT.
    pub tag: String,
    /// Its name in English, the language the model is instructed in.
    pub name: String,
}

pub fn of_windows() -> Language {
    named(unsafe { GetUserDefaultUILanguage() }).unwrap_or(Language { tag: "en-US".into(), name: "English".into() })
}

fn named(language: u16) -> Option<Language> {
    let text = |units: &[u16], length: i32| {
        // The length counts the closing zero.
        let end = usize::try_from(length).ok()?.checked_sub(1)?;
        Some(String::from_utf16_lossy(units.get(..end)?)).filter(|text| !text.is_empty())
    };
    let mut tag = [0u16; 85];
    let length = unsafe { LCIDToLocaleName(u32::from(language), Some(&mut tag), 0) };
    let mut name = [0u16; 128];
    let named = unsafe { GetLocaleInfoEx(PCWSTR(tag.as_ptr()), LOCALE_SENGLISHLANGUAGENAME, Some(&mut name)) };
    Some(Language { tag: text(&tag, length)?, name: text(&name, named)? })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_of_windows_has_its_tag_and_its_name() {
        let language = |tag: &str, name: &str| Some(Language { tag: tag.into(), name: name.into() });
        assert_eq!(named(0x0410), language("it-IT", "Italian"));
        assert_eq!(named(0x0409), language("en-US", "English"));
        assert_eq!(named(0x0412), language("ko-KR", "Korean"));
        assert!(!of_windows().tag.is_empty());
    }
}
