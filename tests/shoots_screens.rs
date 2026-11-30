//! Stage 6's screens through the router: appointments on their calendar, booking people one by
//! one or a crew at once (a double booking shown in words), shoot needs on their workflow with
//! the vendor list, talent behind its own screen with releases in the publish check, My
//! appointments, and the new rows on the problems report.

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

/// A role with `screens` (all four permissions each), granted company-wide to a new group
/// holding `user_id`.
async fn grant_company_wide(conn: &mut PgConnection, user_id: Uuid, screens: &[&str]) {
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
        "INSERT INTO company_grants (group_id, role_id, starts_at)
         VALUES ($1, $2, now() - interval '1 day')",
        group,
        role
    )
    .execute(&mut *conn)
    .await
    .unwrap();
}

/// Two calendars with a video each, far in the future.
struct World {
    main: Uuid,
    youtube: Uuid,
    video: Uuid,
    other_video: Uuid,
}

async fn world(pool: &PgPool) -> World {
    let mut tx = audit_tx(pool).await;
    let main = add_calendar(&mut tx, "Main").await;
    let youtube = add_channel(&mut tx, main, "YouTube", "UTC", "0", None)
        .await
        .unwrap();
    let series = add_series(&mut tx, youtube, "Weekly").await.unwrap();
    let video = add_video(&mut tx, series, "Main episode", "2099-06-10 10:00").await;
    let other = add_calendar(&mut tx, "Other").await;
    let other_channel = add_channel(&mut tx, other, "Other YouTube", "UTC", "0", None)
        .await
        .unwrap();
    let other_series = add_series(&mut tx, other_channel, "Theirs").await.unwrap();
    let other_video = add_video(&mut tx, other_series, "Other episode", "2099-06-10 10:00").await;
    tx.commit().await.unwrap();
    World {
        main,
        youtube,
        video,
        other_video,
    }
}

