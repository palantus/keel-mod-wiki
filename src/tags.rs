use unicode_normalization::UnicodeNormalization;

/// Canonical Wiki user-tag spelling: lowercase NFC ASCII letters/numbers,
/// Danish å/æ/ø, and the existing ASCII hyphen and underscore separators.
pub(crate) fn canonicalize_user_tag(value: &str) -> Option<String> {
    let normalized = value.nfc().collect::<String>().to_lowercase();
    let normalized = normalized.nfc().collect::<String>();
    if normalized.is_empty()
        || normalized.len() > 100
        || !normalized.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, 'å' | 'æ' | 'ø' | '-' | '_')
        })
    {
        return None;
    }
    Some(normalized)
}

pub(crate) fn normalize_search_text(value: &str) -> String {
    value.to_lowercase().nfc().collect()
}

#[cfg(test)]
mod tests {
    use super::{canonicalize_user_tag, normalize_search_text};

    #[test]
    fn canonicalizes_unicode_case_and_composition() {
        assert_eq!(canonicalize_user_tag("Æble"), Some("æble".to_owned()));
        assert_eq!(canonicalize_user_tag("År"), Some("år".to_owned()));
        assert_eq!(canonicalize_user_tag("ØL"), Some("øl".to_owned()));
        assert_eq!(canonicalize_user_tag("gra\u{30a}"), Some("grå".to_owned()));
        assert_eq!(normalize_search_text("GRA\u{30a}"), "grå");
    }

    #[test]
    fn rejects_non_alphanumeric_punctuation_and_whitespace() {
        assert_eq!(canonicalize_user_tag("fødsels-dag!"), None);
        assert_eq!(canonicalize_user_tag("two words"), None);
        assert_eq!(canonicalize_user_tag("café"), None);
    }
}
