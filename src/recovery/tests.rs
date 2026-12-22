use super::*;
use argon2::password_hash::phc::PasswordHash;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeSet;

#[test]
fn word_list_is_the_published_list_and_gives_132_bits() {
    // Line endings depend on the checkout, so hash the canonical form.
    let canonical = WORD_LIST.iter().fold(String::new(), |mut text, word| {
        text.push_str(word);
        text.push('\n');
        text
    });
    let digest = Sha256::digest(canonical.as_bytes());
    assert_eq!(
        digest[..8],
        [0x2f, 0x5e, 0xed, 0x53, 0xa4, 0x72, 0x7b, 0x4b],
        "the word list changed"
    );
    assert_eq!(WORD_LIST.len(), 2048);
    assert_eq!(PHRASE_WORDS * 11, 132);
    // Lookup is a binary search, and a duplicate would lower the entropy.
    assert!(WORD_LIST.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn issued_phrases_are_distinct_and_draw_from_the_whole_list() -> anyhow::Result<()> {
    let mut phrases = BTreeSet::new();
    let mut words = BTreeSet::new();
    for _ in 0..2_000 {
        let phrase = Phrase::generate()?;
        assert!(phrase.as_str().len() <= 107);
        assert_eq!(phrase.as_str().split(' ').count(), PHRASE_WORDS);
        let parsed = Phrase::parse(phrase.as_str()).context("issued phrase did not parse")?;
        assert_eq!(parsed.as_str(), phrase.as_str());
        words.extend(phrase.as_str().split(' ').map(str::to_owned));
        phrases.insert(phrase.0);
    }
    assert_eq!(phrases.len(), 2_000);
    // 24,000 draws miss a given word with probability e^-11.7.
    assert!(words.len() > 2_030, "{} words seen", words.len());
    Ok(())
}

/// The browser applies these same rules to a chosen file. Keep `readRecoveryPhrase`
/// in `assets/client.js` in step with any change here.
#[test]
fn input_tolerates_whitespace_and_rejects_everything_else() {
    let phrase = "abandon ability able about above absent absorb abstract absurd abuse access zoo";
    for accepted in [
        phrase.to_owned(),
        format!("{phrase}\n"),
        format!("\u{feff}{phrase}\r\n\r\n"),
        format!("  \t{}  ", phrase.replace(' ', "\r\n")),
        phrase.replace(' ', "   "),
        phrase.to_uppercase(),
        phrase.replace(' ', "\r"),
        // Unicode white space, which JavaScript's \s defines differently.
        phrase.replace(' ', "\u{85}"),
        phrase.replace(' ', "\u{a0}\u{2003}"),
        format!(
            "\u{feff}{phrase}{}",
            " ".repeat(MAX_INPUT_BYTES - phrase.len())
        ),
    ] {
        assert_eq!(
            Phrase::parse(&accepted).map(|phrase| phrase.0).as_deref(),
            Some(phrase),
            "{accepted:?}"
        );
    }
    for rejected in [
        String::new(),
        " \n".to_owned(),
        phrase.replace(" zoo", ""),
        format!("{phrase} zoo"),
        phrase.replace("zoo", "zzz"),
        phrase.replace(' ', ","),
        phrase.replace("zoo", "zoo\0"),
        // Only one leading byte order mark is ignored.
        format!("\u{feff}\u{feff}{phrase}"),
        phrase.replace(' ', "\u{feff}"),
        // The Kelvin sign is a capital k in Unicode, but not in ASCII.
        phrase.replace("zoo", "\u{212a}ey"),
        format!("{phrase}{}", " ".repeat(MAX_INPUT_BYTES + 1 - phrase.len())),
        format!("{phrase}{}", " ".repeat(MAX_INPUT_BYTES)),
    ] {
        assert!(Phrase::parse(&rejected).is_none(), "{rejected:?}");
    }
}

#[test]
fn absent_accounts_cost_the_same_argon2_work() -> anyhow::Result<()> {
    let real = auth::hash_password("synthetic phrase")?;
    let real = PasswordHash::new(&real).map_err(|error| anyhow::anyhow!("{error}"))?;
    let absent = PasswordHash::new(ABSENT_VERIFIER).map_err(|error| anyhow::anyhow!("{error}"))?;
    assert_eq!(absent.algorithm, real.algorithm);
    assert_eq!(absent.version, real.version);
    assert_eq!(absent.params.to_string(), real.params.to_string());
    let sizes = |hash: &PasswordHash| {
        (
            hash.salt.as_ref().map(|salt| salt.as_ref().len()),
            hash.hash.as_ref().map(|output| output.as_ref().len()),
        )
    };
    assert_eq!(sizes(&absent), sizes(&real));
    assert!(!auth::verify_password("synthetic phrase", ABSENT_VERIFIER)?);
    Ok(())
}
