//! Tables, as kubectl writes them.

use serde_json::Value;

use crate::jsonpath::show;

/// Between two columns, and the least width of one with it.
const GAP: usize = 3;
const LEAST: usize = 6;

#[derive(Default)]
pub struct Table {
    /// From the rows before, so later ones stay in line.
    widths: Vec<usize>,
}

impl Table {
    pub fn lines(&mut self, rows: &[Vec<String>]) -> String {
        for row in rows {
            self.widths.resize(self.widths.len().max(row.len()), LEAST);
            for (width, cell) in self.widths.iter_mut().zip(row) {
                *width = (*width).max(cell.chars().count() + GAP);
            }
        }
        let mut text = String::new();
        for row in rows {
            for (number, (cell, width)) in row.iter().zip(&self.widths).enumerate() {
                text.push_str(cell);
                if number + 1 < row.len() {
                    text.extend(std::iter::repeat_n(' ', width - cell.chars().count()));
                }
            }
            text.push('\n');
        }
        text
    }
}

pub fn table(rows: &[Vec<String>]) -> String {
    Table::default().lines(rows)
}

/// One line for each value.
pub fn cell(value: &Value) -> String {
    let text = match value {
        Value::Null => "<none>".to_string(),
        value => show(value),
    };
    match text.split_once(['\n', '\r']) {
        Some((first, _)) => format!("{first}..."),
        None => text,
    }
}

/// Labels as `a=b,c=d`.
pub fn pairs(value: &Value) -> String {
    let pairs = value.as_object().into_iter().flatten();
    let pairs: Vec<String> = pairs.map(|(name, value)| format!("{name}={}", show(value))).collect();
    if pairs.is_empty() { "<none>".to_string() } else { pairs.join(",") }
}

pub fn json(value: &Value) -> String {
    use serde::Serialize;
    let mut text = Vec::new();
    let form = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut writer = serde_json::Serializer::with_formatter(&mut text, form);
    value.serialize(&mut writer).expect("plain data can be written");
    String::from_utf8(text).expect("JSON is text") + "\n"
}

pub fn yaml(value: &Value) -> String {
    serde_yaml_ng::to_string(value).expect("plain data can be written")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn columns_are_in_line() {
        let rows =
            [["NAME", "READY", "AGE"], ["web-1", "1/1", "5d"]].map(|row| row.map(String::from).to_vec());
        let mut table = Table::default();
        assert_eq!(table.lines(&rows), "NAME    READY   AGE\nweb-1   1/1     5d\n");
        assert_eq!(table.lines(&[vec!["a".into(), "b".into(), "c".into()]]), "a       b       c\n");
        assert_eq!(cell(&json!("a\nb")), "a...");
    }

    #[test]
    fn objects_keep_their_meaning_in_yaml() {
        let object = json!({"a": ["1", "true", "null", "x: y", "a\nb\n", "", "2026-01-01T00:00:00Z", "0o7", "- a"], "b": 5});
        assert_eq!(serde_yaml_ng::from_str::<Value>(&yaml(&object)).unwrap(), object);
    }
}
