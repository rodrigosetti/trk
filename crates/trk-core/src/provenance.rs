//! Offline import ledger. Keys are opaque: event numbers, issue IDs, and
//! composite source keys must all retain their original spelling.

use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::json;

use crate::error::{Code, Error, Result};
use crate::store::Ctx;

#[derive(Debug, PartialEq, Eq)]
pub struct ImportMapping {
    pub entity_kind: String,
    pub old_key: String,
    pub destination_key: String,
    /// Untranslated payload or hash-bound evidence, if applicable.
    pub original: Option<Vec<u8>>,
}

impl ImportMapping {
    /// Record how an exact `path:ID` qualifier in this source's prose was
    /// resolved at import. The `source_path` row belongs to the **origin**
    /// ledger: `old_key` is the authored path (relative or absolute), and
    /// `destination_key` is the target's opaque source token. `.` and `./`
    /// always mean the origin itself and need no row.
    #[must_use]
    pub fn source_path(path: &str, target_source: &str) -> Self {
        Self {
            entity_kind: "source_path".into(),
            old_key: path.into(),
            destination_key: target_source.into(),
            original: None,
        }
    }
}

/// An issue translation from a single immutable import source.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ImportedIssue {
    pub source: String,
    pub old_id: String,
    pub id: String,
}

impl Ctx<'_> {
    /// Resolve a historical issue key in this installation's ledger only.
    /// `source` is an exact import token, not a path or a repository name.
    ///
    /// # Errors
    /// Reports missing or ambiguous historical keys and database failures.
    pub fn lookup_imported_issue(
        &self,
        old_id: &str,
        source: Option<&str>,
    ) -> Result<ImportedIssue> {
        let mut stmt = self.conn.prepare(
            "SELECT source_token, old_key, issue_id FROM import_mapping
             WHERE entity_kind = 'issue' AND old_key = ?1
               AND (?2 IS NULL OR source_token = ?2)
             ORDER BY source_token",
        )?;
        let mut matches = stmt.query_map(params![old_id, source], |row| {
            Ok(ImportedIssue {
                source: row.get(0)?,
                old_id: row.get(1)?,
                id: row.get(2)?,
            })
        })?;
        let Some(first) = matches.next().transpose()? else {
            return Err(Error::new(
                Code::NotFound,
                format!("no imported issue matches '{old_id}'"),
            )
            .with_detail("old_id", old_id)
            .with_detail("source", json!(source))
            .with_hint("check the exact old ID and source token in the import report"));
        };
        let Some(second) = matches.next().transpose()? else {
            return Ok(first);
        };
        let mut candidates = vec![first, second];
        for candidate in matches {
            candidates.push(candidate?);
        }
        Err(Error::new(
            Code::AmbiguousReference,
            format!("'{old_id}' was imported from more than one source"),
        )
        .with_detail("old_id", old_id)
        .with_detail("candidates", json!(candidates))
        .with_hint("repeat the lookup with --source TOKEN from the candidates"))
    }

    /// Resolve a path from the issue's original ledger, not its current
    /// repository. Even a globally unique old key cannot supply a missing path.
    pub(crate) fn lookup_imported_reference(
        &self,
        origin: &str,
        path: &str,
        old_id: &str,
    ) -> Result<ImportedIssue> {
        let source = self
            .conn
            .query_row(
                "SELECT CASE WHEN ?2 IN ('.', './') THEN origin.source_token
                             ELSE path.destination_key END
                 FROM import_mapping origin
                 LEFT JOIN import_mapping path ON path.source_token = origin.source_token
                      AND path.entity_kind = 'source_path' AND path.old_key = ?2
                 WHERE origin.issue_id = ?1",
                params![origin, path],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        if let Some(source) = source {
            return self.lookup_imported_issue(old_id, Some(&source));
        }

        // Diagnose ambiguity without choosing a candidate or loading the
        // entire list of matching issues for every occurrence in the text.
        let ambiguous: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM import_mapping
             WHERE entity_kind = 'issue' AND old_key = ?1 LIMIT 1 OFFSET 1)",
            [old_id],
            |row| row.get(0),
        )?;
        if ambiguous {
            Err(Error::new(
                Code::AmbiguousReference,
                format!(
                    "ambiguous '{old_id}': multiple imports and no recorded source for '{path}'"
                ),
            ))
        } else {
            Err(Error::new(
                Code::NotFound,
                format!("no recorded import source for '{path}'"),
            ))
        }
    }

    ///
    /// # Errors
    /// Returns a database error if the stored fingerprint cannot be read.
    pub fn import_fingerprint(&self, source: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT fingerprint FROM import_source WHERE token = ?1",
                [source],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Record the complete source ledger in the candidate's write transaction.
    /// Never append to a prior source, even if the new keys would be distinct.
    ///
    /// # Errors
    /// Rejects a previously recorded source or a failed ledger insertion.
    pub fn record_import(
        &self,
        source: &str,
        fingerprint: &str,
        mappings: &[ImportMapping],
    ) -> Result<()> {
        if self.import_fingerprint(source)?.is_some() {
            return Err(Error::new(
                Code::InvalidState,
                "source already recorded; compare its snapshot fingerprint before importing",
            ));
        }
        self.conn.execute(
            "INSERT INTO import_source(token, fingerprint) VALUES (?1, ?2)",
            [source, fingerprint],
        )?;
        let mut insert = self.conn.prepare(
            "INSERT INTO import_mapping(source_token, entity_kind, old_key, destination_key, original)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for mapping in mappings {
            insert.execute(params![
                source,
                mapping.entity_kind,
                mapping.old_key,
                mapping.destination_key,
                mapping.original
            ])?;
        }
        Ok(())
    }

    /// Translate both ends inside the candidate write, after recording the
    /// source ledgers. Never fall back to a similarly spelled live ID. An
    /// unknown source, missing issue or cycle aborts the import transaction.
    ///
    /// # Errors
    /// Reports unresolved endpoints, cycles and database failures.
    pub fn import_dependency(
        &self,
        blocker: (&str, &str),
        dependent: (&str, &str),
    ) -> Result<bool> {
        let mut lookup = self.conn.prepare(
            "SELECT i.id FROM import_mapping m JOIN issue i ON i.id = m.issue_id
             WHERE m.source_token = ?1 AND m.entity_kind = 'issue' AND m.old_key = ?2",
        )?;
        let mut resolve = |(source, key): (&str, &str)| -> Result<String> {
            lookup
                .query_row([source, key], |row| row.get(0))
                .optional()?
                .ok_or_else(|| {
                    Error::new(
                        Code::InvalidState,
                        format!("unresolved dependency endpoint {source}:{key}"),
                    )
                    .with_hint("supply the missing source and issue mapping before importing")
                })
        };
        self.dep_insert(&resolve(blocker)?, &resolve(dependent)?)
    }

    ///
    /// # Errors
    /// Returns a database error if the mapping cannot be read or decoded.
    pub fn import_mapping(
        &self,
        source: &str,
        kind: &str,
        key: &str,
    ) -> Result<Option<ImportMapping>> {
        Ok(self
            .conn
            .query_row(
                "SELECT entity_kind, old_key, destination_key, original FROM import_mapping
             WHERE source_token = ?1 AND entity_kind = ?2 AND old_key = ?3",
                [source, kind, key],
                |row| {
                    Ok(ImportMapping {
                        entity_kind: row.get(0)?,
                        old_key: row.get(1)?,
                        destination_key: row.get(2)?,
                        original: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }
}
