//! Security headers on every response, telling browsers what a page may do.
//!
//! The Content-Security-Policy lets scripts run only from the two pinned files by their full
//! URLs, never from a page itself, so text that slipped past escaping still couldn't run.
//! Inline styles stay allowed: HTMX and Mermaid write their own `<style>`, and pages have a few.

use axum::{
    extract::{Request, State},
    http::{header, HeaderName, HeaderValue},
    middleware::Next,
    response::Response,
};

use crate::client;

pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; \
    script-src https://cdn.jsdelivr.net/npm/htmx.org@2.0.4/dist/htmx.min.js \
    https://cdn.jsdelivr.net/npm/mermaid@11.17.2/dist/mermaid.min.js; \
    style-src 'self' 'unsafe-inline' https://cdn.jsdelivr.net/npm/@picocss/pico@2.1.1/css/pico.min.css; \
    img-src 'self' data:; \
    object-src 'none'; \
    base-uri 'none'; \
    form-action 'self'; \
    frame-ancestors 'none'";

/// Lets `page` also run the app's own script, for passkeys. Only for pages that show nothing
/// people typed or uploaded; every other page keeps the stricter policy.
pub fn with_own_script(mut page: Response) -> Response {
    let policy = CONTENT_SECURITY_POLICY.replace("script-src ", "script-src 'self' ");
    if let Ok(policy) = HeaderValue::from_str(&policy) {
        page.headers_mut()
            .insert(header::CONTENT_SECURITY_POLICY, policy);
    }
    page
}

/// Browsers use only HTTPS for this site for a year after each visit.
const HSTS: &str = "max-age=31536000";

/// Adds the headers. HSTS goes only on answers that reach the browser over HTTPS: `tls` when the
/// app serves it itself, else when a trusted proxy says it does.
pub async fn add(State(tls): State<bool>, request: Request, next: Next) -> Response {
    let https = tls || client::https_at_proxy(request.extensions(), request.headers());
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    let mut set = |name: HeaderName, value| {
        headers.insert(name, HeaderValue::from_static(value));
    };
    set(header::REFERRER_POLICY, "same-origin");
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if https {
        set(header::STRICT_TRANSPORT_SECURITY, HSTS);
    }
    headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(CONTENT_SECURITY_POLICY));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new version in a template must be let through here too, or it stops loading.
    #[test]
    fn every_file_the_templates_load_from_the_cdn_is_allowed() {
        let mut found = 0;
        for template in [
            include_str!("../templates/base.html"),
            include_str!("../templates/mermaid.html"),
        ] {
            for url in template
                .split('"')
                .filter(|part| part.starts_with("https://"))
            {
                found += 1;
                let allowed = CONTENT_SECURITY_POLICY
                    .split([' ', ';'])
                    .any(|source| source == url);
                assert!(allowed, "{url} is not in the Content-Security-Policy");
            }
        }
        assert_eq!(found, 3);
    }
}
