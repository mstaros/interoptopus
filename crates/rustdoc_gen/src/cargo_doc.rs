//! The `extract` command: rustdoc JSON for a root crate and for its dependencies that share
//! the root's package-name prefix.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use rustdoc_types::FORMAT_VERSION;
use serde::{Deserialize, Serialize};

use crate::hash::Fnv;
use crate::{EngineError, ErrorCode};

/// Directories inside a crate that never contribute to its documentation.
const SKIPPED_DIRS: [&str; 6] = ["target", ".git", "tests", "benches", "examples", "fuzz"];

/// File that marks a complete cache entry and records its result.
const MANIFEST: &str = "extract.json";

/// Request for `extract`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractRequest {
    /// The workspace `Cargo.toml` whose members are, or depend on, the root crate.
    pub workspace_manifest: PathBuf,
    /// The crate whose public API is documented, for example `demo`.
    pub root_crate: String,
    /// Dependencies are documented only when their package name starts with this prefix.
    pub crate_prefix: String,
    /// Features enabled on the root crate. Only a workspace member takes them: for a crate the
    /// members depend on, such as a git dependency, cargo enables the features their dependency
    /// declarations name.
    #[serde(default)]
    pub features: Vec<String>,
    /// The rustup toolchain whose rustdoc writes the JSON, for example `nightly-2026-07-18`.
    pub toolchain: String,
    /// Directory for build output and cached results; keep it outside the repository.
    pub cache_dir: PathBuf,
}

/// Result of `extract`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractResult {
    /// Content hash of all inputs; names the cache entry.
    pub cache_key: String,
    /// Whether the result came from the cache without running rustdoc.
    pub cache_hit: bool,
    /// rustdoc JSON format version of the root crate's file.
    pub format_version: u32,
    /// Documented crates, sorted by package name.
    pub crates: Vec<CrateJson>,
}

/// One documented crate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrateJson {
    /// Package name, for example `demo-hash`.
    pub name: String,
    /// The crate's rustdoc JSON file inside the cache entry.
    pub json: PathBuf,
}

/// Runs `extract`, reusing the cached result when no input has changed.
pub fn extract(request: &ExtractRequest) -> Result<ExtractResult, EngineError> {
    let metadata = cargo_metadata(request)?;
    let selection = select_crates(&metadata, &request.root_crate, &request.crate_prefix)?;
    check_features(request, &selection)?;
    let cache_key = cache_key(request, &selection)?;
    let entry = request.cache_dir.join(&cache_key);
    if let Some(cached) = read_entry(&entry)? {
        return Ok(ExtractResult { cache_hit: true, ..cached });
    }
    let doc_dir = cargo_doc(request, &selection.documented)?;
    let result = publish_entry(&entry, &cache_key, &doc_dir, &selection.documented, &request.root_crate)?;
    // The entry now holds every file later steps read. The per-checkout target directory would
    // otherwise outlive its checkout, which is usually a temporary worktree.
    if let Some(target) = doc_dir.parent() {
        let _ = fs::remove_dir_all(target);
    }
    Ok(result)
}

/// The exact root package and resolved feature set used by the extraction workspace.
/// A proposal probe uses this rather than guessing Cargo features from rustdoc.
#[derive(Debug)]
pub(crate) struct ProbePackage {
    pub name: String,
    pub lib_name: String,
    pub version: String,
    pub dir: PathBuf,
    pub features: Vec<String>,
}

/// Resolve the package that the documented workspace selected for the root crate.
/// This uses the same Cargo metadata and feature rules as extraction.
pub(crate) fn probe_package(request: &ExtractRequest) -> Result<ProbePackage, EngineError> {
    let metadata = cargo_metadata(request)?;
    let selection = select_crates(&metadata, &request.root_crate, &request.crate_prefix)?;
    check_features(request, &selection)?;
    let root = selection
        .documented
        .into_iter()
        .find(|package| package.name == request.root_crate)
        .ok_or_else(|| EngineError::new(ErrorCode::InvalidRequest, "probe root is not in the documented packages"))?;
    Ok(ProbePackage { name: root.name, lib_name: root.lib_name, version: root.version, dir: root.dir, features: root.features })
}
/// A package selected for documentation, or a path dependency whose sources feed the cache key.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SelectedCrate {
    name: String,
    version: String,
    lib_name: String,
    dir: PathBuf,
    /// The features cargo resolved for it, sorted.
    features: Vec<String>,
}

