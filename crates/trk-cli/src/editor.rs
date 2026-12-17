//! Interactive editing: metadata and ordered multiline answer sections are TOML
//! front matter between `+++` lines. Legacy descriptions remain the markdown body.
//! Validation failures reopen the document without saving any issue changes.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write;
use std::process::Command;

use trk_app::tracking::issues::EditorCatalog;
use trk_core::error::{Code, Error, Result};
use trk_core::repository::{Checkout, Repository};

pub(crate) fn is_tty() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// The destination is selected before opening the editor, never parsed from
/// the draft. First-use checkouts have a path but no inventory entry yet.
pub(crate) enum Target<'a> {
    Create {
        checkout: Option<&'a Checkout>,
        label: Option<&'a str>,
    },
    Edit(Option<&'a Repository>),
}

impl<'a> Target<'a> {
    fn context(self) -> (Option<&'a Checkout>, String) {
        let (checkout, label, hint) = match self {
            Self::Create { checkout, label } => (
                checkout,
                label,
                "Cancel and run trk create --repo PATH for a checkout, or omit --repo for none.",
            ),
            Self::Edit(repo) => (
                repo.map(|r| &r.checkout),
                repo.and_then(|r| r.label.as_deref()),
                "To move, cancel and use trk edit ID --repo PATH or --clear-repo.",
            ),
        };
        // Escape control characters: even a newline in a Git path must not
        // introduce front matter or close the block.
        let name = match checkout {
            None => "No repository".to_owned(),
            Some(repo) => {
                let root = &repo.primary_root;
                let label = label.unwrap_or_else(|| crate::render::repo_name(root));
                format!("{label:?} ({root:?})")
            }
        };
        (
            checkout,
            format!("# Repository: {name}\n# Read-only here. {hint}\n"),
        )
    }
}

/// The authored fields of an issue, as edited.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Doc {
    pub title: String,
    pub priority: String,
    pub issue_type: String,
    pub epic: String,
    pub difficulty: String,
    pub tags: BTreeSet<String>,
    pub description: String,
    pub answers: Option<Vec<(String, String)>>,
}

