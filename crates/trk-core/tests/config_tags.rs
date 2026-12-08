use std::collections::BTreeMap;
use std::path::Path;

use trk_core::config::{ConfigDir, UserConfig};
use trk_core::config_v2::Manifest;
use trk_core::config_v2::effective_settings::EffectiveSettings;
use trk_core::config_v2::graph::ImportGraph;
use trk_core::config_v2::resources::EmbeddedBundle;

const TAGS: &str =
    "[tags]\nz9 = 'last'\nmeasure-first = '''\n Measure first.\n{{ literal }}\n'''\na = 'first'\n";

#[test]
fn tag_descriptions_roundtrip_without_normalization_in_both_grammars() {
    let legacy: UserConfig = toml::from_str(TAGS).unwrap();
    let legacy_roundtrip: UserConfig = toml::from_str(&toml::to_string(&legacy).unwrap()).unwrap();
    let schema2 =
        Manifest::parse(Path::new("config.toml"), &format!("schema = 2\n{TAGS}")).unwrap();
    let schema2_roundtrip = Manifest::parse(
        Path::new("config.toml"),
        &toml::to_string(&schema2).unwrap(),
    )
    .unwrap();
    for tags in [
        legacy.tags,
        legacy_roundtrip.tags,
        schema2.tags,
        schema2_roundtrip.tags,
    ] {
        assert_eq!(
            tags.keys().map(String::as_str).collect::<Vec<_>>(),
            ["a", "measure-first", "z9"]
        );
        assert_eq!(tags["measure-first"], " Measure first.\n{{ literal }}\n");
    }
}

#[test]
fn legacy_tags_are_project_only_even_when_user_catalog_is_present() {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("user");
    std::fs::create_dir(&user).unwrap();
    std::fs::write(
        user.join("config.toml"),
        "[tags]\nuser-only = 'User'\na = 'User override'\n",
    )
    .unwrap();
    let config = ConfigDir::with_user_dir(dir.path().join("project"), Some(user));
    assert!(config.parse_user_config("").unwrap().tags.is_empty());
    assert_eq!(config.parse_user_config(TAGS).unwrap().tags["a"], "first");
    assert!(
        !config
            .parse_user_config(TAGS)
            .unwrap()
            .tags
            .contains_key("user-only")
    );
}

#[test]
fn schema2_tags_ignore_user_and_imported_catalogs_and_record_project_origin() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("config.toml");
    let user = dir.path().join("user.toml");
    std::fs::write(
        &user,
        "schema = 2\n[tags]\nuser-only = 'User'\na = 'User override'\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("bundle.toml"),
        "schema = 2\n[tags]\nimport-only = 'Imported'\na = 'Import override'\n",
    )
    .unwrap();
    let provider = BTreeMap::<String, EmbeddedBundle>::new();
    let user = ImportGraph::load(&user, &provider).unwrap();
    for authored in ["", TAGS] {
        std::fs::write(
            &project,
            format!("schema = 2\n[imports]\ncustom = './bundle.toml'\n{authored}"),
        )
        .unwrap();
        let graph = ImportGraph::load(&project, &provider).unwrap();
        let settings = EffectiveSettings::resolve(Some(&user), &graph);
        if authored.is_empty() {
            assert!(settings.tags.is_empty());
        } else {
            assert_eq!(settings.tags.len(), 3);
            assert_eq!(settings.tags["a"], "first");
            assert!(
                settings
                    .provenance
                    .contains_key(&vec!["tags".into(), "a".into()])
            );
        }
    }
}