/// What `extract` documents, and what else its result depends on.
#[derive(Debug)]
struct Selection {
    /// The root crate and its prefixed dependencies, sorted by name.
    documented: Vec<SelectedCrate>,
    /// Packages from a path, such as other workspace members, that the root crate reaches through
    /// normal dependencies without documenting them; through macros and re-exports their sources
    /// still shape the documentation. Sorted by name.
    paths: Vec<SelectedCrate>,
    /// Whether the root crate is a workspace member rather than a crate the members depend on.
    root_is_member: bool,
    /// Whether the root crate has a dependency of its own name, such as itself as a dev-dependency.
    root_depends_on_itself: bool,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_members: Vec<String>,
    resolve: Option<Resolve>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    /// Where the package comes from; none for a path, such as a workspace member.
    #[serde(default)]
    source: Option<String>,
    manifest_path: PathBuf,
    targets: Vec<Target>,
    /// Its declared dependencies, of every kind.
    #[serde(default)]
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    /// The name it has in the manifest, when that differs from the package name.
    #[serde(default)]
    rename: Option<String>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<NodeDep>,
    /// The features cargo resolved for the package.
    #[serde(default)]
    features: Vec<String>,
}

#[derive(Deserialize)]
struct NodeDep {
    pkg: String,
    dep_kinds: Vec<DepKind>,
}

#[derive(Deserialize)]
struct DepKind {
    kind: Option<String>,
}

#[derive(Deserialize)]
struct FormatProbe {
    format_version: u32,
}

/// Cargo with `toolchain`, run in the workspace's folder, so the Cargo configuration it reads is
/// the one the cache key covers (see [`cargo_configs`]).
fn cargo(toolchain: &str, workspace_manifest: &Path) -> Process {
    let mut command = Process::new("cargo");
    command.arg(format!("+{toolchain}"));
    if let Some(workspace) = workspace_manifest.parent().filter(|workspace| workspace.is_absolute()) {
        command.current_dir(workspace);
    }
    command
}

/// The root crate's features as `root/feature`, sorted and deduplicated.
fn feature_list(request: &ExtractRequest) -> Option<String> {
    let features: BTreeSet<String> = request.features.iter().map(|feature| format!("{}/{feature}", request.root_crate)).collect();
    if features.is_empty() { None } else { Some(features.into_iter().collect::<Vec<_>>().join(",")) }
}

/// Cargo refuses `--features` for a package outside the workspace and enables the features the
/// members' dependency declarations name, so a root the members depend on takes none. Nor does a
/// member with a dependency of its own name: cargo reads `root/feature` as a feature of that
/// dependency, and `cargo doc`, which builds no dev-dependencies, drops it without a word.
fn check_features(request: &ExtractRequest, selection: &Selection) -> Result<(), EngineError> {
    if request.features.is_empty() {
        return Ok(());
    }
    if !selection.root_is_member {
        return Err(EngineError::new(
            ErrorCode::InvalidRequest,
            format!("`{}` is a dependency of the workspace, not a member: it gets the features its dependents declare, so `features` must be empty", request.root_crate),
        ));
    }
    if selection.root_depends_on_itself {
        return Err(EngineError::new(
            ErrorCode::InvalidRequest,
            format!(
                "`{root}` has a dependency named `{root}`, such as itself as a dev-dependency, which cargo would give the features: document `{root}` as a dependency of a crate that declares them, and leave `features` empty",
                root = request.root_crate
            ),
        ));
    }
    Ok(())
}

fn run(mut command: Process, tool: &str) -> Result<Vec<u8>, EngineError> {
    let output = command.output().map_err(|error| EngineError::new(ErrorCode::Io, format!("cannot start {tool}: {error}")))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lines: Vec<&str> = stderr.lines().collect();
    let tail = lines[lines.len().saturating_sub(40)..].join("\n");
    Err(EngineError::new(ErrorCode::ToolFailed, format!("{tool} failed ({}):\n{tail}", output.status)))
}

fn cargo_metadata(request: &ExtractRequest) -> Result<Metadata, EngineError> {
    let mut command = cargo(&request.toolchain, &request.workspace_manifest);
    command.args(["metadata", "--locked", "--format-version", "1", "--manifest-path"]).arg(&request.workspace_manifest);
    if let Some(features) = feature_list(request) {
        command.arg("--features").arg(features);
    }
    let stdout = run(command, "cargo metadata")?;
    serde_json::from_slice(&stdout)
        .map_err(|error| EngineError::new(ErrorCode::Internal, format!("unexpected cargo metadata output: {error}")))
}

