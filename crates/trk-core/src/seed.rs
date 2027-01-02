//! Embedded defaults for the user installation.

// Generated from the public compositions in the standard bundle.
include!(concat!(env!("OUT_DIR"), "/presets.rs"));

pub const BUNDLE_CONFIG: &str = include_str!("../../../seed/bundle-config.toml");
pub const DEFAULT_TYPE: &str = include_str!("../../../seed/default_type.txt").trim_ascii();

pub const GITIGNORE: &[u8] = b"# Written by `trk install`: ignore this tracker home.\n*\n";
