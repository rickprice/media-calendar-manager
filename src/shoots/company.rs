//! The company-wide lists shoots draw on: rooms and studios, crews and who is on them, vendors
//! and talent. Each has its own company-wide screen (`Resources`, `Crews`, `Vendors`,
//! `Talent`), so only a company-wide grant opens it. Talent contact details are personal data,
//! which is why talent is a screen of its own.

use std::collections::HashMap;

use askama::Template;
use axum::response::Response;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{company, people_choices};
use crate::{
    access::{Access, Permission, Scope, Screen},
    admin::{INPUT_TIME, SHOW_TIME},
    crud::{
        form::{Adder, Choice, Field, FieldKind, FormView, Input},
        list::{Column, Kind, ListDef},
        macros::{archive_row, markdown_fields},
        write::Need,
        ListResource, PageContext, Record, Resource,
    },
    error::{render, AppError},
    folders,
    planning::{choice, viewable},
};

/// The access every company-wide list here needs: its screen, everywhere.
macro_rules! company_list {
    ($screen:expr) => {
        fn can_view(access: &Access) -> bool {
            company(access, $screen, Permission::View)
        }

        fn can_insert(access: &Access) -> bool {
            company(access, $screen, Permission::Insert)
        }
    };
}

// ===== Rooms and studios =====

pub struct Rooms;

static ROOM_COLUMNS: [Column; 2] = [
    Column {
        key: "name",
        label: "Room or studio",
        sql: "x.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "upcoming",
        label: "Bookings ahead",
        sql: "(SELECT count(*) FROM appointment_resources b
                 JOIN appointments a ON a.pkid = b.appointment_id
                WHERE b.resource_id = x.pkid AND b.archived_at IS NULL AND a.archived_at IS NULL
                  AND a.ends_at > now())",
        kind: Kind::Int,
        shown: true,
    },
];

static ROOM_DEF: ListDef = ListDef {
    code: "resources",
    title: "Rooms and studios",
    from: "resources x",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL"),
    columns: &ROOM_COLUMNS,
    sort: &[("name", false)],
};

static ROOM_FIELDS: [Field; 2] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Studio 2, or Edit suite. A room can only be booked once at a time.",
    },
    Field {
        name: "notes",
        label: "Notes",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown: where it is, what is in it, how to get the key.",
    },
];

impl ListResource for Rooms {
    const PATH: &'static str = "/rooms";
    const DEF: &'static ListDef = &ROOM_DEF;
    company_list!(Screen::Resources);
}

impl Resource for Rooms {
    const NOUN: &'static str = "room or studio";
    const FIELDS: &'static [Field] = &ROOM_FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(Screen::Resources, permission, scope)
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT name, notes FROM resources WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([("name".into(), r.name), ("notes".into(), r.notes)]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO resources (name, notes) VALUES ($1, $2) RETURNING pkid",
            input.text("name"),
            input.text("notes"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE resources SET name = $2, notes = $3 WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.text("notes"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    // Its bookings stay as history; it is no longer offered for new ones.
    archive_row!("resources");

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "resources_name_unique" => "There is already a room or studio with that name.",
            _ => return None,
        })
    }

    markdown_fields!("resources", "notes");
}

// ===== Crews =====

pub struct Crews;

static CREW_COLUMNS: [Column; 2] = [
    Column {
        key: "name",
        label: "Crew",
        sql: "x.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "members",
        label: "Members now",
        sql: "(SELECT count(*) FROM crew_members m WHERE m.crew_id = x.pkid
                  AND tstzrange(m.starts_at, m.ends_at, '[)') @> now())",
        kind: Kind::Int,
        shown: true,
    },
];

static CREW_DEF: ListDef = ListDef {
    code: "crews",
    title: "Crews",
    from: "crews x",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL"),
    columns: &CREW_COLUMNS,
    sort: &[("name", false)],
};

static CREW_FIELDS: [Field; 2] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Crew A. Add its people on Crew members.",
    },
    Field {
        name: "notes",
        label: "Notes",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
];

impl ListResource for Crews {
    const PATH: &'static str = "/crews";
    const DEF: &'static ListDef = &CREW_DEF;
    company_list!(Screen::Crews);
}

