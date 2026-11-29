//! Password rules (NIST SP 800-63B style) and temporary passwords.
//!
//! Hashing is left to `password-auth` (Argon2id, RustCrypto). The database refuses anything in
//! `users.password_hash` that isn't a salted Argon2id hash at the OWASP minimum cost or above.

use rand::Rng;
use zxcvbn::{zxcvbn, Score};

pub const MIN_CHARS: usize = 12;
pub const MAX_CHARS: usize = 128;

/// Why a new password was refused, worded for the form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    TooShort,
    TooLong,
    ContainsName,
    TooEasyToGuess,
    SameAsCurrent,
}

impl Problem {
    pub fn message(&self) -> &'static str {
        match self {
            Problem::TooShort => "Use at least 12 characters. A few unrelated words work well.",
            Problem::TooLong => "Use at most 128 characters.",
            Problem::ContainsName => "Don't use your login name or display name in your password.",
            Problem::TooEasyToGuess => {
                "That password is too easy to guess. Try a longer phrase of unrelated words."
            }
            Problem::SameAsCurrent => "Choose a password different from your current one.",
        }
    }
}

/// Checks a new password. Any characters are allowed, spaces included; there is no forced mix
/// of symbols and digits and no expiry. `names` are the login and display names.
pub fn check(new: &str, current: &str, names: &[&str]) -> Result<(), Problem> {
    let chars = new.chars().count();
    if chars < MIN_CHARS {
        return Err(Problem::TooShort);
    }
    if chars > MAX_CHARS {
        return Err(Problem::TooLong);
    }
    if new == current {
        return Err(Problem::SameAsCurrent);
    }
    let lower = new.to_lowercase();
    if names
        .iter()
        .map(|name| name.trim().to_lowercase())
        .any(|name| name.chars().count() >= 3 && lower.contains(&name))
    {
        return Err(Problem::ContainsName);
    }
    if zxcvbn(new, names).score() < Score::Three {
        return Err(Problem::TooEasyToGuess);
    }
    Ok(())
}

/// A random one-time password: 20 characters from 32 easy-to-read ones (100 bits).
pub fn temporary() -> String {
    const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789-";
    let mut rng = rand::rng();
    (0..20)
        .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [&str; 2] = ["sam", "Sam Rivera"];

    #[test]
    fn a_long_unusual_phrase_is_accepted() {
        assert_eq!(check("violet tractor sings at noon", "old", &NAMES), Ok(()));
    }

    #[test]
    fn short_passwords_are_refused() {
        assert_eq!(check("Xq9!mz2#Lp4", "old", &NAMES), Err(Problem::TooShort));
    }

    #[test]
    fn length_counts_characters_not_bytes() {
        // 12 characters, more bytes than that.
        assert_ne!(check("ééééééééééé1", "old", &NAMES), Err(Problem::TooShort));
    }

    #[test]
    fn very_long_passwords_are_refused() {
        assert_eq!(
            check(&"a".repeat(129), "old", &NAMES),
            Err(Problem::TooLong)
        );
    }

    #[test]
    fn common_passwords_are_refused() {
        assert_eq!(
            check("password1234", "old", &NAMES),
            Err(Problem::TooEasyToGuess)
        );
        assert_eq!(
            check("aaaaaaaaaaaa", "old", &NAMES),
            Err(Problem::TooEasyToGuess)
        );
    }

    #[test]
    fn passwords_with_the_users_names_are_refused() {
        assert_eq!(
            check("violet SAM tractor noon", "old", &NAMES),
            Err(Problem::ContainsName)
        );
        assert_eq!(
            check("xx sam rivera tractor xx", "old", &NAMES),
            Err(Problem::ContainsName)
        );
    }

    #[test]
    fn the_current_password_cannot_be_reused() {
        let p = "violet tractor sings at noon";
        assert_eq!(check(p, p, &NAMES), Err(Problem::SameAsCurrent));
    }

    #[test]
    fn temporary_passwords_are_random_and_twenty_characters() {
        let a = temporary();
        let b = temporary();
        assert_eq!(a.chars().count(), 20);
        assert_ne!(a, b);
    }
}