#[sqlx::test]
async fn a_calendar_team_books_shoots_people_and_crews_without_double_booking(pool: PgPool) {
    let w = world(&pool).await;
    let (user, mut browser) = plain_browser(&pool, "dana").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(&mut tx, user, w.main, &["videos", "appointments"], true).await;
    let sam = add_user(&mut tx, "sam").await;
    let kim = add_user(&mut tx, "kim").await;
    let crew = add_crew(&mut tx, "Crew A", &[sam, kim]).await;
    let theirs = add_appointment(
        &mut tx,
        w.other_video,
        "Their shoot",
        "2099-05-01 09:00Z",
        "2099-05-01 12:00Z",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Only their own calendar's videos are offered, and another calendar's shoot stays shut.
    let page = browser.get("/appointments/new").await;
    assert!(page.body.contains(&w.video.to_string()));
    assert!(!page.body.contains(&w.other_video.to_string()));
    assert_eq!(
        browser.get(&format!("/appointments/{theirs}")).await.status,
        StatusCode::FORBIDDEN
    );

    let video = w.video.to_string();
    let page = submit(
        &mut browser,
        "/appointments/new",
        "/appointments",
        &[
            ("video_id", &video),
            ("name", "Shoot with guest"),
            ("starts_at", "2099-05-01T12:00"),
            ("ends_at", "2099-05-01T09:00"),
            ("needed_before", "10 days"),
        ],
    )
    .await;
    assert!(
        page.body.contains("An appointment ends after it starts."),
        "{}",
        page.body
    );
    let page = submit(
        &mut browser,
        "/appointments/new",
        "/appointments",
        &[
            ("video_id", &video),
            ("name", "Shoot with guest"),
            ("starts_at", "2099-05-01T09:00"),
            ("ends_at", "2099-05-01T12:00"),
            ("location", "The park"),
            ("needed_before", "10 days"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let shoot = id_from(page.location.as_deref().unwrap());

    // Book the whole crew in one click.
    let page_uri = format!("/appointments/{shoot}");
    let crew_id = crew.to_string();
    let page = submit(
        &mut browser,
        &page_uri,
        &format!("/appointments/{shoot}/book-crew"),
        &[("crew_id", &crew_id)],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let page = browser.get(&page_uri).await;
    assert!(
        page.body.contains("Sam") && page.body.contains("Kim"),
        "{}",
        page.body
    );

    // A second shoot at an overlapping time can't have Sam: said in words.
    let page = submit(
        &mut browser,
        "/appointments/new",
        "/appointments",
        &[
            ("video_id", &video),
            ("name", "Pickups"),
            ("starts_at", "2099-05-01T11:00"),
            ("ends_at", "2099-05-01T13:00"),
            ("needed_before", "0"),
        ],
    )
    .await;
    let pickups = id_from(page.location.as_deref().unwrap()).to_string();
    let sam_id = sam.to_string();
    let page = submit(
        &mut browser,
        "/appointment-people/new",
        "/appointment-people",
        &[("appointment_id", &pickups), ("user_id", &sam_id)],
    )
    .await;
    assert!(
        page.body
            .contains("That person is already booked somewhere else for some of that time."),
        "{}",
        page.body
    );
    // And booking the crew there is refused as a whole.
    let page = submit(
        &mut browser,
        &format!("/appointments/{pickups}"),
        &format!("/appointments/{pickups}/book-crew"),
        &[("crew_id", &crew_id)],
    )
    .await;
    assert!(
        page.body
            .contains("Someone is already booked somewhere else for some of that time."),
        "{}",
        page.body
    );

    // Sam sees it on My appointments; the shoot itself stays shut to Sam.
    let mut sams = Browser::new(&pool).await;
    sams.sign_in("sam", GOOD_PASSWORD).await;
    let page = sams.get("/my-appointments").await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.body.contains("Shoot with guest"), "{}", page.body);
    assert!(!page.body.contains(&format!("/appointments/{shoot}")));
    // Sam leads the crew, so sees Kim's bookings too.
    assert!(page.body.contains("My crews") && page.body.contains("Kim"));
    // Kim doesn't lead, and sees only their own.
    let mut kims = Browser::new(&pool).await;
    kims.sign_in("kim", GOOD_PASSWORD).await;
    let page = kims.get("/my-appointments").await;
    assert!(page.body.contains("Shoot with guest"));
    assert!(!page.body.contains("My crews"));
    // Dana, who can open the shoot, gets a link (and isn't booked on anything).
    let page = browser.get("/my-appointments").await;
    assert!(page.body.contains("You aren't booked on anything ahead."));
}

#[sqlx::test]
async fn company_wide_lists_need_their_own_screen(pool: PgPool) {
    let w = world(&pool).await;
    let (user, mut browser) = plain_browser(&pool, "dana").await;
    let mut tx = audit_tx(&pool).await;
    // A calendar grant can't open company-wide screens, even if the role lists them.
    grant_on_calendar(
        &mut tx,
        user,
        w.main,
        &["appointments", "talent", "crews"],
        true,
    )
    .await;
    let ana = add_talent(&mut tx, "Ana").await;
    tx.commit().await.unwrap();
    for path in ["/talent", "/crews", "/crew-members", "/rooms", "/vendors"] {
        assert_eq!(
            browser.get(path).await.status,
            StatusCode::FORBIDDEN,
            "{path}"
        );
    }
    // Without the Talent screen, nobody is offered for a booking.
    let page = browser.get("/talent-bookings/new").await;
    assert!(!page.body.contains(&ana.to_string()));

    let mut tx = audit_tx(&pool).await;
    grant_company_wide(&mut tx, user, &["talent", "crews", "resources", "vendors"]).await;
    tx.commit().await.unwrap();
    for path in ["/talent", "/crews", "/crew-members", "/rooms", "/vendors"] {
        assert_eq!(browser.get(path).await.status, StatusCode::OK, "{path}");
    }
    let page = browser.get(&format!("/talent/{ana}")).await;
    assert!(page.body.contains("555-0100"));
    let page = browser.get("/talent-bookings/new").await;
    assert!(page.body.contains(&ana.to_string()));

    // Adding a room and a duplicate name, in words.
    let page = submit(
        &mut browser,
        "/rooms/new",
        "/rooms",
        &[("name", "Studio 2")],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let page = submit(
        &mut browser,
        "/rooms/new",
        "/rooms",
        &[("name", "studio 2")],
    )
    .await;
    assert!(page
        .body
        .contains("There is already a room or studio with that name."));
}

#[sqlx::test]
async fn shoot_needs_step_along_their_workflow_and_typing_a_vendor_adds_it(pool: PgPool) {
    let w = world(&pool).await;
    let (user, mut browser) = plain_browser(&pool, "dana").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(
        &mut tx,
        user,
        w.main,
        &["videos", "appointments", "shoot_needs"],
        true,
    )
    .await;
    let shoot = add_appointment(
        &mut tx,
        w.video,
        "Shoot",
        "2099-05-01 09:00Z",
        "2099-05-01 17:00Z",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let food: String = sqlx::query_scalar!(
        r#"SELECT pkid::text AS "pkid!" FROM workflow_subtypes WHERE kind = 'shoot_need' AND code = 'food'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let rental_workflow: String = sqlx::query_scalar!(
        r#"SELECT pkid::text AS "pkid!" FROM workflows WHERE kind = 'shoot_need' AND name = 'Rental'"#
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let shoot_id = shoot.to_string();

    // Food on the Rental workflow is refused in words.
    let page = submit(
        &mut browser,
        "/shoot-needs/new",
        "/shoot-needs",
        &[
            ("appointment_id", &shoot_id),
            ("need_type", &food),
            ("name", "Crew lunch for 8"),
            ("needed_offset", "4 hours"),
            ("workflow_id", &rental_workflow),
        ],
    )
    .await;
    assert!(
        page.body
            .contains("That workflow isn&#39;t meant for this type of need."),
        "{}",
        page.body
    );
    // Due after the shoot ends, in words.
    let page = submit(
        &mut browser,
        "/shoot-needs/new",
        "/shoot-needs",
        &[
            ("appointment_id", &shoot_id),
            ("need_type", &food),
            ("name", "Crew lunch for 8"),
            ("needed_offset", "9 hours"),
        ],
    )
    .await;
    assert!(
        page.body.contains("A need must be due during the shoot"),
        "{}",
        page.body
    );
    let page = submit(
        &mut browser,
        "/shoot-needs/new",
        "/shoot-needs",
        &[
            ("appointment_id", &shoot_id),
            ("need_type", &food),
            ("name", "Crew lunch for 8"),
            ("needed_offset", "4 hours"),
            ("new_vendor", "Good Eats Catering"),
            ("details", "- [ ] Vegetarian option"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let need = id_from(page.location.as_deref().unwrap());
    let vendors = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM vendors v JOIN shoot_needs n ON n.vendor_id = v.pkid
            WHERE v.name = 'Good Eats Catering' AND n.pkid = $1"#,
        need
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(vendors, 1);

    // On the Food workflow, with its deadlines, and it steps along.
    let page = browser.get(&format!("/shoot-needs/{need}")).await;
    assert!(page.body.contains("Food v1"), "{}", page.body);
    assert!(page.body.contains("2099-04-29 13:00"), "{}", page.body); // order 2 days ahead
    let at = page.body.find(">Ordered or shopping</button>").unwrap();
    let marker = r#"name="to_state_id" value=""#;
    let start = page.body[..at].rfind(marker).unwrap() + marker.len();
    let to = page.body[start..start + 36].to_string();
    let token = page.csrf_token();
    let page = browser
        .post(
            &format!("/shoot-needs/{need}/step"),
            &[("csrf_token", &token), ("to_state_id", &to)],
        )
        .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let state = sqlx::query_scalar!(
        "SELECT ws.code FROM shoot_needs n JOIN workflow_states ws ON ws.pkid = n.state_id
          WHERE n.pkid = $1",
        need
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(state, "arranged");

    // The appointment page lists it.
    let page = browser.get(&format!("/appointments/{shoot}")).await;
    assert!(page.body.contains("Crew lunch for 8"));
}

#[sqlx::test]
async fn a_talent_release_filed_on_the_releases_screen_lets_the_video_go_out(pool: PgPool) {
    let w = world(&pool).await;
    let (user, mut browser) = plain_browser(&pool, "dana").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(
        &mut tx,
        user,
        w.main,
        &["videos", "appointments", "releases", "publications"],
        true,
    )
    .await;
    let shoot = add_appointment(
        &mut tx,
        w.video,
        "Shoot",
        "2099-05-01 09:00Z",
        "2099-05-01 12:00Z",
    )
    .await
    .unwrap();
    let ana = add_talent(&mut tx, "Ana").await;
    let booking = book_talent(&mut tx, shoot, ana).await;
    tx.commit().await.unwrap();

    // The video page lists the release as missing, linked to the booking.
    let page = browser.get(&format!("/videos/{}", w.video)).await;
    assert!(
        page.body.contains(&format!("/talent-bookings/{booking}")),
        "{}",
        page.body
    );
    assert!(page.body.contains("Ana (Guest), Shoot"));
    let page = browser.get(&format!("/talent-bookings/{booking}")).await;
    assert!(
        page.body.contains("Missing: nothing signed yet"),
        "{}",
        page.body
    );

    let booking_id = booking.to_string();
    let page = submit(
        &mut browser,
        "/talent-releases/new",
        "/talent-releases",
        &[
            ("booking_id", &booking_id),
            ("covers", "All media, worldwide, forever."),
            ("file_url", "https://files.example/ana.pdf"),
            ("signed_at", "2099-05-01T12:00"),
            ("expires_at", "2099-04-01T12:00"),
        ],
    )
    .await;
    assert!(
        page.body.contains("A release expires after it is signed."),
        "{}",
        page.body
    );
    let page = submit(
        &mut browser,
        "/talent-releases/new",
        "/talent-releases",
        &[
            ("booking_id", &booking_id),
            ("covers", "All media, worldwide, forever."),
            ("file_url", "https://files.example/ana.pdf"),
            ("signed_at", "2099-05-01T12:00"),
        ],
    )
    .await;
    assert_eq!(page.status, StatusCode::SEE_OTHER, "{}", page.body);
    let page = browser.get(&format!("/talent-bookings/{booking}")).await;
    assert!(page.body.contains("In hand"), "{}", page.body);
    let page = browser.get("/talent-releases").await;
    assert!(page.body.contains("Ana"));

    // Now the publication can be scheduled.
    let mut tx = audit_tx(&pool).await;
    let on_youtube = publication(&mut tx, w.video, w.youtube).await;
    move_to(&mut tx, "publications", on_youtube, "scheduled")
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // Someone without the Releases screen sees the booking, but no release status.
    let (other, mut theirs) = plain_browser(&pool, "eve").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(&mut tx, other, w.main, &["appointments"], false).await;
    tx.commit().await.unwrap();
    let page = theirs.get(&format!("/talent-bookings/{booking}")).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(!page.body.contains("In hand"));
    assert_eq!(
        theirs.get("/talent-releases").await.status,
        StatusCode::FORBIDDEN
    );
}

#[sqlx::test]
async fn late_appointments_show_on_the_problems_report_only_with_the_appointments_screen(
    pool: PgPool,
) {
    let w = world(&pool).await;
    let mut tx = audit_tx(&pool).await;
    // Ends after the finish (the release, with no upload lead).
    add_appointment(
        &mut tx,
        w.video,
        "Too late",
        "2099-06-11 09:00Z",
        "2099-06-11 12:00Z",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let (user, mut browser) = plain_browser(&pool, "dana").await;
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(&mut tx, user, w.main, &["videos"], false).await;
    tx.commit().await.unwrap();
    let page = browser.get("/problems").await;
    assert!(!page.body.contains("Too late"), "{}", page.body);
    let mut tx = audit_tx(&pool).await;
    grant_on_calendar(&mut tx, user, w.main, &["appointments"], false).await;
    tx.commit().await.unwrap();
    let page = browser.get("/problems").await;
    assert!(
        page.body.contains("Too late: ends after it is needed"),
        "{}",
        page.body
    );
    assert!(page.body.contains("Appointment ends too late"));
    // And it shows on the calendar on its day.
    let page = browser.get("/calendar?from=2099-06-11&days=1").await;
    assert!(page.body.contains("Too late"), "{}", page.body);
}
