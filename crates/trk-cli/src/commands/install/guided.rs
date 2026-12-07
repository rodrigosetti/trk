use std::io::{self, IsTerminal, Write};
use std::path::Path;

use trk_core::config::{ConfigDir, Level, UserConfig};
use trk_core::error::{Result, bad_args};

use super::{DetectedProfiles, InstallFiles};
use crate::env::{self, Env};
use crate::render::Out;
use crate::{Global, launcher};

pub(super) struct Setup {
    pub minimal: bool,
    pub preset: &'static str,
    pub agents: bool,
    existing: bool,
    settings: Vec<(&'static str, &'static str, toml::Value)>,
    rex_server: Option<String>,
}

fn answer(prompt: &str) -> Result<Option<String>> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 || line.trim().eq_ignore_ascii_case("q") {
        return Ok(None);
    }
    Ok(Some(line.trim().to_owned()))
}

fn choose(label: &str, choices: &[String]) -> Result<Option<usize>> {
    println!("{label}");
    for (index, choice) in choices.iter().enumerate() {
        println!("  {}. {choice}", index + 1);
    }
    loop {
        let Some(value) = answer("Choice [1] (q cancels): ")? else {
            return Ok(None);
        };
        if value.is_empty() {
            return Ok(Some(0));
        }
        if let Ok(index) = value.parse::<usize>()
            && index > 0
            && index <= choices.len()
        {
            return Ok(Some(index - 1));
        }
        println!(
            "Choose a number from 1 to {}, or q to cancel.",
            choices.len()
        );
    }
}

fn available(user: &UserConfig) -> Result<DetectedProfiles> {
    let profiles = trk_agent::harness::profiles(user)?;
    let mut harnesses = Vec::new();
    // Retain configured preference order, then include other installed profiles.
    if let Some(prefer) = user.harness.get("prefer").and_then(toml::Value::as_array) {
        for name in prefer.iter().filter_map(toml::Value::as_str) {
            if profiles
                .get(name)
                .is_some_and(|p| trk_agent::harness::installed(&p.command))
            {
                harnesses.push(name.to_owned());
            }
        }
    }
    for (name, profile) in profiles {
        if !harnesses.contains(&name) && trk_agent::harness::installed(&profile.command) {
            harnesses.push(name);
        }
    }
    let mut launchers = Vec::new();
    if let Some(root) = &user.launcher
        && let Some(names) = root.get("use").and_then(toml::Value::as_array)
    {
        for name in names.iter().filter_map(toml::Value::as_str) {
            if let Some(value) = root.get(name) {
                let profile: launcher::Launcher = value
                    .clone()
                    .try_into()
                    .map_err(|e| bad_args(format!("invalid launcher profile {name}: {e}")))?;
                let available = if profile.is_rex() {
                    profile
                        .server
                        .as_deref()
                        .is_some_and(|server| crate::rex::qualify_local(server).is_ok())
                } else {
                    (profile.is_herdr() || profile.start.as_ref().is_some_and(|v| !v.is_empty()))
                        && profile.is_available()
                };
                if available {
                    launchers.push(name.to_owned());
                }
            }
        }
    }
    Ok(DetectedProfiles {
        launchers,
        harnesses,
        rex_server: None,
    })
}

fn shared() -> Result<Option<DetectedProfiles>> {
    let Some(path) = trk_core::config::user_dir() else {
        return Ok(None);
    };
    let cfg = ConfigDir::with_user_dir(path, None);
    if !cfg.exists() {
        return Ok(None);
    }
    // Invalid shared settings would also break the final layered install. Fail
    // before any project writes instead of silently ignoring that layer.
    let user = cfg.user_config()?;
    if cfg.files_in("agents", "toml").is_empty()
        || trk_agent::check::check_agents(&cfg, &user)
            .iter()
            .any(|d| d.level == Level::Error)
    {
        return Ok(None);
    }
    let routing = trk_agent::routing::RoutingConfig::new(&cfg);
    let route = routing.resolve(&user.issues.default_type, None)?;
    let agent = routing.load(&route)?;
    let profiles = trk_agent::harness::profiles(&user)?;
    if trk_agent::harness::choose(&agent.agent, &profiles, None).is_err() {
        return Ok(None);
    }
    Ok(available(&user).ok())
}

