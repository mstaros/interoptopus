//! Optional, bounded compiler checks of Rust interop representation proposals.
//! These checks validate a specific trait-based representation against the extracted
//! crate and selected dependencies. They never accept a mapping automatically.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;
use std::fs;
use std::path::Component;
use std::process::{Command, Output};

use serde_json::Value;

use crate::cargo_doc::{self, ExtractRequest, ProbePackage};
use crate::hash::Fnv;
use crate::manifest::{ProbeResult, Proposal};
use crate::{EngineError, ErrorCode};

const MAX_PROBES: usize = 12;
const PROBE_NAME: &str = "interoptopus_rustdoc_probe";

/// Compiles selected proposal constraints under Cargo's resolved package features.
#[allow(clippy::too_many_lines)]
/// Unavailable paths, unsupported conversion recipes, and infrastructure failures
/// produce inconclusive results rather than false trait-rejection claims.
pub fn validate(
    proposals: &mut [Proposal], request: &ExtractRequest, documented_lib: &str, documented_version: Option<&str>, public_aliases: &HashMap<String, String>,
) -> Result<(), EngineError> {
    if !proposals.iter().any(eligible) { return Ok(()); }
    if !request.workspace_manifest.is_absolute() || !request.cache_dir.is_absolute() {
        return Err(EngineError::new(ErrorCode::InvalidRequest, "probe workspace_manifest and cache_dir must be absolute paths"));
    }
    let workspace = request.workspace_manifest.parent().ok_or_else(|| EngineError::new(ErrorCode::InvalidRequest, "probe workspace manifest has no parent"))?;
    let workspace = fs::canonicalize(workspace).map_err(|err| EngineError::new(ErrorCode::Io, format!("probe workspace: {err}")))?;
    if request.cache_dir.components().any(|component| matches!(component, Component::ParentDir)) {
        return Err(EngineError::new(ErrorCode::InvalidRequest, "probe cache_dir must not contain parent-directory components"));
    }
    let ancestor = request.cache_dir.ancestors().find(|path| path.exists()).ok_or_else(|| {
        EngineError::new(ErrorCode::InvalidRequest, "probe cache_dir has no existing ancestor")
    })?;
    let canonical_ancestor = fs::canonicalize(ancestor).map_err(|err| EngineError::new(ErrorCode::Io, format!("probe cache ancestor: {err}")))?;
    if canonical_ancestor.starts_with(&workspace) {
        return Err(EngineError::new(ErrorCode::InvalidRequest, "probe cache_dir must remain outside the target workspace"));
    }
    if let Err(error) = fs::create_dir_all(&request.cache_dir) {
        inconclusive(proposals, &format!("cannot create probe cache: {error}"));
        return Ok(());
    }
    let cache = fs::canonicalize(&request.cache_dir).map_err(|err| EngineError::new(ErrorCode::Io, format!("probe cache: {err}")))?;
    if cache.starts_with(&workspace) {
        return Err(EngineError::new(ErrorCode::InvalidRequest, "probe cache_dir must remain outside the target workspace"));
    }
    let packages = match cargo_doc::probe_packages(request) {
        Ok(packages) => packages,
        Err(error) => {
            inconclusive(proposals, &format!("cargo metadata unavailable ({:?})", error.code));
            return Ok(());
        }
    };
    let Some(root) = packages.iter().find(|package| package.name == request.root_crate) else {
        inconclusive(proposals, "probe root not found among documented packages");
        return Ok(());
    };
    if root.lib_name != documented_lib || documented_version.is_some_and(|version| version != root.version) {
        inconclusive(proposals, "probe root library or version differs from the documented crate");
        return Ok(());
    }
    let temp = match tempfile::Builder::new().prefix("rustdoc-probe-").tempdir_in(&cache) {
        Ok(dir) => dir,
        Err(error) => {
            inconclusive(proposals, &format!("cannot stage probe: {error}"));
            return Ok(());
        }
    };
    let source_dir = temp.path().join("src");
    fs::create_dir(&source_dir).map_err(|error| EngineError::new(ErrorCode::Io, format!("probe source: {error}")))?;
    let dependencies = proposal_dependencies(proposals, &packages, root);
    let manifest = probe_manifest(root, &dependencies);
    fs::write(temp.path().join("Cargo.toml"), manifest).map_err(|error| EngineError::new(ErrorCode::Io, format!("probe manifest: {error}")))?;
    let mut h = Fnv::new();
    h.field(workspace.to_string_lossy().as_bytes());
    h.field(root.name.as_bytes());
    let target_dir = cache.join(format!("probe-target-{}", h.hex()));
    let mut checked = 0;
    for proposal in proposals.iter_mut().filter(|proposal| eligible(proposal)) {
        if checked >= MAX_PROBES {
            proposal.probe = Some(ProbeResult::Inconclusive { message: "per-analysis probe limit reached".to_owned() });
            continue;
        }
        let Some(package) = packages.iter().find(|package| proposal.ty.starts_with(&format!("{}::", package.lib_name))) else {
            proposal.probe = Some(ProbeResult::Inconclusive { message: "candidate dependency is not in the documented crate selection".to_owned() });
            continue;
        };
        if !valid_path(&proposal.ty) {
            proposal.probe = Some(ProbeResult::Inconclusive { message: "candidate cannot be represented as a concrete public Rust path".to_owned() });
            continue;
        }
        let alias = if package.lib_name == root.lib_name {
            format!("use probe_root as {};\n", root.lib_name)
        } else {
            String::new()
        };
        let rust_ty = public_aliases.get(&proposal.ty).map_or(proposal.ty.as_str(), String::as_str);
        let constraints = match constraints(proposal, rust_ty) {
            Ok(constraints) => constraints,
            Err(message) => {
                proposal.probe = Some(ProbeResult::Inconclusive { message: message.to_owned() });
                continue;
            }
        };
        checked += 1;
        let source = format!("#![allow(dead_code)]\n{alias}{constraints}");
        if let Err(error) = fs::write(source_dir.join("lib.rs"), source) {
            proposal.probe = Some(ProbeResult::Inconclusive { message: format!("cannot write probe: {error}") });
            continue;
        }
        let result = Command::new("cargo")
            .arg(format!("+{}", request.toolchain))
            .args(["check", "--offline", "--message-format=json", "--manifest-path"])
            .arg(temp.path().join("Cargo.toml"))
            .current_dir(&workspace)
            .env("CARGO_TARGET_DIR", &target_dir)
            .output();
        proposal.probe = Some(match result {
            Ok(output) if output.status.success() => ProbeResult::Passed,
            Ok(output) => compiler_failure(&output).unwrap_or_else(|| {
                ProbeResult::Inconclusive { message: "Cargo or a dependency failed before the candidate could be checked".to_owned() }
            }),
            Err(error) => ProbeResult::Inconclusive { message: format!("compiler unavailable: {error}") },
        });
    }
    Ok(())
}

