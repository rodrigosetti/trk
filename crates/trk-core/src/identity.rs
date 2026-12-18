//! Exact keys in managed claim and run records. Imports can retain older keys:
//! the native issue alphabet and UUID generation rules apply at creation only.

use std::fmt;
use std::ops::Deref;

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use serde::{Deserialize, Serialize};

use crate::{Code, Error, Result};

macro_rules! exact_key {
    ($name:ident, $kind:literal) => {
        #[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl TryFrom<String> for $name {
            type Error = &'static str;

            fn try_from(key: String) -> std::result::Result<Self, Self::Error> {
                if key.is_empty() || key.contains('\0') {
                    return Err(concat!("empty or NUL-containing ", $kind, " ID"));
                }
                Ok(Self(key))
            }
        }

        impl $name {
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl Deref for $name {
            type Target = str;
            fn deref(&self) -> &str {
                self.as_str()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl From<$name> for String {
            fn from(key: $name) -> Self {
                key.0
            }
        }

        impl FromSql for $name {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                Self::try_from(String::column_result(value)?)
                    .map_err(|msg| FromSqlError::Other(msg.into()))
            }
        }

        impl ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                self.0.to_sql()
            }
        }
    };
}

exact_key!(IssueId, "issue");
exact_key!(RunId, "run");

/// Positive `SQLite` integer. Never recycle a generation on exhaustion.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(try_from = "i64")]
pub struct AuthorityGeneration(i64);

impl TryFrom<i64> for AuthorityGeneration {
    type Error = &'static str;

    fn try_from(value: i64) -> std::result::Result<Self, Self::Error> {
        if value > 0 {
            Ok(Self(value))
        } else {
            Err("authority generation must be positive")
        }
    }
}

impl AuthorityGeneration {
    pub const INITIAL: Self = Self(1);

    #[must_use]
    pub const fn get(self) -> i64 {
        self.0
    }

    pub(crate) fn successor(self) -> Result<Self> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or_else(|| Error::new(Code::InvalidState, "run authority generation exhausted"))
    }
}

impl fmt::Display for AuthorityGeneration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromSql for AuthorityGeneration {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Self::try_from(i64::column_result(value)?).map_err(|msg| FromSqlError::Other(msg.into()))
    }
}

impl ToSql for AuthorityGeneration {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        self.0.to_sql()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::RunAuthority;

    #[test]
    fn exact_keys_survive_sql_and_json() {
        for text in ["0000a", "old-ABC", "04kq7"] {
            let id = IssueId::column_result(ValueRef::Text(text.as_bytes())).unwrap();
            let encoded = serde_json::to_string(&id).unwrap();
            assert_eq!(encoded, format!("\"{text}\""));
            assert_eq!(serde_json::from_str::<IssueId>(&encoded).unwrap(), id);
        }
        let json = r#"{"run_id":"import-ABC","generation":1}"#;
        let authority: RunAuthority = serde_json::from_str(json).unwrap();
        assert_eq!(authority.generation, Some(AuthorityGeneration::INITIAL));
        assert_eq!(serde_json::to_string(&authority).unwrap(), json);
        for bad in ["", "a\0b"] {
            assert!(IssueId::try_from(bad.to_owned()).is_err());
            assert!(RunId::column_result(ValueRef::Text(bad.as_bytes())).is_err());
        }
    }

    #[test]
    fn generation_bounds_are_enforced_on_read_and_restore() {
        for bad in [i64::MIN, -1, 0] {
            assert!(AuthorityGeneration::column_result(ValueRef::Integer(bad)).is_err());
            assert!(serde_json::from_str::<AuthorityGeneration>(&bad.to_string()).is_err());
        }
        let last = AuthorityGeneration::try_from(i64::MAX - 1)
            .unwrap()
            .successor()
            .unwrap();
        assert_eq!(last.get(), i64::MAX);
        assert!(last.successor().is_err());
    }
}
