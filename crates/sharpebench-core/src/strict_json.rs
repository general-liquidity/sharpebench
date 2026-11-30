//! A strict reader for the public report types.
//!
//! The derived `Deserialize` impls of the report types are lenient on purpose:
//! several fields carry `#[serde(default)]` so that older documents still load,
//! and most report structs accept keys they do not know. A consumer that
//! imports a report as evidence needs the opposite. [`from_str_strict`]
//! accepts a document only when it is exactly what this build writes for the
//! value it parses to, and otherwise names the first key that differs:
//!
//! - a key the type does not have is [`StrictJsonError::UnknownKey`];
//! - a key the type would write but the document omits, including one a
//!   lenient reader would fill with a default, is [`StrictJsonError::MissingKey`];
//! - a key that appears twice in one object is [`StrictJsonError::DuplicateKey`],
//!   where a lenient reader keeps the last value;
//! - a value the type reads but would write differently, such as `1` for a
//!   float field or an explicit `null` the writer omits, is
//!   [`StrictJsonError::NonCanonical`].
//!
//! The check is structural: the document is parsed, deserialized, serialized
//! again, and the two JSON trees compared. It applies to any type that both
//! serializes and deserializes, and is meant for [`crate::CompositeScore`]
//! boards, [`crate::headline::Headline`] records,
//! [`crate::forecast::ForecastQualityReport`] and
//! [`crate::leaderboard_export::LeaderboardExport`]. Floats compare as the
//! values `serde_json` parses, which round-trip exactly under this crate's
//! `float_roundtrip` feature.
//!
//! # What it cannot see
//!
//! Several report fields are written only when they hold a value
//! (`skip_serializing_if = "Option::is_none"`), among them the refusal and
//! error texts of a [`crate::CompositeScore`]. For such a field, a document
//! without the key is the writer's own form of `None`, so a stripped key reads
//! as `None` and passes. The reader proves a document is canonical, not that
//! it is the document the producer wrote; carry a digest of the bytes for that.

use std::fmt;

use serde::de::{DeserializeOwned, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Why a document was refused by [`from_str_strict`]. Paths are JSON
/// Pointers (RFC 6901) into the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StrictJsonError {
    /// The text is not JSON.
    Syntax { detail: String },
    /// One object names the same key twice.
    DuplicateKey { path: String },
    /// The JSON does not have the type's shape: a wrong type, a value the
    /// type refuses, or a key the type's own reader rejects.
    Malformed { detail: String },
    /// The document has a key the type does not write.
    UnknownKey { path: String },
    /// The type writes a key the document does not have.
    MissingKey { path: String },
    /// The value at `path` reads, but this build would write it differently.
    NonCanonical { path: String },
}

impl fmt::Display for StrictJsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax { detail } => write!(f, "not JSON: {detail}"),
            Self::DuplicateKey { path } => write!(f, "duplicate key at {path}"),
            Self::Malformed { detail } => write!(f, "malformed document: {detail}"),
            Self::UnknownKey { path } => write!(f, "unknown key at {path}"),
            Self::MissingKey { path } => write!(f, "missing key at {path}"),
            Self::NonCanonical { path } => {
                write!(f, "value at {path} is not the form this build writes")
            }
        }
    }
}

impl std::error::Error for StrictJsonError {}

/// Parse `text` as a `T`, refusing anything this build would not write for
/// the value it parses to. See the module documentation for each refusal.
pub fn from_str_strict<T: DeserializeOwned + Serialize>(text: &str) -> Result<T, StrictJsonError> {
    let document = parse_without_duplicates(text)?;
    let value: T =
        serde_json::from_value(document.clone()).map_err(|error| StrictJsonError::Malformed {
            detail: error.to_string(),
        })?;
    let written = serde_json::to_value(&value).map_err(|error| StrictJsonError::Malformed {
        detail: error.to_string(),
    })?;
    compare(&document, &written, &mut String::new())?;
    Ok(value)
}

