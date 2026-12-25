use axum_login::AuthUser;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid;

use crate::audit::RequestMeta;

/// A signed-in user: one person's current period with the company.
#[derive(Debug, Clone)]
pub struct User {
    pub pkid: Uuid,
    pub login_name: String,
    pub display_name: String,
    pub password_hash: Option<String>,
    pub must_change_password: bool,
    /// The IANA zone the user sees times in, such as 'America/Toronto'.
    pub time_zone: String,
    /// When codes were turned on; None while they are off.
    pub codes_since: Option<DateTime<Utc>>,
    /// The ids of the user's passkeys, in order; None without any.
    pub passkeys: Option<String>,
    /// What this user's sessions are tied to: see [`User::keyed`].
    pub session_key: String,
}

impl User {
    /// Ties the user's sessions to their password hash, codes and passkeys as they are now, so
    /// changing or resetting any of them ends every other session.
    pub fn keyed(mut self) -> Self {
        self.session_key = self.password_hash.clone().unwrap_or_default();
        if let Some(since) = self.codes_since {
            self.session_key
                .push_str(&format!("|{}", since.timestamp_micros()));
        }
        if let Some(passkeys) = &self.passkeys {
            self.session_key.push_str(&format!("|{passkeys}"));
        }
        self
    }

    /// Whether a password alone is not enough to sign in.
    pub fn two_factor(&self) -> bool {
        self.codes_since.is_some() || self.passkeys.is_some()
    }
}

impl AuthUser for User {
    type Id = Uuid;

    fn id(&self) -> Self::Id {
        self.pkid
    }

    fn session_auth_hash(&self) -> &[u8] {
        self.session_key.as_bytes()
    }
}

/// The sign-in form as posted.
#[derive(Debug, Clone, Deserialize)]
pub struct LoginForm {
    pub login_name: String,
    pub password: String,
    pub csrf_token: String,
}

/// The code form after the password, as posted.
#[derive(Debug, Deserialize)]
pub struct CodeForm {
    pub code: String,
    pub csrf_token: String,
}

/// The answer a passkey gave the browser, as posted.
#[derive(Debug, Deserialize)]
pub struct PasskeyForm {
    pub credential: String,
    pub csrf_token: String,
}

/// What sign-in checks, plus who is asking, for the audit log.
#[derive(Debug, Clone)]
pub struct Credentials {
    pub login_name: String,
    pub password: String,
    pub meta: RequestMeta,
}

#[derive(Debug, Deserialize)]
pub struct PasswordForm {
    pub current_password: String,
    pub new_password: String,
    pub confirm_password: String,
    pub csrf_token: String,
}

#[derive(Debug, Deserialize)]
pub struct CsrfForm {
    pub csrf_token: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_user() -> User {
        User {
            pkid: Uuid::nil(),
            login_name: "sam".to_string(),
            display_name: "Sam".to_string(),
            password_hash: Some("$argon2id$v=19$dummy-hash".to_string()),
            must_change_password: false,
            time_zone: "UTC".to_string(),
            codes_since: None,
            passkeys: None,
            session_key: String::new(),
        }
        .keyed()
    }

    #[test]
    fn id_returns_the_users_pkid() {
        let user = test_user();
        assert_eq!(user.id(), user.pkid);
    }

    #[test]
    fn session_auth_hash_is_the_password_hash_bytes() {
        let user = test_user();
        assert_eq!(user.session_auth_hash(), b"$argon2id$v=19$dummy-hash");
    }

    #[test]
    fn session_auth_hash_changes_with_the_password_codes_and_passkeys() {
        let original = test_user().session_auth_hash().to_vec();
        let password_hash = Some("$argon2id$v=19$other".to_string());
        let codes_since = DateTime::from_timestamp(1_800_000_000, 0);
        let passkeys = Some("a-passkey".to_string());
        for changed in [
            User {
                password_hash,
                ..test_user()
            },
            User {
                codes_since,
                ..test_user()
            },
            User {
                passkeys,
                ..test_user()
            },
        ] {
            assert_ne!(changed.keyed().session_auth_hash(), original);
        }
    }

    #[test]
    fn session_auth_hash_is_empty_without_a_password() {
        let mut user = test_user();
        user.password_hash = None;
        assert!(user.keyed().session_auth_hash().is_empty());
    }

    #[test]
    fn login_form_deserializes_from_form_encoded_pairs() {
        let form: LoginForm =
            serde_urlencoded::from_str("login_name=sam&password=secret&csrf_token=t").unwrap();
        assert_eq!(form.login_name, "sam");
        assert_eq!(form.password, "secret");
        assert_eq!(form.csrf_token, "t");
    }
}
