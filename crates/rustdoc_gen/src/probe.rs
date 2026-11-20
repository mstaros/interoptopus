//! Optional, bounded compiler checks of proposed opaque Rust services.
//! A successful check proves Send + Sync + static for the resolved root crate features.
//! It does not automatically select a type mapping or validate every generated method.

use std::fs;
use std::path::Component;
use std::process::{Command, Output};

use serde_json::Value;

use crate::cargo_doc::{self, ExtractRequest};
use crate::hash::Fnv;
use crate::manifest::{ProbeResult, Proposal};
use crate::{EngineError, ErrorCode};

const MAX_OWNED_PROBES: usize = 12;
const PROBE_NAME: &str = "interoptopus_rustdoc_probe";

/// Validates the owned-service candidates without changing the target workspace.
/// Cargo dependencies and their resolved feature set come from extraction metadata.
pub(crate) fn validate(proposals: &mut [Proposal], request: &ExtractRequest, documented_lib: &str, documented_version: Option<&str>) -> Result<(), EngineError> {
    if !proposals.iter().any(|proposal| proposal.mapping == "owned") { return Ok(()); }
    if !request.workspace_manifest.is_absolute() || !request.cache_dir.is_absolute() {
        return Err(EngineError::new(ErrorCode::InvalidRequest, "probe workspace_manifest and cache_dir must be absolute paths"));
    }
    let workspace = request.workspace_manifest.parent().ok_or_else(|| EngineError::new(ErrorCode::InvalidRequest, "probe workspace manifest has no parent"))?;
    let workspace = fs::canonicalize(workspace).map_err(|err| EngineError::new(ErrorCode::Io, format!("probe workspace: {err}")))?;
    // Reject an in-tree cache before creating a single file or folder in the workspace.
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
        inconclusive(proposals, format!("cannot create probe cache: {error}"));
        return Ok(());
    }
    let cache = fs::canonicalize(&request.cache_dir).map_err(|err| EngineError::new(ErrorCode::Io, format!("probe cache: {err}")))?;
    if cache.starts_with(&workspace) {
        return Err(EngineError::new(ErrorCode::InvalidRequest, "probe cache_dir must remain outside the target workspace"));
    }
    let package = match cargo_doc::probe_package(request) {
        Ok(package) => package,
        Err(error) => {
            inconclusive(proposals, format!("cargo metadata unavailable ({:?})", error.code));
            return Ok(());
        }
    };
    if package.lib_name != documented_lib || documented_version.is_some_and(|version| version != package.version) {
        inconclusive(proposals, "probe root library or version differs from the documented crate".to_owned());
        return Ok(());
    }
    let temp = match tempfile::Builder::new().prefix("rustdoc-probe-").tempdir_in(&cache) {
        Ok(dir) => dir,
        Err(error) => {
            inconclusive(proposals, format!("cannot stage probe: {error}"));
            return Ok(());
        }
    };
    let source_dir = temp.path().join("src");
    fs::create_dir(&source_dir).map_err(|error| EngineError::new(ErrorCode::Io, format!("probe source: {error}")))?;
    let manifest = format!(
        "[package]\nname = \"{PROBE_NAME}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[workspace]\n[dependencies]\nprobe_root = {{ package = {}, path = {}, default-features = false, features = {} }}\n",
        serde_json::to_string(&package.name).expect("valid package name"),
        serde_json::to_string(&package.dir.to_string_lossy()).expect("valid package path"),
        serde_json::to_string(&package.features).expect("valid feature names"),
    );
    fs::write(temp.path().join("Cargo.toml"), manifest).map_err(|error| EngineError::new(ErrorCode::Io, format!("probe manifest: {error}")))?;
    let mut h = Fnv::new();
    h.field(workspace.to_string_lossy().as_bytes());
    h.field(package.name.as_bytes());
    let target_dir = cache.join(format!("probe-target-{}", h.hex()));
    let expected_prefix = format!("{}::", package.lib_name);
    let mut checked = 0;
    for proposal in proposals.iter_mut().filter(|proposal| proposal.mapping == "owned") {
        if checked >= MAX_OWNED_PROBES {
            proposal.probe = Some(ProbeResult::Inconclusive { message: "per-analysis probe limit reached".to_owned() });
            continue;
        }
        if !proposal.ty.starts_with(&expected_prefix) || !valid_path(&proposal.ty) {
            proposal.probe = Some(ProbeResult::Inconclusive { message: "candidate cannot be named through the root crate".to_owned() });
            continue;
        }
        checked += 1;
        let source = format!(
            "#![allow(dead_code)]\nuse probe_root as {};\nfn check_owned<T: Send + Sync + 'static>() {{}}\nfn validate() {{ check_owned::<{}>(); }}\n",
            package.lib_name, proposal.ty,
        );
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
                Some("E0277" | "E0310" | "E0478") => ProbeResult::Failed { message },
                Some("E0107") => ProbeResult::Inconclusive { message: "type requires concrete generic arguments".to_owned() },
                _ => ProbeResult::Inconclusive { message: format!("type probe could not establish trait bounds: {message}") },
            }
        })
}

fn inconclusive(proposals: &mut [Proposal], message: String) {
    for proposal in proposals.iter_mut().filter(|proposal| proposal.mapping == "owned") {
        proposal.probe = Some(ProbeResult::Inconclusive { message: message.clone() });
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
        validate(&mut proposals, &request, "demo", Some("0.1.0")).expect("probe completes");
        assert_eq!(proposals[0].probe, Some(ProbeResult::Passed));
        assert!(matches!(proposals[1].probe, Some(ProbeResult::Failed { .. })), "{:?}", proposals[1].probe);
        assert!(matches!(proposals[2].probe, Some(ProbeResult::Inconclusive { .. })));
        assert_eq!(proposals[3].probe, None, "unimplemented mapping probes are not marked passed");
        assert_eq!(proposals[4].probe, Some(ProbeResult::Inconclusive { message: "type requires concrete generic arguments".to_owned() }));
        validate(&mut proposals, &request, "demo", Some("0.1.0")).expect("second probe is deterministic");
        assert_eq!(proposals[0].probe, Some(ProbeResult::Passed));
        assert!(matches!(proposals[1].probe, Some(ProbeResult::Failed { .. })));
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
        let error = validate(&mut proposal, &request, "demo", Some("0.1.0")).unwrap_err();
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
