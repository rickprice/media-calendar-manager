use axum_login::AuthUser;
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
}

impl AuthUser for User {
    type Id = Uuid;

    fn id(&self) -> Self::Id {
        self.pkid
    }

    /// Sessions are tied to the password hash, so changing or resetting a password ends every
    /// other session of that user.
    fn session_auth_hash(&self) -> &[u8] {
        self.password_hash.as_deref().unwrap_or_default().as_bytes()
    }
}

/// The sign-in form as posted.
#[derive(Debug, Clone, Deserialize)]
pub struct LoginForm {
    pub login_name: String,
    pub password: String,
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
        }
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
    fn session_auth_hash_changes_when_password_hash_changes() {
        let mut user = test_user();
        let original_hash = user.session_auth_hash().to_vec();
        user.password_hash = Some("$argon2id$v=19$a-different-hash".to_string());
        assert_ne!(user.session_auth_hash(), original_hash.as_slice());
    }

    #[test]
    fn session_auth_hash_is_empty_without_a_password() {
        let mut user = test_user();
        user.password_hash = None;
        assert!(user.session_auth_hash().is_empty());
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
