use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use tempfile::TempDir;
use trk_core::config;
use trk_core::config_v2::effective_settings::{EffectiveSettings, SettingOrigin, resolve_settings};
use trk_core::config_v2::graph::ImportGraph;
use trk_core::config_v2::resources::EmbeddedBundle;
use trk_core::config_v2::settings::{LauncherDriver, StartOutput};

struct Fixture {
    dir: TempDir,
    provider: BTreeMap<String, EmbeddedBundle>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            provider: BTreeMap::new(),
        }
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        fs::write(&path, text).unwrap();
        path
    }

    fn graph(&self, name: &str, text: &str) -> ImportGraph<'_> {
        ImportGraph::load(&self.write(name, text), &self.provider).unwrap()
    }
}

fn key(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

fn names(names: &Option<Vec<trk_core::config_v2::Name>>) -> Option<Vec<&str>> {
    names
        .as_ref()
        .map(|names| names.iter().map(|name| name.as_str()).collect())
}

fn source(graph: &ImportGraph<'_>, field: &[&str]) -> SettingOrigin {
    SettingOrigin::Source(graph.location(&graph.root, field))
}

#[test]
fn ordinary_builtins_match_legacy_without_a_legacy_default_type() {
    let fixture = Fixture::new();
    let project = fixture.graph("project.toml", "schema = 2\n");
    let settings = EffectiveSettings::resolve(None, &project);
    let claims = config::ClaimsSection::default();
    let wait = config::WaitSection::default();
    let queue = config::CheckSection::default();
    let run = config::RunSection::default();
    let skill = config::SkillSection::default();

    assert_eq!(settings.user.email, None);
    assert_eq!(settings.issues.default_type, None);
    assert_eq!(
        settings.claims.agent_lease.as_deref(),
        Some(claims.agent_lease.as_str())
    );
    assert_eq!(settings.wait.chat_resume, Some(wait.chat_resume));
    assert_eq!(
        settings.queue.interval.as_deref(),
        Some(queue.interval.as_str())
    );
    assert_eq!(
        settings.queue.timeout.as_deref(),
        Some(queue.timeout.as_str())
    );
    assert_eq!(settings.queue.max_wakes, Some(queue.max_wakes));
    assert_eq!(settings.queue.start_if_gone, Some(queue.start_if_gone));
    assert_eq!(settings.queue.gc, Some(queue.gc));
    assert_eq!(
        settings.queue.gc_grace.as_deref(),
        Some(queue.gc_grace.as_str())
    );
    assert_eq!(
        settings.run.worktrees.as_deref(),
        Some(run.worktrees.as_str())
    );
    assert_eq!(settings.run.base, run.base);
    assert_eq!(settings.run.verify.as_deref(), Some(run.verify.as_str()));
    assert_eq!(settings.skill.path.as_deref(), Some(skill.path.as_str()));
    assert_eq!(settings.skill.links, Some(skill.links));
    assert_eq!(settings.launcher.use_profiles, None);
    assert_eq!(settings.launcher.send_delay, Some(5));
    assert_eq!(settings.launcher.send_retries, Some(10));
    assert_eq!(settings.launcher.send_retry_delay, Some(3));
    assert!(settings.launcher.profiles.is_empty());
    assert!(settings.views.is_empty());
    for field in [
        &["issues", "default_type"][..],
        &["wait", "chat_resume"],
        &["queue", "gc"],
        &["run", "base"],
        &["skill", "links"],
        &["launcher", "send_delay"],
        &["launcher", "use"],
    ] {
        assert_eq!(settings.provenance[&key(field)], [SettingOrigin::Builtin]);
    }
}

#[test]
fn root_scalars_resolve_builtin_then_user_then_project_with_exact_origins() {
    let fixture = Fixture::new();
    let user = fixture.graph(
        "user.toml",
        r#"
schema = 2
[user]
email = "user@example.com"
[issues]
default_type = "investigation"
[claims]
agent_lease = "2h"
[queue]
interval = "1m"
timeout = "8m"
[run]
base = "develop"
verify = "user-check"
[skill]
path = "user-skills"
[launcher]
send_retries = 7
"#,
    );
    let project = fixture.graph(
        "project.toml",
        r#"
schema = 2
[user]
email = "project@example.com"
[queue]
interval = "2m"
[run]
verify = "project-check"
[launcher]
send_delay = 9
"#,
    );
    let settings = resolve_settings(Some(&user), &project);

    assert_eq!(settings.user.email.as_deref(), Some("project@example.com"));
    assert_eq!(
        settings
            .issues
            .default_type
            .as_ref()
            .map(|name| name.as_str()),
        Some("investigation")
    );
    assert_eq!(settings.claims.agent_lease.as_deref(), Some("2h"));
    assert_eq!(settings.queue.interval.as_deref(), Some("2m"));
    assert_eq!(settings.queue.timeout.as_deref(), Some("8m"));
    assert_eq!(settings.run.base.as_deref(), Some("develop"));
    assert_eq!(settings.run.verify.as_deref(), Some("project-check"));
    assert_eq!(settings.skill.path.as_deref(), Some("user-skills"));
    assert_eq!(settings.launcher.send_delay, Some(9));
    assert_eq!(settings.launcher.send_retries, Some(7));
    let interval = ["queue", "interval"];
    assert_eq!(
        settings.provenance[&key(&interval)],
        [
            SettingOrigin::Builtin,
            source(&user, &interval),
            source(&project, &interval),
        ]
    );
    let default_type = ["issues", "default_type"];
    assert_eq!(
        settings.provenance[&key(&default_type)],
        [SettingOrigin::Builtin, source(&user, &default_type),]
    );
    let SettingOrigin::Source(origin) = settings.provenance[&key(&interval)].last().unwrap() else {
        panic!("expected authored queue interval origin");
    };
    assert_eq!(
        &project.source(&project.root)[origin.span.clone()],
        "\"2m\""
    );
}

#[test]
fn authored_false_zero_and_empty_values_are_replacements_not_omissions() {
    let fixture = Fixture::new();
    let user = fixture.graph(
        "user.toml",
        r#"
schema = 2
[user]
email = "someone@example.com"
[queue]
max_wakes = 12
[run]
base = "main"
verify = "check"
[skill]
links = ["old"]
[launcher]
use = ["terminal"]
"#,
    );
    let project = fixture.graph(
        "project.toml",
        r#"
schema = 2
[user]
email = ""
[claims]
agent_lease = ""
[wait]
chat_resume = false
[queue]
interval = ""
timeout = ""
max_wakes = 0
start_if_gone = false
gc = false
gc_grace = ""
[run]
worktrees = ""
base = ""
verify = ""
[skill]
path = ""
links = []
[launcher]
use = []
send_delay = 0
send_retries = 0
send_retry_delay = 0
[launcher.profiles.terminal]
name = ""
name_chars = ""
name_max = 0
available = []
start = []
[views.empty]
query = ""
fields = []
sort = ""
limit = 0
"#,
    );
    let settings = resolve_settings(Some(&user), &project);
    assert_eq!(settings.user.email.as_deref(), Some(""));
    assert_eq!(settings.claims.agent_lease.as_deref(), Some(""));
    assert_eq!(settings.wait.chat_resume, Some(false));
    assert_eq!(settings.queue.interval.as_deref(), Some(""));
    assert_eq!(settings.queue.timeout.as_deref(), Some(""));
    assert_eq!(settings.queue.max_wakes, Some(0));
    assert_eq!(settings.queue.start_if_gone, Some(false));
    assert_eq!(settings.queue.gc, Some(false));
    assert_eq!(settings.queue.gc_grace.as_deref(), Some(""));
    assert_eq!(settings.run.worktrees.as_deref(), Some(""));
    assert_eq!(settings.run.base.as_deref(), Some(""));
    assert_eq!(settings.run.verify.as_deref(), Some(""));
    assert_eq!(settings.skill.path.as_deref(), Some(""));
    assert_eq!(settings.skill.links, Some(vec![]));
    assert_eq!(names(&settings.launcher.use_profiles), Some(vec![]));
    assert_eq!(settings.launcher.send_delay, Some(0));
    assert_eq!(settings.launcher.send_retries, Some(0));
    assert_eq!(settings.launcher.send_retry_delay, Some(0));
    let profile = settings.launcher.profiles.values().next().unwrap();
    assert_eq!(profile.name.as_deref(), Some(""));
    assert_eq!(profile.name_chars.as_deref(), Some(""));
    assert_eq!(profile.name_max, Some(0));
    assert_eq!(profile.available, Some(vec![]));
    assert_eq!(profile.start, Some(vec![]));
    assert_eq!(profile.send_delay, Some(0));
    let view = settings.views.values().next().unwrap();
    assert_eq!(view.query.as_deref(), Some(""));
    assert_eq!(view.fields, Some(vec![]));
    assert_eq!(view.sort.as_deref(), Some(""));
    assert_eq!(view.limit, Some(0));
    let field = ["queue", "max_wakes"];
    assert_eq!(
        settings.provenance[&key(&field)],
        [
            SettingOrigin::Builtin,
            source(&user, &field),
            source(&project, &field),
        ]
    );
}

#[test]
fn imported_settings_never_contribute_values_or_origins() {
    let fixture = Fixture::new();
    fixture.write(
        "bundle.toml",
        r#"
schema = 2
[user]
email = "import@example.com"
[issues]
default_type = "imported"
[wait]
chat_resume = false
[queue]
max_wakes = 0
[capacity]
slots = 1
[run]
verify = "import-command"
[skill]
path = "import-skill"
[launcher]
use = ["imported"]
send_delay = 999
[launcher.profiles.imported]
start = ["unselected-operation"]
[views.imported]
query = "all"
"#,
    );
    let user = fixture.graph(
        "user.toml",
        r#"
schema = 2
[imports]
shared = "bundle.toml"
"#,
    );
    let project = fixture.graph(
        "project.toml",
        r#"
schema = 2
[imports]
shared = "bundle.toml"
"#,
    );
    let settings = resolve_settings(Some(&user), &project);
    assert_eq!(settings.user.email, None);
    assert_eq!(settings.issues.default_type, None);
    assert_eq!(settings.wait.chat_resume, Some(true));
    assert_eq!(settings.queue.max_wakes, Some(5));
    assert_eq!(settings.queue.start_if_gone, Some(true));
    assert_eq!(settings.capacity.slots, None);
    assert_eq!(settings.run.verify.as_deref(), Some(""));
    assert_eq!(settings.skill.path.as_deref(), Some(".agents/skills/trk"));
    assert_eq!(settings.launcher.use_profiles, None);
    assert_eq!(settings.launcher.send_delay, Some(5));
    assert!(settings.launcher.profiles.is_empty());
    assert!(settings.views.is_empty());
    for chain in settings.provenance.values() {
        for origin in chain {
            if let SettingOrigin::Source(origin) = origin {
                assert_eq!(origin.bundle, user.root);
            }
        }
    }
}

#[test]
fn lists_replace_and_named_launcher_collisions_clear_hidden_operations() {
    let fixture = Fixture::new();
    let user = fixture.graph(
        "user.toml",
        r#"
schema = 2
[skill]
links = ["one", "two"]
[launcher]
use = ["same", "retained"]
send_delay = 8
[launcher.profiles.same]
driver = "herdr"
name = "old-{id}"
start = ["old", "--privileged"]
send = ["old-send"]
focus = ["old-focus"]
start_output = "json"
send_delay = 99
[launcher.profiles.retained]
start = ["retained"]
send_delay = 11
[views.shared]
query = "status:open"
fields = ["id", "title"]
sort = "priority"
limit = 20
[views.retained]
query = "status:closed"
"#,
    );
    let project = fixture.graph(
        "project.toml",
        r#"
schema = 2
[skill]
links = ["replacement"]
[launcher]
use = ["same"]
send_delay = 2
[launcher.profiles.same]
start = ["new"]
attach = ["new-attach", "{name}"]
[views.shared]
fields = ["title"]
limit = 0
"#,
    );
    let settings = resolve_settings(Some(&user), &project);
    assert_eq!(settings.skill.links, Some(vec!["replacement".into()]));
    assert_eq!(names(&settings.launcher.use_profiles), Some(vec!["same"]));
    let profile = settings
        .launcher
        .profiles
        .iter()
        .find(|(name, _)| name.as_str() == "same")
        .unwrap()
        .1;
    assert_eq!(profile.start, Some(vec!["new".into()]));
    assert_eq!(
        profile.attach,
        Some(vec!["new-attach".into(), "{name}".into()])
    );
    assert!(profile.driver.is_none());
    assert_eq!(profile.send, None);
    assert_eq!(profile.focus, None);
    assert_eq!(profile.name.as_deref(), Some("trk-{id}"));
    assert_eq!(profile.name_chars.as_deref(), Some("a-z0-9_-"));
    assert_eq!(profile.name_max, Some(32));
    assert!(matches!(profile.start_output, Some(StartOutput::Line)));
    assert_eq!(profile.send_delay, Some(2));
    assert_eq!(profile.send_retries, Some(10));
    let retained = settings
        .launcher
        .profiles
        .iter()
        .find(|(name, _)| name.as_str() == "retained")
        .unwrap()
        .1;
    assert_eq!(retained.start, Some(vec!["retained".into()]));
    assert_eq!(retained.send_delay, Some(11));
    let view = settings
        .views
        .iter()
        .find(|(name, _)| name.as_str() == "shared")
        .unwrap()
        .1;
    assert_eq!(view.query.as_deref(), Some("status:open"));
    assert_eq!(view.fields, Some(vec!["title".into()]));
    assert_eq!(view.sort.as_deref(), Some("priority"));
    assert_eq!(view.limit, Some(0));
    assert!(
        settings
            .views
            .keys()
            .any(|name| name.as_str() == "retained")
    );

    let start = ["launcher", "profiles", "same", "start"];
    assert_eq!(
        settings.provenance[&key(&start)],
        [
            SettingOrigin::Builtin,
            source(&user, &start),
            source(&project, &start),
        ]
    );
    let send = ["launcher", "profiles", "same", "send"];
    assert_eq!(
        settings.provenance[&key(&send)],
        [
            SettingOrigin::Builtin,
            source(&user, &send),
            source(&project, &["launcher", "profiles", "same"]),
        ]
    );
    let fields = ["views", "shared", "fields"];
    assert_eq!(
        settings.provenance[&key(&fields)],
        [
            SettingOrigin::Builtin,
            source(&user, &fields),
            source(&project, &fields),
        ]
    );
    let query = ["views", "shared", "query"];
    assert_eq!(
        settings.provenance[&key(&query)],
        [SettingOrigin::Builtin, source(&user, &query)]
    );
}

#[test]
fn a_whole_empty_profile_replacement_removes_even_a_builtin_driver() {
    let fixture = Fixture::new();
    let user = fixture.graph(
        "user.toml",
        r#"
schema = 2
[launcher.profiles.shared]
driver = "herdr"
start = ["start"]
"#,
    );
    let project = fixture.graph(
        "project.toml",
        r#"
schema = 2
[launcher.profiles.shared]
"#,
    );
    let before = resolve_settings(None, &user);
    assert!(matches!(
        before.launcher.profiles.values().next().unwrap().driver,
        Some(LauncherDriver::Herdr)
    ));
    let settings = resolve_settings(Some(&user), &project);
    let profile = settings.launcher.profiles.values().next().unwrap();
    assert!(profile.driver.is_none());
    assert_eq!(profile.start, None);
    assert_eq!(profile.send_delay, Some(5));
    let field = ["launcher", "profiles", "shared", "driver"];
    assert_eq!(
        settings.provenance[&key(&field)],
        [
            SettingOrigin::Builtin,
            source(&user, &field),
            source(&project, &["launcher", "profiles", "shared"]),
        ]
    );
}

#[test]
fn cleared_profile_timing_uses_final_global_values_with_layer_ordered_origins() {
    let fixture = Fixture::new();
    let user = fixture.graph(
        "user.toml",
        r#"
schema = 2
[launcher]
send_delay = 8
[launcher.profiles.cleared]
send_delay = 99
[launcher.profiles.explicit]
send_delay = 11
[launcher.profiles.fallback]
"#,
    );
    let project = fixture.graph(
        "project.toml",
        r#"
schema = 2
[launcher]
send_delay = 2
[launcher.profiles.cleared]
"#,
    );
    let settings = resolve_settings(Some(&user), &project);
    let profile = |name: &str| {
        settings
            .launcher
            .profiles
            .iter()
            .find(|(key, _)| key.as_str() == name)
            .unwrap()
            .1
    };
    assert_eq!(profile("cleared").send_delay, Some(2));
    assert_eq!(profile("fallback").send_delay, Some(2));
    assert_eq!(profile("explicit").send_delay, Some(11));
    let global = ["launcher", "send_delay"];
    let cleared = ["launcher", "profiles", "cleared", "send_delay"];
    assert_eq!(
        settings.provenance[&key(&cleared)],
        [
            SettingOrigin::Builtin,
            source(&user, &global),
            source(&user, &cleared),
            source(&project, &global),
            source(&project, &["launcher", "profiles", "cleared"]),
        ]
    );
    let fallback = ["launcher", "profiles", "fallback", "send_delay"];
    assert_eq!(
        settings.provenance[&key(&fallback)],
        [
            SettingOrigin::Builtin,
            source(&user, &global),
            source(&user, &["launcher", "profiles", "fallback"]),
            source(&project, &global),
        ]
    );
}

#[test]
fn installation_capacity_applies_to_distinct_global_and_repository_workers() {
    let fixture = Fixture::new();
    let user = fixture.graph(
        "home.toml",
        "schema = 2\n[capacity]\nslots = 3\n[workers.shared]\nquery = 'type=bug'\nslots = 4\n",
    );
    let repository = fixture.graph(
        "repository.toml",
        "schema = 2\n[workers.shared]\nquery = 'state=open'\nslots = 2\n",
    );
    let global = trk_core::config_v2::catalog::Catalog::resolve(None, &user).unwrap();
    let local = trk_core::config_v2::catalog::Catalog::for_repository(&user, &repository).unwrap();
    for (settings, query) in [
        (&global.settings, "type=bug"),
        (&local.settings, "state=open"),
    ] {
        assert_eq!(settings.capacity.slots.unwrap().get(), 3);
        assert_eq!(settings.workers.values().next().unwrap().query, query);
        let field = ["capacity", "slots"];
        assert_eq!(
            settings.provenance[&key(&field)],
            [SettingOrigin::Builtin, source(&user, &field)]
        );
    }
    let override_root = fixture.graph("override.toml", "schema = 2\n[capacity]\nslots = 99\n");
    let error =
        trk_core::config_v2::catalog::Catalog::for_repository(&user, &override_root).unwrap_err();
    assert!(error.to_string().contains("capacity is user-only"));
}

#[test]
fn queue_limits_are_installation_only_and_preserve_per_pool_origins() {
    use trk_core::config_v2::catalog::Catalog;

    let fixture = Fixture::new();
    fixture.write(
        "bundle.toml",
        "schema = 2\n[queue.pools]\ngithub = 99\nimported = 5\n",
    );
    let user = fixture.graph(
        "home.toml",
        "schema = 2\n[imports]\nteam = 'bundle.toml'\n[queue]\nconcurrency = 1\n\
         [queue.pools]\nbuild = 1\nproduction = 3\nDB_writer-2 = 7\n",
    );
    let repository = fixture.graph("repository.toml", "schema = 2\n");
    for catalog in [
        Catalog::resolve(None, &user).unwrap(),
        Catalog::for_repository(&user, &repository).unwrap(),
    ] {
        let settings = &catalog.settings;
        let queue = &settings.queue;
        assert_eq!(queue.concurrency.unwrap().get(), 1);
        let pools: BTreeMap<_, _> = queue
            .pools
            .iter()
            .map(|(name, limit)| (name.as_str(), limit.get()))
            .collect();
        assert_eq!(
            pools,
            BTreeMap::from([
                ("build", 1),
                ("production", 3),
                ("github", 4),
                ("DB_writer-2", 7),
            ])
        );
        let field = ["queue", "pools", "DB_writer-2"];
        assert_eq!(settings.provenance[&key(&field)], [source(&user, &field)]);
        assert_eq!(
            settings.provenance[&key(&["queue", "pools", "github"])],
            [SettingOrigin::Builtin]
        );
        for field in [
            &["queue", "concurrency"][..],
            &["queue", "pools", "build"],
            &["queue", "pools", "production"],
        ] {
            assert_eq!(
                settings.provenance[&key(field)],
                [SettingOrigin::Builtin, source(&user, field)]
            );
        }
    }
    for field in [
        "concurrency",
        "pools.build",
        "pools.github",
        "pools.production",
        "pools.DB_writer-2",
    ] {
        let overlay = fixture.graph("override.toml", &format!("schema = 2\nqueue.{field} = 9\n"));
        let error = Catalog::for_repository(&user, &overlay).unwrap_err();
        assert!(error.to_string().contains("queue is user-only"));
    }
}

#[test]
fn invalid_queue_limits_identify_the_authored_setting() {
    let fixture = Fixture::new();
    for (section, entry, field) in [
        ("queue", "concurrency = 0", "queue.concurrency"),
        ("queue.pools", "shared-db = 0", "queue.pools.shared-db"),
        ("queue.pools", "shared-db = -1", "queue.pools.shared-db"),
    ] {
        let text = format!("schema = 2\n[{section}]\n{entry}\n");
        let path = fixture.write("invalid.toml", &text);
        let error = ImportGraph::load(&path, &fixture.provider).unwrap_err();
        let origin = error.origin.as_ref().unwrap();
        assert_eq!(origin.field.join("."), field, "{error}");
        assert_eq!(origin.line, 3, "{error}");
        assert!(error.to_string().contains("invalid.toml"), "{error}");
    }

    let path = fixture.write(
        "bad-name.toml",
        "schema = 2\n[queue.pools]\n'bad.name' = 1\n",
    );
    let error = ImportGraph::load(&path, &fixture.provider).unwrap_err();
    assert_eq!(error.origin.as_ref().unwrap().line, 3, "{error}");
    assert!(error.message.contains("[A-Za-z_][A-Za-z0-9_-]*"), "{error}");
}

#[test]
fn workers_resolve_only_complete_project_root_definitions() {
    let fixture = Fixture::new();
    fixture.write(
        "bundle.toml",
        "schema = 2\n[workers.imported]\nquery = 'state=open'\nslots = 3\n",
    );
    let user = fixture.graph(
        "user.toml",
        "schema = 2\n[workers.shared]\nquery = 'type=bug'\nslots = 4\n",
    );
    let empty = fixture.graph(
        "empty.toml",
        "schema = 2\n[imports]\nteam = 'bundle.toml'\n",
    );
    assert!(resolve_settings(Some(&user), &empty).workers.is_empty());
    let project = fixture.graph(
        "project.toml",
        "schema = 2\n[imports]\nteam = 'bundle.toml'\n[workers.shared]\nquery = 'state=open'\nslots = 1\n",
    );
    let settings = resolve_settings(Some(&user), &project);
    assert_eq!(settings.workers.len(), 1);
    let worker = settings.workers.values().next().unwrap();
    assert_eq!(worker.query, "state=open");
    assert_eq!(worker.slots.get(), 1);
    assert_eq!(
        settings.provenance[&key(&["workers", "shared"])],
        [source(&project, &["workers", "shared"])]
    );
    assert!(
        trk_core::config_v2::Manifest::parse(
            &fixture.dir.path().join("partial.toml"),
            "schema = 2\n[workers.shared]\nquery = 'state=open'\n",
        )
        .is_err()
    );
}
