//! Forms described once per table: fields, how each is drawn and how what was posted is read.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    access::Access,
    markdown::{self, Rendered, Ticks},
    tz,
};

/// How a field is typed in and stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    /// One line of text, at most this many characters.
    Text(usize),
    /// Long text in Markdown, shown rendered above the form.
    Markdown,
    /// A checkbox.
    Bool,
    /// A date and time in the viewer's zone, stored in UTC.
    Time,
    /// One of the choices the table offers for this field (a pkid).
    Choice,
    /// A whole number, from zero up.
    Int,
    /// A clock time with no zone, kept as typed: a video's release, which is a clock time on
    /// its primary channel, not in the viewer's zone.
    LocalTime,
    /// A length of time as Postgres reads it ("2 days", "36 hours", "1 day 10:00"). Kept as
    /// text that Postgres has checked; statements cast it with `::interval`.
    Duration,
}

#[derive(Debug)]
pub struct Field {
    pub name: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
    pub required: bool,
    pub help: &'static str,
}

/// A button beside a `Choice` field that opens another table's new form, such as adding a
/// person to the Talent list while booking talent. Saving there comes back to this form, as
/// it was filled in, with the new row picked. Shown only to people who may add there.
#[derive(Debug, Clone, Copy)]
pub struct Adder {
    /// The `Choice` field it fills, such as `talent_id`.
    pub field: &'static str,
    /// The table it adds to, such as `/talent`.
    pub path: &'static str,
    /// The button's words, such as "New talent".
    pub label: &'static str,
    /// Whether this person may add there (that table's own `can_insert`).
    pub can: fn(&Access) -> bool,
}

/// One pickable value for a `Choice` field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

/// A value read from a posted form, already checked and parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputValue {
    Text(Option<String>),
    Bool(bool),
    Time(Option<DateTime<Utc>>),
    Id(Option<Uuid>),
    Int(Option<i32>),
    Local(Option<NaiveDateTime>),
}

/// What a form posted, field by field. Getters give the empty value for a field that isn't
/// there, which can only happen for a name the table didn't declare.
#[derive(Debug, Clone, Default)]
pub struct Input {
    values: HashMap<&'static str, InputValue>,
}

impl Input {
    pub fn text(&self, name: &str) -> String {
        self.opt_text(name).unwrap_or_default()
    }

    /// Text with surrounding spaces trimmed; None when left empty.
    pub fn opt_text(&self, name: &str) -> Option<String> {
        match self.values.get(name) {
            Some(InputValue::Text(t)) => t.clone(),
            _ => None,
        }
    }

    pub fn bool(&self, name: &str) -> bool {
        matches!(self.values.get(name), Some(InputValue::Bool(true)))
    }

    pub fn time(&self, name: &str) -> Option<DateTime<Utc>> {
        match self.values.get(name) {
            Some(InputValue::Time(t)) => *t,
            _ => None,
        }
    }

    pub fn id(&self, name: &str) -> Option<Uuid> {
        match self.values.get(name) {
            Some(InputValue::Id(id)) => *id,
            _ => None,
        }
    }

    pub fn int(&self, name: &str) -> Option<i32> {
        match self.values.get(name) {
            Some(InputValue::Int(n)) => *n,
            _ => None,
        }
    }

    pub fn local_time(&self, name: &str) -> Option<NaiveDateTime> {
        match self.values.get(name) {
            Some(InputValue::Local(t)) => *t,
            _ => None,
        }
    }
}

/// Field name to message, for the fields that didn't read.
pub type FieldErrors = HashMap<&'static str, &'static str>;