impl Resource for Crews {
    const NOUN: &'static str = "crew";
    const FIELDS: &'static [Field] = &CREW_FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(Screen::Crews, permission, scope)
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT name, notes FROM crews WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([("name".into(), r.name), ("notes".into(), r.notes)]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO crews (name, notes) VALUES ($1, $2) RETURNING pkid",
            input.text("name"),
            input.text("notes"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE crews SET name = $2, notes = $3 WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.text("notes"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    // People already booked through it stay booked; it can no longer be booked as a crew.
    archive_row!("crews");

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "crews_name_unique" => "There is already a crew with that name.",
            _ => return None,
        })
    }

    markdown_fields!("crews", "notes");
}

// ===== Crew members =====

pub struct CrewMembers;

static MEMBER_COLUMNS: [Column; 6] = [
    Column {
        key: "crew",
        label: "Crew",
        sql: "cr.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "person",
        label: "Person",
        sql: "u.display_name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "is_lead",
        label: "Lead",
        sql: "m.is_lead",
        kind: Kind::Bool,
        shown: true,
    },
    Column {
        key: "starts_at",
        label: "From",
        sql: "m.starts_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "ends_at",
        label: "Until",
        sql: "m.ends_at",
        kind: Kind::Time,
        shown: true,
    },
    Column {
        key: "current",
        label: "On it now",
        sql: "tstzrange(m.starts_at, m.ends_at, '[)') @> now()",
        kind: Kind::Bool,
        shown: false,
    },
];

static MEMBER_DEF: ListDef = ListDef {
    code: "crew_members",
    title: "Crew members",
    from: "crew_members m
           JOIN crews cr ON cr.pkid = m.crew_id
           JOIN users u ON u.pkid = m.user_id",
    id: "m.pkid",
    live: Some("cr.archived_at IS NULL"),
    columns: &MEMBER_COLUMNS,
    sort: &[("crew", false), ("person", false)],
};

static MEMBER_FIELDS: [Field; 5] = [
    Field {
        name: "crew_id",
        label: "Crew",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "user_id",
        label: "Person",
        kind: FieldKind::Choice,
        required: true,
        help: "",
    },
    Field {
        name: "starts_at",
        label: "From",
        kind: FieldKind::Time,
        required: true,
        help: "Inside the person's time with the company.",
    },
    Field {
        name: "ends_at",
        label: "Until (optional)",
        kind: FieldKind::Time,
        required: false,
        help: "Empty: open-ended.",
    },
    Field {
        name: "is_lead",
        label: "Crew lead",
        kind: FieldKind::Bool,
        required: false,
        help: "A lead sees every booking of the crew's members on My appointments.",
    },
];

impl ListResource for CrewMembers {
    const PATH: &'static str = "/crew-members";
    const DEF: &'static ListDef = &MEMBER_DEF;
    company_list!(Screen::Crews);
}

