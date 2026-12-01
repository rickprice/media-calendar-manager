//! Week and month grids through the router: the calendar page and any list with a time column
//! (appointments here), laid out on days in the viewer's time zone, across a clock change, with
//! the viewer's access and the list's filters still applied.

mod common;

use axum::http::StatusCode;
use common::*;
use sqlx::PgPool;

/// The heading of the grid cell that holds `text`: "2", "1 Nov", and so on.
fn day_of(body: &str, text: &str) -> Option<String> {
    let at = body.find(text)?;
    let cell = &body[body[..at].rfind("<td")?..at];
    let heading = &cell[cell.find('>')? + 1..];
    let heading = heading.split("<br>").next()?;
    let mut out = String::new();
    let mut in_tag = false;
    for c in heading.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    Some(out.trim().to_string())
}

/// `sam` sees Videos and Appointments on the Main calendar, in Toronto time. Clocks there go
/// back at 02:00 on Sunday 1 November 2026, so that day is 25 hours long.
async fn world(pool: &PgPool) -> Browser {
    let mut tx = audit_tx(pool).await;
    let sam = add_user(&mut tx, "sam").await;
    sqlx::query!(
        "UPDATE users SET time_zone_id = (SELECT pkid FROM time_zones WHERE code = 'America/Toronto')
          WHERE pkid = $1",
        sam
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let main = add_calendar(&mut tx, "Main").await;
    let channel = add_channel(&mut tx, main, "YouTube", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Weekly", "America/Toronto")
        .await
        .unwrap();
    // Goes live 00:30 Monday 2 November, Toronto time.
    let pilot = add_video(&mut tx, series, "Pilot", "2026-11-02 00:30").await;
    // 00:30 EDT on 1 November, before the clocks go back.
    add_appointment(
        &mut tx,
        pilot,
        "Early Sunday",
        "2026-11-01 04:30Z",
        "2026-11-01 05:00Z",
    )
    .await
    .unwrap();
    // 23:30 EST on 1 November: the last hour of that long day.
    add_appointment(
        &mut tx,
        pilot,
        "Late Sunday",
        "2026-11-02 04:30Z",
        "2026-11-02 04:45Z",
    )
    .await
    .unwrap();
    // 00:15 EST on Monday 2 November.
    add_appointment(
        &mut tx,
        pilot,
        "Monday shoot",
        "2026-11-02 05:15Z",
        "2026-11-02 06:00Z",
    )
    .await
    .unwrap();

    let other = add_calendar(&mut tx, "Client").await;
    let other_channel = add_channel(&mut tx, other, "YouTube", "0", None)
        .await
        .unwrap();
    let other_series = add_series(&mut tx, other_channel, "Theirs", "America/Toronto")
        .await
        .unwrap();
    let secret = add_video(&mut tx, other_series, "Secret", "2026-11-03 10:00").await;
    add_appointment(
        &mut tx,
        secret,
        "Hidden shoot",
        "2026-11-03 14:00Z",
        "2026-11-03 15:00Z",
    )
    .await
    .unwrap();
    grant_on_calendar(&mut tx, sam, main, &["videos", "appointments"], false).await;
    tx.commit().await.unwrap();
    let mut browser = Browser::new(pool).await;
    browser.sign_in("sam", GOOD_PASSWORD).await;
    browser
}

#[sqlx::test]
async fn the_calendar_shows_weeks_and_months_in_the_viewers_zone(pool: PgPool) {
    let mut sam = world(&pool).await;

    // The week of Thursday 29 October runs Monday 26 October to Sunday 1 November.
    let page = sam.get("/calendar?layout=week&from=2026-10-29").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Week of Mon 26 Oct 2026"));
    assert_eq!(day_of(&page.body, "Early Sunday").as_deref(), Some("1 Nov"));
    assert_eq!(day_of(&page.body, "Late Sunday").as_deref(), Some("1 Nov"));
    assert!(page.body.contains("Appointment · Late Sunday · Pilot"));
    assert!(!page.body.contains("Monday shoot"), "the next week's");
    assert!(!page.body.contains("Goes live"), "the next week's");

    // The next week starts at midnight on Monday, Toronto time.
    let page = sam.get("/calendar?layout=week&from=2026-11-02").await;
    assert_eq!(day_of(&page.body, "Monday shoot").as_deref(), Some("2"));
    assert_eq!(day_of(&page.body, "Goes live").as_deref(), Some("2"));
    assert!(page.body.contains("00:30 <a href=\"/videos/"));
    assert!(!page.body.contains("Late Sunday"));
    assert!(!page.body.contains("Secret"), "another calendar's video");
    assert!(page
        .body
        .contains("/calendar?from=2026-10-26&#38;layout=week"));

    // A month shows its whole weeks: November 2026 runs 26 October to 6 December.
    let page = sam.get("/calendar?layout=month&from=2026-11-20").await;
    assert!(page.body.contains("November 2026"));
    assert_eq!(page.body.matches("<tr>").count(), 1 + 6);
    assert_eq!(day_of(&page.body, "Late Sunday").as_deref(), Some("1 Nov"));
    assert_eq!(day_of(&page.body, "Monday shoot").as_deref(), Some("2"));
    assert!(!page.body.contains("Hidden shoot"));
    assert!(!page.body.contains("Secret"));
    // Earlier and Later step a whole month.
    assert!(page
        .body
        .contains("/calendar?from=2026-10-01&#38;layout=month"));
    assert!(page
        .body
        .contains("/calendar?from=2026-12-01&#38;layout=month"));

    // The list is still there, unchanged.
    let page = sam.get("/calendar?from=2026-11-01&days=2").await;
    assert!(page.body.contains("Late Sunday"));
    assert!(!page.body.contains("<caption>"));
}

#[sqlx::test]
async fn any_list_with_a_time_column_shows_as_a_grid(pool: PgPool) {
    let mut sam = world(&pool).await;

    // The list offers the grids.
    let page = sam.get("/appointments").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("layout=month&#38;date=starts_at"));

    let page = sam
        .get("/appointments?layout=month&date=starts_at&at=2026-11-11")
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("November 2026"));
    assert_eq!(day_of(&page.body, "Early Sunday").as_deref(), Some("1 Nov"));
    assert_eq!(day_of(&page.body, "Late Sunday").as_deref(), Some("1 Nov"));
    assert_eq!(day_of(&page.body, "Monday shoot").as_deref(), Some("2"));
    assert!(page.body.contains("23:30 <a href=\"/appointments/"));
    assert!(
        !page.body.contains("Hidden shoot"),
        "another calendar's row"
    );
    // Rows can be placed by another time column.
    assert!(page.body.contains("Place rows by:"));
    assert!(page.body.contains("date=ends_at"));

    // A week, cut at midnight Toronto time.
    let page = sam
        .get("/appointments?layout=week&date=starts_at&at=2026-11-01")
        .await;
    assert!(page.body.contains("Late Sunday"));
    assert!(!page.body.contains("Monday shoot"));

    // The view's filters still apply.
    let page = sam
        .get("/appointments?c=name&c=starts_at&f=name.contains&v=Sunday&layout=month&date=starts_at&at=2026-11-11")
        .await;
    assert!(page.body.contains("Late Sunday"));
    assert!(!page.body.contains("Monday shoot"));
    assert!(page.body.contains("Appointment contains Sunday"));

    // A column that isn't a time, or isn't the list's, falls back to the default one.
    let page = sam
        .get("/appointments?layout=month&date=name&at=2026-11-11")
        .await;
    assert_eq!(day_of(&page.body, "Monday shoot").as_deref(), Some("2"));

    // Arranging keeps the grid.
    let page = sam
        .get("/appointments?arrange=1&show=name&show=starts_at&layout=week&date=starts_at&at=2026-11-01")
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    assert!(page
        .location
        .as_deref()
        .unwrap()
        .contains("layout=week&date=starts_at&at=2026-11-01"));
}

