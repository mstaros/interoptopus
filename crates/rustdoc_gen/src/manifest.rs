//! The per-target manifest (design section "Manifest"). People write the configuration and the
//! decisions; `analyze` rewrites the items and the summary.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::classify::{Class, Mapping, Verdict};
use crate::hash::Fnv;
use crate::render::Renderer;
use crate::surface::Function;
use crate::{EngineError, ErrorCode};

/// One manifest file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Settings for extraction, analysis and generation.
    pub configuration: Configuration,
    /// Decisions for items that are not automatic.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<Decision>,
    /// Counts from the last `analyze`.
    #[serde(default)]
    pub summary: Summary,
    /// What the last `analyze` read, so `generate` can refuse a manifest analyzed from other
    /// input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Provenance>,
    /// Proposed type-map entries from the last `analyze`, ranked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposals: Vec<Proposal>,
    /// Types that could become handles once the per-type handle kind exists, ranked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handle_candidates: Vec<Proposal>,
    /// Every surface function from the last `analyze`, sorted by path.
    #[serde(default)]
    pub items: Vec<Item>,
}

/// A type-map entry `analyze` proposes, or a handle candidate. A person accepts an entry by moving
/// it into the type map.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    /// The type, by its shortest public path where it has one.
    #[serde(rename = "type")]
    pub ty: String,
    /// The proposed mapping: `string`, `bytes` or `handle`.
    pub mapping: String,
    /// The directions the type converts in: `in` (into Rust) and `out` (out of Rust).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directions: Vec<String>,
    /// What matched.
    pub evidence: Vec<String>,
    /// Blocked items that become automatic with the proposal applied.
    pub unblocks: usize,
    /// Blocked items that lose at least one blocker with the proposal applied.
    pub reduces: usize,
    /// Compiler validation of the candidate, when explicitly requested during analysis.
    /// The validation is advisory: no mapping is accepted automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe: Option<ProbeResult>,
}

/// Result of validating one proposed mapping with a Rust compiler.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProbeResult {
    /// A compiler check of the specific mapping requirements passed.
    Passed,
    /// The compiler rejected the candidate's type constraints.
    Failed { message: String },
    /// A probe could not make a reliable determination (e.g., unavailable dependencies).
    Inconclusive { message: String },
}
/// Who is responsible for registering `ffi::Vec` native helper exports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VectorHelpers {
    /// Existing target code explicitly registers standard vector element helpers.
    #[default]
    Manual,
    /// The generated facade registers helpers for all vector elements it lowers.
    /// A target selecting this must remove overlapping handwritten registrations.
    Generated,
}

impl VectorHelpers {
    #[must_use]
    #[allow(clippy::trivially_copy_pass_by_ref, reason = "Serde skip_serializing_if requires a borrowed argument")]
    pub fn is_manual(&self) -> bool { matches!(self, Self::Manual) }
}
/// Manifest settings; generation settings are carried for later stages and unused by `analyze`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    /// The workspace `Cargo.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_manifest: Option<PathBuf>,
    /// The crate whose surface is generated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_crate: Option<String>,
    /// Package-name prefix of the dependencies documented with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crate_prefix: Option<String>,
    /// Features enabled on the root crate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    /// The pinned nightly toolchain for rustdoc JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolchain: Option<String>,
    /// The interoptopus version the facade uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interoptopus_version: Option<String>,
    /// The generated facade crate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facade_crate: Option<String>,
    /// Output folder for generated Rust.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rust_output: Option<PathBuf>,
    /// Path of the hand-written runtime module.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_module: Option<String>,
    /// Name of the native library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_name: Option<String>,
    /// Type-map entries by canonical or public type path, extending and overriding the defaults.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub type_map: BTreeMap<String, Mapping>,
    /// Whether generated code owns vector helper exports. Defaults to the legacy
    /// target-managed contract, to prevent duplicate exported symbols.
    #[serde(default, skip_serializing_if = "VectorHelpers::is_manual")]
    pub vector_helpers: VectorHelpers,
    /// Item path prefixes excluded by rule, such as `demo::internal`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_paths: Vec<String>,
}

