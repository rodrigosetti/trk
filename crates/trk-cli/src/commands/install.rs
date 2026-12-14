use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::IntoDeserializer;
use serde_json::json;
use trk_core::error::{Result, bad_args};
use trk_core::seed;

use crate::Global;
use crate::env::{self, Env};
use crate::install_source::{self, Source};
use crate::render::Out;
use crate::{herdr_ui, launcher, skill};

mod guided;

pub(super) fn run(g: &Global, cmd: crate::Cmd) -> Result<Out> {
    let crate::Cmd::Install {
        force,
        prefix,
        minimal,
        preset,
        from,
        list_presets,
        guided,
    } = cmd
    else {
        unreachable!()
    };
    if list_presets {
        return Ok(Out::Text(
            seed::PRESETS.join("\n"),
            json!({"bundles": seed::PRESETS}),
        ));
    }
    if guided {
        return guided::run(g, prefix);
    }
    install(
        g,
        force,
        prefix,
        preset.as_deref().unwrap_or("local"),
        from.as_deref(),
        minimal,
        None,
    )
}

/// The default issue id prefix for a project directory: its name, reduced to
/// lowercase letters and digits.
fn default_prefix(root: &std::path::Path) -> String {
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let slug: String = name
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    let slug = slug.trim_start_matches(|c: char| c.is_ascii_digit());
    if slug.is_empty() {
        "trk".into()
    } else {
        slug.to_string()
    }
}

pub(super) type InstallFiles = BTreeMap<PathBuf, Cow<'static, [u8]>>;

#[derive(serde::Serialize)]
struct DetectedProfiles {
    launchers: Vec<String>,
    harnesses: Vec<String>,
    #[serde(skip)]
    rex_server: Option<String>,
}

fn native_rex_harness(name: &str) -> bool {
    matches!(name, "omp" | "claude-code" | "codex" | "pi")
}

fn set_rex_profile(config: &mut toml_edit::DocumentMut, server: &str) {
    guided::set(config, "launcher.profiles.rex", "driver", &"rex".into());
    guided::set(config, "launcher.profiles.rex", "server", &server.into());
}