/// The root crate plus every crate reachable through normal dependencies whose package name
/// starts with `prefix`, and the path dependencies the root reaches beyond them.
fn select_crates(metadata: &Metadata, root: &str, prefix: &str) -> Result<Selection, EngineError> {
    let packages: BTreeMap<&str, &Package> = metadata.packages.iter().map(|package| (package.id.as_str(), package)).collect();
    let named = |id: &&str| packages.get(*id).is_some_and(|package| package.name == root);
    let member = metadata.workspace_members.iter().map(String::as_str).find(named);
    // Otherwise a crate the members depend on, such as a git dependency, when one package has its name.
    let mut dependencies = packages.keys().copied().filter(named);
    let root_id = match (member, dependencies.next(), dependencies.next()) {
        (Some(id), _, _) | (None, Some(id), None) => id,
        (None, None, _) => return Err(EngineError::new(ErrorCode::InvalidRequest, format!("`{root}` is neither a member of the workspace nor one of its dependencies"))),
        (None, Some(_), Some(_)) => return Err(EngineError::new(ErrorCode::InvalidRequest, format!("`{root}` names more than one dependency of the workspace"))),
    };
    let resolve = metadata
        .resolve
        .as_ref()
        .ok_or_else(|| EngineError::new(ErrorCode::Internal, "cargo metadata returned no dependency resolution"))?;
    let nodes: BTreeMap<&str, &Node> = resolve.nodes.iter().map(|node| (node.id.as_str(), node)).collect();
    // The packages the root reaches through normal dependencies on packages `follow` accepts.
    let reachable = |follow: &dyn Fn(&Package) -> bool| {
        let mut reached = BTreeSet::from([root_id]);
        let mut pending = VecDeque::from([root_id]);
        while let Some(id) = pending.pop_front() {
            let Some(node) = nodes.get(id) else { continue };
            for dep in &node.deps {
                let normal = dep.dep_kinds.iter().any(|kind| kind.kind.is_none());
                if normal && packages.get(dep.pkg.as_str()).is_some_and(|package| follow(package)) && reached.insert(dep.pkg.as_str()) {
                    pending.push_back(dep.pkg.as_str());
                }
            }
        }
        reached
    };
    let documented = reachable(&|package: &Package| package.name.starts_with(prefix));
    let paths: BTreeSet<&str> = reachable(&|_: &Package| true)
        .into_iter()
        .filter(|id| !documented.contains(id) && packages.get(id).is_some_and(|package| package.source.is_none()))
        .collect();
    let crates = |ids: &BTreeSet<&str>| -> Result<Vec<SelectedCrate>, EngineError> {
        let mut crates = ids
            .iter()
            .filter_map(|id| packages.get(id).map(|package| selected_crate(package, nodes.get(id).copied())))
            .collect::<Result<Vec<_>, _>>()?;
        crates.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(crates)
    };
    let root_depends_on_itself =
        packages.get(root_id).is_some_and(|package| package.dependencies.iter().any(|dependency| dependency.rename.as_deref().unwrap_or(&dependency.name) == root));
    Ok(Selection { documented: crates(&documented)?, paths: crates(&paths)?, root_is_member: member.is_some(), root_depends_on_itself })
}

fn selected_crate(package: &Package, node: Option<&Node>) -> Result<SelectedCrate, EngineError> {
    let lib_name = package
        .targets
        .iter()
        .find(|target| target.kind.iter().any(|kind| matches!(kind.as_str(), "lib" | "rlib" | "dylib" | "proc-macro")))
        .map(|target| target.name.replace('-', "_"))
        .ok_or_else(|| EngineError::new(ErrorCode::InvalidRequest, format!("`{}` has no library target", package.name)))?;
    let dir = package
        .manifest_path
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| EngineError::new(ErrorCode::Internal, format!("`{}` has no manifest directory", package.name)))?;
    let mut features = node.map(|node| node.features.clone()).unwrap_or_default();
    features.sort();
    Ok(SelectedCrate { name: package.name.clone(), version: package.version.clone(), lib_name, dir, features })
}

