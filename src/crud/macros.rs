//! Small macros for tables whose rows live company-wide: ticking a Markdown checklist in a
//! text field, and archiving a live row.

/// A Markdown field's text, locked for a checklist tick, from a company-wide table.
macro_rules! markdown_fields {
    ($table:literal, $($field:literal),+) => {
        async fn text(
            conn: &mut PgConnection,
            id: Uuid,
            field: &str,
        ) -> Result<Option<String>, sqlx::Error> {
            match field {
                $($field => sqlx::query_scalar!(
                    "SELECT " + $field + " AS \"text!\" FROM " + $table
                        + " WHERE pkid = $1 AND archived_at IS NULL FOR UPDATE",
                    id
                )
                .fetch_optional(conn)
                .await,)+
                _ => Ok(None),
            }
        }

        async fn set_text(
            conn: &mut PgConnection,
            id: Uuid,
            field: &str,
            text: &str,
        ) -> Result<(), sqlx::Error> {
            match field {
                $($field => {
                    sqlx::query!(
                        "UPDATE " + $table + " SET " + $field + " = $2 WHERE pkid = $1",
                        id,
                        text
                    )
                    .execute(conn)
                    .await?;
                })+
                _ => {}
            }
            Ok(())
        }
    };
}

/// Archives a live row of a company-wide table.
macro_rules! archive_row {
    ($table:literal) => {
        async fn archive(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
            let done = sqlx::query!(
                "UPDATE "
                    + $table
                    + " SET archived_at = now() WHERE pkid = $1 AND archived_at IS NULL",
                id
            )
            .execute(conn)
            .await?;
            Ok(done.rows_affected() == 1)
        }
    };
}

pub(crate) use archive_row;
pub(crate) use markdown_fields;
