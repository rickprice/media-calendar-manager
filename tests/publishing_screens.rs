//! Stage 5's screens through the router: assets and where they are used, publications (which a
//! channel grant opens on its own), and clearances with the publish check shown in words.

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
    let tail = location.rsplit('/').next().unwrap();
    Uuid::parse_str(tail.split('?').next().unwrap()).unwrap()
}

/// A role with `screens` (all four permissions each), granted to a new group holding `user_id`
/// on one channel.
async fn grant_on_channel(
    conn: &mut PgConnection,
    user_id: Uuid,
    channel_id: Uuid,
    screens: &[&str],
) {
    let group = sqlx::query_scalar!(
        "INSERT INTO groups (name) VALUES ('Group ' || gen_random_uuid()) RETURNING pkid"
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let role = sqlx::query_scalar!(
        "INSERT INTO roles (name) VALUES ('Role ' || gen_random_uuid()) RETURNING pkid"
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let screens: Vec<String> = screens.iter().map(|s| s.to_string()).collect();
    sqlx::query!(
        "INSERT INTO role_permissions (role_id, screen_id, can_insert, can_modify, can_delete)
         SELECT $1, pkid, TRUE, TRUE, TRUE FROM screens WHERE code = ANY($2)",
        role,
        &screens
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO group_members (group_id, user_id, starts_at, employment)
         SELECT $1, pkid, started_at, employment FROM users WHERE pkid = $2",
        group,
        user_id
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    sqlx::query!(
        "INSERT INTO channel_grants (calendar_id, channel_id, group_id, role_id, starts_at)
         SELECT calendar_id, pkid, $2, $3, now() - interval '1 day' FROM channels WHERE pkid = $1",
        channel_id,
        group,
        role
    )
    .execute(&mut *conn)
    .await
    .unwrap();
}

/// Two calendars: Main with a primary and a follower, and Other with one primary. One video
/// on each.
struct World {
    main: Uuid,
    youtube: Uuid,
    facebook: Uuid,
    video: Uuid,
    other_video: Uuid,
}

async fn world(pool: &PgPool) -> World {
    let mut tx = audit_tx(pool).await;
    let main = add_calendar(&mut tx, "Main").await;
    let youtube = add_channel(&mut tx, main, "YouTube", "1 day", None)
        .await
        .unwrap();
    let facebook = add_channel(&mut tx, main, "Facebook", "0", Some((youtube, "1 day")))
        .await
        .unwrap();
    let series = add_series(&mut tx, youtube, "Weekly", "UTC").await.unwrap();
    let video = add_video(&mut tx, series, "Main episode", "2099-06-10 10:00").await;
    let other = add_calendar(&mut tx, "Other").await;
    let other_channel = add_channel(&mut tx, other, "Other YouTube", "0", None)
        .await
        .unwrap();
    let other_series = add_series(&mut tx, other_channel, "Theirs", "UTC")
        .await
        .unwrap();
    let other_video = add_video(&mut tx, other_series, "Other episode", "2099-06-10 10:00").await;
    tx.commit().await.unwrap();
    World {
        main,
        youtube,
        facebook,
        video,
        other_video,
    }
}

async fn state_of(pool: &PgPool, table: &str, id: Uuid) -> String {
    let sql = format!(
        "SELECT ws.code FROM {table} t JOIN workflow_states ws ON ws.pkid = t.state_id WHERE t.pkid = $1"
    );
    sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The step button's target state on a page, by its label.
fn step_to(page: &Page, label: &str) -> String {
    let at = page
        .body
        .find(&format!(">{label}</button>"))
        .unwrap_or_else(|| panic!("no {label} step on the page"));
    let marker = r#"name="to_state_id" value=""#;
    let start = page.body[..at].rfind(marker).unwrap() + marker.len();
    let end = start + page.body[start..].find('"').unwrap();
    page.body[start..end].to_string()
}

#[sqlx::test]
async fn a_calendar_team_keeps_its_asset_library_and_sees_where_each_is_used(pool: PgPool) {
    let w = world(&pool).await;
    let (user, mut browser) = plain_browser(&pool, "dana").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(&mut tx, user, w.main, &["videos", "assets"], true).await;
    let third = add_calendar(&mut tx, "Third").await;
    let theirs = add_asset(&mut tx, third, "Their logo", "graphic").await;
    tx.commit().await.unwrap();
    let graphic: String = sqlx::query_scalar!(
        r#"SELECT pkid::text AS "pkid!" FROM asset_kinds WHERE code = 'thumbnail'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    // Another calendar isn't offered.
    let other: Uuid = sqlx::query_scalar!("SELECT pkid FROM calendars WHERE name = 'Other'")
        .fetch_one(&pool)
        .await
        .unwrap();
    let page = browser.get("/assets/new").await;
    assert!(page.body.contains(&w.main.to_string()));
    assert!(!page.body.contains(&other.to_string()));
    let main = w.main.to_string();
    let page = submit(
        &mut browser,
        "/assets/new",
        "/assets",
        &[
            ("calendar_id", &main),
            ("kind_id", &graphic),
            ("name", "Episode thumbnail"),
            ("license_terms", "Web only"),
        ],
    )
    .await;
    // Terms without a source, in words.
    assert!(
        page.body
            .contains("Licence terms and an expiry need the source"),
        "{}",
        page.body
    );
    let page = submit(
        &mut browser,
        "/assets/new",
        "/assets",
        &[
            ("calendar_id", &main),
            ("kind_id", &graphic),
            ("name", "Episode thumbnail"),
            ("location", "https://drive.example/thumb.png"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let asset = id_from(page.location.as_deref().unwrap());

    // Use it in the video, two days before the finish.
    let page = submit(
        &mut browser,
        "/video-assets/new",
        "/video-assets",
        &[
            ("video_id", &w.video.to_string()),
            ("asset_id", &asset.to_string()),
            ("needed_before", "2 days"),
            ("notes", "YouTube only"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);

    // Where used: the video, needed two days before its finish (the 9th, a day's upload lead).
    let page = browser.get(&format!("/assets/{asset}")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Where used"));
    assert!(page.body.contains("Main episode"));
    assert!(page.body.contains("2099-06-07 10:00"), "{}", page.body);
    // The video's page lists the asset as waiting.
    let page = browser.get(&format!("/videos/{}", w.video)).await;
    assert!(page.body.contains("Episode thumbnail"));

    // Step it along: Needed, then Ready.
    let page = browser.get(&format!("/assets/{asset}")).await;
    let ready = step_to(&page, "Already have it");
    let csrf = page.csrf_token();
    let page = browser
        .post(
            &format!("/assets/{asset}/step"),
            &[("csrf_token", &csrf), ("to_state_id", &ready)],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(state_of(&pool, "assets", asset).await, "ready");

    // Another calendar's asset: not listed, not opened.
    let page = browser.get("/assets").await;
    assert!(page.body.contains("Episode thumbnail"));
    assert!(!page.body.contains("Their logo"));
    let page = browser.get(&format!("/assets/{theirs}")).await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn a_new_video_on_the_videos_screen_gets_a_draft_on_each_channel(pool: PgPool) {
    let w = world(&pool).await;
    let (user, mut browser) = plain_browser(&pool, "erin").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(&mut tx, user, w.main, &["videos", "publications"], true).await;
    tx.commit().await.unwrap();
    let series: String = sqlx::query_scalar!(
        r#"SELECT pkid::text AS "pkid!" FROM series WHERE calendar_id = $1"#,
        w.main
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let format: String = sqlx::query_scalar!(
        r#"SELECT pkid::text AS "pkid!" FROM video_formats WHERE code = 'short'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let page = submit(
        &mut browser,
        "/videos/new",
        "/videos",
        &[
            ("series_id", &series),
            ("working_title", "Brand new"),
            ("release_local", "2099-07-01T09:00"),
            ("format_id", &format),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let video = id_from(page.location.as_deref().unwrap());
    let channels = sqlx::query_scalar!(
        r#"SELECT channel AS "channel!" FROM publication_times WHERE video_id = $1 ORDER BY channel"#,
        video
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(channels, vec!["Facebook", "YouTube"]);
    let page = browser.get(&format!("/videos/{video}")).await;
    assert!(page.body.contains("/publications/"), "{}", page.body);
    assert!(page.body.contains("Draft"));
}

#[sqlx::test]
async fn a_channel_grant_opens_that_channels_publications_only(pool: PgPool) {
    let w = world(&pool).await;
    let (user, mut browser) = plain_browser(&pool, "fay").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_channel(&mut tx, user, w.facebook, &["publications"]).await;
    let on_facebook = publication(&mut tx, w.video, w.facebook).await;
    let on_youtube = publication(&mut tx, w.video, w.youtube).await;
    tx.commit().await.unwrap();

    // The list holds Facebook's publication and nothing else.
    let page = browser.get("/publications").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains(&format!("/publications/{on_facebook}")));
    assert!(!page.body.contains(&format!("/publications/{on_youtube}")));
    assert!(!page.body.contains("Other episode"));
    // Its page opens, with the video's title, but the video itself does not.
    let page = browser.get(&format!("/publications/{on_facebook}")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Main episode on Facebook"));
    assert!(!page.body.contains(&format!("/videos/{}", w.video)));
    assert_eq!(
        browser.get(&format!("/videos/{}", w.video)).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        browser
            .get(&format!("/publications/{on_youtube}"))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let other = {
        let mut conn = pool.acquire().await.unwrap();
        let channel = sqlx::query_scalar!(
            "SELECT channel_id FROM publications WHERE video_id = $1",
            w.other_video
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        publication(&mut conn, w.other_video, channel).await
    };
    assert_eq!(
        browser.get(&format!("/publications/{other}")).await.status,
        StatusCode::FORBIDDEN
    );

    // It can change Facebook's title and tags, not the video or channel.
    let page = browser.get(&format!("/publications/{on_facebook}")).await;
    let csrf = page.csrf_token();
    let unlisted: String = sqlx::query_scalar!(
        r#"SELECT pkid::text AS "pkid!" FROM visibilities WHERE code = 'unlisted'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let page = browser
        .post(
            &format!("/publications/{on_facebook}"),
            &[
                ("csrf_token", &csrf),
                ("video_id", &w.video.to_string()),
                ("channel_id", &w.facebook.to_string()),
                ("visibility_id", &unlisted),
                ("title", "Watch this first"),
                ("tags", "cooking,  weekly , ,shorts"),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let row = sqlx::query!(
        "SELECT title, tags, channel_id FROM publications WHERE pkid = $1",
        on_facebook
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(row.title.as_deref(), Some("Watch this first"));
    assert_eq!(row.tags, vec!["cooking", "weekly", "shorts"]);
    assert_eq!(row.channel_id, w.facebook);

    // A change to YouTube's publication is refused.
    let page = browser
        .post(
            &format!("/publications/{on_youtube}"),
            &[
                ("csrf_token", &csrf),
                ("video_id", &w.video.to_string()),
                ("channel_id", &w.youtube.to_string()),
                ("visibility_id", &unlisted),
            ],
        )
        .await;
    assert_eq!(page.status, StatusCode::FORBIDDEN);

    // Uploading it, then going live, records when.
    let page = browser.get(&format!("/publications/{on_facebook}")).await;
    let uploaded = step_to(&page, "Uploaded");
    let page = browser
        .post(
            &format!("/publications/{on_facebook}/step"),
            &[("csrf_token", &csrf), ("to_state_id", &uploaded)],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let page = browser.get(&format!("/publications/{on_facebook}")).await;
    let live = step_to(&page, "Went live");
    browser
        .post(
            &format!("/publications/{on_facebook}/step"),
            &[("csrf_token", &csrf), ("to_state_id", &live)],
        )
        .await;
    let published = sqlx::query_scalar!(
        "SELECT published_at FROM publications WHERE pkid = $1",
        on_facebook
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(published.is_some());
    assert_eq!(
        state_of(&pool, "publications", on_facebook).await,
        "published"
    );
}

#[sqlx::test]
async fn a_missing_clearance_holds_up_uploading_until_it_is_filed(pool: PgPool) {
    let w = world(&pool).await;
    let (user, mut browser) = plain_browser(&pool, "gus").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(
        &mut tx,
        user,
        w.main,
        &["videos", "publications", "releases"],
        true,
    )
    .await;
    grant_company_wide(&mut tx, user, &["locations"]).await;
    let on_youtube = publication(&mut tx, w.video, w.youtube).await;
    tx.commit().await.unwrap();
    let location: String = sqlx::query_scalar!(
        r#"SELECT pkid::text AS "pkid!" FROM clearance_kinds WHERE code = 'location'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    // A location release needs its location.
    let page = submit(
        &mut browser,
        "/clearance-needs/new",
        "/clearance-needs",
        &[
            ("video_id", &w.video.to_string()),
            ("kind_id", &location),
            ("name", "Cafe on King St"),
        ],
    )
    .await;
    assert!(
        page.body.contains("A location release needs its location"),
        "{}",
        page.body
    );
    let mut tx = audit_tx(&pool).await;
    let cafe: Uuid = sqlx::query_scalar!(
        "INSERT INTO locations (name) VALUES ('Cafe on King St') RETURNING pkid"
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let page = submit(
        &mut browser,
        "/clearance-needs/new",
        "/clearance-needs",
        &[
            ("video_id", &w.video.to_string()),
            ("kind_id", &location),
            ("location_id", &cafe.to_string()),
            ("name", "Cafe on King St"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let need = id_from(page.location.as_deref().unwrap());
    let page = browser.get(&format!("/clearance-needs/{need}")).await;
    assert!(
        page.body.contains("Missing: nothing signed yet"),
        "{}",
        page.body
    );
    let page = browser.get(&format!("/videos/{}", w.video)).await;
    assert!(page.body.contains("Cafe on King St"));
    assert!(page.body.contains("<strong>Missing</strong>"));

    // Uploading is refused, in words, on the publication's page.
    let page = browser.get(&format!("/publications/{on_youtube}")).await;
    let uploaded = step_to(&page, "Uploaded");
    let csrf = page.csrf_token();
    let page = browser
        .post(
            &format!("/publications/{on_youtube}/step"),
            &[("csrf_token", &csrf), ("to_state_id", &uploaded)],
        )
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(
        page.body
            .contains("a release this video needs is missing or expired"),
        "{}",
        page.body
    );
    assert_eq!(state_of(&pool, "publications", on_youtube).await, "planned");

    // File the place's signed release; an expiry before signing is refused in words first.
    let fields = |expires: &'static str| {
        vec![
            ("location_id", cafe.to_string()),
            ("holder", "Cafe owner".to_string()),
            ("covers", "Filming inside, for this episode.".to_string()),
            ("file_url", "https://drive.example/cafe.pdf".to_string()),
            ("signed_at", "2026-11-01T12:00".to_string()),
            ("expires_at", expires.to_string()),
        ]
    };
    let bad = fields("2026-10-01T12:00");
    let bad: Vec<(&str, &str)> = bad.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let page = submit(
        &mut browser,
        "/location-releases/new",
        "/location-releases",
        &bad,
    )
    .await;
    assert!(
        page.body.contains("A release expires after it is signed."),
        "{}",
        page.body
    );
    let good = fields("");
    let good: Vec<(&str, &str)> = good.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let page = submit(
        &mut browser,
        "/location-releases/new",
        "/location-releases",
        &good,
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let page = browser.get(&format!("/clearance-needs/{need}")).await;
    assert!(page.body.contains("In hand"), "{}", page.body);

    // Now it uploads.
    let page = browser
        .post(
            &format!("/publications/{on_youtube}/step"),
            &[("csrf_token", &csrf), ("to_state_id", &uploaded)],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    assert_eq!(
        state_of(&pool, "publications", on_youtube).await,
        "scheduled"
    );
}

#[sqlx::test]
async fn problem_rows_need_their_own_screen(pool: PgPool) {
    let mut tx = audit_tx(&pool).await;
    let main = add_calendar(&mut tx, "Main").await;
    let channel = add_channel(&mut tx, main, "YouTube", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Weekly", "UTC").await.unwrap();
    let video = add_video(&mut tx, series, "Overdue", "2020-01-01 10:00").await;
    add_clearance_need(&mut tx, video, "Cafe", "location").await;
    tx.commit().await.unwrap();

    let (videos_only, mut browser) = plain_browser(&pool, "hal").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(&mut tx, videos_only, main, &["videos"], false).await;
    tx.commit().await.unwrap();
    let page = browser.get("/problems").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.body.contains("Release missing"));
    assert!(!page.body.contains("Not uploaded"));

    let (both, mut browser) = plain_browser(&pool, "ivy").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(
        &mut tx,
        both,
        main,
        &["videos", "releases", "publications"],
        false,
    )
    .await;
    tx.commit().await.unwrap();
    let page = browser.get("/problems").await;
    assert!(page.body.contains("Release missing"), "{}", page.body);
    assert!(page.body.contains("Not uploaded"));
}

#[sqlx::test]
async fn a_new_segment_asset_goes_last_unless_given_a_place(pool: PgPool) {
    let (_, mut admin) = admin_browser(&pool, "ann").await;
    let mut tx = audit_tx(&pool).await;
    let calendar = add_calendar(&mut tx, "Main").await;
    let channel = add_channel(&mut tx, calendar, "Main YouTube", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, channel, "Weekly", "UTC").await.unwrap();
    let video = add_video(&mut tx, series, "Ep", "2099-06-10 10:00").await;
    let assets = [
        add_asset(&mut tx, calendar, "Church outside", "b_roll").await,
        add_asset(&mut tx, calendar, "Candles", "b_roll").await,
        add_asset(&mut tx, calendar, "Choir", "b_roll").await,
    ];
    let segment = sqlx::query_scalar!(
        "INSERT INTO segments (calendar_id, video_id, position, kind_id, title, workflow_id, state_id)
         SELECT v.calendar_id, v.pkid, 1, (SELECT pkid FROM segment_kinds WHERE code = 'intro'),
                'Intro', w.pkid, u.state_id
           FROM videos v, workflows w
           JOIN workflow_state_usage u ON u.workflow_id = w.pkid AND u.is_initial
          WHERE v.pkid = $1 AND w.kind = 'segment' AND w.is_default
         RETURNING pkid",
        video
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let segment_text = segment.to_string();

    // The form opened for the segment offers the next place.
    let page = admin
        .get(&format!("/segment-assets/new?segment_id={segment}"))
        .await;
    assert!(page.body.contains("Place in the segment"), "{}", page.body);
    assert!(page.body.contains(r#"name="position""#));
    assert!(page.body.contains(r#"value="1""#), "{}", page.body);

    for (asset, place) in [(assets[0], ""), (assets[1], ""), (assets[2], "1")] {
        let page = submit(
            &mut admin,
            "/segment-assets/new",
            "/segment-assets",
            &[
                ("segment_id", &segment_text),
                ("asset_id", &asset.to_string()),
                ("position", place),
                ("needed_before", "0"),
            ],
        )
        .await;
        if place == "1" {
            // Taken, said in words.
            assert!(
                page.body
                    .contains("That segment already has an asset at that place."),
                "{}",
                page.body
            );
        } else {
            assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
        }
    }
    let order: Vec<String> = sqlx::query_scalar!(
        r#"SELECT a.name FROM segment_assets x JOIN assets a ON a.pkid = x.asset_id
            WHERE x.segment_id = $1 AND x.archived_at IS NULL ORDER BY x.position"#,
        segment
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(order, vec!["Church outside", "Candles"]);

    // The segment's page lists them in order, with a way to add another.
    let page = admin.get(&format!("/segments/{segment}")).await;
    assert_eq!(page.status, StatusCode::OK);
    let first = page.body.find("Church outside").unwrap();
    let second = page.body.find("Candles").unwrap();
    assert!(first < second, "{}", page.body);
    assert!(page
        .body
        .contains(&format!("/segment-assets/new?segment_id={segment}")));
}