impl Resource for CrewMembers {
    const NOUN: &'static str = "crew member";
    const FIELDS: &'static [Field] = &MEMBER_FIELDS;
    const ARCHIVE: Option<&'static str> = Some("Take off the crew now");

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(Screen::Crews, permission, scope)
    }

    async fn choices(
        conn: &mut PgConnection,
        _access: &Access,
    ) -> Result<HashMap<&'static str, Vec<Choice>>, sqlx::Error> {
        let crews = sqlx::query!(
            "SELECT pkid, name FROM crews WHERE archived_at IS NULL ORDER BY lower(name)"
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|c| choice(c.pkid, c.name))
        .collect();
        Ok(HashMap::from([
            ("crew_id", crews),
            ("user_id", people_choices(conn).await?),
        ]))
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT u.display_name || ' on ' || cr.name AS "title!",
                      m.crew_id::text AS "crew_id!", m.user_id::text AS "user_id!",
                      to_char(m.starts_at AT TIME ZONE $2, $3) AS "starts_at!",
                      coalesce(to_char(m.ends_at AT TIME ZONE $2, $3), '') AS "ends_at!",
                      m.is_lead
                 FROM crew_members m
                 JOIN crews cr ON cr.pkid = m.crew_id
                 JOIN users u ON u.pkid = m.user_id
                WHERE m.pkid = $1 AND cr.archived_at IS NULL"#,
            id,
            zone,
            INPUT_TIME
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.title,
            values: HashMap::from([
                ("crew_id".into(), r.crew_id),
                ("user_id".into(), r.user_id),
                ("starts_at".into(), r.starts_at),
                ("ends_at".into(), r.ends_at),
                ("is_lead".into(), r.is_lead.to_string()),
            ]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO crew_members (crew_id, user_id, starts_at, ends_at, is_lead, employment)
             SELECT $1, u.pkid, $3, $4, $5, u.employment FROM users u WHERE u.pkid = $2
             RETURNING pkid",
            input.id("crew_id"),
            input.id("user_id"),
            input.time("starts_at"),
            input.time("ends_at"),
            input.bool("is_lead"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE crew_members m
                SET crew_id = $2, user_id = u.pkid, employment = u.employment, starts_at = $4,
                    ends_at = $5, is_lead = $6
               FROM users u
              WHERE m.pkid = $1 AND u.pkid = $3",
            id,
            input.id("crew_id"),
            input.id("user_id"),
            input.time("starts_at"),
            input.time("ends_at"),
            input.bool("is_lead"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Membership is dated, so "archive" ends it now. One that hasn't started yet can't end
    /// before it starts, so the database refuses that: change its dates instead.
    async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
        let done = sqlx::query!(
            "UPDATE crew_members SET ends_at = now()
              WHERE pkid = $1 AND (ends_at IS NULL OR ends_at > now())",
            id
        )
        .execute(conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "crew_members_dates_ok" => "The end must be after the start.",
            "crew_members_inside_employment" => {
                "Crew membership must sit inside the person's time with the company."
            }
            "crew_members_no_overlap" => {
                "That person is already on that crew for some of that time."
            }
            _ => return None,
        })
    }
}

// ===== Vendors =====

pub struct Vendors;

static VENDOR_COLUMNS: [Column; 2] = [
    Column {
        key: "name",
        label: "Vendor",
        sql: "x.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "needs",
        label: "Shoot needs",
        sql: "(SELECT count(*) FROM shoot_needs n WHERE n.vendor_id = x.pkid AND n.archived_at IS NULL)",
        kind: Kind::Int,
        shown: true,
    },
];

static VENDOR_DEF: ListDef = ListDef {
    code: "vendors",
    title: "Vendors",
    from: "vendors x",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL"),
    columns: &VENDOR_COLUMNS,
    sort: &[("name", false)],
};

static VENDOR_FIELDS: [Field; 2] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "A caterer, rental house or city office.",
    },
    Field {
        name: "contact",
        label: "Contact",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown: people, phone, email, account number.",
    },
];

impl ListResource for Vendors {
    const PATH: &'static str = "/vendors";
    const DEF: &'static ListDef = &VENDOR_DEF;
    company_list!(Screen::Vendors);
}

impl Resource for Vendors {
    const NOUN: &'static str = "vendor";
    const FIELDS: &'static [Field] = &VENDOR_FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(Screen::Vendors, permission, scope)
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT name, contact FROM vendors WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([("name".into(), r.name), ("contact".into(), r.contact)]),
        }))
    }

    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        sqlx::query_scalar!(
            "INSERT INTO vendors (name, contact) VALUES ($1, $2) RETURNING pkid",
            input.text("name"),
            input.text("contact"),
        )
        .fetch_one(conn)
        .await
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE vendors SET name = $2, contact = $3 WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.text("contact"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    // Needs that used it keep it as history; it is no longer offered.
    archive_row!("vendors");

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "vendors_name_unique" => "There is already a vendor with that name.",
            _ => return None,
        })
    }

    markdown_fields!("vendors", "contact");
}

// ===== Talent =====

pub struct Talent;

