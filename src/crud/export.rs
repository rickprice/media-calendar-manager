//! CSV and Excel downloads of a list, exactly as on screen.
//!
//! An export has the screen's columns, order, filters and sort, only the rows the viewer may
//! see, times in the viewer's zone, and stops at [`MAX_ROWS`]. The handler writes it to the
//! audit log.

use rust_xlsxwriter::{Format, Workbook, XlsxError};

use super::list::{Cell, ListState, Row};

/// An export stops here (Q53).
pub const MAX_ROWS: i64 = 50_000;

/// The two download formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Csv,
    Xlsx,
}

impl ExportFormat {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "csv" => Some(Self::Csv),
            "xlsx" => Some(Self::Xlsx),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Xlsx => "xlsx",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Csv => "text/csv; charset=utf-8",
            Self::Xlsx => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        }
    }
}

/// A text cell that a spreadsheet would read as a formula gets a leading apostrophe.
pub fn defuse(text: &str) -> String {
    match text.chars().next() {
        Some('=' | '+' | '-' | '@' | '\t' | '\r') => format!("'{text}"),
        _ => text.to_string(),
    }
}

/// The list as CSV: a header row of labels, then one row per row, text cells defused.
pub fn csv(state: &ListState, rows: &[Row]) -> Result<Vec<u8>, csv::Error> {
    let mut out = csv::Writer::from_writer(Vec::new());
    out.write_record(state.columns.iter().map(|c| c.label))?;
    for row in rows {
        out.write_record(row.cells.iter().map(|cell| match cell {
            Cell::Text(_) => defuse(&cell.display()),
            other => other.display(),
        }))?;
    }
    out.into_inner().map_err(|err| err.into_error().into())
}

/// The list as an Excel workbook: real numbers, true/false and dates, text always as text.
pub fn xlsx(title: &str, state: &ListState, rows: &[Row]) -> Result<Vec<u8>, XlsxError> {
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    sheet.set_name(title.chars().take(31).collect::<String>())?;
    let bold = Format::new().set_bold();
    let when = Format::new().set_num_format("yyyy-mm-dd hh:mm");
    for (c, col) in state.columns.iter().enumerate() {
        sheet.write_string_with_format(0, c as u16, col.label, &bold)?;
    }
    for (r, row) in rows.iter().enumerate() {
        let r = r as u32 + 1;
        for (c, cell) in row.cells.iter().enumerate() {
            let c = c as u16;
            match cell {
                Cell::Text(Some(s)) => {
                    sheet.write_string(r, c, defuse(s))?;
                }
                Cell::Int(Some(n)) => {
                    sheet.write_number(r, c, *n as f64)?;
                }
                Cell::Bool(Some(b)) => {
                    sheet.write_boolean(r, c, *b)?;
                }
                Cell::Time(Some(t)) => {
                    sheet.write_datetime_with_format(r, c, t, &when)?;
                }
                _ => {}
            }
        }
    }
    sheet.set_freeze_panes(1, 0)?;
    sheet.autofit();
    book.save_to_buffer()
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDateTime;

    use super::*;
    use crate::crud::list::{Column, Kind};

    static COLUMNS: [Column; 4] = [
        Column {
            key: "name",
            label: "Name",
            sql: "x",
            kind: Kind::Text,
            shown: true,
        },
        Column {
            key: "n",
            label: "Count",
            sql: "x",
            kind: Kind::Int,
            shown: true,
        },
        Column {
            key: "ok",
            label: "OK",
            sql: "x",
            kind: Kind::Bool,
            shown: true,
        },
        Column {
            key: "at",
            label: "When",
            sql: "x",
            kind: Kind::Time,
            shown: true,
        },
    ];

    fn state() -> ListState {
        ListState {
            columns: COLUMNS.iter().collect(),
            sorts: vec![],
            filters: vec![],
            layout: crate::crud::grid::Layout::List,
            date: None,
        }
    }

    fn rows() -> Vec<Row> {
        vec![
            Row {
                id: "1".into(),
                cells: vec![
                    Cell::Text(Some("=HYPERLINK(\"http://evil\")".into())),
                    Cell::Int(Some(-3)),
                    Cell::Bool(Some(true)),
                    Cell::Time(Some(
                        NaiveDateTime::parse_from_str("2026-11-29 08:05", "%Y-%m-%d %H:%M")
                            .unwrap(),
                    )),
                ],
            },
            Row {
                id: "2".into(),
                cells: vec![
                    Cell::Text(Some("plain, with \"quotes\"\nand a line".into())),
                    Cell::Int(None),
                    Cell::Bool(None),
                    Cell::Time(None),
                ],
            },
        ]
    }

    #[test]
    fn formulas_are_defused() {
        for risky in ["=1+1", "+1", "-1", "@SUM(A1)", "\tx", "\rx"] {
            assert_eq!(defuse(risky), format!("'{risky}"));
        }
        assert_eq!(defuse("plain"), "plain");
        assert_eq!(defuse(""), "");
    }

    #[test]
    fn csv_has_labels_defused_text_and_plain_numbers() {
        let out = String::from_utf8(csv(&state(), &rows()).unwrap()).unwrap();
        let mut lines = out.lines();
        assert_eq!(lines.next(), Some("Name,Count,OK,When"));
        assert_eq!(
            lines.next(),
            Some("\"'=HYPERLINK(\"\"http://evil\"\")\",-3,Yes,2026-11-29 08:05")
        );
        assert!(out.contains("\"plain, with \"\"quotes\"\"\nand a line\",,,"));
    }

    #[test]
    fn xlsx_is_a_zip_workbook() {
        let out = xlsx("Users", &state(), &rows()).unwrap();
        assert_eq!(&out[..2], b"PK");
    }

    #[test]
    fn formats_parse() {
        assert_eq!(ExportFormat::parse("csv"), Some(ExportFormat::Csv));
        assert_eq!(ExportFormat::parse("xlsx"), Some(ExportFormat::Xlsx));
        assert_eq!(ExportFormat::parse("pdf"), None);
    }
}