fn eligible(proposal: &Proposal) -> bool {
    matches!(proposal.mapping.as_str(), "owned" | "string" | "bytes")
}

/// Only include dependencies that provide paths actually referenced by proposals.
fn proposal_dependencies<'a>(proposals: &[Proposal], packages: &'a [ProbePackage], root: &ProbePackage) -> Vec<&'a ProbePackage> {
    let needed: BTreeSet<&str> = proposals
        .iter()
        .filter(|proposal| eligible(proposal))
        .filter_map(|proposal| proposal.ty.split("::").next())
        .collect();
    packages
        .iter()
        .filter(|package| package.lib_name != root.lib_name && needed.contains(package.lib_name.as_str()))
        .collect()
}

fn probe_manifest(root: &ProbePackage, dependencies: &[&ProbePackage]) -> String {
    let mut out = format!(
        "[package]\nname = \"{PROBE_NAME}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[workspace]\n[dependencies]\nprobe_root = {}\n",
        dependency_spec(root),
    );
    for package in dependencies {
        let _ = writeln!(out, "{} = {}", package.lib_name, dependency_spec(package));
    }
    out
}

fn dependency_spec(package: &ProbePackage) -> String {
    format!(
        "{{ package = {}, path = {}, default-features = false, features = {} }}",
        serde_json::to_string(&package.name).expect("valid package name"),
        serde_json::to_string(&package.dir.to_string_lossy()).expect("valid package path"),
        serde_json::to_string(&package.features).expect("valid feature names"),
    )
}