/// The kind of a decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    /// Re-create a handle from a key.
    Handle,
    /// Copy owned fields.
    Record,
    /// Map arguments.
    Convert,
    /// Leave the item out.
    Exclude,
    /// Implemented by hand.
    Manual,
    /// Generate a `&mut self` method of a keyed type on the value rebuilt for the call; the
    /// call's in-memory changes end with it.
    Rebuilt,
    /// Generate an item whose `impl Iterator` result is collected into a `Vec`, for an iterator
    /// that ends.
    Collect,
}

/// A decision for one item, valid while its signature hash matches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    /// The item path.
    pub path: String,
    /// The signature hash the decision was made for.
    pub signature_hash: String,
    /// What to do.
    pub kind: DecisionKind,
    /// Kind-specific fields, kept as written.
    #[serde(flatten)]
    pub details: BTreeMap<String, serde_json::Value>,
}

/// Where an item stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Automatic and ready to generate.
    Ready,
    /// Needs a decision.
    Unresolved,
    /// A decision matches the current signature.
    Resolved,
    /// A decision exists for the path but for another signature.
    Stale,
    /// Left out by rule.
    Excluded,
}

/// One surface function in the manifest. Items are rewritten by `analyze`, so fields that older
/// engine versions wrote are ignored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// Public path.
    pub path: String,
    /// Canonical, lifetime-free signature.
    pub signature: String,
    /// Hash of path and signature.
    pub signature_hash: String,
    /// Automatic, decision or excluded.
    pub class: Class,
    /// Where the item stands.
    pub status: Status,
    /// Why the item is not automatic: every blocker, in the order const generic parameters,
    /// receiver, parameters, result.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
}

/// Hashes of the input an `analyze` read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    /// Hash of the rustdoc JSON, the root crate's and its dependencies', without the paths of
    /// the dependencies' build output.
    pub rustdoc_json: String,
    /// Hash of the configuration.
    pub configuration: String,
}

impl Provenance {
    /// The provenance of analyzing rustdoc JSON whose digests are `sources` (the root crate's
    /// first) under `configuration`.
    ///
    /// # Errors
    ///
    /// Fails only if the configuration cannot be serialized.
    pub fn of<S: AsRef<str>>(sources: &[S], configuration: &Configuration) -> Result<Self, EngineError> {
        let settings = serde_json::to_string(configuration).map_err(|error| EngineError::new(ErrorCode::Internal, error.to_string()))?;
        let mut source = Fnv::new();
        for json in sources {
            source.field(json.as_ref().as_bytes());
        }
        let mut options = Fnv::new();
        options.field(settings.as_bytes());
        Ok(Self { rustdoc_json: source.hex(), configuration: options.hex() })
    }
}

/// Counts over the items.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Summary {
    /// All surface functions, including excluded ones.
    pub total: usize,
    /// Automatic items.
    pub automatic: usize,
    /// Items excluded by rule.
    pub excluded: usize,
    /// Items whose decision matches their signature.
    pub resolved: usize,
    /// Items that still need a decision.
    pub unresolved: usize,
    /// Items whose decision was made for another signature.
    pub stale: usize,
    /// Decisions whose path is no longer on the surface.
    pub orphaned_decisions: usize,
    /// Whether `generate` runs without `partial`: nothing unresolved, stale or orphaned, and no
    /// item decided with a kind generation does not support yet; `exclude` and `manual` need no
    /// generated code.
    pub ready: bool,
    /// Unresolved, stale and excluded items per category of their first blocker.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reasons: BTreeMap<String, usize>,
    /// Unresolved and stale items whose blockers all share one category, per category: the items
    /// one kind of answer can unblock.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sole_blockers: BTreeMap<String, usize>,
}

impl Manifest {
    /// Reads a manifest file, which holds at most one decision per item: of two, which one applied
    /// would depend on the order they are written in.
    pub fn read(path: &Path) -> Result<Self, EngineError> {
        let text = fs::read_to_string(path).map_err(|error| EngineError::new(ErrorCode::Io, format!("{}: {error}", path.display())))?;
        let manifest: Self = serde_json::from_str(&text)
            .map_err(|error| EngineError::new(ErrorCode::InvalidRequest, format!("invalid manifest {}: {error}", path.display())))?;
        let twice = {
            let mut paths = HashSet::new();
            manifest.decisions.iter().find(|decision| !paths.insert(decision.path.as_str())).map(|decision| decision.path.clone())
        };
        match twice {
            Some(twice) => Err(EngineError::new(
                ErrorCode::InvalidRequest,
                format!("invalid manifest {}: two decisions for `{twice}`; keep one", path.display()),
            )),
            None => Ok(manifest),
        }
    }