fn toml_str(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

impl Doc {
    /// Retain unmatched historical answers until the author explicitly removes
    /// them. Validation rejects them rather than silently discarding text.
    pub(crate) fn set_fields(&mut self, fields: &[String]) {
        let mut old = self.answers.take().unwrap_or_default();
        let mut answers = Vec::with_capacity(fields.len() + old.len());
        for field in fields {
            let text = old
                .iter()
                .position(|(name, _)| name == field)
                .map(|index| old.remove(index).1)
                .unwrap_or_default();
            answers.push((field.clone(), text));
        }
        answers.extend(old);
        self.answers = Some(answers);
    }
}

fn multiline(s: &str) -> String {
    use toml_writer::ToTomlValue as _;
    toml_writer::TomlStringBuilder::new(s)
        .as_ml_basic()
        .to_toml_value()
}

fn document(header: &str, d: &Doc, catalog: &BTreeMap<String, String>) -> String {
    let mut s = format!("+++\n{header}");
    let _ = writeln!(s, "title    = {}", toml_str(&d.title));
    let _ = writeln!(
        s,
        "priority = {}  # P0 urgent, P1 high, P2 normal, P3 low",
        toml_str(&d.priority)
    );
    let _ = writeln!(s, "type     = {}", toml_str(&d.issue_type));
    let _ = writeln!(
        s,
        "epic     = {}  # existing active epic; empty clears it",
        toml_str(&d.epic)
    );
    let _ = writeln!(
        s,
        "difficulty = {}  # small, standard or hard; empty clears it (not priority)",
        toml_str(&d.difficulty)
    );
    s.push_str("tags     = [");
    for (index, tag) in d.tags.iter().enumerate() {
        if index > 0 {
            s.push_str(", ");
        }
        s.push_str(&toml_str(tag));
    }
    s.push_str("]  # configured tags; empty clears them\n");
    s.push_str("# Allowed tags (definitions stay in the selected catalog):\n");
    if catalog.is_empty() {
        s.push_str("#   none configured\n");
    }
    for (name, instructions) in catalog {
        let _ = writeln!(s, "#   {name}");
        for line in instructions.lines() {
            let _ = writeln!(s, "#     {line}");
        }
    }
    for name in d.tags.iter().filter(|name| !catalog.contains_key(*name)) {
        let _ = writeln!(
            s,
            "#   {name}: definition removed; retain or remove this assignment"
        );
    }
    if let Some(answers) = &d.answers {
        s.push_str(
            "# Each field requires a nonblank answer. Edit text inside the triple quotes.\n",
        );
        if answers.is_empty() {
            s.push_str("fields = []\n");
        }
        for (name, text) in answers {
            let _ = writeln!(
                s,
                "\n[[fields]]\nname = {}\ntext = {}",
                toml_str(name),
                multiline(text)
            );
        }
    }
    s.push_str("+++\n");
    s.push_str(&d.description);
    if !d.description.ends_with('\n') {
        s.push('\n');
    }
    s
}

pub(crate) fn parse(doc: &str) -> Result<Doc> {
    let bad = |m: String| Error::new(Code::BadArgs, m);
    let rest = doc
        .trim_start()
        .strip_prefix("+++")
        .ok_or_else(|| bad("the file must start with a +++ front matter block".into()))?;
    // A multiline answer may itself contain a +++ line. Only a delimiter after
    // a complete TOML document closes the front matter.
    let mut first_error = None;
    let mut parsed = None;
    for (index, _) in rest.match_indices("\n+++") {
        let tail = &rest[index + 4..];
        if !tail.is_empty() && !tail.starts_with('\n') && !tail.starts_with("\r\n") {
            continue;
        }
        match toml::from_str::<toml::Table>(&rest[..index]) {
            Ok(table) => {
                parsed = Some((table, tail));
                break;
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    let (mut table, body) = parsed.ok_or_else(|| {
        bad(first_error.map_or_else(
            || "front matter is not closed with +++".into(),
            |error| format!("front matter: {error}"),
        ))
    })?;
    if !table.contains_key("type") {
        return Err(bad("front matter requires 'type'".into()));
    }
    let mut d = Doc {
        description: body.trim().to_string(),
        ..Default::default()
    };
    if let Some(tags) = table.remove("tags") {
        let tags = tags
            .as_array()
            .ok_or_else(|| bad("'tags' must be an array of strings".into()))?;
        for tag in tags {
            let tag = tag
                .as_str()
                .ok_or_else(|| bad("'tags' must be an array of strings".into()))?;
            d.tags.insert(tag.to_owned());
        }
    }
    if let Some(fields) = table.remove("fields") {
        let fields = fields
            .as_array()
            .ok_or_else(|| bad("'fields' must contain named text sections".into()))?;
        let mut answers = Vec::with_capacity(fields.len());
        for field in fields {
            let section = field
                .as_table()
                .ok_or_else(|| bad("each field requires 'name' and 'text' strings".into()))?;
            let name = section.get("name").and_then(toml::Value::as_str);
            let text = section.get("text").and_then(toml::Value::as_str);
            match (name, text) {
                (Some(name), Some(text)) if section.len() == 2 => {
                    answers.push((name.to_owned(), text.to_owned()));
                }
                _ => {
                    return Err(bad(
                        "each field requires only 'name' and 'text' strings".into()
                    ));
                }
            }
        }
        d.answers = Some(answers);
    }
    for (k, v) in table {
        let v = match v {
            toml::Value::String(s) => s,
            other => other.to_string(),
        };
        match k.as_str() {
            "title" => d.title = v,
            "priority" => d.priority = v,
            "type" => d.issue_type = v,
            "epic" => d.epic = v,
            "difficulty" => d.difficulty = v,
            "repo" | "repository" => {
                return Err(bad("the repository is read-only in the editor".into()));
            }
            other => return Err(bad(format!("unknown key '{other}' in the front matter"))),
        }
    }
    Ok(d)
}

/// Open `$EDITOR` on the document until `apply` accepts it. Returns `apply`'s result.
pub(crate) fn edit_loop<T>(
    catalog: &EditorCatalog,
    initial: &Doc,
    target: Target<'_>,
    mut apply: impl FnMut(Doc) -> Result<T>,
) -> Result<T> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    let file = tempfile::Builder::new()
        .prefix("trk-")
        .suffix(".md")
        .tempfile()?;
    let path = file.path();
    let mut displayed_type = initial.issue_type.trim().to_owned();
    let mut displayed_fields = initial.answers.is_some();
    let (checkout, header) = target.context();
    let mut doc = document(&header, initial, &catalog.tags);
    loop {
        std::fs::File::create(path)?.write_all(doc.as_bytes())?;
        let status = Command::new("sh")
            .arg("-c")
            .arg(format!("{editor} \"$1\""))
            .arg("sh")
            .arg(path)
            .status()?;
        if !status.success() {
            return Err(Error::new(
                Code::BadArgs,
                "editor exited with an error; nothing saved",
            ));
        }
        let edited = std::fs::read_to_string(path)?;
        if edited.trim().is_empty() {
            return Err(Error::new(Code::BadArgs, "empty file; nothing saved"));
        }
        // Remove only our leading comments, never similarly named answer text.
        let mut cleaned = if let Some(mut rest) = edited.strip_prefix("+++\n") {
            while rest.starts_with("# error:")
                || rest.starts_with("# Repository:")
                || rest.starts_with("# Read-only here.")
            {
                rest = rest.split_once('\n').map_or("", |(_, tail)| tail);
            }
            format!("+++\n{rest}")
        } else {
            edited
        };
        let result = parse(&cleaned).and_then(|mut d| {
            if displayed_fields && d.answers.is_none() {
                d.answers = Some(Vec::new());
            }
            if d.issue_type.trim() != displayed_type
                && let Some(fields) = catalog.fields.get(d.issue_type.trim())
            {
                d.set_fields(fields);
                d.issue_type.trim().clone_into(&mut displayed_type);
                displayed_fields = true;
                // Prepare missing target sections without dropping historical
                // text, but let validation accept a complete draft on this save.
                cleaned = document("", &d, &catalog.tags);
            }
            if let Some(checkout) = checkout {
                checkout.check_metadata()?;
            }
            apply(d)
        });
        match result {
            Ok(v) => return Ok(v),
            Err(e) => {
                let mut errors = vec![e.message()];
                if let Error::Coded(coded) = &e {
                    for key in ["missing", "blank", "duplicate", "unknown"] {
                        if let Some(values) =
                            coded.detail.get(key).and_then(serde_json::Value::as_array)
                            && !values.is_empty()
                        {
                            errors.push(format!(
                                "{key}: {}",
                                values
                                    .iter()
                                    .map(|v| v.as_str().unwrap_or(""))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ));
                        }
                    }
                }
                if let Some(h) = e.hint() {
                    errors.push(format!("hint: {h}"));
                }
                let mut notes = String::new();
                for line in errors.iter().flat_map(|error| error.lines()) {
                    let _ = writeln!(notes, "# error: {line}");
                }
                // Keep what the user typed; put the errors where they will be seen.
                doc = match cleaned.trim_start().strip_prefix("+++") {
                    Some(rest) => {
                        format!("+++\n{notes}{header}{}\n", rest.trim_start_matches('\n'))
                    }
                    None => format!("{notes}{header}{cleaned}\n"),
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let d = Doc {
            title: "Say \"hello\"".into(),
            priority: "P1".into(),
            issue_type: "change".into(),
            epic: "reliability".into(),
            difficulty: "hard".into(),
            tags: BTreeSet::from(["orphan".into(), "quoted \"tag\"".into()]),
            description: "Some context\n\nMore.".into(),
            answers: None,
        };
        let checkout = Checkout {
            primary_root: "/work/api\n+++\nextra = true".into(),
            git_common_dir: "/work/git".into(),
            git_identity: "identity".into(),
        };
        let (_, header) = Target::Create {
            checkout: Some(&checkout),
            label: Some("API\nteam"),
        }
        .context();
        let text = document(&header, &d, &BTreeMap::new());
        assert!(text.contains(r#""API\nteam" ("/work/api\n+++\nextra = true")"#));
        let mut structured = d.clone();
        structured.description.clear();
        structured.answers = Some(vec![
            (
                "scope".into(),
                "  first\n\n+++\n# error: authored\n\"\"\"\\n\r\t\u{0001}\nlast  \n".into(),
            ),
            ("acceptance_criteria".into(), "second".into()),
        ]);
        assert_eq!(
            parse(&document(&header, &structured, &BTreeMap::new())).unwrap(),
            structured
        );
        assert_eq!(parse(&text).unwrap(), d);
        assert!(parse("no front matter").is_err());
        assert!(parse("+++\nowner = \"x\"\n+++\n").is_err());
        assert!(parse("+++\ntitle = \"Missing type\"\n+++\n").is_err());
    }

    #[test]
    fn answer_strings_roundtrip_and_remain_multiline_editable() {
        let controls: String = (0..=0x1f).chain([0x7f]).map(char::from).collect();
        for answer in [
            "",
            "first\nsecond",
            "\nleading and trailing\n",
            "\" \"\" \"\"\" \"\"\"\"",
            "\\ \\n \\\nend\\",
            "+++\ninside\n+++\n",
            "café → ✓",
            controls.as_str(),
        ] {
            let d = Doc {
                issue_type: "change".into(),
                answers: Some(vec![("scope".into(), answer.into())]),
                ..Default::default()
            };
            let text = document("", &d, &BTreeMap::new());
            assert!(text.contains("text = \"\"\""), "{text}");
            assert_eq!(parse(&text).unwrap(), d, "{answer:?}");
            if answer == "first\nsecond" {
                assert!(text.contains("first\nsecond"));
                let edited = text.replace("first\nsecond", "first\ninserted\nsecond");
                assert_eq!(
                    parse(&edited).unwrap().answers.unwrap()[0].1,
                    "first\ninserted\nsecond"
                );
            }
        }
    }

    #[test]
    fn malformed_answer_sections_keep_bad_args_errors() {
        for source in [
            "type = 'change'\nfields = 'bad'",
            "type = 'change'\nfields = [1]",
            "type = 'change'\nfields = [{name = 'scope', text = 1}]",
            "type = 'change'\nfields = [{name = 'scope', text = '', extra = ''}]",
            "type = 'change'\n[[fields]]\nname = 'scope'\ntext = \"\"\"\nunterminated",
        ] {
            let error = parse(&format!("+++\n{source}\n+++\n")).unwrap_err();
            assert_eq!(error.code(), Code::BadArgs);
        }
    }

    #[test]
    fn empty_tags_roundtrip() {
        let d = Doc {
            issue_type: "change".into(),
            ..Default::default()
        };
        assert_eq!(parse(&document("", &d, &BTreeMap::new())).unwrap(), d);
        assert!(
            parse("+++\ntype = \"change\"\n+++\n")
                .unwrap()
                .tags
                .is_empty()
        );
    }

    #[test]
    fn tags_deduplicate() {
        let d = parse("+++\ntype = \"change\"\ntags = [\"z\", \"a\", \"z\"]\n+++\n").unwrap();
        assert_eq!(d.tags, BTreeSet::from(["a".into(), "z".into()]));
    }

    #[test]
    fn tags_require_string_array() {
        for value in [
            "\"tag\"",
            "1",
            "{}",
            "[1]",
            "[\"tag\", false]",
            "[[\"tag\"]]",
        ] {
            let error =
                parse(&format!("+++\ntype = \"change\"\ntags = {value}\n+++\n")).unwrap_err();
            assert_eq!(error.code(), Code::BadArgs);
            assert!(
                error
                    .message()
                    .contains("'tags' must be an array of strings")
            );
        }
    }

    #[test]
    fn catalog_instructions_are_literal_comments_and_stale_tags_remain_removable() {
        let d = Doc {
            issue_type: "change".into(),
            tags: BTreeSet::from(["retired".into()]),
            ..Default::default()
        };
        let catalog = BTreeMap::from([(
            "measure-first".into(),
            "Measure {{ literal }}\n+++\nthen compare".into(),
        )]);
        let text = document("", &d, &catalog);
        assert!(text.contains(
            "#   measure-first\n#     Measure {{ literal }}\n#     +++\n#     then compare"
        ));
        assert!(text.contains("retired: definition removed"));
        assert_eq!(parse(&text).unwrap(), d);
        let cleared = text.replace("tags     = [\"retired\"]", "tags     = []");
        assert!(parse(&cleared).unwrap().tags.is_empty());
    }
}