/// Reads a posted form against `fields`. Times are read in `zone`; choices must be among
/// those offered. Ok(Err(..)) is a form to show again with its messages.
pub async fn read(
    conn: &mut PgConnection,
    zone: &str,
    fields: &'static [Field],
    raw: &HashMap<String, String>,
    choices: &HashMap<&'static str, Vec<Choice>>,
) -> Result<Result<Input, FieldErrors>, sqlx::Error> {
    let mut input = Input::default();
    let mut errors = FieldErrors::new();
    let mut local_times: Vec<(&'static str, NaiveDateTime)> = Vec::new();
    let mut durations: Vec<(&'static str, String)> = Vec::new();

    for field in fields {
        let typed = raw.get(field.name).map(String::as_str).unwrap_or_default();
        let trimmed = typed.trim();
        if field.kind != FieldKind::Bool && field.required && trimmed.is_empty() {
            errors.insert(field.name, "Fill this in.");
            continue;
        }
        let value = match field.kind {
            FieldKind::Text(max) => {
                if trimmed.chars().count() > max {
                    errors.insert(field.name, "That's too long.");
                    continue;
                }
                InputValue::Text((!trimmed.is_empty()).then(|| trimmed.to_string()))
            }
            // Markdown is kept exactly as typed, apart from browsers' \r\n.
            FieldKind::Markdown => InputValue::Text(Some(typed.replace("\r\n", "\n"))),
            FieldKind::Bool => InputValue::Bool(!typed.is_empty()),
            FieldKind::Time => {
                if trimmed.is_empty() {
                    InputValue::Time(None)
                } else if let Some(local) = tz::parse_local(trimmed) {
                    local_times.push((field.name, local));
                    continue;
                } else {
                    errors.insert(field.name, "Give a date and time.");
                    continue;
                }
            }
            FieldKind::Int => {
                if trimmed.is_empty() {
                    InputValue::Int(None)
                } else {
                    match trimmed.parse::<i32>() {
                        Ok(n) if n >= 0 => InputValue::Int(Some(n)),
                        _ => {
                            errors.insert(field.name, "Give a whole number.");
                            continue;
                        }
                    }
                }
            }
            FieldKind::LocalTime => {
                if trimmed.is_empty() {
                    InputValue::Local(None)
                } else if let Some(local) = tz::parse_local(trimmed) {
                    InputValue::Local(Some(local))
                } else {
                    errors.insert(field.name, "Give a date and time.");
                    continue;
                }
            }
            FieldKind::Duration => {
                if trimmed.is_empty() {
                    InputValue::Text(None)
                } else if trimmed.chars().count() > 100 {
                    errors.insert(field.name, "That's too long.");
                    continue;
                } else {
                    durations.push((field.name, trimmed.to_string()));
                    continue;
                }
            }
            FieldKind::Choice => {
                if trimmed.is_empty() {
                    InputValue::Id(None)
                } else {
                    let offered = choices
                        .get(field.name)
                        .is_some_and(|list| list.iter().any(|c| c.value == trimmed));
                    match (offered, Uuid::parse_str(trimmed)) {
                        (true, Ok(id)) => InputValue::Id(Some(id)),
                        _ => {
                            errors.insert(field.name, "Pick one from the list.");
                            continue;
                        }
                    }
                }
            }
        };
        input.values.insert(field.name, value);
    }

    for (name, text) in durations {
        let ok = sqlx::query_scalar!(r#"SELECT pg_input_is_valid($1, 'interval') AS "ok!""#, text)
            .fetch_one(&mut *conn)
            .await?;
        if ok {
            input.values.insert(name, InputValue::Text(Some(text)));
        } else {
            errors.insert(name, "Give a length of time, such as 2 days or 36 hours.");
        }
    }

    let locals: Vec<NaiveDateTime> = local_times.iter().map(|(_, t)| *t).collect();
    let utc = tz::to_utc(conn, zone, &locals).await?;
    for ((name, _), t) in local_times.iter().zip(utc) {
        input.values.insert(name, InputValue::Time(Some(t)));
    }

    Ok(if errors.is_empty() {
        Ok(input)
    } else {
        Err(errors)
    })
}

/// One field as the form template draws it.
#[derive(Debug, Clone)]
pub struct FieldView {
    pub name: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    /// "text", "textarea", "checkbox", "datetime-local" or "select".
    pub input: &'static str,
    pub value: String,
    pub checked: bool,
    pub required: bool,
    pub max: usize,
    pub error: Option<&'static str>,
    pub choices: Vec<ChoiceView>,
    /// For Markdown on a saved record: the text drawn, with tickable checklists.
    pub rendered: Option<Rendered>,
    /// For a pick that can be added to from here: the button's words and where it posts.
    pub add: Option<(&'static str, String)>,
}

#[derive(Debug, Clone)]
pub struct ChoiceView {
    pub value: String,
    pub label: String,
    pub selected: bool,
}

/// A whole form as the template draws it.
#[derive(Debug, Clone)]
pub struct FormView {
    pub action: String,
    pub submit: &'static str,
    pub fields: Vec<FieldView>,
    /// A message for the whole form, such as a database rule that said no.
    pub error: Option<String>,
    pub csrf_token: String,
    /// Shows a second button that saves and opens a fresh form, for adding several in a row.
    pub add_another: bool,
    /// Hidden inputs carried through the form, such as the form to go back to afterwards.
    pub hidden: Vec<(String, String)>,
}

impl FormView {
    /// True when any Markdown field drew a Mermaid diagram (the page then loads Mermaid).
    pub fn has_diagram(&self) -> bool {
        self.fields
            .iter()
            .any(|f| f.rendered.as_ref().is_some_and(|r| r.has_diagram))
    }

    /// Puts each adder this person may use beside its picker. `back_to` is this form's own
    /// page (`/talent-bookings/new` or `/appointments/<id>`), where saving the new row returns.
    pub fn offer_adds(&mut self, adders: &[Adder], access: &Access, back_to: &str) {
        for adder in adders.iter().filter(|a| (a.can)(access)) {
            if let Some(field) = self.fields.iter_mut().find(|f| f.name == adder.field) {
                let query = form_urlencoded::Serializer::new(String::new())
                    .append_pair("back_to", back_to)
                    .append_pair("field", adder.field)
                    .finish();
                field.add = Some((adder.label, format!("{}/new/from?{query}", adder.path)));
            }
        }
    }
}

/// Builds the form view. `values` are strings as the inputs want them (times as
/// `YYYY-MM-DDTHH:MM` in the viewer's zone, booleans as "true"). `tick_url` turns on ticking
/// for the Markdown fields: `{tick_url}?field=<name>`.
#[allow(clippy::too_many_arguments)]
pub fn view(
    fields: &'static [Field],
    values: &HashMap<String, String>,
    errors: &FieldErrors,
    choices: &HashMap<&'static str, Vec<Choice>>,
    action: String,
    submit: &'static str,
    csrf_token: &str,
    tick_url: Option<&str>,
) -> FormView {
    let fields = fields
        .iter()
        .map(|field| {
            let value = values.get(field.name).cloned().unwrap_or_default();
            let (input, max) = match field.kind {
                FieldKind::Text(max) => ("text", max),
                FieldKind::Markdown => ("textarea", 0),
                FieldKind::Bool => ("checkbox", 0),
                FieldKind::Time => ("datetime-local", 0),
                FieldKind::Choice => ("select", 0),
                FieldKind::Int => ("number", 0),
                FieldKind::LocalTime => ("datetime-local", 0),
                FieldKind::Duration => ("text", 100),
            };
            let rendered = match (field.kind, tick_url) {
                (FieldKind::Markdown, Some(url)) if !value.trim().is_empty() => {
                    let url = format!("{url}?field={}", field.name);
                    Some(markdown::markdown(
                        &value,
                        Some(Ticks {
                            url: &url,
                            csrf_token,
                        }),
                    ))
                }
                _ => None,
            };
            FieldView {
                name: field.name,
                label: field.label,
                help: field.help,
                input,
                checked: field.kind == FieldKind::Bool && (value == "true" || value == "on"),
                choices: choices
                    .get(field.name)
                    .map(|list| {
                        list.iter()
                            .map(|c| ChoiceView {
                                selected: c.value == value,
                                value: c.value.clone(),
                                label: c.label.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                value,
                required: field.required,
                max,
                error: errors.get(field.name).copied(),
                rendered,
                add: None,
            }
        })
        .collect();
    FormView {
        action,
        submit,
        fields,
        error: None,
        csrf_token: csrf_token.to_string(),
        add_another: false,
        hidden: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use sqlx::PgPool;

    use super::*;

    static FIELDS: [Field; 5] = [
        Field {
            name: "name",
            label: "Name",
            kind: FieldKind::Text(5),
            required: true,
            help: "",
        },
        Field {
            name: "notes",
            label: "Notes",
            kind: FieldKind::Markdown,
            required: false,
            help: "",
        },
        Field {
            name: "on",
            label: "On",
            kind: FieldKind::Bool,
            required: false,
            help: "",
        },
        Field {
            name: "at",
            label: "At",
            kind: FieldKind::Time,
            required: false,
            help: "",
        },
        Field {
            name: "pick",
            label: "Pick",
            kind: FieldKind::Choice,
            required: true,
            help: "",
        },
    ];

    fn raw(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn choices(id: Uuid) -> HashMap<&'static str, Vec<Choice>> {
        HashMap::from([(
            "pick",
            vec![Choice {
                value: id.to_string(),
                label: "One".into(),
            }],
        )])
    }

    #[sqlx::test]
    async fn a_good_form_reads_into_typed_values(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        let id = Uuid::new_v4();
        let input = read(
            &mut conn,
            "America/Toronto",
            &FIELDS,
            &raw(&[
                ("name", "  Sam "),
                ("notes", "- [ ] a\r\n- [x] b"),
                ("on", "on"),
                ("at", "2026-07-01T09:30"),
                ("pick", &id.to_string()),
            ]),
            &choices(id),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(input.text("name"), "Sam");
        assert_eq!(input.text("notes"), "- [ ] a\n- [x] b");
        assert!(input.bool("on"));
        assert_eq!(
            input.time("at").unwrap().to_rfc3339(),
            "2026-07-01T13:30:00+00:00"
        );
        assert_eq!(input.id("pick"), Some(id));
    }

    #[sqlx::test]
    async fn bad_fields_say_what_is_wrong(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        let errors = read(
            &mut conn,
            "UTC",
            &FIELDS,
            &raw(&[
                ("name", "too long"),
                ("at", "someday"),
                ("pick", &Uuid::new_v4().to_string()),
            ]),
            &choices(Uuid::new_v4()),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert_eq!(errors.get("name"), Some(&"That's too long."));
        assert_eq!(errors.get("at"), Some(&"Give a date and time."));
        assert_eq!(errors.get("pick"), Some(&"Pick one from the list."));
        assert!(!errors.contains_key("on"));
    }

    #[sqlx::test]
    async fn required_fields_must_be_filled(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        let errors = read(&mut conn, "UTC", &FIELDS, &raw(&[]), &HashMap::new())
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(errors.len(), 2);
        assert_eq!(errors.get("name"), Some(&"Fill this in."));
        assert_eq!(errors.get("pick"), Some(&"Fill this in."));
    }

    static MORE: [Field; 3] = [
        Field {
            name: "n",
            label: "N",
            kind: FieldKind::Int,
            required: false,
            help: "",
        },
        Field {
            name: "clock",
            label: "Clock",
            kind: FieldKind::LocalTime,
            required: false,
            help: "",
        },
        Field {
            name: "lead",
            label: "Lead",
            kind: FieldKind::Duration,
            required: false,
            help: "",
        },
    ];

    #[sqlx::test]
    async fn numbers_clock_times_and_durations_read_as_typed(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        let input = read(
            &mut conn,
            "America/Toronto",
            &MORE,
            &raw(&[
                ("n", "12"),
                ("clock", "2026-03-08T02:30"),
                ("lead", "1 day 2 hours"),
            ]),
            &HashMap::new(),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(input.int("n"), Some(12));
        // A clock time stays as typed, even one the viewer's zone skips.
        assert_eq!(
            input.local_time("clock").unwrap().to_string(),
            "2026-03-08 02:30:00"
        );
        assert_eq!(input.text("lead"), "1 day 2 hours");

        let errors = read(
            &mut conn,
            "UTC",
            &MORE,
            &raw(&[("n", "-1"), ("clock", "soon"), ("lead", "a while")]),
            &HashMap::new(),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert_eq!(errors.get("n"), Some(&"Give a whole number."));
        assert_eq!(errors.get("clock"), Some(&"Give a date and time."));
        assert!(errors.contains_key("lead"));
    }

    #[test]
    fn the_view_marks_choices_and_renders_markdown_with_ticks() {
        let id = Uuid::new_v4();
        let values = HashMap::from([
            ("pick".to_string(), id.to_string()),
            ("notes".to_string(), "- [ ] a".to_string()),
            ("on".to_string(), "true".to_string()),
        ]);
        let form = view(
            &FIELDS,
            &values,
            &FieldErrors::new(),
            &choices(id),
            "/x/1".into(),
            "Save",
            "tok",
            Some("/x/1/tick"),
        );
        let pick = &form.fields[4];
        assert!(pick.choices[0].selected);
        assert!(form.fields[2].checked);
        let notes = form.fields[1].rendered.as_ref().unwrap();
        assert!(notes.html.contains("hx-post=\"/x/1/tick?field=notes\""));
        assert!(!form.has_diagram());
    }
}