    /// The manifest as pretty JSON with a trailing newline.
    pub fn to_json(&self) -> Result<String, EngineError> {
        let mut text = serde_json::to_string_pretty(self).map_err(|error| EngineError::new(ErrorCode::Internal, error.to_string()))?;
        text.push('\n');
        Ok(text)
    }

    /// Writes the manifest when its text changed, through a temporary file and a rename; returns
    /// whether the file was written.
    pub fn write(&self, path: &Path) -> Result<bool, EngineError> {
        let text = self.to_json()?;
        if fs::read_to_string(path).is_ok_and(|current| current == text) {
            return Ok(false);
        }
        let io = |error: std::io::Error| EngineError::new(ErrorCode::Io, format!("{}: {error}", path.display()));
        let staging = path.with_extension(format!("json.{}.tmp", std::process::id()));
        fs::write(&staging, text).map_err(io)?;
        fs::rename(&staging, path).map_err(io)?;
        Ok(true)
    }
}

/// The hash a decision is checked against.
#[must_use]
pub fn signature_hash(path: &str, signature: &str) -> String {
    let mut hash = Fnv::new();
    hash.field(path.as_bytes());
    hash.field(signature.as_bytes());
    hash.hex()
}

/// The signature hashes decided `exclude` or `manual`: items that need no generated code.
#[must_use]
pub fn settled(decisions: &[Decision]) -> HashSet<&str> {
    decisions
        .iter()
        .filter(|decision| matches!(decision.kind, DecisionKind::Exclude | DecisionKind::Manual))
        .map(|decision| decision.signature_hash.as_str())
        .collect()
}

/// The signature hashes decided with a kind the engine generates, `rebuilt` or `collect`, and that
/// kind.
#[must_use]
pub fn generated(decisions: &[Decision]) -> HashMap<&str, DecisionKind> {
    decisions
        .iter()
        .filter(|decision| matches!(decision.kind, DecisionKind::Rebuilt | DecisionKind::Collect))
        .map(|decision| (decision.signature_hash.as_str(), decision.kind))
        .collect()
}