static TALENT_COLUMNS: [Column; 3] = [
    Column {
        key: "name",
        label: "Name",
        sql: "x.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "shoots",
        label: "Shoots ahead",
        sql: "(SELECT count(*) FROM appointment_talent b
                 JOIN appointments a ON a.pkid = b.appointment_id
                WHERE b.talent_id = x.pkid AND b.archived_at IS NULL AND a.archived_at IS NULL
                  AND a.ends_at > now())",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "created_at",
        label: "Added",
        sql: "x.created_at",
        kind: Kind::Time,
        shown: false,
    },
];

static TALENT_DEF: ListDef = ListDef {
    code: "talent",
    title: "Talent",
    from: "talent x",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL"),
    columns: &TALENT_COLUMNS,
    sort: &[("name", false)],
};

static TALENT_FIELDS: [Field; 3] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "Actors, models, guests and extras. They are not users and sign in to nothing.",
    },
    Field {
        name: "contact",
        label: "Contact",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown: phone, email, agent, address. Personal data: only the Talent screen shows it.",
    },
    Field {
        name: "notes",
        label: "Notes",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
];

impl ListResource for Talent {
    const PATH: &'static str = "/talent";
    const DEF: &'static ListDef = &TALENT_DEF;
    company_list!(Screen::Talent);
}

impl Resource for Talent {
    const NOUN: &'static str = "person";
    const FIELDS: &'static [Field] = &TALENT_FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(Screen::Talent, permission, scope)
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT name, contact, notes FROM talent WHERE pkid = $1 AND archived_at IS NULL",
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("name".into(), r.name),
                ("contact".into(), r.contact),
                ("notes".into(), r.notes),
            ]),
        }))
    }

    /// A new person gets their paperwork folder named now; it never changes on its own.
    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let id = sqlx::query_scalar!(
            "INSERT INTO talent (name, contact, notes) VALUES ($1, $2, $3) RETURNING pkid",
            input.text("name"),
            input.text("contact"),
            input.text("notes"),
        )
        .fetch_one(&mut *conn)
        .await?;
        sqlx::query!(
            "UPDATE talent SET folder_path = talent_folder(pkid) WHERE pkid = $1",
            id
        )
        .execute(conn)
        .await?;
        Ok(id)
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE talent SET name = $2, contact = $3, notes = $4
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.text("contact"),
            input.text("notes"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    // Their bookings and releases stay; they are no longer offered for new shoots.
    archive_row!("talent");

    markdown_fields!("talent", "contact", "notes");

    /// The person's page: their signed releases and paperwork folder, filing a new one, and
    /// the videos that need them, on calendars whose releases the viewer may see.
    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        holder_page(ctx, Kind2::Talent).await
    }
}

/// New talent, beside a form's talent picker, for whoever may add to the Talent list.
pub const ADD_TALENT: Adder = Adder {
    field: "talent_id",
    path: Talent::PATH,
    label: "New talent",
    can: <Talent as ListResource>::can_insert,
};

// ===== Locations =====

/// Places the company shoots that it doesn't own, each with a folder of signed location
/// releases on the NAS. A location release needed by a video points at one of these.
pub struct Locations;

static LOCATION_COLUMNS: [Column; 5] = [
    Column {
        key: "name",
        label: "Location",
        sql: "x.name",
        kind: Kind::Text,
        shown: true,
    },
    Column {
        key: "releases",
        label: "Signed releases",
        sql: "(SELECT count(*) FROM location_releases r
                WHERE r.location_id = x.pkid AND r.archived_at IS NULL)::int",
        kind: Kind::Int,
        shown: true,
    },
    Column {
        key: "needs_no_release",
        label: "No release needed",
        sql: "x.needs_no_release",
        kind: Kind::Bool,
        shown: true,
    },
    Column {
        key: "no_release_reason",
        label: "Why no release",
        sql: "x.no_release_reason",
        kind: Kind::Text,
        shown: false,
    },
    Column {
        key: "folder_path",
        label: "Folder",
        sql: "x.folder_path",
        kind: Kind::Text,
        shown: false,
    },
];

static LOCATION_DEF: ListDef = ListDef {
    code: "locations",
    title: "Locations",
    from: "locations x",
    id: "x.pkid",
    live: Some("x.archived_at IS NULL"),
    columns: &LOCATION_COLUMNS,
    sort: &[("name", false)],
};