/// Check the exact conversion direction the proposal claims. Unsupported recipes
/// are inconclusive; a successful check covers only the stated traits, not semantics.
fn constraints(proposal: &Proposal, ty: &str) -> Result<String, &'static str> {
    match proposal.mapping.as_str() {
        "owned" => Ok(format!("fn check_owned<T: Send + Sync + 'static>() {{}}\nfn validate() {{ check_owned::<{ty}>(); }}\n")),
        "string" => {
            let mut source = String::new();
            if proposal.directions.iter().any(|direction| direction == "out") {
                if !proposal.evidence.iter().any(|evidence| evidence == "Display") {
                    return Err("string output has no documented Display conversion");
                }
                let _ = writeln!(source, "fn check_out(value: &{ty}) {{ let _: String = format!(\"{{value}}\"); }}");
            }
            if proposal.directions.iter().any(|direction| direction == "in") {
                if proposal.evidence.iter().any(|evidence| evidence == "FromStr") {
                    let _ = writeln!(source, "fn check_in(value: &str) {{ let _: {ty} = <{ty} as std::str::FromStr>::from_str(value).ok().unwrap(); }}");
                } else if proposal.evidence.iter().any(|evidence| evidence == "TryFrom<&str>") {
                    let _ = writeln!(source, "fn check_in(value: &str) {{ let _: {ty} = <{ty} as std::convert::TryFrom<&str>>::try_from(value).ok().unwrap(); }}");
                } else {
                    return Err("string input has no documented parser recipe");
                }
            }
            if source.is_empty() { return Err("string proposal has no conversion direction"); }
            Ok(source)
        }
        "bytes" => {
            let mut source = String::new();
            if proposal.directions.iter().any(|direction| direction == "in") {
                if proposal.evidence.iter().any(|evidence| evidence == "From<&[u8]>") {
                    let _ = writeln!(source, "fn check_in(value: &[u8]) {{ let _: {ty} = <{ty} as std::convert::From<&[u8]>>::from(value); }}");
                } else if proposal.evidence.iter().any(|evidence| evidence == "From<Vec<u8>>") {
                    let _ = writeln!(source, "fn check_in(value: &[u8]) {{ let _: {ty} = <{ty} as std::convert::From<Vec<u8>>>::from(value.to_vec()); }}");
                } else {
                    return Err("byte input has no documented conversion recipe");
                }
            }
            if proposal.directions.iter().any(|direction| direction == "out") {
                let deref = proposal.evidence.iter().find(|evidence| evidence.starts_with("Deref<Target = "));
                if let Some(target) = deref {
                    if target != "Deref<Target = [u8]>" && target != "Deref<Target = alloc::vec::Vec<u8>>" {
                        return Err("byte output dereferences to a type needing a separate conversion proof");
                    }
                    let _ = writeln!(source, "fn check_out(value: &{ty}) {{ let _: &[u8] = std::ops::Deref::deref(value); }}");
                } else if proposal.evidence.iter().any(|evidence| evidence == "AsRef<[u8]>") {
                    let _ = writeln!(source, "fn check_out(value: &{ty}) {{ let _: &[u8] = std::convert::AsRef::<[u8]>::as_ref(value); }}");
                } else {
                    return Err("byte output has no documented view conversion recipe");
                }
            }
            if source.is_empty() { return Err("bytes proposal has no conversion direction"); }
            Ok(source)
        }
        _ => Err("mapping kind is not supported by the compiler probe"),
    }
}

fn valid_path(path: &str) -> bool {
    path.split("::").all(|part| {
        let mut chars = part.chars();
        chars.next().is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && chars.all(|letter| letter.is_ascii_alphanumeric() || letter == '_')
    })
}

/// Only an error emitted by the probe crate establishes that the candidate was rejected.
/// Dependency, Cargo, and toolchain failures are inconclusive, never type failures.
fn compiler_failure(output: &Output) -> Option<ProbeResult> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|message| {
            message["reason"] == "compiler-message"
                && message["target"]["name"] == PROBE_NAME
                && message["message"]["level"] == "error"
        })
        .map(|diagnostic| {
            let message: String = diagnostic["message"]["message"].as_str().unwrap_or("compiler error").chars().take(240).collect();
            match diagnostic["message"]["code"]["code"].as_str() {
                Some("E0277" | "E0308" | "E0271" | "E0599" | "E0310" | "E0478") => ProbeResult::Failed { message },
                Some("E0107") => ProbeResult::Inconclusive { message: "type requires concrete generic arguments".to_owned() },
                _ => ProbeResult::Inconclusive { message: format!("type probe could not establish trait bounds: {message}") },
            }
        })
}

