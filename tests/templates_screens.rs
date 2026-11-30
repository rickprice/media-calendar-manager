//! Stage 8's screens through the router: templates on the Templates screen, a new video made
//! from one, a video saved as one, a library segment dropped into a video, and the series
//! wizard with its cadence and slots. Using a template needs Templates view plus the screen
//! of what it makes; nothing reaches another calendar.

mod common;

use axum::http::StatusCode;
use common::*;
use sqlx::{PgConnection, PgPool};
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
    let tail = location
        .split('?')
        .next()
        .unwrap()
        .rsplit('/')
        .next()
        .unwrap();
    Uuid::parse_str(tail).unwrap()
}

struct Setup {
    calendar: Uuid,
    primary: Uuid,
    follower: Uuid,
    series: Uuid,
    template: Uuid,
    asset: Uuid,
    kit_list: Uuid,
}

/// A calendar with a Toronto primary channel and a follower, a series, and a video template
/// with a two-segment rundown (the intro uses the theme music), an end card it always uses, a
/// milestone, a kit list and publishing defaults on the primary only.
async fn setup(conn: &mut PgConnection) -> Setup {
    let calendar = add_calendar(conn, "Main").await;
    let primary = add_channel(conn, calendar, "YouTube", "America/Toronto", "0", None)
        .await
        .unwrap();
    let follower = add_channel(
        conn,
        calendar,
        "Facebook",
        "America/Toronto",
        "0",
        Some((primary, "1 day")),
    )
    .await
    .unwrap();
    let series = add_series(conn, primary, "Weekly").await.unwrap();
    let template = add_video_template(conn, calendar, "Weekly episode").await;
    let intro = add_segment_template(conn, calendar, "Standard intro", "Intro", "intro").await;
    let main = add_segment_template(conn, calendar, "Main part", "The story", "main").await;
    let music = add_asset(conn, calendar, "Theme music", "music").await;
    let asset = add_asset(conn, calendar, "End card", "graphic").await;
    sqlx::query!(
        "INSERT INTO video_template_segments (calendar_id, video_template_id, segment_template_id, position)
         VALUES ($1, $2, $3, 1), ($1, $2, $4, 2)",
        calendar,
        template,
        intro,
        main
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO segment_template_assets (calendar_id, segment_template_id, asset_id, needed_before)
         VALUES ($1, $2, $3, '3 days')",
        calendar,
        intro,
        music
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO video_template_assets (calendar_id, video_template_id, asset_id, needed_before)
         VALUES ($1, $2, $3, '1 day')",
        calendar,
        template,
        asset
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO milestone_templates (calendar_id, video_template_id, name, before_finish)
         VALUES ($1, $2, 'Script locked', '10 days')",
        calendar,
        template
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    let kit_list = sqlx::query_scalar!(
        "INSERT INTO package_templates (name) VALUES ('Interview kit') RETURNING pkid"
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO video_template_kits (calendar_id, video_template_id, package_template_id)
         VALUES ($1, $2, $3)",
        calendar,
        template,
        kit_list
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO publication_templates (calendar_id, video_template_id, channel_id,
                                            visibility_id, title, tags)
         VALUES ($1, $2, $3, (SELECT pkid FROM visibilities WHERE code = 'unlisted'),
                 'Standard title', '{weekly,show}')",
        calendar,
        template,
        primary
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    Setup {
        calendar,
        primary,
        follower,
        series,
        template,
        asset,
        kit_list,
    }
}

/// A person with `screens` (all permissions) on the setup's calendar.
async fn person(pool: &PgPool, login: &str, calendar: Uuid, screens: &[&str]) -> Browser {
    let mut tx = audit_tx(pool).await;
    let user = add_user(&mut tx, login).await;
    grant_on_calendar(&mut tx, user, calendar, screens, true).await;
    tx.commit().await.unwrap();
    let mut browser = Browser::new(pool).await;
    browser.sign_in(login, GOOD_PASSWORD).await;
    browser
}

async fn publication_state(pool: &PgPool, video: Uuid, channel: Uuid) -> (String, Option<String>) {
    let row = sqlx::query!(
        "SELECT ws.code, p.title FROM publications p JOIN workflow_states ws ON ws.pkid = p.state_id
          WHERE p.video_id = $1 AND p.channel_id = $2 AND p.archived_at IS NULL",
        video,
        channel
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (row.code, row.title)
}

/// (segments, segment asset uses, video asset uses, milestones, kits) of a video.
async fn contents(pool: &PgPool, video: Uuid) -> (Vec<String>, i64, i64, Vec<String>, i64) {
    let segments = sqlx::query_scalar!(
        "SELECT position || '. ' || title AS \"t!\" FROM segments
          WHERE video_id = $1 AND archived_at IS NULL ORDER BY position",
        video
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let counts = sqlx::query!(
        r#"SELECT (SELECT count(*) FROM segment_assets a JOIN segments s ON s.pkid = a.segment_id
                    WHERE s.video_id = $1) AS "segment_assets!",
                  (SELECT count(*) FROM video_assets WHERE video_id = $1) AS "video_assets!",
                  (SELECT count(*) FROM video_kits WHERE video_id = $1) AS "kits!""#,
        video
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let milestones = sqlx::query_scalar!(
        "SELECT name || ' ' || before_finish::text AS \"m!\" FROM milestones WHERE video_id = $1",
        video
    )
    .fetch_all(pool)
    .await
    .unwrap();
    (
        segments,
        counts.segment_assets,
        counts.video_assets,
        milestones,
        counts.kits,
    )
}

#[sqlx::test]
async fn a_new_video_from_a_template_gets_everything_on_it(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let s = setup(&mut tx).await;
    tx.commit().await.unwrap();
    let mut browser = person(&pool, "pat", s.calendar, &["templates", "videos"]).await;
    let page_uri = format!("/video-templates/{}", s.template);
    let page = browser.get(&page_uri).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Standard intro"));
    assert!(page.body.contains("New video from this template"));

    let page = submit(
        &mut browser,
        &page_uri,
        &format!("{page_uri}/new-video"),
        &[
            ("series_id", &s.series.to_string()),
            ("working_title", "Pilot"),
            ("episode_number", "1"),
            ("release_local", "2027-03-02T10:00"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let location = page.location.unwrap();
    assert!(location.starts_with("/videos/"));
    let video = id_from(&location);

    let (segments, segment_assets, video_assets, milestones, kits) = contents(&pool, video).await;
    assert_eq!(segments, ["1. Intro", "2. The story"]);
    assert_eq!(segment_assets, 1);
    assert_eq!(video_assets, 1);
    assert_eq!(milestones, ["Script locked 10 days"]);
    assert_eq!(kits, 1);
    let brief = sqlx::query_scalar!("SELECT brief FROM videos WHERE pkid = $1", video)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(brief, "The usual brief");
    // The template lists only the primary, so the follower starts Skipped.
    assert_eq!(
        publication_state(&pool, video, s.primary).await,
        ("planned".to_string(), Some("Standard title".to_string()))
    );
    assert_eq!(
        publication_state(&pool, video, s.follower).await.0,
        "not_needed"
    );

    // The video's page lists its kit.
    let page = browser.get(&location).await;
    assert!(page.body.contains("Interview kit"));
}

#[sqlx::test]
async fn using_a_template_needs_videos_insert_and_its_own_calendar(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let s = setup(&mut tx).await;
    let other = add_calendar(&mut tx, "Other").await;
    let other_primary = add_channel(&mut tx, other, "Other YT", "America/Toronto", "0", None)
        .await
        .unwrap();
    let other_series = add_series(&mut tx, other_primary, "Elsewhere")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let page_uri = format!("/video-templates/{}", s.template);

    // Templates alone can see the template, but not make videos from it.
    let mut viewer = person(&pool, "vic", s.calendar, &["templates"]).await;
    let page = viewer.get(&page_uri).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.body.contains("New video from this template"));
    let page = submit(
        &mut viewer,
        &page_uri,
        &format!("{page_uri}/new-video"),
        &[
            ("series_id", &s.series.to_string()),
            ("working_title", "Sneaky"),
            ("release_local", "2027-03-02T10:00"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    // A series on another calendar is refused, in words.
    let mut maker = person(&pool, "mo", s.calendar, &["templates", "videos"]).await;
    let page = submit(
        &mut maker,
        &page_uri,
        &format!("{page_uri}/new-video"),
        &[
            ("series_id", &other_series.to_string()),
            ("working_title", "Elsewhere"),
            ("release_local", "2027-03-02T10:00"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page
        .body
        .contains("Pick a series on the template&#39;s calendar."));

    // Someone with no Templates screen can't open the library at all.
    let mut outsider = person(&pool, "oz", s.calendar, &["videos"]).await;
    assert_eq!(
        outsider.get("/video-templates").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(outsider.get(&page_uri).await.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn a_video_saved_as_a_template_brings_its_parts(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let s = setup(&mut tx).await;
    let video = media_calendar_manager::library::copy::new_video(
        &mut tx,
        s.template,
        s.series,
        "Pilot",
        None,
        chrono::NaiveDate::from_ymd_opt(2027, 3, 2)
            .unwrap()
            .and_hms_opt(10, 0, 0)
            .unwrap(),
    )
    .await
    .unwrap()
    .unwrap();
    tx.commit().await.unwrap();

    // Videos alone can't save templates.
    let video_uri = format!("/videos/{video}");
    let mut editor = person(&pool, "ed", s.calendar, &["videos"]).await;
    let page = editor.get(&video_uri).await;
    assert!(!page.body.contains("Save as template"));
    let page = submit(
        &mut editor,
        &video_uri,
        &format!("{video_uri}/save-as-template"),
        &[("name", "Copy")],
    )
    .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    let mut author = person(&pool, "al", s.calendar, &["videos", "templates"]).await;
    let page = submit(
        &mut author,
        &video_uri,
        &format!("{video_uri}/save-as-template"),
        &[("name", "Pilot format")],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let template = id_from(page.location.as_deref().unwrap());
    let rundown = sqlx::query_scalar!(
        "SELECT g.name FROM video_template_segments r
           JOIN segment_templates g ON g.pkid = r.segment_template_id
          WHERE r.video_template_id = $1 ORDER BY r.position",
        template
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rundown,
        ["Pilot format 1. Intro", "Pilot format 2. The story"]
    );
    let counts = sqlx::query!(
        r#"SELECT (SELECT count(*) FROM milestone_templates WHERE video_template_id = $1) AS "m!",
                  (SELECT count(*) FROM video_template_kits WHERE video_template_id = $1) AS "k!",
                  (SELECT count(*) FROM video_template_assets
                    WHERE video_template_id = $1 AND asset_id = $2) AS "a!",
                  (SELECT count(*) FROM segment_template_assets x
                     JOIN video_template_segments r ON r.segment_template_id = x.segment_template_id
                    WHERE r.video_template_id = $1) AS "sa!",
                  (SELECT array_agg(channel_id) FROM publication_templates
                    WHERE video_template_id = $1) AS "channels!: Vec<Uuid>""#,
        template,
        s.asset
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((counts.m, counts.k, counts.a, counts.sa), (1, 1, 1, 1));
    // The follower was skipped on the video, so the template leaves it out.
    assert_eq!(counts.channels, vec![s.primary]);

    // The same name again is refused in words.
    let page = submit(
        &mut author,
        &video_uri,
        &format!("{video_uri}/save-as-template"),
        &[("name", "Pilot format")],
    )
    .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page
        .body
        .contains("That calendar already has a video template with that name."));
    let _ = s.kit_list;
}

#[sqlx::test]
async fn the_wizard_previews_the_dates_then_creates_the_series_and_its_slots(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let s = setup(&mut tx).await;
    let series_template = sqlx::query_scalar!(
        "INSERT INTO series_templates (calendar_id, name, video_template_id, default_slots, description)
         VALUES ($1, 'Season', $2, 3, 'A new season') RETURNING pkid",
        s.calendar,
        s.template
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut browser = person(&pool, "wiz", s.calendar, &["series", "videos", "templates"]).await;
    let page = browser.get("/series/wizard").await;
    assert_eq!(page.status, StatusCode::OK);
    let csrf = page.csrf_token();
    let fields = [
        ("csrf_token", csrf.as_str()),
        ("series_template_id", &series_template.to_string()),
        ("primary_channel_id", &s.primary.to_string()),
        ("title", "Season two"),
        ("video_template_id", ""),
        ("cycle", "7 days"),
        ("release_times", "2026-10-27 10:00\n2026-10-22 10:00"),
        ("slots", ""),
        ("description", ""),
    ];
    let page = browser.post("/series/wizard", &fields).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    // Thursday, Tuesday, Thursday at 10:00 Toronto, the third after the clocks change.
    assert!(page.body.contains("2026-10-22 10:00"));
    assert!(page.body.contains("2026-10-27 10:00"));
    assert!(page.body.contains("2026-10-29 10:00"));
    assert!(!page.body.contains("2026-11-03 10:00"));
    assert!(page.body.contains("Create the series and 3 slots"));
    let none =
        sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM series WHERE title = 'Season two'"#)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(none, 0, "a preview writes nothing");

    let mut confirm = fields.to_vec();
    confirm.push(("confirm", "yes"));
    let page = browser.post("/series/wizard", &confirm).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let series = id_from(page.location.as_deref().unwrap());
    let description = sqlx::query_scalar!("SELECT description FROM series WHERE pkid = $1", series)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(description, "A new season");
    let videos = sqlx::query!(
        r#"SELECT pkid, working_title FROM videos WHERE series_id = $1 ORDER BY release_local"#,
        series
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let titles: Vec<&str> = videos.iter().map(|v| v.working_title.as_str()).collect();
    assert_eq!(titles, ["Episode 1", "Episode 2", "Episode 3"]);
    let (segments, ..) = contents(&pool, videos[2].pkid).await;
    assert_eq!(segments, ["1. Intro", "2. The story"]);

    // The series page shows the cadence and offers more slots, which follow the last one.
    let series_uri = format!("/series/{series}");
    let page = browser.get(&series_uri).await;
    assert!(page.body.contains("1 day 10:00:00"));
    let page = submit(
        &mut browser,
        &series_uri,
        &format!("{series_uri}/slots"),
        &[
            ("how_many", "2"),
            ("video_template_id", &s.template.to_string()),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let clocks = sqlx::query_scalar!(
        r#"SELECT to_char(release_local, 'YYYY-MM-DD HH24:MI') AS "c!" FROM videos
            WHERE series_id = $1 ORDER BY release_local"#,
        series
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(clocks.len(), 5);
    assert!(clocks[3].as_str() > "2026-10-29 10:00");
}

#[sqlx::test]
async fn the_wizard_explains_a_bad_cadence_and_needs_its_screens(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let s = setup(&mut tx).await;
    tx.commit().await.unwrap();
    let mut browser = person(&pool, "wiz", s.calendar, &["series", "videos", "templates"]).await;
    let csrf = browser.get("/series/wizard").await.csrf_token();
    let channel = s.primary.to_string();
    let template = s.template.to_string();
    let mut fields = vec![
        ("csrf_token", csrf.as_str()),
        ("primary_channel_id", channel.as_str()),
        ("title", "Monthly"),
        ("video_template_id", template.as_str()),
        ("cycle", "1 month"),
        ("release_times", "2026-10-30 10:00"),
        ("slots", "3"),
    ];
    let page = browser.post("/series/wizard", &fields).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("days 1 to 28"));

    fields[5].1 = "next Tuesday";
    let page = browser.post("/series/wizard", &fields).await;
    assert!(page.body.contains("YYYY-MM-DD HH:MM"));

    // Without the Templates screen there is no template to pick.
    let mut other = person(&pool, "no_t", s.calendar, &["series", "videos"]).await;
    let csrf = other.get("/series/wizard").await.csrf_token();
    let page = other
        .post(
            "/series/wizard",
            &[
                ("csrf_token", &csrf),
                ("primary_channel_id", &s.primary.to_string()),
                ("title", "Sneaky"),
                ("video_template_id", &s.template.to_string()),
                ("cycle", "7 days"),
                ("release_times", "2026-10-27 10:00"),
                ("slots", "3"),
                ("confirm", "yes"),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Pick one from the list."));
    let made = sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM series WHERE title = 'Sneaky'"#)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(made, 0);

    // Videos alone can't open the wizard.
    let mut viewer = person(&pool, "vi", s.calendar, &["videos"]).await;
    assert_eq!(
        viewer.get("/series/wizard").await.status,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test]
async fn a_library_segment_drops_into_a_video_at_the_end(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let s = setup(&mut tx).await;
    let video = add_video(&mut tx, s.series, "Pilot", "2027-03-02 10:00").await;
    let sponsor =
        add_segment_template(&mut tx, s.calendar, "Sponsor read", "Thanks to", "sponsor").await;
    tx.commit().await.unwrap();
    let mut browser = person(&pool, "sam", s.calendar, &["templates", "segments"]).await;
    let uri = format!("/segment-templates/{sponsor}");
    for _ in 0..2 {
        let page = submit(
            &mut browser,
            &uri,
            &format!("{uri}/add-to-video"),
            &[("video_id", &video.to_string())],
        )
        .await;
        assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    }
    let (segments, ..) = contents(&pool, video).await;
    assert_eq!(segments, ["1. Thanks to", "2. Thanks to"]);
}

#[sqlx::test]
async fn moving_the_rest_of_the_run_needs_videos_modify(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let s = setup(&mut tx).await;
    let first = add_video(&mut tx, s.series, "One", "2027-03-02 10:00").await;
    let second = add_video(&mut tx, s.series, "Two", "2027-03-09 10:00").await;
    tx.commit().await.unwrap();
    let mut browser = person(&pool, "ray", s.calendar, &["videos"]).await;
    let uri = format!("/videos/{second}");
    let page = submit(
        &mut browser,
        &uri,
        &format!("{uri}/shift-later"),
        &[("by", "soon")],
    )
    .await;
    assert!(page.body.contains("Give a length of time"));
    let page = submit(
        &mut browser,
        &uri,
        &format!("{uri}/shift-later"),
        &[("by", "7 days")],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let clocks = sqlx::query_scalar!(
        r#"SELECT to_char(release_local, 'YYYY-MM-DD HH24:MI') AS "c!" FROM videos
            WHERE pkid = ANY($1) ORDER BY working_title"#,
        &[first, second][..]
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(clocks, ["2027-03-02 10:00", "2027-03-16 10:00"]);
}

#[sqlx::test]
async fn template_parts_stay_on_their_calendar(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let s = setup(&mut tx).await;
    let other = add_calendar(&mut tx, "Other").await;
    let foreign_asset = add_asset(&mut tx, other, "Not ours", "graphic").await;
    let refused = sqlx::query!(
        "INSERT INTO video_template_assets (calendar_id, video_template_id, asset_id)
         VALUES ($1, $2, $3)",
        s.calendar,
        s.template,
        foreign_asset
    )
    .execute(&mut *tx)
    .await;
    assert!(refusal(refused).contains("video_template_assets_asset_on_calendar"));
}