static LOCATION_FIELDS: [Field; 6] = [
    Field {
        name: "name",
        label: "Name",
        kind: FieldKind::Text(200),
        required: true,
        help: "Such as Cafe on King St. Places you own and book go under Rooms and studios.",
    },
    Field {
        name: "address",
        label: "Address",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown.",
    },
    Field {
        name: "contact",
        label: "Contact",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown: the owner or manager who signs, and how to reach them.",
    },
    Field {
        name: "notes",
        label: "Notes",
        kind: FieldKind::Markdown,
        required: false,
        help: "Markdown: parking, power, quiet hours.",
    },
    Field {
        name: "needs_no_release",
        label: "No release needed",
        kind: FieldKind::Bool,
        required: false,
        help: "Videos shot here then don't wait for a signed location release. People filmed \
               here still need their own.",
    },
    Field {
        name: "no_release_reason",
        label: "Why no release is needed (optional)",
        kind: FieldKind::Text(500),
        required: false,
        help: "Such as: the company owns it. Only with the box above ticked.",
    },
];

impl ListResource for Locations {
    const PATH: &'static str = "/locations";
    const DEF: &'static ListDef = &LOCATION_DEF;
    company_list!(Screen::Locations);
}

impl Resource for Locations {
    const NOUN: &'static str = "location";
    const FIELDS: &'static [Field] = &LOCATION_FIELDS;

    fn need(permission: Permission, scope: Scope) -> Need {
        Need::Screen(Screen::Locations, permission, scope)
    }

    async fn load(
        conn: &mut PgConnection,
        id: Uuid,
        _zone: &str,
    ) -> Result<Option<Record>, sqlx::Error> {
        let row = sqlx::query!(
            r#"SELECT name, address, contact, notes,
                      CASE WHEN needs_no_release THEN 'true' ELSE '' END AS "needs_no_release!",
                      no_release_reason
                 FROM locations WHERE pkid = $1 AND archived_at IS NULL"#,
            id
        )
        .fetch_optional(conn)
        .await?;
        Ok(row.map(|r| Record {
            title: r.name.clone(),
            values: HashMap::from([
                ("name".into(), r.name),
                ("address".into(), r.address),
                ("contact".into(), r.contact),
                ("notes".into(), r.notes),
                ("needs_no_release".into(), r.needs_no_release),
                ("no_release_reason".into(), r.no_release_reason),
            ]),
        }))
    }

    /// A new location gets its paperwork folder named now; it never changes on its own.
    async fn insert(conn: &mut PgConnection, input: &Input) -> Result<Uuid, sqlx::Error> {
        let id = sqlx::query_scalar!(
            "INSERT INTO locations (name, address, contact, notes, needs_no_release,
                                    no_release_reason)
             VALUES ($1, $2, $3, $4, $5, $6)
             RETURNING pkid",
            input.text("name"),
            input.text("address"),
            input.text("contact"),
            input.text("notes"),
            input.bool("needs_no_release"),
            input.text("no_release_reason"),
        )
        .fetch_one(&mut *conn)
        .await?;
        sqlx::query!(
            "UPDATE locations SET folder_path = location_folder(pkid) WHERE pkid = $1",
            id
        )
        .execute(conn)
        .await?;
        Ok(id)
    }

    async fn update(conn: &mut PgConnection, id: Uuid, input: &Input) -> Result<(), sqlx::Error> {
        sqlx::query!(
            "UPDATE locations SET name = $2, address = $3, contact = $4, notes = $5,
                    needs_no_release = $6, no_release_reason = $7
              WHERE pkid = $1 AND archived_at IS NULL",
            id,
            input.text("name"),
            input.text("address"),
            input.text("contact"),
            input.text("notes"),
            input.bool("needs_no_release"),
            input.text("no_release_reason"),
        )
        .execute(conn)
        .await?;
        Ok(())
    }

    // Its releases stay; it is no longer offered for new location releases.
    archive_row!("locations");

    fn explain(constraint: &str) -> Option<&'static str> {
        Some(match constraint {
            "locations_name_unique" => "There is already a location with that name.",
            "locations_reason_means_no_release" => {
                "Tick No release needed to give a reason, or clear the reason."
            }
            _ => return None,
        })
    }

    markdown_fields!("locations", "address", "contact", "notes");

    /// The location's page: its signed releases and paperwork folder, filing a new one, and
    /// the videos that need it, on calendars whose releases the viewer may see.
    async fn page(ctx: PageContext<'_>) -> Result<Response, AppError> {
        holder_page(ctx, Kind2::Location).await
    }
}

