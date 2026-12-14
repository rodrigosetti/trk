//! Offline import ledger. Keys are opaque: event numbers, issue IDs, and
//! composite source keys must all retain their original spelling.

use rusqlite::{OptionalExtension, params};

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

impl Ctx<'_> {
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
