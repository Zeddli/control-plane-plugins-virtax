//! What a plugin answers when it is called.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use lockstep_types::{Record, Value};

/// The bytes virtax takes of an answer (`lockstep_host::limits::ANSWER`).
const MOST: usize = 64 << 10;

/// The bytes of a message or of a text with `length` bytes, as a field of the
/// message it is in: a number, its own length and itself.
fn field(length: usize) -> usize {
    let long = u64::try_from(length).unwrap_or(u64::MAX);
    1 + prost::encoding::encoded_len_varint(long) + length
}

/// A table: its rows in the order they were added, each some texts by name.
/// `vx` shows it with the names over the columns. All of it may take up 64 KiB:
/// a call whose answer is longer is refused, and whoever called is told so.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Answer {
    rows: Vec<Record>,
    /// The rows that were added, and their bytes as virtax reads them. Once
    /// they are more than it takes no other is kept, so that a plugin with
    /// little memory can still say why it does not answer.
    added: usize,
    bytes: usize,
}

impl Answer {
    /// One with no row yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a row: the values by their names, in the order they are to be
    /// shown.
    pub fn row(&mut self, values: &[(&str, &str)]) {
        // A text that is empty is no field at all.
        let text = |text: &str| match text.len() {
            0 => 0,
            length => field(length),
        };
        let bytes = values.iter();
        let bytes = bytes.map(|(name, value)| field(text(name) + text(value)));
        self.bytes += field(bytes.sum());
        self.added += 1;
        if self.bytes > MOST {
            return;
        }
        let values = values
            .iter()
            .map(|(name, value)| Value {
                name: String::from(*name),
                value: String::from(*value),
            })
            .collect();
        self.rows.push(Record { values });
    }

    /// The value of each row under `name`, in the order of the rows: empty
    /// where a row has none.
    pub fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.rows.iter().map(move |row| {
            row.values
                .iter()
                .find(|value| value.name == name)
                .map_or("", |value| value.value.as_str())
        })
    }

    /// This answer, unless it is longer than virtax takes: why it is not told,
    /// then.
    pub(crate) fn fitting(self) -> Result<Self, String> {
        let Self { added, bytes, .. } = self;
        if bytes > MOST {
            return Err(format!(
                "the answer has {added} rows and {bytes} bytes, and may have {MOST}: ask for less of it"
            ));
        }
        Ok(self)
    }

    /// What a call came to, as virtax reads it. Words that are longer than it
    /// takes are cut.
    #[cfg(any(target_arch = "wasm32", test))]
    pub(crate) fn told(answered: Result<Self, String>) -> lockstep_types::Answer {
        match answered.and_then(Self::fitting) {
            Ok(Self { rows, .. }) => lockstep_types::Answer {
                refused: None,
                rows,
            },
            Err(why) => lockstep_types::Answer {
                refused: Some(crate::verdict::cut(why)),
                rows: Vec::new(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use prost::Message;

    use super::*;

    #[test]
    fn a_table_has_its_rows_in_the_order_they_came() {
        let mut answer = Answer::new();
        answer.row(&[("team", "red"), ("machines", "2")]);
        answer.row(&[("team", "blue")]);
        assert_eq!(answer.values("team").collect::<Vec<_>>(), ["red", "blue"]);
        assert_eq!(answer.values("machines").collect::<Vec<_>>(), ["2", ""]);
        let told = Answer::told(Ok(answer.clone()));
        assert_eq!((told.refused, told.rows), (None, answer.rows));
    }

    #[test]
    fn a_call_is_refused_in_words() {
        let told = Answer::told(Err(String::from("no such team")));
        assert_eq!(told.refused.as_deref(), Some("no such team"));
        assert!(told.rows.is_empty());
        let told = Answer::told(Err("é".repeat(2000)));
        assert_eq!(told.refused.map(|words| words.len()), Some(1024));
    }

    #[test]
    fn an_answer_that_is_too_long_is_refused_in_words() {
        let mut answer = Answer::new();
        while answer.clone().fitting().is_ok() {
            answer.row(&[("team", &"x".repeat(1000))]);
        }
        assert_eq!((answer.rows.len(), answer.added), (64, 65));
        // What is past the length is counted and not kept.
        answer.row(&[("team", "blue")]);
        assert_eq!((answer.rows.len(), answer.added), (64, 66));
        let told = Answer::told(Ok(answer));
        assert!(told.rows.is_empty());
        let why = told.refused.expect("it is refused");
        assert!(why.starts_with("the answer has 66 rows and 65"), "{why}");
    }

    #[test]
    fn an_answer_counts_its_bytes_as_virtax_does() {
        let mut answer = Answer::new();
        let long = "x".repeat(200);
        for row in [
            &[][..],
            &[("", "")],
            &[("team", "")],
            &[("", "blue"), ("team", "é")],
            &[("team", &long), (&long, &long), ("machines", "2")],
            &[("team", &"x".repeat(20_000))],
        ] {
            answer.row(row);
            let rows = answer.rows.clone();
            let told = lockstep_types::Answer {
                refused: None,
                rows,
            };
            assert_eq!(answer.bytes, told.encoded_len(), "{row:?}");
        }
        assert_eq!(answer.rows.len(), 6);
    }
}
