//! Embed seed and standard bundle files without a hand-maintained file manifest.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::{Path, PathBuf};

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read embedded resource directory") {
        let entry = entry.expect("read embedded resource entry");
        let kind = entry.file_type().expect("read embedded resource file type");
        if kind.is_dir() {
            collect(&entry.path(), files);
        } else if kind.is_file() {
            files.push(entry.path());
        } else {
            panic!(
                "embedded resources must be regular files or directories: {}",
                entry.path().display()
            );
        }
    }
}

fn main() {
    let root = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("../../seed")
        .canonicalize()
        .expect("find seed directory");
    println!("cargo:rerun-if-changed={}", root.display());
    println!("cargo:rerun-if-changed=build.rs");
    let mut files = Vec::new();
    collect(&root, &mut files);
    files.sort();
    let mut presets = BTreeSet::new();
    let mut source = String::from("const TREE: &[(&str, &[u8])] = &[\n");
    for path in files {
        let relative = path
            .strip_prefix(&root)
            .unwrap()
            .to_str()
            .expect("UTF-8 seed path");
        if let Some((name, _)) = relative
            .strip_prefix("presets/")
            .and_then(|p| p.split_once('/'))
        {
            presets.insert(name.to_owned());
        }
        writeln!(
            source,
            "    ({relative:?}, include_bytes!({:?})),",
            path.to_str().unwrap()
        )
        .unwrap();
    }
    source.push_str("];\npub const PRESETS: &[&str] = &[");
    for name in presets {
        write!(source, "{name:?},").unwrap();
    }
    source.push_str("];\n");
    std::fs::write(
        Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("seed.rs"),
        source,
    )
    .expect("write embedded seed manifest");

    let root = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("../../bundles/standard")
        .canonicalize()
        .expect("find standard bundle directory");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut files = Vec::new();
    collect(&root, &mut files);
    files.sort();
    let mut source = String::from("const STANDARD_TREE: &[(&str, &str)] = &[\n");
    for path in files {
        let relative = path
            .strip_prefix(&root)
            .unwrap()
            .to_str()
            .expect("UTF-8 standard bundle path");
        writeln!(
            source,
            "    ({relative:?}, include_str!({:?})),",
            path.to_str().unwrap()
        )
        .unwrap();
    }
    source.push_str("];\n");
    std::fs::write(
        Path::new(&std::env::var_os("OUT_DIR").unwrap()).join("standard.rs"),
        source,
    )
    .expect("write embedded standard bundle manifest");
}
