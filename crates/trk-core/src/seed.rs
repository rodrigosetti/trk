//! Build-time embedded configuration, independent of the source checkout.

use std::collections::BTreeMap;

include!(concat!(env!("OUT_DIR"), "/seed.rs"));

pub const CONFIG_TOML: &str = include_str!("../../../seed/config.toml");

/// New installations select a bundle; legacy seeds remain upgrade inputs only.
pub const BUNDLE_CONFIG: &str = include_str!("../../../seed/bundle-config.toml");

/// Built-in fallback for projects whose config predates `[issues] default_type`.
pub const DEFAULT_TYPE: &str = include_str!("../../../seed/default_type.txt").trim_ascii();

/// Installed ignore rules live outside the seed tree so they do not hide new
/// seed files from Git.
pub const GITIGNORE: &[u8] = b"# Written by `trk install`: nothing in .trk/ is tracked.\n*\n";

/// Landing recipe selected by a built-in preset; metadata is not installed.
pub fn landing(name: &str) -> Option<&'static str> {
    TREE.iter().find_map(|(path, content)| {
        let (preset, relative) = path.strip_prefix("presets/")?.split_once('/')?;
        (preset == name && relative == "landing.txt").then(|| {
            std::str::from_utf8(content)
                .expect("UTF-8 landing recipe")
                .trim()
        })
    })
}

/// Common files with the named preset layered over them. Preset paths are
/// relative to the install directory, not to `seed/presets/`.
pub fn preset(name: &str) -> Option<BTreeMap<&'static str, &'static [u8]>> {
    if !PRESETS.contains(&name) {
        return None;
    }
    let mut files: BTreeMap<_, _> = TREE
        .iter()
        .copied()
        .filter(|(path, _)| {
            !path.starts_with("presets/")
                && !matches!(*path, "default_type.txt" | "bundle-config.toml")
        })
        .collect();
    files.insert(".gitignore", GITIGNORE);
    for &(path, content) in TREE {
        if let Some((preset, relative)) = path
            .strip_prefix("presets/")
            .and_then(|p| p.split_once('/'))
            && preset == name
            && relative != "landing.txt"
        {
            files.insert(relative, content);
        }
    }
    Some(files)
}

/// Upgrade byte-for-byte shipped MCP-era prompts without replacing user edits.
/// The same lookup is used at install time and when resolving an older user layer.
pub fn upgraded_resource(path: &str, source: &str) -> Option<&'static str> {
    use sha2::{Digest, Sha256};
    let expected = match path {
        "prompts/_landing.merge.md.j2" => {
            "6a66b6cf116d0466cbb641be6f05d0e743e37ea3145420897d74e0dbaee10a9a"
        }
        "prompts/_landing.pr.md.j2" => {
            "9c215e96ca268979812c630f934161bce609b5587b23c6567b053094f794347d"
        }
        "prompts/_rules.md.j2" => {
            "986e84eb190b5cfc30e7bdc22082dbcb051b069df919c20296fbc942bc7779b6"
        }
        "prompts/briefing.md.j2" => {
            "23f2f779789deb6f4e5cc32f76497ad23259d9491320f2bb4b0622321db64fab"
        }
        "prompts/implementer.instructions.md.j2" => {
            "ad423597d88f724bbb4e424279da88056dac432cc29870aac4bdda75182fb7b1"
        }
        "prompts/operator.instructions.md.j2" => {
            "b1b7154b4bffc2f0c7dbdccd19f4f63e000e0aac38f1f5ba40b336ef97fc4f19"
        }
        "prompts/researcher.instructions.md.j2" => {
            "31c90a262258e1aa14739779c40fe5e5ce38a04b4835e03a29296a1b40b47629"
        }
        "prompts/trk_config.instructions.md.j2" => {
            "0160fdcae18093c770e843249f56f16863ad632287f9aae8d68a77c73a1d6079"
        }
        _ => return None,
    };
    let current = TREE.iter().find_map(|(name, content)| {
        (*name == path).then(|| std::str::from_utf8(content).expect("UTF-8 seed resource"))
    })?;
    if source == current {
        return None;
    }
    let digest = Sha256::digest(source.as_bytes());
    let hex = b"0123456789abcdef";
    let matches = digest.iter().enumerate().all(|(index, byte)| {
        hex[(byte >> 4) as usize] == expected.as_bytes()[index * 2]
            && hex[(byte & 15) as usize] == expected.as_bytes()[index * 2 + 1]
    });
    if !matches {
        return None;
    }
    Some(current)
}
