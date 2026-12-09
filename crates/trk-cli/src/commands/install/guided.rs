use std::io::{self, IsTerminal, Write};
use std::path::Path;

use trk_core::config::{ConfigDir, UserConfig};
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

fn available(schema: &crate::schema2::Schema2, root: &Path) -> Result<DetectedProfiles> {
    use trk_agent::plan::{CompileInput, Overrides, SessionContext};
    let issue_type = schema
        .catalog
        .default_type
        .as_ref()
        .expect("selected default")
        .value
        .as_str();
    let issue = serde_json::json!({
        "id": "setup-preview", "title": "Setup preview", "type": issue_type,
        "priority": "P2", "difficulty": null, "description": "",
        "content": {"kind": "fields", "fields": [], "answers": {}},
        "state": "open", "claim": null, "tags": [], "notes": [],
        "deps": {"blocked_by": [], "blocks": []}
    });
    let directory = root.join(".trk/sessions/setup-preview");
    let checkout = env::git_info(root);
    let worktree = root
        .join(env::expand_tilde(
            schema
                .catalog
                .settings
                .run
                .worktrees
                .as_deref()
                .unwrap_or(".trk/worktrees"),
        ))
        .join("setup-preview");
    let binary = std::env::current_exe()?;
    let environment = std::collections::BTreeMap::new();
    let plan = schema.compiler().compile(CompileInput {
        issue: &issue,
        epics: &[],
        note: None,
        overrides: Overrides::default(),
        session: SessionContext {
            project_root: root,
            checkout_root: checkout.as_ref().map(|git| git.toplevel.as_path()),
            issue_worktree: checkout.as_ref().map(|_| worktree.as_path()),
            session_dir: &directory,
            is_git: checkout.is_some(),
            base: schema
                .catalog
                .settings
                .run
                .base
                .as_deref()
                .unwrap_or("main"),
            actor: "agent:preview:setup",
            terminal: "setup-preview",
            trk_bin: &binary,
            trk_env: &environment,
            gate_discovery: None,
        },
    })?;
    if !trk_agent::harness::installed(&plan.execution.argv[0]) {
        return Err(bad_args("the shared default harness is not installed"));
    }
    let harnesses = vec![plan.harness.reference.identity.name.as_str().to_owned()];
    let settings = &schema.catalog.settings.launcher;
    let mut launchers = Vec::new();
    for name in settings.use_profiles.iter().flatten() {
        if let Some(profile) = settings.profiles.get(name) {
            let profile = launcher::from_schema2(name.as_str(), profile, settings);
            let available = if profile.is_rex() {
                profile
                    .profile
                    .server
                    .as_deref()
                    .is_some_and(|server| crate::rex::qualify_local(server).is_ok())
            } else {
                (profile.is_herdr()
                    || profile
                        .profile
                        .start
                        .as_ref()
                        .is_some_and(|v| !v.is_empty()))
                    && profile.is_available()
            };
            if available {
                launchers.push(name.as_str().to_owned());
            }
        }
    }
    Ok(DetectedProfiles {
        launchers,
        harnesses,
        rex_server: None,
    })
}

