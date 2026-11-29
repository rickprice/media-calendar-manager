//! CSRF tokens: one random token per session, put in every form and checked on every POST.

use rand::Rng;
use tower_sessions::Session;

use crate::error::AppError;

const KEY: &str = "csrf_token";

/// The session's token, made on first use.
pub async fn token(session: &Session) -> Result<String, AppError> {
    if let Some(token) = session.get::<String>(KEY).await? {
        return Ok(token);
    }
    let bytes: [u8; 32] = rand::rng().random();
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    session.insert(KEY, &token).await?;
    Ok(token)
}

/// Refuses with 403 unless `submitted` matches the session's token.
pub async fn verify(session: &Session, submitted: &str) -> Result<(), AppError> {
    match session.get::<String>(KEY).await? {
        Some(expected) if same(expected.as_bytes(), submitted.as_bytes()) => Ok(()),
        _ => Err(AppError::Forbidden),
    }
}

/// Drops the token, so a new one is made after sign-in (the old one was seen signed out).
pub async fn rotate(session: &Session) -> Result<(), AppError> {
    session.remove::<String>(KEY).await?;
    Ok(())
}

/// Compares in time that doesn't depend on where the first difference is.
fn same(a: &[u8], b: &[u8]) -> bool {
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
    async fn token_is_stable_within_a_session_and_verifies() {
        let s = session();
        let first = token(&s).await.unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(token(&s).await.unwrap(), first);
        assert!(verify(&s, &first).await.is_ok());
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
