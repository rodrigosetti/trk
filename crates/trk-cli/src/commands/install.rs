use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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

fn read_install_files(root: &Path, dir: &Path, files: &mut InstallFiles) -> Result<()> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| bad_args(format!("cannot read install source {}: {e}", dir.display())))?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            read_install_files(root, &path, files)?;
        } else if kind.is_file() {
            files.insert(
                path.strip_prefix(root).unwrap().to_path_buf(),
                Cow::Owned(std::fs::read(&path)?),
            );
        } else {
            return Err(bad_args(format!(
                "install source entries must be regular files or directories: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

#[derive(serde::Serialize)]
struct DetectedProfiles {
    launchers: Vec<String>,
    harnesses: Vec<String>,
    #[serde(skip)]
    rex_server: Option<String>,
}

/// Filter the built-in seed without reserializing its comments and templates.
fn detect_seed_profiles(config: &mut String, prefer_rex: bool) -> DetectedProfiles {
    let source: toml::Table = toml::from_str(config).expect("rendered seed is valid TOML");
    let mut detected = DetectedProfiles {
        launchers: Vec::new(),
        harnesses: Vec::new(),
        rex_server: None,
    };
    for (section, key, found) in [
        ("launcher", "use", &mut detected.launchers),
        ("harness", "prefer", &mut detected.harnesses),
    ] {
        let candidates = &source[section][key];
        for name in candidates.as_array().expect("seed preference is an array") {
            let name = name.as_str().expect("seed profile name is a string");
            let profile = &source[section][name];
            let available = if section == "launcher" {
                let profile: launcher::Launcher =
                    profile.clone().try_into().expect("valid seeded launcher");
                profile.is_available()
            } else {
                trk_agent::harness::installed(
                    profile["command"].as_str().expect("seed harness command"),
                )
            };
            if available {
                found.push(name.to_owned());
            }
        }
        let value = toml::Value::Array(found.iter().cloned().map(toml::Value::String).collect());
        *config = config.replace(
            &format!("{key} = {candidates}"),
            &format!("{key} = {value}"),
        );
    }
    if prefer_rex
        && detected
            .harnesses
            .first()
            .is_some_and(|name| native_rex_harness(name))
        && let Some(server) = crate::rex::discover_local()
    {
        detected.launchers.insert(0, "rex".into());
        set_rex_profile(config, &server, false);
        guided::set(
            config,
            "launcher",
            "use",
            &toml::Value::try_from(&detected.launchers).expect("launcher names"),
        );
        detected.rex_server = Some(server);
    }
    detected
}

fn native_rex_harness(name: &str) -> bool {
    matches!(name, "omp" | "claude-code" | "codex" | "pi")
}

fn set_rex_profile(config: &mut String, server: &str, schema2: bool) {
    let section = if schema2 {
        "launcher.profiles.rex"
    } else {
        "launcher.rex"
    };
    guided::set(config, section, "driver", &"rex".into());
    guided::set(config, section, "server", &server.into());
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
        || launcher.contains_key("rex")
        || launcher
            .get("profiles")
            .and_then(toml::Value::as_table)
            .is_some_and(|profiles| profiles.contains_key("rex"))
}

/// Do not shadow authored shared settings or whole launcher records with seeds.
/// This edits only the generated built-in config; user files are never rewritten.
fn inherit_launcher(config: &mut String, launcher: &toml::Table, schema2: bool) {
    let profiles = launcher
        .get("profiles")
        .and_then(toml::Value::as_table)
        .unwrap_or(launcher);
    let prefix = if schema2 {
        "launcher.profiles."
    } else {
        "launcher."
    };
    let source = std::mem::take(config);
    config.reserve(source.len());
    let mut section = "";
    for line in source.split_inclusive('\n') {
        if let Some(header) = line
            .trim()
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
        {
            section = header;
        }
        if section
            .strip_prefix(prefix)
            .is_some_and(|name| profiles.contains_key(name))
            || (section == "launcher"
                && line
                    .split_once('=')
                    .is_some_and(|(key, _)| launcher.contains_key(key.trim())))
        {
            continue;
        }
        config.push_str(line);
    }
}

/// Keep machine choices local while the adapters and compute profiles stay in the bundle.
fn select_compute(config: &mut String, harness: &str) {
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

fn detect_bundle_profiles(config: &mut String, prefer_rex: bool) -> DetectedProfiles {
    let mut legacy = seed::CONFIG_TOML
        .replace("{{EMAIL_LINE}}", "# email not set")
        .replace("{{BASE}}", "\"main\"")
        .replace("{{LANDING}}", "\"merge\"");
    let detected = detect_seed_profiles(&mut legacy, prefer_rex);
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
        set_rex_profile(config, server, true);
    }
    if let Some(harness) = detected.harnesses.first() {
        select_compute(config, harness);
    }
    detected
}

fn landing_mode(env: &Env) -> &str {
    if let Some(schema2) = &env.schema2 {
        use trk_core::config_v2::LandingKind;
        for landing in schema2.catalog.resources.landings.values() {
            if let Some(kind) = &landing.kind {
                return match kind.value {
                    LandingKind::LocalMerge => "merge",
                    LandingKind::GithubPr => "pr",
                };
            }
        }
        ""
    } else {
        &env.user.run.landing
    }
}
/// Select seed files without writing, rendering identity or detecting tools.
pub(super) fn source_files(
    preset: &str,
    from: Option<&Path>,
    minimal: bool,
    legacy: bool,
) -> Result<(InstallFiles, bool)> {
    let manifest = from.filter(|path| path.is_file());
    let shared_v2 = if minimal {
        trk_core::config::user_dir()
            .map(|path| path.join("config.toml"))
            .filter(|path| path.is_file())
            .map(|path| {
                let text = std::fs::read_to_string(&path)?;
                trk_core::config_v2::detect_grammar(&path, &text)
                    .map(|grammar| grammar == trk_core::config_v2::Grammar::V2)
                    .map_err(|e| bad_args(e.to_string()))
            })
            .transpose()?
            .unwrap_or(false)
    } else {
        false
    };
    let files: InstallFiles = if minimal {
        BTreeMap::from([
            (PathBuf::from(".gitignore"), Cow::Borrowed(seed::GITIGNORE)),
            (
                PathBuf::from("config.toml"),
                Cow::Owned(format!(
                    "{}[user]\n{{{{EMAIL_LINE}}}}\n\n[issues]\nprefix = \"{{{{PREFIX}}}}\"\n\n[run]\nbase = {{{{BASE}}}}\n",
                    if shared_v2 { "schema = 2\n\n" } else { "" }
                ).into_bytes()),
            ),
        ])
    } else if let Some(path) = manifest {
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
    } else if let Some(root) = from {
        let mut files = BTreeMap::new();
        read_install_files(root, root, &mut files)?;
        files
    } else if legacy {
        seed::preset(preset)
            .ok_or_else(|| {
                bad_args(format!("unknown install bundle {preset:?}"))
                    .with_hint("run `trk install --list-bundles` to see available compositions")
            })?
            .into_iter()
            .map(|(path, content)| (PathBuf::from(path), Cow::Borrowed(content)))
            .collect()
    } else {
        if !seed::PRESETS.contains(&preset) {
            return Err(bad_args(format!("unknown install bundle {preset:?}"))
                .with_hint("run `trk install --list-bundles` to see available compositions"));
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
    if files
        .keys()
        .any(|path| path.starts_with(install_source::FILE))
    {
        return Err(bad_args(format!(
            "{} is reserved for machine-owned install provenance",
            install_source::FILE
        ))
        .with_hint("remove install metadata from the source directory, not from the project"));
    }
    Ok((files, shared_v2))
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
    let dir = loc.dir.clone();
    let root = loc.root.clone();
    let config_path = dir.join("config.toml");
    let legacy = std::fs::read_to_string(&config_path)
        .ok()
        .map(|text| trk_core::config_v2::detect_grammar(&config_path, &text))
        .transpose()
        .map_err(|e| bad_args(e.to_string()))?
        == Some(trk_core::config_v2::Grammar::Legacy);
    let manifest = from.filter(|path| path.is_file());
    let (mut files, shared_v2) = source_files(preset, from, minimal, legacy)?;
    let source = if minimal {
        Source::Shared
    } else if let Some(path) = manifest {
        Source::Manifest {
            path: path.canonicalize()?,
            composition: "local".into(),
        }
    } else if let Some(path) = from {
        Source::Custom {
            path: path.canonicalize()?,
        }
    } else if legacy {
        Source::Preset {
            name: preset.to_owned(),
        }
    } else {
        Source::Bundle {
            name: "builtin:standard@1".into(),
            composition: preset.to_owned(),
        }
    };
    let landing = if minimal || from.is_some() {
        "merge"
    } else {
        seed::landing(preset).expect("built-in preset has a landing recipe")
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
    let mut preview_user = None;
    if let Some(content) = files.get_mut(Path::new("config.toml")) {
        let template = std::str::from_utf8(content)
            .map_err(|e| bad_args(format!("install source config.toml is not UTF-8: {e}")))?;
        let mut rendered = template
            .replace(
                "{{EMAIL_LINE}}",
                &match &email {
                    Some(e) => format!("email = {}", toml::Value::String(e.clone())),
                    None => "# email = \"you@example.com\"".to_string(),
                },
            )
            .replace("{{PREFIX}}", &prefix)
            .replace("{{DEFAULT_TYPE}}", seed::DEFAULT_TYPE)
            .replace(
                "{{BASE}}",
                &toml::Value::String(env::detect_base(&root)).to_string(),
            )
            .replace(
                "{{LANDING}}",
                &toml::Value::String(landing.to_owned()).to_string(),
            );
        let inherited_launcher = if !minimal && from.is_none() && (!config_path.exists() || force) {
            shared_launcher()?
        } else {
            None
        };
        let prefer_rex = inherited_launcher
            .as_ref()
            .is_none_or(|launcher| !has_launcher_choice(launcher));
        if !minimal && from.is_none() && (!config_path.exists() || force) && guided.is_none() {
            detected = Some(if legacy {
                detect_seed_profiles(&mut rendered, prefer_rex)
            } else {
                detect_bundle_profiles(&mut rendered, prefer_rex)
            });
        }
        if let Some(launcher) = &inherited_launcher {
            inherit_launcher(&mut rendered, launcher, !legacy);
        }
        if let Some(setup) = guided
            && !config_path.exists()
        {
            setup.apply(&mut rendered);
        }
        if (!config_path.exists() || force)
            && ((!minimal && !legacy && from.is_none()) || manifest.is_some() || shared_v2)
        {
            // Generated imports are absolute or embedded, never temp-relative.
            let temp = tempfile::tempdir()?;
            std::fs::write(temp.path().join("config.toml"), &rendered)?;
            let config = trk_core::config::ConfigDir::new(temp.path());
            let schema2 = crate::schema2::Schema2::load(&config)?
                .expect("generated bundle config is schema 2");
            let mut user = schema2.user_config()?;
            if !minimal && from.is_none() {
                user.run.landing = landing.to_owned();
            }
            preview_user = Some(user);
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
        let config = trk_core::config::ConfigDir::new(&dir);
        let user = if config_path.exists() {
            let env = Env::at(env::Location::find(g), g)?;
            let mut user = env.user.clone();
            user.run.landing = landing_mode(&env).to_owned();
            user
        } else if let Some(user) = preview_user {
            user
        } else {
            let bytes = &files[Path::new("config.toml")];
            config
                .parse_user_config(std::str::from_utf8(bytes).expect("rendered config is UTF-8"))?
        };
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
        if !setup.confirm(&dir, &files, &user, &root)? {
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
            if let Ok(installed) = std::fs::read_to_string(&p)
                && let Some(upgraded) = seed::upgraded_resource(&name, &installed)
            {
                std::fs::write(&p, upgraded)?;
                written.push(name);
                continue;
            }
            kept.push(name.clone());
            if std::fs::read(&p).is_ok_and(|installed| {
                if rel == Path::new("config.toml") {
                    // Compare profiles, not project identity or formatting.
                    let parse = |bytes: &[u8]| {
                        std::str::from_utf8(bytes)
                            .ok()
                            .and_then(|s| toml::from_str::<toml::Table>(s).ok())
                    };
                    match (parse(&installed), parse(&content)) {
                        (Some(mut installed), Some(mut source)) => {
                            if from.is_none() {
                                // Install-time preferences are machine-specific, not profile drift.
                                for config in [&mut installed, &mut source] {
                                    if let Some(harness) = config
                                        .get_mut("harness")
                                        .and_then(toml::Value::as_table_mut)
                                    {
                                        harness.remove("prefer");
                                    }
                                }
                            }
                            installed.get("harness") != source.get("harness")
                        }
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
    let created = !env.db.is_file();
    trk_core::Store::install(&env.db, env.store_opts()?)?;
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
        env.db.display(),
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
        match landing_mode(&env) {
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
                "no harness detected: install omp, claude, codex, opencode, or pi and select [compute] default in schema-2 config ([harness] prefer in legacy config)".to_owned(),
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
    if let Some(schema2) = &env.schema2 {
        text.push_str("\n\nNext: trk create \"First task\"");
        if let Ok((_, issue_type)) = schema2.catalog.select_type(None) {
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
    } else if guided.is_some() {
        text.push_str("\n\nNext: trk create \"First task\" -d \"Describe the work\"");
    } else {
        text.push_str(
            "\n\nNext:\n  trk create \"…\" -d \"…\"\n  trk run                          (start an agent on the first ready issue)\n  trk queue run --watch            (in a spare terminal: runs waiting conditions)",
        );
    }
    Ok(Out::Text(
        text,
        json!({"root": root, "dir": dir, "db": env.db, "db_created": created,
               "prefix": env.user.issues.prefix, "written": written, "kept": kept,
               "differ": differ, "detected": detected, "install_source": install_source, "skill": skill.data,
               "herdr": herdr.map(|(_, data)| data), "warnings": warnings}),
    ))
}
