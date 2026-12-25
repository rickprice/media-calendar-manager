pub mod access;
pub mod admin;
pub mod audit;
pub mod auth;
pub mod bootstrap;
pub mod browser_headers;
pub mod cameras;
pub mod client;
pub mod crud;
pub mod csrf;
pub mod error;
pub mod files;
pub mod folder_files;
pub mod folders;
pub mod found_files;
pub mod frame_rate;
pub mod gear;
pub mod google;
pub mod library;
pub mod markdown;
pub mod models;
pub mod paperwork;
pub mod passkeys;
pub mod password;
pub mod planning;
pub mod project_sync;
pub mod release_forms;
pub mod shoots;
pub mod signed;
pub mod slates;
pub mod standard_folders;
pub mod two_factor;
pub mod tz;
pub mod upgrade;
pub mod uploads;
pub mod workflows;

use askama::Template;
use axum::{response::Redirect, routing::get, Router};
use axum_login::AuthManagerLayerBuilder;
use tower_sessions::{cookie::time::Duration, Expiry, Session, SessionManagerLayer};
use tower_sessions_sqlx_store::PostgresStore;

use crate::{
    auth::{Backend, SignedIn},
    error::{render, AppError},
};

#[derive(Clone)]
pub struct AppState {
    pub pool: sqlx::PgPool,
    /// The Google account calendars sync with; None when the server has no key for one.
    pub google: Option<std::sync::Arc<google::Google>>,
    /// Encrypts everyone's two-factor secrets.
    pub two_factor_key: two_factor::Key,
    /// None when the server has no `PUBLIC_URL`, and offers no passkeys.
    pub passkeys: Option<passkeys::Site>,
}

/// How this server is set up.
#[derive(Clone)]
pub struct Config {
    /// Whether the app itself serves HTTPS. A `Secure` session cookie is dropped by the browser on
    /// a plain HTTP connection, so cookies are `Secure` only then.
    pub tls: bool,
    pub google: Option<std::sync::Arc<google::Google>>,
    pub two_factor_key: two_factor::Key,
    pub passkeys: Option<passkeys::Site>,
    pub trusted_proxies: client::TrustedProxies,
}