fn inconclusive(proposals: &mut [Proposal], message: &str) {
    for proposal in proposals.iter_mut().filter(|proposal| eligible(proposal)) {
        proposal.probe = Some(ProbeResult::Inconclusive { message: message.to_owned() });
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "builds a scratch Cargo crate with the requested toolchain"]
    fn probes_send_sync_and_distinguishes_compiler_rejection() {
        let workspace = tempfile::tempdir().expect("scratch workspace");
        let cache = tempfile::tempdir().expect("cache outside workspace");
        let directory = workspace.path().join("demo");
        fs::create_dir_all(directory.join("src")).expect("crate directory");
        fs::write(workspace.path().join("Cargo.toml"), "[workspace]\nmembers = [\"demo\"]\nresolver = \"3\"\n").expect("workspace manifest");
        fs::write(directory.join("Cargo.toml"), "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n").expect("crate manifest");
        fs::write(directory.join("src/lib.rs"),
            "pub struct Safe(pub std::sync::Arc<()>);\npub struct Unsafe(pub std::rc::Rc<()>);\npub struct Generic<T>(pub T);\n").expect("crate source");
        let status = Command::new("cargo").args(["+nightly-2026-07-18", "generate-lockfile", "--offline", "--manifest-path"])
            .arg(workspace.path().join("Cargo.toml")).status().expect("cargo runs");
        assert!(status.success(), "Cargo.lock generated");
        let request = ExtractRequest {
            workspace_manifest: workspace.path().join("Cargo.toml"),
            root_crate: "demo".to_owned(),
            crate_prefix: "demo".to_owned(),
            features: Vec::new(),
            toolchain: "nightly-2026-07-18".to_owned(),
            cache_dir: cache.path().to_path_buf(),
        };
        let make = |ty: &str, mapping: &str| Proposal {
            ty: ty.to_owned(), mapping: mapping.to_owned(), directions: Vec::new(),
            evidence: vec!["synthetic candidate".to_owned()], unblocks: 1, reduces: 1, probe: None,
        };
        let mut proposals = vec![
            make("demo::Safe", "owned"), make("demo::Unsafe", "owned"),
            make("foreign::External", "owned"), make("demo::Safe", "bytes"), make("demo::Generic", "owned"),
        ];
        validate(&mut proposals, &request, "demo", Some("0.1.0"), &HashMap::new()).expect("probe completes");
        assert_eq!(proposals[0].probe, Some(ProbeResult::Passed));
        assert!(matches!(proposals[1].probe, Some(ProbeResult::Failed { .. })), "{:?}", proposals[1].probe);
        assert!(matches!(proposals[2].probe, Some(ProbeResult::Inconclusive { .. })));
        assert!(matches!(proposals[3].probe, Some(ProbeResult::Inconclusive { .. })), "a byte mapping without a recipe is inconclusive");
        assert_eq!(proposals[4].probe, Some(ProbeResult::Inconclusive { message: "type requires concrete generic arguments".to_owned() }));
        validate(&mut proposals, &request, "demo", Some("0.1.0"), &HashMap::new()).expect("second probe is deterministic");
        assert_eq!(proposals[0].probe, Some(ProbeResult::Passed));
        assert!(matches!(proposals[1].probe, Some(ProbeResult::Failed { .. })));
    }
    #[test]
    #[ignore = "builds a scratch Cargo workspace to validate conversion traits"]
    fn probes_string_and_bytes_in_root_and_documented_dependencies() {
        let workspace = tempfile::tempdir().expect("scratch workspace");
        let cache = tempfile::tempdir().expect("outside cache");
        let demo = workspace.path().join("demo");
        let bytes = workspace.path().join("demo-bytes");
        fs::create_dir_all(demo.join("src")).expect("demo directory");
        fs::create_dir_all(bytes.join("src")).expect("dependency directory");
        fs::write(workspace.path().join("Cargo.toml"), "[workspace]\nmembers = [\"demo\", \"demo-bytes\"]\nresolver = \"3\"\n").expect("workspace manifest");
        fs::write(demo.join("Cargo.toml"), "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\ndemo-bytes = { path = \"../demo-bytes\" }\n").expect("demo manifest");
        fs::write(bytes.join("Cargo.toml"), "[package]\nname = \"demo-bytes\"\nversion = \"0.1.0\"\nedition = \"2024\"\n").expect("dependency manifest");
        fs::write(demo.join("src/lib.rs"), r#"
pub use demo_bytes::Packet;
pub struct Text;
impl std::fmt::Display for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "text") }
}
impl std::str::FromStr for Text {
    type Err = std::convert::Infallible;
    fn from_str(_: &str) -> Result<Self, Self::Err> { Ok(Self) }
}
pub struct TryText;
impl std::fmt::Display for TryText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "try") }
}
impl TryFrom<&str> for TryText {
    type Error = std::convert::Infallible;
    fn try_from(_: &str) -> Result<Self, Self::Error> { Ok(Self) }
}
pub struct NotText;
"#).expect("demo source");
        fs::write(bytes.join("src/lib.rs"), r#"
pub struct Packet(Vec<u8>);
impl From<&[u8]> for Packet {
    fn from(bytes: &[u8]) -> Self { Self(bytes.to_vec()) }
}
impl AsRef<[u8]> for Packet {
    fn as_ref(&self) -> &[u8] { &self.0 }
}
pub struct VecPacket(Vec<u8>);
impl From<Vec<u8>> for VecPacket {
    fn from(bytes: Vec<u8>) -> Self { Self(bytes) }
}
impl std::ops::Deref for VecPacket {
    type Target = [u8];
    fn deref(&self) -> &Self::Target { &self.0 }
}
pub struct NoBytes;
"#).expect("dependency source");
        let status = Command::new("cargo").args(["+nightly-2026-07-18", "generate-lockfile", "--offline", "--manifest-path"])
            .arg(workspace.path().join("Cargo.toml")).status().expect("Cargo runs");
        assert!(status.success());
        let request = ExtractRequest {
            workspace_manifest: workspace.path().join("Cargo.toml"), root_crate: "demo".to_owned(),
            crate_prefix: "demo".to_owned(), features: Vec::new(),
            toolchain: "nightly-2026-07-18".to_owned(), cache_dir: cache.path().to_path_buf(),
        };
        let candidate = |ty: &str, mapping: &str, directions: &[&str], evidence: &[&str]| Proposal {
            ty: ty.to_owned(), mapping: mapping.to_owned(),
            directions: directions.iter().map(|value| (*value).to_owned()).collect(),
            evidence: evidence.iter().map(|value| (*value).to_owned()).collect(),
            unblocks: 1, reduces: 1, probe: None,
        };
        let mut proposals = vec![
            candidate("demo::Text", "string", &["in", "out"], &["Display", "FromStr"]),
            candidate("demo::TryText", "string", &["in", "out"], &["Display", "TryFrom<&str>"]),
            candidate("demo::NotText", "string", &["in", "out"], &["Display", "FromStr"]),
            candidate("demo_bytes::Packet", "bytes", &["in", "out"], &["From<&[u8]>", "AsRef<[u8]>"]),
            candidate("demo_bytes::VecPacket", "bytes", &["in", "out"], &["From<Vec<u8>>", "Deref<Target = [u8]>"]),
            candidate("demo_bytes::NoBytes", "bytes", &["out"], &["AsRef<[u8]>"]),
            candidate("demo_bytes::Packet", "bytes", &["out"], &["Deref<Target = demo_bytes::Nested>"]),
        ];
        validate(&mut proposals, &request, "demo", Some("0.1.0"), &HashMap::new()).expect("compiler probe");
        for index in [0, 1, 3, 4] {
            assert_eq!(proposals[index].probe, Some(ProbeResult::Passed), "{}: {:?}", proposals[index].ty, proposals[index].probe);
        }
        for index in [2, 5] {
            assert!(matches!(proposals[index].probe, Some(ProbeResult::Failed { .. })), "{}: {:?}", proposals[index].ty, proposals[index].probe);
        }
        assert!(matches!(proposals[6].probe, Some(ProbeResult::Inconclusive { .. })));
    }
    #[test]
    fn refuses_workspace_cache_without_creating_it() {
        let workspace = tempfile::tempdir().expect("workspace");
        let manifest = workspace.path().join("Cargo.toml");
        fs::write(&manifest, "[workspace]\n").expect("manifest");
        let cache = workspace.path().join("uncreated-cache");
        let request = ExtractRequest {
            workspace_manifest: manifest, root_crate: "demo".to_owned(),
            crate_prefix: "demo".to_owned(), features: Vec::new(),
            toolchain: "nightly-2026-07-18".to_owned(), cache_dir: cache.clone(),
        };
        let mut proposal = [Proposal {
            ty: "demo::Safe".to_owned(), mapping: "owned".to_owned(), directions: Vec::new(),
            evidence: Vec::new(), unblocks: 1, reduces: 1, probe: None,
        }];
        let error = validate(&mut proposal, &request, "demo", Some("0.1.0"), &HashMap::new()).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(!cache.exists(), "reject the location before creating it");
    }
    #[test]
    fn accepts_only_public_rust_type_paths() {
        assert!(valid_path("demo::open::Options"));
        assert!(!valid_path("demo::Options<u32>"));
        assert!(!valid_path("demo::Type;panic!()"));
        assert!(!valid_path("demo::"));
    }
}