/// The escaped JSON Pointer token for an object key.
fn token(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn compare(document: &Value, written: &Value, path: &mut String) -> Result<(), StrictJsonError> {
    match (document, written) {
        (Value::Object(have), Value::Object(want)) => {
            // Document order first, so the reported key is the first one a
            // reader of the document meets.
            for (key, value) in have {
                let len = path.len();
                path.push('/');
                path.push_str(&token(key));
                match want.get(key) {
                    Some(expected) => compare(value, expected, path)?,
                    None if value.is_null() => {
                        return Err(StrictJsonError::NonCanonical { path: path.clone() })
                    }
                    None => return Err(StrictJsonError::UnknownKey { path: path.clone() }),
                }
                path.truncate(len);
            }
            if let Some(key) = want.keys().find(|key| !have.contains_key(*key)) {
                path.push('/');
                path.push_str(&token(key));
                return Err(StrictJsonError::MissingKey { path: path.clone() });
            }
            Ok(())
        }
        (Value::Array(have), Value::Array(want)) if have.len() == want.len() => {
            for (index, (value, expected)) in have.iter().zip(want).enumerate() {
                let len = path.len();
                path.push('/');
                path.push_str(&index.to_string());
                compare(value, expected, path)?;
                path.truncate(len);
            }
            Ok(())
        }
        _ if document == written => Ok(()),
        _ => Err(StrictJsonError::NonCanonical {
            path: if path.is_empty() {
                String::from("/")
            } else {
                path.clone()
            },
        }),
    }
}

/// Parse into a `Value`, refusing an object with a repeated key.
fn parse_without_duplicates(text: &str) -> Result<Value, StrictJsonError> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let parsed = Unique::deserialize(&mut deserializer).and_then(|unique| {
        deserializer.end()?;
        Ok(unique)
    });
    match parsed {
        Ok(Unique(value)) => Ok(value),
        Err(error) => match error.to_string().strip_prefix(DUPLICATE) {
            Some(rest) => Err(StrictJsonError::DuplicateKey {
                path: rest
                    .rsplit_once('\0')
                    .map_or(rest, |(path, _)| path)
                    .to_string(),
            }),
            None => Err(StrictJsonError::Syntax {
                detail: error.to_string(),
            }),
        },
    }
}

/// Marks a duplicate-key error raised by [`Unique`], followed by the pointer.
const DUPLICATE: &str = "strict-json duplicate key ";

/// A `Value` whose objects may not repeat a key. Paths are built on the way
/// out of the recursion, so the visitor needs no shared state.
struct Unique(Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueVisitor).map(Unique)
    }
}

struct UniqueVisitor;

/// Prefix a child token onto the pointer of a duplicate found below it.
fn nest<E: serde::de::Error>(error: E, child: &str) -> E {
    let text = error.to_string();
    match text.strip_prefix(DUPLICATE) {
        Some(rest) => E::custom(format!("{DUPLICATE}/{child}{rest}")),
        None => error,
    }
}