/// Classifies the surface, sets each item's status from the decisions and counts the result;
/// `verdict` learns the kind of a decision the engine generates (`rebuilt` or `collect`).
#[must_use]
pub fn items(
    functions: &[Function],
    renderer: &Renderer,
    verdict: impl Fn(&Function, Option<DecisionKind>) -> Verdict,
    decisions: &[Decision],
) -> (Vec<Item>, Summary) {
    let decided: HashSet<&str> = decisions.iter().map(|decision| decision.signature_hash.as_str()).collect();
    let decided_paths: HashSet<&str> = decisions.iter().map(|decision| decision.path.as_str()).collect();
    let settled = settled(decisions);
    let generated_kinds = generated(decisions);
    let mut unsupported = 0;
    let mut summary = Summary::default();
    let mut items = Vec::with_capacity(functions.len());
    for function in functions {
        let signature = function.signature(renderer);
        let signature_hash = signature_hash(&function.path, &signature);
        let verdict = verdict(function, generated_kinds.get(signature_hash.as_str()).copied());
        // A decision made for another signature makes the item stale whatever the engine now does
        // with it, so a changed signature cannot undo an `exclude` or `manual` decision.
        let status = match verdict.class {
            _ if decided.contains(signature_hash.as_str()) => Status::Resolved,
            Class::Excluded => Status::Excluded,
            _ if decided_paths.contains(function.path.as_str()) => Status::Stale,
            Class::Automatic => Status::Ready,
            Class::Decision => Status::Unresolved,
        };
        summary.total += 1;
        match status {
            Status::Ready => summary.automatic += 1,
            Status::Excluded => summary.excluded += 1,
            Status::Resolved => summary.resolved += 1,
            Status::Unresolved => summary.unresolved += 1,
            Status::Stale => summary.stale += 1,
        }
        let generated = generated_kinds.contains_key(signature_hash.as_str()) && verdict.class == Class::Automatic;
        if status == Status::Resolved && !settled.contains(signature_hash.as_str()) && !generated {
            unsupported += 1;
        }
        if let Some(first) = verdict.reasons.first() {
            if matches!(status, Status::Unresolved | Status::Stale | Status::Excluded) {
                *summary.reasons.entry(first.category.name().to_owned()).or_default() += 1;
            }
            let sole = verdict.reasons.iter().all(|reason| reason.category == first.category);
            if sole && matches!(status, Status::Unresolved | Status::Stale) {
                *summary.sole_blockers.entry(first.category.name().to_owned()).or_default() += 1;
            }
        }
        items.push(Item {
            path: function.path.clone(),
            signature,
            signature_hash,
            class: verdict.class,
            status,
            reasons: verdict.reasons.iter().map(ToString::to_string).collect(),
        });
    }
    let paths: HashSet<&str> = functions.iter().map(|function| function.path.as_str()).collect();
    summary.orphaned_decisions = decisions.iter().filter(|decision| !paths.contains(decision.path.as_str())).count();
    summary.ready = summary.unresolved == 0 && summary.stale == 0 && summary.orphaned_decisions == 0 && unsupported == 0;
    (items, summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::Classifier;
    use crate::surface::Receiver;
    use rustdoc_types::Type;

    #[test]
    fn vector_helper_mode_preserves_legacy_manifest_serialization() {
        let legacy = serde_json::to_value(Configuration::default()).expect("default serialization");
        assert!(legacy.get("vector_helpers").is_none(), "old manifests stay byte-compatible");
        let loaded: Configuration = serde_json::from_value(serde_json::json!({})).expect("old configuration");
        assert_eq!(loaded.vector_helpers, VectorHelpers::Manual);
        let generated: Configuration = serde_json::from_value(serde_json::json!({"vector_helpers": "generated"})).expect("explicit helper ownership");
        assert_eq!(generated.vector_helpers, VectorHelpers::Generated);
        assert_eq!(serde_json::to_value(&generated).unwrap()["vector_helpers"], "generated");
    }
    fn function(path: &str, receiver: Receiver) -> Function {
        Function {
            path: path.to_owned(),
            name: path.rsplit("::").next().unwrap_or_default().to_owned(),
            owner: Some("demo::Repo".to_owned()),
            owner_public: None,
            deref_owner: None,
            receiver,
            scoped_receiver: true,
            constructor_lifetime: None,
            local_lifetimes: Vec::new(),
            params: Vec::new(),
            output: Some(Type::Primitive("bool".to_owned())),
            generics: BTreeMap::new(),
            has_other_bounds: false,
            owned_identity: None,
            independent_inputs: Vec::new(),
            consts: Vec::new(),
            deprecated: false,
            header: crate::surface::TEST_HEADER,
        }
    }

    fn decision(path: &str, signature_hash: String) -> Decision {
        Decision { path: path.to_owned(), signature_hash, kind: DecisionKind::Exclude, details: BTreeMap::new() }
    }

    #[test]
    fn decisions_resolve_by_signature_and_go_stale_when_it_changes() {
        let renderer = Renderer::from_paths([]);
        let types = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle)]);
        let implementations = crate::classify::Implementations::default();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let functions = vec![
            function("demo::Repo::automatic", Receiver::Shared),
            function("demo::Repo::decided", Receiver::Value),
            function("demo::Repo::changed", Receiver::Value),
            function("demo::Repo::open", Receiver::Value),
            function("demo::Repo::guarded", Receiver::Shared),
        ];
        let decided_hash = signature_hash("demo::Repo::decided", &functions[1].signature(&renderer));
        let decisions = vec![
            decision("demo::Repo::decided", decided_hash),
            decision("demo::Repo::changed", "0000000000000000".to_owned()),
            decision("demo::Repo::removed", "0000000000000001".to_owned()),
            decision("demo::Repo::guarded", "0000000000000002".to_owned()),
        ];

        let (items, summary) = items(&functions, &renderer, |function, _| classifier.classify(function), &decisions);
        let statuses: Vec<Status> = items.iter().map(|item| item.status).collect();
        assert_eq!(
            statuses,
            [Status::Ready, Status::Resolved, Status::Stale, Status::Unresolved, Status::Stale],
            "an exclusion made for another signature keeps an automatic item out"
        );
        assert_eq!((summary.total, summary.automatic, summary.resolved, summary.stale, summary.unresolved), (5, 1, 1, 2, 1));
        assert_eq!(summary.orphaned_decisions, 1);
        assert!(!summary.ready);
        assert_eq!(summary.reasons.get("receiver"), Some(&2));
        assert_eq!(summary.sole_blockers.get("receiver"), Some(&2));
    }

    #[test]
    fn only_decisions_needing_no_code_leave_the_manifest_ready() {
        let renderer = Renderer::from_paths([]);
        let types = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle)]);
        let implementations = crate::classify::Implementations::default();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let functions = vec![
            function("demo::Repo::automatic", Receiver::Shared),
            function("demo::Repo::decided", Receiver::Value),
        ];
        let hash = signature_hash("demo::Repo::decided", &functions[1].signature(&renderer));
        let ready = |kind| {
            let decisions = [Decision { kind, ..decision("demo::Repo::decided", hash.clone()) }];
            let (items, summary) = items(&functions, &renderer, |function, _| classifier.classify(function), &decisions);
            assert_eq!(items[1].status, Status::Resolved);
            (summary.ready, settled(&decisions).len())
        };
        assert_eq!(ready(DecisionKind::Exclude), (true, 1));
        assert_eq!(ready(DecisionKind::Manual), (true, 1));
        for kind in [DecisionKind::Handle, DecisionKind::Record, DecisionKind::Convert] {
            assert_eq!(ready(kind), (false, 0), "{kind:?} is not generated yet");
        }
        let ready_when = |kind: DecisionKind, lowers: bool| {
            let decisions = [Decision { kind, ..decision("demo::Repo::decided", hash.clone()) }];
            let verdict = |function: &Function, decided: Option<DecisionKind>| {
                if decided == Some(kind) && lowers { Verdict { class: Class::Automatic, reasons: Vec::new() } } else { classifier.classify(function) }
            };
            items(&functions, &renderer, verdict, &decisions).1.ready
        };
        for kind in [DecisionKind::Rebuilt, DecisionKind::Collect] {
            assert!(ready_when(kind, true), "an item decided {kind:?} that lowers is generated");
            assert!(!ready_when(kind, false), "an item decided {kind:?} that does not lower stays pending");
        }
    }

    #[test]
    fn writing_an_unchanged_manifest_leaves_the_file_alone() {
        let dir = tempfile::tempdir().expect("temporary directory can be created");
        let path = dir.path().join("manifest.json");
        let manifest = Manifest {
            configuration: Configuration { root_crate: Some("demo".to_owned()), ..Configuration::default() },
            ..Manifest::default()
        };
        assert!(manifest.write(&path).expect("first write succeeds"));
        assert!(!manifest.write(&path).expect("second write succeeds"));
        assert_eq!(Manifest::read(&path).expect("the manifest reads back"), manifest);
        let text = fs::read_to_string(&path).expect("the manifest is readable");
        assert!(
            !text.contains("\"decisions\"") && !text.contains("\"type_map\""),
            "empty sections stay out of the file"
        );
    }

    #[test]
    fn two_decisions_for_one_item_are_rejected() {
        let dir = tempfile::tempdir().expect("temporary directory can be created");
        let path = dir.path().join("manifest.json");
        let first = decision("demo::Repo::find", "0000000000000000".to_owned());
        let second = Decision { kind: DecisionKind::Collect, ..decision("demo::Repo::find", "0000000000000001".to_owned()) };
        let manifest = Manifest { decisions: vec![first, second], ..Manifest::default() };
        manifest.write(&path).expect("the manifest can be written");
        let error = Manifest::read(&path).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(error.message.contains("two decisions for `demo::Repo::find`"), "{}", error.message);
    }
}
