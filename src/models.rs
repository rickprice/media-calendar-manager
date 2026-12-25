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
    /// When two-factor sign-in was turned on; None while it is off.
    pub two_factor_since: Option<DateTime<Utc>>,
    /// What this user's sessions are tied to.
    session_key: Vec<u8>,
}

impl User {
    pub fn new(
        pkid: Uuid,
        login_name: String,
        display_name: String,
        password_hash: Option<String>,
        must_change_password: bool,
        time_zone: String,
        two_factor_since: Option<DateTime<Utc>>,
    ) -> Self {
        let mut session_key = password_hash.clone().unwrap_or_default();
        if let Some(since) = two_factor_since {
            session_key.push_str(&format!("|{}", since.timestamp_micros()));
        }
        Self {
            pkid,
            login_name,
            display_name,
            password_hash,
            must_change_password,
            time_zone,
            two_factor_since,
            session_key: session_key.into_bytes(),
        }
    }

    /// The user after choosing a new password.
    pub fn with_new_password(self, hash: String) -> Self {
        Self::new(
            self.pkid,
            self.login_name,
            self.display_name,
            Some(hash),
            false,
            self.time_zone,
            self.two_factor_since,
        )
    }

    /// The user after two-factor sign-in was turned on, or off (None).
    pub fn with_two_factor(self, since: Option<DateTime<Utc>>) -> Self {
        Self::new(
            self.pkid,
            self.login_name,
            self.display_name,
            self.password_hash,
            self.must_change_password,
            self.time_zone,
            since,
        )
    }
}

impl AuthUser for User {
    type Id = Uuid;

    fn id(&self) -> Self::Id {
        self.pkid
    }

    /// Sessions are tied to the password hash and to when two-factor was turned on, so changing
    /// or resetting either ends every other session of that user.
    fn session_auth_hash(&self) -> &[u8] {
        &self.session_key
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
        User::new(
            Uuid::nil(),
            "sam".to_string(),
            "Sam".to_string(),
            Some("$argon2id$v=19$dummy-hash".to_string()),
            false,
            "UTC".to_string(),
            None,
        )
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
    fn session_auth_hash_changes_with_the_password_and_two_factor() {
        let original = test_user().session_auth_hash().to_vec();
        let password = test_user().with_new_password("$argon2id$v=19$other".to_string());
        assert_ne!(password.session_auth_hash(), original);

        let since = DateTime::from_timestamp(1_800_000_000, 0);
        let on = test_user().with_two_factor(since);
        assert_ne!(on.session_auth_hash(), original);
        assert_eq!(on.with_two_factor(None).session_auth_hash(), original);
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
