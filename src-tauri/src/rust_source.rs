use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

use flate2::read::GzDecoder;
use serde_json::{json, Value};
use tokio::{process::Command, time::timeout};
use toml::Table;

use crate::{
    model::{Pull, Snapshot},
    store::Result,
};

pub const PROJECT: &str = "rust-project.json";
pub const CARGO_PROJECT: &str = ".maeppchen-cargo-project.json";
pub const MANIFEST_READY: &str = ".maeppchen-manifests";
const MAX_UNPACKED: u64 = 128 * 1024 * 1024;
const MAX_FILE: u64 = 2 * 1024 * 1024;

pub fn cache_path(cache: &Path, snapshot: &Snapshot) -> Result<PathBuf> {
    revision_path(cache, &snapshot.pull, &snapshot.head)
}

pub fn revision_path(cache: &Path, pull: &Pull, head: &str) -> Result<PathBuf> {
    if head.len() != 40 || !head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("The downloaded PR does not have a valid head commit.".into());
    }
    Ok(cache.join(&pull.owner).join(&pull.repo).join(head))
}

pub fn remove_revision(path: &Path, cache: &Path) -> Result<()> {
    remove_tree(path)?;
    if let Some(parent) = path.parent() {
        let prefix = staging_prefix(path);
        if let Ok(entries) = std::fs::read_dir(parent) {
            for entry in entries {
                let entry = entry.map_err(cache_error)?;
                if entry.file_name().to_string_lossy().starts_with(&prefix) {
                    remove_tree(&entry.path())?;
                }
            }
        }
    }
    for parent in path
        .ancestors()
        .skip(1)
        .take_while(|parent| *parent != cache)
    {
        match std::fs::remove_dir(parent) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => break,
            Err(error) => return Err(cache_error(error)),
        }
    }
    Ok(())
}

fn remove_tree(path: &Path) -> Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(cache_error(error)),
    }
}

fn staging_prefix(path: &Path) -> String {
    format!(
        "maeppchen-rust-{}-",
        path.file_name().unwrap_or_default().to_string_lossy()
    )
}

pub fn cache_archive(target: &Path, bytes: &[u8], changed_files: &[String]) -> Result<()> {
    let parent = target.parent().ok_or("Invalid Rust cache directory.")?;
    std::fs::create_dir_all(parent).map_err(cache_error)?;
    let prefix = staging_prefix(target);
    let stage = tempfile::Builder::new()
        .prefix(&prefix)
        .tempdir_in(parent)
        .map_err(cache_error)?;
    let (sources, manifests) = extract_sources(stage.path(), bytes)?;
    let project = project_description(&sources, &manifests, changed_files)?;
    let mut file = std::fs::File::create(stage.path().join(PROJECT)).map_err(cache_error)?;
    file.write_all(project.to_string().as_bytes())
        .map_err(cache_error)?;
    std::fs::write(stage.path().join(MANIFEST_READY), []).map_err(cache_error)?;
    if target.join(PROJECT).is_file() && !target.join(MANIFEST_READY).is_file() {
        // Upgrade the old source-only cache after a complete extraction.
        let backup = tempfile::Builder::new()
            .prefix(&prefix)
            .tempdir_in(parent)
            .map_err(cache_error)?;
        let previous = backup.path().join("previous");
        std::fs::rename(target, &previous).map_err(cache_error)?;
        return match std::fs::rename(stage.path(), target) {
            Ok(()) => Ok(()),
            Err(error) => {
                std::fs::rename(previous, target).map_err(cache_error)?;
                Err(cache_error(error))
            }
        };
    }
    match std::fs::rename(stage.path(), target) {
        Ok(()) => Ok(()),
        Err(_) if target.join(PROJECT).is_file() => Ok(()),
        Err(error) => Err(cache_error(error)),
    }
}

fn cache_error(error: io::Error) -> String {
    format!("Could not prepare the Rust source cache: {error}")
}

fn safe_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