/// Hash of everything that can change the rustdoc output: engine version, toolchain, features,
/// `Cargo.lock`, the workspace manifest, the Cargo configuration, and the resolved features and
/// sources of the documented crates and of the path dependencies they reach. It holds no path, so
/// checkouts of the same sources share an entry.
fn cache_key(request: &ExtractRequest, selection: &Selection) -> Result<String, EngineError> {
    let mut hash = Fnv::new();
    hash.field(env!("CARGO_PKG_VERSION").as_bytes());
    hash.field(request.toolchain.as_bytes());
    hash.field(feature_list(request).unwrap_or_default().as_bytes());
    hash.field(&read(&request.workspace_manifest.with_file_name("Cargo.lock"))?);
    hash.field(&read(&request.workspace_manifest)?);
    for config in cargo_configs(&request.workspace_manifest) {
        hash.field(&read(&config)?);
    }
    for (group, crates) in [("documented", &selection.documented), ("paths", &selection.paths)] {
        hash.field(group.as_bytes());
        for krate in crates {
            hash.field(krate.name.as_bytes());
            hash.field(krate.version.as_bytes());
            hash.field(krate.features.join(",").as_bytes());
            for file in source_files(&krate.dir)? {
                let relative = file.strip_prefix(&krate.dir).unwrap_or(&file);
                hash.field(relative.to_string_lossy().as_bytes());
                hash.field(&source_bytes(&file)?);
            }
        }
    }
    Ok(hash.hex())
}

/// The Cargo configuration files cargo reads when it runs in the workspace's folder: those of the
/// folder and its ancestors, then the one in Cargo's home.
fn cargo_configs(workspace_manifest: &Path) -> Vec<PathBuf> {
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(|home| PathBuf::from(home).join(".cargo")));
    workspace_manifest
        .ancestors()
        .skip(1)
        .map(|folder| folder.join(".cargo"))
        .chain(home)
        .flat_map(|folder| [folder.join("config.toml"), folder.join("config")])
        .filter(|config| config.is_file())
        .collect()
}

