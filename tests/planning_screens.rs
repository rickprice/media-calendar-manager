//! Stage 4's screens through the router: admins set up calendars and channels; people with a
//! calendar grant work on that calendar's series, videos, rundown and milestones and see its
//! calendar and problems, and nothing on other calendars; auditors only look.

mod common;

use axum::http::StatusCode;
use common::*;
use sqlx::PgPool;
use uuid::Uuid;

async fn submit(
    browser: &mut Browser,
    page_uri: &str,
    action: &str,
    fields: &[(&str, &str)],
) -> Page {
    let csrf = browser.get(page_uri).await.csrf_token();
    let mut all = vec![("csrf_token", csrf.as_str())];
    all.extend_from_slice(fields);
    browser.post(action, &all).await
}

fn id_from(location: &str) -> Uuid {
    let tail = location.rsplit('/').next().unwrap();
    Uuid::parse_str(tail.split('?').next().unwrap()).unwrap()
}

async fn lookup(pool: &PgPool, sql: &'static str, code: &str) -> String {
    sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
        .bind(code)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn admins_set_up_calendars_channels_and_followers(pool: PgPool) {
    let (_, mut admin) = admin_browser(&pool, "ada").await;
    let page = submit(
        &mut admin,
        "/admin/calendars/new",
        "/admin/calendars",
        &[("name", "Main brand")],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER);
    let calendar = id_from(page.location.as_deref().unwrap()).to_string();
    let youtube = lookup(
        &pool,
        "SELECT pkid::text FROM platforms WHERE code = $1",
        "youtube",
    )
    .await;

    let page = submit(
        &mut admin,
        "/admin/channels/new",
        "/admin/channels",
        &[
            ("calendar_id", &calendar),
            ("name", "YouTube main"),
            ("platform_id", &youtube),
            ("upload_lead", "2 days"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let primary = id_from(page.location.as_deref().unwrap()).to_string();

    // A follower with no delay typed goes live with its primary.
    let page = submit(
        &mut admin,
        "/admin/channels/new",
        "/admin/channels",
        &[
            ("calendar_id", &calendar),
            ("name", "Facebook"),
            ("platform_id", &youtube),
            ("follows_channel_id", &primary),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let follower = id_from(page.location.as_deref().unwrap());
    let delay = sqlx::query_scalar!(
        "SELECT follow_delay::text FROM channels WHERE pkid = $1",
        follower
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(delay.as_deref(), Some("00:00:00"));

    // A bad length of time is caught on the form; a negative one by the database, in words.
    let page = submit(
        &mut admin,
        "/admin/channels/new",
        "/admin/channels",
        &[
            ("calendar_id", &calendar),
            ("name", "Other"),
            ("platform_id", &youtube),
            ("upload_lead", "soonish"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Give a length of time"));
    let page = submit(
        &mut admin,
        "/admin/channels/new",
        "/admin/channels",
        &[
            ("calendar_id", &calendar),
            ("name", "Other"),
            ("platform_id", &youtube),
            ("upload_lead", "-1 day"),
        ],
    )
    .await;
    assert!(
        page.body.contains("The upload lead can&#39;t be negative."),
        "{}",
        page.body
    );

    let page = admin.get("/admin/channels").await;
    assert!(page.body.contains("YouTube main"));
    assert!(page.body.contains("Facebook"));

    // Non-admins can't open any of it.
    let (_, mut plain) = plain_browser(&pool, "pat").await;
    for uri in [
        "/admin/calendars",
        "/admin/channels",
        "/admin/calendar-grants",
        "/admin/channel-grants",
        "/admin/auditor-calendars",
    ] {
        assert_eq!(plain.get(uri).await.status, StatusCode::FORBIDDEN, "{uri}");
    }
}

/// Two calendars, each with a Toronto primary and a series; `sam` has every planning screen
/// on the first only. Returns (sam's browser, main series, other series, other calendar's video).
async fn two_calendars(pool: &PgPool) -> (Browser, Uuid, Uuid, Uuid) {
    let mut tx = audit_tx(pool).await;
    let sam = add_user(&mut tx, "sam").await;
    let main = add_calendar(&mut tx, "Main").await;
    let main_channel = add_channel(&mut tx, main, "YouTube", "0", None)
        .await
        .unwrap();
    let main_series = add_series(&mut tx, main_channel, "Weekly", "America/Toronto")
        .await
        .unwrap();
    let other = add_calendar(&mut tx, "Client").await;
    let other_channel = add_channel(&mut tx, other, "YouTube", "0", None)
        .await
        .unwrap();
    let other_series = add_series(&mut tx, other_channel, "Their show", "UTC")
        .await
        .unwrap();
    let other_video = add_video(&mut tx, other_series, "Secret", "2026-12-01 10:00").await;
    grant_on_calendar(
        &mut tx,
        sam,
        main,
        &["series", "videos", "segments", "milestones"],
        true,
    )
    .await;
    tx.commit().await.unwrap();
    let mut browser = Browser::new(pool).await;
    browser.sign_in("sam", GOOD_PASSWORD).await;
    (browser, main_series, other_series, other_video)
}

#[sqlx::test]
async fn a_calendar_grant_works_on_that_calendar_and_sees_nothing_else(pool: PgPool) {
    let (mut sam, main_series, other_series, other_video) = two_calendars(&pool).await;
    let long_form = lookup(
        &pool,
        "SELECT pkid::text FROM video_formats WHERE code = $1",
        "long_form",
    )
    .await;

    let page = sam.get("/dashboard").await;
    assert!(page.body.contains("href=\"/calendar\""));
    assert!(!page.body.contains("/admin/calendars"));

    // The series picker only offers the calendar Sam can see.
    let page = sam.get("/videos/new").await;
    assert!(page.body.contains("Main: Weekly"));
    assert!(!page.body.contains("Their show"));

    let page = submit(
        &mut sam,
        "/videos/new",
        "/videos",
        &[
            ("series_id", &main_series.to_string()),
            ("episode_number", "1"),
            ("working_title", "Pilot"),
            ("release_local", "2026-11-03T10:00"),
            ("format_id", &long_form),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let video = id_from(page.location.as_deref().unwrap());

    // The page shows the clock time and the moment in Sam's zone (UTC): EST after 1 November.
    let page = sam.get(&format!("/videos/{video}")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("2026-11-03 10:00"));
    assert!(page.body.contains("2026-11-03 15:00"));
    assert!(page.body.contains("Green-light"));

    // A step along the workflow.
    let state = sqlx::query_scalar!(
        "SELECT pkid::text AS \"id!\" FROM workflow_states WHERE code = 'pre_production'"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let page = submit(
        &mut sam,
        &format!("/videos/{video}"),
        &format!("/videos/{video}/step"),
        &[("to_state_id", &state)],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let stage = sqlx::query_scalar!(
        "SELECT ws.code FROM videos v JOIN workflow_states ws ON ws.pkid = v.state_id WHERE v.pkid = $1",
        video
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stage, "pre_production");
    // A step the workflow doesn't list is refused in words.
    let published = sqlx::query_scalar!(
        "SELECT pkid::text AS \"id!\" FROM workflow_states WHERE code = 'published'"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let page = submit(
        &mut sam,
        &format!("/videos/{video}"),
        &format!("/videos/{video}/step"),
        &[("to_state_id", &published)],
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.body.contains("That step isn&#39;t allowed"),
        "{}",
        page.body
    );

    // A rundown segment and a milestone on it.
    let main_kind = lookup(
        &pool,
        "SELECT pkid::text FROM segment_kinds WHERE code = $1",
        "main",
    )
    .await;
    let page = submit(
        &mut sam,
        "/segments/new",
        "/segments",
        &[
            ("video_id", &video.to_string()),
            ("position", "1"),
            ("title", "Cold open"),
            ("kind_id", &main_kind),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let page = submit(
        &mut sam,
        "/milestones/new",
        "/milestones",
        &[
            ("video_id", &video.to_string()),
            ("name", "Script locked"),
            ("before_finish", "10 days"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let page = sam.get(&format!("/videos/{video}")).await;
    assert!(page.body.contains("Cold open"));
    assert!(page.body.contains("Script locked"));
    // Ten days before on the channel's clock: 10:00 EDT on 24 October, 14:00 UTC.
    assert!(
        page.body.contains("2026-10-24 14:00"),
        "milestone 10 days before the finish"
    );

    // The calendar shows it; the other calendar's video never appears.
    let page = sam.get("/calendar?from=2026-10-20&days=30").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Pilot"));
    assert!(page.body.contains("Script locked"));
    assert!(!page.body.contains("Secret"));
    let page = sam.get("/videos").await;
    assert!(page.body.contains("Pilot"));
    assert!(!page.body.contains("Secret"));

    // Another calendar's rows: not readable, not writable, not a place to add things.
    assert_eq!(
        sam.get(&format!("/videos/{other_video}")).await.status,
        StatusCode::FORBIDDEN
    );
    let page = submit(
        &mut sam,
        "/videos",
        &format!("/videos/{other_video}/archive"),
        &[],
    )
    .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    let page = submit(
        &mut sam,
        "/videos/new",
        "/videos",
        &[
            ("series_id", &other_series.to_string()),
            ("working_title", "Sneaky"),
            ("release_local", "2026-11-03T10:00"),
            ("format_id", &long_form),
        ],
    )
    .await;
    // Not offered on the form, so it never reaches the database.
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Pick one from the list."));
    let sneaky = sqlx::query_scalar!("SELECT count(*) FROM videos WHERE working_title = 'Sneaky'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(sneaky, Some(0));
}

#[sqlx::test]
async fn view_only_access_reads_but_cannot_change(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let viewer = add_user(&mut tx, "vic").await;
    let main = add_calendar(&mut tx, "Main").await;
    let channel = add_channel(&mut tx, main, "YouTube", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Weekly", "UTC").await.unwrap();
    let video = add_video(&mut tx, series, "Pilot", "2026-12-01 10:00").await;
    grant_on_calendar(&mut tx, viewer, main, &["videos"], false).await;
    tx.commit().await.unwrap();
    let mut vic = Browser::new(&pool).await;
    vic.sign_in("vic", GOOD_PASSWORD).await;

    let page = vic.get(&format!("/videos/{video}")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        !page.body.contains("Green-light"),
        "no step buttons without modify"
    );
    assert!(
        !page.body.contains(">Archive<"),
        "no archive button without delete"
    );
    assert_eq!(vic.get("/videos/new").await.status, StatusCode::FORBIDDEN);
    let page = submit(
        &mut vic,
        &format!("/videos/{video}"),
        &format!("/videos/{video}"),
        &[("working_title", "Renamed")],
    )
    .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
    // The Series screen isn't in the role.
    assert_eq!(vic.get("/series").await.status, StatusCode::FORBIDDEN);
    assert_eq!(
        vic.get(&format!("/series/{series}")).await.status,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test]
async fn auditors_see_their_calendars_and_change_nothing(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let aud = add_user(&mut tx, "aud").await;
    let assignment = add_system_role(&mut tx, aud, "auditor").await;
    let main = add_calendar(&mut tx, "Main").await;
    let channel = add_channel(&mut tx, main, "YouTube", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Weekly", "UTC").await.unwrap();
    let video = add_video(&mut tx, series, "Pilot", "2026-12-01 10:00").await;
    let other = add_calendar(&mut tx, "Client").await;
    let other_channel = add_channel(&mut tx, other, "YouTube", "0", None)
        .await
        .unwrap();
    let other_series = add_series(&mut tx, other_channel, "Theirs", "UTC")
        .await
        .unwrap();
    let other_video = add_video(&mut tx, other_series, "Secret", "2026-12-01 10:00").await;
    sqlx::query!(
        "INSERT INTO auditor_calendars (system_role_id, calendar_id, starts_at)
         VALUES ($1, $2, now() - interval '1 hour')",
        assignment,
        main
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut browser = Browser::new(&pool).await;
    browser.sign_in("aud", GOOD_PASSWORD).await;

    assert_eq!(
        browser.get(&format!("/videos/{video}")).await.status,
        StatusCode::OK
    );
    assert_eq!(
        browser.get(&format!("/videos/{other_video}")).await.status,
        StatusCode::FORBIDDEN
    );
    let page = submit(
        &mut browser,
        &format!("/videos/{video}"),
        &format!("/videos/{video}/archive"),
        &[],
    )
    .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    // The history of their calendar, and none of the other's.
    let page = browser
        .get("/activity?c=action&c=object_id&f=action.eq&v=videos.insert")
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains(&video.to_string()), "{}", page.body);
    assert!(!page.body.contains(&other_video.to_string()));
}

#[sqlx::test]
async fn the_problems_report_lists_late_videos_and_links_to_them(pool: PgPool) {
    let (mut sam, main_series, _, _) = two_calendars(&pool).await;
    let mut tx = audit_tx(&pool).await;
    let late = sqlx::query_scalar!(
        r#"SELECT to_char(now() AT TIME ZONE 'UTC' - interval '2 days', 'YYYY-MM-DD HH24:MI') AS "t!""#
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let video = add_video(&mut tx, main_series, "Overdue", &late).await;
    tx.commit().await.unwrap();

    let page = sam.get("/problems").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Overdue"));
    assert!(page.body.contains("Stage running late"));
    assert!(page.body.contains(&format!("/videos/{video}")));

    let (_, mut plain) = plain_browser(&pool, "pat").await;
    assert_eq!(plain.get("/problems").await.status, StatusCode::FORBIDDEN);
    assert_eq!(plain.get("/calendar").await.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn segments_are_added_one_after_another_from_a_video(pool: PgPool) {
    let (mut sam, main_series, _, other_video) = two_calendars(&pool).await;
    let video = {
        let mut tx = audit_tx(&pool).await;
        let video = add_video(&mut tx, main_series, "Pilot", "2026-11-03 10:00").await;
        tx.commit().await.unwrap();
        video
    };
    let main_kind = lookup(
        &pool,
        "SELECT pkid::text FROM segment_kinds WHERE code = $1",
        "main",
    )
    .await;

    // The video's page links to a new segment on that video, first in its rundown.
    let page = sam.get(&format!("/videos/{video}")).await;
    let link = format!("/segments/new?video_id={video}");
    assert!(page.body.contains(&link), "{}", page.body);
    let page = sam.get(&link).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.body
            .contains(&format!("<option value=\"{video}\" selected>")),
        "{}",
        page.body
    );
    assert!(page.body.contains("name=\"position\" value=\"1\""));
    assert!(page.body.contains("Add and add another"));

    // "Add and add another" saves, then opens a fresh form on the same video, next in line.
    let page = submit(
        &mut sam,
        &link,
        "/segments",
        &[
            ("video_id", &video.to_string()),
            ("position", "1"),
            ("title", "Cold open"),
            ("kind_id", &main_kind),
            ("add_another", "true"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let next = page.location.unwrap();
    assert!(next.starts_with("/segments/new?"), "{next}");
    let page = sam.get(&next).await;
    assert!(page.body.contains("Added. Fill in the next one."));
    assert!(page
        .body
        .contains(&format!("<option value=\"{video}\" selected>")));
    assert!(page
        .body
        .contains(&format!("<option value=\"{main_kind}\" selected>")));
    assert!(page.body.contains("name=\"position\" value=\"2\""));
    assert!(!page.body.contains("value=\"Cold open\""), "{}", page.body);

    // The plain button still opens the segment just added.
    let page = submit(
        &mut sam,
        &next,
        "/segments",
        &[
            ("video_id", &video.to_string()),
            ("position", "2"),
            ("title", "Intro"),
            ("kind_id", &main_kind),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert!(page.location.unwrap().contains("notice=created"));

    // A link can't pick a video Sam can't see, nor learn anything about its rundown.
    let page = sam
        .get(&format!("/segments/new?video_id={other_video}&position="))
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.body.contains(&other_video.to_string()));
    assert!(page.body.contains("name=\"position\" value=\"\""));
}
