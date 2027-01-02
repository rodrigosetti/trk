use std::io::{self, IsTerminal, Write};
use std::path::Path;

use trk_core::config::UserConfig;
use trk_core::error::{Result, bad_args};

use super::InstallFiles;
use crate::Global;
use crate::env;
use crate::render::Out;

pub(super) struct Setup {
    pub agents: bool,
    existing: bool,
    choices: Option<AgentChoices>,
}

struct AgentChoices {
    harness: String,
    launcher: Option<String>,
    rex_server: Option<String>,
    verify: String,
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

fn choose_landing(dir: &Path) -> Result<Option<&'static str>> {
    let mut presets = trk_core::seed::PRESETS.to_vec();
    presets.sort_by_key(|name| *name != "local");
    let config = trk_core::config::ConfigDir::new(dir);
    let mut labels = Vec::with_capacity(presets.len());
    for &name in &presets {
        let source = trk_core::seed::BUNDLE_CONFIG
            .replace("{{COMPOSITION}}", name)
            .replace("{{EMAIL_LINE}}", "");
        let schema = crate::schema2::Schema2::from_text(&config, &source)?;
        let label = schema
            .catalog
            .resources
            .landings
            .into_values()
            .find_map(|landing| landing.setup?.value.label);
        labels.push(label.unwrap_or_else(|| name.into()));
    }
    Ok(choose("Landing", &labels)?.map(|index| presets[index]))
}

pub(super) fn run(g: &Global) -> Result<Out> {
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
    let loc = env::Location::find(g)?;
    for warning in super::preflight(&loc)? {
        println!("Warning: {warning}");
    }
    let existing = loc.home.dir.join("config.toml").exists();
    println!("Guided user setup — q or EOF cancels; nothing is written before confirmation.");
    println!(
        "Binary: {} (already installed; not moved)",
        std::env::current_exe()?.display()
    );
    println!(
        "Tracker home: {}\nDatabase: {}",
        loc.home.dir.display(),
        loc.home.db.display()
    );
    let Some(mode) = choose("Setup mode", &["Tracking only".into(), "Run agents".into()])? else {
        return Ok(cancelled());
    };
    let agents = mode == 1;
    let mut composition = "local";
    let mut setup = Setup {
        agents,
        existing,
        choices: None,
    };
    if existing {
        println!(
            "Existing configuration and custom files will be preserved. Harness, launcher, landing and verification choices are kept."
        );
    } else if agents {
        let source = trk_core::seed::BUNDLE_CONFIG
            .replace("{{COMPOSITION}}", "local")
            .replace("{{EMAIL_LINE}}", "# email not set");
        let source = source
            .parse::<toml_edit::DocumentMut>()
            .map_err(|error| bad_args(format!("invalid bundle configuration: {error}")))?;
        let mut detected = super::available_bundle_profiles(&source)?;
        if detected.harnesses.is_empty() {
            println!(
                "No harness detected. Install omp, claude, codex, opencode or pi, then rerun guided setup."
            );
            return Ok(cancelled());
        }
        let Some(harness) = choose("Harness", &detected.harnesses)? else {
            return Ok(cancelled());
        };
        if super::native_rex_harness(&detected.harnesses[harness]) {
            match crate::rex::discover_local() {
                Ok(server) => {
                    detected.launchers.insert(0, "rex".into());
                    detected.rex_server = Some(server);
                }
                Err(error) => println!("Rex unavailable: {error}"),
            }
        } else {
            println!(
                "Rex unavailable: harness {} does not support native Rex runs; choose omp, claude-code, codex or pi to use Rex.",
                detected.harnesses[harness]
            );
        }
        let mut launchers = detected.launchers;
        launchers.push("Foreground (use trk run --foreground)".into());
        let Some(launcher) = choose("Launcher", &launchers)? else {
            return Ok(cancelled());
        };
        let Some(landing) = choose_landing(&loc.home.dir)? else {
            return Ok(cancelled());
        };
        composition = landing;
        println!("Empty verification skips verification, not the selected landing.");
        println!(
            "The command runs in the issue worktree during landing, not during setup. Include dependency setup if needed."
        );
        let Some(verify) = answer("Verification command (empty skips verification): ")? else {
            return Ok(cancelled());
        };
        let launcher = (launcher + 1 != launchers.len()).then(|| launchers.swap_remove(launcher));
        setup.choices = Some(AgentChoices {
            harness: detected.harnesses.swap_remove(harness),
            rex_server: if launcher.as_deref() == Some("rex") {
                detected.rex_server
            } else {
                None
            },
            launcher,
            verify,
        });
    }
    super::install(g, composition, None, false, Some(&setup))
}

fn verification(command: &str) -> &str {
    if command.trim().is_empty() {
        "empty: skips verification, not landing"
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
        let Some(choices) = &self.choices else {
            return;
        };
        super::select_compute(config, &choices.harness);
        let launchers = choices
            .launcher
            .iter()
            .map(String::as_str)
            .collect::<toml_edit::Array>();
        set(config, "launcher", "use", launchers);
        set(config, "run", "verify", choices.verify.as_str());
        if let Some(server) = &choices.rex_server {
            super::set_rex_profile(config, server);
        }
    }

    pub(super) fn confirm(
        &self,
        dir: &Path,
        files: &InstallFiles,
        user: &UserConfig,
        schema: &crate::schema2::Schema2,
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
                "existing user resources kept; no new resource overrides"
            } else {
                "built-in bundle standard@1; no copied resources"
            }
        );
        println!(
            "Landing: {}; verification: {}",
            super::landing_modes(schema),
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
                        .map(trk_core::config_v2::Name::as_str)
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
            let root = env::home();
            println!(
                "  set up skill (preserve custom paths) {}",
                root.join(&user.skill.path).display()
            );
            for link in &user.skill.links {
                println!("  skill link {}", root.join(link).display());
            }
        }
        println!("  no checkout changes; no agents or verification commands run now");
        Ok(answer("Apply setup? [y/N]: ")?
            .is_some_and(|v| v.eq_ignore_ascii_case("y") || v.eq_ignore_ascii_case("yes")))
    }
}

// Edit only selected values in a new config, retaining the seeded comments and
// profile definitions. Existing user configs never reach this function.
pub(super) fn set(
    config: &mut toml_edit::DocumentMut,
    section: &str,
    key: &str,
    value: impl Into<toml_edit::Value>,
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
    let mut replacement = value.into();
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
worktrees = "custom-worktrees"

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
            agents: true,
            existing: false,
            choices: Some(AgentChoices {
                harness: "opencode".into(),
                launcher: Some("rex".into()),
                verify: "printf 'chosen'\nprintf 'next'".into(),
                rex_server: Some("unix:///chosen.sock".into()),
            }),
        };
        setup.apply(&mut config);
        let rendered = config.to_string();
        let parsed: toml::Table = toml::from_str(&rendered).unwrap();
        assert_eq!(
            parsed["run"]["verify"].as_str(),
            Some("printf 'chosen'\nprintf 'next'")
        );
        assert_eq!(
            parsed["run"]["worktrees"].as_str(),
            Some("custom-worktrees")
        );
        assert!(!parsed["run"].as_table().unwrap().contains_key("landing"));
        assert!(!parsed.contains_key("harness"));
        assert_eq!(parsed["launcher"]["use"][0].as_str(), Some("rex"));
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
