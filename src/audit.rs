//! The audit transaction and the app's own audit events.
//!
//! Every write opens its transaction with [`begin`], which sets `app.user_id`, `app.ip` and
//! `app.request_id` so the database triggers can name who made each change. The triggers refuse
//! any change made without `app.request_id`, so a handler that skips this cannot write at all.
//! Sign-in events happen outside any table change, so the app writes them with [`record`].

use std::net::{IpAddr, SocketAddr};

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{header, request::Parts},
};
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use uuid::Uuid;

/// Who is asking, from where: read once per request and passed to every audit write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestMeta {
    pub request_id: Uuid,
    pub ip: Option<IpAddr>,
    pub user_agent: Option<String>,
}

impl RequestMeta {
    /// For work started on the server itself, such as the `bootstrap-admin` command.
    pub fn server(user_agent: &str) -> Self {
        Self {
            request_id: Uuid::new_v4(),
            ip: None,
            user_agent: Some(user_agent.to_string()),
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for RequestMeta {
    type Rejection = std::convert::Infallible;

    /// Never fails. The request id is made on first use and kept in the request, so every
    /// extractor and handler in one request shares it.
    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        if let Some(meta) = parts.extensions.get::<RequestMeta>() {
            return Ok(meta.clone());
        }
        let meta = RequestMeta {
            request_id: Uuid::new_v4(),
            ip: parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|ConnectInfo(addr)| addr.ip()),
            user_agent: parts
                .headers
                .get(header::USER_AGENT)
                .and_then(|value| value.to_str().ok())
                .map(|value| value.chars().take(512).collect()),
        };
        parts.extensions.insert(meta.clone());
        Ok(meta)
    }
}

/// Opens a transaction that records `actor` (None = nobody signed in yet, or the server) as the
/// person behind every change made in it.
pub async fn begin(
    pool: &PgPool,
    actor: Option<Uuid>,
    meta: &RequestMeta,
) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query!(
        r#"SELECT set_config('app.user_id', $1, true) AS "user_id",
                  set_config('app.ip', $2, true) AS "ip",
                  set_config('app.request_id', $3, true) AS "request_id""#,
        actor.map(|id| id.to_string()).unwrap_or_default(),
        meta.ip.map(|ip| ip.to_string()).unwrap_or_default(),
        meta.request_id.to_string(),
    )
    .fetch_one(&mut *tx)
    .await?;
    Ok(tx)
}

/// One event the app logs itself, such as a sign-in. Never put a password in `details`.
#[derive(Debug, Clone)]
pub struct Event<'a> {
    pub action: &'a str,
    pub actor: Option<Uuid>,
    /// The user the event is about, when known (for a failed sign-in, the account tried).
    pub user: Option<Uuid>,
    pub details: Value,
}

/// Writes `event` to `audit_events`, inside the caller's transaction.
pub async fn record(
    conn: &mut PgConnection,
    meta: &RequestMeta,
    event: Event<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO audit_events
             (actor_user_id, action, object_type, object_id, changes, ip_address, user_agent, request_id)
         VALUES ($1, $2, CASE WHEN $3::uuid IS NULL THEN NULL ELSE 'users' END, $3, $4,
                 nullif($5, '')::inet, $6, $7)",
        event.actor,
        event.action,
        event.user,
        event.details,
        meta.ip.map(|ip| ip.to_string()).unwrap_or_default(),
        meta.user_agent,
        meta.request_id,
    )
    .execute(conn)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::http::Request;

    use super::*;

    #[tokio::test]
    async fn request_meta_reads_ip_and_user_agent_and_keeps_one_request_id() {
        let mut request = Request::builder()
            .header(header::USER_AGENT, "test-browser")
            .body(())
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([192, 0, 2, 7], 4000))));
        let (mut parts, ()) = request.into_parts();

        let first = RequestMeta::from_request_parts(&mut parts, &())
            .await
            .unwrap();
        let second = RequestMeta::from_request_parts(&mut parts, &())
            .await
            .unwrap();

        assert_eq!(first.ip, Some(IpAddr::from([192, 0, 2, 7])));
        assert_eq!(first.user_agent.as_deref(), Some("test-browser"));
        assert_eq!(first, second);
    }

    #[tokio::test]
    async fn request_meta_without_connection_info_has_no_ip() {
        let (mut parts, ()) = Request::builder().body(()).unwrap().into_parts();
        let meta = RequestMeta::from_request_parts(&mut parts, &())
            .await
            .unwrap();
        assert_eq!(meta.ip, None);
        assert_eq!(meta.user_agent, None);
    }

    #[sqlx::test]
    async fn begin_sets_the_audit_settings_for_the_transaction_only(pool: PgPool) {
        let meta = RequestMeta {
            request_id: Uuid::new_v4(),
            ip: Some(IpAddr::from([198, 51, 100, 1])),
            user_agent: None,
        };
        let actor = Uuid::new_v4();
        let mut tx = begin(&pool, Some(actor), &meta).await.unwrap();

        let row = sqlx::query!(
            r#"SELECT current_setting('app.user_id') AS "user_id!",
                      current_setting('app.ip') AS "ip!",
                      current_setting('app.request_id') AS "request_id!""#
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(row.user_id, actor.to_string());
        assert_eq!(row.ip, "198.51.100.1");
        assert_eq!(row.request_id, meta.request_id.to_string());
        tx.commit().await.unwrap();

        let after = sqlx::query_scalar!(r#"SELECT current_setting('app.request_id', true) AS "v""#)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(after.unwrap_or_default().is_empty());
    }
}