pub(super) fn run(g: &Global, prefix: Option<String>) -> Result<Out> {
    if g.json
        || matches!(g.format.as_deref(), Some("json" | "jsonl"))
        || !io::stdin().is_terminal()
        || !io::stdout().is_terminal()
    {
        return Err(
            bad_args("--guided requires terminal input/output and pretty output")
                .with_hint("use plain `trk install` for noninteractive or JSON setup"),
        );
    }
    let loc = env::Location::find(g);
    let existing = loc.dir.join("config.toml").exists();
    if let Some(prefix) = &prefix {
        trk_core::store::check_prefix(prefix)?;
        if existing {
            return Err(bad_args(
                "existing project prefix is preserved; edit [issues] prefix in config.toml",
            ));
        }
    }
    println!("Guided project setup — q or EOF cancels; nothing is written before confirmation.");
    println!(
        "Binary: {} (already installed; not moved)",
        std::env::current_exe()?.display()
    );
    if let Some(path) = trk_core::config::user_dir() {
        println!(
            "Optional shared defaults: {} (unchanged; read only; no shared database)",
            path.display()
        );
    } else {
        println!("Optional shared defaults: not configured (no shared database)");
    }
    println!(
        "Project state: {}\nDatabase: {}",
        loc.dir.display(),
        loc.db().display()
    );
    let Some(mode) = choose("Setup mode", &["Tracking only".into(), "Run agents".into()])? else {
        return Ok(cancelled());
    };
    let agents = mode == 1;
    let mut setup = Setup {
        minimal: false,
        preset: "local",
        agents,
        existing,
        settings: Vec::new(),
        rex_server: None,
    };
    if existing {
        let env = Env::at(loc, g)?;
        println!(
            "Existing configuration and custom files will be preserved. Harness, launcher, landing and verification choices are kept."
        );
        println!(
            "Landing: {}; verification: {}",
            env.user.run.landing,
            verification(&env.user.run.verify)
        );
    } else if agents {
        let inherited = shared()?;
        if inherited.is_some() {
            let Some(source) = choose(
                "Resource source",
                &[
                    "Built-in bundle (standard@1)".into(),
                    "Shared inheritance (minimal project config)".into(),
                ],
            )?
            else {
                return Ok(cancelled());
            };
            setup.minimal = source == 1;
        } else {
            println!("No usable shared agent resources; selecting the built-in bundle.");
        }
        let prefer_rex = !setup.minimal
            && super::shared_launcher()?
                .as_ref()
                .is_none_or(|launcher| !super::has_launcher_choice(launcher));
        let mut detected = if setup.minimal {
            inherited.expect("shared choice requires usable resources")
        } else {
            let files = trk_core::seed::preset("local").expect("local preset exists");
            let mut source = std::str::from_utf8(files["config.toml"])
                .expect("seed is UTF-8")
                .replace("{{EMAIL_LINE}}", "# email not set")
                .replace("{{BASE}}", "\"main\"")
                .replace("{{LANDING}}", "\"merge\"");
            super::detect_seed_profiles(&mut source, false)
        };
        if detected.harnesses.is_empty() {
            println!(
                "No harness detected. Install omp, claude, codex, opencode or pi, then rerun guided setup."
            );
            return Ok(cancelled());
        }
        let Some(harness) = choose("Harness", &detected.harnesses)? else {
            return Ok(cancelled());
        };
        if !super::native_rex_harness(&detected.harnesses[harness]) {
            detected.launchers.retain(|name| name != "rex");
            detected.rex_server = None;
        } else if prefer_rex && let Some(server) = crate::rex::discover_local() {
            detected.launchers.insert(0, "rex".into());
            detected.rex_server = Some(server);
        }
        let mut launchers = detected.launchers;
        launchers.push("Foreground (use trk run --foreground)".into());
        let Some(launcher) = choose("Launcher", &launchers)? else {
            return Ok(cancelled());
        };
        if launchers[launcher] == "rex" {
            setup.rex_server = detected.rex_server;
        }
        let Some(landing) = choose(
            "Landing",
            &[
                "Local merge (no review or approval)".into(),
                "GitHub PR (requires authenticated gh)".into(),
            ],
        )?
        else {
            return Ok(cancelled());
        };
        if setup.minimal {
            // Both landing choices must be real inherited resources, not an
            // invitation to install a project whose selected template is absent.
            let cfg = ConfigDir::with_user_dir(
                trk_core::config::user_dir().expect("shared directory"),
                None,
            );
            let name = if landing == 0 { "merge" } else { "pr" };
            if !cfg
                .resolve(format!("prompts/_landing.{name}.md.j2"))
                .is_file()
            {
                println!(
                    "Shared resources do not supply the {name} landing template. Choose the built-in bundle instead."
                );
                return Ok(cancelled());
            }
        }
        setup.preset = if landing == 0 { "local" } else { "github" };
        if landing == 1 && !trk_agent::harness::installed("gh") {
            println!(
                "GitHub CLI `gh` is not on PATH; install it and authenticate before PR landing."
            );
        }
        println!(
            "Empty verification skips verification, NOT the merge; local landing needs no review or approval."
        );
        println!(
            "The command runs in the issue worktree during landing, not during setup. Include dependency setup if needed."
        );
        let Some(verify) = answer("Verification command (empty skips verification): ")? else {
            return Ok(cancelled());
        };
        let strings = |values: Vec<String>| {
            toml::Value::Array(values.into_iter().map(toml::Value::String).collect())
        };
        setup.settings = vec![
            (
                "harness",
                "prefer",
                strings(vec![detected.harnesses[harness].clone()]),
            ),
            (
                "launcher",
                "use",
                strings(if launcher + 1 == launchers.len() {
                    vec![]
                } else {
                    vec![launchers[launcher].clone()]
                }),
            ),
            (
                "run",
                "landing",
                toml::Value::String(if landing == 0 { "merge" } else { "pr" }.into()),
            ),
            ("run", "verify", toml::Value::String(verify)),
        ];
    }
    super::install(
        g,
        false,
        prefix,
        setup.preset,
        None,
        setup.minimal,
        Some(&setup),
    )
}