/// New location, beside a form's location picker, for whoever may add to the Locations list.
pub const ADD_LOCATION: Adder = Adder {
    field: "location_id",
    path: Locations::PATH,
    label: "New location",
    can: <Locations as ListResource>::can_insert,
};

/// The live locations, by name, for a location release to point at.
pub async fn location_choices(conn: &mut PgConnection) -> Result<Vec<Choice>, sqlx::Error> {
    Ok(sqlx::query!(
        "SELECT pkid, name FROM locations WHERE archived_at IS NULL ORDER BY lower(name)"
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|l| choice(l.pkid, l.name))
    .collect())
}

// ===== A person's or a place's page =====

/// Whose page: a person on the talent list, or a location.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind2 {
    Talent,
    Location,
}

/// One signed form on the page.
struct FormRow {
    pkid: Uuid,
    holder: String,
    signed: String,
    expires: String,
    expired: bool,
    has_file: bool,
    has_link: bool,
}

/// One video that needs this person or place.
struct NeededRow {
    video_id: Uuid,
    video: String,
    calendar: String,
    due: String,
    status: &'static str,
}

#[derive(Template)]
#[template(path = "shoots/holder.html")]
struct HolderPage {
    title: String,
    path: &'static str,
    list_title: &'static str,
    id: Uuid,
    form: FormView,
    has_diagram: bool,
    notice: Option<&'static str>,
    csrf_token: String,
    /// The paperwork folder on the NAS, with the full path to copy.
    folder: Option<folders::View>,
    /// Set when the place needs no release: why, which may be empty.
    no_release: Option<String>,
    forms: Vec<FormRow>,
    forms_path: &'static str,
    needed: Vec<NeededRow>,
    sees_needed: bool,
    can_file: bool,
    file_action: String,
    ask_holder: bool,
    now_local: String,
    your_zone: String,
    can_archive: bool,
    /// What a release form printed here covers, as first shown in the box.
    default_covers: &'static str,
    /// Who signed the place's last release, to start the box with.
    last_holder: String,
}

