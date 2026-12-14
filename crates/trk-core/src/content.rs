//! Filing-time issue content, independent of catalog resolution and presentation.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Code, Error, Result};

/// A resolved type's filing contract. Policy is typed for admission; the
/// catalog's opaque provenance is saved with the answers for historical reads.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FieldList {
    pub repository: crate::config_v2::RepositoryPolicy,
    pub fields: Vec<String>,
    pub origin: Value,
}

/// Original author text, never a rendered summary or today's type definition.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IssueContent {
    LegacyDescription {
        text: String,
    },
    Fields {
        fields: Vec<String>,
        origin: Value,
        answers: BTreeMap<String, String>,
    },
}

impl IssueContent {
    /// Legacy text remains exclusively in the existing description column.
    pub(crate) fn storage_json(&self) -> Result<Option<String>> {
        match self {
            Self::LegacyDescription { .. } => Ok(None),
            Self::Fields { .. } => Ok(Some(serde_json::to_string(self)?)),
        }
    }
}

impl FieldList {
    pub(crate) fn validate(
        &self,
        issue_type: &str,
        answers: Vec<(String, String)>,
    ) -> Result<IssueContent> {
        let required: BTreeSet<_> = self.fields.iter().map(String::as_str).collect();
        if required.len() != self.fields.len() || required.iter().any(|name| name.trim().is_empty())
        {
            return Err(
                Error::new(Code::InvalidField, "invalid resolved field list")
                    .with_detail("type", issue_type)
                    .with_detail("origin", self.origin.clone()),
            );
        }
        let mut values = BTreeMap::new();
        let mut duplicate = Vec::new();
        for (name, text) in answers {
            match values.entry(name) {
                Entry::Occupied(entry) => duplicate.push(entry.key().clone()),
                Entry::Vacant(entry) => {
                    entry.insert(text);
                }
            }
        }
        let missing: Vec<_> = self
            .fields
            .iter()
            .filter(|name| !values.contains_key(*name))
            .collect();
        let blank: Vec<_> = values
            .iter()
            .filter(|(_, text)| text.trim().is_empty())
            .map(|(name, _)| name)
            .collect();
        let unknown: Vec<_> = values
            .keys()
            .filter(|name| !required.contains(name.as_str()))
            .collect();
        if !missing.is_empty() || !blank.is_empty() || !duplicate.is_empty() || !unknown.is_empty()
        {
            return Err(Error::new(
                Code::InvalidField,
                format!("invalid answers for type '{issue_type}'"),
            )
            .with_detail("type", issue_type)
            .with_detail("origin", self.origin.clone())
            .with_detail("allowed", serde_json::json!(self.fields))
            .with_detail("missing", serde_json::json!(missing))
            .with_detail("blank", serde_json::json!(blank))
            .with_detail("duplicate", serde_json::json!(duplicate))
            .with_detail("unknown", serde_json::json!(unknown))
            .with_hint(format!(
                "inspect the resolved fields for type '{issue_type}'; supply exactly one nonblank text answer per field"
            )));
        }
        Ok(IssueContent::Fields {
            fields: self.fields.clone(),
            origin: self.origin.clone(),
            answers: values,
        })
    }
}