fn shared_launcher() -> Result<Option<toml::Table>> {
    let Some(dir) = trk_core::config::user_dir() else {
        return Ok(None);
    };
    let path = dir.join("config.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut source: toml::Table =
        toml::from_str(&text).map_err(|error| bad_args(format!("{}: {error}", path.display())))?;
    Ok(source
        .remove("launcher")
        .and_then(|value| value.as_table().cloned()))
}

fn has_launcher_choice(launcher: &toml::Table) -> bool {
    launcher.contains_key("use")
        || launcher
            .get("profiles")
            .and_then(toml::Value::as_table)
            .is_some_and(|profiles| profiles.contains_key("rex"))
}

/// Do not shadow authored shared settings or whole launcher records with seeds.
/// This edits only the generated built-in config; user files are never rewritten.
fn inherit_launcher(config: &mut toml_edit::DocumentMut, launcher: &toml::Table) {
    let generated = config["launcher"]
        .as_table_like_mut()
        .expect("seed launcher table");
    for key in launcher.keys().filter(|key| key.as_str() != "profiles") {
        generated.remove(key);
    }
    if let Some(profiles) = launcher.get("profiles").and_then(toml::Value::as_table)
        && let Some(generated) = generated
            .get_mut("profiles")
            .and_then(toml_edit::Item::as_table_like_mut)
    {
        for name in profiles.keys() {
            generated.remove(name);
        }
    }
}

/// Keep machine choices local while the adapters and compute profiles stay in the bundle.
fn select_compute(config: &mut toml_edit::DocumentMut, harness: &str) {
    let profile = match harness {
        "omp" => "std.compute.normal",
        "claude-code" => "std.compute.normal_claude",
        "codex" => "std.compute.normal_codex",
        "pi" => "std.compute.normal_pi",
        "opencode" => {
            guided::set(
                config,
                "compute.profiles.installed",
                "harness",
                &"std.harnesses.opencode".into(),
            );
            guided::set(
                config,
                "compute.profiles.installed",
                "model",
                &"openai/gpt-6.1-sol".into(),
            );
            "compute.installed"
        }
        _ => unreachable!("detected built-in harness"),
    };
    guided::set(config, "compute", "default", &profile.into());
}

fn detect_bundle_profiles(
    config: &mut toml_edit::DocumentMut,
    prefer_rex: bool,
) -> DetectedProfiles {
    let source = &config["launcher"];
    let profiles = &source["profiles"];
    let mut detected = DetectedProfiles {
        launchers: source["use"]
            .as_array()
            .expect("launcher preferences")
            .iter()
            .filter_map(|name| {
                let name = name.as_str().expect("launcher name");
                let profile = profiles[name]
                    .clone()
                    .into_value()
                    .expect("builtin launcher table");
                let profile = trk_core::config_v2::settings::LauncherProfile::deserialize(
                    profile.into_deserializer(),
                )
                .expect("builtin launcher");
                let launcher = launcher::Launcher {
                    profile,
                    ..Default::default()
                };
                launcher.is_available().then(|| name.to_owned())
            })
            .collect(),
        harnesses: [
            ("omp", "omp"),
            ("claude-code", "claude"),
            ("codex", "codex"),
            ("opencode", "opencode"),
            ("pi", "pi"),
        ]
        .into_iter()
        .filter(|(_, command)| trk_agent::harness::installed(command))
        .map(|(name, _)| name.to_owned())
        .collect(),
        rex_server: None,
    };
    if prefer_rex
        && detected
            .harnesses
            .first()
            .is_some_and(|name| native_rex_harness(name))
        && let Ok(server) = crate::rex::discover_local()
    {
        detected.launchers.insert(0, "rex".into());
        detected.rex_server = Some(server);
    }
    guided::set(
        config,
        "launcher",
        "use",
        &toml::Value::Array(
            detected
                .launchers
                .iter()
                .cloned()
                .map(toml::Value::String)
                .collect(),
        ),
    );
    if let Some(server) = &detected.rex_server {
        set_rex_profile(config, server);
    }
    if let Some(harness) = detected.harnesses.first() {
        select_compute(config, harness);
    }
    detected
}

fn landing_mode(schema: &crate::schema2::Schema2) -> &str {
    use trk_core::config_v2::LandingKind;
    for landing in schema.catalog.resources.landings.values() {
        if let Some(kind) = &landing.kind {
            return match kind.value {
                LandingKind::LocalMerge => "merge",
                LandingKind::GithubPr => "pr",
            };
        }
    }
    ""
}
/// Compare authored settings, excluding identity and detected machine choices.
pub(super) fn config_bytes(bytes: &[u8], builtin: bool) -> Option<toml::Table> {
    let template = std::str::from_utf8(bytes)
        .ok()?
        .replace("{{EMAIL_LINE}}", "")
        .replace("{{PREFIX}}", "trk")
        .replace("{{BASE}}", "\"main\"");
    let mut table: toml::Table = toml::from_str(&template).ok()?;
    for (section, keys) in [
        ("user", &["email"][..]),
        ("issues", &["prefix"][..]),
        ("run", &["base"][..]),
    ] {
        if let Some(value) = table.get_mut(section).and_then(toml::Value::as_table_mut) {
            for key in keys {
                value.remove(*key);
            }
            if value.is_empty() {
                table.remove(section);
            }
        }
    }
    if builtin {
        for (section, key) in [("launcher", "use"), ("compute", "default")] {
            if let Some(value) = table.get_mut(section).and_then(toml::Value::as_table_mut) {
                value.remove(key);
                if value.is_empty() {
                    table.remove(section);
                }
            }
        }
    }
    Some(table)
}

/// Select seed files without writing, rendering identity or detecting tools.
pub(super) fn source_files(
    preset: &str,
    from: Option<&Path>,
    minimal: bool,
) -> Result<InstallFiles> {
    if let Some(path) = from {
        if !path.is_file() {
            return Err(bad_args(
                "--from requires an explicit TOML bundle manifest, not a directory",
            ));
        }
        let text = std::fs::read_to_string(path)?;
        crate::schema2::Schema2::validate_version(path, &text)?;
    }
    let files: InstallFiles = if minimal {
        BTreeMap::from([
            (PathBuf::from(".gitignore"), Cow::Borrowed(seed::GITIGNORE)),
            (
                PathBuf::from("config.toml"),
                Cow::Borrowed(b"schema = 2\n\n[user]\n{{EMAIL_LINE}}\n\n[issues]\nprefix = \"{{PREFIX}}\"\n\n[run]\nbase = {{BASE}}\n"),
            ),
        ])
    } else if let Some(path) = from {
        let path = path.canonicalize()?;
        let config = format!(
            "schema = 2\nuse = \"custom.compositions.local\"\n\n[imports]\ncustom = {}\n\n[user]\n{{{{EMAIL_LINE}}}}\n\n[issues]\nprefix = \"{{{{PREFIX}}}}\"\n\n[run]\nbase = {{{{BASE}}}}\n",
            toml::Value::String(path.to_string_lossy().into_owned()),
        );
        BTreeMap::from([
            (PathBuf::from(".gitignore"), Cow::Borrowed(seed::GITIGNORE)),
            (
                PathBuf::from("config.toml"),
                Cow::Owned(config.into_bytes()),
            ),
        ])
    } else {
        if !seed::PRESETS.contains(&preset) {
            return Err(
                bad_args(format!("unknown standard bundle composition {preset:?}"))
                    .with_hint("run `trk install --list-bundles` to see available compositions"),
            );
        }
        BTreeMap::from([
            (PathBuf::from(".gitignore"), Cow::Borrowed(seed::GITIGNORE)),
            (
                PathBuf::from("config.toml"),
                Cow::Owned(
                    seed::BUNDLE_CONFIG
                        .replace("{{COMPOSITION}}", preset)
                        .into_bytes(),
                ),
            ),
        ])
    };
    Ok(files)
}

/// Install the selected source and database, and refresh the agent skill and
/// installed Herdr mod. Existing config files are kept unless `force`.
fn install(
    g: &Global,
    force: bool,
    prefix: Option<String>,
    preset: &str,
    from: Option<&Path>,
    minimal: bool,
    guided: Option<&guided::Setup>,
) -> Result<Out> {
    let loc = env::Location::find(g);
    let dir = loc.home.dir.clone();
    let root = loc.root.clone();
    let config_path = dir.join("config.toml");
    if config_path.exists() {
        crate::schema2::Schema2::load(&trk_core::config::ConfigDir::new(&dir))?;
    }
    if loc.home.db.exists() {
        super::show_snapshot::check_upgrade(&loc.home.db)?;
    }
    let mut files = source_files(preset, from, minimal)?;
    let source = if minimal {
        Source::Shared
    } else if let Some(path) = from {
        Source::Manifest {
            path: path.canonicalize()?,
            composition: "local".into(),
        }
    } else {
        Source::Bundle {
            name: "builtin:standard@1".into(),
            composition: preset.to_owned(),
        }
    };
    if let Some(p) = &prefix {
        trk_core::store::check_prefix(p)?;
        if config_path.exists() && !force {
            return Err(bad_args(format!(
                "{} already exists, so --prefix has no effect",
                config_path.display()
            ))
            .with_hint("edit [issues] prefix in it, or pass --force to rewrite the config"));
        }
    }
    // Existing or partially installed projects have no provable original source.
    // Only explicit reseeding may replace their recorded provenance.
    let record_source = force
        || match std::fs::read_dir(&dir) {
            Ok(mut entries) => entries.next().transpose()?.is_none(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Err(e) => return Err(e.into()),
        };
    let email = g
        .actor
        .as_deref()
        .and_then(|a| a.strip_prefix("human:"))
        .map(String::from)
        .or_else(|| env::git(&root, &["config", "user.email"]).filter(|e| !e.is_empty()));
    let prefix = prefix.unwrap_or_else(|| default_prefix(&root));
    let mut detected = None;
    let mut preview_schema = None;
    if let Some(content) = files.get_mut(Path::new("config.toml")) {
        let template = std::str::from_utf8(content)
            .map_err(|e| bad_args(format!("install source config.toml is not UTF-8: {e}")))?;
        let rendered = template
            .replace(
                "{{EMAIL_LINE}}",
                &match &email {
                    Some(e) => format!("email = {}", toml::Value::String(e.clone())),
                    None => "# email = \"you@example.com\"".to_string(),
                },
            )
            .replace("{{PREFIX}}", &prefix)
            .replace(
                "{{BASE}}",
                &toml::Value::String(env::detect_base(&root)).to_string(),
            );
        let mut document = rendered
            .parse::<toml_edit::DocumentMut>()
            .map_err(|error| bad_args(format!("install source config.toml: {error}")))?;
        let inherited_launcher = if !minimal && from.is_none() && (!config_path.exists() || force) {
            shared_launcher()?
        } else {
            None
        };
        let prefer_rex = inherited_launcher
            .as_ref()
            .is_none_or(|launcher| !has_launcher_choice(launcher));
        if !minimal && from.is_none() && (!config_path.exists() || force) && guided.is_none() {
            detected = Some(detect_bundle_profiles(&mut document, prefer_rex));
        }
        if let Some(launcher) = &inherited_launcher {
            inherit_launcher(&mut document, launcher);
        }
        if let Some(setup) = guided
            && !config_path.exists()
        {
            setup.apply(&mut document);
        }
        let rendered = document.to_string();
        if !config_path.exists() || force {
            let config = trk_core::config::ConfigDir::new(&dir);
            let schema2 = crate::schema2::Schema2::from_text(&config, &rendered)?;
            preview_schema = Some(schema2);
        }
        *content = Cow::Owned(rendered.into_bytes());
    }
    if !force && config_path.exists() && from.is_none() {
        // Never add overrides over existing minimal/shared/custom resource lookup.
        files.retain(|rel, _| {
            rel == Path::new("config.toml")
                || rel == Path::new(".gitignore")
                || dir.join(rel).exists()
        });
    }
    if let Some(setup) = guided {
        let schema = if config_path.exists() {
            crate::schema2::Schema2::load(&trk_core::config::ConfigDir::new(&dir))?
        } else {
            preview_schema.expect("new configuration validated before confirmation")
        };
        let user = schema.user_config(loc.project_git.is_some())?;
        trk_core::store::check_prefix(&user.issues.prefix)?;
        trk_core::config::parse_duration(&user.claims.agent_lease)?;
        trk_core::config::parse_duration(&user.check.interval)?;
        println!(
            "Install provenance: {} ({})",
            dir.join(install_source::FILE).display(),
            if record_source {
                "record selected source after confirmation"
            } else {
                "preserve existing provenance"
            }
        );
        if !setup.confirm(&dir, &files, &user, &schema, &root)? {
            return Ok(guided::cancelled());
        }
    }
    std::fs::create_dir_all(&dir)?;
    let mut written = vec![];
    let mut kept = vec![];
    // Compare kept files with the selected source, not another preset.
    let mut differ = vec![];
    for (rel, content) in files {
        let p = dir.join(&rel);
        let name = rel.to_string_lossy().into_owned();
        if p.exists() && !force {
            kept.push(name.clone());
            if std::fs::read(&p).is_ok_and(|installed| {
                if rel == Path::new("config.toml") {
                    match (
                        config_bytes(&installed, from.is_none()),
                        config_bytes(&content, from.is_none()),
                    ) {
                        (Some(installed), Some(source)) => installed != source,
                        _ => true,
                    }
                } else {
                    installed != content.as_ref()
                }
            }) {
                differ.push(name);
            }
            continue;
        }
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&p, content)?;
        written.push(name);
    }
    let env = Env::at(loc, g)?;
    let created = !env.loc.home.db.is_file();
    trk_core::Store::install(&env.loc.home.db, env.store_opts()?)?;
    let skill = skill::install(&root, env.checkout().is_some(), &env.user.skill)?;
    let herdr = herdr_ui::refresh(&herdr_ui::app_home())?;
    if record_source {
        install_source::record(&dir, source)?;
    }
    let install_source = install_source::status(&dir);

    let mut text = format!(
        "project   {}\nconfig    {}\n          wrote {} files{}\ndatabase  {}{}\nprefix    {}\nsource    {}\nskill     {}",
        root.display(),
        dir.display(),
        written.len(),
        if kept.is_empty() {
            String::new()
        } else {
            format!(", kept {} existing (use --force to overwrite)", kept.len())
        },
        env.loc.home.db.display(),
        if created { " (created)" } else { "" },
        env.user.issues.prefix,
        install_source,
        skill.lines.join("\n          "),
    );
    if let Some((line, _)) = &herdr {
        text.push_str(&format!("\nherdr     {line}"));
    }
    if let Some(detected) = &detected {
        for (label, names) in [
            ("launchers", &detected.launchers),
            ("harnesses", &detected.harnesses),
        ] {
            text.push_str(&format!(
                "\n{label:10}{}",
                if names.is_empty() {
                    "none detected".to_owned()
                } else {
                    names.join(" > ")
                }
            ));
        }
    }
    if !differ.is_empty() {
        text.push_str(&format!(
            "\n\nKept files that differ from the selected install source (your edits, or newer defaults):\n  {}",
            differ.join("\n  ")
        ));
    }
    let mut warnings = skill.warnings.clone();
    if !minimal && from.is_none() && guided.is_none_or(|setup| setup.agents) {
        match landing_mode(&env.schema2) {
            "merge" if env.user.run.verify.trim().is_empty() => warnings.push(
                "local landing needs no review or approval and [run] verify is empty: merges will skip verification; configure it before running agents".to_owned(),
            ),
            "pr" => {
                warnings.push(
                    "GitHub landing requires authenticated `gh`; run `gh auth login` before running agents".to_owned(),
                );
                if !trk_agent::harness::installed("gh") {
                    warnings.push(
                        "`gh` is not on PATH: install the GitHub CLI for pull-request landing".to_owned(),
                    );
                }
            }
            _ => {}
        }
    }
    if let Some(detected) = &detected
        && guided.is_none_or(|setup| setup.agents)
    {
        if detected.launchers.is_empty() {
            warnings.push(
                "no launcher detected: make qualified local Rex, Herdr, hc, or tmux available and select [launcher] use in config.toml (for example [\"tmux\"] or [\"hc\"]), or run `trk run --foreground`".to_owned(),
            );
        }
        if detected.harnesses.is_empty() {
            warnings.push(
                "no harness detected: install omp, claude, codex, opencode, or pi and select [compute] default in config.toml".to_owned(),
            );
        }
    }
    if env.actor.is_none() {
        warnings.push(format!(
            "no email found: set [user] email in {}",
            config_path.display()
        ));
    }
    for w in &warnings {
        text.push_str(&format!("\nwarning: {w}"));
    }
    {
        let schema2 = &env.schema2;
        text.push_str("\n\nNext: trk create \"First task\"");
        if let Ok((_, issue_type)) = schema2
            .catalog
            .select_for_filing(None, env.loc.project_git.is_some())
        {
            if let Some(fields) = &issue_type.fields {
                for field in &fields.value {
                    text.push_str(&format!(
                        " --field {}=\"Describe {}\"",
                        field.as_str(),
                        field.as_str()
                    ));
                }
            }
        } else {
            text.push_str(" --type TYPE --field NAME=\"Text\"");
        }
        text.push_str("\n  trk run --dry-run --json");
    }
    Ok(Out::Text(
        text,
        json!({"root": root, "dir": dir, "db": env.loc.home.db, "db_created": created,
               "prefix": env.user.issues.prefix, "written": written, "kept": kept,
               "differ": differ, "detected": detected, "install_source": install_source, "skill": skill.data,
               "herdr": herdr.map(|(_, data)| data), "warnings": warnings}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_inheritance_removes_complete_values_and_whole_profiles() {
        let mut config: toml_edit::DocumentMut = r#"# seed comment
["launcher"] # quoted header
use = [
    "tmux",
] # inherited order
send_delay = 5
description = """
old description
[not.a.table]
"""

[launcher.profiles."tmux"] # whole record
start = [
    "tmux",
    "new-session",
]
send = ["seed-send"]
[launcher.profiles."tmux".extra]
value = "remove nested table too"

[launcher.profiles."custom.name"]
start = ["seed-custom"]

[launcher.profiles.hc] # keep this profile
start = ["hc"]

[views.open]
query = "state!=closed"
"#
        .parse()
        .unwrap();
        let shared: toml::Table = toml::from_str(
            r#"[launcher]
use = []
description = "shared"
[launcher.profiles.tmux]
start = ["custom-tmux"]
[launcher.profiles."custom.name"]
start = ["custom"]
"#,
        )
        .unwrap();
        inherit_launcher(&mut config, shared["launcher"].as_table().unwrap());
        let rendered = config.to_string();
        let parsed: toml::Table = toml::from_str(&rendered).unwrap();
        let launcher = parsed["launcher"].as_table().unwrap();
        assert!(!launcher.contains_key("use"));
        assert!(!launcher.contains_key("description"));
        assert_eq!(launcher["send_delay"].as_integer(), Some(5));
        let profiles = launcher["profiles"].as_table().unwrap();
        assert!(!profiles.contains_key("tmux"));
        assert!(!profiles.contains_key("custom.name"));
        assert_eq!(profiles["hc"]["start"][0].as_str(), Some("hc"));
        assert_eq!(
            parsed["views"]["open"]["query"].as_str(),
            Some("state!=closed")
        );
        assert!(rendered.contains("# seed comment"));
        assert!(rendered.contains("# keep this profile"));
        assert!(shared["launcher"]["use"].as_array().unwrap().is_empty());
    }
}