async fn holder_page(ctx: PageContext<'_>, kind: Kind2) -> Result<Response, AppError> {
    let mut conn = ctx.pool.acquire().await?;
    let zone = ctx.signed_in.user.time_zone.as_str();
    let access = &ctx.signed_in.access;
    let (screen, path, list_title, forms_path) = match kind {
        Kind2::Talent => (Screen::Talent, "/talent", "Talent", "/talent-releases"),
        Kind2::Location => (
            Screen::Locations,
            "/locations",
            "Locations",
            "/location-releases",
        ),
    };
    // For a place marked as needing no release: why, which may be empty.
    let no_release = match kind {
        Kind2::Talent => None,
        Kind2::Location => {
            sqlx::query_scalar!(
                "SELECT no_release_reason FROM locations WHERE pkid = $1 AND needs_no_release",
                ctx.id
            )
            .fetch_optional(&mut *conn)
            .await?
        }
    };
    let folder_path = match kind {
        Kind2::Talent => {
            sqlx::query_scalar!("SELECT folder_path FROM talent WHERE pkid = $1", ctx.id)
                .fetch_one(&mut *conn)
                .await?
        }
        Kind2::Location => {
            sqlx::query_scalar!("SELECT folder_path FROM locations WHERE pkid = $1", ctx.id)
                .fetch_one(&mut *conn)
                .await?
        }
    };
    let forms: Vec<FormRow> = match kind {
        Kind2::Talent => sqlx::query!(
            r#"SELECT pkid, '' AS "holder!",
                      to_char(signed_at AT TIME ZONE $2, $3) AS "signed!",
                      coalesce(to_char(expires_at AT TIME ZONE $2, $3), 'never') AS "expires!",
                      expires_at IS NOT NULL AND expires_at <= now() AS "expired!",
                      file_path IS NOT NULL AS "has_file!", file_url IS NOT NULL AS "has_link!"
                 FROM talent_releases
                WHERE talent_id = $1 AND archived_at IS NULL
                ORDER BY signed_at DESC"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| FormRow {
            pkid: r.pkid,
            holder: r.holder,
            signed: r.signed,
            expires: r.expires,
            expired: r.expired,
            has_file: r.has_file,
            has_link: r.has_link,
        })
        .collect(),
        Kind2::Location => sqlx::query!(
            r#"SELECT pkid, holder,
                      to_char(signed_at AT TIME ZONE $2, $3) AS "signed!",
                      coalesce(to_char(expires_at AT TIME ZONE $2, $3), 'never') AS "expires!",
                      expires_at IS NOT NULL AND expires_at <= now() AS "expired!",
                      file_path IS NOT NULL AS "has_file!", file_url IS NOT NULL AS "has_link!"
                 FROM location_releases
                WHERE location_id = $1 AND archived_at IS NULL
                ORDER BY signed_at DESC"#,
            ctx.id,
            zone,
            SHOW_TIME
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| FormRow {
            pkid: r.pkid,
            holder: r.holder,
            signed: r.signed,
            expires: r.expires,
            expired: r.expired,
            has_file: r.has_file,
            has_link: r.has_link,
        })
        .collect(),
    };
    // Videos that need them: the person's or the place's rows in video_releases (a place
    // listed on a video by hand comes as that clearance need).
    let calendars = viewable(access, Screen::Releases);
    let needed = sqlx::query!(
        r#"SELECT r.video_id AS "video_id!", v.working_title AS video, c.name AS calendar,
                  r.calendar_id AS "calendar_id!", r.status AS "status!",
                  to_char(r.due_at AT TIME ZONE $3, $4) AS "due!"
             FROM video_releases r
             JOIN videos v ON v.pkid = r.video_id
             JOIN calendars c ON c.pkid = r.calendar_id
             LEFT JOIN clearance_needs n ON n.pkid = r.need_id
            WHERE (r.kind = $2 AND r.need_id = $1) OR n.location_id = $1
            ORDER BY r.due_at"#,
        ctx.id,
        match kind {
            Kind2::Talent => "talent",
            Kind2::Location => "location",
        },
        zone,
        SHOW_TIME
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .filter(|r| calendars.contains(r.calendar_id))
    .map(|r| NeededRow {
        video_id: r.video_id,
        video: r.video,
        calendar: r.calendar,
        due: r.due,
        status: match r.status.as_str() {
            "ok" => "In hand",
            "expired" => "Expired",
            "not_needed" => "Not needed",
            _ => "Missing",
        },
    })
    .collect();
    let folder = folders::view(&mut conn, folder_path).await?;
    let now_local = super::releases::now_local(&mut conn, zone).await?;
    let last_holder = forms.first().map(|f| f.holder.clone()).unwrap_or_default();
    render(HolderPage {
        title: ctx.record.title,
        path,
        list_title,
        id: ctx.id,
        has_diagram: ctx.form.has_diagram(),
        form: ctx.form,
        notice: ctx.notice,
        csrf_token: ctx.csrf_token.to_string(),
        folder,
        no_release,
        forms,
        forms_path,
        needed,
        sees_needed: !calendars.is_empty(),
        can_file: company(access, screen, Permission::Insert),
        file_action: format!("{path}/{}/release", ctx.id),
        ask_holder: kind == Kind2::Location,
        default_covers: match kind {
            Kind2::Talent => {
                "Every photograph, video and sound recording the Producer makes of me, and any \
                 production the Producer makes from them."
            }
            Kind2::Location => {
                "Filming at the property on the days agreed below, and any production the \
                 Producer makes from those recordings."
            }
        },
        last_holder,
        now_local,
        your_zone: zone.to_string(),
        can_archive: access.allows(screen, Permission::Delete, ctx.scope),
    })
}