#[sqlx::test]
async fn saved_views_remember_week_or_month(pool: PgPool) {
    let mut sam = world(&pool).await;
    let page = sam
        .get("/appointments?c=name&c=starts_at&layout=month&date=ends_at&at=2026-11-11")
        .await;
    // Saving takes the grid along with the columns.
    let state = "c=name&c=starts_at&layout=month&date=ends_at";
    assert!(page.body.contains(&state.replace('&', "&#38;")));
    let csrf = page.csrf_token();
    let page = sam
        .post(
            "/appointments/views",
            &[
                ("csrf_token", &csrf),
                ("name", "Shoots by month"),
                ("state", state),
                ("make_default", "1"),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    let view = sqlx::query!(
        "SELECT pkid, layout, date_column FROM list_views WHERE name = 'Shoots by month'"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(view.layout, "month");
    assert_eq!(view.date_column.as_deref(), Some("ends_at"));

    // The list opens on it as a month, around today.
    let page = sam.get("/appointments").await;
    assert!(page.body.contains("<caption>"), "a grid");
    assert!(page.body.contains("<strong>Month</strong>"));
    let page = sam.get("/appointments?at=2026-11-11").await;
    assert_eq!(day_of(&page.body, "Late Sunday").as_deref(), Some("1 Nov"));

    // Switching to Week or List from the saved view counts as a change to it.
    let page = sam
        .get(&format!(
            "/appointments?view={}&layout=week&at=2026-11-01",
            view.pkid
        ))
        .await;
    assert!(page.body.contains("(changed, not saved)"));
    assert!(page.body.contains("Late Sunday"));
    assert!(!page.body.contains("Monday shoot"));
    let page = sam
        .get(&format!("/appointments?view={}&layout=list", view.pkid))
        .await;
    assert!(!page.body.contains("<caption>"));
    assert!(page.body.contains("(changed, not saved)"));

    // The database keeps a grid and its column together.
    let mut tx = audit_tx(&pool).await;
    let refused = sqlx::query!(
        "UPDATE list_views SET date_column = NULL WHERE pkid = $1",
        view.pkid
    )
    .execute(&mut *tx)
    .await;
    assert!(refusal(refused).contains("list_views_grid_has_date"));
}

#[sqlx::test]
async fn pages_go_out_compressed_when_asked(pool: PgPool) {
    let mut sam = world(&pool).await;
    let plain = sam.get("/calendar?layout=month&from=2026-11-20").await;
    let gzipped = sam
        .send(
            axum::http::Request::builder()
                .uri("/calendar?layout=month&from=2026-11-20")
                .header("accept-encoding", "gzip")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(gzipped.status, StatusCode::OK);
    assert_eq!(&gzipped.bytes[..2], &[0x1f, 0x8b], "gzip");
    assert!(gzipped.bytes.len() * 3 < plain.bytes.len());
    // Each page masks the CSRF token afresh, so no two pages carry the same text for it.
    assert_ne!(plain.csrf_token(), sam.get("/calendar").await.csrf_token());
}

#[sqlx::test]
async fn a_busy_month_day_shows_its_first_items_and_how_many_more(pool: PgPool) {
    let mut sam = world(&pool).await;
    let mut tx = audit_tx(&pool).await;
    let pilot = sqlx::query_scalar!("SELECT pkid FROM videos WHERE working_title = 'Pilot'")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    // Four more on Sunday 1 November (Toronto): six in all.
    for (name, at) in [
        ("Extra A", "2026-11-01 15:00Z"),
        ("Extra B", "2026-11-01 16:00Z"),
        ("Extra C", "2026-11-01 17:00Z"),
        ("Extra D", "2026-11-01 18:00Z"),
    ] {
        add_appointment(&mut tx, pilot, name, at, "2026-11-01 19:30Z")
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();

    // The list's month: the first four of the day, in time order, then "+2 more" to its week.
    let page = sam
        .get("/appointments?c=name&c=starts_at&layout=month&date=starts_at&at=2026-11-11")
        .await;
    for shown in ["Early Sunday", "Extra A", "Extra B", "Extra C"] {
        assert_eq!(
            day_of(&page.body, shown).as_deref(),
            Some("1 Nov"),
            "{shown}"
        );
    }
    assert!(!page.body.contains("Extra D"));
    assert!(!page.body.contains("Late Sunday"));
    assert!(page.body.contains(">+2 more</a>"));
    assert!(page
        .body
        .contains("layout=week&#38;date=starts_at&#38;at=2026-11-01"));
    // Other days are untouched, and the week shows them all.
    assert_eq!(day_of(&page.body, "Monday shoot").as_deref(), Some("2"));
    let page = sam
        .get("/appointments?c=name&c=starts_at&layout=week&date=starts_at&at=2026-11-01")
        .await;
    assert!(page.body.contains("Extra D") && page.body.contains("Late Sunday"));
    assert!(!page.body.contains(" more</a>"));

    // The calendar's month does the same.
    let page = sam.get("/calendar?layout=month&from=2026-11-20").await;
    assert!(page.body.contains(" more</a>"));
    assert!(page
        .body
        .contains("/calendar?from=2026-11-01&#38;layout=week"));
    assert!(!page.body.contains("Late Sunday"));
    assert_eq!(day_of(&page.body, "Monday shoot").as_deref(), Some("2"));
}
