use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use trk_core::config_v2::resources::{
    AssetIdentity, BundleId, EmbeddedBundle, ResourceContext, ResourceProvider, embedded_path,
    read_asset,
};

const IDENTIFIER: &str = "builtin:company-tools@42";

#[test]
fn accepted_standard_gates_still_resolve_their_original_executable_bytes() {
    use sha2::{Digest, Sha256};
    use trk_core::config_v2::resources::standard_provider;

    // Recorded identities, including both 3.0.0 trees (with and without
    // scheduling requirements). The binary version alone cannot choose one.
    let identifier = "builtin:standard@1";
    for (binary, version) in [
        (
            "trk/3.3.0",
            "sha256:c4a328cf99c80a986d370d30c06b40f8eaf563c8a40649f677429568d9380fed",
        ),
        (
            "trk/3.0.0",
            "sha256:7d190db1cecaecda9add01c7bc9e520f92e4c03cb24af11f29191a60d3cf56a7",
        ),
        (
            "trk/3.0.0",
            "sha256:91ed2fb57b279901c32cc1a43a3c242da9adbdbfc0a80833b27ed3e4da8edb05",
        ),
    ] {
        let origin = BundleId::Builtin {
            identifier: identifier.into(),
            manifest: "gates.toml".into(),
            binary: binary.into(),
            version: version.into(),
        };
        let provider = standard_provider(&origin).unwrap();
        let asset = read_asset(
            &ResourceContext::Embedded {
                identifier: identifier.into(),
                manifest: "gates.toml".into(),
            },
            provider,
            "./bin/pr-merged",
        )
        .unwrap();
        assert_eq!(
            data_encoding::HEXLOWER.encode(&Sha256::digest(asset.text.as_bytes())),
            "a7b654eba9da60d3de2d2e3841dbc88d14a3a9f50c076e557c1e8d69de59c6d6"
        );
    }
}

fn bundle() -> EmbeddedBundle {
    EmbeddedBundle {
        identifier: IDENTIFIER.to_owned(),
        version: "8.2.1".to_owned(),
        binary: "/releases/trk-8.2.1".to_owned(),
        manifest: PathBuf::from("bundle.toml"),
        files: BTreeMap::from([
            (
                PathBuf::from("bundle.toml"),
                include_str!("../../../examples/config-v2/bundle.toml").to_owned(),
            ),
            (
                PathBuf::from("nested/manifest.toml"),
                include_str!("../../../examples/config-v2/local.toml").to_owned(),
            ),
            (PathBuf::from("prompts/task.md"), "root prompt".to_owned()),
            (
                PathBuf::from("nested/prompts/task.md"),
                "nested prompt".to_owned(),
            ),
        ]),
    }
}

fn provider() -> BTreeMap<String, EmbeddedBundle> {
    BTreeMap::from([(IDENTIFIER.to_owned(), bundle())])
}

fn embedded(manifest: &str) -> ResourceContext {
    ResourceContext::Embedded {
        identifier: IDENTIFIER.to_owned(),
        manifest: manifest.into(),
    }
}

#[allow(
    clippy::unwrap_used,
    reason = "Fixture setup failures must fail the test"
)]
fn write(root: &Path, path: &str, text: &str) -> PathBuf {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    fs::canonicalize(path).unwrap()
}

fn file_context(root: &Path, manifest: &str) -> ResourceContext {
    ResourceContext::File {
        manifest: write(root, manifest, "schema = 2\n"),
    }
}

#[test]
fn provider_registers_an_explicit_include_str_tree_without_standard_or_api_fallback() {
    let provider = provider();
    let bundle = provider.bundle(IDENTIFIER).unwrap();
    assert_eq!(
        bundle.text(Path::new("bundle.toml")).unwrap(),
        include_str!("../../../examples/config-v2/bundle.toml")
    );
    assert_eq!(
        bundle.text(Path::new("./nested/manifest.toml")).unwrap(),
        include_str!("../../../examples/config-v2/local.toml")
    );
    for identifier in [
        "builtin:standard@1",
        "company-tools@42",
        "builtin:company-tools",
        "builtin:company-tools@41",
    ] {
        assert!(provider.bundle(identifier).is_none(), "{identifier}");
    }
    assert!(().bundle(IDENTIFIER).is_none());
    let missing_api = ResourceContext::Embedded {
        identifier: "builtin:company-tools@41".to_owned(),
        manifest: "bundle.toml".into(),
    };
    assert!(read_asset(&missing_api, &provider, "prompts/task.md").is_err());
    assert!(read_asset(&embedded("bundle.toml"), &(), "prompts/task.md").is_err());
}

#[test]
fn embedded_imports_and_assets_use_the_declaring_manifest_inside_the_registered_tree() {
    let provider = provider();
    assert_eq!(
        embedded_path(Path::new("nested/manifest.toml"), "../bundle.toml").unwrap(),
        Path::new("bundle.toml")
    );
    assert_eq!(
        embedded_path(Path::new("bundle.toml"), "./nested/../nested/manifest.toml").unwrap(),
        Path::new("nested/manifest.toml")
    );
    let root = read_asset(&embedded("bundle.toml"), &provider, "prompts/task.md").unwrap();
    let nested = read_asset(
        &embedded("nested/manifest.toml"),
        &provider,
        "prompts/task.md",
    )
    .unwrap();
    assert_eq!(root.text, "root prompt");
    assert_eq!(nested.text, "nested prompt");
    assert_eq!(
        root.identity,
        AssetIdentity::Embedded {
            bundle: bundle().identity(),
            path: "prompts/task.md".into(),
        }
    );
    assert_eq!(
        read_asset(
            &embedded("nested/manifest.toml"),
            &provider,
            "../prompts/task.md",
        )
        .unwrap(),
        root
    );
    assert!(read_asset(&embedded("bundle.toml"), &provider, "unregistered.md").is_err());
    assert!(bundle().text(Path::new("unregistered.toml")).is_err());
}