pub fn cached_source(root: &Path, path: &str) -> Option<String> {
    let path = Path::new(path);
    if !safe_relative(path) || path.extension()? != "rs" {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let source = root.join(path).canonicalize().ok()?;
    if !source.starts_with(&root) {
        return None;
    }
    let metadata = source.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(source)
        .ok()?
        .take(MAX_FILE + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= MAX_FILE).then_some(text)
}

/// Rejects analysis of untrusted PRs on platforms without a sandbox profile.
pub fn require_sandbox() -> Result<()> {
    if !cfg!(target_os = "macos") {
        return Err("Rust hints and dependency downloads require the macOS sandbox.".into());
    }
    Ok(())
}

pub async fn prepare_dependencies(root: &Path) -> Result<()> {
    require_sandbox()?;
    if root.join(CARGO_PROJECT).is_file() || !root.join("Cargo.toml").is_file() {
        return Ok(());
    }
    let search_path = std::env::var_os("PATH").unwrap_or_default();
    let rustup_bin = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo/bin"));
    let mut cargo = std::env::split_paths(&search_path)
        .chain([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ])
        .chain(rustup_bin)
        .map(|path| path.join("cargo"))
        .find_map(|path| {
            std::fs::canonicalize(path)
                .ok()
                .filter(|path| path.is_file())
        })
        .ok_or("Install Cargo to download Rust dependencies.")?;
    if cargo.file_name().is_some_and(|name| name == "rustup") {
        let output = timeout(
            std::time::Duration::from_secs(5),
            Command::new(&cargo)
                .args(["which", "cargo"])
                .env("RUSTUP_AUTO_INSTALL", "0")
                .kill_on_drop(true)
                .output(),
        )
        .await
        .ok()
        .and_then(|output| output.ok())
        .filter(|output| output.status.success())
        .ok_or("Rustup could not locate an installed Cargo toolchain.")?;
        let path = String::from_utf8_lossy(&output.stdout);
        cargo = std::fs::canonicalize(path.trim()).map_err(cache_error)?;
    }
    let bin = cargo
        .parent()
        .ok_or("Could not locate the Cargo toolchain.")?;
    let rustc = bin.join("rustc");
    let cargo_home = root.join(".maeppchen-cargo");
    std::fs::create_dir_all(&cargo_home).map_err(cache_error)?;
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command
        .args(["-p", CARGO_SANDBOX])
        .arg("-D")
        .arg(format!("SOURCE={}", root.display()))
        .arg("-D")
        .arg(format!(
            "TOOLCHAIN={}",
            bin.parent().unwrap_or(bin).display()
        ))
        .arg(&cargo)
        .args(["metadata", "--format-version", "1"]);
    if root.join("Cargo.lock").is_file() {
        command.arg("--locked");
    }
    let output = timeout(
        std::time::Duration::from_secs(120),
        command
            .current_dir(root)
            .kill_on_drop(true)
            .env_clear()
            .env(
                "PATH",
                std::env::join_paths([bin, Path::new("/usr/bin"), Path::new("/bin")])
                    .map_err(|_| "Invalid Cargo toolchain path.")?,
            )
            .env("HOME", &cargo_home)
            .env("CARGO_HOME", &cargo_home)
            .env("TMPDIR", &cargo_home)
            .env("CARGO_NET_GIT_FETCH_WITH_CLI", "false")
            .env("CARGO_HTTP_TIMEOUT", "15")
            .env("CARGO_NET_RETRY", "1")
            .env("RUSTC", rustc)
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| "Cargo timed out downloading dependencies.")?
    .map_err(|_| "Mäppchen could not run Cargo for dependency resolution.")?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        let reason = error
            .lines()
            .find(|line| line.starts_with("error:"))
            .unwrap_or("");
        return Err(format!("Cargo could not prepare dependencies. {reason}"));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| "Cargo returned invalid dependency metadata.")?;
    let project = cargo_project(root, &metadata)?;
    let mut file = tempfile::NamedTempFile::new_in(root).map_err(cache_error)?;
    serde_json::to_writer(&mut file, &project).map_err(|error| error.to_string())?;
    file.persist(root.join(CARGO_PROJECT))
        .map_err(|error| cache_error(error.error))?;
    Ok(())
}

// Cargo resolves and fetches dependency source. It can write only to the
// revision cache, and sees an empty home, with no user config or credentials.
const CARGO_SANDBOX: &str = r#"
(version 1)
(allow default)
(deny file-write* (require-not (subpath (param "SOURCE"))))
(deny file-read-data
    (require-all
        (require-any (subpath "/Users") (subpath "/Volumes") (subpath "/private/tmp")
            (subpath "/private/var/folders") (subpath "/private/var/root"))
        (require-not
            (require-any (subpath (param "SOURCE")) (subpath (param "TOOLCHAIN"))))))