fn verification(command: &str) -> &str {
    if command.trim().is_empty() {
        "empty: skips verification, NOT the merge"
    } else {
        command
    }
}

pub(super) fn cancelled() -> Out {
    Out::Text(
        "Cancelled; no changes written.".into(),
        serde_json::json!({"cancelled": true}),
    )
}

impl Setup {
    pub(super) fn apply(&self, config: &mut String) {
        let schema2 = config.starts_with("# Explicit bundle");
        for (section, key, value) in &self.settings {
            if schema2 && *section == "harness" && *key == "prefer" {
                if let Some(harness) = value
                    .as_array()
                    .and_then(|names| names.first())
                    .and_then(toml::Value::as_str)
                {
                    super::select_compute(config, harness);
                }
            } else if !(schema2 && *section == "run" && *key == "landing") {
                set(config, section, key, value);
            }
        }
        if let Some(server) = &self.rex_server {
            super::set_rex_profile(config, server, schema2);
        }
    }

    pub(super) fn confirm(
        &self,
        dir: &Path,
        files: &InstallFiles,
        user: &UserConfig,
        root: &Path,
    ) -> Result<bool> {
        println!("\nSetup preview");
        println!(
            "Mode: {}",
            if self.agents {
                "running agents"
            } else {
                "tracking only (agent resources remain dormant)"
            }
        );
        println!(
            "Resources: {}",
            if self.existing {
                "existing project/shared resources kept; no new resource overrides"
            } else if self.minimal {
                "shared inheritance; shared files unchanged"
            } else {
                "built-in bundle standard@1; no copied resources"
            }
        );
        println!(
            "Landing: {}; verification: {}",
            user.run.landing,
            verification(&user.run.verify)
        );
        if self.agents {
            println!(
                "Harness preferences: {}",
                self.settings
                    .iter()
                    .find(|(section, key, _)| *section == "harness" && *key == "prefer")
                    .map(|(_, _, value)| value)
                    .or_else(|| user.harness.get("prefer"))
                    .map_or_else(|| "(composition default)".into(), ToString::to_string)
            );
            let launchers = user.launcher.as_ref().and_then(|v| v.get("use"));
            println!(
                "Launcher preferences: {} (empty means use trk run --foreground)",
                launchers.map_or_else(|| "(automatic)".into(), ToString::to_string)
            );
        }
        for rel in files.keys() {
            let path = dir.join(rel);
            println!(
                "  {} {}",
                if path.exists() { "keep" } else { "write" },
                path.display()
            );
        }
        println!("  initialize/upgrade {}", dir.join(env::DB_NAME).display());
        if user.skill.path.is_empty() {
            println!("  skill disabled");
        } else {
            println!("  refresh skill {}", root.join(&user.skill.path).display());
            for link in &user.skill.links {
                println!("  skill link {}", root.join(link).display());
            }
        }
        println!(
            "  refresh already-installed Herdr mods in {}",
            crate::herdr_ui::app_home().display()
        );
        println!("  update Git excludes when needed; no agents or verification commands run now");
        Ok(answer("Apply setup? [y/N]: ")?
            .is_some_and(|v| v.eq_ignore_ascii_case("y") || v.eq_ignore_ascii_case("yes")))
    }
}

// Edit only selected values in a new config, retaining the seeded comments and
// profile definitions. Existing project configs never reach this function.
pub(super) fn set(config: &mut String, section: &str, key: &str, value: &toml::Value) {
    let header = format!("[{section}]\n");
    let Some(start) = config.find(&header).map(|pos| pos + header.len()) else {
        config.push_str(&format!("\n{header}{key} = {value}\n"));
        return;
    };
    let end = config[start..]
        .find("\n[")
        .map_or(config.len(), |pos| start + pos + 1);
    let mut offset = start;
    for line in config[start..end].split_inclusive('\n') {
        if line
            .split_once('=')
            .is_some_and(|(name, _)| name.trim() == key)
        {
            config.replace_range(offset..offset + line.len(), &format!("{key} = {value}\n"));
            return;
        }
        offset += line.len();
    }
    config.insert_str(start, &format!("{key} = {value}\n"));
}