fn shared(root: &Path) -> Result<Option<DetectedProfiles>> {
    let Some(path) = trk_core::config::user_dir() else {
        return Ok(None);
    };
    let cfg = ConfigDir::with_user_dir(path, None);
    if !cfg.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(cfg.path.join("config.toml"))?;
    if toml::from_str::<toml::Table>(&text).is_ok_and(|table| table.is_empty()) {
        return Ok(None);
    }
    // Invalid shared settings would also break the final layered install. Fail
    // before any project writes instead of silently ignoring that layer.
    let schema = crate::schema2::Schema2::load(&cfg)?;
    if schema.catalog.select_type(None).is_err() {
        return Ok(None);
    }
    Ok(available(&schema, root).ok())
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
            super::landing_mode(&env.schema2),
            verification(&env.user.run.verify)
        );
    } else if agents {
        let inherited = shared(&loc.root)?;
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
        if setup.minimal {
            // Shared composition owns compute and landing policy; do not replace
            // custom resources with similarly named standard bundle exports.
            return super::install(g, false, prefix, setup.preset, None, true, Some(&setup));
        }
        let prefer_rex = super::shared_launcher()?
            .as_ref()
            .is_none_or(|launcher| !super::has_launcher_choice(launcher));
        let source = trk_core::seed::BUNDLE_CONFIG
            .replace("{{COMPOSITION}}", "local")
            .replace("{{EMAIL_LINE}}", "# email not set")
            .replace("{{PREFIX}}", "trk")
            .replace("{{BASE}}", "\"main\"");
        let mut source = source
            .parse::<toml_edit::DocumentMut>()
            .expect("rendered bundle config");
        let mut detected = super::detect_bundle_profiles(&mut source, false);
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
    pub(super) fn apply(&self, config: &mut toml_edit::DocumentMut) {
        for (section, key, value) in &self.settings {
            if *section == "harness" && *key == "prefer" {
                if let Some(harness) = value
                    .as_array()
                    .and_then(|names| names.first())
                    .and_then(toml::Value::as_str)
                {
                    super::select_compute(config, harness);
                }
            } else if !(*section == "run" && *key == "landing") {
                set(config, section, key, value);
            }
        }
        if let Some(server) = &self.rex_server {
            super::set_rex_profile(config, server);
        }
    }

    pub(super) fn confirm(
        &self,
        dir: &Path,
        files: &InstallFiles,
        user: &UserConfig,
        schema: &crate::schema2::Schema2,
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
            super::landing_mode(schema),
            verification(&user.run.verify)
        );
        if self.agents {
            println!(
                "Compute default ([compute] default), resolved profile: {}",
                schema
                    .catalog
                    .compute
                    .default
                    .as_ref()
                    .map_or("(none)", |field| field.value.identity.name.as_str())
            );
            let launchers = schema
                .catalog
                .settings
                .launcher
                .use_profiles
                .as_ref()
                .map(|names| {
                    names
                        .iter()
                        .map(|name| name.as_str())
                        .collect::<Vec<_>>()
                        .join(" > ")
                });
            println!(
                "Launcher preferences: {} (empty means use trk run --foreground)",
                launchers.as_deref().unwrap_or("(none)")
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
pub(super) fn set(
    config: &mut toml_edit::DocumentMut,
    section: &str,
    key: &str,
    value: &toml::Value,
) {
    let mut table = config.as_item_mut();
    for part in section.split('.') {
        if table.get(part).is_none() {
            let mut child = toml_edit::Table::new();
            child.set_implicit(true);
            table[part] = toml_edit::Item::Table(child);
        }
        table = &mut table[part];
    }
    let mut replacement =
        serde::Serialize::serialize(value, toml_edit::ser::ValueSerializer::new())
            .expect("installer setting value");
    if let Some(previous) = table.get(key).and_then(toml_edit::Item::as_value) {
        *replacement.decor_mut() = previous.decor().clone();
    }
    table[key] = toml_edit::Item::Value(replacement);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selections_replace_multiline_values_under_equivalent_headers() {
        let mut config: toml_edit::DocumentMut = r#"# seed comment
["run"] # quoted run header
# verification guidance
"verify" = """
old command
[not.a.table]
""" # keep inline guidance
worktrees = ".trk/worktrees"

['launcher'] # quoted launcher header
'use' = [
    "tmux",
    "hc",
] # keep launcher guidance

["compute"]
default = "std.compute.normal"
"#
        .parse()
        .unwrap();
        let setup = Setup {
            minimal: false,
            preset: "github",
            agents: true,
            existing: false,
            settings: vec![
                (
                    "harness",
                    "prefer",
                    toml::Value::Array(vec!["opencode".into()]),
                ),
                ("launcher", "use", toml::Value::Array(vec![])),
                ("run", "landing", "pr".into()),
                ("run", "verify", "printf 'chosen'\nprintf 'next'".into()),
            ],
            rex_server: Some("unix:///chosen.sock".into()),
        };
        setup.apply(&mut config);
        let rendered = config.to_string();
        let parsed: toml::Table = toml::from_str(&rendered).unwrap();
        assert_eq!(
            parsed["run"]["verify"].as_str(),
            Some("printf 'chosen'\nprintf 'next'")
        );
        assert_eq!(parsed["run"]["worktrees"].as_str(), Some(".trk/worktrees"));
        assert!(!parsed["run"].as_table().unwrap().contains_key("landing"));
        assert!(!parsed.contains_key("harness"));
        assert!(parsed["launcher"]["use"].as_array().unwrap().is_empty());
        assert_eq!(
            parsed["launcher"]["profiles"]["rex"]["driver"].as_str(),
            Some("rex")
        );
        assert_eq!(
            parsed["launcher"]["profiles"]["rex"]["server"].as_str(),
            Some("unix:///chosen.sock")
        );
        assert_eq!(
            parsed["compute"]["default"].as_str(),
            Some("compute.installed")
        );
        assert_eq!(
            parsed["compute"]["profiles"]["installed"]["harness"].as_str(),
            Some("std.harnesses.opencode")
        );
        assert_eq!(
            parsed["compute"]["profiles"]["installed"]["model"].as_str(),
            Some("openai/gpt-6.1-sol")
        );
        for comment in [
            "# seed comment",
            "# quoted run header",
            "# verification guidance",
            "# keep inline guidance",
            "# quoted launcher header",
            "# keep launcher guidance",
        ] {
            assert!(rendered.contains(comment), "{rendered}");
        }
    }
}