"#;

fn cargo_project(root: &Path, metadata: &Value) -> Result<Value> {
    let packages = metadata["packages"]
        .as_array()
        .ok_or("Cargo did not list packages.")?;
    let nodes: HashMap<_, _> = metadata["resolve"]["nodes"]
        .as_array()
        .ok_or("Cargo did not resolve a dependency graph.")?
        .iter()
        .filter_map(|node| Some((node["id"].as_str()?, node)))
        .collect();
    let mut targets = Vec::new();
    let mut libraries = HashMap::new();
    for package in packages {
        let Some(id) = package["id"].as_str() else {
            continue;
        };
        for target in package["targets"].as_array().into_iter().flatten() {
            let Some(path) = target["src_path"].as_str() else {
                continue;
            };
            let Ok(path) = Path::new(path).strip_prefix(root) else {
                continue;
            };
            let Some(kind) = target["kind"][0].as_str() else {
                continue;
            };
            let local = package["source"].is_null();
            let library = matches!(
                kind,
                "lib" | "rlib" | "dylib" | "proc-macro" | "cdylib" | "staticlib"
            );
            if !path.is_empty()
                && safe_relative(path)
                && (library || local && matches!(kind, "bin" | "test" | "example" | "bench"))
            {
                if library {
                    libraries.insert(id, targets.len());
                }
                targets.push((id, path, target, local, library, kind));
            }
        }
    }
    if targets.is_empty() {
        return Err("Cargo did not find any Rust targets within this source cache.".into());
    }
    let crates = targets
        .into_iter()
        .map(|(id, path, target, local, library, kind)| {
            let mut deps = BTreeMap::new();
            let mut cfg = Vec::new();
            if let Some(node) = nodes.get(id) {
                for dep in node["deps"].as_array().into_iter().flatten() {
                    if let Some((name, index)) = dep["name"]
                        .as_str()
                        .zip(dep["pkg"].as_str().and_then(|pkg| libraries.get(pkg)))
                    {
                        if dep["dep_kinds"].as_array().is_some_and(|kinds| {
                            kinds.iter().any(|kind| {
                                kind["kind"].is_null() || !library && kind["kind"] == "dev"
                            })
                        }) {
                            deps.insert(name, *index);
                        }
                    }
                }
                cfg.extend(
                    node["features"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(|name| format!("feature={name:?}")),
                );
            }
            if !library {
                if let Some(index) = libraries.get(id) {
                    let name = metadata["packages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|package| package["id"] == id)
                        .and_then(|package| package["name"].as_str())
                        .unwrap_or_default();
                    deps.insert(name, *index);
                }
            }
            json!({
                "root_module": path, "edition": target["edition"], "display_name": target["name"],
                "is_workspace_member": local, "is_proc_macro": kind == "proc-macro", "cfg": cfg,
                "deps": deps.iter().map(|(name, index)| json!({
                    "name": name.replace('-', "_"), "crate": index
                })).collect::<Vec<_>>()
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({ "crates": crates }))
}

fn extract_sources(
    root: &Path,
    bytes: &[u8],
) -> Result<(BTreeSet<PathBuf>, BTreeMap<PathBuf, Table>)> {
    let mut sources = BTreeSet::new();
    let mut manifests = BTreeMap::new();
    let mut archive = tar::Archive::new(GzDecoder::new(bytes).take(MAX_UNPACKED));
    for (index, entry) in archive.entries().map_err(cache_error)?.enumerate() {
        if index >= 30_000 {
            return Err("This repository has too many files for automatic Rust analysis.".into());
        }
        let mut entry = entry.map_err(cache_error)?;
        if !entry.header().entry_type().is_file() || entry.size() > MAX_FILE {
            continue;
        }
        let path = entry.path().map_err(cache_error)?;
        if !safe_relative(&path) {
            continue;
        }
        let path: PathBuf = path.components().skip(1).collect();
        if !safe_relative(&path) || path.components().any(|part| {
            matches!(part, Component::Normal(name) if name.to_string_lossy().starts_with('.'))
        }) {
            continue;
        }
        let manifest = path.file_name().is_some_and(|name| name == "Cargo.toml");
        let lock = path.file_name().is_some_and(|name| name == "Cargo.lock");
        if !manifest && !lock && !path.extension().is_some_and(|ext| ext == "rs") {
            continue;
        }
        if manifest {
            let mut source = String::new();
            if entry.read_to_string(&mut source).is_ok() {
                if let Ok(parsed) = toml::from_str::<Table>(&source) {
                    let target = root.join(&path);
                    std::fs::create_dir_all(target.parent().unwrap()).map_err(cache_error)?;
                    std::fs::write(target, source).map_err(cache_error)?;
                    manifests.insert(path, parsed);
                }
            }
        } else if lock || sources.insert(path.clone()) {
            let target = root.join(&path);
            std::fs::create_dir_all(target.parent().unwrap()).map_err(cache_error)?;
            let mut file = std::fs::File::create(target).map_err(cache_error)?;
            io::copy(&mut entry, &mut file).map_err(cache_error)?;
        }
    }
    Ok((sources, manifests))
}

fn join_relative(root: &Path, path: &str) -> Option<PathBuf> {
    let mut target = root.to_path_buf();
    for part in Path::new(path).components() {
        match part {
            Component::Normal(name) => target.push(name),
            Component::CurDir => (),
            Component::ParentDir if target.pop() => (),
            _ => return None,
        }
    }
    Some(target)
}

struct Crate<'a> {
    root: PathBuf,
    directory: PathBuf,
    manifest: Option<&'a Table>,
    name: String,
    edition: String,
    library: bool,
}

fn project_description(
    sources: &BTreeSet<PathBuf>,
    manifests: &BTreeMap<PathBuf, Table>,
    changed_files: &[String],
) -> Result<Value> {
    let mut crates = Vec::new();
    let mut roots = BTreeSet::new();
    let workspace = manifests
        .get(Path::new("Cargo.toml"))
        .and_then(|manifest| manifest.get("workspace"));
    let workspace_edition = workspace
        .and_then(|workspace| workspace.get("package")?.get("edition")?.as_str())
        .unwrap_or("2021");
    for (path, manifest) in manifests {
        let Some(name) = manifest
            .get("package")
            .and_then(|value| value.get("name")?.as_str())
        else {
            continue;
        };
        let directory = path.parent().unwrap();
        let edition = manifest["package"]
            .get("edition")
            .and_then(toml::Value::as_str)
            .unwrap_or(workspace_edition);
        let targets = [
            (
                manifest
                    .get("lib")
                    .and_then(|lib| lib.get("path")?.as_str())
                    .unwrap_or("src/lib.rs"),
                true,
            ),
            ("src/main.rs", false),
        ];
        for (source, library) in targets {
            let Some(root) = join_relative(directory, source) else {
                continue;
            };
            if sources.contains(&root) && roots.insert(root.clone()) {
                crates.push(Crate {
                    root,
                    directory: directory.to_path_buf(),
                    manifest: Some(manifest),
                    name: name.into(),
                    edition: edition.into(),
                    library,
                });
            }
        }
    }
    if crates.is_empty() {
        for path in changed_files
            .iter()
            .map(PathBuf::from)
            .filter(|path| sources.contains(path))
            .take(100)
        {
            crates.push(Crate {
                root: path,
                directory: PathBuf::new(),
                manifest: None,
                name: "reviewed_file".into(),
                edition: workspace_edition.into(),
                library: false,
            });
        }
    }
    if crates.is_empty() {
        return Err("The archive did not contain the Rust files in this diff.".into());
    }
    let libraries: HashMap<_, _> = crates
        .iter()
        .enumerate()
        .filter(|(_, krate)| krate.library)
        .map(|(index, krate)| (krate.directory.as_path(), index))
        .collect();
    let model: Vec<_> = crates.iter().map(|krate| {
        let mut deps = BTreeMap::new();
        if !krate.library {
            if let Some(library) = libraries.get(krate.directory.as_path()) {
                deps.insert(krate.name.replace('-', "_"), *library);
            }
        }
        if let Some(dependencies) = krate.manifest.and_then(|manifest| manifest.get("dependencies")?.as_table()) {
            for (name, dependency) in dependencies {
                let (directory, dependency) = if dependency.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
                    let Some(dependency) = workspace.and_then(|ws| ws.get("dependencies")?.get(name)) else { continue; };
                    (Path::new(""), dependency)
                } else {
                    (krate.directory.as_path(), dependency)
                };
                let Some(path) = dependency.get("path").and_then(toml::Value::as_str) else { continue; };
                if let Some(index) = join_relative(directory, path).and_then(|path| libraries.get(path.as_path())) {
                    deps.insert(name.replace('-', "_"), *index);
                }
            }
        }
        json!({ "root_module": krate.root, "edition": krate.edition,
            "display_name": krate.name, "is_workspace_member": true,
            "deps": deps.into_iter().map(|(name, index)| json!({"crate": index, "name": name})).collect::<Vec<_>>() })
    }).collect();
    Ok(json!({"crates": model}))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn fixture_archive() -> Vec<u8> {
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut archive = tar::Builder::new(gzip);
        for (path, value) in [
            (
                "example/Cargo.toml",
                "[package]\nname = \"example\"\nedition = \"2021\"\n[workspace]\nmembers = [\"helper\"]\n[workspace.dependencies]\nhelper = { path = \"helper\" }\n[dependencies]\nhelper.workspace = true\n",
            ),
            (
                "example/src/lib.rs",
                "pub fn make_number() -> helper::Number { helper::double(19) }\npub fn use_method() -> u32 { helper::Counter.value() }\n",
            ),
            (
                "example/helper/Cargo.toml",
                "[package]\nname = \"helper\"\nedition = \"2021\"\n",
            ),
            ("example/helper/src/lib.rs", "mod types;\npub use types::{Counter, Number, double};\n"),
            (
                "example/helper/src/types.rs",
                "/// A number from a nested module.\npub type Number = u32;\n/// Double the input.\npub fn double(value: Number) -> Number { value * 2 }\npub struct Counter;\nimpl Counter {\n    /// Return the current value.\n    pub fn value(&self) -> u32 { 9 }\n}\n",
            ),
            ("example/build.rs", "fn main() {}\n"),
            (
                "example/.cargo/config.toml",
                "[build]\nrustc-wrapper = \"unexpected\"\n",
            ),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(value.len() as u64);
            header.set_cksum();
            archive
                .append_data(&mut header, path, value.as_bytes())
                .unwrap();
        }
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        header.set_cksum();
        archive
            .append_link(&mut header, "example/src/link.rs", "../../outside.rs")
            .unwrap();
        archive.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn extracts_only_regular_rust_sources_and_generates_a_project() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("head");
        cache_archive(&target, &fixture_archive(), &["src/lib.rs".into()]).unwrap();
        assert!(target.join("src/lib.rs").is_file());
        assert!(target.join("Cargo.toml").is_file());
        assert!(!target.join(".cargo").exists());
        assert!(std::fs::symlink_metadata(target.join("src/link.rs")).is_err());
        let project: Value =
            serde_json::from_slice(&std::fs::read(target.join(PROJECT)).unwrap()).unwrap();
        assert_eq!(project["crates"][0]["root_module"], "src/lib.rs");
        assert_eq!(project["crates"][0]["edition"], "2021");
        assert_eq!(
            project["crates"][0]["deps"],
            json!([{"crate": 1, "name": "helper"}])
        );
        std::fs::create_dir(target.join(".maeppchen-cargo")).unwrap();
        std::fs::write(target.join(".maeppchen-cargo/source"), "cached dependency").unwrap();
        std::fs::create_dir(directory.path().join(staging_prefix(&target) + "test")).unwrap();
        remove_revision(&target, directory.path()).unwrap();
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn retrieves_only_rust_sources_from_the_cached_head() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("head");
        cache_archive(&target, &fixture_archive(), &["src/lib.rs".into()]).unwrap();
        assert_eq!(
            cached_source(&target, "src/lib.rs").unwrap(),
            std::fs::read_to_string(target.join("src/lib.rs")).unwrap()
        );
        assert!(cached_source(&target, "Cargo.toml").is_none());
        assert!(cached_source(&target, "../head/src/lib.rs").is_none());
        #[cfg(unix)]
        {
            let outside = directory.path().join("outside.rs");
            std::fs::write(&outside, "fn outside() {}").unwrap();
            std::os::unix::fs::symlink(outside, target.join("src/link.rs")).unwrap();
            assert!(cached_source(&target, "src/link.rs").is_none());
        }
        remove_revision(&target, directory.path()).unwrap();
        assert!(cached_source(&target, "src/lib.rs").is_none());
    }
}
