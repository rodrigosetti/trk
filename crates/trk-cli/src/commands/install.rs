use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::IntoDeserializer;
use serde_json::json;
use trk_core::error::{Code, Error, Result, bad_args};
use trk_core::seed;

use crate::Global;
use crate::env::{self, Env};
use crate::install_source::{self, Source};
use crate::render::Out;
use crate::{launcher, skill};

mod guided;

pub(super) fn run(g: &Global, cmd: crate::Cmd) -> Result<Out> {
    let crate::Cmd::Install {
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
        return guided::run(g);
    }
    install(
        g,
        preset.as_deref().unwrap_or("local"),
        from.as_deref(),
        minimal,
        None,
    )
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
    guided::set(config, "launcher.profiles.rex", "driver", "rex");
    guided::set(config, "launcher.profiles.rex", "server", server);
}

/// Never adopt a project database, a partial install or an unknown layout.
/// In particular, `config.toml` and `trk.db` alone are not proof of ownership.
fn fresh_home(loc: &env::Location) -> Result<bool> {
    let dir = &loc.home.dir;
    match std::fs::read_dir(dir) {
        Ok(mut entries) => {
            if entries.next().transpose()?.is_none() {
                return Ok(true);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => (),
        Err(e) => return Err(e.into()),
    }
    if loc.installed() && !loc.home.db.is_symlink() && !dir.join("config.toml").is_symlink() {
        return Ok(false);
    }
    Err(Error::new(Code::ConfigInvalid, format!(
        "{} is not an empty directory or a complete supported user installation", dir.display()
    )).with_hint("Preserve and back up the existing files. Choose an empty TRK_HOME or restore a complete installation; migrate project databases offline."))
}

fn preflight(loc: &env::Location) -> Result<Vec<String>> {
    let fresh = fresh_home(loc)?;
    let mut warnings = Vec::new();
    if let Some(dir) = trk_core::config::user_dir() {
        let path = dir.join("config.toml");
        if path != loc.home.dir.join("config.toml") && (path.is_symlink() || path.try_exists()?) {
            let inventory = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| toml::from_str::<toml::Table>(&text).ok())
                .map_or_else(
                    || "unreadable or invalid TOML".into(),
                    |table| table.keys().cloned().collect::<Vec<_>>().join(", "),
                );
            let message = format!(
                "Legacy user settings at {} (sections: {}). Not inherited or modified. Conversion target: {}",
                path.display(),
                inventory,
                loc.home.dir.join("config.toml").display()
            );
            let plan = "Back up the old directory and review settings, imports, launcher profiles and relative resources. Archive the old config outside the effective TRK_USER_DIR/XDG path, initialize TRK_HOME, then merge reviewed schema-2 settings, rebase relative paths and check `trk fields` and `trk agent check` before use.";
            if fresh {
                return Err(Error::new(Code::ConfigInvalid, message).with_hint(plan));
            }
            warnings.push(format!("{message}. {plan}"));
        }
    }
    let local = loc.root.join(".agents/skills/trk");
    if local != env::user_home()?.join(".agents/skills/trk") && local.join("SKILL.md").is_file() {
        warnings.push(format!("Project guidance at {} may shadow the shared skill. Review stale copies during migration; left untouched.", local.display()));
    }
    Ok(warnings)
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
                "std.harnesses.opencode",
            );
            guided::set(
                config,
                "compute.profiles.installed",
                "model",
                "openai/gpt-6.1-sol",
            );
            "compute.installed"
        }
        _ => unreachable!("detected built-in harness"),
    };
    guided::set(config, "compute", "default", profile);
}

fn available_bundle_profiles(config: &toml_edit::DocumentMut) -> Result<DetectedProfiles> {
    let source = config
        .get("launcher")
        .ok_or_else(|| bad_args("missing launcher settings in bundle"))?;
    let profiles = source
        .get("profiles")
        .ok_or_else(|| bad_args("missing launcher profiles in bundle"))?;
    let preferences = source
        .get("use")
        .and_then(toml_edit::Item::as_array)
        .ok_or_else(|| bad_args("invalid launcher preferences in bundle"))?;
    let mut launchers = Vec::new();
    for name in preferences {
        let name = name
            .as_str()
            .ok_or_else(|| bad_args("invalid launcher name in bundle"))?;
        let profile = profiles
            .get(name)
            .ok_or_else(|| bad_args(format!("missing launcher profile '{name}'")))?
            .clone()
            .into_value()
            .map_err(|_| bad_args(format!("invalid launcher profile '{name}'")))?;
        let profile = trk_core::config_v2::settings::LauncherProfile::deserialize(
            profile.into_deserializer(),
        )
        .map_err(|error| bad_args(format!("invalid launcher profile '{name}': {error}")))?;
        let launcher = launcher::Launcher {
            profile,
            ..Default::default()
        };
        if launcher.is_available(None) {
            launchers.push(name.to_owned());
        }
    }
    Ok(DetectedProfiles {
        launchers,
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
    })
}