#[derive(Template)]
#[template(path = "dashboard.html")]
struct DashboardTemplate {
    display_name: String,
    is_admin: bool,
    can_read_activity: bool,
    can_open_workflows: bool,
    screens: Vec<&'static str>,
    /// Planning pages the person can open: (path, name, what it is).
    planning: Vec<(&'static str, &'static str, &'static str)>,
    csrf_token: String,
}

/// The planning pages, and the screen each needs on at least one calendar.
const PLANNING: [(access::Screen, &str, &str, &str); 51] = [
    (
        access::Screen::Videos,
        "/calendar",
        "Calendar",
        "everything due, day by day",
    ),
    (
        access::Screen::Videos,
        "/problems",
        "Problems",
        "late stages, overdue milestones, assets, uploads, releases, shoots and gear",
    ),
    (
        access::Screen::Series,
        "/series",
        "Series",
        "every video belongs to one",
    ),
    (
        access::Screen::Series,
        "/series/wizard",
        "New series wizard",
        "a new show or season with its cadence and a run of episode slots",
    ),
    (
        access::Screen::Videos,
        "/videos",
        "Videos",
        "releases, stages and finish dates",
    ),
    (
        access::Screen::Segments,
        "/segments",
        "Rundown",
        "each video's segments",
    ),
    (
        access::Screen::Milestones,
        "/milestones",
        "Milestones",
        "points counted back from the finish",
    ),
    (
        access::Screen::Videos,
        "/video-kits",
        "Video kits",
        "the kit lists each video's shoots will need",
    ),
    (
        access::Screen::Templates,
        "/video-templates",
        "Video templates",
        "starting points for new videos: rundown, assets, milestones, kits and publishing",
    ),
    (
        access::Screen::Templates,
        "/segment-templates",
        "Segment library",
        "standard intros, sponsor reads and other reusable segments",
    ),
    (
        access::Screen::Templates,
        "/series-templates",
        "Series templates",
        "starting points for new shows and seasons",
    ),
    (
        access::Screen::Templates,
        "/template-rundown",
        "Template rundowns",
        "the library segments in each video template, in order",
    ),
    (
        access::Screen::Templates,
        "/template-assets",
        "Template assets",
        "assets each video template always uses",
    ),
    (
        access::Screen::Templates,
        "/segment-template-assets",
        "Library segment assets",
        "assets each library segment always uses",
    ),
    (
        access::Screen::Templates,
        "/template-milestones",
        "Template milestones",
        "milestones each video template brings, counted back from the finish",
    ),
    (
        access::Screen::Templates,
        "/template-kits",
        "Template kits",
        "kit lists each video template brings",
    ),
    (
        access::Screen::Templates,
        "/publishing-defaults",
        "Publishing defaults",
        "each video template's channels, visibility, title and tags",
    ),
    (
        access::Screen::Assets,
        "/assets",
        "Assets",
        "the calendar's asset library, and where each is used",
    ),
    (
        access::Screen::FoundFiles,
        "/found-files",
        "Found files",
        "new files on the NAS, to add as assets, match to planned ones or ignore",
    ),
    (
        access::Screen::Assets,
        "/video-assets",
        "Assets used by videos",
        "each video's thumbnails, captions and other assets",
    ),
    (
        access::Screen::Assets,
        "/asset-people",
        "People in footage",
        "who appears in each piece of footage, so videos using it need their release",
    ),
    (
        access::Screen::Assets,
        "/segment-assets",
        "Assets used by segments",
        "the clips and music each segment uses",
    ),
    (
        access::Screen::Publications,
        "/publications",
        "Publishing",
        "each video on each channel: go-live, upload deadline, title and tags",
    ),
    (
        access::Screen::Releases,
        "/clearance-needs",
        "Clearances needed",
        "location releases and content clearances each video needs",
    ),
    (
        access::Screen::Releases,
        "/clearances",
        "Signed clearances",
        "the signed copies, and when they expire",
    ),
    (
        access::Screen::Appointments,
        "/appointments",
        "Appointments",
        "shoots, studio slots and interviews, and who and what each books",
    ),
    (
        access::Screen::CalendarSync,
        google::PATH,
        "Calendar sync",
        "shoots, releases and deadlines on Google Calendar, and what was changed there",
    ),
    (
        access::Screen::Appointments,
        "/appointment-people",
        "People booked",
        "who is booked where; nobody can be in two places at once",
    ),
    (
        access::Screen::Appointments,
        "/appointment-resources",
        "Rooms booked",
        "which rooms and studios each appointment books",
    ),
    (
        access::Screen::Appointments,
        "/talent-bookings",
        "Talent booked",
        "who appears on each shoot, and whether they signed a release",
    ),
    (
        access::Screen::ShootNeeds,
        "/shoot-needs",
        "Shoot needs",
        "food, rentals, permits and the rest, with their deadlines",
    ),
    (
        access::Screen::Talent,
        "/talent-releases",
        "Signed talent releases",
        "company-wide: what each person signed, and when it expires; one covers every video",
    ),
    (
        access::Screen::Locations,
        "/location-releases",
        "Signed location releases",
        "company-wide: what each place's owner signed, and when it expires",
    ),
    (
        access::Screen::Packages,
        "/packages",
        "Packages",
        "gear packed for each appointment: ticked, checked out and back in",
    ),
    (
        access::Screen::Packages,
        "/package-needs",
        "Package needs",
        "what each package should hold, by model",
    ),
    (
        access::Screen::Packages,
        "/packed-items",
        "Packed gear",
        "every tagged piece in a package, and whether it is out or back",
    ),
    (
        access::Screen::Packages,
        "/package-supplies",
        "Packed supplies",
        "batteries, tape and other consumables, counted",
    ),
    (
        access::Screen::Equipment,
        "/equipment",
        "Equipment",
        "company-wide: every tagged piece, its state and where it is kept",
    ),
    (
        access::Screen::Equipment,
        "/equipment-models",
        "Equipment models",
        "company-wide: kinds of gear, such as Sony FX3",
    ),
    (
        access::Screen::Equipment,
        "/storage-locations",
        "Storage locations",
        "company-wide: rooms, shelves and cages gear lives in",
    ),
    (
        access::Screen::Equipment,
        "/equipment-issues",
        "Wear and damage",
        "company-wide: what was found wrong with each piece",
    ),
    (
        access::Screen::Kits,
        "/kits",
        "Kits",
        "company-wide: crates that keep their gear between jobs",
    ),
    (
        access::Screen::Kits,
        "/kit-lists",
        "Kit lists",
        "company-wide: what a kind of job needs, by model",
    ),
    (
        access::Screen::Kits,
        "/kit-list-items",
        "Kit list lines",
        "company-wide: each model on each kit list",
    ),
    (
        access::Screen::Resources,
        "/rooms",
        "Rooms and studios",
        "company-wide: rooms that can be booked once at a time",
    ),
    (
        access::Screen::Locations,
        "/locations",
        "Locations",
        "company-wide: places you shoot, with their signed location releases",
    ),
    (
        access::Screen::Crews,
        "/crews",
        "Crews",
        "company-wide: named teams, booked in one go",
    ),
    (
        access::Screen::Crews,
        "/crew-members",
        "Crew members",
        "company-wide: who is on which crew, and who leads it",
    ),
    (
        access::Screen::Vendors,
        "/vendors",
        "Vendors",
        "company-wide: caterers, rental houses, city offices",
    ),
    (
        access::Screen::Talent,
        "/talent",
        "Talent",
        "company-wide: actors, models and guests, with their contact details",
    ),
    (
        access::Screen::Talent,
        "/paperwork",
        "Scanned paperwork",
        "company-wide: signed release forms and other scans filed from the NAS paperwork inbox",
    ),
];

/// Sessions end after this long without a click (guess; see the Security baseline).
const SESSION_IDLE_HOURS: i64 = 8;

/// Builds the full application router: session middleware, auth middleware,
/// and all routes. Split out from `main` so tests can exercise the router
/// directly against a `sqlx::test`-provisioned pool.
pub async fn build_router(pool: sqlx::PgPool, config: Config) -> Result<Router, sqlx::Error> {
    let session_store = PostgresStore::new(pool.clone());
    session_store.migrate().await?;

    let session_layer = SessionManagerLayer::new(session_store)
        .with_secure(config.tls)
        .with_expiry(Expiry::OnInactivity(Duration::hours(SESSION_IDLE_HOURS)));

    let backend = Backend::new(pool.clone());
    let auth_layer = AuthManagerLayerBuilder::new(backend, session_layer).build();

    let state = AppState {
        pool,
        google: config.google,
        two_factor_key: config.two_factor_key,
        passkeys: config.passkeys,
    };

    let app = Router::new()
        .route("/dashboard", get(dashboard))
        .merge(auth::router())
        .merge(two_factor::router())
        .merge(passkeys::router())
        .merge(admin::router())
        .merge(workflows::router())
        .merge(planning::router())
        .merge(shoots::router())
        .merge(gear::router())
        .merge(library::router())
        .merge(found_files::routes())
        .merge(slates::routes())
        .merge(paperwork::routes())
        .merge(release_forms::routes())
        .merge(google::routes())
        .merge(crud::resource_routes::<paperwork::PaperworkFolders>())
        .route("/", get(root))
        .with_state(state)
        .layer(auth_layer)
        // Pages go out gzip or Brotli compressed when the browser asks (HTML shrinks about
        // tenfold, which matters most for big week and month grids on a phone). CSRF tokens
        // are masked afresh on every page (see `csrf`), so compression can't be used to guess
        // them (BREACH).
        .layer(tower_http::compression::CompressionLayer::new())
        .layer(axum::middleware::from_fn_with_state(
            config.tls,
            browser_headers::add,
        ))
        // Outermost, so everything inside can tell who is really asking.
        .layer(axum::Extension(config.trusted_proxies));

    Ok(app)
}

async fn root() -> Redirect {
    Redirect::to("/login")
}

async fn dashboard(
    signed_in: SignedIn,
    session: Session,
) -> Result<axum::response::Response, AppError> {
    render(DashboardTemplate {
        display_name: signed_in.user.display_name,
        is_admin: signed_in.access.is_admin(),
        can_read_activity: <admin::activity::Activity as crud::ListResource>::can_view(
            &signed_in.access,
        ),
        can_open_workflows: workflows::allows(&signed_in.access, access::Permission::View),
        screens: signed_in
            .access
            .viewable_screens()
            .into_iter()
            .map(|screen| screen.label())
            .collect(),
        planning: PLANNING
            .iter()
            .filter(|(screen, ..)| {
                !signed_in
                    .access
                    .reach(*screen, access::Permission::View)
                    .is_empty()
            })
            .map(|(_, path, name, about)| (*path, *name, *about))
            .collect(),
        csrf_token: csrf::token(&session).await?,
    })
}