#[test]
fn embedded_identity_includes_api_release_binary_and_registered_manifest() {
    let original = bundle();
    assert_eq!(
        original.identity(),
        BundleId::Builtin {
            identifier: IDENTIFIER.to_owned(),
            version: "8.2.1".to_owned(),
            binary: "/releases/trk-8.2.1".to_owned(),
            manifest: "bundle.toml".into(),
        }
    );
    let mut other = original.clone();
    other.identifier = "builtin:company-tools@43".to_owned();
    assert_ne!(original.identity(), other.identity());
    other = original.clone();
    other.version = "8.2.2".to_owned();
    assert_ne!(original.identity(), other.identity());
    other = original.clone();
    other.binary = "/another/trk-8.2.1".to_owned();
    assert_ne!(original.identity(), other.identity());
    other = original.clone();
    other.manifest = "nested/manifest.toml".into();
    assert_ne!(original.identity(), other.identity());
}

#[test]
fn file_assets_and_vendored_assets_do_not_fall_back_to_project_user_or_embedded_files() {
    let temp = TempDir::new().unwrap();
    let project = file_context(temp.path(), "project/config.toml");
    let vendor = file_context(temp.path(), "project/vendor/config.toml");
    let local = write(temp.path(), "project/prompts/task.md", "project prompt");
    let vendored = write(
        temp.path(),
        "project/vendor/prompts/task.md",
        "vendor prompt",
    );
    write(temp.path(), "user/prompts/task.md", "user prompt");
    let provider = provider();
    let project_asset = read_asset(&project, &provider, "prompts/task.md").unwrap();
    assert_eq!(project_asset.text, "project prompt");
    assert_eq!(project_asset.identity, AssetIdentity::File(local));
    let vendor_asset = read_asset(&vendor, &provider, "./prompts/task.md").unwrap();
    assert_eq!(vendor_asset.text, "vendor prompt");
    assert_eq!(vendor_asset.identity, AssetIdentity::File(vendored.clone()));
    fs::remove_file(vendored).unwrap();
    assert!(read_asset(&vendor, &provider, "prompts/task.md").is_err());
    assert!(read_asset(&vendor, &provider, "../prompts/task.md").is_err());
    assert!(read_asset(&project, &provider, "missing.md").is_err());
    let invalid_utf8 = temp.path().join("project/invalid.md");
    fs::write(invalid_utf8, [0xff]).unwrap();
    assert!(read_asset(&project, &provider, "invalid.md").is_err());
}

#[test]
fn assets_and_embedded_import_paths_reject_expansion_absolute_paths_and_root_escape() {
    let temp = TempDir::new().unwrap();
    let file = file_context(temp.path(), "config.toml");
    let embedded = embedded("bundle.toml");
    let provider = provider();
    for spelling in [
        "",
        "/prompts/task.md",
        "~/task.md",
        "$HOME/task.md",
        "${HOME}/task.md",
        "$(pwd)/task.md",
        "`pwd`/task.md",
        "prompts/*.md",
        "prompts/?.md",
        "prompts/[ab].md",
        "prompts/{a,b}.md",
        "prompts\\task.md",
        "C:/task.md",
        "builtin:company-tools@42",
        "task\n.md",
        "task\0.md",
        "../task.md",
        "prompts/../../task.md",
    ] {
        assert!(
            read_asset(&file, &provider, spelling).is_err(),
            "file: {spelling:?}"
        );
        assert!(
            read_asset(&embedded, &provider, spelling).is_err(),
            "embedded: {spelling:?}"
        );
        assert!(
            embedded_path(Path::new("bundle.toml"), spelling).is_err(),
            "import: {spelling:?}"
        );
    }
    assert!(embedded_path(Path::new("nested/manifest.toml"), "../../task.md").is_err());
    assert!(bundle().text(Path::new("../prompts/task.md")).is_err());
}

#[cfg(unix)]
#[test]
fn file_assets_use_realpath_identity_and_reject_symlinks_outside_the_manifest_root() {
    use std::os::unix::fs::symlink;

    let temp = TempDir::new().unwrap();
    let context = file_context(temp.path(), "bundle/config.toml");
    let real = write(temp.path(), "bundle/prompts/task.md", "local prompt");
    write(temp.path(), "outside/task.md", "outside prompt");
    fs::create_dir_all(temp.path().join("outside/child")).unwrap();
    symlink("prompts/task.md", temp.path().join("bundle/alias.md")).unwrap();
    let alias = read_asset(&context, &(), "alias.md").unwrap();
    assert_eq!(alias.identity, AssetIdentity::File(real));
    assert_eq!(alias.text, "local prompt");
    symlink("../outside", temp.path().join("bundle/escape")).unwrap();
    assert!(read_asset(&context, &(), "escape/task.md").is_err());
    symlink("../outside/task.md", temp.path().join("bundle/escape.md")).unwrap();
    assert!(read_asset(&context, &(), "escape.md").is_err());
    // Resolve parent components with filesystem semantics, not by deleting the
    // preceding symlink component before canonicalization.
    write(temp.path(), "bundle/task.md", "must not be substituted");
    symlink("../outside/child", temp.path().join("bundle/escape-child")).unwrap();
    assert!(read_asset(&context, &(), "escape-child/../task.md").is_err());
}
