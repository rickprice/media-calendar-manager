//! CSRF tokens: one random token per session, put in every form and checked on every POST.
//!
//! Pages are sent compressed, so the token never appears the same way twice: each page gets
//! the token masked with a fresh random pad (`pad || pad XOR token`, in hex). An attacker who
//! can put text on a page and watch the compressed size (BREACH) learns nothing from it.

use rand::Rng;
use tower_sessions::Session;

use crate::error::AppError;

const KEY: &str = "csrf_token";

/// The session's token, made on first use, masked afresh for this page.
pub async fn token(session: &Session) -> Result<String, AppError> {
    let secret = match session.get::<String>(KEY).await? {
        Some(secret) => secret,
        None => {
            let bytes: [u8; 32] = rand::rng().random();
            let secret = hex(&bytes);
            session.insert(KEY, &secret).await?;
            secret
        }
    };
    Ok(mask(&secret))
}

/// Refuses with 403 unless `submitted` is the session's token, masked (as pages send it) or
/// plain (as pages drawn before masking did).
pub async fn verify(session: &Session, submitted: &str) -> Result<(), AppError> {
    match session.get::<String>(KEY).await? {
        Some(expected) if same(expected.as_bytes(), unmask(submitted).as_bytes()) => Ok(()),
        _ => Err(AppError::Forbidden),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// `pad || pad XOR secret`, in hex, with a fresh random pad.
fn mask(secret: &str) -> String {
    let secret = secret.as_bytes();
    let pad: Vec<u8> = (0..secret.len()).map(|_| rand::rng().random()).collect();
    let masked: Vec<u8> = pad.iter().zip(secret).map(|(p, s)| p ^ s).collect();
    format!("{}{}", hex(&pad), hex(&masked))
}

/// The secret inside a masked token; anything else comes back as it was.
fn unmask(submitted: &str) -> String {
    let Some(bytes) = unhex(submitted).filter(|b| b.len() == 128) else {
        return submitted.to_string();
    };
    let (pad, masked) = bytes.split_at(64);
    pad.iter()
        .zip(masked)
        .map(|(p, m)| char::from(p ^ m))
        .collect()
}

/// Drops the token, so a new one is made after sign-in (the old one was seen signed out).
pub async fn rotate(session: &Session) -> Result<(), AppError> {
    session.remove::<String>(KEY).await?;
    Ok(())
}

/// Compares in time that doesn't depend on where the first difference is.
pub(crate) fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tower_sessions::MemoryStore;

    use super::*;

    fn session() -> Session {
        Session::new(None, Arc::new(MemoryStore::default()), None)
    }

    #[test]
    fn same_compares_whole_strings() {
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd"));
        assert!(!same(b"abc", b"ab"));
        assert!(!same(b"", b"a"));
    }

    #[tokio::test]
    async fn token_is_masked_afresh_and_verifies() {
        let s = session();
        let first = token(&s).await.unwrap();
        let second = token(&s).await.unwrap();
        assert_eq!(first.len(), 256);
        assert_ne!(first, second, "a fresh mask on every page");
        assert!(verify(&s, &first).await.is_ok());
        assert!(verify(&s, &second).await.is_ok());
        // The plain secret, as pages drawn before masking carry it, still verifies.
        let secret: String = s.get(KEY).await.unwrap().unwrap();
        assert_eq!(unmask(&first), secret);
        assert!(verify(&s, &secret).await.is_ok());
    }

    #[tokio::test]
    async fn a_token_masked_from_another_secret_is_refused() {
        let s = session();
        token(&s).await.unwrap();
        let other = mask(&"0".repeat(64));
        assert!(matches!(verify(&s, &other).await, Err(AppError::Forbidden)));
        assert!(matches!(
            verify(&s, &"z".repeat(256)).await,
            Err(AppError::Forbidden)
        ));
    }

    #[tokio::test]
    async fn a_wrong_or_missing_token_is_refused() {
        let s = session();
        assert!(matches!(
            verify(&s, "anything").await,
            Err(AppError::Forbidden)
        ));
        let real = token(&s).await.unwrap();
        assert!(matches!(verify(&s, "").await, Err(AppError::Forbidden)));
        assert!(matches!(
            verify(&s, &real[1..]).await,
            Err(AppError::Forbidden)
        ));
    }

    #[tokio::test]
    async fn rotate_makes_a_new_token() {
        let s = session();
        let old = token(&s).await.unwrap();
        rotate(&s).await.unwrap();
        assert!(verify(&s, &old).await.is_err());
        assert_ne!(token(&s).await.unwrap(), old);
    }
}
