//! Turning the viewer's wall-clock times into UTC and back.
//!
//! Postgres does the work, with the same zone rules that filled `time_zones`, so the app and
//! the database never disagree about a zone. Postgres reads a local time that happens twice
//! (clocks going back) or never (clocks going forward) at the zone's standard-time offset: the
//! second of the two, or just after the gap.

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use sqlx::PgConnection;

/// The format of an HTML `datetime-local` input, minutes only.
pub const INPUT_FORMAT: &str = "%Y-%m-%dT%H:%M";
/// How times are shown in lists and pages.
pub const DISPLAY_FORMAT: &str = "%Y-%m-%d %H:%M";

/// Reads what a person typed: a `datetime-local` value (with or without seconds) or a plain
/// date, which means midnight at the start of that day.
pub fn parse_local(typed: &str) -> Option<NaiveDateTime> {
    let typed = typed.trim();
    NaiveDateTime::parse_from_str(typed, INPUT_FORMAT)
        .or_else(|_| NaiveDateTime::parse_from_str(typed, "%Y-%m-%dT%H:%M:%S"))
        .or_else(|_| NaiveDateTime::parse_from_str(typed, "%Y-%m-%d %H:%M"))
        .ok()
        .or_else(|| {
            NaiveDate::parse_from_str(typed, "%Y-%m-%d")
                .ok()
                .and_then(|date| date.and_hms_opt(0, 0, 0))
        })
}

/// Wall-clock times in `zone` to UTC, in one round trip, keeping the order.
pub async fn to_utc(
    conn: &mut PgConnection,
    zone: &str,
    local: &[NaiveDateTime],
) -> Result<Vec<DateTime<Utc>>, sqlx::Error> {
    if local.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar!(
        r#"SELECT (t AT TIME ZONE $2) AS "utc!"
             FROM unnest($1::timestamp[]) WITH ORDINALITY AS x(t, n)
            ORDER BY n"#,
        local,
        zone
    )
    .fetch_all(conn)
    .await
}

/// UTC times to wall-clock times in `zone`, in one round trip, keeping the order.
pub async fn to_local(
    conn: &mut PgConnection,
    zone: &str,
    utc: &[DateTime<Utc>],
) -> Result<Vec<NaiveDateTime>, sqlx::Error> {
    if utc.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_scalar!(
        r#"SELECT (t AT TIME ZONE $2) AS "local!"
             FROM unnest($1::timestamptz[]) WITH ORDINALITY AS x(t, n)
            ORDER BY n"#,
        utc,
        zone
    )
    .fetch_all(conn)
    .await
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use sqlx::PgPool;

    use super::*;

    fn local(s: &str) -> NaiveDateTime {
        parse_local(s).unwrap()
    }

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn parse_local_takes_inputs_and_plain_dates() {
        assert_eq!(local("2026-03-08T02:30"), local("2026-03-08 02:30"));
        assert_eq!(local("2026-03-08T02:30:00"), local("2026-03-08T02:30"));
        assert_eq!(local("2026-03-08"), local("2026-03-08T00:00"));
        assert_eq!(parse_local("tomorrow"), None);
        assert_eq!(parse_local("2026-02-30"), None);
    }

    #[sqlx::test]
    async fn winter_and_summer_times_use_the_right_offset(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        let got = to_utc(
            &mut conn,
            "America/Toronto",
            &[local("2026-01-15T09:00"), local("2026-07-15T09:00")],
        )
        .await
        .unwrap();
        assert_eq!(
            got,
            vec![utc("2026-01-15T14:00:00Z"), utc("2026-07-15T13:00:00Z")]
        );
    }

    #[sqlx::test]
    async fn a_local_time_that_never_happens_lands_after_the_gap(pool: PgPool) {
        // Toronto skips 02:00-03:00 on 2026-03-08.
        let mut conn = pool.acquire().await.unwrap();
        let got = to_utc(&mut conn, "America/Toronto", &[local("2026-03-08T02:30")])
            .await
            .unwrap();
        assert_eq!(got, vec![utc("2026-03-08T07:30:00Z")]);
        let back = to_local(&mut conn, "America/Toronto", &got).await.unwrap();
        assert_eq!(back, vec![local("2026-03-08T03:30")]);
    }

    #[sqlx::test]
    async fn a_local_time_that_happens_twice_takes_standard_time(pool: PgPool) {
        // Toronto runs 01:00-02:00 twice on 2026-11-01; the second is standard time (UTC-5).
        let mut conn = pool.acquire().await.unwrap();
        let got = to_utc(&mut conn, "America/Toronto", &[local("2026-11-01T01:30")])
            .await
            .unwrap();
        assert_eq!(got, vec![utc("2026-11-01T06:30:00Z")]);
    }

    #[sqlx::test]
    async fn the_same_instant_reads_differently_in_another_zone(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        let instant = [Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap()];
        let toronto = to_local(&mut conn, "America/Toronto", &instant)
            .await
            .unwrap();
        let tokyo = to_local(&mut conn, "Asia/Tokyo", &instant).await.unwrap();
        assert_eq!(toronto, vec![local("2026-06-01T08:00")]);
        assert_eq!(tokyo, vec![local("2026-06-01T21:00")]);
    }

    #[sqlx::test]
    async fn nothing_in_nothing_out(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        assert!(to_utc(&mut conn, "UTC", &[]).await.unwrap().is_empty());
        assert!(to_local(&mut conn, "UTC", &[]).await.unwrap().is_empty());
    }
}
