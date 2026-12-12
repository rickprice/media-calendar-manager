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
    let primary = add_channel(conn, calendar, "YouTube", "0", None)
        .await
        .unwrap();
    let follower = add_channel(conn, calendar, "Facebook", "0", Some((primary, "1 day")))
        .await
        .unwrap();
    let series = add_series(conn, primary, "Weekly", "America/Toronto")
        .await
        .unwrap();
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
        "INSERT INTO segment_template_assets (calendar_id, segment_template_id, asset_id, needed_before,
                                              position)
         VALUES ($1, $2, $3, '3 days', 1)",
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
    let other_primary = add_channel(&mut tx, other, "Other YT", "0", None)
        .await
        .unwrap();
    let other_series = add_series(&mut tx, other_primary, "Elsewhere", "America/Toronto")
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
    let roundup = add_video_template(&mut tx, s.calendar, "Roundup").await;
    tx.commit().await.unwrap();
    let mut browser = person(&pool, "wiz", s.calendar, &["series", "videos", "templates"]).await;
    let page = browser.get("/series/wizard").await;
    assert_eq!(page.status, StatusCode::OK);
    let csrf = page.csrf_token();
    let toronto = zone_id(&pool, "America/Toronto").await;
    let roundup = roundup.to_string();
    let fields = [
        ("csrf_token", csrf.as_str()),
        ("series_template_id", &series_template.to_string()),
        ("primary_channel_id", &s.primary.to_string()),
        ("title", "Season two"),
        ("time_zone_id", toronto.as_str()),
        ("starts_at", "2030-10-24T00:00"),
        ("ends_at", ""),
        ("rule_1", "every Tuesday at 10am"),
        ("template_1", ""),
        ("rule_2", "Thursdays at 10:00"),
        ("template_2", roundup.as_str()),
        ("rule_3", ""),
        ("template_3", ""),
        ("slots", ""),
        ("description", ""),
    ];
    let page = browser.post("/series/wizard", &fields).await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    // The rules said back, then Thursday, Tuesday, Thursday at 10:00 Toronto.
    assert!(
        page.body
            .contains("Every Tuesday at 10:00, from Weekly episode"),
        "{}",
        page.body
    );
    assert!(page.body.contains("Every Thursday at 10:00, from Roundup"));
    assert!(page.body.contains("2030-10-24 10:00"));
    assert!(page.body.contains("2030-10-29 10:00"));
    assert!(page.body.contains("2030-10-31 10:00"));
    assert!(!page.body.contains("2030-11-05 10:00"));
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
        r#"SELECT v.pkid, v.working_title FROM videos v WHERE v.series_id = $1
            ORDER BY v.release_local"#,
        series
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let titles: Vec<&str> = videos.iter().map(|v| v.working_title.as_str()).collect();
    assert_eq!(titles, ["Episode 1", "Episode 2", "Episode 3"]);
    // The Tuesday came from the series template's video template, with its rundown.
    let (segments, ..) = contents(&pool, videos[1].pkid).await;
    assert_eq!(segments, ["1. Intro", "2. The story"]);

    // The series page shows the rules and offers more slots, which follow the last one.
    let series_uri = format!("/series/{series}");
    let page = browser.get(&series_uri).await;
    assert!(page.body.contains("Every Thursday at 10:00"));
    assert!(page.body.contains("Typed as: Thursdays at 10:00"));
    let page = submit(
        &mut browser,
        &series_uri,
        &format!("{series_uri}/slots"),
        &[("how_many", "2")],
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
    assert_eq!(
        clocks,
        [
            "2030-10-24 10:00",
            "2030-10-29 10:00",
            "2030-10-31 10:00",
            "2030-11-05 10:00",
            "2030-11-07 10:00"
        ]
    );

    // Another rule from the page, then retiring it.
    let page = submit(
        &mut browser,
        &series_uri,
        &format!("{series_uri}/cadences"),
        &[
            ("rule", "the last Friday of the month at 6pm"),
            ("video_template_id", &roundup),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let page = browser.get(&series_uri).await;
    assert!(
        page.body
            .contains("The last Friday of every month at 18:00"),
        "{}",
        page.body
    );
    let last = sqlx::query_scalar!(
        "SELECT pkid FROM cadences WHERE series_id = $1 AND frequency = 'monthly'",
        series
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let page = submit(
        &mut browser,
        &series_uri,
        &format!("{series_uri}/cadences/{last}/archive"),
        &[],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let live = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM cadences WHERE series_id = $1 AND archived_at IS NULL"#,
        series
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live, 2);
}

#[sqlx::test]
async fn the_wizard_lays_out_every_episode_up_to_the_series_end(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let s = setup(&mut tx).await;
    tx.commit().await.unwrap();
    let mut browser = person(&pool, "wiz", s.calendar, &["series", "videos", "templates"]).await;
    let csrf = browser.get("/series/wizard").await.csrf_token();
    let london = zone_id(&pool, "Europe/London").await;
    let channel = s.primary.to_string();
    let template = s.template.to_string();
    let fields = [
        ("csrf_token", csrf.as_str()),
        ("primary_channel_id", channel.as_str()),
        ("title", "Quarterly"),
        ("time_zone_id", london.as_str()),
        ("starts_at", "2031-01-01T00:00"),
        ("ends_at", "2031-03-31T23:59"),
        ("rule_1", "the 1st and 15th of every month at 8:30"),
        ("template_1", template.as_str()),
        ("confirm", "yes"),
    ];
    let page = browser.post("/series/wizard", &fields).await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let series = id_from(page.location.as_deref().unwrap());
    let made = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM videos WHERE series_id = $1"#,
        series
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(made, 6);
    let page = browser.get(&format!("/series/{series}")).await;
    assert!(
        page.body.contains("plan <strong>6</strong> episodes"),
        "{}",
        page.body
    );
    assert!(page.body.contains("Europe/London"));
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
    let toronto = zone_id(&pool, "America/Toronto").await;
    let mut fields = vec![
        ("csrf_token", csrf.as_str()),
        ("primary_channel_id", channel.as_str()),
        ("title", "Monthly"),
        ("time_zone_id", toronto.as_str()),
        ("starts_at", "2030-01-01T00:00"),
        ("rule_1", "every Tuesday"),
        ("template_1", template.as_str()),
        ("slots", "3"),
    ];
    let page = browser.post("/series/wizard", &fields).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Cadence 1:"), "{}", page.body);
    assert!(page.body.contains("time"), "{}", page.body);

    fields[5].1 = "whenever we feel like it at 10:00";
    let page = browser.post("/series/wizard", &fields).await;
    assert!(page.body.contains("Cadence 1:"), "{}", page.body);

    // No slots and no end: the wizard can't tell how many to lay out.
    fields[5].1 = "every Tuesday at 10:00";
    fields[7].1 = "";
    let page = browser.post("/series/wizard", &fields).await;
    assert!(
        page.body.contains("or give the series an end"),
        "{}",
        page.body
    );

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
                ("time_zone_id", &toronto),
                ("starts_at", "2030-01-01T00:00"),
                ("rule_1", "every Tuesday at 10:00"),
                ("template_1", &s.template.to_string()),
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

/// A time zone's id, as a form sends it.
async fn zone_id(pool: &PgPool, code: &str) -> String {
    sqlx::query_scalar!(
        r#"SELECT pkid::text AS "id!" FROM time_zones WHERE code = $1"#,
        code
    )
    .fetch_one(pool)
    .await
    .unwrap()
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
async fn an_episode_moves_into_another_slot_from_the_series_page(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let s = setup(&mut tx).await;
    let one = add_video(&mut tx, s.series, "One", "2030-03-05 10:00").await;
    let two = add_video(&mut tx, s.series, "Two", "2030-03-12 10:00").await;
    let three = add_video(&mut tx, s.series, "Three", "2030-03-19 10:00").await;
    tx.commit().await.unwrap();
    let series_uri = format!("/series/{}", s.series);
    let mut viewer = person_viewing(&pool, "vic", s.calendar).await;
    let page = viewer.get(&series_uri).await;
    assert!(!page.body.contains("move-to-slot"), "{}", page.body);
    let page = submit(
        &mut viewer,
        &series_uri,
        &format!("/videos/{three}/move-to-slot"),
        &[("target", &one.to_string())],
    )
    .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    let mut planner = person(&pool, "pat", s.calendar, &["series", "videos"]).await;
    let page = planner.get(&series_uri).await;
    assert!(page.body.contains("Move an episode to another slot"));
    assert!(page.body.contains(&format!("/videos/{three}/move-to-slot")));
    let page = submit(
        &mut planner,
        &series_uri,
        "/videos/move-to-slot",
        &[
            ("video_id", &three.to_string()),
            ("target", &one.to_string()),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    // The Later button beside One trades it with Two.
    let page = submit(
        &mut planner,
        &series_uri,
        &format!("/videos/{one}/move-to-slot"),
        &[("target", &two.to_string())],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let order = sqlx::query_scalar!(
        r#"SELECT working_title || ' ' || to_char(release_local, 'MM-DD') AS "t!" FROM videos
            WHERE series_id = $1 ORDER BY release_local"#,
        s.series
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(order, ["Three 03-05", "Two 03-12", "One 03-19"]);
    let audited = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM audit_events
            WHERE action = 'videos.update' AND object_id = ANY($1)"#,
        &[one, two, three][..]
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(audited >= 5, "{audited}");
}

/// Someone who may see series and videos on `calendar` but change nothing.
async fn person_viewing(pool: &PgPool, login: &str, calendar: Uuid) -> Browser {
    let mut tx = audit_tx(pool).await;
    let user = add_user(&mut tx, login).await;
    grant_on_calendar(&mut tx, user, calendar, &["series", "videos"], false).await;
    tx.commit().await.unwrap();
    let mut browser = Browser::new(pool).await;
    browser.sign_in(login, GOOD_PASSWORD).await;
    browser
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
