use std::fs;

use super::*;

#[test]
fn conversion_pins_external_private_includes_even_if_rendering_is_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let home = base.join("home");
    let project = base.join("project");
    let dir = project.join(".trk");
    let library = base.join("shared");
    for path in [&home, &dir, &library] {
        fs::create_dir_all(path).unwrap();
    }
    fs::write(home.join("config.toml"), "schema = 2\n").unwrap();
    let manifest = library.join("bundle.toml");
    fs::write(
        &manifest,
        r#"schema = 2
[exports.prompts]
notes = 'prompts.notes'
[prompts.notes]
source = 'file'
path = 'notes.j2'
"#,
    )
    .unwrap();
    let template = library.join("notes.j2");
    let private = library.join("rules.j2");
    fs::write(&template, "{% include 'rules.j2' %}").unwrap();
    fs::write(&private, "private guidance").unwrap();
    fs::write(dir.join("rules.j2"), "wrong owner").unwrap();
    let original = r#"schema = 2
[imports]
std = 'builtin:standard@1'
lib = '../../shared/bundle.toml'
[issues]
prefix = 'app'
[run]
worktrees = 'old-root'
[compute]
default = 'std.compute.normal'
[agents.custom]
extends = 'std.agents.researcher'
instructions = ['lib.prompts.notes']
[routes.research]
type = 'std.types.research'
agent = 'agents.custom'
workflow = 'std.workflows.notes'
[views.release]
query = 'epic=release'
"#;
    let path = dir.join("config.toml");
    fs::write(&path, original).unwrap();
    let mut blockers = Vec::new();
    let active = BTreeSet::from(["research".to_owned()]);
    let report = review(&home, &project, Some(&project), &active, &mut blockers);
    assert!(blockers.is_empty(), "{blockers:?}");
    for file in [manifest, template, private.clone()] {
        assert_eq!(
            report["files"][file.to_str().unwrap()],
            digest(&fs::read(file).unwrap())
        );
    }
    assert!(!report.to_string().contains("private guidance"));
    let converted = conversion(&home, &project, &report).unwrap().unwrap();
    assert!(converted.contains("../../shared/bundle.toml"));
    assert!(!converted.contains("old-root"));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    fs::write(private, "private guidance{# revised #}").unwrap();
    assert!(conversion(&home, &project, &report).is_err());

    check_epics(&report, &json!({"release":"release-2"}), &mut blockers);
    assert!(blockers.iter().any(|s| s.contains("renamed epic")));
}

#[test]
fn a_matching_route_cannot_mask_inherited_verification() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let project = home.join("repo");
    fs::create_dir_all(project.join(".trk")).unwrap();
    fs::write(
        home.join("config.toml"),
        "schema = 2\n[run]\nverify = 'new command'\n",
    )
    .unwrap();
    fs::write(
        project.join(".trk/config.toml"),
        "schema = 2\nuse = 'std.compositions.local'\n[imports]\nstd = 'builtin:standard@1'\n",
    )
    .unwrap();
    let mut blockers = Vec::new();
    let active = BTreeSet::from(["research".to_owned()]);
    let report = review(&home, &project, Some(&project), &active, &mut blockers);
    assert!(
        blockers.iter().any(|s| s.contains("settings.run.verify")),
        "{blockers:?}"
    );
    assert!(!report.to_string().contains("new command"));
    assert!(conversion(&home, &project, &report).is_err());
}