impl<'de> Visitor<'de> for UniqueVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_string()))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        loop {
            let index = items.len().to_string();
            match seq.next_element::<Unique>() {
                Ok(Some(Unique(value))) => items.push(value),
                Ok(None) => return Ok(Value::Array(items)),
                Err(error) => return Err(nest(error, &index)),
            }
        }
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut members = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            let child = token(&key);
            if members.contains_key(&key) {
                // End the path before serde_json appends its source position.
                // The last NUL is ours even when the key itself contains one.
                return Err(serde::de::Error::custom(format!("{DUPLICATE}/{child}\0")));
            }
            let Unique(value) = map.next_value::<Unique>().map_err(|e| nest(e, &child))?;
            members.insert(key, value);
        }
        Ok(Value::Object(members))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Row {
        id: String,
        value: f64,
        #[serde(default)]
        note: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra: Option<u32>,
    }

    const CANONICAL: &str = r#"{"id":"a","value":1.5,"note":null}"#;

    #[test]
    fn a_canonical_document_reads() {
        let row: Row = from_str_strict(CANONICAL).expect("canonical");
        assert_eq!(row.value, 1.5);
        let rows: Vec<Row> = from_str_strict(&format!("[{CANONICAL},{CANONICAL}]")).expect("rows");
        assert_eq!(rows.len(), 2);
        let with_extra: Row =
            from_str_strict(r#"{"id":"a","value":1.5,"note":null,"extra":3}"#).expect("extra");
        assert_eq!(with_extra.extra, Some(3));
    }

    #[test]
    fn an_unknown_key_is_named() {
        assert_eq!(
            from_str_strict::<Row>(r#"{"id":"a","value":1.5,"note":null,"bonus":1}"#),
            Err(StrictJsonError::UnknownKey {
                path: "/bonus".into()
            })
        );
        assert_eq!(
            from_str_strict::<Vec<Row>>(&format!(
                r#"[{CANONICAL},{{"id":"a","value":1.5,"note":null,"a/b~":1}}]"#
            )),
            Err(StrictJsonError::UnknownKey {
                path: "/1/a~1b~0".into()
            })
        );
    }

    #[test]
    fn a_defaulted_key_left_out_is_missing() {
        assert_eq!(
            from_str_strict::<Row>(r#"{"id":"a","value":1.5}"#),
            Err(StrictJsonError::MissingKey {
                path: "/note".into()
            })
        );
    }

    #[test]
    fn a_duplicate_key_is_refused_with_its_path() {
        assert_eq!(
            from_str_strict::<Row>(r#"{"id":"a","id":"b","value":1.5,"note":null}"#),
            Err(StrictJsonError::DuplicateKey { path: "/id".into() })
        );
        assert_eq!(
            from_str_strict::<Vec<Row>>(&format!(
                r#"[{CANONICAL},{{"id":"a","value":1.5,"note":null,"note":null}}]"#
            )),
            Err(StrictJsonError::DuplicateKey {
                path: "/1/note".into()
            })
        );
    }

    #[test]
    fn a_duplicate_path_retains_location_like_text_and_nul() {
        let text = r#"[{"nested at line 42":{"key\u0000 at line 8 column 3":0,"key\u0000 at line 8 column 3":1}}]"#;
        assert_eq!(
            parse_without_duplicates(text),
            Err(StrictJsonError::DuplicateKey {
                path: "/0/nested at line 42/key\0 at line 8 column 3".into(),
            })
        );
    }

    #[test]
    fn the_visitor_describes_the_input_it_accepts() {
        struct Expectation;

        impl fmt::Display for Expectation {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                UniqueVisitor.expecting(formatter)
            }
        }

        assert_eq!(Expectation.to_string(), "any JSON value");
    }

    #[test]
    fn non_canonical_values_are_refused() {
        assert_eq!(
            from_str_strict::<Row>(r#"{"id":"a","value":1,"note":null}"#),
            Err(StrictJsonError::NonCanonical {
                path: "/value".into()
            })
        );
        assert_eq!(
            from_str_strict::<Row>(r#"{"id":"a","value":1.5,"note":null,"extra":null}"#),
            Err(StrictJsonError::NonCanonical {
                path: "/extra".into()
            })
        );
    }

    #[test]
    fn syntax_and_shape_errors_are_typed() {
        assert!(matches!(
            from_str_strict::<Row>("{"),
            Err(StrictJsonError::Syntax { .. })
        ));
        assert!(matches!(
            from_str_strict::<Row>(&format!("{CANONICAL} trailing")),
            Err(StrictJsonError::Syntax { .. })
        ));
        assert!(matches!(
            from_str_strict::<Row>(r#"{"id":1,"value":1.5,"note":null}"#),
            Err(StrictJsonError::Malformed { .. })
        ));
    }

    #[test]
    fn negative_integers_and_collapsed_arrays_are_compared() {
        #[derive(Debug, Serialize, Deserialize)]
        struct Counts {
            delta: i64,
            ids: std::collections::BTreeSet<u32>,
        }
        let read: Counts = from_str_strict(r#"{"delta":-3,"ids":[1,2]}"#).expect("canonical");
        assert_eq!(read.delta, -3);
        // A set reads [1, 1] as {1} and writes [1]: the lengths differ.
        assert_eq!(
            from_str_strict::<Counts>(r#"{"delta":-3,"ids":[1,1]}"#).err(),
            Some(StrictJsonError::NonCanonical {
                path: "/ids".into()
            })
        );
        // Out of order reads, but is not the order the set writes.
        assert_eq!(
            from_str_strict::<Counts>(r#"{"delta":-3,"ids":[2,1]}"#).err(),
            Some(StrictJsonError::NonCanonical {
                path: "/ids/0".into()
            })
        );
    }

    #[test]
    fn errors_render_their_path() {
        let rendered = StrictJsonError::MissingKey {
            path: "/note".into(),
        }
        .to_string();
        assert!(rendered.contains("/note"), "{rendered}");
    }
}