fn detect_bundle_profiles(config: &mut toml_edit::DocumentMut) -> Result<DetectedProfiles> {
    let mut detected = available_bundle_profiles(config)?;
    if detected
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
        detected
            .launchers
            .iter()
            .map(String::as_str)
            .collect::<toml_edit::Array>(),
    );
    if let Some(server) = &detected.rex_server {
        set_rex_profile(config, server);
    }
    if let Some(harness) = detected.harnesses.first() {
        select_compute(config, harness);
    }
    Ok(detected)
}

fn landing_modes(schema: &crate::schema2::Schema2) -> String {
    schema
        .catalog
        .resources
        .landings
        .values()
        .filter_map(trk_core::config_v2::effective::EffectiveLanding::mode)
        .map(trk_core::config_v2::Name::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}
/// Compare authored settings, excluding identity and detected machine choices.
pub(super) fn config_bytes(bytes: &[u8], builtin: bool) -> Option<toml::Table> {
    let template = std::str::from_utf8(bytes)
        .ok()?
        .replace("{{EMAIL_LINE}}", "");
    let mut table: toml::Table = toml::from_str(&template).ok()?;
    for (section, keys) in [("user", &["email"][..]), ("run", &["base"][..])] {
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
                Cow::Borrowed(b"schema = 2\n\n[user]\n{{EMAIL_LINE}}\n"),
            ),
        ])
    } else if let Some(path) = from {
        let path = path.canonicalize()?;
        let config = format!(
            "schema = 2\nuse = \"custom.compositions.local\"\n\n[imports]\ncustom = {}\n\n[user]\n{{{{EMAIL_LINE}}}}\n",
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

struct FileReport {
    written: Vec<String>,
    kept: Vec<String>,
    differ: Vec<String>,
}

fn publish_files(
    dir: &Path,
    files: InstallFiles,
    record_source: bool,
    builtin: bool,
) -> Result<FileReport> {
    let mut written = vec![];
    let mut kept = vec![];
    // Compare kept files with the selected source, not another preset.
    let mut differ = vec![];
    for (rel, content) in files {
        let p = dir.join(&rel);
        let name = rel.to_string_lossy().into_owned();
        if !record_source {
            kept.push(name.clone());
            if std::fs::read(&p).is_ok_and(|installed| {
                if rel == Path::new("config.toml") {
                    match (
                        config_bytes(&installed, builtin),
                        config_bytes(&content, builtin),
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
        std::fs::File::create_new(&p)?.write_all(&content)?;
        written.push(name);
    }
    Ok(FileReport {
        written,
        kept,
        differ,
    })
}

fn landing_warnings(schema: &crate::schema2::Schema2, verify: &str, warnings: &mut Vec<String>) {
    for landing in schema.catalog.resources.landings.values() {
        let Some(setup) = landing.setup.as_ref().map(|field| &field.value) else {
            continue;
        };
        if let Some(notice) = &setup.notice {
            warnings.push(notice.clone());
        }
        if let Some(command) = &setup.command
            && !trk_agent::harness::installed(command.as_str())
        {
            warnings.push(format!(
                "`{}` is not on PATH: install it before running agents",
                command.as_str()
            ));
        }
        if let Some(warning) = &setup.empty_verify_warning
            && verify.trim().is_empty()
        {
            warnings.push(warning.clone());
        }
    }
}

fn agent_warnings(env: &Env, detected: Option<&DetectedProfiles>, warnings: &mut Vec<String>) {
    landing_warnings(&env.schema2, &env.user.run.verify, warnings);
    if let Some(detected) = detected {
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
}

fn next_steps(text: &mut String, env: &Env) {
    let schema2 = &env.schema2;
    text.push_str("\n\nNext: trk create \"First task\"");
    if let Ok((_, issue_type)) = schema2
        .catalog
        .select_for_filing(None, env.loc.project_git.is_some())
    {
        if let Some(fields) = &issue_type.fields {
            for field in &fields.value {
                let _ = write!(
                    text,
                    " --field {}=\"Describe {}\"",
                    field.as_str(),
                    field.as_str()
                );
            }
        }
    } else {
        text.push_str(" --type TYPE --field NAME=\"Text\"");
    }
    text.push_str("\n  trk run --dry-run --json");
}

/// Prepare and validate before publishing any installation files.
fn install(
    g: &Global,
    preset: &str,
    from: Option<&Path>,
    minimal: bool,
    guided: Option<&guided::Setup>,
) -> Result<Out> {
    let loc = env::Location::find(g)?;
    let mut warnings = preflight(&loc)?;
    let dir = loc.home.dir.clone();
    let user_home = env::user_home()?;
    let config_path = dir.join("config.toml");
    let record_source = !config_path.exists();
    let config = trk_core::config::ConfigDir::new(&dir);
    let mut preview_schema = (!record_source)
        .then(|| crate::schema2::Schema2::load(&config))
        .transpose()?;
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
    let email = g
        .actor
        .as_deref()
        .and_then(|a| a.strip_prefix("human:"))
        .map(String::from)
        .or_else(|| {
            env::git(&loc.root, &["config", "--global", "user.email"]).filter(|e| !e.is_empty())
        });
    let mut detected = None;
    if let Some(content) = files.get_mut(Path::new("config.toml")) {
        let template = std::str::from_utf8(content)
            .map_err(|e| bad_args(format!("install source config.toml is not UTF-8: {e}")))?;
        let rendered = template.replace(
            "{{EMAIL_LINE}}",
            &match &email {
                Some(e) => format!("email = {}", toml::Value::String(e.clone())),
                None => "# email = \"you@example.com\"".to_string(),
            },
        );
        let mut document = rendered
            .parse::<toml_edit::DocumentMut>()
            .map_err(|error| bad_args(format!("install source config.toml: {error}")))?;
        if !minimal && from.is_none() && record_source && guided.is_none() {
            detected = Some(detect_bundle_profiles(&mut document)?);
        }
        if let Some(setup) = guided
            && record_source
        {
            setup.apply(&mut document);
        }
        let rendered = document.to_string();
        if record_source {
            preview_schema = Some(crate::schema2::Schema2::from_text(&config, &rendered)?);
        }
        *content = Cow::Owned(rendered.into_bytes());
    }
    if let Some(setup) = guided {
        let schema = preview_schema
            .ok_or_else(|| bad_args("no validated configuration available for guided setup"))?;
        let user = schema.user_config(loc.project_git.is_some())?;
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
        if setup.agents {
            let start = warnings.len();
            landing_warnings(&schema, &user.run.verify, &mut warnings);
            for warning in &warnings[start..] {
                println!("Warning: {warning}");
            }
        }
        if !setup.confirm(&dir, &files, &user, &schema)? {
            return Ok(guided::cancelled());
        }
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let lock = std::fs::File::open(&dir)?;
    lock.lock()?;
    if fresh_home(&loc)? != record_source {
        return Err(bad_args(
            "tracker home changed during setup; review and rerun `trk install`",
        ));
    }
    let FileReport {
        written,
        kept,
        differ,
    } = publish_files(&dir, files, record_source, from.is_none())?;
    let env = Env::at(loc, g)?;
    let created = !env.loc.home.db.is_file();
    trk_core::Store::install(&env.loc.home.db, env.store_opts()?)?;
    if created {
        std::fs::File::create_new(dir.join(env::HOME_VERSION))?
            .write_all(env::HOME_FORMAT.as_bytes())?;
    }
    let skill = skill::install(&user_home, &env.user.skill)?;
    if record_source {
        install_source::record(&dir, source)?;
    }
    let install_source = install_source::status(&dir);

    let mut text = format!(
        "home      {}\nconfig    {}\n          wrote {} files{}\ndatabase  {}{}\nsource    {}\nskill     {}",
        dir.display(),
        config_path.display(),
        written.len(),
        if kept.is_empty() {
            String::new()
        } else {
            format!(", kept {} existing", kept.len())
        },
        env.loc.home.db.display(),
        if created { " (created)" } else { "" },
        install_source,
        skill.lines.join("\n          "),
    );
    if let Some(detected) = &detected {
        for (label, names) in [
            ("launchers", &detected.launchers),
            ("harnesses", &detected.harnesses),
        ] {
            let _ = write!(
                text,
                "\n{label:10}{}",
                if names.is_empty() {
                    "none detected".to_owned()
                } else {
                    names.join(" > ")
                }
            );
        }
    }
    if !differ.is_empty() {
        let _ = write!(
            text,
            "\n\nKept files that differ from the selected install source (your edits, or newer defaults):\n  {}",
            differ.join("\n  ")
        );
    }
    warnings.extend(skill.warnings);
    if !minimal && guided.is_none() {
        agent_warnings(&env, detected.as_ref(), &mut warnings);
    }
    if env.actor.is_none() {
        warnings.push(format!(
            "no email found: set [user] email in {}",
            config_path.display()
        ));
    }
    for w in &warnings {
        let _ = write!(text, "\nwarning: {w}");
    }
    next_steps(&mut text, &env);
    Ok(Out::Text(
        text,
        json!({"home": dir, "dir": dir, "db": env.loc.home.db, "db_created": created,
               "written": written, "kept": kept,
               "differ": differ, "detected": detected, "install_source": install_source, "skill": skill.data,
               "warnings": warnings}),
    ))
}