/// All files below `dir`, sorted, skipping directories that never feed rustdoc.
fn source_files(dir: &Path) -> Result<Vec<PathBuf>, EngineError> {
    let mut files = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in fs::read_dir(&current).map_err(|error| io_error(&current, &error))? {
            let entry = entry.map_err(|error| io_error(&current, &error))?;
            let path = entry.path();
            if entry.file_type().map_err(|error| io_error(&path, &error))?.is_dir() {
                if !SKIPPED_DIRS.iter().any(|skipped| entry.file_name() == *skipped) {
                    pending.push(path);
                }
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

fn cargo_doc(request: &ExtractRequest, crates: &[SelectedCrate]) -> Result<PathBuf, EngineError> {
    let workspace = request
        .workspace_manifest
        .parent()
        .ok_or_else(|| EngineError::new(ErrorCode::InvalidRequest, "workspace_manifest has no parent directory"))?;
    let canonical = fs::canonicalize(workspace).map_err(|error| io_error(workspace, &error))?;
    let mut checkout = Fnv::new();
    checkout.field(canonical.to_string_lossy().as_bytes());
    // One target directory per checkout. Cargo names path-dependency artifacts identically in
    // every checkout and judges freshness by modification time, so a shared directory can link
    // artifacts built from another checkout's sources.
    let target = request.cache_dir.join(format!("target-{}", checkout.hex()));
    let mut command = cargo(&request.toolchain, &request.workspace_manifest);
    command.args(["doc", "--locked", "--no-deps", "--manifest-path"]).arg(&request.workspace_manifest);
    for krate in crates {
        command.arg("-p").arg(format!("{}@{}", krate.name, krate.version));
    }
    if let Some(features) = feature_list(request) {
        command.arg("--features").arg(features);
    }
    command
        .env("RUSTDOCFLAGS", "-Z unstable-options --output-format json")
        .env_remove("CARGO_ENCODED_RUSTDOCFLAGS")
        .env("CARGO_TARGET_DIR", &target);
    run(command, "cargo doc")?;
    Ok(target.join("doc"))
}

/// Copies the JSON files into a staging directory and renames it into place, so a cache entry is
/// either complete or absent.
fn publish_entry(entry: &Path, cache_key: &str, doc_dir: &Path, crates: &[SelectedCrate], root: &str) -> Result<ExtractResult, EngineError> {
    let staging = entry.with_extension(format!("staging-{}", std::process::id()));
    let staged_doc = staging.join("doc");
    fs::create_dir_all(&staged_doc).map_err(|error| io_error(&staged_doc, &error))?;
    let mut documented = Vec::with_capacity(crates.len());
    let mut root_json = None;
    for krate in crates {
        let file_name = format!("{}.json", krate.lib_name);
        let source = doc_dir.join(&file_name);
        fs::copy(&source, staged_doc.join(&file_name)).map_err(|error| io_error(&source, &error))?;
        if krate.name == root {
            root_json = Some(staged_doc.join(&file_name));
        }
        documented.push(CrateJson { name: krate.name.clone(), json: entry.join("doc").join(&file_name) });
    }
    let root_json = root_json.ok_or_else(|| EngineError::new(ErrorCode::Internal, format!("`{root}` was not documented")))?;
    let format_version = read_format_version(&root_json)?;
    if format_version != FORMAT_VERSION {
        return Err(EngineError::new(
            ErrorCode::UnsupportedFormat,
            format!("{} has rustdoc JSON format {format_version}, this engine reads format {FORMAT_VERSION}", root_json.display()),
        ));
    }
    let result = ExtractResult { cache_key: cache_key.to_owned(), cache_hit: false, format_version, crates: documented };
    let manifest = serde_json::to_vec_pretty(&result).map_err(|error| EngineError::new(ErrorCode::Internal, error.to_string()))?;
    fs::write(staging.join(MANIFEST), manifest).map_err(|error| io_error(&staging, &error))?;
    if let Err(error) = fs::rename(&staging, entry) {
        // Another run may have published the same key first; its content is identical.
        if let Some(existing) = read_entry(entry)? {
            let _ = fs::remove_dir_all(&staging);
            return Ok(existing);
        }
        return Err(io_error(entry, &error));
    }
    Ok(result)
}

fn read_entry(entry: &Path) -> Result<Option<ExtractResult>, EngineError> {
    let manifest = entry.join(MANIFEST);
    if !manifest.is_file() {
        return Ok(None);
    }
    let result: ExtractResult = serde_json::from_slice(&read(&manifest)?)
        .map_err(|error| EngineError::new(ErrorCode::Internal, format!("{}: {error}", manifest.display())))?;
    Ok(result.crates.iter().all(|krate| krate.json.is_file()).then_some(result))
}

fn read_format_version(path: &Path) -> Result<u32, EngineError> {
    let probe: FormatProbe = serde_json::from_slice(&read(path)?)
        .map_err(|error| EngineError::new(ErrorCode::InvalidRequest, format!("{} is not rustdoc JSON: {error}", path.display())))?;
    Ok(probe.format_version)
}

fn read(path: &Path) -> Result<Vec<u8>, EngineError> {
    fs::read(path).map_err(|error| io_error(path, &error))
}

/// What a crate file contributes to the cache key: its content, or the target of a link that
/// cannot be read as a file, such as a link to a folder or one the platform cannot follow (a
/// Windows link with `/` separators).
fn source_bytes(path: &Path) -> Result<Vec<u8>, EngineError> {
    fs::read(path).or_else(|error| match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => fs::read_link(path)
            .ok()
            .map(|target| target.to_string_lossy().replace('\\', "/").into_bytes())
            .ok_or_else(|| io_error(path, &error)),
        _ => Err(io_error(path, &error)),
    })
}

fn io_error(path: &Path, error: &io::Error) -> EngineError {
    EngineError::new(ErrorCode::Io, format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOOLCHAIN: &str = "nightly-2026-07-18";

    const METADATA: &str = r#"{
        "packages": [
            {"id": "root", "name": "demo", "version": "1.0.0", "manifest_path": "/w/demo/Cargo.toml", "targets": [{"name": "demo", "kind": ["lib"]}]},
            {"id": "hash", "name": "demo-hash", "version": "1.0.0", "manifest_path": "/w/demo-hash/Cargo.toml", "targets": [{"name": "demo_hash", "kind": ["lib"]}]},
            {"id": "feat", "name": "demo-features", "version": "1.0.0", "manifest_path": "/w/demo-features/Cargo.toml", "targets": [{"name": "demo_features", "kind": ["lib"]}]},
            {"id": "tools", "name": "demo-testtools", "version": "1.0.0", "manifest_path": "/w/tests/tools/Cargo.toml", "targets": [{"name": "demo_testtools", "kind": ["lib"]}]},
            {"id": "util", "name": "util", "version": "1.0.0", "manifest_path": "/w/util/Cargo.toml", "targets": [{"name": "util", "kind": ["lib"]}]},
            {"id": "bstr", "name": "bstr", "version": "1.0.0", "source": "registry+https://github.com/rust-lang/crates.io-index", "manifest_path": "/r/bstr/Cargo.toml", "targets": [{"name": "bstr", "kind": ["lib"]}]}
        ],
        "workspace_members": ["root", "hash", "feat", "tools"],
        "resolve": {"nodes": [
            {"id": "root", "features": ["extra", "default"], "deps": [
                {"pkg": "hash", "dep_kinds": [{"kind": null}]},
                {"pkg": "bstr", "dep_kinds": [{"kind": null}]},
                {"pkg": "util", "dep_kinds": [{"kind": null}]},
                {"pkg": "tools", "dep_kinds": [{"kind": "dev"}]}
            ]},
            {"id": "util", "deps": []},
            {"id": "hash", "deps": [{"pkg": "feat", "dep_kinds": [{"kind": null}]}]},
            {"id": "feat", "deps": []},
            {"id": "tools", "deps": []},
            {"id": "bstr", "deps": []}
        ]}
    }"#;

    fn metadata() -> Metadata {
        serde_json::from_str(METADATA).unwrap()
    }

    fn demo_request(root: &Path, features: &[&str]) -> ExtractRequest {
        ExtractRequest {
            workspace_manifest: root.join("Cargo.toml"),
            root_crate: "demo".to_owned(),
            crate_prefix: "demo".to_owned(),
            features: features.iter().map(|feature| (*feature).to_owned()).collect(),
            toolchain: TOOLCHAIN.to_owned(),
            cache_dir: root.join("cache"),
        }
    }

    #[test]
    fn selects_the_root_and_prefixed_normal_dependencies() {
        let selection = select_crates(&metadata(), "demo", "demo").unwrap();
        let names: Vec<&str> = selection.documented.iter().map(|krate| krate.name.as_str()).collect();
        assert_eq!(names, ["demo", "demo-features", "demo-hash"], "dev and unprefixed dependencies are left out");
        assert_eq!(selection.documented[1].lib_name, "demo_features");
        assert_eq!(selection.documented[2].dir, PathBuf::from("/w/demo-hash"));
        assert_eq!(selection.documented[0].features, ["default", "extra"], "resolved features, sorted");
        let paths: Vec<&str> = selection.paths.iter().map(|krate| krate.name.as_str()).collect();
        assert_eq!(paths, ["util"], "an unprefixed path dependency feeds the key; a registry one and a dev one do not");
    }

    #[test]
    fn documents_a_root_the_workspace_depends_on() {
        let selection = select_crates(&metadata(), "bstr", "demo").unwrap();
        let names: Vec<&str> = selection.documented.iter().map(|krate| krate.name.as_str()).collect();
        assert_eq!(names, ["bstr"]);
        assert!(!selection.root_is_member);
        assert!(select_crates(&metadata(), "demo", "demo").unwrap().root_is_member);
    }

    #[test]
    fn notices_a_root_that_depends_on_itself() {
        assert!(!select_crates(&metadata(), "demo", "demo").unwrap().root_depends_on_itself);
        let mut itself = metadata();
        itself.packages[0].dependencies.push(Dependency { name: "demo".to_owned(), rename: None });
        assert!(select_crates(&itself, "demo", "demo").unwrap().root_depends_on_itself);
        let mut renamed = metadata();
        renamed.packages[0].dependencies.push(Dependency { name: "other".to_owned(), rename: Some("demo".to_owned()) });
        assert!(select_crates(&renamed, "demo", "demo").unwrap().root_depends_on_itself);
    }

    #[test]
    fn rejects_a_root_the_graph_lacks_or_names_twice() {
        assert_eq!(select_crates(&metadata(), "missing", "demo").unwrap_err().code, ErrorCode::InvalidRequest);
        let mut twice = metadata();
        twice.packages.push(Package {
            id: "bstr-2".to_owned(),
            name: "bstr".to_owned(),
            version: "2.0.0".to_owned(),
            source: None,
            manifest_path: PathBuf::from("/r/bstr-2/Cargo.toml"),
            targets: vec![Target { name: "bstr".to_owned(), kind: vec!["lib".to_owned()] }],
            dependencies: Vec::new(),
        });
        assert_eq!(select_crates(&twice, "bstr", "demo").unwrap_err().code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn only_a_member_root_takes_features() {
        let root = Path::new("/w");
        let dependency = Selection { documented: Vec::new(), paths: Vec::new(), root_is_member: false, root_depends_on_itself: false };
        assert_eq!(check_features(&demo_request(root, &["extra"]), &dependency).unwrap_err().code, ErrorCode::InvalidRequest);
        assert!(check_features(&demo_request(root, &[]), &dependency).is_ok());
        let member = Selection { root_is_member: true, ..dependency };
        assert!(check_features(&demo_request(root, &["extra"]), &member).is_ok());
        let itself = Selection { root_depends_on_itself: true, ..member };
        assert_eq!(check_features(&demo_request(root, &["extra"]), &itself).unwrap_err().code, ErrorCode::InvalidRequest);
        assert!(check_features(&demo_request(root, &[]), &itself).is_ok());
    }

    #[test]
    fn features_are_qualified_sorted_and_deduplicated() {
        let root = Path::new("/w");
        assert_eq!(feature_list(&demo_request(root, &["b", "a", "b"])).as_deref(), Some("demo/a,demo/b"));
        assert_eq!(feature_list(&demo_request(root, &[])), None);
    }

    #[test]
    fn cache_key_tracks_sources_and_ignores_feature_order_and_test_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("Cargo.lock"), "lock").unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::create_dir_all(root.join("demo/src")).unwrap();
        fs::create_dir_all(root.join("demo/tests")).unwrap();
        fs::create_dir_all(root.join("util/src")).unwrap();
        fs::write(root.join("demo/src/lib.rs"), "pub fn first() {}").unwrap();
        fs::write(root.join("util/src/lib.rs"), "macro_rules! first { () => {} }").unwrap();
        let krate = |name: &str| SelectedCrate {
            name: name.to_owned(),
            version: "0.1.0".to_owned(),
            lib_name: name.to_owned(),
            dir: root.join(name),
            features: Vec::new(),
        };
        let selection = Selection { documented: vec![krate("demo")], paths: vec![krate("util")], root_is_member: true, root_depends_on_itself: false };
        let key = |features: &[&str], selection: &Selection| cache_key(&demo_request(root, features), selection).unwrap();

        let first = key(&["b", "a"], &selection);
        assert_eq!(first, key(&["a", "b"], &selection));
        fs::write(root.join("demo/tests/extra.rs"), "#[test] fn extra() {}").unwrap();
        assert_eq!(first, key(&["a", "b"], &selection), "tests do not feed rustdoc");
        fs::write(root.join("demo/src/lib.rs"), "pub fn second() {}").unwrap();
        let second = key(&["a", "b"], &selection);
        assert_ne!(first, second);
        fs::write(root.join("util/src/lib.rs"), "macro_rules! second { () => {} }").unwrap();
        let third = key(&["a", "b"], &selection);
        assert_ne!(second, third, "a path dependency's sources");
        let featured = Selection {
            documented: vec![SelectedCrate { features: vec!["serde".to_owned()], ..krate("demo") }],
            paths: vec![krate("util")],
            root_is_member: true,
            root_depends_on_itself: false,
        };
        assert_ne!(third, key(&["a", "b"], &featured), "resolved features");
        fs::write(root.join("Cargo.toml"), "[workspace]\nresolver = \"3\"\n").unwrap();
        let fourth = key(&["a", "b"], &selection);
        assert_ne!(third, fourth, "the workspace manifest");
        fs::create_dir_all(root.join(".cargo")).unwrap();
        fs::write(root.join(".cargo/config.toml"), "[build]\ntarget = \"x86_64-unknown-linux-gnu\"\n").unwrap();
        assert_ne!(fourth, key(&["a", "b"], &selection), "the Cargo configuration");
    }

    fn symlink(target: &str, path: &Path) -> io::Result<()> {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, path)
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(target, path)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, path);
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }
    }

    #[test]
    fn links_that_cannot_be_read_count_by_their_target() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("Cargo.lock"), "lock").unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::create_dir_all(root.join("demo/src")).unwrap();
        fs::write(root.join("demo/src/lib.rs"), "pub fn first() {}").unwrap();
        let license = root.join("demo/LICENSE");
        // A dangling link, which no platform can follow; without the privilege to create links
        // (Windows outside Developer Mode) there is nothing to check.
        if symlink("../missing/LICENSE", &license).is_err() {
            return;
        }
        let demo = SelectedCrate {
            name: "demo".to_owned(),
            version: "0.1.0".to_owned(),
            lib_name: "demo".to_owned(),
            dir: root.join("demo"),
            features: Vec::new(),
        };
        let selection = Selection { documented: vec![demo], paths: Vec::new(), root_is_member: true, root_depends_on_itself: false };
        let key = || cache_key(&demo_request(root, &[]), &selection).unwrap();
        let first = key();
        fs::remove_file(&license).unwrap();
        symlink("../other/LICENSE", &license).unwrap();
        assert_ne!(first, key(), "the link's target counts");
    }

    #[test]
    #[ignore = "runs cargo doc with the pinned nightly toolchain"]
    fn extract_documents_a_workspace_and_reuses_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let files = [
            ("Cargo.toml", "[workspace]\nmembers = [\"demo\", \"demo-core\", \"other\"]\nresolver = \"3\"\n"),
            (
                "demo/Cargo.toml",
                "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\ndemo-core = { path = \"../demo-core\" }\nother = { path = \"../other\" }\n\n[features]\nextra = []\n",
            ),
            ("demo/src/lib.rs", "pub fn answer() -> demo_core::Value {\n    demo_core::Value(42)\n}\n\n#[cfg(feature = \"extra\")]\npub fn extra() {}\n"),
            ("demo-core/Cargo.toml", "[package]\nname = \"demo-core\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
            ("demo-core/src/lib.rs", "pub struct Value(pub u32);\n"),
            ("other/Cargo.toml", "[package]\nname = \"other\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
            ("other/src/lib.rs", "pub fn noop() {}\n"),
        ];
        for (relative, content) in files {
            let path = root.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let mut lock = cargo(TOOLCHAIN, &root.join("Cargo.toml"));
        lock.args(["generate-lockfile", "--offline", "--manifest-path"]).arg(root.join("Cargo.toml"));
        run(lock, "cargo generate-lockfile").unwrap();

        let request = demo_request(root, &["extra"]);
        let first = extract(&request).unwrap();
        assert!(!first.cache_hit);
        assert_eq!(first.format_version, FORMAT_VERSION);
        let names: Vec<&str> = first.crates.iter().map(|krate| krate.name.as_str()).collect();
        assert_eq!(names, ["demo", "demo-core"]);
        assert!(first.crates.iter().all(|krate| krate.json.is_file()));
        let demo = fs::read_to_string(&first.crates[0].json).unwrap();
        assert!(demo.contains("\"name\":\"extra\""), "the requested feature `extra` takes effect");
        let targets: Vec<String> = fs::read_dir(&request.cache_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("target-"))
            .collect();
        assert!(targets.is_empty(), "build folders left behind: {targets:?}");

        let second = extract(&request).unwrap();
        assert!(second.cache_hit);
        assert_eq!(second.cache_key, first.cache_key);
        assert_eq!(second.crates, first.crates);
    }

    #[test]
    #[ignore = "runs cargo doc with the pinned nightly toolchain"]
    fn extract_rejects_features_for_a_root_that_depends_on_itself() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // gix's shape: a dev-dependency on the crate itself, for which cargo reads `demo/extra` as a
        // feature of that dependency, and `cargo doc` drops it.
        let files = [
            ("Cargo.toml", "[workspace]\nmembers = [\"demo\"]\nresolver = \"3\"\n"),
            (
                "demo/Cargo.toml",
                "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\nextra = []\n\n[dev-dependencies]\ndemo = { path = \".\" }\n",
            ),
            ("demo/src/lib.rs", "#[cfg(feature = \"extra\")]\npub fn extra() {}\n"),
        ];
        for (relative, content) in files {
            let path = root.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let mut lock = cargo(TOOLCHAIN, &root.join("Cargo.toml"));
        lock.args(["generate-lockfile", "--offline", "--manifest-path"]).arg(root.join("Cargo.toml"));
        run(lock, "cargo generate-lockfile").unwrap();

        assert_eq!(extract(&demo_request(root, &["extra"])).unwrap_err().code, ErrorCode::InvalidRequest);
    }

    #[test]
    #[ignore = "runs cargo doc with the pinned nightly toolchain"]
    fn extract_documents_a_dependency_with_the_features_its_dependent_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let files = [
            (
                "app/Cargo.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n[dependencies]\ndemo = { path = \"../demo\", features = [\"extra\"] }\n",
            ),
            ("app/src/lib.rs", ""),
            ("demo/Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\nextra = []\n"),
            ("demo/src/lib.rs", "#[cfg(feature = \"extra\")]\npub fn extra() {}\n"),
        ];
        for (relative, content) in files {
            let path = root.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let manifest = root.join("app/Cargo.toml");
        let mut lock = cargo(TOOLCHAIN, &manifest);
        lock.args(["generate-lockfile", "--offline", "--manifest-path"]).arg(&manifest);
        run(lock, "cargo generate-lockfile").unwrap();

        // `demo` lies outside the workspace of `app`, as gix lies outside GixSharp's as a git dependency.
        let request = ExtractRequest { workspace_manifest: manifest, ..demo_request(root, &[]) };
        let result = extract(&request).unwrap();
        let names: Vec<&str> = result.crates.iter().map(|krate| krate.name.as_str()).collect();
        assert_eq!(names, ["demo"]);
        let json = fs::read_to_string(&result.crates[0].json).unwrap();
        assert!(json.contains("\"name\":\"extra\""), "`app` enables `extra`, so the function is documented");

        let featured = ExtractRequest { features: vec!["extra".to_owned()], ..request };
        assert_eq!(extract(&featured).unwrap_err().code, ErrorCode::InvalidRequest);
    }
}