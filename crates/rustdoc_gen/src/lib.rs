//! Generates interoptopus facades from rustdoc JSON.
//!
//! The `interoptopus-rustdoc-gen` binary reads a JSON request file and writes a JSON
//! response file (see `docs/rust-interop-service.md`):
//!
//! ```text
//! interoptopus-rustdoc-gen <extract|analyze|generate> --request <file> --response <file>
//! ```
//!
//! Exit codes: `0` success, `1` the command failed and the response file holds the error,
//! `2` usage or file error before a response could be written (message on stderr).
//!
//! `extract` runs rustdoc with JSON output for a crate and its prefixed dependencies.
//! `analyze` classifies the public function surface of the root crate's JSON and, given a
//! manifest, rewrites its items and summary. `generate` emits the Rust facade for the manifest's
//! ready automatic items into a worktree. The C# bindings are interoptopus': its C# backend
//! generates them from the facade, and the engine writes no C#.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use rustdoc_types::{Crate, FORMAT_VERSION};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

mod cargo_doc;
mod classify;
mod facade;
mod forbidden;
mod hash;
mod manifest;
mod propose;
mod probe;
mod render;
mod surface;

pub use cargo_doc::{CrateJson, ExtractRequest, ExtractResult, extract};
pub use classify::{Carrier, Category, Class, Custom, Implementations, Mapping};
pub use manifest::{Configuration, Decision, DecisionKind, Item, Manifest, Proposal, ProbeResult, Provenance, Status, Summary};

/// An engine subcommand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    /// Run `cargo doc` and collect rustdoc JSON.
    Extract,
    /// Classify the public surface and update the manifest.
    Analyze,
    /// Emit the Rust facade.
    Generate,
}

impl Command {
    /// The command-line spelling.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Extract => "extract",
            Self::Analyze => "analyze",
            Self::Generate => "generate",
        }
    }
}

impl FromStr for Command {
    type Err = EngineError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        [Self::Extract, Self::Analyze, Self::Generate]
            .into_iter()
            .find(|command| command.name() == value)
            .ok_or_else(|| EngineError::new(ErrorCode::InvalidRequest, format!("unknown command `{value}`")))
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Machine-readable error category.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The command line or the request JSON is malformed.
    InvalidRequest,
    /// A file could not be read or written.
    Io,
    /// The rustdoc JSON format version differs from the one this engine reads.
    UnsupportedFormat,
    /// The manifest does not match the current surface; run `analyze` first.
    StaleManifest,
    /// Items are undecided, stale or decided with a kind generation does not support yet, and the
    /// request did not ask for partial generation.
    NotReady,
    /// The subcommand is not implemented yet.
    NotImplemented,
    /// An external tool such as cargo or rustdoc failed.
    ToolFailed,
    /// An unexpected internal failure.
    Internal,
}

/// A structured engine error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EngineError {
    /// Error category.
    pub code: ErrorCode,
    /// Diagnostic message.
    pub message: String,
}

impl EngineError {
    /// Creates an error.
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for EngineError {}

/// The response envelope written by the binary.
#[derive(Debug, Serialize)]
pub struct Response {
    /// The command that produced this response.
    pub command: Command,
    /// The command result, present on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    /// The error, present on failure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<EngineError>,
}

impl Response {
    /// Whether the command succeeded.
    #[must_use]
    pub fn is_success(&self) -> bool {
        self.error.is_none()
    }
}

/// Request for `analyze`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnalyzeRequest {
    /// The root crate's rustdoc JSON file.
    pub rustdoc_json: PathBuf,
    /// The manifest to classify against and update; without one, defaults apply and nothing
    /// is written.
    #[serde(default)]
    pub manifest: Option<PathBuf>,
    /// The dependency crates' rustdoc JSON files, read for their trait implementations.
    #[serde(default)]
    pub dependency_json: Vec<PathBuf>,
    /// Optional compiler checks for owned, string and bytes mapping proposals. This uses the same
    /// extraction context (workspace, features, toolchain) and does not alter it.
    #[serde(default)]
    pub probe: Option<ExtractRequest>,
}

/// Result of `analyze`: the classified public function surface of one crate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AnalyzeResult {
    /// rustdoc JSON format version of the input.
    pub format_version: u32,
    /// Name of the documented crate.
    pub crate_name: String,
    /// Number of items in the rustdoc index.
    pub index_items: usize,
    /// Public, non-deprecated inherent methods of public types.
    pub public_methods: usize,
    /// Public, non-deprecated free functions, re-exported ones included.
    pub public_free_functions: usize,
    /// Counts over the classified surface.
    pub summary: Summary,
    /// Whether the manifest file changed.
    pub manifest_updated: bool,
}

/// Request for `generate`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerateRequest {
    /// The root crate's rustdoc JSON file.
    pub rustdoc_json: PathBuf,
    /// The manifest; its items must match the current surface.
    pub manifest: PathBuf,
    /// The transaction worktree that receives the generated files; the manifest's output
    /// folders are relative to it.
    pub worktree: PathBuf,
    /// Emit the ready items only and report the rest as pending, instead of refusing.
    #[serde(default)]
    pub partial: bool,
    /// The dependency crates' rustdoc JSON files, read for their trait implementations.
    #[serde(default)]
    pub dependency_json: Vec<PathBuf>,
}

/// An item left out of the facade.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Dropped {
    /// The item path.
    pub path: String,
    /// Why it was left out.
    pub reason: String,
}

/// Result of `generate`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GenerateResult {
    /// The generated facade module, `mod.rs` in the manifest's Rust output folder.
    pub rust_module: PathBuf,
    /// Whether the module file changed.
    pub written: bool,
    /// Items emitted into the facade.
    pub emitted: usize,
    /// Ready items left out, such as another handle type's duplicate of a method.
    pub dropped: Vec<Dropped>,
    /// Items not generated yet: unresolved, stale, or decided with a kind the emitter does not
    /// support yet. Items decided `exclude` or `manual` need no generated code.
    pub pending: usize,
}

/// Runs one command against a JSON request and returns the response envelope.
#[must_use]
pub fn run(command: Command, request_json: &str) -> Response {
    let outcome = match command {
        Command::Extract => handle(command, request_json, extract),
        Command::Analyze => handle(command, request_json, analyze),
        Command::Generate => handle(command, request_json, generate),
    };
    match outcome {
        Ok(result) => Response { command, result: Some(result), error: None },
        Err(error) => Response { command, result: None, error: Some(error) },
    }
}

/// Parses a typed request, runs `handler` and serializes its result.
fn handle<Request, Output>(
    command: Command,
    request_json: &str,
    handler: impl FnOnce(&Request) -> Result<Output, EngineError>,
) -> Result<serde_json::Value, EngineError>
where
    Request: DeserializeOwned,
    Output: Serialize,
{
    let request = serde_json::from_str::<Request>(request_json)
        .map_err(|e| EngineError::new(ErrorCode::InvalidRequest, format!("invalid {command} request: {e}")))?;
    let output = handler(&request)?;
    serde_json::to_value(output).map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string()))
}

/// Classifies the public function surface of one crate's rustdoc JSON and updates the manifest.
pub fn analyze(request: &AnalyzeRequest) -> Result<AnalyzeResult, EngineError> {
    let json = fs::read_to_string(&request.rustdoc_json)
        .map_err(|e| EngineError::new(ErrorCode::Io, format!("cannot read {}: {e}", request.rustdoc_json.display())))?;
    let krate = load_crate(&json)?;
    let mut manifest = request.manifest.as_deref().map(Manifest::read).transpose()?;
    let configuration = manifest.as_ref().map(|manifest| manifest.configuration.clone()).unwrap_or_default();
    let renderer = render::Renderer::new(&krate);
    let (implementations, digests) = dependencies(&krate, &request.dependency_json)?;
    let functions = surface::collect(&krate, &renderer, &implementations);
    let decisions = manifest.as_ref().map_or(&[][..], |manifest| manifest.decisions.as_slice());
    let classifier = classifier_for(&krate, &configuration, &renderer, &implementations, &functions, decisions)?;
    let runtime = configuration.runtime_module.as_deref().unwrap_or("crate::runtime");
    let lowering = facade::Context { renderer: &renderer, classifier: &classifier, runtime, provenance: "", vector_helpers: configuration.vector_helpers };
    let (items, summary) = classified(&functions, &renderer, &lowering, decisions);
    let mut proposals = {
        let pending: std::collections::HashSet<&str> = items
            .iter()
            .filter(|item| matches!(item.status, manifest::Status::Unresolved | manifest::Status::Stale))
            .map(|item| item.path.as_str())
            .collect();
        let public = surface::public_to_canonical(&krate);
        let context = propose::Context { renderer: &renderer, classifier: &classifier, implementations: &implementations, public: &public };
        propose::propose(&functions, &pending, &context)
    };
    if let Some(probe_request) = &request.probe {
        let documented = krate.index.get(&krate.root).and_then(|root| root.name.as_deref()).unwrap_or_default();
        if configuration.root_crate.as_deref().is_some_and(|root| root != probe_request.root_crate)
            || configuration.toolchain.as_deref().is_some_and(|toolchain| toolchain != probe_request.toolchain)
            || configuration.features.iter().collect::<BTreeSet<_>>() != probe_request.features.iter().collect::<BTreeSet<_>>()
        {
            return Err(EngineError::new(ErrorCode::InvalidRequest, "probe root, toolchain, and features must match the manifest configuration"));
        }
        let mut public_aliases = HashMap::new();
        merge_public_aliases(&mut public_aliases, &krate);
        for path in &request.dependency_json {
            let text = fs::read_to_string(path).map_err(|error| EngineError::new(ErrorCode::Io, format!("cannot read {}: {error}", path.display())))?;
            merge_public_aliases(&mut public_aliases, &load_crate(&text)?);
        }
        probe::validate(&mut proposals.entries, probe_request, documented, krate.crate_version.as_deref(), &public_aliases)?;
    }
    let manifest_updated = match (manifest.as_mut(), request.manifest.as_deref()) {
        (Some(manifest), Some(path)) => {
            manifest.proposals = proposals.entries;
            manifest.handle_candidates = proposals.handles;
            manifest.items = items;
            manifest.summary = summary.clone();
            manifest.provenance = Some(Provenance::of(&sources(&json, &digests)?, &configuration)?);
            manifest.write(path)?
        }
        _ => false,
    };
    let current = |owned: bool| functions.iter().filter(|function| function.owner.is_some() == owned && !function.deprecated).count();
    Ok(AnalyzeResult {
        format_version: krate.format_version,
        crate_name: krate.index.get(&krate.root).and_then(|root| root.name.clone()).unwrap_or_default(),
        index_items: krate.index.len(),
        public_methods: current(true),
        public_free_functions: current(false),
        summary,
        manifest_updated,
    })
}

/// Prefer an accessible, shortest public Rust path over a rustdoc-canonical path
/// that may name a private module. This is derived from rustdoc for every crate.
fn merge_public_aliases(aliases: &mut HashMap<String, String>, krate: &Crate) {
    for (public, canonical) in surface::public_to_canonical(krate) {
        let existing = aliases.entry(canonical).or_insert_with(|| public.clone());
        if (public.len(), public.as_str()) < (existing.len(), existing.as_str()) {
            *existing = public;
        }
    }
}

/// Emits the Rust facade for the manifest's ready automatic items and its items decided `rebuilt`
/// or `collect`.
///
/// # Errors
///
/// Fails when the manifest was analyzed from other input or its items differ from a fresh
/// analysis (`stale_manifest`), when items are not ready and the request does not ask for
/// partial generation (`not_ready`), when the Rust output folder is missing or leaves the
/// worktree, or when a ready item cannot be lowered.
pub fn generate(request: &GenerateRequest) -> Result<GenerateResult, EngineError> {
    let json = fs::read_to_string(&request.rustdoc_json)
        .map_err(|e| EngineError::new(ErrorCode::Io, format!("cannot read {}: {e}", request.rustdoc_json.display())))?;
    let krate = load_crate(&json)?;
    let manifest = Manifest::read(&request.manifest)?;
    let configuration = &manifest.configuration;
    let rust_output = configuration
        .rust_output
        .as_ref()
        .ok_or_else(|| EngineError::new(ErrorCode::InvalidRequest, "the manifest configuration names no `rust_output` folder"))?;
    let rust_module = contained(&request.worktree, rust_output)?.join("mod.rs");
    let (implementations, digests) = dependencies(&krate, &request.dependency_json)?;
    if manifest.provenance.as_ref() != Some(&Provenance::of(&sources(&json, &digests)?, configuration)?) {
        return Err(EngineError::new(
            ErrorCode::StaleManifest,
            "the manifest was analyzed from other rustdoc JSON or another configuration; run analyze first",
        ));
    }
    let renderer = render::Renderer::new(&krate);
    let functions = surface::collect(&krate, &renderer, &implementations);
    let classifier = classifier_for(&krate, configuration, &renderer, &implementations, &functions, &manifest.decisions)?;
    let runtime = configuration.runtime_module.as_deref().unwrap_or("crate::runtime");
    let lowering = facade::Context { renderer: &renderer, classifier: &classifier, runtime, provenance: "", vector_helpers: configuration.vector_helpers };
    let (items, summary) = classified(&functions, &renderer, &lowering, &manifest.decisions);
    if items != manifest.items {
        return Err(EngineError::new(ErrorCode::StaleManifest, "the manifest items differ from a fresh analysis; run analyze first"));
    }
    let generated = manifest::generated(&manifest.decisions);
    let ready: BTreeSet<&str> = items.iter().filter(|item| generates(item, &generated)).map(|item| item.path.as_str()).collect();
    let settled = manifest::settled(&manifest.decisions);
    let pending = items
        .iter()
        .filter(|item| item.status != Status::Excluded && !ready.contains(item.path.as_str()) && !settled.contains(item.signature_hash.as_str()))
        .count();
    // The readiness `analyze` reports, which also counts decisions that name no item.
    if !summary.ready && !request.partial {
        return Err(EngineError::new(
            ErrorCode::NotReady,
            format!(
                "{pending} items are undecided, stale or decided with a kind generation does not support yet, and {} decisions name no item; decide them or request partial generation",
                summary.orphaned_decisions
            ),
        ));
    }
    let selected: Vec<&surface::Function> = functions.iter().filter(|function| ready.contains(function.path.as_str())).collect();
    let crate_name = krate.index.get(&krate.root).and_then(|root| root.name.clone()).unwrap_or_default();
    let header = format!(
        "{GENERATED} {} from `{crate_name}` {} (rustdoc format {}). Do not edit.",
        env!("CARGO_PKG_VERSION"),
        krate.crate_version.as_deref().unwrap_or("(unversioned)"),
        krate.format_version
    );
    let context = facade::Context { renderer: &renderer, classifier: &classifier, runtime, provenance: &header, vector_helpers: configuration.vector_helpers };
    let facade = facade::emit(&selected, &context)
        .map_err(|(path, why)| EngineError::new(ErrorCode::Internal, format!("cannot emit `{path}`: {why}")))?;
    let written = write_if_changed(&rust_module, &facade.source)?;
    Ok(GenerateResult {
        rust_module,
        written,
        emitted: facade.emitted.len(),
        dropped: facade.dropped.into_iter().map(|(path, reason)| Dropped { path, reason }).collect(),
        pending,
    })
}

/// The emitter's verdict on `function`, as decided `rebuilt`, `collect` or neither.
fn facade_verdict(function: &surface::Function, lowering: &facade::Context<'_>, kind: Option<DecisionKind>) -> classify::Verdict {
    match kind {
        Some(DecisionKind::Rebuilt) => facade::rebuilt_verdict(function, lowering),
        Some(DecisionKind::Collect) => facade::collect_verdict(function, lowering),
        _ => facade::verdict(function, lowering),
    }
}

/// The manifest items and summary for the surface, from the emitter's verdicts; a function whose
/// member name another generated function takes is a decision (`name_clash`, see
/// [`facade::clashes`]).
fn classified(
    functions: &[surface::Function],
    renderer: &render::Renderer,
    lowering: &facade::Context<'_>,
    decisions: &[Decision],
) -> (Vec<Item>, Summary) {
    let verdict = |function: &surface::Function, kind| facade_verdict(function, lowering, kind);
    let (items, summary) = manifest::items(functions, renderer, verdict, decisions);
    let generated = manifest::generated(decisions);
    let candidates: Vec<&surface::Function> =
        functions.iter().zip(&items).filter(|(_, item)| generates(item, &generated)).map(|(function, _)| function).collect();
    let clashes = facade::clashes(&candidates, lowering);
    if clashes.is_empty() {
        return (items, summary);
    }
    let settled = |function: &surface::Function, kind| match clashes.get(&function.path) {
        Some(why) => classify::Verdict { class: Class::Decision, reasons: vec![classify::Reason::name_clash(why.clone())] },
        None => verdict(function, kind),
    };
    manifest::items(functions, renderer, settled, decisions)
}

/// Whether `item` is generated: automatic and ready, or decided `rebuilt` or `collect` and lowered.
fn generates(item: &Item, generated: &HashMap<&str, DecisionKind>) -> bool {
    item.class == Class::Automatic && (item.status == Status::Ready || generated.contains_key(item.signature_hash.as_str()))
}

/// How a generated file begins, after `//! `; `generate` replaces only a file that begins so.
const GENERATED: &str = "Generated by interoptopus-rustdoc-gen";

/// `worktree` joined with `folder`, which must be relative and stay inside it, also through links:
/// its deepest existing folder must resolve inside the worktree.
fn contained(worktree: &Path, folder: &Path) -> Result<PathBuf, EngineError> {
    let outside = || {
        EngineError::new(ErrorCode::InvalidRequest, format!("the output folder `{}` must be relative and stay inside the worktree", folder.display()))
    };
    let inside = folder.components().all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
        && folder.components().any(|component| matches!(component, Component::Normal(_)));
    if !inside {
        return Err(outside());
    }
    let joined = worktree.join(folder);
    if let (Ok(root), Some(existing)) = (fs::canonicalize(worktree), joined.ancestors().find(|dir| dir.exists())) {
        let resolved = fs::canonicalize(existing).map_err(|e| EngineError::new(ErrorCode::Io, format!("{}: {e}", existing.display())))?;
        if !resolved.starts_with(&root) {
            return Err(outside());
        }
    }
    Ok(joined)
}

fn classifier_for<'a>(
    krate: &Crate,
    configuration: &'a Configuration,
    renderer: &'a render::Renderer,
    implementations: &'a classify::Implementations,
    functions: &[surface::Function],
    decisions: &[Decision],
) -> Result<classify::Classifier<'a>, EngineError> {
    let mut classifier = classify::Classifier::new(renderer, &type_map(krate, configuration), &configuration.exclude_paths, implementations);
    classifier.collected_paths = decisions.iter().filter(|d| d.kind == DecisionKind::Collect).map(|d| d.path.clone()).collect();
    classifier.validate().map_err(|why| EngineError::new(ErrorCode::InvalidRequest, why))?;
    facade::infer_services(&mut classifier, renderer, functions, decisions);
    facade::scoped::infer(&mut classifier, renderer, functions, decisions);
    facade::infer_platform_visits(&mut classifier, renderer, functions, decisions);
    facade::scoped::infer_views(&mut classifier, renderer, functions, decisions);
    facade::infer_reader_visits(&mut classifier, renderer, functions, decisions);
    facade::terminal::infer(&mut classifier, renderer, functions, decisions);
    facade::infer_projected_visits(&mut classifier, renderer, functions, decisions);
    facade::infer_from_factories(&mut classifier, renderer, functions, decisions);
    facade::infer_recorders(&mut classifier, renderer, functions, decisions);
    facade::infer_keyed_builder_reads(&mut classifier, renderer, functions, decisions);
    facade::infer_walk_keys(&mut classifier, renderer, functions, decisions);
    facade::terminal::infer_mutable(&mut classifier, renderer, functions, decisions);
    facade::scoped::infer_configured(&mut classifier, renderer, functions, decisions);
    facade::scoped::infer_fields(&mut classifier, renderer, functions, decisions);
    facade::observed::infer(&mut classifier, renderer, functions, decisions);
    Ok(classifier)
}

/// The manifest's type map keyed by canonical paths.
fn type_map(krate: &Crate, configuration: &Configuration) -> BTreeMap<String, Mapping> {
    let aliases = surface::public_to_canonical(krate);
    let canonical = |path: &String| aliases.get(path).cloned().unwrap_or_else(|| path.clone());
    configuration
        .type_map
        .iter()
        .map(|(path, mapping)| {
            let mapping = match mapping {
                Mapping::Keyed(keyed) => Mapping::Keyed(classify::Keyed {
                    handle: canonical(&keyed.handle),
                    key: keyed.key.as_ref().map(canonical),
                    name: path.clone(),
                    ..keyed.clone()
                }),
                other => other.clone(),
            };
            (canonical(path), mapping)
        })
        .collect()
}

/// The trait implementations and mirror definitions of the root crate and of the dependency
/// crates' JSON, with a digest of each dependency's JSON for provenance.
fn dependencies(krate: &Crate, dependency_json: &[PathBuf]) -> Result<(classify::Implementations, Vec<String>), EngineError> {
    let mut implementations = classify::Implementations::default();
    implementations.add_root(krate);
    let mut digests = Vec::with_capacity(dependency_json.len());
    for path in dependency_json {
        let text = fs::read_to_string(path).map_err(|e| EngineError::new(ErrorCode::Io, format!("cannot read {}: {e}", path.display())))?;
        implementations.add(&load_crate(&text)?);
        digests.push(json_digest(&text)?);
    }
    implementations.finish();
    Ok((implementations, digests))
}

/// The provenance sources: the digests of the root crate's JSON and of each dependency's.
fn sources(json: &str, digests: &[String]) -> Result<Vec<String>, EngineError> {
    Ok(std::iter::once(json_digest(json)?).chain(digests.iter().cloned()).collect())
}

/// A digest of rustdoc JSON without the paths of the dependencies' build output, which rustdoc
/// records under `external_crates` and which differ between checkouts and caches.
fn json_digest(json: &str) -> Result<String, EngineError> {
    let mut value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| EngineError::new(ErrorCode::InvalidRequest, format!("not rustdoc JSON: {e}")))?;
    if let Some(crates) = value.get_mut("external_crates").and_then(serde_json::Value::as_object_mut) {
        for external in crates.values_mut().filter_map(serde_json::Value::as_object_mut) {
            external.remove("path");
        }
    }
    let text = serde_json::to_vec(&value).map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string()))?;
    let mut digest = hash::Fnv::new();
    digest.field(&text);
    Ok(digest.hex())
}

/// Replaces `path` with `text` through a temporary file, unless it already holds exactly that; a
/// file the engine did not generate is left alone.
fn write_if_changed(path: &Path, text: &str) -> Result<bool, EngineError> {
    match fs::read(path) {
        Ok(existing) if existing == text.as_bytes() => return Ok(false),
        Ok(existing) if !existing.starts_with(format!("//! {GENERATED} ").as_bytes()) => {
            return Err(EngineError::new(
                ErrorCode::InvalidRequest,
                format!("{} was not generated by interoptopus-rustdoc-gen; move it or choose another `rust_output` folder", path.display()),
            ));
        }
        _ => {}
    }
    let io = |e: std::io::Error| EngineError::new(ErrorCode::Io, format!("cannot write {}: {e}", path.display()));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(io)?;
    }
    let temporary = path.with_extension("rs.tmp");
    fs::write(&temporary, text).map_err(io)?;
    fs::rename(&temporary, path).map_err(io)?;
    Ok(true)
}

/// Parses rustdoc JSON after checking that its format version is the one this engine reads.
pub fn load_crate(json: &str) -> Result<Crate, EngineError> {
    #[derive(Deserialize)]
    struct FormatProbe {
        format_version: u32,
    }

    let probe: FormatProbe =
        serde_json::from_str(json).map_err(|e| EngineError::new(ErrorCode::InvalidRequest, format!("not rustdoc JSON: {e}")))?;
    if probe.format_version != FORMAT_VERSION {
        return Err(EngineError::new(
            ErrorCode::UnsupportedFormat,
            format!("rustdoc JSON format {} is not supported, this engine reads format {FORMAT_VERSION}", probe.format_version),
        ));
    }
    serde_json::from_str(json).map_err(|e| EngineError::new(ErrorCode::InvalidRequest, format!("invalid rustdoc JSON: {e}")))
}

#[cfg(test)]
mod differential;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_commands() {
        assert_eq!("analyze".parse::<Command>().unwrap(), Command::Analyze);
        assert_eq!("extract".parse::<Command>().unwrap(), Command::Extract);
        assert_eq!("generate".parse::<Command>().unwrap(), Command::Generate);
    }

    #[test]
    fn rejects_unknown_command() {
        let error = "publish".parse::<Command>().unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn extract_rejects_malformed_request() {
        let response = run(Command::Extract, r#"{"workspace_manifest": "Cargo.toml"}"#);
        assert_eq!(response.error.map(|error| error.code), Some(ErrorCode::InvalidRequest));
    }

    #[test]
    fn generate_rejects_malformed_request() {
        let response = run(Command::Generate, "{}");
        assert!(!response.is_success());
        assert_eq!(response.error.map(|error| error.code), Some(ErrorCode::InvalidRequest));
    }

    #[test]
    fn output_folders_must_stay_inside_the_worktree() {
        let worktree = Path::new("worktree");
        assert_eq!(contained(worktree, Path::new("facade/src/generated")).unwrap(), worktree.join("facade/src/generated"));
        for escaping in ["../outside", "facade/../../outside", "", ".", "/absolute"] {
            assert_eq!(contained(worktree, Path::new(escaping)).unwrap_err().code, ErrorCode::InvalidRequest, "{escaping}");
        }
    }

    #[test]
    fn generation_replaces_only_files_it_generated() {
        let dir = tempfile::tempdir().expect("temporary directory can be created");
        let module = dir.path().join("mod.rs");
        let generated = format!("//! {GENERATED} 0.0.0 from `demo`. Do not edit.\n");
        assert!(write_if_changed(&module, &generated).expect("a new file is written"));
        assert!(!write_if_changed(&module, &generated).expect("an unchanged file is left alone"));
        assert!(write_if_changed(&module, &format!("{generated}// more\n")).expect("a generated file is replaced"));
        fs::write(&module, "pub mod hand_written;\n").expect("a hand-written file can be written");
        assert_eq!(write_if_changed(&module, &generated).unwrap_err().code, ErrorCode::InvalidRequest, "a hand-written file is left alone");
        assert_eq!(contained(dir.path(), Path::new("facade/src")).expect("a folder inside resolves"), dir.path().join("facade/src"));
    }

    #[test]
    fn provenance_follows_the_rustdoc_json_and_the_configuration() {
        let configuration = Configuration::default();
        let first = Provenance::of(&["{}"], &configuration).unwrap();
        assert_eq!(first, Provenance::of(&["{}"], &configuration).unwrap());
        assert_ne!(first.rustdoc_json, Provenance::of(&["{ }"], &configuration).unwrap().rustdoc_json);
        assert_ne!(first.rustdoc_json, Provenance::of(&["{}", "dependency"], &configuration).unwrap().rustdoc_json);
        let moved = Configuration { runtime_module: Some("crate::other".to_owned()), ..Configuration::default() };
        assert_ne!(first.configuration, Provenance::of(&["{}"], &moved).unwrap().configuration);
    }

    #[test]
    fn analyze_rejects_malformed_request() {
        let response = run(Command::Analyze, r#"{"unexpected": true}"#);
        assert_eq!(response.error.map(|error| error.code), Some(ErrorCode::InvalidRequest));
    }

    #[test]
    fn analyze_reports_missing_file_as_io_error() {
        let response = run(Command::Analyze, r#"{"rustdoc_json": "this/file/does/not/exist.json"}"#);
        assert_eq!(response.error.map(|error| error.code), Some(ErrorCode::Io));
    }

    #[test]
    fn provenance_leaves_out_where_dependencies_were_built() {
        let documented = |crate_name: &str, rmeta: &str| {
            let rmeta = serde_json::to_string(rmeta).unwrap();
            format!(r#"{{"root":0,"external_crates":{{"1":{{"name":"{crate_name}","html_root_url":null,"path":{rmeta}}}}},"format_version":60}}"#)
        };
        let here = json_digest(&documented("dep", r"C:\cache\target-1\debug\deps\libdep-1.rmeta")).unwrap();
        assert_eq!(here, json_digest(&documented("dep", r"D:\other\target-2\debug\deps\libdep-2.rmeta")).unwrap(), "another checkout's build output");
        assert_ne!(here, json_digest(&documented("other", r"C:\cache\target-1\debug\deps\libdep-1.rmeta")).unwrap(), "the crates themselves count");
    }

    #[test]
    fn rejects_other_format_versions() {
        let error = load_crate(r#"{"format_version": 1}"#).unwrap_err();
        assert_eq!(error.code, ErrorCode::UnsupportedFormat);
    }

    #[test]
    #[ignore = "runs cargo doc with the pinned nightly toolchain"]
    fn analyze_classifies_a_workspace_and_rewrites_the_manifest_deterministically() {
        let dir = tempfile::tempdir().expect("temporary directory can be created");
        let root = dir.path();
        let files = [
            ("Cargo.toml", "[workspace]\nmembers = [\"demo\"]\nresolver = \"3\"\n"),
            ("demo/Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
            ("demo/src/lib.rs", DEMO),
        ];
        for (relative, content) in files {
            let path = root.join(relative);
            fs::create_dir_all(path.parent().expect("files have a parent")).expect("directories can be created");
            fs::write(path, content).expect("files can be written");
        }
        let lock = std::process::Command::new("cargo")
            .args(["+nightly-2026-07-18", "generate-lockfile", "--offline", "--manifest-path"])
            .arg(root.join("Cargo.toml"))
            .status()
            .expect("cargo runs");
        assert!(lock.success());
        let extracted = extract(&ExtractRequest {
            workspace_manifest: root.join("Cargo.toml"),
            root_crate: "demo".to_owned(),
            crate_prefix: "demo".to_owned(),
            features: Vec::new(),
            toolchain: "nightly-2026-07-18".to_owned(),
            cache_dir: root.join("cache"),
        })
        .expect("the workspace is documented");
        let manifest_path = root.join("manifest.json");
        fs::write(&manifest_path, r#"{"configuration": {"type_map": {"demo::Repo": "handle"}, "exclude_paths": ["demo::schema"]}}"#)
            .expect("the manifest can be written");
        let request =
            AnalyzeRequest { rustdoc_json: extracted.crates[0].json.clone(), manifest: Some(manifest_path.clone()), dependency_json: Vec::new(), probe: None };

        let first = analyze(&request).expect("the surface is analyzed");
        assert!(first.manifest_updated);
        assert_eq!((first.public_methods, first.public_free_functions), (41, 2));
        let manifest = Manifest::read(&manifest_path).expect("the manifest reads back");
        let state = |path: &str| manifest.items.iter().find(|item| item.path == path).map(|item| (item.class, item.status));
        assert_eq!(state("demo::Repo::name"), Some((Class::Automatic, Status::Ready)));
        assert_eq!(state("demo::open"), Some((Class::Automatic, Status::Ready)), "public type-map names reach canonical paths");
        assert_eq!(state("demo::version"), Some((Class::Automatic, Status::Ready)), "a function re-exported from a private module");
        let mirrored = ["demo::Repo::mode", "demo::Repo::set_mode", "demo::Repo::last_event", "demo::Repo::stats", "demo::Repo::set_stats", "demo::Repo::label"];
        for mirrored in mirrored {
            assert_eq!(state(mirrored), Some((Class::Automatic, Status::Ready)), "{mirrored} crosses through mirrors");
        }
        assert_eq!(state("demo::Repo::history"), Some((Class::Automatic, Status::Ready)), "a Vec crosses as its items");
        assert_eq!(state("demo::Repo::branches"), Some((Class::Decision, Status::Unresolved)), "an iterator waits for a `collect` decision");
        assert_eq!(state("demo::Repo::rename"), Some((Class::Automatic, Status::Ready)), "the holder keeps what `&mut self` changes");
        assert_eq!(state("demo::Repo::reload"), Some((Class::Automatic, Status::Ready)), "returning itself, it returns nothing");
        assert_eq!(state("demo::Repo::find"), Some((Class::Decision, Status::Unresolved)));
        assert_eq!(state("demo::Item::id"), Some((Class::Decision, Status::Unresolved)));
        assert_eq!(state("demo::Repo::old"), Some((Class::Excluded, Status::Excluded)));
        assert_eq!(state("demo::schema::Key::name"), Some((Class::Excluded, Status::Excluded)));

        let second = analyze(&request).expect("the surface is analyzed again");
        assert!(!second.manifest_updated, "an unchanged surface leaves the manifest alone");
        assert_eq!(second.summary, first.summary);
    }

    const DEMO: &str = r#"
mod inner {
    #[derive(Clone)]
    pub struct Repo;

    impl Repo {
        pub fn name(&self) -> String {
            String::new()
        }

        pub fn rename(&mut self, name: impl AsRef<str>) {
            let _ = name.as_ref();
        }

        pub fn reload(&mut self) -> std::io::Result<&mut Self> {
            Ok(self)
        }

        pub fn find(&self, id: u32) -> Option<crate::Item<'_>> {
            (id != 0).then_some(crate::Item { id, repo: self, observed: crate::Bits(id) })
        }

        pub fn mode(&self) -> crate::mode::Mode {
            crate::mode::Mode::Read
        }

        pub fn set_mode(&self, mode: crate::mode::Mode) {
            let _ = mode;
        }

        pub fn last_event(&self) -> Option<crate::Event> {
            None
        }

        pub fn stats(&self) -> crate::stats::Stats {
            crate::stats::Stats { count: 0, name: String::new(), mode: crate::mode::Mode::Read, note: None, fallback: None }
        }

        pub fn set_stats(&self, stats: crate::stats::Stats) {
            let _ = stats;
        }

        pub fn label(&self) -> crate::Label<'_> {
            crate::Label { text: "", data: &[] }
        }

        pub fn display_name(&self) -> crate::Name {
            crate::Name(String::new())
        }

        pub fn set_display_name(&self, name: crate::Name) {
            let _ = name;
        }

        pub fn reopen(&self) -> std::io::Result<Repo> {
            Ok(Repo)
        }

        pub fn config(&self) -> crate::Config<'_> {
            thread_local! { static NEXT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
            let serial = NEXT.get();
            NEXT.set(serial + 1);
            crate::Config { repo: self, serial }
        }

        pub fn count_names(&self, names: impl IntoIterator<Item = impl AsRef<str>>) -> usize {
            names.into_iter().count()
        }

        pub fn upstream(&self) -> Option<std::io::Result<String>> {
            None
        }

        pub fn retarget(&self, target: crate::Target) {
            let _ = target;
        }

        pub fn branches(&self) -> impl Iterator<Item = String> {
            std::iter::once(String::from("main"))
        }

        pub fn history(&self) -> Vec<crate::stats::Stats> {
            Vec::new()
        }

        pub fn entry(&self) -> crate::Entry<'_> {
            crate::Entry { name: String::new(), bits: crate::Bits(0o100644), repo: self }
        }

        pub fn mode_bits(&self) -> crate::Bits {
            crate::Bits(0o40000)
        }

        pub fn count_bits(&self, bits: &[crate::Bits]) -> usize {
            bits.len()
        }

        pub fn count_paths(&self, paths: &[&std::path::Path]) -> usize {
            paths.len()
        }

        pub fn count_patterns(&self, patterns: impl IntoIterator<Item = impl Into<Vec<u8>>>) -> usize {
            patterns.into_iter().count()
        }

        pub fn apply(&self, edits: impl IntoIterator<Item = crate::stats::Stats>) -> usize {
            edits.into_iter().count()
        }

        pub fn listing(&self) -> crate::Listing {
            crate::Listing { entries: Vec::new(), names: Vec::new() }
        }

        pub fn pair(&self) -> (String, u32) {
            (String::new(), 0)
        }

        pub fn pairs(&self) -> Option<Vec<(String, crate::mode::Mode)>> {
            None
        }

        pub fn config_name(&self) -> String {
            String::new()
        }

        #[deprecated]
        pub fn old(&self) {}
    }
}

pub use inner::Repo;

pub mod mode {
    #[derive(Clone, Copy)]
    #[repr(u8)]
    pub enum Mode {
        Read,
        Write = 5,
        Admin(),
    }
}

#[non_exhaustive]
pub enum Event {
    Opened(u32),
    Renamed { from: String, to: String },
    Closed,
}

pub mod stats {
    pub type Count = u32;

    pub struct Stats {
        pub count: Count,
        pub name: String,
        pub mode: crate::mode::Mode,
        pub note: Option<String>,
        pub fallback: Option<crate::mode::Mode>,
    }
}

pub struct Label<'a> {
    pub text: &'a str,
    pub data: &'a [u8],
}

#[derive(Clone, Copy)]
pub struct Bits(pub u32);

pub struct Entry<'a> {
    pub name: String,
    pub bits: Bits,
    pub repo: &'a Repo,
}

impl<'r> Entry<'r> {
    pub fn measured(number: u32, repo: &'r Repo) -> Result<Self, std::io::Error> {
        if number == 0 { return Err(std::io::Error::other("zero")); }
        Ok(Self { name: format!("reading-{number}"), bits: Bits(number), repo })
    }
    pub fn opaque_error(_: &'r Repo) -> Result<Self, Bits> { Err(Bits(1)) }
    pub fn two_repos(repo: &'r Repo, _: &'r Repo) -> Result<Self, std::io::Error> { Self::measured(1, repo) }
    pub fn static_input(repo: &'static Repo) -> Result<Self, std::io::Error> { Self::measured(1, repo) }
    pub fn bounded(repo: &'r Repo) -> Result<Self, std::io::Error> where 'r: 'static { Self::measured(1, repo) }
}
impl Entry<'static> {
    pub fn static_impl(_: &Repo) -> Result<Self, std::io::Error> { Err(std::io::Error::other("specialized")) }
}

pub struct Listing {
    pub entries: Vec<stats::Stats>,
    pub names: Vec<String>,
}

pub struct Name(String);

impl std::str::FromStr for Name {
    type Err = std::convert::Infallible;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ok(Self(text.to_owned()))
    }
}

impl std::fmt::Display for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub enum Target {
    Named(Name),
    File(std::path::PathBuf),
    Detached { depth: u32 },
    Any,
}

pub struct Config<'a> {
    repo: &'a Repo,
    serial: u32,
}

impl Config<'_> {
    pub fn depth(&self) -> u32 {
        let _ = (self.repo, self.serial);
        1
    }

    pub fn reopen(&self) -> std::io::Result<Repo> {
        let _ = self.repo;
        Ok(Repo)
    }

    pub fn refresh(&mut self) -> u32 {
        let _ = self.repo;
        2
    }

    pub fn name(&self) -> String {
        let _ = self.repo;
        String::new()
    }
}

mod util {
    pub fn version() -> u32 {
        1
    }
}

pub use util::version;

#[derive(Clone, Copy)]
pub struct Item<'a> {
    id: u32,
    repo: &'a Repo,
    observed: Bits,
}

impl Item<'_> {
    pub fn id(&self) -> u32 {
        self.id
    }
}

pub mod schema {
    pub struct Key(pub(crate) Vec<u8>);

    impl AsRef<[u8]> for Key {
        fn as_ref(&self) -> &[u8] { &self.0 }
    }

    impl Key {
        pub fn name(&self) -> &'static str {
            "key"
        }
    }
}

pub fn open(path: impl AsRef<std::path::Path>) -> Result<Repo, std::io::Error> {
    let _ = path.as_ref();
    Ok(Repo)
}
"#;

    const OWNED_DEMO: &str = r#"
#[derive(Clone, Copy)]
pub struct FlagView<'a>(&'a bool, &'a std::cell::Cell<SampleIndex>, &'a std::cell::Cell<Option<SampleIndex>>);
#[derive(Clone, Copy)]
pub struct SampleIndex(u16);
impl From<SampleIndex> for usize { fn from(value: SampleIndex) -> Self { usize::from(value.0) } }
impl<'a> FlagView<'a> {
    pub fn enabled(self) -> &'a bool { self.0 }
    pub fn index(self) -> &'a std::cell::Cell<SampleIndex> { self.1 }
    pub fn optional_index(self) -> &'a std::cell::Cell<Option<SampleIndex>> { self.2 }
}
#[derive(Clone, Copy)]
pub enum SampleEvent<'a> { Flag(FlagView<'a>), Reading(&'a gauges::Reading), Backup(&'a Backup), Window(&'a WindowSummary<'a>), Empty }
impl<'a> SampleEvent<'a> {
    pub fn has_flag(self) -> bool { matches!(self, Self::Flag(_)) }
    pub fn as_reading(self) -> Option<&'a gauges::Reading> {
        match self { Self::Reading(reading) => Some(reading), _ => None }
    }
}
pub fn observe_samples(text: &str, readings: bool, mut callback: impl for<'a> FnMut(&'static str, SampleEvent<'a>)) {
    let flag = !text.is_empty();
    callback("empty", SampleEvent::Empty);
    let idx = std::cell::Cell::new(SampleIndex(19));
    let opt = std::cell::Cell::new(flag.then_some(SampleIndex(0)));
    callback("flag", SampleEvent::Flag(FlagView(&flag, &idx, &opt)));
    let reading = gauges::Reading { value: if flag { -7 } else { 0 }, bytes: vec![3], note: None };
    if readings { callback("reading", SampleEvent::Reading(&reading)); }
    let backup = Backup {
        items: if flag { vec![1, 2] } else { Vec::new() },
        markers: flag.then(|| text.encode_utf16().skip(1).collect()),
        batches: flag.then(|| if text.len() == 1 { vec![] } else { vec![vec![], vec![3, 1]] }),
        _marker: Default::default(),
    };
    callback("backup", SampleEvent::Backup(&backup));
    let summary = Window(text.as_bytes()).locate();
    callback("window", SampleEvent::Window(&summary));
}
pub trait BackupVisitor<'a>: Sized {
    fn seen(&mut self, _event: SampleEvent<'a>) {}
    fn repeat(&mut self, event: SampleEvent<'a>) { self.seen(event); self.seen(event); }
}
pub fn inspect_backup<'a, V: BackupVisitor<'a>>(visitor: &mut V, backup: &'a Backup) {
    for _ in &backup.items { visitor.repeat(SampleEvent::Backup(backup)); }
}
#[allow(clippy::ptr_arg)]
pub fn inspect_items<'visit, V: BackupVisitor<'visit>>(visitor: &mut V, items: &Vec<u32>) {
    for _ in items { visitor.repeat(SampleEvent::Empty); }
}
#[allow(clippy::ptr_arg)]
pub fn inspect_bytes<'visit, V: BackupVisitor<'visit>>(visitor: &mut V, bytes: &Vec<u8>) {
    for _ in bytes { visitor.repeat(SampleEvent::Empty); }
}
#[allow(clippy::ptr_arg)]
pub fn inspect_markers<'visit, V: BackupVisitor<'visit>>(visitor: &mut V, markers: &Vec<u16>) {
    for _ in markers { visitor.repeat(SampleEvent::Empty); }
}
#[allow(clippy::ptr_arg)]
pub fn inspect_batch<'visit, V: BackupVisitor<'visit>>(visitor: &mut V, batch: &Vec<i16>) {
    for _ in batch { visitor.repeat(SampleEvent::Empty); }
}
pub fn echo_scalar(value: char) -> char { value }
pub fn first_scalar(values: &[char], fallback: Option<char>) -> Option<char> { values.first().copied().or(fallback) }

#[derive(Clone)]
pub struct SampleCounter(std::cell::Cell<i32>);

pub fn seeded_counter(seed: i32) -> SampleCounter { SampleCounter(std::cell::Cell::new(seed)) }
pub fn checked_counter(seed: i32) -> std::io::Result<Option<SampleCounter>> {
    match seed { -2 => Err(std::io::Error::other("invalid seed")), -1 => Ok(None), _ => Ok(Some(seeded_counter(seed))) }
}
impl SampleCounter {
    pub fn doubled(self) -> Self { self.0.set(self.0.get().wrapping_mul(2)); self }
    pub fn reversed(self) -> Self { self.0.set(self.0.get().wrapping_neg()); self }
    pub fn counter_read(&self) -> i32 { self.0.get() }
    pub fn count_forward(&self, amount: i32) -> std::io::Result<i32> {
        self.0.set(self.0.get().wrapping_add(amount));
        if amount < 0 { Err(std::io::Error::other("negative adjustment")) } else { Ok(self.0.get()) }
    }
    pub fn sample_label<'a>(&self, offsets: &[u32], mode: Option<mode::Mode>, bytes: &'a [u8]) -> std::io::Result<Option<Label<'a>>> {
        let [offset] = offsets else { return Err(std::io::Error::other("expected one offset")) };
        let data = bytes.get(*offset as usize..).ok_or_else(|| std::io::Error::other("invalid offset"))?;
        Ok(mode.map(|mode| Label { text: match mode {
            mode::Mode::Read if self.0.get() == 8 => "eight", mode::Mode::Read => "other",
            mode::Mode::Write => "write", mode::Mode::Admin() => "admin",
        }, data }))
    }
    pub fn sample_pair(&self) -> (i32, mode::Mode) { (self.0.get(), mode::Mode::Read) }
    pub fn counter_with_options(&self, _: &builder::Options) -> i32 { self.0.get() }
    pub fn counter_bytes(&self) -> impl Iterator<Item = Vec<u8>> { std::iter::once(self.0.get().to_le_bytes().to_vec()) }
    pub fn borrowed_counter(&self) -> &Self { self }
}
// Preserve an existing service method whose name collides with a factory/builder pair.
impl Repo { pub fn seeded_counter_reversed_scoped(&self) -> i32 { 99 } }

impl Item<'_> {
    pub fn sample(&self, slot: bool) -> Option<&Bits> { slot.then_some(&self.observed) }
    pub fn default_sample(&self) -> Option<&Bits> { Some(&self.observed) }

    pub fn with_sample<V, E>(mut self, slot: V) -> std::io::Result<Self>
    where V: TryInto<Bits, Error = E>, Bits: From<E> {
        let v = slot.try_into().map_err(|e| { let _ = Bits::from(e); std::io::Error::other("invalid sample") })?;
        if v.0 == 0 { return Err(std::io::Error::other("zero sample")); }
        self.observed = Bits(self.observed.0.wrapping_add(v.0));
        Ok(self)
    }

    pub fn scale_sample(mut self, item_key: Bits) -> std::io::Result<Self> {
        if item_key.0 == 0 { return Err(std::io::Error::other("zero multiplier")); }
        self.observed = Bits(self.observed.0.wrapping_mul(item_key.0));
        Ok(self)
    }

    pub fn restricted_sample<V, E>(self, value: V) -> std::io::Result<Self>
    where V: TryInto<Bits, Error = E>, Name: From<E> {
        self.scale_sample(value.try_into().map_err(|e| { let _ = Name::from(e); std::io::Error::other("invalid") })?)
    }

    pub fn reserved_sample(self, value: Bits) -> std::io::Result<Self> { self.scale_sample(value) }
    pub fn optional_sample(self, value: Bits) -> std::io::Result<Option<Self>> { self.scale_sample(value).map(Some) }
}
impl Item<'static> {
    pub fn permanent_sample<V, E>(self, value: V) -> std::io::Result<Self>
    where V: TryInto<Bits, Error = E>, Bits: From<E> { self.with_sample(value) }
}
impl Repo { pub fn item_reserved_sample_then_sample(&self) -> u32 { 83 } }

pub trait SurveySink { fn observe(&mut self, value: String); }
pub trait OtherSink {}
pub struct Journal {
    pub rows: Vec<String>,
    marker: std::rc::Rc<()>,
}
impl Default for Journal {
    fn default() -> Self { Self { rows: vec!["header".into()], marker: std::rc::Rc::new(()) } }
}
impl Journal {
    #[allow(dead_code)]
    fn default() -> Self { panic!("the binding must call the standard trait") }
}
thread_local! { static SURVEY_DROP_SIZE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
impl Drop for Journal {
    fn drop(&mut self) { let _ = &self.marker; SURVEY_DROP_SIZE.set(self.rows.len()); }
}
impl SurveySink for Journal { fn observe(&mut self, value: String) { self.rows.push(value); } }
impl OtherSink for Journal {}
#[derive(Default)]
pub struct Backup { pub items: Vec<u32>, pub markers: Option<Vec<u16>>, pub batches: Option<Vec<Vec<i16>>>, _marker: std::rc::Rc<()> }
impl Backup {
    pub fn item_count(&self) -> usize { self.items.len() }
}
impl OtherSink for Backup {}

pub struct Survey<'item, 'repo> { item: &'item Item<'repo> }
impl<'r> Item<'r> {
    pub fn survey(&self) -> Survey<'_, 'r> { Survey { item: self } }
}
impl Survey<'_, '_> {
    fn run(&self, sink: &mut impl SurveySink, reverse: bool) -> std::io::Result<()> {
        for i in 1..self.item.id.min(5) {
            let n = if reverse { self.item.id - i } else { i };
            sink.observe(format!("étape-{n}"));
            if self.item.id == 2 { return Err(std::io::Error::other("partial survey")); }
        }
        Ok(())
    }
    pub fn forward<V: SurveySink>(&self, sink: &mut V) -> std::io::Result<()> { self.run(sink, false) }
    pub fn reverse<V>(&self, sink: &mut V) -> std::io::Result<()> where V: SurveySink { self.run(sink, true) }
    pub fn reserved<V: SurveySink>(&self, sink: &mut V) -> std::io::Result<()> { self.run(sink, true) }
    pub fn ambiguous<V: OtherSink>(&self, _: &mut V) -> std::io::Result<()> { Ok(()) }
    pub fn permanent<V: SurveySink>(&self, _: &'static mut V) -> std::io::Result<()> { Ok(()) }
}
impl Repo {
    pub fn item_survey_reserved_with_journal(&self) -> u32 { 93 }
    pub fn survey_drop_size(&self) -> usize { SURVEY_DROP_SIZE.get() }
}

impl From<std::convert::Infallible> for Bits {
    fn from(never: std::convert::Infallible) -> Self { match never {} }
}

pub struct TicketDraft(std::rc::Rc<u32>);
thread_local! { static DRAFT_COUNTS: std::cell::Cell<(u32,u32,u32)> = const { std::cell::Cell::new((0,0,0)) }; }
impl Drop for TicketDraft {
    fn drop(&mut self) {
        let (last, moved, dropped) = DRAFT_COUNTS.get();
        DRAFT_COUNTS.set((last, moved, dropped + 1));
    }
}
impl From<TicketDraft> for Repo {
    fn from(draft: TicketDraft) -> Self {
        let (_, moved, dropped) = DRAFT_COUNTS.get();
        DRAFT_COUNTS.set((*draft.0, moved + 1, dropped));
        Repo
    }
}
impl From<TicketDraft> for Bits {
    fn from(draft: TicketDraft) -> Self { Self(*draft.0) }
}
pub fn prepare_draft(value: u32) -> std::io::Result<TicketDraft> {
    let draft = TicketDraft(std::rc::Rc::new(value));
    if value == 0 { Err(std::io::Error::other("empty draft")) } else { Ok(draft) }
}
impl TicketDraft {
    pub fn build<V,E>(value: V, path: impl AsRef<std::path::Path>, options: builder::Options) -> std::io::Result<Self>
    where V: TryInto<Bits,Error=E>, Bits: From<E> {
        let value = value.try_into().map_err(|e| { let _ = Bits::from(e); std::io::Error::other("invalid value") })?;
        if path.as_ref().as_os_str().is_empty() { return Err(std::io::Error::other("empty path")); }
        prepare_draft(value.0 + u32::from(options.value()))
    }
}
pub fn reserved_draft(value: u32) -> std::io::Result<TicketDraft> { prepare_draft(value) }
pub fn borrowed_draft(draft: &TicketDraft) -> std::io::Result<&TicketDraft> { Ok(draft) }
pub fn restricted_draft<V,E>(value: V) -> std::io::Result<TicketDraft>
where V: TryInto<Bits,Error=E>, Name: From<E> {
    prepare_draft(value.try_into().map_err(|e| { let _ = Name::from(e); std::io::Error::other("invalid value") })?.0)
}
impl Repo {
    pub fn reserved_draft_into_repo(&self) -> u32 { 71 }
    pub fn draft_trace(&self) -> String {
        let (last, moved, dropped) = DRAFT_COUNTS.get();
        format!("{last}/{moved}/{dropped}")
    }
}

pub struct Window<'a>(&'a [u8]);
pub struct WindowSummary<'a> { pub view: Window<'a>, pub flag: bool, pub data: Vec<u8>, pub borrowed: &'a [u8], pub listing: AttachedListing<'a> }
impl<I: std::slice::SliceIndex<[stats::Stats]>> std::ops::Index<I> for Listing {
    type Output = I::Output;
    fn index(&self, i: I) -> &Self::Output { &self.entries[i] }
}
impl std::ops::Index<std::ops::RangeFull> for Window<'_> {
    type Output = [u8];
    fn index(&self, _: std::ops::RangeFull) -> &[u8] { self.0 }
}
impl std::ops::Index<std::ops::RangeFull> for Name {
    type Output = str;
    fn index(&self, _: std::ops::RangeFull) -> &str { &self.0 }
}
impl<I: std::slice::SliceIndex<[u8]> + std::fmt::Display> std::ops::Index<I> for schema::Key {
    type Output = I::Output;
    fn index(&self, i: I) -> &Self::Output { &self.0[i] }
}
impl std::ops::Index<std::ops::RangeFull> for Slots<u8> {
    type Output = [u8];
    fn index(&self, _: std::ops::RangeFull) -> &[u8] { std::slice::from_ref(&self.left) }
}
impl<'a> Window<'a> {
    pub fn from_workspace(input: &'a [u8], _: &'a Journal, _: Backup) -> Self { Self(input) }
    pub fn fixed_workspace(input: &'a [u8], _: &'static Journal) -> Self { Self(input) }
    pub fn has_marker(&self) -> bool { self.0.contains(&7) }
    pub fn permanent_marker(&'static self) -> bool { self.has_marker() }
    pub fn locate(self) -> WindowSummary<'a> {
        let entries = self.0.iter().filter(|&&b| b != 0).map(|_| Repo.stats()).collect();
        let listing = AttachedListing { host: &Repo, contents: Listing { entries, names: vec!["sample-0".into()] } };
        WindowSummary { flag: self.0.first() == Some(&7), data: self.0.to_vec(), borrowed: self.0, view: self, listing }
    }
}
impl<'a> From<Window<'a>> for schema::Key {
    fn from(value: Window<'a>) -> Self { Self(value.0.iter().rev().copied().collect()) }
}
impl From<Window<'_>> for Name {
    fn from(value: Window<'_>) -> Self { Self(value.0.len().to_string()) }
}
impl From<Window<'static>> for Bits {
    fn from(_: Window<'static>) -> Self { Self(0) }
}
impl Repo {
    pub fn window_pair<'a>(&self, bytes: &'a [u8], mode: u8) -> std::io::Result<Option<(&'a [u8], Window<'a>)>> {
        match mode { 0 => Ok(None), 1 => Ok(Some((bytes, Window(bytes)))), _ => Err(std::io::Error::other("invalid mode")) }
    }
    pub fn window(&self) -> Window<'static> { Window(&[0, 255, 128]) }
}
pub fn take_window(_: Window<'_>) {}
pub fn borrowed_window<'a>(value: &'a Window<'a>) -> &'a Window<'a> { value }
pub fn typed_window<T>() -> Window<'static> { Window(&[]) }
pub fn permanent_window(_: TextRef<'static>) -> Window<'static> { Window(&[]) }

pub mod builder {
    pub fn open(_: &(impl crate::Octets + ?Sized)) -> crate::Repo { crate::Repo }
    pub fn repo() -> &'static crate::Repo { &crate::Repo }

    pub type Rule = for<'input> fn(&'input u32) -> bool;
    pub fn keeps_even(value: &u32) -> bool { value.is_multiple_of(2) }
    pub fn keeps_odd(value: &u32) -> bool { !value.is_multiple_of(2) }
    pub fn static_rule(_: &'static u32) -> bool { true }
    pub extern "C" fn foreign_rule(_: &u32) -> bool { true }
    pub fn zero_rule() -> bool { true }
    pub fn pair_rule(value: &u8, limit: u32) -> bool { u32::from(*value) < limit }

    #[derive(Clone, Default)]
    pub struct Options {
        value: bool,
        rule: Option<Rule>,
    }

    impl Options {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn optional(result: bool) -> Option<Self> { result.then(Self::default) }
        pub fn keep_if(self, retain: bool) -> Option<Self> { retain.then_some(self) }

        pub fn toggle(mut self, value: bool) -> Self {
            self.value = value;
            self
        }

        pub fn value(&self) -> bool {
            self.value
        }

        pub fn revise(&mut self, update: impl FnOnce(Self) -> Self) {
            if self.value { *self = update(std::mem::take(self)); }
        }

        pub fn transform<F>(&mut self, update: F) where F: FnOnce(Options) -> Options {
            *self = update(std::mem::take(self));
        }

        pub fn from_path(mut self, state_: std::path::PathBuf, active: bool) -> Self {
            self.value = active && state_ == std::path::Path::new("go");
            self
        }

        pub fn flipped(mut self) -> Self { self.value = !self.value; self }
        pub fn revise_with_flipped(&self) -> u32 { 83 }
        pub fn choose_rule(mut self, previous: Rule, path: std::path::PathBuf) -> Self {
            if path == std::path::Path::new("go") { self.rule = Some(previous); }
            self
        }
        pub fn choose_rule_with_keeps_odd(&self) -> u32 { 83 }
        pub fn change_rule(&mut self, rule: fn(&u32) -> bool) { self.rule = Some(rule); }
        pub fn accepts(&self, value: u32) -> bool { self.rule.is_none_or(|f| f(&value)) }
        pub fn decide_empty(&mut self, f: fn() -> bool) { self.value = f(); }
        pub fn decide_pair(&mut self, f: fn(&u8, u32) -> bool) { self.value = f(&2, 7); }
        pub fn foreign_pointer(&mut self, _: extern "C" fn(&u32) -> bool) {}
        pub fn inspect_once(&mut self, f: impl FnOnce(&Self) -> bool) { self.value = f(self); }
        pub fn copy_only(&mut self, f: impl FnOnce(Self) -> Self + Copy) { *self = f(std::mem::take(self)); }

        pub fn defaults() -> &'static Self {
            static OPTIONS: std::sync::OnceLock<Options> = std::sync::OnceLock::new();
            OPTIONS.get_or_init(|| Self::new().toggle(true))
        }

        // A factory must call the standard trait even when an inherent method has this name.
        #[allow(clippy::should_implement_trait)]
        pub fn clone(&self) -> &[Self] { std::slice::from_ref(self) }

        pub fn reset(&mut self) {
            self.value = false;
        }

        pub fn enable(&mut self) -> &mut Self {
            self.value = true;
            self
        }

        pub fn same_as(&self, other: &Self) -> bool {
            self.value == other.value
        }

        pub fn into_repo(self) -> std::io::Result<crate::Repo> {
            if self.value {
                Ok(crate::Repo)
            } else {
                Err(std::io::Error::other("not enabled"))
            }
        }
    }
}

pub fn options_enabled(options: &builder::Options) -> bool {
    options.value()
}

pub fn make_options() -> builder::Options {
    builder::Options::new()
}

impl Repo {
    pub fn borrowed_options(&self) -> &builder::Options { builder::Options::defaults() }
    pub fn static_options(&'static self) -> &'static builder::Options { builder::Options::defaults() }
}
pub fn maybe_options(options: &builder::Options, mode: u8) -> std::io::Result<Option<&builder::Options>> {
    match mode { 0 => Ok(None), 1 => Ok(Some(options)), _ => Err(std::io::Error::other("rejected")) }
}
pub fn mutable_options(options: &mut builder::Options) -> &mut builder::Options { options }
pub fn borrowed_settings(settings: &Settings) -> &Settings { settings }
pub fn nested_options() -> Vec<&'static builder::Options> { vec![builder::Options::defaults()] }
pub fn typed_options<T>() -> &'static builder::Options { builder::Options::defaults() }
pub fn permanent_options(_: TextRef<'static>) -> &'static builder::Options { builder::Options::defaults() }
impl PathOptions {
    pub fn static_options(&'static self) -> &'static builder::Options { builder::Options::defaults() }
}

pub fn consume_options(options: builder::Options) -> std::io::Result<Repo> {
    options.into_repo()
}

pub struct PathOptions {
    pub base_path: std::path::PathBuf,
    pub index_output: Option<std::path::PathBuf>,
}

pub fn sum_items(repo: &Item<'_>, holder_repo: Item<'_>) -> u64 {
    u64::from(repo.id()) + u64::from(holder_repo.id())
}

pub fn permanent_item(item: Item<'static>) -> u32 { item.id() }
pub fn bounded_item<'a: 'static>(item: Item<'a>) -> u32 { item.id() }
pub fn typed_item<T: Default>(item: Item<'_>) -> u32 { item.id() }

impl PathOptions {
    pub fn from_item(item: Item<'_>) -> Self {
        Self { base_path: item.id().to_string().into(), index_output: None }
    }

    pub fn temporary() -> Self {
        Self { base_path: "temp".into(), index_output: None }
    }

    pub fn indexed<P: AsRef<std::path::Path>>(directory: P) -> Self {
        let directory = directory.as_ref();
        Self { base_path: directory.to_owned(), index_output: Some(directory.join("index")) }
    }

    pub fn index_or_base<'a>(&'a self, receiver: bool, fallback: &'a Self) -> &'a std::path::Path {
        if receiver { self.index_output.as_deref().unwrap_or(&fallback.base_path) } else { &self.base_path }
    }

    pub fn permanent(&'static self) -> bool { self.index_output.is_some() }
    pub fn permanent_name(&self, name: Option<&'static str>) -> bool { name.is_some() }

    pub fn typed_default<T: Default>() -> Self {
        let _ = T::default();
        Self::temporary()
    }
}

impl mode::Mode {
    pub fn enabled(self, override_: Option<bool>) -> bool {
        match self { Self::Read => true, Self::Write => false, Self::Admin() => override_.unwrap_or(true) }
    }

    pub fn label(&self) -> &'static str {
        match self { Self::Read => "read", Self::Write => "write", Self::Admin() => "admin" }
    }
}

pub struct NativeRecord {
    pub program: std::ffi::OsString,
    pub fallback: Option<std::ffi::OsString>,
}

pub fn native_name() -> std::ffi::OsString {
    std::ffi::OsString::from("tool")
}

pub fn packet_labels(visitor: bool) -> impl Iterator<Item = std::ffi::OsString> {
    #[cfg(unix)]
    let raw = <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(vec![0xff, 0]);
    #[cfg(windows)]
    let raw = <std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&[0xd800, 0]);
    #[cfg(not(any(unix, windows)))]
    let raw = std::ffi::OsString::from("raw");
    [std::ffi::OsString::new(), raw, "end".into()].into_iter().enumerate().map(move |(index, value)| {
        assert!(!visitor || index == 0, "pulled after stop");
        value
    })
}
pub fn collected_labels() -> impl Iterator<Item = std::ffi::OsString> { packet_labels(false) }

pub fn maybe_native_name() -> Option<std::ffi::OsString> {
    Some(std::ffi::OsString::from("fallback"))
}

pub fn native_name_ref() -> &'static std::ffi::OsString {
    static NAME: std::sync::OnceLock<std::ffi::OsString> = std::sync::OnceLock::new();
    NAME.get_or_init(|| std::ffi::OsString::from("static"))
}

pub fn native_record() -> NativeRecord {
    NativeRecord {
        program: std::ffi::OsString::from("program"),
        fallback: Some(std::ffi::OsString::from("alternative")),
    }
}

pub fn require_native_name(_: std::ffi::OsString) {}
pub type NativeStr = std::ffi::OsStr;
pub type NativeRef<'a> = &'a std::ffi::OsStr;

impl Repo {
    pub fn open(_: &NativeStr) -> Self { Self }
    pub fn native_units<'a>(&self, value: &'a NativeStr) -> &'a [u8] { value.as_encoded_bytes() }
}
pub fn os_settings(_: &std::ffi::OsStr) -> Settings { produced::Settings::from_repo() }

pub fn after_prefix(mut source: impl std::io::Read) -> std::io::Result<Vec<u8>> {
    let mut prefix = [0; 2];
    source.read_exact(&mut prefix)?;
    let mut rest = Vec::new();
    source.read_to_end(&mut rest)?;
    Ok(rest)
}
impl Repo {
    pub fn read_pair<R>(&self, first: R, second: R) -> std::io::Result<Vec<u8>>
    where R: std::io::Read + Send + Sync + Clone + Copy + Unpin {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut first.chain(second), &mut bytes)?;
        Ok(bytes)
    }
}
pub fn reader_settings(_: impl std::io::Read) -> Settings { produced::Settings::from_repo() }
pub fn retained_reader(_: impl std::io::Read + 'static) {}
pub fn seekable_reader(_: impl std::io::Read + std::io::Seek) {}
pub fn writable_reader(_: impl std::io::Read + std::io::Write) {}
pub fn iterating_reader(_: impl std::io::Read + IntoIterator<Item = u8>) {}
pub fn returned_reader<R: std::io::Read>(reader: R) -> Option<R> { Some(reader) }
pub fn optional_reader<R: std::io::Read>(_: R, _: Option<R>) {}
pub fn coupled_reader<R: std::io::Read, I: IntoIterator<Item = R>>(_: R, _: I) {}
pub fn uninferred_reader<T>(_: impl std::io::Read) {}
pub fn borrowed_reader<R: std::io::Read>(_: &mut R) {}
impl NativeRecord {
    pub fn open(_: impl std::io::Read) -> Repo { Repo }
}
impl Item<'static> {
    pub fn fixed_reader(&self, _: impl std::io::Read) {}
}

pub fn static_os_name(_: &'static NativeStr) {}
pub fn permanent_os_alias(_: NativeRef<'static>) {}
pub fn bounded_os_name<'a: 'static>(_: &'a NativeStr) {}
pub fn mutable_os_name(_: &mut NativeStr) {}
pub fn optional_os_name(_: Option<&NativeStr>) {}
pub fn uninferred_os_name<T>(_: &NativeStr) {}
impl<'repo> Item<'repo> {
    pub fn tied_os_name(&self, _: &'repo NativeStr) {}
}
impl Item<'static> {
    pub fn fixed_os_name(&self, _: &NativeStr) {}
}


/// A set return is a sorted snapshot, not a C# set.
pub fn sorted_numbers() -> std::collections::BTreeSet<u32> {
    std::collections::BTreeSet::from([3, 1, 3, 2])
}

pub fn sorted_words() -> std::collections::BTreeSet<&'static str> {
    std::collections::BTreeSet::from(["zeta", "alpha"])
}

pub fn maybe_sorted_numbers() -> Option<std::collections::BTreeSet<u32>> {
    Some(std::collections::BTreeSet::from([9, 4]))
}

pub fn sorted_numbers_result() -> std::io::Result<std::collections::BTreeSet<u32>> {
    Ok(std::collections::BTreeSet::from([7, 5]))
}

pub fn require_sorted_numbers(_: std::collections::BTreeSet<u32>) {}

/// Ordered maps cross as ordered snapshots of their key/value pairs.
pub fn map_pairs() -> std::collections::BTreeMap<u32, String> {
    std::collections::BTreeMap::from([
        (9, "nine".to_owned()), (2, "two".to_owned()), (5, "five".to_owned()),
    ])
}

pub fn map_paths() -> std::collections::BTreeMap<String, Vec<std::path::PathBuf>> {
    std::collections::BTreeMap::from([
        ("zeta".to_owned(), vec![std::path::PathBuf::from("z/1")]),
        ("alpha".to_owned(), vec![std::path::PathBuf::from("a/1"), std::path::PathBuf::from("a/2")]),
    ])
}

pub fn maybe_map_pairs() -> Option<std::collections::BTreeMap<u32, String>> {
    Some(map_pairs())
}

pub fn map_pairs_result() -> std::io::Result<std::collections::BTreeMap<u32, String>> {
    Ok(map_pairs())
}

pub fn require_map_pairs(_: std::collections::BTreeMap<u32, String>) {}

pub mod flags {
    bitflags::bitflags! {
        pub struct Modes: u32 {
            const READ = 1;
            const WRITE = 1 << 8;
        }

        pub struct SignedModes: i16 {
            const HIGH = i16::MIN;
        }

        pub struct WideModes: u128 {
            const HIGH = 1 << 120;
        }
    }

    #[derive(Default)]
    pub struct Handwritten(u32);
    impl bitflags::Flags for Handwritten {
        type Bits = u32;
        const FLAGS: &'static [bitflags::Flag<Self>] = &[];
        fn bits(&self) -> u32 { self.0 }
        fn from_bits_retain(bits: u32) -> Self { Self(bits) }
    }

    #[derive(Default)]
    pub struct Lookalike(u32);
    impl Lookalike {
        pub fn bits(&self) -> u32 { self.0 }
    }
}

pub struct FlagRecord {
    pub signature: flags::Modes,
    pub signed_mask: Option<flags::SignedModes>,
}

pub fn borrowed_options<'a>(
    path: impl Into<Option<&'a std::path::Path>>,
    buffer: impl Into<Option<&'a std::path::PathBuf>>,
    bits: impl Into<Option<&'a Bits>>,
) -> bool {
    path.into() == buffer.into().map(|path| path.as_path()) && bits.into().is_some_and(|bits| bits.0 == 7)
}

pub fn constrained_option<I>(_: I)
where I: Into<Option<usize>>, Option<I>: IntoIterator<Item = usize> {}

pub type TextRef<'a> = &'a str;
pub fn static_option_alias(_: impl Into<Option<TextRef<'static>>>) {}

pub fn higher_ranked_option<I>(_: I) where for<'a> I: Into<Option<&'a str>> {}

pub type OptionalPath = Option<std::path::PathBuf>;
pub fn optional_name(name: impl Into<Option<Name>>) -> Option<String> { name.into().map(|name| name.0) }

pub fn require_flags(_: flags::Modes) {}
pub fn wide_flags() -> flags::WideModes { flags::WideModes::HIGH }
pub fn handwritten_flags() -> flags::Handwritten { flags::Handwritten::default() }
pub fn flag_lookalike() -> flags::Lookalike { flags::Lookalike::default() }

pub fn echo_label(label: Label<'_>) -> Label<'_> { label }
pub fn optional_label<'a>(label: Option<Label<'a>>) -> Option<Label<'a>> { label }
pub fn permanent_label(_: Option<Label<'static>>) {}
pub fn bounded_label<'a: 'static>(_: Label<'a>) {}
pub type LabelAlias<'a> = Label<'a>;
pub fn permanent_label_alias(_: LabelAlias<'static>) {}

pub fn named_into_label<'a, T>(input: T) -> Label<'a> where T: Into<Label<'a>> { input.into() }

pub fn combine_into_labels<'a, 'b, N, E>(
    first: impl Into<Label<'a>>, second: impl Into<Label<'b>>, prefix: N,
) -> Vec<u8>
where
    N: TryInto<String, Error = E>,
    std::convert::Infallible: From<E>,
{
    let Ok(prefix) = prefix.try_into().map_err(std::convert::Infallible::from);
    let mut bytes = prefix.into_bytes();
    for label in [first.into(), second.into()] {
        bytes.extend_from_slice(label.text.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(label.data);
    }
    bytes
}

pub fn into_label_static(_: impl Into<Label<'static>>) {}
pub fn into_label_alias_static(_: impl Into<LabelAlias<'static>>) {}
pub fn into_label_outlives<'a: 'static>(_: impl Into<Label<'a>>) {}
pub fn into_label_clone<'a>(_: impl Into<Label<'a>> + Clone) {}
pub fn into_label_forall<T>(_: T) where for<'a> T: Into<Label<'a>> {}
pub fn into_label_linked<'a, T, N>(_: T, _: N) where T: Into<Label<'a>>, N: TryInto<String, Error = T> {}
pub fn into_label_linked_opaque<'a, T>(_: T, _: impl TryInto<String, Error = T>) where T: Into<Label<'a>> {}
pub fn into_label_uninferred<'a, Unused>(_: impl Into<Label<'a>>) {}

pub struct FileTimes {
    pub modified: Option<std::time::SystemTime>,
    pub samples: Vec<std::time::SystemTime>,
}

pub fn file_times(value: FileTimes) -> FileTimes { value }

pub fn time_from_nanos(nanos: i64) -> std::time::SystemTime {
    let delta = std::time::Duration::from_nanos(nanos.unsigned_abs());
    if nanos < 0 { std::time::UNIX_EPOCH - delta } else { std::time::UNIX_EPOCH + delta }
}

pub fn nanos_from_time(value: Option<std::time::SystemTime>) -> Option<i64> {
    let nanos = match value?.duration_since(std::time::UNIX_EPOCH) {
        Ok(delta) => i128::try_from(delta.as_nanos()).ok()?,
        Err(error) => -i128::try_from(error.duration().as_nanos()).ok()?,
    };
    i64::try_from(nanos).ok()
}

pub fn borrowed_time(value: &std::time::SystemTime) -> &std::time::SystemTime { value }

/// A range stays half-open, even if empty or reversed.
pub fn range_identity(range: std::ops::Range<u32>) -> std::ops::Range<u32> { range }

pub fn maybe_range() -> Option<std::ops::Range<u32>> { Some(4..9) }

pub fn range_vec(ranges: Vec<std::ops::Range<u32>>) -> Vec<std::ops::Range<u32>> { ranges }

pub fn signed_range(range: std::ops::Range<i32>) -> std::ops::Range<i32> { range }

pub fn borrowed_range(range: &std::ops::Range<u32>) -> std::io::Result<&std::ops::Range<u32>> { Ok(range) }

pub fn echo_optional_range(range: Option<std::ops::Range<u32>>) -> Option<std::ops::Range<u32>> { range }

pub enum RangeSelection {
    Whole,
    Partial(Vec<std::ops::Range<u32>>),
}

pub struct RangeEnvelope {
    pub current: std::ops::Range<u32>,
    pub optional: Option<std::ops::Range<u32>>,
    pub selection: RangeSelection,
}

pub fn range_envelope() -> RangeEnvelope {
    RangeEnvelope { current: 2..7, optional: Some(5..5), selection: RangeSelection::Partial(vec![8..12, 1..3]) }
}

pub fn roundtrip_range_envelope(value: RangeEnvelope) -> RangeEnvelope { value }

pub fn require_inclusive_range(_: std::ops::RangeInclusive<u32>) {}
pub fn unsupported_range(_: std::ops::Range<String>) {}

pub fn unsupported_map() -> std::collections::BTreeMap<OpaqueSortedValue, String> {
    std::collections::BTreeMap::from([(OpaqueSortedValue::new(4), "unsupported".to_owned())])
}

/// Borrowed SmallVec fields are copied into an owned FFI record.
pub struct SmallRecord<'a> {
    pub words: smallvec::SmallVec<[&'a str; 1]>,
    pub ranks: smallvec::SmallVec<[std::num::NonZeroU16; 2]>,
    pub count: std::num::NonZeroU8,
}

pub fn small_words() -> smallvec::SmallVec<[String; 2]> {
    smallvec::smallvec![String::from("alpha"), String::from("zeta")]
}

pub fn small_numbers() -> smallvec::SmallVec<[u32; 3]> {
    smallvec::smallvec![2, 3, 5]
}

pub fn small_nonzero() -> smallvec::SmallVec<[std::num::NonZeroU16; 2]> {
    smallvec::smallvec![std::num::NonZeroU16::new(7).unwrap(), std::num::NonZeroU16::new(11).unwrap()]
}

pub fn maybe_small_numbers() -> Option<smallvec::SmallVec<[u32; 3]>> {
    Some(small_numbers())
}

pub fn small_numbers_result() -> std::io::Result<smallvec::SmallVec<[u32; 3]>> {
    Ok(small_numbers())
}

pub fn small_record() -> SmallRecord<'static> {
    SmallRecord {
        words: smallvec::smallvec!["delta", "alpha"],
        ranks: small_nonzero(),
        count: std::num::NonZeroU8::new(3).unwrap(),
    }
}

pub fn nonzero_count() -> std::num::NonZeroU32 {
    std::num::NonZeroU32::new(42).unwrap()
}

pub fn nonzero_ref() -> &'static std::num::NonZeroU32 {
    static COUNT: std::num::NonZeroU32 = std::num::NonZeroU32::MIN;
    &COUNT
}

pub fn maybe_nonzero() -> Option<std::num::NonZeroU8> {
    std::num::NonZeroU8::new(4)
}

pub fn require_small_words(_: smallvec::SmallVec<[String; 2]>) {}
pub fn require_nonzero(_: std::num::NonZeroU32) {}

#[derive(Clone)]
pub struct OpaqueSmallValue {
    pub count: u32,
    offset: u32,
}
impl OpaqueSmallValue {
    pub fn total(&self) -> u32 { self.count + self.offset }
}
impl<'a> TryFrom<&'a [u8]> for OpaqueSmallValue {
    type Error = Name;
    fn try_from(input: &'a [u8]) -> Result<Self, Name> {
        let [hi, lo] = *input else { return Err(Name("two bytes required".into())) };
        Ok(Self { count: u32::from(hi) << 8, offset: u32::from(lo) })
    }
}
impl TryFrom<&Name> for OpaqueSmallValue {
    type Error = Name;
    fn try_from(_: &Name) -> Result<Self, Name> { Ok(Self { count: 0, offset: 42 }) }
}
pub fn parsed_total(value: &OpaqueSmallValue) -> u32 { value.total() }
pub fn static_input(_: &'static OpaqueSmallValue) {}
pub fn mut_input(_: &mut OpaqueSmallValue) {}
impl From<OpaqueSmallValue> for schema::Key {
    fn from(value: OpaqueSmallValue) -> Self { Self(value.total().to_be_bytes().to_vec()) }
}
impl Repo {
    pub fn small_value(&self, mode: u8) -> std::io::Result<Option<&OpaqueSmallValue>> {
        static VALUE: OpaqueSmallValue = OpaqueSmallValue { count: 0xff00, offset: 128 };
        match mode { 0 => Ok(None), 1 => Ok(Some(&VALUE)), _ => Err(std::io::Error::other("invalid mode")) }
    }
    pub fn small_pair(&self) -> (Option<&OpaqueSmallValue>, Window<'_>) {
        (self.small_value(1).unwrap(), Window(&[0, 255]))
    }
    pub fn config_window(&self) -> Window<'_> { self.window() }
}
impl Config<'_> {
    pub fn window(&self) -> &OpaqueSmallValue { self.repo.small_value(1).unwrap().unwrap() }
}
pub fn permanent_small(_: TextRef<'static>) -> &'static OpaqueSmallValue { unreachable!() }
pub fn mutable_small() -> &'static mut OpaqueSmallValue { unreachable!() }
pub fn unsupported_small() -> smallvec::SmallVec<[OpaqueSortedValue; 1]> {
    smallvec::smallvec![OpaqueSortedValue::new(5)]
}

#[derive(Eq, PartialEq, Ord, PartialOrd)]
pub struct OpaqueSortedValue(std::rc::Rc<u32>);
impl OpaqueSortedValue {
    pub fn new(value: u32) -> Self { Self(value.into()) }
    pub fn increment(self) -> Self { Self::new(*self.0 + 1) }
}

pub fn unsupported_sorted_values() -> std::collections::BTreeSet<OpaqueSortedValue> {
    std::collections::BTreeSet::from([OpaqueSortedValue::new(2), OpaqueSortedValue::new(1)])
}
mod sharing {
    pub struct Snapshot<T>(pub T);
    impl<U> std::ops::Deref for Snapshot<U> {
        type Target = U;
        fn deref(&self) -> &U { &self.0 }
    }
    pub(super) fn share<T>(value: T) -> std::sync::Arc<Snapshot<T>> { std::sync::Arc::new(Snapshot(value)) }
    pub type Token = std::sync::Arc<Snapshot<super::Settings>>;
    pub type LocalSnapshot = std::sync::Arc<Snapshot<super::OpaqueSortedValue>>;
    pub type BorrowedSnapshot<'a> = std::sync::Arc<Snapshot<&'a u32>>;
    pub type ExistingOnly = std::sync::Arc<u64>;
}
pub use sharing::{BorrowedSnapshot, ExistingOnly, LocalSnapshot, Snapshot, Token};
pub type ProducedSettings = std::sync::Arc<Snapshot<u32>>;
pub type ReadingSnapshot = std::sync::Arc<Snapshot<MixedSlots<gauges::Reading>>>;
pub type MarkSnapshot = std::sync::Arc<Snapshot<gauges::Mark>>;
pub fn mark_snapshot() -> MarkSnapshot { sharing::share(gauges::Mark::sample()) }
impl Snapshot<gauges::Mark> {
    pub fn label(&self, fallback: u8) -> u8 { fallback }
}

pub fn reading_snapshot(empty: bool) -> ReadingSnapshot {
    let left = gauges::Reading { value: -3, bytes: if empty { vec![] } else { vec![0, 255] }, note: None };
    sharing::share(MixedSlots { left, label: if empty { 2 } else { 9 } })
}

pub fn create_shared_token() -> sharing::Token {
    sharing::share(produced::Settings::from_repo())
}
pub fn local_snapshot() -> LocalSnapshot { sharing::share(OpaqueSortedValue::new(1)) }
pub fn borrowed_snapshot(value: &u32) -> BorrowedSnapshot<'_> { sharing::share(value) }
pub fn already_shared(prior: ExistingOnly) -> ExistingOnly { prior }
pub fn optional_token(present: bool) -> Option<Token> { present.then(create_shared_token) }
pub fn colliding_token() -> ProducedSettings { sharing::share(1) }

pub fn shared_token_count(value: &sharing::Token) -> usize {
    std::sync::Arc::strong_count(value)
}

pub fn shared_token_identity(first: &sharing::Token, second: &sharing::Token) -> bool {
    std::sync::Arc::ptr_eq(first, second)
}

pub fn consume_shared_token(token: sharing::Token) -> usize {
    std::sync::Arc::strong_count(&token)
}

impl Config<'_> {
    pub fn settings(&self, config: bool) -> Settings { produced::Settings::from_repo().enable(config) }
}

pub fn repo(present: bool) -> Option<Repo> { present.then_some(Repo) }
pub fn nested_repo() -> Option<Option<Repo>> { Some(None) }

pub trait Octets { fn octets(&self) -> &[u8]; }
impl Octets for [u8] { fn octets(&self) -> &[u8] { self } }
pub trait ContainerOnly {}
impl ContainerOnly for Vec<u8> {}
impl ContainerOnly for &[u8] {}

pub fn view_octets(input: &(impl Octets + ?Sized)) -> &[u8] { input.octets() }
pub fn octet_settings(_: &(impl Octets + ?Sized)) -> Settings { produced::Settings::from_repo() }

impl Repo {
    pub fn join_octets<T>(&self, first: &T, last: &T) -> std::io::Result<Vec<u8>>
    where T: Octets + ?Sized {
        if last.octets().is_empty() { return Err(std::io::Error::other("missing suffix")); }
        Ok([first.octets(), last.octets()].concat())
    }
}
pub fn sized_octets(_: &impl Octets) {}
pub fn mutable_octets(_: &mut (impl Octets + ?Sized)) {}
pub fn static_octets(_: &'static (impl Octets + ?Sized)) {}
pub fn bounded_octets<'a: 'static>(_: &'a (impl Octets + ?Sized)) {}
pub fn container_only(_: &(impl ContainerOnly + ?Sized)) {}
pub fn combined_octets(_: &(impl Octets + ContainerOnly + ?Sized)) {}
pub fn uninferred_octets<T>(_: &(impl Octets + ?Sized)) {}
pub fn constrained_octets<T: Octets + ?Sized>(_: &T) where for<'a> &'a T: Default {}
pub fn return_generic_octets<T: Octets + ?Sized>(value: &T) -> &T { value }
impl<'repo> Item<'repo> {
    pub fn tied_octets(&self, _: &'repo (impl Octets + ?Sized)) {}
}
impl Item<'static> {
    pub fn fixed_octets(&self, _: &(impl Octets + ?Sized)) {}
}

impl builder::Options {
    pub fn into_optional_repo(self, fail: bool) -> std::io::Result<Option<Repo>> {
        if fail { return Err(std::io::Error::other("rejected")); }
        Ok(repo(self.value()))
    }
}

impl<'repo> Item<'repo> {
    pub fn source_repo(&self) -> &'repo Repo { self.repo }
    pub fn maybe_source_repo(&self, item_key: u32) -> std::io::Result<Option<&'repo Repo>> {
        if self.id != item_key { return Err(std::io::Error::other("wrong item")); }
        Ok((self.id == 1).then_some(self.repo))
    }
    pub fn tied_source_repo(&'repo self) -> &'repo Repo { self.repo }
    pub fn nested_source_repo(&self) -> Vec<&'repo Repo> { vec![self.repo] }
    pub fn open_repo(&self, item_key: u32, repo: u32) -> std::io::Result<Option<Repo>> {
        if self.id != item_key || repo != 4 { return Err(std::io::Error::other("wrong item")); }
        Ok(crate::repo(self.id == 1))
    }
    pub fn static_repo(&'static self) -> Option<Repo> { Some(Repo) }
    pub fn optional_token(&self, source_: u32, source__: u32, item_key: u32, repo: u32) -> std::io::Result<Option<Token>> {
        if (source_, source__, item_key, repo) != (self.id, 2, 3, 4) { return Err(std::io::Error::other("wrong item")); }
        Ok(optional_token(self.id == 1))
    }
    pub fn static_token(&'static self) -> Token { create_shared_token() }
    pub fn tied_token(&'repo self) -> Token { create_shared_token() }
    pub fn constrained_token(&self) -> Token where Self: 'static { create_shared_token() }
    pub fn mut_token(&mut self) -> Token { create_shared_token() }
    pub fn into_token(self) -> Token { create_shared_token() }
    pub fn with_item(&self, _other: Item<'_>) -> Token { create_shared_token() }
}

impl Item<'static> {
    pub fn fixed_token(&self) -> Token { create_shared_token() }
    pub fn fixed_source_repo(&self) -> &'static Repo { self.repo }
}

pub fn permanent_source_repo(_: TextRef<'static>) -> &'static Repo { &Repo }

impl Repo {
    pub fn optional_reopen(&self, repo: bool) -> Option<Self> { crate::repo(repo) }
    pub fn borrowed_repo(&self) -> Option<&Self> { Some(self) }
    pub fn uninferred_repo<T>(&self) -> Option<Self> { Some(Repo) }
    pub fn shared_token(&self) -> sharing::Token {
        create_shared_token()
    }
    pub fn optional_token(&self, result: u8) -> std::io::Result<Option<Token>> {
        match result {
            0 | 1 => Ok(optional_token(result == 1)),
            _ => Err(std::io::Error::other("rejected")),
        }
    }
}
impl crate::schema::Key {
    pub fn borrowed_item<'a>(owner: &'a crate::Repo, key: &'a u32) -> Option<crate::Item<'a>> { owner.find(*key) }
}
thread_local! { static PAIR_OWNER: std::cell::Cell<*const Repo> = const { std::cell::Cell::new(std::ptr::null()) }; }
impl Repo {
    pub fn mark_pair_owner(&self) { PAIR_OWNER.set(std::ptr::from_ref(self)); }
}
#[derive(Clone, Copy)]
pub enum PairView<'data, 'first, 'second> {
    Left(Item<'first>, &'data [u8]),
    Twins(Item<'first>, Item<'first>),
    Both { left: Item<'first>, right: Item<'second>, caption: &'data str, extra: Option<u32> },
    Empty,
}
impl PairView<'_, '_, '_> {
    pub fn into_event(self) -> Event {
        match self {
            Self::Empty => Event::Closed,
            Self::Both { caption, .. } => Event::Renamed { from: caption.to_owned(), to: self.score().to_string() },
            _ => Event::Opened(self.score()),
        }
    }

    pub fn score(&self) -> u32 {
        let value = |item: &Item<'_>| item.id * 10 + u32::from(std::ptr::eq(item.repo, PAIR_OWNER.get()));
        match self {
            Self::Left(item, bytes) => value(item) + bytes.iter().map(|b| u32::from(*b)).sum::<u32>(),
            Self::Twins(left, right) => 1000 * value(left) + value(right),
            Self::Both { left, right, caption, extra } => 1000 * value(left) + value(right) + u32::try_from(caption.len()).unwrap() + extra.unwrap_or(0),
            Self::Empty => 71,
        }
    }
}
impl PairView<'static, '_, '_> { pub fn static_score(&self) -> u32 { self.score() } }
pub enum Measurement<'a> {
    Reading { id: &'a u32, text: &'a str },
    Bytes((&'a [u8], std::borrow::Cow<'a, [u8]>)),
}
pub struct Measurements<'a> { id: &'a u32, offset: u8 }
impl<'a> Iterator for Measurements<'a> {
    type Item = Result<Measurement<'a>, std::io::Error>;
    fn next(&mut self) -> Option<Self::Item> {
        if *self.id == 2 { return None; }
        self.offset += 1;
        match self.offset {
            1 => Some(Ok(Measurement::Reading { id: self.id, text: "café" })),
            2 if *self.id == 99 => panic!("pulled after stop"),
            2 => Some(Err(std::io::Error::other("bad sample"))),
            3 => Some(Ok(Measurement::Bytes((&[0, 255], std::borrow::Cow::Owned(vec![7, 128]))))),
            _ => None,
        }
    }
}
pub struct UnprintableMeasurements<'a>(Measurements<'a>);
impl<'a> Iterator for UnprintableMeasurements<'a> {
    type Item = Result<Measurement<'a>, ()>;
    fn next(&mut self) -> Option<Self::Item> { self.0.next().map(|item| item.map_err(|_| ())) }
}
impl Item<'_> {
    pub fn unprintable_measurements(&self) -> UnprintableMeasurements<'_> { UnprintableMeasurements(self.measurements()) }
    pub fn mutable_measurements(&mut self) -> Measurements<'_> { self.measurements() }
    pub fn measurements(&self) -> Measurements<'_> { Measurements { id: &self.id, offset: 0 } }
    pub fn maybe_measurements(&self) -> Option<Measurements<'_>> { (self.id != 1).then(|| self.measurements()) }
}

pub struct Level(u8);
impl Default for Level { fn default() -> Self { Self(37) } }
impl Level {
    pub fn increment(mut self, by: u8) -> Self { self.0 += by; self }
    pub fn current(&self) -> u8 { self.0 }
    pub fn finish(self) -> std::io::Result<()> {
        if self.0.is_multiple_of(2) { Err(std::io::Error::other("even")) } else { Ok(()) }
    }
    pub fn discard(self) {}
    pub fn opaque_error(self) -> Result<(), Bits> { Err(Bits(self.0.into())) }
}
#[derive(Default)]
pub struct ShadowedDefault(u8);
impl ShadowedDefault {
    pub fn default_(&self) -> u8 { self.0 }
    pub fn advance(mut self) -> Self { self.0 += 1; self }
}

pub enum SelectedLevel { Direct(Level), Deferred { base: Box<Level>, extra: u8 } }
impl SelectedLevel {
    pub fn finish(self) -> Level {
        match self { Self::Direct(level) => level, Self::Deferred { base, extra } => base.increment(extra) }
    }
}
pub struct HiddenFlag(u8);
pub struct RepoInspect { pub flag: HiddenFlag }
impl RepoInspect {
    pub fn answer(&self) -> Option<bool> {
        match self.flag.0 { 0 => None, n => Some(n > 1) }
    }
}
pub enum OrphanLevel { Direct(Level) }
impl OrphanLevel { pub fn finish(self) -> Level { let Self::Direct(level) = self; level } }
pub enum LocalLevel { Direct(Level), Local(std::rc::Rc<Level>) }
impl LocalLevel {
    pub fn finish(self) -> Level { match self { Self::Direct(level) => level, Self::Local(level) => Level(level.0) } }
}
pub struct PlainInspection { pub number: u8 }
impl PlainInspection {
    pub fn answer(&self) -> bool { self.number != 0 }
    pub fn weigh(&self, value: Option<&Weight>) -> u32 { u32::from(self.number) + value.map_or(0, |w| w.0) }
}
impl Repo {
    pub fn select_level(&self, mode: u8) -> std::io::Result<Option<SelectedLevel>> {
        Ok(match mode {
            0 => None,
            1 => Some(SelectedLevel::Direct(Level::default().increment(2))),
            2 => Some(SelectedLevel::Deferred { base: Box::new(Level::default()), extra: 9 }),
            _ => return Err(std::io::Error::other("selection failed")),
        })
    }
    pub fn inspect(&self, mode: u8) -> RepoInspect { RepoInspect { flag: HiddenFlag(mode) } }
    pub fn local_level(&self) -> LocalLevel { LocalLevel::Direct(Level::default()) }
    pub fn plain_inspection(&self) -> PlainInspection { PlainInspection { number: 5 } }
}

pub struct Weight(u32);
pub struct OrphanWeight(u32);
pub struct LocalWeight(std::rc::Rc<u32>);
pub type PermanentWeight = Option<&'static Weight>;
impl Repo {
    pub fn sample_entry(&self, mode: u8) -> Result<Option<Entry<'_>>, std::io::Error> {
        self.weighted_entry(mode, None)
    }
    pub fn weighted_entry(&self, mode: u8, weight: Option<&Weight>) -> Result<Option<Entry<'_>>, std::io::Error> {
        match mode {
            0 => Ok(None),
            1 => Err(std::io::Error::other("factory failed")),
            mode => {
                let n = u32::from(mode) + if mode > 2 { weight.map_or(0, |w| w.0) } else { 0 };
                Ok(Some(Entry { name: format!("measured-{n}"), bits: Bits(n), repo: self }))
            }
        }
    }
    pub fn weight(&self, value: u32) -> Weight { Weight(value) }
    pub fn maybe_weight(&self, value: u32) -> Option<Weight> { (value != 0).then_some(Weight(value)) }
    pub fn weighted(&self, left: Option<&Weight>, right: Option<&Weight>, reject: bool) -> std::io::Result<u32> {
        if reject { return Err(std::io::Error::other("rejected")); }
        Ok(left.map_or(101, |w| w.0) + 2 * right.map_or(31, |w| w.0))
    }
    pub fn required_weight(&self, value: &Weight) -> u32 { value.0 }
    pub fn permanent_weight(&self, value: Option<&'static Weight>) -> u32 { value.map_or(0, |w| w.0) }
    pub fn aliased_weight(&self, value: PermanentWeight) -> u32 { value.map_or(0, |w| w.0) }
    pub fn mutable_weight(&self, value: Option<&mut Weight>) { if let Some(w) = value { w.0 += 1; } }
    pub fn orphan_weight(&self, value: Option<&OrphanWeight>) -> u32 { value.map_or(0, |w| w.0) }
    pub fn local_weight(&self) -> LocalWeight { LocalWeight(std::rc::Rc::new(31)) }
    pub fn weigh_local(&self, value: Option<&LocalWeight>) -> u32 { value.map_or(0, |w| *w.0) }
}

pub struct Locator<'a> { pub anchor: &'a std::path::Path, pub overlay: Option<&'a std::path::Path>, pub roots: Vec<std::path::PathBuf>, pub flag: bool }
pub struct Slots<T> { pub left: T, pub right: T }
#[non_exhaustive]
pub struct RestrictedSlots<T> { pub left: T, pub right: T }
pub struct MixedSlots<T> { pub left: T, pub label: u8 }
pub fn read_slots(slots: Slots<Level>, slots_left: u8, reject: bool) -> std::io::Result<u32> {
    if reject { return Err(std::io::Error::other("rejected")); }
    Ok(u32::from(slots.left.0) * 1000 + u32::from(slots.right.0) + u32::from(slots_left))
}
pub fn read_locator(locator: Locator<'_>) -> String {
    let roots = locator.roots.iter().map(|r| r.to_string_lossy()).collect::<Vec<_>>().join(",");
    format!("{}|{}|{roots}|{}", locator.anchor.display(), locator.overlay.map_or_else(|| "-".into(), |p| p.display().to_string()), locator.flag)
}
pub fn static_locator(_: Locator<'static>) {}
pub type FixedLocator = Locator<'static>;
pub fn aliased_locator(_: FixedLocator) {}
pub fn mixed_slots(_: MixedSlots<Level>) {}
pub fn restricted_slots(_: RestrictedSlots<Level>) {}

pub use demo_gauges as gauges;
impl Repo {
    pub fn tape(&self) -> gauges::Tape<'_> { gauges::Tape::new(&4) }
}
impl Item<'_> {
    pub fn tape(&self) -> gauges::Tape<'_> { gauges::Tape::new(&self.id) }
}
pub fn reading_batch() -> (&'static [gauges::Reading], bool) {
    static ROWS: [gauges::Reading; 1] = [gauges::Reading { value: -12, bytes: Vec::new(), note: None }];
    (&ROWS, true)
}
impl Repo {
    pub fn scale(&self, value: i32) -> gauges::Scale { gauges::Scale::new(value) }
    pub fn take_mark(&mut self, mode: u8) -> std::io::Result<Option<gauges::Mark>> {
        match mode { 0 => Ok(None), 1 => Ok(Some(gauges::Mark::sample())), _ => Err(std::io::Error::other("mark unavailable")) }
    }
    pub fn mark_for_text<'v, Input, Failure>(&mut self, input: Input) -> Result<Option<gauges::Mark>, std::io::Error>
    where Input: TryInto<&'v gauges::Scale, Error = Failure>, std::io::Error: From<Failure> {
        let scale = input.try_into().map_err(std::io::Error::from)?;
        Ok((scale.raw_level() > 0).then(gauges::Mark::sample))
    }
    pub fn optional_mark<'v, F, S: TryInto<&'v gauges::Scale, Error = F>>(&mut self, text: S) -> Option<gauges::Mark>
    where std::io::Error: From<F> {
        text.try_into().ok().filter(|scale| scale.raw_level() > 0).map(|_| gauges::Mark::sample())
    }
    pub fn mark_other_error<'v, Input, Failure>(&mut self, _: Input) -> Result<Option<gauges::Mark>, std::num::ParseIntError>
    where Input: TryInto<&'v gauges::Scale, Error = Failure>, std::num::ParseIntError: From<Failure> { Ok(None) }
    pub fn mark_static<Input, Failure>(&mut self, _: Input) -> Result<Option<gauges::Mark>, std::io::Error>
    where Input: TryInto<&'static gauges::Scale, Error = Failure>, std::io::Error: From<Failure> { Ok(None) }
    pub fn mark_extra_bound<'v, Input, Failure>(&mut self, _: Input) -> Result<Option<gauges::Mark>, std::io::Error>
    where Input: TryInto<&'v gauges::Scale, Error = Failure>, std::io::Error: From<Failure>, Failure: Send { Ok(None) }
    pub fn counter(&self, start: u32) -> gauges::Counter { gauges::Counter::new(start) }
    pub fn readings(&self, empty: bool) -> gauges::Readings { gauges::Readings::new(empty) }
    pub fn count_readings(&self, readings: Option<&gauges::Readings>) -> usize { readings.map_or(0, |r| r.rows().len()) }
    pub fn calibration(&self, mode: u8) -> std::io::Result<Option<gauges::Calibration>> {
        match mode { 0 => Ok(None), 1 | 2 => Ok(Some(gauges::Calibration::new(mode))), _ => Err(std::io::Error::other("bad calibration")) }
    }
    pub fn verify_calibration(&self, data: &gauges::Calibration) -> u32 { *data.guard.lock().unwrap() }
    pub fn packed_probe(&self) -> gauges::PackedProbe { gauges::PackedProbe { number: 4, callback: |n| n } }
    pub fn local_probe(&self) -> gauges::LocalProbe { gauges::LocalProbe { number: 4, local: std::rc::Rc::new(1) } }
    pub fn complete_reading(&self) -> gauges::Reading { gauges::Reading { value: -3, bytes: vec![], note: None } }
    pub fn no_reader(&self) -> gauges::Unread { gauges::Unread::sample() }
    pub fn local_scale(&self) -> gauges::Local { gauges::Local::sample() }
}
pub struct Page(u32);
pub struct Packet { first: Page, last: Page, newest: bool }
impl std::ops::Deref for Packet {
    type Target = Page;
    fn deref(&self) -> &Page { if self.newest { &self.last } else { &self.first } }
}
pub type PermanentPage = &'static Page;
pub struct AmbiguousPage(u32);
pub struct Alpha(AmbiguousPage);
pub struct Beta(AmbiguousPage);
impl std::ops::Deref for Alpha { type Target = AmbiguousPage; fn deref(&self) -> &AmbiguousPage { &self.0 } }
impl std::ops::Deref for Beta { type Target = AmbiguousPage; fn deref(&self) -> &AmbiguousPage { &self.0 } }
pub struct Totals { pub counts: std::collections::HashMap<String, u32> }
impl Repo {
    pub fn packet(&self, newest: bool) -> Packet { Packet { first: Page(19), last: Page(53), newest } }
    pub fn page_value(&self, page: &Page) -> u32 { page.0 }
    pub fn static_page(&self, page: &'static Page) -> u32 { page.0 }
    pub fn aliased_page(&self, page: PermanentPage) -> u32 { page.0 }
    pub fn mutable_page(&self, page: &mut Page) { page.0 += 1; }
    pub fn alpha(&self) -> Alpha { Alpha(AmbiguousPage(9)) }
    pub fn beta(&self) -> Beta { Beta(AmbiguousPage(11)) }
    pub fn ambiguous_value(&self, page: &AmbiguousPage) -> u32 { page.0 }
    pub fn totals(&self, empty: bool) -> Totals {
        let counts = if empty { Default::default() } else { [("north".to_owned(), 2), ("süd".to_owned(), 7)].into() };
        Totals { counts }
    }
    pub fn count_map(&self, empty: bool) -> std::collections::HashMap<String, u32> { self.totals(empty).counts }
    pub fn take_counts(&self, _: std::collections::HashMap<String, u32>) {}
}

pub struct Ledger(u32);
impl Ledger { pub fn total(&self) -> u32 { self.0 } }
pub type PermanentLedger = &'static mut Ledger;
impl Repo {
    pub fn ledger(&self) -> Ledger { Ledger(3) }
    pub fn update_ledger(&self, target: &mut Ledger) -> std::io::Result<()> {
        target.0 += 1;
        if target.0 == 5 { Err(std::io::Error::other("updated before failure")) } else { Ok(()) }
    }
    pub fn two_ledgers(&self, _: &mut Ledger, _: &Ledger) {}
    pub fn retained_ledger(&self, _: &'static mut Ledger) {}
    pub fn aliased_ledger(&self, _: PermanentLedger) {}
}

#[derive(Clone, Default)]
pub struct Branch { value: u8, child: Option<Box<Branch>> }
impl Branch {
    pub fn new() -> Self { Self::default() }
    pub fn with_value(mut self, value: u8) -> Self { self.value = value; self }
    pub fn value(&self) -> u8 { self.value }
    pub fn select(&mut self, child: bool) -> &mut Self {
        self.value += 1;
        if child { self.child.get_or_insert_with(|| Box::new(Self::new().with_value(73))) } else { self }
    }
    pub fn retained(&'static mut self) -> &'static mut Self { self }
    pub fn with_peer(&mut self, _: &Self) -> &mut Self { self }
    pub fn tally(&mut self, bonus: Option<bool>) -> &mut Self {
        sheet_step(6); self.value = self.value.wrapping_add(match bonus { Some(true) => 9, Some(false) => 0, None => 2 }); self
    }
}

mod produced {
    /// Callers obtain an independent instance through a factory.
    pub struct Settings { active: bool }

    impl Settings {
        pub(crate) fn from_repo() -> Self { Self { active: false } }

        pub fn enable(mut self, active: bool) -> Self { self.active = active; self }
        pub fn active(&self) -> bool { self.active }
        pub fn selected(&mut self) -> &mut Self { self }
        pub fn from_prior(prior: Settings, accept: bool) -> std::io::Result<Self> {
            if accept { Ok(prior) } else { Err(std::io::Error::other("rejected")) }
        }
        pub fn empty_repo() -> crate::Repo { crate::Repo }
    }
}
pub use produced::Settings;

impl Repo {
    pub fn settings(&self) -> std::io::Result<produced::Settings> {
        Ok(produced::Settings::from_repo())
    }
    pub fn typed_settings<T: Default>(&self) -> std::io::Result<Settings> { self.settings() }

    /// Differential fixture APIs exercise public generated C# service methods.
    pub fn differential_optional_size(&mut self, size: impl Into<Option<usize>>) -> Option<usize> { size.into() }
    pub fn differential_optional_path<P>(&self, path: P) -> Option<std::path::PathBuf>
    where P: Into<OptionalPath> {
        path.into()
    }
    pub fn differential_small_numbers(&self) -> smallvec::SmallVec<[u32; 3]> { small_numbers() }
    pub fn differential_sorted_numbers(&self) -> std::collections::BTreeSet<u32> { sorted_numbers() }
    pub fn differential_flags(&self, mask: u32) -> flags::Modes { flags::Modes::from_bits_retain(mask) }
    pub fn differential_borrowed_flags(&self) -> &'static flags::Modes { &flags::Modes::WRITE }
    pub fn differential_flag_record(&self) -> FlagRecord {
        FlagRecord { signature: flags::Modes::READ | flags::Modes::WRITE, signed_mask: Some(flags::SignedModes::HIGH) }
    }
    pub fn differential_nonzero_count(&self) -> std::num::NonZeroU32 { nonzero_count() }
    pub fn differential_native_name(&self) -> std::ffi::OsString { native_name() }
    pub fn differential_map_paths(&self) -> std::collections::BTreeMap<String, Vec<std::path::PathBuf>> { map_paths() }
    pub fn differential_paths(&self, options: PathOptions) -> PathOptions { options }
    pub fn differential_range(&self, value: std::ops::Range<u32>) -> std::ops::Range<u32> {
        use std::sync::atomic::{AtomicU32, Ordering};

        // A second call while copying the bounds changes the differential transcript.
        static CALLS: AtomicU32 = AtomicU32::new(0);
        let offset = CALLS.fetch_add(1, Ordering::Relaxed);
        value.start.wrapping_add(offset)..value.end.wrapping_add(offset)
    }
    pub fn differential_range_envelope(&self, value: RangeEnvelope) -> RangeEnvelope { value }
    pub fn differential_range_envelope_default(&self) -> RangeEnvelope { range_envelope() }
    pub fn differential_maybe_nonzero(&self) -> Option<std::num::NonZeroU8> { maybe_nonzero() }
    pub fn differential_small_record(&self) -> SmallRecord<'static> { small_record() }
    pub fn differential_failure(&self) -> std::io::Result<u32> {
        Err(std::io::Error::other("expected differential failure"))
    }
    pub fn differential_token_count(&self, token: &sharing::Token) -> usize {
        std::sync::Arc::strong_count(token)
    }
}

impl Entry<'_> {
    pub fn magnitude(self) -> Result<u32, std::io::Error> {
        if self.bits.0 == 2 { return Err(std::io::Error::other("terminal failed")); }
        Ok(self.bits.0 + self.repo.mode_bits().0)
    }
    pub fn labels(self, suffix: impl Into<Option<String>>) -> Result<Listing, std::io::Error> {
        if self.bits.0 == 2 { return Err(std::io::Error::other("terminal failed")); }
        Ok(Listing { entries: vec![], names: vec![self.name, suffix.into().unwrap_or_else(|| "<none>".into())] })
    }
    pub fn unprintable(self) -> Result<u32, Bits> { Err(self.bits) }
}
impl Entry<'static> {
    pub fn static_magnitude(self) -> Result<u32, std::io::Error> { self.magnitude() }
}

pub struct Shelf<'r>(&'r Repo, Vec<u32>);
impl Config<'_> {
    pub fn serial(&self) -> u32 { self.serial }
}
impl Repo {
    pub fn checked_config(&self) -> std::io::Result<Option<Config<'_>>> {
        thread_local! { static ATTEMPT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
        let n = ATTEMPT.get();
        ATTEMPT.set(n + 1);
        match n % 3 { 0 => Ok(Some(self.config())), 1 => Ok(None), _ => Err(std::io::Error::other("config failed")) }
    }
    pub fn static_config(&self) -> Config<'static> { static OWNER: Repo = Repo; OWNER.config() }
}
thread_local! { static SHEET_TRACE: std::cell::Cell<u32> = const {std::cell::Cell::new(0)}; }
fn sheet_step(n: u32) { SHEET_TRACE.set(SHEET_TRACE.get() * 10 + n); }
pub struct Worksheet<'r> { owner: &'r Repo, value: u32, marks: [u8; 3], child: Option<Box<Worksheet<'r>>> }
impl Repo {
    pub fn worksheet(&self, seed: u32) -> std::io::Result<Worksheet<'_>> {
        sheet_step(1);
        if seed == 99 { return Err(std::io::Error::other("factory")); }
        Ok(Worksheet { owner: self, value: seed, marks: [seed.to_le_bytes()[0], 5, 0], child: None })
    }
    pub fn worksheet_trace(&self) -> u32 { SHEET_TRACE.replace(0) }
    pub fn worksheet_reserved_then_seal(&self) -> u32 { 91 }
    pub fn worksheet_marks_from_read_mark(&self) -> u32 { 93 }
    pub fn worksheet_adjust_tally_then_read_peer(&self) -> u8 { 94 }
}
impl Item<'_> {
    pub fn worksheet(&self) -> std::io::Result<Worksheet<'_>> { self.repo.worksheet(self.id) }
}
impl<'r> Worksheet<'r> {
    // Keep the method-local lifetime visible in rustdoc for the scoped input test.
    #[allow(clippy::needless_lifetimes)]
    pub fn contains_mark<'a>(&mut self, state_: &'a [u8], enabled: Option<bool>) -> bool {
        sheet_step(7);
        self.marks[0] = self.marks[0].wrapping_add(1);
        enabled.unwrap_or(true) && state_.contains(&self.marks[0])
    }
    pub fn remaining(&self, seed: u32) -> std::io::Result<Option<u32>> {
        sheet_step(6);
        if seed == 7 { return Err(std::io::Error::other("reading")); }
        Ok(self.value.checked_sub(seed))
    }
    pub fn trace(&self) -> u32 { self.value }
    pub fn preview(&self, seed: u8) -> std::io::Result<Option<&[u8]>> {
        sheet_step(8);
        if seed == 9 { return Err(std::io::Error::other("preview")); }
        Ok(self.marks.get(usize::from(seed)..))
    }
    pub fn unreadable(&self) -> Option<Result<u8, Bits>> { Some(Err(Bits(self.value))) }
    pub fn static_query(&self, _: &'static [u8]) -> bool { true }
    pub fn adjust(&mut self, apply: impl FnOnce(&mut Branch)) -> &mut Self {
        sheet_step(5);
        let mut options = Branch::new().with_value(self.value.to_le_bytes()[0]);
        if self.value != 4 { apply(&mut options); }
        let value = u32::from(options.value());
        if self.value == 3 {
            self.child.insert(Box::new(Self { owner: self.owner, value: value + 20, marks: self.marks, child: None }))
        } else { self.value = value; self }
    }
    pub fn repeat(&mut self, mut apply: impl FnMut(&mut Branch)) -> &mut Self {
        let mut options = Branch::new();
        apply(&mut options); apply(&mut options); self
    }
    pub fn read_peer(&mut self, peer: &Item<'_>) -> std::io::Result<PlainInspection> {
        sheet_step(8);
        if peer.id() == 7 { return Err(std::io::Error::other("peer read")); }
        Ok(PlainInspection { number: self.value.wrapping_add(peer.id()).to_le_bytes()[0] })
    }
    pub fn read_static_peer(&mut self, peer: &'static Item<'static>) -> std::io::Result<PlainInspection> { self.read_peer(peer) }
    pub fn marks(&mut self) -> ShelfMatches<'r, '_> {
        sheet_step(5); ShelfMatches { host: self.owner, bytes: self.marks.iter() }
    }
    pub fn marks_from(&mut self, offset: u8) -> std::io::Result<ShelfMatches<'r, '_>> {
        sheet_step(6);
        let marks = self.marks.get(usize::from(offset)..).ok_or_else(|| std::io::Error::other("offset"))?;
        Ok(ShelfMatches { host: self.owner, bytes: marks.iter() })
    }
    pub fn opaque_marks(&mut self) -> Result<ShelfMatches<'r, '_>, Bits> { Err(Bits(4)) }
    pub fn fixed_marks(&'static mut self) -> ShelfMatches<'r, 'static> { self.marks() }
    pub fn choose(&mut self, seed: u32) -> std::io::Result<&mut Self> {
        sheet_step(2);
        if seed == 7 { return Err(std::io::Error::other("edit")); }
        Ok(self.child.insert(Box::new(Self { owner: self.owner, value: seed, marks: [seed.to_le_bytes()[0], 5, 0], child: None })))
    }
    pub fn adopt(&mut self, state_: &Item<'r>) -> std::io::Result<&mut Self> {
        sheet_step(3); self.value = state_.id(); Ok(self)
    }
    pub fn seal(&mut self) -> std::io::Result<Item<'r>> {
        sheet_step(4); self.owner.find(self.value).ok_or_else(|| std::io::Error::other("finish"))
    }
    pub fn reserved(&mut self, value: u32) -> std::io::Result<&mut Self> { self.choose(value) }
    pub fn opaque(&mut self) -> Result<&mut Self, Bits> { Err(Bits(9)) }
    pub fn permanent_input(&mut self, _: &'static str) -> std::io::Result<&mut Self> { Ok(self) }
}
impl Worksheet<'static> {
    pub fn specialized(&mut self, value: u32) -> std::io::Result<&mut Self> { self.choose(value) }
}
pub struct AttachedListing<'r> { pub host: &'r Repo, pub contents: Listing }
impl AttachedListing<'_> {
    pub fn number(&self) -> u32 { self.contents.names[0].strip_prefix("sample-").and_then(|s| s.parse().ok()).unwrap_or(0) }
    pub fn checked_number(&self) -> std::io::Result<Option<u32>> {
        match self.number() { 5 => Err(std::io::Error::other("number")), 0 => Ok(None), n => Ok(Some(n)) }
    }
    pub fn piece(&self) -> Item<'_> { self.host.find(self.number() + 1).unwrap() }
    pub fn checked_piece(&self) -> std::io::Result<Item<'_>> {
        if self.number() == 5 { return Err(std::io::Error::other("missing piece")); }
        Ok(self.host.find(self.number() + 10).unwrap())
    }
    pub fn pieces(&self) -> impl Iterator<Item = Item<'_>> + '_ {
        (0..self.number() % 3).rev().map(|i| self.host.find(self.number() + i + 1).unwrap())
    }
    pub fn opaque_piece(&self) -> Result<Item<'_>, Bits> { Err(Bits(1)) }
    pub fn keyless_piece(&self) -> Config<'_> { self.host.config() }
    pub fn into_contents(self) -> Listing { self.contents }
}
impl AttachedListing<'static> {
    pub fn static_piece(&self) -> Item<'_> { self.piece() }
    pub fn static_contents(self) -> Listing { self.contents }
}
pub struct CatalogRows<'r> { host: &'r Repo, numbers: Box<dyn Iterator<Item = u32> + 'r> }
impl<'r> Iterator for CatalogRows<'r> {
    type Item = Result<AttachedListing<'r>, std::io::Error>;
    fn next(&mut self) -> Option<Self::Item> {
        let n = self.numbers.next()?;
        assert_ne!(n, 99, "read past early stop");
        if n == 13 { return Some(Err(std::io::Error::other("damaged catalog row"))); }
        let contents = Listing { entries: vec![], names: vec![format!("sample-{n}")] };
        Some(Ok(AttachedListing { host: self.host, contents }))
    }
}
impl<'r> Shelf<'r> {
    pub fn backwards(mut self) -> Self { self.1.reverse(); self }
    pub fn reverse_if(self, toggle: impl Into<Option<bool>>) -> Self {
        if toggle.into().unwrap_or(true) { self.backwards() } else { self }
    }
    pub fn select_mode(mut self, mode: mode::Mode) -> Self {
        match mode { mode::Mode::Read => {}, mode::Mode::Write => self.1.sort(), mode::Mode::Admin() => self.1.truncate(1) };
        self
    }
    pub fn omit(mut self, visitor: impl IntoIterator<Item = impl Into<Bits>>) -> Self {
        let omitted: Vec<_> = visitor.into_iter().map(|v| v.into().0).collect();
        self.1.retain(|v| !omitted.contains(v));
        self
    }
    pub fn borrowed_toggle(self, _: &'static bool) -> Self { self }
    pub fn read_all(self) -> Result<CatalogRows<'r>, std::io::Error> {
        if self.1.first() == Some(&23) { return Err(std::io::Error::other("cannot open catalog")); }
        Ok(CatalogRows { host: self.0, numbers: Box::new(self.1.into_iter()) })
    }
    pub fn retaining<F>(self, predicate: F) -> std::io::Result<CatalogRows<'r>> where F: FnMut(&u32) -> bool + 'r {
        let rows = self.read_all()?;
        Ok(CatalogRows { host: rows.host, numbers: Box::new(rows.numbers.filter(predicate)) })
    }
    pub fn retain_first_if(self, decide: impl for<'check> FnOnce(&'check [u8]) -> bool + 'r) -> std::io::Result<CatalogRows<'r>> {
        let rows = self.read_all()?;
        let mut first = Some(decide);
        Ok(CatalogRows { host: rows.host, numbers: Box::new(rows.numbers.filter(move |n| first.take().is_none_or(|f| f(&n.to_le_bytes())))) })
    }
    pub fn permanent(self, _: impl FnMut(&u32) -> bool + 'static) -> std::io::Result<CatalogRows<'r>> { self.read_all() }
    pub fn threaded(self, _: impl Fn(&u32) -> bool + Send + 'r) -> std::io::Result<CatalogRows<'r>> { self.read_all() }
    pub fn mutable_input(self, _: impl FnMut(&mut u32) -> bool + 'r) -> std::io::Result<CatalogRows<'r>> { self.read_all() }
    pub fn opaque_rows(self) -> Result<CatalogRows<'r>, Bits> { Err(Bits(1)) }
}
impl Shelf<'static> {
    pub fn permanent_order(self) -> Self { self }
}
impl Repo {
    pub fn visit_catalog_read_all_piece(&self) -> u32 { 89 }
    pub fn visit_catalog_backwards_read_all_into_contents(&self) -> u32 { 37 }
    pub fn catalog(&self) -> Shelf<'_> { Shelf(self, vec![2, 13, 5]) }
    pub fn catalog_for(&self, visitor: impl IntoIterator<Item = impl Into<Bits>>) -> Shelf<'_> {
        Shelf(self, visitor.into_iter().map(|n| n.into().0).collect())
    }
    pub fn permanent_catalog(&'static self) -> Shelf<'static> { self.catalog() }
    pub fn borrowed_catalog(&self, _: impl IntoIterator<Item = &'static str>) -> Shelf<'_> { self.catalog() }
    pub fn reserved_catalog(&self) -> Shelf<'_> { self.catalog() }
    pub fn visit_reserved_catalog_read_all_into_contents(&self) -> u32 { 41 }
}
impl Item<'_> {
    pub fn catalog(&self) -> Shelf<'_> { Shelf(self.repo, vec![self.id, 13, self.id + 7]) }
}
pub struct ShelfRows<'s, 'r> { shelf: &'s Shelf<'r>, next: u8, first_only: bool }
#[repr(transparent)]
pub struct QueryBytes([u8]);
impl<'a> TryFrom<&'a [u8]> for &'a QueryBytes {
    type Error = std::io::Error;
    fn try_from(bytes: &'a [u8]) -> Result<Self, Self::Error> {
        if bytes.first() == Some(&b'!') { return Err(std::io::Error::other("invalid query")); }
        // SAFETY: QueryBytes is transparent over [u8] and has no additional validity requirements.
        Ok(unsafe { &*(bytes as *const [u8] as *const QueryBytes) })
    }
}
pub struct ShelfMatches<'r, 'q> { host: &'r Repo, bytes: std::slice::Iter<'q, u8> }
impl<'r> ShelfMatches<'r, '_> {
    pub fn peek(&self, offset: u8) -> Option<u8> { sheet_step(8); self.bytes.as_slice().get(usize::from(offset)).copied() }
    pub fn advance(&mut self, offset: u8) -> std::io::Result<&mut Self> {
        sheet_step(7);
        for _ in 0..offset { self.bytes.next().ok_or_else(|| std::io::Error::other("advance"))?; }
        Ok(self)
    }
    pub fn read_mark(&mut self) -> std::io::Result<Item<'r>> {
        sheet_step(8);
        self.bytes.next().and_then(|v| self.host.find(u32::from(*v))).ok_or_else(|| std::io::Error::other("mark"))
    }
}
impl ShelfMatches<'_, '_> {
    pub fn tail(mut self) -> std::io::Result<Self> {
        if self.bytes.next() == Some(&0xdd) { return Err(std::io::Error::other("cannot skip marker")); }
        Ok(self)
    }
}
impl<'r> Iterator for ShelfMatches<'r, '_> {
    type Item = Result<AttachedListing<'r>, std::io::Error>;
    fn next(&mut self) -> Option<Self::Item> {
        let byte = self.bytes.next()?;
        let contents = Listing { entries: Vec::new(), names: vec![format!("{byte:02X}")] };
        Some(Ok(AttachedListing { host: self.host, contents }))
    }
}
thread_local! { static SHELF_CLOSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
impl Repo {
    pub fn shelf(&self) -> std::io::Result<Shelf<'_>> {
        if SHELF_CLOSED.replace(false) { Err(std::io::Error::other("shelf closed")) } else { Ok(Shelf(self, Vec::new())) }
    }
    pub fn visit_shelf_unavailable_tail(&self) -> u32 { 77 }
}
impl<'r> Shelf<'r> {
    pub fn matching<'q>(&self, visitor: impl TryInto<&'q QueryBytes, Error = std::io::Error>) -> std::io::Result<ShelfMatches<'r, 'q>> {
        Ok(ShelfMatches { host: self.0, bytes: visitor.try_into()?.0.iter() })
    }
    pub fn static_query(&self, _: impl TryInto<&'static QueryBytes, Error = std::io::Error>) -> std::io::Result<ShelfRows<'_, 'r>> { self.rows() }
    pub fn owner_query(&self, _: impl TryInto<&'r QueryBytes, Error = std::io::Error>) -> std::io::Result<ShelfRows<'_, 'r>> { self.rows() }
    pub fn other_query_error<'q>(&self, _: impl TryInto<&'q QueryBytes, Error = std::convert::Infallible>) -> std::io::Result<ShelfRows<'_, 'r>> { self.rows() }
    pub fn rows(&self) -> std::io::Result<ShelfRows<'_, 'r>> { Ok(ShelfRows { shelf: self, next: 0, first_only: false }) }
    pub fn fragile(&self) -> std::io::Result<ShelfRows<'_, 'r>> { Ok(ShelfRows { first_only: true, ..self.rows()? }) }
    pub fn unavailable(&self) -> std::io::Result<ShelfRows<'_, 'r>> {
        SHELF_CLOSED.set(true);
        Err(std::io::Error::other("unavailable listing"))
    }
    pub fn from_row(&self, _: usize) -> std::io::Result<ShelfRows<'_, 'r>> { self.rows() }
    pub fn exclusive(&mut self) -> std::io::Result<ShelfRows<'_, 'r>> { self.rows() }
    pub fn unprintable(&self) -> std::io::Result<UnprintableRows<'_, 'r>> { Ok(UnprintableRows(self.rows()?)) }
}
impl ShelfRows<'_, '_> {
    pub fn tail(self) -> std::io::Result<Self> {
        if self.first_only { return Err(std::io::Error::other("cannot skip fragile row")); }
        Ok(Self { next: 1, ..self })
    }
    pub fn offset(self, _: usize) -> std::io::Result<Self> { Ok(self) }
    pub fn typed<T: Default>(self) -> std::io::Result<Self> { Ok(self) }
    pub fn unprintable_tail(self) -> Result<Self, Vec<u8>> { Ok(self) }
    pub fn maybe_tail(self) -> std::io::Result<Option<Self>> { Ok(Some(self)) }
}
impl ShelfRows<'static, '_> {
    pub fn permanent(self) -> std::io::Result<Self> { Ok(self) }
}
impl<'r> Iterator for ShelfRows<'_, 'r> {
    type Item = Result<AttachedListing<'r>, Box<dyn std::error::Error + Send + Sync>>;
    fn next(&mut self) -> Option<Self::Item> {
        self.next += 1;
        assert!(!self.first_only || self.next == 1, "pulled after stop");
        let label = match self.next {
            1 => "first", 2 => return Some(Err(std::io::Error::other("damaged entry").into())),
            3 => "last", _ => return None,
        };
        Some(Ok(AttachedListing { host: self.shelf.0, contents: Listing { entries: Vec::new(), names: vec![label.into()] } }))
    }
}
pub struct UnprintableRows<'s, 'r>(ShelfRows<'s, 'r>);
impl<'r> Iterator for UnprintableRows<'_, 'r> {
    type Item = Result<AttachedListing<'r>, ()>;
    fn next(&mut self) -> Option<Self::Item> { self.0.next().map(|v| v.map_err(|_| ())) }
}

pub struct ReadingLog<'repo, 'seed, T> {
    repo: &'repo Repo,
    seed: Option<&'seed Level>,
    entries: Vec<T>,
}
pub struct EitherBuffer<'a, T: Clone>(&'a Repo, Vec<T>, u8);
impl<U: std::clone::Clone> EitherBuffer<'_, U> {
    pub fn mark(mut self, amount: u8) -> Self { sheet_step(2); self.2 = self.2.wrapping_add(amount); self }
}
impl<T> EitherBuffer<'_, T> where T: Clone {
    pub fn weigh(mut self, extra: impl Into<Option<PlainInspection>>) -> Self {
        sheet_step(3); self.2 = self.2.wrapping_mul(2).wrapping_add(extra.into().map_or(1, |v| v.number)); self
    }
    pub fn reserved(self) -> Self { self }
    pub fn borrowed(self, _: &PlainInspection) -> Self { self }
}
impl<T: Clone + AsRef<[u8]>> EitherBuffer<'_, T> { pub fn restricted(self) -> Self { self } }
impl EitherBuffer<'static, i16> { pub fn permanent(self) -> Self { self } }
impl Item<'_> {
    pub fn review_branch(&self, rounds: u8, apply: &mut dyn for<'a> FnMut(EitherBuffer<'a, i16>) -> EitherBuffer<'a, i16>) -> std::io::Result<Branch> {
        sheet_step(1);
        if rounds > 3 { return Err(std::io::Error::other("before adjustment")); }
        let mut value = self.id.to_le_bytes()[0];
        for _ in 0..rounds {
            let local = Repo;
            let returned = apply(EitherBuffer(&local, vec![1], value));
            assert!(std::ptr::eq(&local, returned.0));
            value = returned.2.wrapping_add(1);
        }
        sheet_step(4);
        if rounds == 3 { return Err(std::io::Error::other("after adjustments")); }
        Ok(Branch::new().with_value(value))
    }
    pub fn review_branch_with_reserved(&self) -> std::io::Result<Branch> { Ok(Branch::new().with_value(95)) }
    pub fn mismatched_branch(&self, _: &mut dyn for<'a> FnMut(EitherBuffer<'a, i16>) -> EitherBuffer<'a, i64>) -> std::io::Result<Branch> {
        unreachable!()
    }
    pub fn fixed_branch(&self, _: &mut dyn FnMut(EitherBuffer<'static, i16>) -> EitherBuffer<'static, i16>) -> std::io::Result<Branch> {
        unreachable!()
    }
}
impl Repo {
    pub fn reading_log<'seed, T>(&self, seed: Option<&'seed Level>) -> ReadingLog<'_, 'seed, T> {
        ReadingLog { repo: self, seed, entries: Vec::new() }
    }
    pub fn record_reading(&self, ledger: &mut ReadingLog<'_, '_, i32>, delta: i32) -> std::io::Result<i32> {
        assert!(std::ptr::eq(self, ledger.repo));
        ledger.entries.push(delta);
        if delta < 0 { return Err(std::io::Error::other("negative")); }
        Ok(self.readings_total(ledger))
    }
    pub fn readings_total(&self, ledger: &mut ReadingLog<'_, '_, i32>) -> i32 {
        i32::from(ledger.seed.map_or(0, Level::current)) + ledger.entries.iter().sum::<i32>()
    }
    pub fn static_reading_input(&self, _: &mut ReadingLog<'_, '_, i32>, _: &'static str) {}
    pub fn unspecified_recording<T>(&self, _: &mut ReadingLog<'_, '_, i32>) {}
    pub fn permanent_readings(&self, _: &mut ReadingLog<'static, 'static, i32>) {}
    pub fn either_ledger<T: Clone>(&self) -> EitherBuffer<'_, T> { EitherBuffer(self, Vec::new(), 0) }
    pub fn either_short(&self, l: &mut EitherBuffer<'_, i16>) -> usize { assert!(std::ptr::eq(self,l.0)); l.1.len() }
    pub fn either_long(&self, l: &mut EitherBuffer<'_, i64>) -> usize { l.1.len() }
}
"#;
    #[test]
    #[ignore = "runs cargo doc with the pinned nightly toolchain and builds the generated facade"]
    fn generate_emits_a_facade_that_builds_and_registers() {
        let dir = tempfile::tempdir().expect("temporary directory can be created");
        let root = dir.path();
        let core = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../core");
        let csharp = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../backend_csharp");
        let facade_manifest = format!(
            "[package]\nname = \"facade\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\ncrate-type = [\"rlib\", \"cdylib\"]\n\n[dependencies]\ndemo = {{ path = \"../demo\" }}\ninteroptopus = {{ package = \"interoptopus_mps\", path = {:?} }}\n\n[dev-dependencies]\ninteroptopus_csharp = {{ package = \"interoptopus_csharp_mps\", path = {:?} }}\ntempfile = \"3\"\n",
            core.display().to_string(),
            csharp.display().to_string()
        );
        let files = [
            ("Cargo.toml", "[workspace]\nmembers = [\"demo\", \"demo-gauges\", \"facade\"]\nresolver = \"3\"\n".to_owned()),
            ("demo/Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\ndemo-gauges = { path = \"../demo-gauges\" }\nsmallvec = \"1\"\nbitflags = \"2\"\n".to_owned()),
            ("demo/src/lib.rs", format!("{DEMO}\n{OWNED_DEMO}")),
            ("demo-gauges/Cargo.toml", "[package]\nname = \"demo-gauges\"\nversion = \"0.1.0\"\nedition = \"2024\"\n".to_owned()),
            ("demo-gauges/src/lib.rs", r#"
pub struct Scale(i32);
#[derive(Clone, Copy)]
pub enum SampleEnd { First, Last }
impl SampleEnd {
    pub fn code(self) -> u8 { match self { Self::First => 3, Self::Last => 7 } }
}
pub enum Sample { Empty, Bytes(Vec<u8>), Cropped { length: usize } }
impl Sample {
    pub fn consume(self) -> bool { matches!(self, Self::Empty) }
}
impl<'v> TryFrom<&'v str> for &'v Scale {
    type Error = std::io::Error;
    fn try_from(input: &'v str) -> Result<Self, Self::Error> {
        static ZERO: Scale = Scale(0);
        static HIGH: Scale = Scale(9);
        match input { "" => Ok(&ZERO), "échelle" => Ok(&HIGH), _ => Err(std::io::Error::other("unknown scale")) }
    }
}
impl Scale {
    pub fn scale_only(mut self) -> Self { self.0 = 17; self }
    pub fn new(value: i32) -> Self { Self(value) }
    pub fn raw_level(&self) -> i32 { self.0 }
    #[allow(non_snake_case)]
    pub fn rawLevel(&self, query: &str) -> usize { query.len() }
    pub fn strip_marker<'q>(&self, query: &'q [u8]) -> Option<&'q [u8]> { query.strip_prefix(&[255]) }
    #[allow(non_snake_case)]
    pub fn stripMarker(&self) -> Sample { Sample::Empty }
    pub fn sample_at(&self, query: &[u8], end: SampleEnd, limit: usize) -> Option<Sample> {
        if query.is_empty() { return Some(Sample::Empty); }
        match end {
            SampleEnd::First if limit == 0 => None,
            SampleEnd::First => Some(Sample::Bytes(query[..limit.min(query.len())].to_vec())),
            SampleEnd::Last => Some(Sample::Cropped { length: query.len().saturating_sub(limit) }),
        }
    }
    pub fn static_suffix(&self, _: &[u8], suffix: &'static str) -> usize { suffix.len() }
    pub fn data_argument(&self, _: Sample) -> bool { true }
    pub fn permanent_query(&self, _: &'static [u8]) -> bool { true }
    pub fn change_query(&mut self, _: &[u8]) -> bool { true }
    pub fn writable_query(&self, _: &mut [u8]) -> bool { true }
    pub fn next_level(&self) -> i32 { self.0.saturating_add(1) }
    pub fn clear(&mut self) { self.0 = 0; }
    pub fn permanent(&'static self) -> i32 { self.0 }
    /// # Safety
    /// The stored value must differ from `i32::MIN`.
    pub unsafe fn unchecked(&self) -> i32 { unsafe { self.0.checked_abs().unwrap_unchecked() } }
}
pub struct SampleQuery<'a> { pub text: &'a str, pub data: &'a [u8] }
pub struct Tape<'a> { mode: &'a u32, buffer: Vec<u8> }
pub struct Samples<'a>(std::slice::Iter<'a, u8>);
pub struct BackRows<'a, R>(std::slice::Iter<'a, u8>, std::marker::PhantomData<R>);
impl<'a> Tape<'a> {
    pub fn new(mode: &'a u32) -> Self { Self { mode, buffer: Vec::new() } }
    fn load(&mut self) -> std::io::Result<bool> {
        match self.mode {
            1 => Ok(false), 2 => Ok(true), 3 => Err(std::io::Error::other("unreadable tape")),
            _ => { self.buffer.extend_from_slice(&[17, 255, 0, 9]); Ok(true) }
        }
    }
    pub fn samples(&mut self) -> std::io::Result<Option<Samples<'_>>> {
        Ok(self.load()?.then(|| Samples(self.buffer.iter())))
    }
    pub fn latest(&mut self) -> std::io::Result<Option<BackRows<'_, Unread>>> {
        Ok(self.load()?.then(|| BackRows(self.buffer.iter(), std::marker::PhantomData)))
    }
    pub fn missing_bound(&mut self) -> std::io::Result<Option<BackRows<'_, Reading>>> { Ok(None) }
    pub fn duplicate_rows(&mut self) -> std::io::Result<Option<Samples<'_>>> { self.samples() }
    #[allow(non_snake_case)]
    pub fn duplicateRows(&mut self) -> std::io::Result<Option<Samples<'_>>> { self.samples() }
    pub fn needs_offset(&mut self, _: u32) -> std::io::Result<Option<Samples<'_>>> { self.samples() }
    pub fn pinned(&'static mut self) -> std::io::Result<Option<Samples<'static>>> { self.samples() }
}
impl<'a> Iterator for Samples<'a> {
    type Item = Result<SampleQuery<'a>, std::io::Error>;
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(|b| if *b == 255 { Err(std::io::Error::other("bad sample")) }
            else { Ok(SampleQuery { text: "sample", data: std::slice::from_ref(b) }) })
    }
}
impl<R: std::fmt::Display> Iterator for BackRows<'_, R> {
    type Item = Result<Reading, std::io::Error>;
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next_back().map(|&b| if b == 255 { Err(std::io::Error::other("bad sample")) }
            else { Ok(Reading { value: i32::from(b), bytes: vec![b], note: None }) })
    }
}
pub type PermanentSample = SampleQuery<'static>;
#[derive(Clone)]
pub struct SampleBytes(Vec<u8>);
impl AsRef<[u8]> for SampleBytes {
    fn as_ref(&self) -> &[u8] { &self.0 }
}
pub struct SampleView<'a> {
    pub label: Option<&'a str>,
    pub bytes: std::borrow::Cow<'a, [u8]>,
    pub key: std::borrow::Cow<'a, SampleBytes>,
    pub level: i32,
}
#[repr(C, packed)]
pub struct PackedSample<'a> { pub data: &'a [u8] }
pub struct Mark { octets: Vec<u8>, label: Option<String>, scale: Scale }
impl std::ops::Deref for Mark {
    type Target = Scale;
    fn deref(&self) -> &Scale { &self.scale }
}
impl Mark {
    pub fn read_sample(&self, query: SampleQuery<'_>) -> Reading {
        Reading { value: self.scale.raw_level(), bytes: query.data.to_vec(), note: Some(query.text.to_owned()) }
    }
    pub fn find_sample(&self, query: SampleQuery<'_>) -> Option<Reading> {
        (!query.data.is_empty()).then(|| self.read_sample(query))
    }
    pub fn hidden_sample(&self, query: SampleQuery<'_>) -> Reading { self.read_sample(query) }
    pub fn permanent_sample(&self, query: SampleQuery<'static>) -> Reading { self.read_sample(query) }
    pub fn aliased_sample(&self, query: PermanentSample) -> Reading { self.read_sample(query) }
    pub fn borrowed_sample<'a>(&self, query: SampleQuery<'a>) -> SampleQuery<'a> { query }
    pub fn sample_view<'a>(&'a self, query: SampleQuery<'a>) -> Option<SampleView<'a>> {
        use std::borrow::Cow;
        let (label, bytes) = match query.text {
            "miss" => return None,
            "receiver" => (self.label(), Cow::Borrowed(self.octets())),
            "owned" => (None, Cow::Owned(query.data.iter().rev().copied().collect())),
            _ => (Some(query.text), Cow::Borrowed(query.data)),
        };
        static EMPTY: SampleBytes = SampleBytes(Vec::new());
        let key = if query.text == "receiver" { Cow::Borrowed(&EMPTY) } else { Cow::Owned(SampleBytes(query.data.to_vec())) };
        Some(SampleView { label, bytes, key, level: self.scale.raw_level() })
    }
    pub fn packed_sample<'a>(&self, query: SampleQuery<'a>) -> PackedSample<'a> { PackedSample { data: query.data } }
    #[allow(non_snake_case)]
    pub fn readSample<'a>(&self, query: SampleQuery<'a>) -> SampleQuery<'a> { query }
    pub fn receiver_sample(&self, _: SampleQuery<'_>) -> Option<&str> { self.label() }
    #[allow(non_snake_case)]
    pub fn nextLevel(&self, query: SampleQuery<'_>) -> Reading { self.read_sample(query) }
    pub fn retune(mut self, step: i32) -> Mark { self.scale = Scale::new(step); self }
    pub fn sample() -> Self { Self { octets: vec![0, 0xff, 7], label: Some("café".into()), scale: Scale::new(-12) } }
    pub fn next_level(&self, step: i32) -> i32 { self.scale.raw_level().saturating_add(step) }
    pub fn octets(&self) -> &[u8] { &self.octets }
    pub fn label(&self) -> Option<&str> { self.label.as_deref() }
    #[allow(non_snake_case)]
    pub fn labelSpan(&self, bound: usize) -> usize { bound }
    pub fn label_span(&self, text: &str) -> Option<std::ops::Range<usize>> {
        self.label.as_ref()?.find(text).map(|start| start..start + text.len())
    }
}
#[allow(non_snake_case)]
pub struct Calibration {
    pub guard: std::sync::Mutex<u32>,
    pub number: u32,
    pub caption: Option<String>,
    pub bytes: Vec<u8>,
    pub r#match: u16,
    pub readings: Vec<Reading>,
    pub selected: Option<Reading>,
    pub pairs: Vec<(String, Vec<u8>)>,
    pub children: Vec<Calibration>,
    pub locked: Vec<std::sync::Mutex<u32>>,
    pub suppressed: u8,
    #[deprecated] pub obsolete: u8,
    pub dispose: u8,
    pub level_value: u8,
    pub levelValue: u8,
    pub repo_calibration: u8,
}
pub type CalibrationStep = u32;
pub type AdjustedCalibration = Calibration;
impl Calibration {
    pub fn advance(mut self, step: CalibrationStep) -> Self {
        self.number = self.number.wrapping_add(step);
        let hidden = self.guard.get_mut().unwrap();
        *hidden = hidden.wrapping_add(self.number);
        self
    }
    pub fn rewind(mut self) -> AdjustedCalibration { self.bytes.reverse(); self }
    pub fn number(self) -> Self { self }
    #[allow(non_snake_case)] pub fn repoCalibration(self) -> Self { self }
    pub fn set_dial(self) -> Self { self }
    #[allow(non_snake_case)] pub fn setDial(self) -> Self { self }
    pub fn conditional(self) -> Option<Self> { Some(self) }
    pub fn constrained(self) -> Self where Self: Sized { self }
    pub fn generic_dial<T>(self) -> Self { self }
    pub async fn deferred_dial(self) -> Self { self }
    /// # Safety
    /// The calibration number must be nonzero.
    pub unsafe fn unchecked_dial(self) -> Self { self }
    #[allow(deprecated)]
    pub fn new(mode: u8) -> Self {
        Self { guard: std::sync::Mutex::new(80 + u32::from(mode)), number: u32::from(mode),
            caption: (mode == 2).then(|| "café".to_owned()), bytes: vec![mode, 0xff, 0],
            readings: Readings::new(mode == 1).0, selected: Readings::new(mode == 1).0.pop(),
            pairs: if mode == 1 { vec![] } else { vec![("k".into(), vec![3, 0xff]), ("k".into(), vec![])] },
            children: vec![], locked: vec![],
            r#match: 20, suppressed: 8, obsolete: 3, dispose: 4, level_value: 5, levelValue: 6, repo_calibration: 7 }
    }
}
#[repr(C, packed)]
pub struct PackedProbe { pub number: u32, pub callback: fn(u8) -> u8 }
pub struct CalibrationPairsField { pub number: u32 }
pub struct LocalProbe { pub number: u32, pub local: std::rc::Rc<u8> }
pub struct Counter(u32);
impl Counter {
    pub fn new(start: u32) -> Self { Self(start) }
    pub fn step(&mut self) -> u32 { self.0 += 1; self.0 }
    pub fn reset(&mut self) { self.0 = 0; }
}
pub struct Reading { pub value: i32, pub bytes: Vec<u8>, pub note: Option<String> }
impl Reading {
    pub fn octets(&self) -> &[u8] { &self.bytes }
    pub fn caption(&self) -> Option<&str> { self.note.as_deref().filter(|text| !text.is_empty()) }
    pub fn extent(&self) -> std::ops::Range<usize> { 1..self.bytes.len() }
    pub fn permanent(&'static self) -> usize { self.bytes.len() }
    pub fn change(&mut self) -> i32 { self.value += 1; self.value }
    pub fn hidden_value(&self) -> i32 { self.value }
    pub fn ignored_value(&self) -> i32 { self.value }
    pub fn data_len(&self) -> usize { self.bytes.len() }
    #[allow(non_snake_case)] pub fn dataLen(&self) -> usize { self.bytes.len() }
}
pub struct Readings(Vec<Reading>);
impl Readings {
    pub fn new(empty: bool) -> Self {
        Self(if empty { vec![] } else { vec![
            Reading { value: 4, bytes: vec![0xff, 0], note: None },
            Reading { value: -9, bytes: vec![], note: Some("café".into()) },
            Reading { value: 4, bytes: vec![0xff, 0], note: None },
        ] })
    }
    pub fn packets_up_to(&self, limit: u8) -> impl Iterator<Item = &[u8]> { self.packets().take(usize::from(limit)) }
    pub fn packets(&self) -> impl Iterator<Item = &[u8]> { self.0.iter().map(|r| r.bytes.as_slice()) }
    pub fn mutable_packets(&mut self) -> impl Iterator<Item = &mut [u8]> { self.0.iter_mut().map(|r| r.bytes.as_mut_slice()) }
    pub fn labels(&self) -> impl Iterator<Item = std::ffi::OsString> { self.0.iter().map(|r| r.value.to_string().into()) }
    pub fn blocked(&self) -> impl Iterator<Item = &[u8]> { self.packets() }
    pub fn visit_blocked(&self) -> usize { self.0.len() }
    pub fn rows(&self) -> &[Reading] { &self.0 }
    pub fn maybe_rows(&self) -> Option<&[Reading]> { (!self.0.is_empty()).then_some(self.rows()) }
    pub fn first_owned(&self) -> Option<Reading> {
        self.0.first().map(|r| Reading { value: r.value, bytes: r.bytes.clone(), note: r.note.clone() })
    }
    pub fn require_rows(&self) -> Result<(), Unread> { self.0.first().map(|_| ()).ok_or(Unread(0)) }
    pub fn opaque_error(&self) -> Result<(), Mark> { self.0.first().map(|_| ()).ok_or_else(Mark::sample) }
    pub fn incomplete(&self) -> Calibration { Calibration::new(2) }
    pub fn repo_readings(&self) -> usize { self.0.len() }
}
pub struct Unread(u8);
impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{} unread", self.0) }
}
impl Unread {
    pub fn sample() -> Self { Self(3) }
    #[deprecated] pub fn old(&self) -> u8 { self.0 }
    pub fn permanent(&'static self) -> u8 { self.0 }
    pub fn set_permanently(&'static mut self) { self.0 = 0; }
    pub fn mutable(&mut self) -> &mut u8 { &mut self.0 }
    pub fn opaque_slice(&self) -> &[Scale] { &[] }
}
pub struct Local(std::rc::Rc<u8>);
impl Local {
    pub fn sample() -> Self { Self(std::rc::Rc::new(4)) }
    pub fn read(&self) -> u8 { *self.0 }
}"#.to_owned()),
            ("facade/Cargo.toml", facade_manifest),
            ("facade/src/lib.rs", FACADE_LIB.to_owned()),
            ("facade/src/runtime.rs", FACADE_RUNTIME.to_owned()),
        ];
        for (relative, content) in files {
            let path = root.join(relative);
            fs::create_dir_all(path.parent().expect("files have a parent")).expect("directories can be created");
            fs::write(path, content).expect("files can be written");
        }
        let cargo = |args: &[&str]| {
            std::process::Command::new("cargo")
                .arg("+nightly-2026-07-18")
                .args(args)
                .arg("--manifest-path")
                .arg(root.join("Cargo.toml"))
                .status()
                .expect("cargo runs")
                .success()
        };
        // Start the isolated fixture with the workspace's versions for the pinned compiler.
        fs::copy(core.join("../../Cargo.lock"), root.join("Cargo.lock")).expect("copy workspace dependency versions");
        assert!(cargo(&["fetch", "--offline"]));
        let extracted = extract(&ExtractRequest {
            workspace_manifest: root.join("Cargo.toml"),
            root_crate: "demo".to_owned(),
            crate_prefix: "demo".to_owned(),
            features: Vec::new(),
            toolchain: "nightly-2026-07-18".to_owned(),
            cache_dir: root.join("cache"),
        })
        .expect("the workspace is documented");
        let manifest_path = root.join("manifest.json");
        let configuration =
            r#"{"configuration": {"type_map": {"demo::Repo": "handle", "demo::SampleCounter": "handle", "demo::Name": "string", "demo::schema::Key": "bytes", "demo::Bits": {"custom": {"ffi": "u32", "into_rust": "bits", "into_ffi": "bits_out"}}, "demo::Config": {"keyed": {"handle": "demo::Repo", "rebuild": "{handle}.config()"}}, "demo::Item": {"keyed": {"handle": "demo::Repo", "key": "u32", "rebuild": "{handle}.find({key}).ok_or(\"unknown item\")", "fallible": true, "key_of": "{value}.id()"}}, "demo::builder::Options": "owned", "demo_gauges::SampleBytes": "bytes"}, "vector_helpers": "generated", "exclude_paths": ["demo::schema", "demo::flags", "demo::gauges::Calibration::suppressed", "demo_gauges::Mark::hidden_sample", "demo_gauges::Reading::hidden_value", "demo::gauges::Reading::ignored_value", "demo::Item::default_sample"], "rust_output": "facade/src/generated"}}"#;
        fs::write(&manifest_path, configuration).expect("the manifest can be written");
        let rustdoc_json = extracted.crates[0].json.clone();
        let deps: Vec<_> = extracted.crates.iter().skip(1).map(|c| c.json.clone()).collect();
        assert_eq!(deps.len(), 1, "the re-exported dependency is documented");
        let analysis = AnalyzeRequest { rustdoc_json: rustdoc_json.clone(), manifest: Some(manifest_path.clone()), dependency_json: deps.clone(), probe: None };
        analyze(&analysis).expect("the surface is analyzed");
        let mut manifest = Manifest::read(&manifest_path).expect("the manifest reads back");
        let status = |path: &str| manifest.items.iter().find(|item| item.path == path).unwrap().status;
        assert_eq!(status("demo::PairView::into_event"), Status::Ready);
        // Rust permits Copy for a single lifetime specialization. Erasing that lifetime
        // from the trait reference must not make the by-value method callable on local data.
        {
            use rustdoc_types::{GenericArg, GenericArgs, ItemEnum, Type};
            let mut doc: Crate = serde_json::from_slice(&fs::read(&rustdoc_json).unwrap()).unwrap();
            let id = |path: &str| *doc.paths.iter().find(|(_, item)| item.path.join("::") == path).unwrap().0;
            let (pair, copy) = (id("demo::PairView"), id("core::marker::Copy"));
            let args = doc.index.values_mut().find_map(|item| {
                let ItemEnum::Impl(imp) = &mut item.inner else { return None };
                let Type::ResolvedPath(target) = &mut imp.for_ else { return None };
                if target.id != pair || imp.trait_.as_ref()?.id != copy { return None; }
                let GenericArgs::AngleBracketed { args, .. } = target.args.as_deref_mut()? else { return None };
                Some(args)
            }).unwrap();
            args[0] = GenericArg::Lifetime("'static".into());
            let (facts, _) = dependencies(&doc, &deps).unwrap();
            for path in ["demo::Listing", "demo::Window"] {
                assert!(facts.full_slice_indexes.contains_key(path), "full-range slice on {path}");
            }
            for path in ["demo::Name", "demo::schema::Key", "demo::Slots"] {
                assert!(!facts.full_slice_indexes.contains_key(path), "wrong output, additional bound or specialized receiver on {path}");
            }
            let renderer = render::Renderer::new(&doc);
            let functions = surface::collect(&doc, &renderer, &facts);
            let classifier = classifier_for(&doc, &manifest.configuration, &renderer, &facts, &functions, &[]).unwrap();
            let method = |name: &str| functions.iter().find(|f| f.path == format!("demo::PairView::{name}")).unwrap();
            assert!(classifier.mirror_owner(method("into_event")).is_none());
            assert!(classifier.mirror_owner(method("score")).is_some());
        }
        for path in ["demo::Repo::window", "demo::Repo::window_pair", "demo::Repo::config_window", "demo::Repo::small_value", "demo::Repo::small_pair"] {
            assert_eq!(status(path), Status::Ready, "{path}");
        }
        let clash = manifest.items.iter().find(|item| item.path == "demo::Config::window").unwrap();
        assert_eq!(clash.reasons, ["name_clash: its member name `config_window` is taken by `demo::Repo::config_window`"]);
        for path in ["demo::take_window", "demo::borrowed_window", "demo::typed_window", "demo::permanent_window", "demo::permanent_small", "demo::mutable_small"] {
            assert_eq!(status(path), Status::Unresolved, "{path}");
        }
        for name in ["demo::prepare_draft", "demo::TicketDraft::build"] {
            assert_eq!(status(name), Status::Ready, "owned factory {name}");
        }
        let ambiguous = root.join("draft-targets.json");
        let mut trial = manifest.clone();
        trial.configuration.type_map.insert("demo::Bits".into(), Mapping::Handle);
        trial.write(&ambiguous).unwrap();
        analyze(&AnalyzeRequest { rustdoc_json: rustdoc_json.clone(), manifest: Some(ambiguous.clone()), dependency_json: deps.clone(), probe: None }).unwrap();
        assert_eq!(Manifest::read(&ambiguous).unwrap().items.iter().find(|i| i.path == "demo::prepare_draft").unwrap().status,
            Status::Unresolved, "both mapped handles implement From<TicketDraft>");
        for (label, only_static) in [("ambiguous", false), ("specialized", true)] {
            let path = root.join(format!("{label}.json"));
            let mut trial = manifest.clone();
            if only_static {
                trial.configuration.type_map.remove("demo::schema::Key");
                trial.configuration.type_map.insert("demo::Bits".to_owned(), Mapping::Bytes);
            } else {
                trial.configuration.type_map.insert("demo::Name".to_owned(), Mapping::Bytes);
            }
            trial.write(&path).unwrap();
            analyze(&AnalyzeRequest { rustdoc_json: rustdoc_json.clone(), manifest: Some(path.clone()), dependency_json: deps.clone(), probe: None }).unwrap();
            let trial = Manifest::read(&path).unwrap();
            assert_eq!(trial.items.iter().find(|item| item.path == "demo::Repo::window_pair").unwrap().status, Status::Unresolved, "{label}");
            if !only_static {
                assert_eq!(trial.items.iter().find(|item| item.path == "demo::parsed_total").unwrap().status, Status::Unresolved, "two byte parsers");
            }
        }
        for path in ["demo::Branch::select", "demo::parsed_total"] {
            assert_eq!(status(path), Status::Ready, "{path}");
        }
        for path in ["demo::Branch::retained", "demo::Branch::with_peer", "demo::mut_input", "demo::static_input"] {
            assert_eq!(status(path), Status::Unresolved, "{path}");
        }
        for path in ["demo::Level::increment", "demo::Level::current", "demo::Repo::ledger", "demo::Repo::update_ledger", "demo::Ledger::total"] {
            assert_eq!(status(path), Status::Ready, "{path}");
        }
        for path in ["demo::ShadowedDefault::advance", "demo::ShadowedDefault::default_", "demo::Repo::two_ledgers", "demo::Repo::retained_ledger", "demo::Repo::aliased_ledger"] {
            assert_eq!(status(path), Status::Unresolved, "{path}");
        }
        for path in ["packet", "page_value", "totals", "count_map"] {
            assert_eq!(status(&format!("demo::Repo::{path}")), Status::Ready, "{path}");
        }
        for path in ["static_page", "aliased_page", "mutable_page", "alpha", "beta", "ambiguous_value", "take_counts"] {
            assert_eq!(status(&format!("demo::Repo::{path}")), Status::Unresolved, "{path}");
        }
        for path in ["demo::Repo::select_level", "demo::SelectedLevel::finish", "demo::Repo::inspect",
            "demo::RepoInspect::answer", "demo::Repo::plain_inspection", "demo::PlainInspection::answer", "demo::PlainInspection::weigh"] {
            assert_eq!(status(path), Status::Ready, "{path}");
        }
        for path in ["demo::OrphanLevel::finish", "demo::LocalLevel::finish", "demo::Repo::local_level"] {
            assert_eq!(status(path), Status::Unresolved, "{path}");
        }
        for name in ["weight", "maybe_weight", "weighted", "required_weight"] {
            assert_eq!(status(&format!("demo::Repo::{name}")), Status::Ready, "{name}");
        }
        for name in ["permanent_weight", "aliased_weight", "mutable_weight", "orphan_weight", "local_weight", "weigh_local"] {
            assert_eq!(status(&format!("demo::Repo::{name}")), Status::Unresolved, "{name}");
        }
        for path in ["demo::Repo::scale", "demo::Repo::take_mark", "demo::Repo::counter", "demo::Repo::readings", "demo::reading_batch", "demo::Repo::calibration", "demo::Repo::verify_calibration", "demo::Repo::complete_reading"] { assert_eq!(status(path), Status::Ready, "{path}"); }
        for path in ["demo::Repo::no_reader", "demo::Repo::local_scale", "demo::Repo::packed_probe", "demo::Repo::local_probe"] { assert_eq!(status(path), Status::Unresolved, "{path}"); }
        for path in ["demo::read_locator", "demo::read_slots"] { assert_eq!(status(path), Status::Ready, "{path}"); }
        for path in ["demo::static_locator", "demo::aliased_locator", "demo::mixed_slots", "demo::restricted_slots"] {
            assert_eq!(status(path), Status::Unresolved, "{path}");
        }
        assert_eq!(status("demo::Settings::enable"), Status::Ready);
        assert_eq!(status("demo::Settings::empty_repo"), Status::Ready);
        assert_eq!(status("demo::Settings::selected"), Status::Unresolved);
        assert_eq!(status("demo::Repo::typed_settings"), Status::Unresolved);
        assert_eq!(status("demo::OpaqueSortedValue::new"), Status::Unresolved);
        assert_eq!(status("demo::OpaqueSortedValue::increment"), Status::Unresolved);
        assert_eq!(status("demo::Worksheet::unreadable"), Status::Unresolved);
        for path in ["demo::Worksheet::preview", "demo::ShelfMatches::peek", "demo::AttachedListing::number", "demo::AttachedListing::checked_number"] {
            let item = manifest.items.iter().find(|item| item.path == path).expect(path);
            assert_eq!(item.status, Status::Ready, "{path}: {:?}", item.reasons);
        }
        assert_eq!(status("demo::builder::Options::enable"), Status::Ready);
        for method in ["revise", "transform"] { assert_eq!(status(&format!("demo::builder::Options::{method}")), Status::Ready); }
        for method in ["inspect_once", "copy_only"] { assert_eq!(status(&format!("demo::builder::Options::{method}")), Status::Unresolved); }
        let shared_factory = manifest.items.iter().find(|item| item.path == "demo::Repo::shared_token").unwrap();
        assert_eq!(shared_factory.status, Status::Ready, "{:?}", shared_factory.reasons);
        assert_eq!(status("demo::optional_token"), Status::Ready);
        assert_eq!(status("demo::Repo::optional_token"), Status::Ready);
        assert_eq!(status("demo::builder::Options::optional"), Status::Ready);
        assert_eq!(status("demo::builder::Options::keep_if"), Status::Unresolved);
        assert_eq!(status("demo::Config::settings"), Status::Ready);
        assert_eq!(status("demo::Item::optional_token"), Status::Ready);
        for path in ["demo::view_octets", "demo::Repo::join_octets", "demo::octet_settings", "demo::open", "demo::Repo::native_units", "demo::os_settings",
            "demo::after_prefix", "demo::Repo::read_pair", "demo::reader_settings",
            "demo::Repo::borrowed_options", "demo::builder::Options::defaults", "demo::maybe_options"] {
            assert_eq!(status(path), Status::Ready, "{path}");
        }
        for path in ["demo::sized_octets", "demo::mutable_octets", "demo::static_octets", "demo::bounded_octets",
            "demo::container_only", "demo::combined_octets", "demo::uninferred_octets", "demo::constrained_octets",
            "demo::return_generic_octets", "demo::Item::tied_octets", "demo::Item::fixed_octets", "demo::builder::open", "demo::Repo::open",
            "demo::static_os_name", "demo::permanent_os_alias", "demo::bounded_os_name", "demo::mutable_os_name", "demo::optional_os_name",
            "demo::uninferred_os_name", "demo::Item::tied_os_name", "demo::Item::fixed_os_name",
            "demo::retained_reader", "demo::seekable_reader", "demo::writable_reader", "demo::iterating_reader", "demo::returned_reader",
            "demo::optional_reader", "demo::coupled_reader", "demo::uninferred_reader", "demo::borrowed_reader", "demo::NativeRecord::open", "demo::Item::fixed_reader",
            "demo::Repo::static_options", "demo::mutable_options", "demo::borrowed_settings", "demo::nested_options", "demo::typed_options",
            "demo::permanent_options", "demo::PathOptions::static_options"] {
            assert_eq!(status(path), Status::Unresolved, "{path}");
        }
        for path in ["demo::repo", "demo::Repo::optional_reopen", "demo::Item::open_repo", "demo::builder::Options::into_optional_repo",
            "demo::Repo::borrowed_repo", "demo::Item::source_repo", "demo::Item::maybe_source_repo"] {
            assert_eq!(status(path), Status::Ready, "{path}");
        }
        for path in ["demo::nested_repo", "demo::Repo::uninferred_repo", "demo::Item::static_repo", "demo::builder::repo",
            "demo::Item::tied_source_repo", "demo::Item::fixed_source_repo", "demo::Item::nested_source_repo", "demo::permanent_source_repo"] {
            assert_eq!(status(path), Status::Unresolved, "{path}");
        }
        for path in ["demo::Item::fixed_token", "demo::Item::static_token", "demo::Item::tied_token", "demo::Item::constrained_token",
            "demo::Item::mut_token", "demo::Item::into_token", "demo::Item::with_item"] {
            assert_eq!(status(path), Status::Unresolved, "{path}");
        }
        for path in ["demo::local_snapshot", "demo::borrowed_snapshot", "demo::already_shared", "demo::colliding_token"] {
            assert_eq!(status(path), Status::Unresolved, "{path}");
        }
        {
            let excluded_factory = root.join("excluded-factory.json");
            let mut excluded = Manifest::read(&manifest_path).unwrap();
            for path in ["demo::Repo::settings", "demo::create_shared_token", "demo::Repo::shared_token"] {
                let factory = excluded.items.iter().find(|item| item.path == path).unwrap();
                excluded.decisions.push(Decision { path: factory.path.clone(), signature_hash: factory.signature_hash.clone(), kind: DecisionKind::Exclude, details: BTreeMap::new() });
            }
            excluded.write(&excluded_factory).unwrap();
            analyze(&AnalyzeRequest { rustdoc_json: rustdoc_json.clone(), manifest: Some(excluded_factory.clone()), dependency_json: deps.clone(), probe: None }).unwrap();
            let excluded = Manifest::read(&excluded_factory).unwrap();
            let builder = excluded.items.iter().find(|item| item.path == "demo::Settings::enable").unwrap();
            assert_eq!(builder.status, Status::Unresolved, "a factory requiring a prior instance cannot create the first one");
            assert_eq!(excluded.items.iter().find(|item| item.path == "demo::colliding_token").unwrap().status, Status::Ready,
                "the existing service keeps its name when another factory first becomes callable through a byte slice");
            let optional = excluded.items.iter().find(|item| item.path == "demo::Repo::optional_token").unwrap();
            assert_eq!(optional.status, Status::Ready, "an optional factory can create the first shared handle");
            let mut excluded = excluded;
            for path in ["demo::optional_token", "demo::Repo::optional_token"] {
                let factory = excluded.items.iter().find(|item| item.path == path).unwrap();
                excluded.decisions.push(Decision { path: factory.path.clone(), signature_hash: factory.signature_hash.clone(), kind: DecisionKind::Exclude, details: BTreeMap::new() });
            }
            excluded.write(&excluded_factory).unwrap();
            analyze(&AnalyzeRequest { rustdoc_json: rustdoc_json.clone(), manifest: Some(excluded_factory.clone()), dependency_json: deps.clone(), probe: None }).unwrap();
            let keyed_only = Manifest::read(&excluded_factory).unwrap();
            assert_eq!(keyed_only.items.iter().find(|item| item.path == "demo::Item::optional_token").unwrap().status, Status::Ready,
                "a reconstructed receiver can create the first shared handle");
            let mut slice_only = keyed_only;
            for path in ["demo::colliding_token", "demo::Config::settings"] {
                let factory = slice_only.items.iter().find(|item| item.path == path).unwrap();
                slice_only.decisions.push(Decision { path: factory.path.clone(), signature_hash: factory.signature_hash.clone(), kind: DecisionKind::Exclude, details: BTreeMap::new() });
            }
            slice_only.write(&excluded_factory).unwrap();
            analyze(&AnalyzeRequest { rustdoc_json: rustdoc_json.clone(), manifest: Some(excluded_factory.clone()), dependency_json: deps.clone(), probe: None }).unwrap();
            let slice_only = Manifest::read(&excluded_factory).unwrap();
            assert_eq!(slice_only.items.iter().find(|item| item.path == "demo::octet_settings").unwrap().status, Status::Ready,
                "a byte-slice factory can create the first owned service");
        }
        for path in ["demo::PathOptions::temporary", "demo::PathOptions::indexed", "demo::PathOptions::from_item"] {
            let item = manifest.items.iter().find(|item| item.path == path).expect("record factory");
            assert_eq!(item.status, Status::Ready, "{path}: {:?}", item.reasons);
            assert!(item.signature.ends_with(" -> Self"), "the manifest preserves the Rust signature");
        }
        let typed_default = manifest.items.iter().find(|item| item.path == "demo::PathOptions::typed_default").expect("generic factory");
        assert_eq!(typed_default.status, Status::Unresolved, "the caller has to choose T");
        for path in ["demo::permanent_item", "demo::bounded_item", "demo::typed_item"] {
            let item = manifest.items.iter().find(|item| item.path == path).expect("constrained keyed input");
            assert_eq!(item.status, Status::Unresolved, "{path} requires more than a reconstructed key");
        }

        for path in ["demo::named_into_label", "demo::combine_into_labels"] {
            let item = manifest.items.iter().find(|item| item.path == path).expect("identity input");
            assert_eq!(item.status, Status::Ready, "{path}: {:?}", item.reasons);
        }
        for suffix in ["static", "alias_static", "outlives", "clone", "forall", "linked", "linked_opaque", "uninferred"] {
            let path = format!("demo::into_label_{suffix}");
            let item = manifest.items.iter().find(|item| item.path == path).expect("constrained identity input");
            assert_eq!(item.status, Status::Unresolved, "{path} cannot use the record by identity");
        }

        for path in ["demo::permanent_label", "demo::bounded_label", "demo::permanent_label_alias"] {
            let item = manifest.items.iter().find(|item| item.path == path).expect("constrained borrowed record");
            assert_eq!(item.status, Status::Unresolved, "{path} requires storage beyond the call");
        }

        for path in ["demo::PathOptions::index_or_base", "demo::mode::Mode::label"] {
            let item = manifest.items.iter().find(|item| item.path == path).expect("value method");
            assert_eq!(item.status, Status::Ready, "{path}: {:?}", item.reasons);
            assert!(item.signature.contains("(&self"), "the manifest keeps the declared receiver");
        }
        let enabled = manifest.items.iter().find(|item| item.path == "demo::mode::Mode::enabled").expect("by-value enum method");
        assert_eq!(enabled.status, Status::Ready, "{:?}", enabled.reasons);
        assert!(enabled.signature.contains("(self,"));
        for path in ["demo::OpaqueSmallValue::total", "demo::PathOptions::permanent", "demo::PathOptions::permanent_name"] {
            let item = manifest.items.iter().find(|item| item.path == path).expect("ineligible value method");
            assert_eq!(item.status, Status::Unresolved, "{path} cannot be called on reconstructed inputs");
        }

        let paths = manifest.items.iter().find(|item| item.path == "demo::Repo::differential_paths").expect("path record method");
        assert_eq!(paths.status, Status::Ready, "path record input should be automatic: {:?}", paths.reasons);
        for path in ["demo::constrained_option", "demo::higher_ranked_option", "demo::static_option_alias"] {
            let item = manifest.items.iter().find(|item| item.path == path).expect("constrained option input");
            assert_eq!(item.status, Status::Unresolved, "{path} has obligations beyond Into<Option<T>>");
        }
        for path in ["demo::require_inclusive_range", "demo::unsupported_range"] {
            let item = manifest.items.iter().find(|item| item.path == path).expect("unsupported range item");
            assert_eq!(item.status, Status::Unresolved, "RangeInclusive and non-integer ranges are not inferred");
        }
        for path in ["demo::require_flags", "demo::wide_flags", "demo::handwritten_flags", "demo::flag_lookalike"] {
            let item = manifest.items.iter().find(|item| item.path == path).expect("flag fixture item");
            assert_eq!(item.status, Status::Unresolved, "{path} requires an explicit mapping");
        }
        for path in ["demo::require_map_pairs", "demo::unsupported_map"] {
            let item = manifest.items.iter().find(|item| item.path == path).expect("map blocker exists");
            assert_eq!(item.status, Status::Unresolved, "map inputs and opaque keys require a decision");
        }
        let set_input = manifest.items.iter().find(|item| item.path == "demo::require_sorted_numbers").expect("set input is listed");
        assert_eq!(set_input.status, Status::Unresolved, "set inputs require a separate policy");
        let unsupported = manifest.items.iter().find(|item| item.path == "demo::unsupported_sorted_values").expect("unmapped element is listed");
        assert_eq!(unsupported.status, Status::Unresolved, "an unmapped set element remains blocked");
        for path in ["demo::require_small_words", "demo::require_nonzero", "demo::unsupported_small"] {
            let item = manifest.items.iter().find(|item| item.path == path).expect("unresolved standard type surface");
            assert_eq!(item.status, Status::Unresolved, "smallvec inputs are not auto-converted, and nonzero inputs or unsupported elements need explicit policies");
        }
        let input = manifest.items.iter().find(|item| item.path == "demo::require_native_name").expect("input is listed");
        assert_eq!(input.status, Status::Unresolved, "opaque OS bytes are output-only");
        let refresh = manifest.items.iter().find(|item| item.path == "demo::Config::refresh").expect("the `&mut self` member is listed");
        assert_eq!(refresh.reasons, ["mut_handle: &mut self on a keyed handle loses its changes"], "undecided, it loses its changes");
        let clash = manifest.items.iter().find(|item| item.path == "demo::Config::name").expect("the clashing member is listed");
        assert_eq!(
            clash.reasons,
            ["name_clash: its member name `config_name` is taken by `demo::Repo::config_name`"],
            "a keyless member named like a method of the handle"
        );
        let decision = Decision { path: refresh.path.clone(), signature_hash: refresh.signature_hash.clone(), kind: DecisionKind::Rebuilt, details: BTreeMap::new() };
        manifest.decisions.push(decision);
        let branches = manifest.items.iter().find(|item| item.path == "demo::Repo::branches").expect("the iterator is listed");
        assert_eq!(branches.reasons, ["iterator: impl core::iter::traits::iterator::Iterator<Item = alloc::string::String>"], "undecided, an iterator waits");
        let decision = Decision { path: branches.path.clone(), signature_hash: branches.signature_hash.clone(), kind: DecisionKind::Collect, details: BTreeMap::new() };
        manifest.decisions.push(decision);
        let labels = manifest.items.iter().find(|item| item.path == "demo::collected_labels").expect("byte iterator");
        assert_eq!(labels.status, Status::Ready);
        manifest.decisions.push(Decision { path: labels.path.clone(), signature_hash: labels.signature_hash.clone(), kind: DecisionKind::Collect, details: BTreeMap::new() });
        manifest.write(&manifest_path).expect("the manifest can be written");
        analyze(&analysis).expect("the decision is analyzed");
        let request = GenerateRequest {
            rustdoc_json,
            manifest: manifest_path.clone(),
            worktree: root.to_path_buf(),
            partial: true,
            dependency_json: deps.clone(),
        };
        let complete = GenerateRequest { partial: false, ..request.clone() };
        assert_eq!(generate(&complete).unwrap_err().code, ErrorCode::NotReady, "items still await decisions");

        let generated = generate(&request).expect("the facade is generated");
        assert!(generated.written);
        assert_eq!(
            (generated.emitted, generated.pending),
            (308, 228),
            "fixture members emitted and items awaiting decisions"
        );
        let source = fs::read_to_string(&generated.rust_module).expect("the facade reads back");
        for member in ["worksheet_preview", "item_worksheet_choose_then_preview", "worksheet_marks_from_advance_then_peek",
            "visit_catalog_for_read_all_number", "visit_item_catalog_backwards_read_all_checked_number"] {
            assert!(source.contains(&format!("pub fn {member}(")), "{member}");
        }
        assert!(source.contains("pub fn demo_window_locate_via_from_workspace_with_defaults_flag("));
        assert!(!source.contains("demo_window_locate_via_fixed_workspace"));
        assert!(source.contains("pub fn demo_window_locate_via_from_workspace_with_defaults_view_has_marker("));
        assert!(source.contains("pub fn demo_window_locate_via_from_workspace_with_defaults_data_len("));
        assert!(source.contains("pub fn demo_window_locate_via_from_workspace_with_defaults_listing_contents_len("));
        assert!(!source.contains("demo_window_locate_via_from_workspace_with_defaults_view_permanent_marker"));
        assert!(!source.contains("demo_window_locate_via_from_workspace_with_defaults_borrowed"));
        assert_eq!(source.matches("pub fn revise_with_flipped(").count(), 1);
        for name in ["choose_rule", "choose_rule_with_keeps_even", "change_rule_with_keeps_odd", "revise_with_choose_rule",
            "transform_with_choose_rule_with_keeps_even", "decide_empty_with_zero_rule", "decide_pair_with_pair_rule"] {
            assert!(source.contains(&format!("pub fn {name}(")), "{name}");
        }
        assert_eq!(source.matches("pub fn choose_rule_with_keeps_odd(").count(), 1);
        for name in ["change_rule_with_static_rule", "change_rule_with_foreign_rule", "change_rule_with_zero_rule", "foreign_pointer", "revise_with_change_rule"] {
            assert!(!source.contains(&format!("pub fn {name}(")), "{name}");
        }
        for name in ["revise_with_toggle", "transform_with_flipped", "transform_with_from_path"] {
            assert!(source.contains(&format!("pub fn {name}(")), "{name}");
        }
        for name in ["revise_with_keep_if", "inspect_once_with_toggle", "copy_only_with_toggle"] {
            assert!(!source.contains(&format!("pub fn {name}(")), "{name}");
        }
        for entry in ["seeded_counter_doubled", "checked_counter_doubled", "checked_counter_reversed"] {
            assert!(source.contains(&format!("pub fn repo_{entry}_scoped(")), "{entry}");
        }
        assert!(!source.contains("pub fn repo_seeded_counter_reversed_scoped("));
        assert!(!source.contains("borrowed_counter_doubled_scoped("));
        assert_eq!(source.matches("pub struct SampleCounterConfiguredScope {").count(), 1);
        assert!(source.contains("pub fn sample_counter_configured_scope_sample_label("));
        assert!(source.contains("pub fn sample_counter_configured_scope_sample_pair("));
        assert_eq!(source.matches("pub struct SamplePairTuple {").count(), 1);
        for name in ["counter_with_options", "counter_bytes"] {
            assert!(!source.contains(&format!("pub fn sample_counter_configured_scope_{name}(")));
        }
        assert!(source.contains("pub fn counter_with_options("));
        assert!(source.contains("pub fn visit_counter_bytes("));
        for method in ["forward", "reverse"] {
            assert!(source.contains(&format!("pub fn item_survey_{method}_with_journal(")));
        }
        assert!(source.contains("<demo::Journal as std::default::Default>::default()"));
        assert_eq!(source.matches("pub fn item_survey_reserved_with_journal(").count(), 1);
        assert!(!source.contains("pub fn item_survey_ambiguous_"));
        assert!(!source.contains("pub fn item_survey_permanent_"));
        for builder in ["with_sample", "scale_sample"] {
            assert!(source.contains(&format!("pub fn item_{builder}_then_sample(")), "{builder}");
        }
        for builder in ["restricted_sample", "optional_sample", "permanent_sample"] {
            assert!(!source.contains(&format!("pub fn item_{builder}_then_sample(")), "{builder}");
        }
        assert_eq!(source.matches("pub fn item_reserved_sample_then_sample(").count(), 1);
        assert_eq!(source.matches("pub fn visit_catalog_read_all_piece(").count(), 1);
        for suffix in ["piece", "checked_piece", "collect_pieces"] {
            assert!(source.contains(&format!("pub fn visit_catalog_for_read_all_{suffix}(")));
            assert!(source.contains(&format!("pub fn visit_catalog_for_backwards_read_all_{suffix}(")));
        }
        for suffix in ["opaque_piece", "keyless_piece", "static_piece"] {
            assert!(!source.contains(&format!("pub fn visit_catalog_for_read_all_{suffix}(")));
        }
        for prefix in ["worksheet", "item_worksheet"] {
            for suffix in ["seal", "choose_then_seal", "adopt_then_seal"] {
                assert!(source.contains(&format!("pub fn {prefix}_{suffix}(")), "{prefix}_{suffix}");
            }
            for skipped in ["opaque", "permanent_input", "specialized"] {
                assert!(!source.contains(&format!("pub fn {prefix}_{skipped}_then_seal(")), "{skipped}");
            }
        }
        assert_eq!(source.matches("pub fn worksheet_reserved_then_seal(").count(), 1);
        assert!(source.contains("pub fn item_worksheet_reserved_then_seal("));
        for prefix in ["worksheet", "item_worksheet"] {
            assert!(source.contains(&format!("pub fn {prefix}_read_peer(")));
            assert!(source.contains(&format!("pub fn {prefix}_adjust_select_then_read_peer(")));
            assert_eq!(source.matches(&format!("pub fn {prefix}_adjust_tally_then_read_peer(")).count(), 1);
            for blocked in ["read_static_peer", "repeat_select_then_read_peer", "adjust_retained_then_read_peer", "adjust_with_peer_then_read_peer"] {
                assert!(!source.contains(&format!("pub fn {prefix}_{blocked}(")));
            }
        }
        assert!(source.contains("pub fn demo_pair_view_score(receiver: &PairView, first_repo: &Repo, first_repo_2: &Repo, second_repo: &Repo)"));
        assert!(source.contains("pub fn demo_pair_view_into_event(receiver: &PairView, first_repo: &Repo, first_repo_2: &Repo, second_repo: &Repo)"));
        assert!(!source.contains("pub fn demo_pair_view_static_score("));
        assert!(source.contains("/// `first_repo_2` supplies the owner for `Twins.1`."));
        for prefix in ["worksheet", "item_worksheet"] {
            for reader in ["contains_mark", "remaining"] { assert!(source.contains(&format!("pub fn {prefix}_{reader}("))); }
            assert!(!source.contains(&format!("pub fn {prefix}_static_query(")));
        }
        assert_eq!(source.matches("pub fn worksheet_trace(").count(), 1);
        for name in ["item_review_branch", "item_review_branch_with_mark", "item_review_branch_with_weigh", "item_review_branch_with_reserved"] {
            assert_eq!(source.matches(&format!("pub fn {name}(")).count(), 1, "{name}");
        }
        for name in ["item_review_branch_with_restricted", "item_review_branch_with_permanent", "item_review_branch_with_borrowed",
            "item_mismatched_branch", "item_fixed_branch"] { assert!(!source.contains(&format!("pub fn {name}("))); }
        assert!(source.contains("marks_from_offset: u8, advance_offset: u8)"));
        for prefix in ["worksheet", "item_worksheet"] {
            for view in ["marks", "marks_from"] {
                for end in ["read_mark", "advance_then_read_mark"] {
                    assert_eq!(source.matches(&format!("pub fn {prefix}_{view}_{end}(")).count(), 1);
                }
            }
            for view in ["opaque_marks", "fixed_marks"] {
                assert!(!source.contains(&format!("pub fn {prefix}_{view}_")));
            }
        }
        assert!(source.contains("pub fn prepare_draft_into_repo("));
        assert!(source.contains("pub fn ticket_draft_build_into_repo("));
        assert!(source.contains("<demo::Repo as std::convert::From<_>>::from"));
        assert_eq!(source.matches("pub fn reserved_draft_into_repo(").count(), 1);
        for name in ["restricted_draft", "borrowed_draft"] {
            assert!(!source.contains(&format!("pub fn {name}_into_repo(")));
        }
        for factory in ["catalog", "catalog_for", "item_catalog"] {
            assert!(source.contains(&format!("pub fn visit_{factory}_read_all_into_contents(")));
            for prefix in ["", "backwards_", "reverse_if_", "select_mode_", "omit_"] {
                for projection in ["into_contents", "number", "checked_number", "piece", "checked_piece", "collect_pieces"] {
                    let name = format!("pub fn visit_{factory}_{prefix}retaining_{projection}(");
                    assert_eq!(source.matches(&name).count(), 1, "{name}");
                }
            }
            for blocked in ["opaque_rows_into_contents", "read_all_static_contents", "retaining_static_contents", "permanent_number", "threaded_number", "mutable_input_number"] {
                assert!(!source.contains(&format!("pub fn visit_{factory}_{blocked}(")));
            }
        }
        for factory in ["catalog_for", "item_catalog"] {
            for builder in ["backwards", "reverse_if", "select_mode", "omit"] {
                assert!(source.contains(&format!("pub fn visit_{factory}_{builder}_read_all_into_contents(")));
            }
            for blocked in ["borrowed_toggle", "permanent_order", "backwards_omit"] {
                assert!(!source.contains(&format!("pub fn visit_{factory}_{blocked}_read_all_into_contents(")));
            }
        }
        assert_eq!(source.matches("pub fn visit_catalog_backwards_read_all_into_contents(").count(), 1);
        for blocked in ["permanent_catalog", "borrowed_catalog"] {
            assert!(!source.contains(&format!("pub fn visit_{blocked}_read_all_into_contents(")));
        }
        assert_eq!(source.matches("pub fn visit_reserved_catalog_read_all_into_contents(").count(), 1);
        for factory in ["sample_entry", "weighted_entry"] {
            for method in ["magnitude", "labels"] {
                assert!(source.contains(&format!("pub fn {factory}_{method}(")));
            }
            for method in ["static_magnitude", "unprintable"] {
                assert!(!source.contains(&format!("pub fn {factory}_{method}(")));
            }
        }
        for name in ["with_config", "config_scope_serial", "with_checked_config", "checked_config_scope_serial"] {
            assert!(source.contains(&format!("pub fn {name}(")), "missing scoped view member {name}");
        }
        for name in ["with_static_config", "config_scope_refresh", "config_scope_reopen"] {
            assert!(!source.contains(&format!("pub fn {name}(")), "unexpected scoped view member {name}");
        }
        for member in ["rows", "fragile", "unavailable", "matching"] {
            assert!(source.contains(&format!("pub fn visit_shelf_{member}(")), "missing listing {member}");
        }
        for member in ["unprintable", "exclusive", "from_row", "static_query", "owner_query", "other_query_error"] {
            assert!(!source.contains(&format!("pub fn visit_shelf_{member}(")), "unexpected listing {member}");
        }
        for listing in ["rows", "fragile", "matching"] {
            assert!(source.contains(&format!("pub fn visit_shelf_{listing}_tail(")), "missing adapted {listing}");
        }
        for factory in ["tape", "item_tape"] {
            for reader in ["samples", "latest"] { assert!(source.contains(&format!("pub fn visit_{factory}_{reader}("))); }
            for reader in ["missing_bound", "needs_offset", "pinned", "duplicate_rows", "duplicateRows"] {
                assert!(!source.contains(&format!("pub fn visit_{factory}_{reader}(")));
            }
        }
        for adaptor in ["offset", "typed", "unprintable_tail", "maybe_tail", "permanent"] {
            assert!(!source.contains(&format!("pub fn visit_shelf_rows_{adaptor}(")), "unexpected adaptor {adaptor}");
        }
        for name in ["with_reading_log", "record_reading", "readings_total"] {
            assert!(source.contains(&format!("pub fn {name}(")), "missing scoped member {name}");
        }
        for name in ["permanent_readings", "static_reading_input", "unspecified_recording", "with_either_ledger", "either_short", "either_long"] {
            assert!(!source.contains(&format!("pub fn {name}(")), "invalid scoped member {name}");
        }
        assert!(source.contains("pub fn visit_demo_packet_labels(") && source.contains("pub fn visit_packets("));
        assert!(source.contains("pub fn demo_collected_labels() -> ffi::Result<ffi::Vec<ffi::Vec<u8>>") && !source.contains("visit_demo_collected_labels"));
        assert!(source.contains("pub fn visit_labels(") && !source.contains("visit_mutable_packets"));
        assert!(!source.contains("Wraps `demo::gauges::Readings::blocked`") && source.contains("pub fn visit_blocked(&self)"));
        assert!(source.contains("pub fn visit_item_measurements(") && source.contains("pub fn visit_item_maybe_measurements("));
        assert!(!source.contains("visit_item_unprintable_measurements") && !source.contains("visit_item_mutable_measurements"));
        assert!(source.contains("callback!(MeasurementVisitor(item: ffi::Result<Measurement, ffi::String>) -> ffi::Bool)"));
        assert!(source.contains("pub fn demo_entry_measured(&self, number: u32)") && source.contains("pub fn demo_level_finish(owner: &mut Level)"));
        assert!(!source.contains("Wraps `demo::Level::opaque_error`"));
        for name in ["two_repos", "static_input", "static_impl", "bounded", "opaque_error"] {
            assert!(!source.contains(&format!("Wraps `demo::Entry::{name}`")), "unproven handle borrow in {name}");
        }
        assert!(source.contains("pub fn repo_mark_for_text(") && source.contains("pub fn repo_optional_mark("));
        for name in ["mark_other_error", "mark_static", "mark_extra_bound"] {
            assert!(!source.contains(&format!("Wraps `demo::Repo::{name}`")), "unchecked conversion in {name}");
        }
        assert!(source.contains("runtime::Repo::from(std::clone::Clone::clone(item_key.source_repo()))"),
            "the handle stores the result of the rebuilt receiver's method");
        assert!(!source.contains("pub fn permanent(") && !source.contains("pub fn unchecked("));
        assert!(source.contains("demo::gauges::Scale::raw_level(std::ops::Deref::deref("));
        assert!(source.contains("Wraps `demo::MarkSnapshot::octets`") && source.contains("Wraps `demo::MarkSnapshot::raw_level`"));
        for owner in ["demo::gauges::Mark", "demo::MarkSnapshot"] {
            for name in ["strip_marker", "label_span", "sample_at", "next_level", "read_sample", "find_sample", "borrowed_sample", "sample_view"] {
                assert!(source.contains(&format!("Wraps `{owner}::{name}`")), "missing {owner}::{name}");
            }
            for name in ["rawLevel", "stripMarker", "labelSpan", "permanent_query", "change_query", "writable_query", "static_suffix", "data_argument",
                "permanent_sample", "aliased_sample", "packed_sample", "readSample", "receiver_sample", "hidden_sample", "nextLevel"] {
                assert!(!source.contains(&format!("Wraps `{owner}::{name}`")), "unexpected {owner}::{name}");
            }
        }
        for name in ["label", "clear", "permanent", "unchecked"] {
            assert!(!source.contains(&format!("Wraps `demo::MarkSnapshot::{name}`")));
        }
        for name in ["clear", "permanent", "unchecked"] {
            assert!(!source.contains(&format!("Wraps `demo::gauges::Mark::{name}`")), "ineligible delegated method {name}");
        }
        for name in ["octets", "caption", "extent"] {
            assert!(source.contains(&format!("Wraps `demo::gauges::Reading::{name}`")));
        }
        for name in ["permanent", "change", "hidden_value", "ignored_value", "data_len", "dataLen"] {
            assert!(!source.contains(&format!("Wraps `demo::gauges::Reading::{name}`")));
        }
        assert!(source.contains("Wraps `demo::gauges::SampleEnd::code`"));
        assert!(!source.contains("Wraps `demo::gauges::Sample::consume`"));
        assert!(source.contains("Wraps `demo::gauges::Readings::first_owned`"));
        for member in ["advance", "rewind"] {
            assert!(source.contains(&format!("Wraps `demo::gauges::Calibration::{member}`")));
        }
        for member in ["repoCalibration", "set_dial", "setDial", "conditional", "constrained", "generic_dial", "deferred_dial", "unchecked_dial"] {
            assert!(!source.contains(&format!("Wraps `demo::gauges::Calibration::{member}`")));
        }
        assert!(source.contains("Wraps `demo::gauges::Mark::retune`"));
        assert!(!source.contains("Wraps `demo::MarkSnapshot::retune`") && !source.contains("Wraps `demo::gauges::Mark::scale_only`"));
        for name in ["opaque_error", "incomplete", "repo_readings"] {
            assert!(!source.contains(&format!("Wraps `demo::gauges::Readings::{name}`")));
        }
        for field in ["obsolete", "dispose", "suppressed", "level_value", "levelValue", "repo_calibration", "guard", "locked", "children"] {
            assert!(!source.contains(&format!("Wraps `demo::gauges::Calibration::{field}`")), "unavailable field {field}");
        }
        assert!(source.contains("pub fn match_(&self)") && source.contains(".r#match;"));
        assert!(source.contains("pub struct GaugesReading {") && !source.contains("service!(GaugesReading)"));
        // Generator-owned mode registers all vector helper exports used by the
        // converted surface. The target deliberately registers none by hand.
        for element in ["u8", "u16", "u32", "ffi::String", "GaugesReading", "GaugesCalibrationPairsField2"] {
            assert!(source.contains(&format!(".register(builtins_vec!({element}))")), "missing native helper for {element}: {source}");
        }        assert!(source.contains("pub fn demo_small_numbers() -> ffi::Result<ffi::Vec<u32>, runtime::Error>"), "smallvec snapshots use vector carriers: {source}");
        assert!(source.contains("pub fn demo_nonzero_count() -> ffi::Result<u32, runtime::Error>"), "nonzero output uses the underlying primitive: {source}");
        assert!(source.contains("pub struct SmallRecord {") && source.contains("pub ranks: ffi::Vec<u16>"), "borrowed smallvec record fields are copied: {source}");
        assert!(source.contains(".get()"), "nonzero values use safe value access: {source}");
        assert!(source.contains("pub struct BuilderOptions { inner: Option<demo::builder::Options> }"), "an owned value has a persistent service: {source}");
        assert!(source.contains("pub struct RustRangeU32 { pub start: u32, pub end: u32 }"), "range uses a two-bound half-open record: {source}");
        assert!(source.contains(".register(builtins_vec!(RustRangeU32))"), "range vector helpers are registered: {source}");
        assert!(source.contains("pub fn demo_range_identity(") && source.contains("range: RustRangeU32"), "range input uses the typed carrier");
        assert!(source.contains("pub struct DemoMapPairsTuple {") && source.contains("pub struct DemoMapPathsTuple {"), "ordered maps have typed pair records: {source}");
        assert!(source.contains("pub item1: ffi::Vec<ffi::Vec<u8>>"), "nested path vectors preserve values: {source}");
        assert!(source.contains(".register(builtins_vec!(DemoMapPathsTuple))"), "pair vector helpers registered: {source}");
        assert!(source.contains("pub fn demo_sorted_numbers() -> ffi::Result<ffi::Vec<u32>, runtime::Error>"), "BTreeSet primitives as a vector: {source}");
        assert!(source.contains("pub fn demo_sorted_words() -> ffi::Result<ffi::Vec<ffi::String>, runtime::Error>"), "borrowed set elements are copied to strings: {source}");
        assert!(source.contains("pub fn demo_maybe_sorted_numbers() -> ffi::Result<ffi::Option<ffi::Vec<u32>>, runtime::Error>"), "optional set result: {source}");
        assert!(source.contains("pub fn demo_sorted_numbers_result() -> ffi::Result<ffi::Vec<u32>, runtime::Error>"), "fallible set result: {source}");
        assert!(source.contains("pub fn demo_native_name() -> ffi::Result<ffi::Vec<u8>, runtime::Error>"), "native bytes directly: {source}");
        assert!(source.contains("pub fn demo_native_name_ref() -> ffi::Result<ffi::Vec<u8>, runtime::Error>"), "borrowed native bytes: {source}");
        assert!(source.contains("pub struct NativeRecord {") && source.contains("pub program: ffi::Vec<u8>"), "native bytes nested in a record: {source}");
        assert!(source.contains("as_encoded_bytes().to_vec()"), "OS-native encoding, without UTF-8 assumption: {source}");
        assert!(source.contains("<demo::Level as std::default::Default>::default()"));
        assert!(!source.contains("<demo::Branch as std::default::Default>"), "an existing factory takes precedence");
        assert!(source.contains("pub fn update_ledger(&self, target: &mut Ledger)"));
        assert!(source.contains("inner: Option<demo::Settings>"), "inferred services use the exported Rust path: {source}");
        assert!(source.contains("pub struct SharingToken { inner: Option<demo::Token> }"), "the shared service uses the reachable alias: {source}");
        assert!(source.contains("Wraps `demo::ReadingSnapshot::left`") && source.contains("Wraps `demo::ReadingSnapshot::label`"));
        assert!(source.contains("pub fn clone_shared(source: &Self) -> ffi::Result<Self, runtime::Error>"), "reference cloning must be explicit: {source}");
        assert!(source.contains("std::sync::Arc::clone(source.inner.as_ref()"), "only Arc is cloned, not its pointee: {source}");
        assert!(source.contains("pub fn repo_shared_token(source_: &Repo) -> ffi::Result<Self, runtime::Error>"), "factory returns shared service: {source}");
        assert!(source.contains("#[ffi(consume = \"token\")]"), "shared alias passed by value is consumed: {source}");
        assert!(source.contains(".register(service!(SharingToken))"), "shared service registered: {source}");
        assert!(source.contains("pub fn repo_settings(source_: &Repo) -> ffi::Result<Self, runtime::Error>"), "a factory borrows the parent runtime service: {source}");
        assert!(source.contains("source_.inner.repo().settings().map_err(runtime::error)?"), "factory returns the detached Rust object: {source}");
        assert!(source.contains(".register(service!(ProducedSettings))"), "owned factory output service is registered: {source}");
        assert!(source.contains("self.inner = Some(previous.toggle(value_))"), "a consuming builder updates the owned value: {source}");
        assert!(source.contains(".register(service!(BuilderOptions))"), "the additional service is registered: {source}");
        assert!(source.contains("pub fn demo_options_enabled(options: &BuilderOptions)"), "a free function borrows the generated service: {source}");
        assert!(source.contains("pub fn same_as(&self, other: &BuilderOptions)"), "an owned service borrows a peer: {source}");
        assert!(source.contains("pub fn enable(&mut self) -> ffi::Result<(), runtime::Error>"), "a mut Self chain keeps changes: {source}");
        assert!(source.contains("pub fn consume_options(options: &mut BuilderOptions)"), "move into target service constructor: {source}");
        assert!(source.contains("pub fn builder_options_into_repo(owner_: &mut BuilderOptions)"), "consuming source method returns handle service: {source}");
        assert!(source.contains("pub fn demo_make_options() -> ffi::Result<Self"), "owned result is its own service constructor: {source}");
        assert!(source.contains("#[ffi(consume = \"options\")]"), "explicit move metadata: {source}");
        assert!(source.contains("#[ffi(unique)]"), "owned services use unique storage: {source}");
        assert!(source.contains("pub enum ModeMode {") && source.contains("pub enum Event {"), "mirrors of a fieldless and a data enum: {source}");
        assert!(source.contains("pub struct StatsStats {") && source.contains("fn from_stats_stats("), "a record both ways: {source}");
        assert!(source.contains("fn from_label(value: &Label) -> demo::Label<'_>"), "the view borrows from its input mirror: {source}");
        assert!(source.contains("name.as_str().parse().map_err(runtime::error)?"), "a type mapped to string parses: {source}");
        assert!(source.contains("    pub fn reopen(repo: &Self) -> ffi::Result<Self, runtime::Error> {\n"), "a method returning the handle takes it as `&Self`: {source}");
        assert!(source.contains("    pub fn config_reopen(repo: &Self) -> ffi::Result<Self, runtime::Error> {\n        finish(|| {\n            let repo = &repo.inner.repo();\n            let config = repo.config();\n            Ok(Self { inner: runtime::Repo::from(config.reopen().map_err(runtime::error)?), _scope_identity: std::default::Default::default() })\n"), "a keyless member returning the handle takes it as `&Self`: {source}");
        assert!(source.contains("Ok(ffi::Option::from(self.inner.repo().upstream().transpose().map_err(runtime::error)?.map(|value| ffi::String::from_string(value.to_string()))))"), "an option of a result crosses as a result of an option: {source}");
        assert!(source.contains("Ok(self.inner.repo().retarget(from_target(&target)?))"), "an enum parameter with data is built back from its mirror: {source}");
        assert!(source.contains("    pub fn config_refresh(&self) -> ffi::Result<u32, runtime::Error> {\n        finish(|| {\n            let repo = &self.inner.repo();\n            let mut config = repo.config();\n            Ok(config.refresh())\n"), "a rebuilt decision runs `&mut self` on the rebuilt value: {source}");
        assert!(source.contains("        Target::Named(field0) => demo::Target::Named(field0.as_str().parse().map_err(runtime::error)?),\n"), "a payload that parses: {source}");
        assert!(source.contains("    pub fn config_depth(&self) -> ffi::Result<u32, runtime::Error> {\n        finish(|| {\n            let repo = &self.inner.repo();\n            let config = repo.config();\n            Ok(config.depth())\n"), "a keyless method rebuilds from the handle alone: {source}");
        assert!(source.contains("names.as_slice().iter().map(|value| value.as_str()).collect::<Vec<_>>()"), "an iterable crosses as a slice: {source}");
        assert!(source.contains("Ok(demo::version())"), "a function re-exported from a private module: {source}");
        assert!(source.contains("Ok(ffi::Vec::from_vec(self.inner.repo().branches().map(|item| ffi::String::from_string(item.to_string())).collect()))"), "a collected iterator: {source}");
        assert!(source.contains("Ok(ffi::Vec::from_vec(self.inner.repo().history().into_iter().map(|item| Ok::<_, runtime::Error>(to_stats_stats(&item)?)).collect::<Result<Vec<_>, _>>()?))"), "a Vec of records: {source}");
        assert!(source.contains("        .register(builtins_vec!(StatsStats))\n"), "and the helpers of its element type: {source}");
        assert!(source.contains("pub struct Entry {\n    pub name: ffi::String,\n    pub bits: u32,\n}\n"), "a result leaves out the reference back to the handle: {source}");
        assert!(source.contains("Ok(runtime::bits_out(&self.inner.repo().mode_bits()))"), "a custom number: {source}");
        assert!(source.contains("&paths.iter().map(std::path::PathBuf::as_path).collect::<Vec<_>>()"), "a slice of borrowed paths: {source}");
        assert!(source.contains("patterns.as_slice().iter().map(|value| value.as_slice().to_vec()).collect::<Vec<_>>()"), "an iterable of byte strings: {source}");
        assert!(source.contains("edits.as_slice().iter().map(from_stats_stats).collect::<Vec<_>>()"), "an iterable of records: {source}");
        assert!(source.contains("pub struct Listing {\n    pub entries: ffi::Vec<StatsStats>,\n    pub names: ffi::Vec<ffi::String>,\n}\n"), "`Vec` fields: {source}");
        assert!(source.contains("pub struct PairsTuple {\n    pub item0: ffi::String,\n    pub item1: ModeMode,\n}\n"), "a tuple record: {source}");
        assert!(source.contains("        .register(builtins_vec!(PairsTuple))\n"), "and the helpers of its `Vec`: {source}");
        assert!(
            source.contains("    pub fn rename(&mut self, name: ffi::String) -> ffi::Result<(), runtime::Error> {\n        finish(|| Ok(self.inner.update(|repo| Ok(repo.rename(name.as_str())))?))\n"),
            "a `&mut self` member runs in the holder's `update`: {source}"
        );
        assert!(source.contains("finish(|| Ok(self.inner.update(|repo| Ok({ repo.reload().map_err(runtime::error)?; }))?))"), "returning itself, it returns nothing: {source}");
        assert!(!generate(&request).expect("the facade is generated again").written, "regenerating changes nothing");
        assert!(cargo(&["test", "--offline", "-p", "facade"]), "the generated facade builds and registers with an inventory");
        let clippy = std::process::Command::new("cargo")
            .args(["+nightly-2026-07-18", "clippy", "--offline", "-p", "facade", "--manifest-path"])
            .arg(root.join("Cargo.toml"))
            .args(["--", "-D", "warnings"])
            .status()
            .expect("cargo runs");
        assert!(clippy.success(), "the generated facade passes clippy");
        crate::differential::verify(root);

        let mut manifest = Manifest::read(&manifest_path).expect("the manifest reads back");
        // This rebuild ties its result to the converted key as well as to the handle.
        let mut lending = manifest.clone();
        let Some(Mapping::Keyed(item)) = lending.configuration.type_map.get_mut("demo::Item") else { panic!("expected keyed item") };
        item.rebuild = "demo::schema::Key::borrowed_item({handle}, &{key}).ok_or(\"unknown item\")".into();
        lending.configuration.exclude_paths.extend(manifest.items.iter().filter(|i| !matches!(i.path.as_str(), "demo::PairView::score" | "demo::PairView::into_event" | "demo::open")).map(|i| i.path.clone()));
        lending.write(&manifest_path).unwrap();
        analyze(&analysis).unwrap();
        generate(&request).unwrap();
        let source = fs::read_to_string(&generated.rust_module).unwrap();
        assert!(source.contains("demo::schema::Key::borrowed_item(owner0, &key0)"));
        assert!(cargo(&["check", "--offline", "-p", "facade", "--lib"]));

        let previous_excludes = manifest.configuration.exclude_paths.clone();
        manifest.configuration.exclude_paths.retain(|p| p != "demo::Item::default_sample");
        manifest.write(&manifest_path).unwrap();
        analyze(&analysis).unwrap();
        generate(&request).unwrap();
        let ambiguous = fs::read_to_string(&generated.rust_module).unwrap();
        for getter in ["sample", "default_sample"] {
            assert!(ambiguous.contains(&format!("pub fn item_{getter}(")));
            for builder in ["with_sample", "scale_sample"] {
                assert!(!ambiguous.contains(&format!("pub fn item_{builder}_then_{getter}(")));
            }
        }
        manifest.configuration.exclude_paths.extend(["demo::WindowSummary::flag", "demo::Window::has_marker", "demo::AttachedListing::contents"].map(str::to_owned));
        manifest.configuration.exclude_paths.push("demo::AttachedListing::checked_number".into());
        manifest.configuration.exclude_paths.push("demo::Shelf::backwards".into());
        manifest.configuration.exclude_paths.push("demo::Journal::rows".into());
        manifest.configuration.exclude_paths.push("demo::Item::sample".into());
        manifest.configuration.exclude_paths.extend(["demo::Worksheet::choose", "demo::Item::worksheet", "demo::Worksheet::marks_from", "demo::Branch::select", "demo::EitherBuffer::mark", "demo::Worksheet::contains_mark", "demo::PairView::score", "demo::PairView::into_event", "demo::SampleCounter::doubled", "demo::SampleCounter::counter_read"].map(str::to_owned));
        manifest.write(&manifest_path).expect("exclude one walk builder");
        analyze(&analysis).expect("analyze the remaining builders");
        generate(&request).expect("emit the remaining builders");
        let filtered = fs::read_to_string(&generated.rust_module).unwrap();
        assert!(!filtered.contains("demo_window_locate_via_from_workspace_with_defaults_flag("));
        assert!(!filtered.contains("demo_window_locate_via_from_workspace_with_defaults_view_has_marker("));
        assert!(!filtered.contains("demo_window_locate_via_from_workspace_with_defaults_listing_contents_len("));
        assert!(filtered.contains("demo_window_locate_via_from_workspace_with_defaults_data_len("));
        for name in ["worksheet_choose_then_preview", "worksheet_marks_from_advance_then_peek", "visit_catalog_for_read_all_checked_number"] {
            assert!(!filtered.contains(&format!("pub fn {name}(")), "{name}");
        }
        assert!(filtered.contains("pub fn worksheet_marks_advance_then_peek("));
        assert!(filtered.contains("pub fn visit_catalog_for_read_all_number("));
        assert!(!filtered.contains("checked_counter_doubled_scoped("));
        assert!(!filtered.contains("sample_counter_configured_scope_counter_read("));
        assert!(filtered.contains("pub fn repo_checked_counter_reversed_scoped("));
        assert!(filtered.contains("pub fn sample_counter_configured_scope_count_forward("));
        assert!(!filtered.contains("pub fn visit_catalog_for_backwards_read_all_into_contents("));
        assert!(filtered.contains("pub fn visit_catalog_for_omit_read_all_into_contents("));
        assert!(filtered.contains("pub fn visit_catalog_for_read_all_into_contents("));
        assert!(!filtered.contains("pub fn item_with_sample_then_sample("));
        assert!(!filtered.contains("pub fn item_scale_sample_then_sample("));
        for builder in ["with_sample", "scale_sample"] {
            assert!(filtered.contains(&format!("pub fn item_{builder}_then_default_sample(")));
        }
        assert!(filtered.contains("pub fn item_reserved_sample_then_sample("));
        assert!(filtered.contains("pub fn worksheet_adopt_then_seal("));
        assert!(!filtered.contains("pub fn item_review_branch_with_mark("));
        assert!(filtered.contains("pub fn item_review_branch_with_weigh("));
        assert!(filtered.contains("pub fn worksheet_read_peer("));
        assert!(!filtered.contains("pub fn demo_pair_view_score("));
        assert!(!filtered.contains("pub fn demo_pair_view_into_event("));
        assert!(!filtered.contains("pub fn worksheet_contains_mark("));
        assert!(filtered.contains("pub fn worksheet_remaining("));
        assert!(!filtered.contains("pub fn item_worksheet_remaining("));
        assert!(!filtered.contains("pub fn worksheet_adjust_select_then_read_peer("));
        assert!(!filtered.contains("pub fn item_worksheet_read_peer("));
        assert!(filtered.contains("pub fn worksheet_marks_advance_then_read_mark("));
        assert!(!filtered.contains("pub fn worksheet_marks_from_advance_then_read_mark("));
        assert!(!filtered.contains("pub fn item_worksheet_marks_read_mark("));
        assert!(!filtered.contains("pub fn worksheet_choose_then_seal("));
        assert!(!filtered.contains("pub fn item_worksheet_adopt_then_seal("));
        assert!(!filtered.contains("pub fn item_survey_forward_with_journal("));
        assert!(!filtered.contains("pub fn item_survey_reverse_with_journal("));
        assert!(filtered.contains("pub fn item_survey_reserved_with_journal("));
        manifest.configuration.exclude_paths.clone_from(&previous_excludes);
        manifest.configuration.exclude_paths.extend(["demo::WindowSummary::data", "demo::Backup::items", "demo::Backup::markers", "demo::Backup::batches", "demo::Shelf::fragile", "demo::ShelfMatches::tail", "demo::gauges::Tape::samples", "demo::Item::tape",
            "demo::Repo::sample_entry", "demo::Entry::labels", "demo::AttachedListing::into_contents", "demo::AttachedListing::checked_piece", "demo::Worksheet::seal", "demo::ShelfMatches::read_mark", "demo::PlainInspection::number", "demo::SampleCounter::counter_read", "demo::SampleCounter::count_forward", "demo::SampleCounter::sample_label", "demo::SampleCounter::sample_pair"].map(str::to_owned));
        manifest.configuration.exclude_paths.extend(["demo::builder::Options::toggle", "demo::builder::Options::transform", "demo::builder::keeps_even"].map(str::to_owned));
        manifest.write(&manifest_path).expect("exclude one listing and one adaptor");
        analyze(&analysis).expect("recheck adapted visitors");
        generate(&request).expect("generate the remaining visits");
        let filtered = fs::read_to_string(&generated.rust_module).unwrap();
        assert!(filtered.contains("pub fn demo_inspect_backup("));
        assert!(!filtered.contains("pub fn demo_inspect_items("));
        assert!(filtered.contains("pub fn demo_inspect_bytes("));
        assert!(!filtered.contains("pub fn demo_inspect_markers("));
        assert!(!filtered.contains("pub fn demo_inspect_batch("));
        assert!(filtered.contains("Borrows the public field `demo_gauges::Reading::bytes`."));
        assert!(!filtered.contains("`demo::WindowSummary::data`"));
        assert!(!filtered.contains("pub fn revise_with_toggle("));
        assert!(!filtered.contains("pub fn choose_rule_with_keeps_even("));
        assert!(!filtered.contains("pub fn revise_with_choose_rule_with_keeps_even("));
        assert!(filtered.contains("pub fn choose_rule("));
        assert!(filtered.contains("pub fn change_rule_with_keeps_odd("));
        assert!(!filtered.contains("pub fn transform_with_flipped("));
        assert!(filtered.contains("pub fn revise_with_from_path("));
        assert!(!filtered.contains("pub struct SampleCounterConfiguredScope"), "no eligible operation remains");
        for name in ["rows_tail", "matching"] { assert!(filtered.contains(&format!("pub fn visit_shelf_{name}("))); }
        for name in ["fragile_tail", "matching_tail"] { assert!(!filtered.contains(&format!("pub fn visit_shelf_{name}("))); }
        assert!(filtered.contains("pub fn visit_tape_latest("));
        for name in ["visit_tape_samples", "visit_item_tape_latest", "visit_item_tape_samples"] {
            assert!(!filtered.contains(&format!("pub fn {name}(")));
        }
        assert!(!filtered.contains("pub fn visit_catalog_read_all_into_contents("));
        assert!(!filtered.contains("pub fn visit_item_catalog_read_all_into_contents("));
        assert!(!filtered.contains("pub fn visit_catalog_for_read_all_checked_piece("));
        assert!(!filtered.contains("pub fn visit_catalog_for_retaining_checked_piece("));
        assert!(filtered.contains("pub fn visit_catalog_for_retaining_number("));
        assert!(!filtered.contains("pub fn worksheet_adopt_then_seal("));
        assert!(!filtered.contains("pub fn item_review_branch_with_weigh("));
        assert!(filtered.contains("pub fn item_review_branch_with_mark("));
        assert!(!filtered.contains("pub fn worksheet_read_peer("));
        assert!(!filtered.contains("pub fn item_worksheet_adjust_tally_then_read_peer("));
        assert!(!filtered.contains("pub fn item_worksheet_marks_from_advance_then_read_mark("));
        assert!(!filtered.contains("pub fn item_worksheet_choose_then_seal("));
        for suffix in ["piece", "collect_pieces"] {
            assert!(filtered.contains(&format!("pub fn visit_catalog_for_read_all_{suffix}(")), "key getters do not depend on an unrelated record conversion");
        }
        assert!(filtered.contains("pub fn weighted_entry_magnitude("));
        for name in ["sample_entry_magnitude", "sample_entry_labels", "weighted_entry_labels"] {
            assert!(!filtered.contains(&format!("pub fn {name}(")));
        }
        manifest.configuration.exclude_paths = previous_excludes;
        manifest.configuration.exclude_paths.extend(["demo::Repo::shelf", "demo::Shelf::read_all", "demo::Shelf::retaining", "demo::Shelf::retain_first_if", "demo::Item::survey", "demo::Repo::worksheet", "demo::Item::worksheet", "demo::Item::review_branch", "demo::checked_counter", "demo::seeded_counter", "demo::Window::from_workspace", "demo::SampleEvent::Backup"].map(str::to_owned));
        manifest.write(&manifest_path).expect("exclude the platform factory");
        analyze(&analysis).expect("recheck its visitors");
        let generated = generate(&request).expect("generate without the factory");
        assert_eq!(generated.emitted, 260);
        let filtered = fs::read_to_string(&generated.rust_module).unwrap();
        assert!(!filtered.contains("predicate: Walk"));
        assert!(!filtered.contains("demo_window_locate_via_from_workspace"));
        assert!(!filtered.contains("pub fn demo_backup_item_count("));
        assert!(!filtered.contains("pub fn demo_inspect_backup("));
        assert!(!filtered.contains("pub fn demo_inspect_items("));
        assert!(filtered.contains("pub fn demo_pair_view_score("));
        assert!(filtered.contains("pub fn demo_pair_view_into_event("));
        assert!(!filtered.contains("pub fn item_review_branch_with_mark("));
        assert!(filtered.contains("pub fn item_review_branch_with_reserved("));
        assert!(!filtered.contains("pub struct SampleCounterConfiguredScope"), "a borrowed result cannot start a configured scope");
        let mut manifest = Manifest::read(&manifest_path).expect("read the factory control");
        for builder in ["doubled", "reversed"] {
            assert!(manifest.items.iter().any(|i| i.path == format!("demo::SampleCounter::{builder}") && i.status == Status::Unresolved));
        }
        for step in ["choose", "adopt", "reserved", "seal", "contains_mark", "remaining", "trace"] {
            assert!(manifest.items.iter().any(|i| i.path == format!("demo::Worksheet::{step}") && i.status == Status::Unresolved));
        }
        for path in ["demo::Survey::forward", "demo::Survey::reverse", "demo::Repo::catalog", "demo::Repo::catalog_for", "demo::Item::catalog", "demo::Shelf::backwards", "demo::Shelf::reverse_if", "demo::Shelf::select_mode", "demo::Shelf::omit"] {
            assert!(manifest.items.iter().any(|i| i.path == path && i.status == Status::Unresolved));
        }
        for name in ["rows", "fragile", "unavailable", "matching"] {
            let path = format!("demo::Shelf::{name}");
            assert!(manifest.items.iter().any(|i| i.path == path && i.status == Status::Unresolved));
        }
        for owner in ["ShelfRows", "ShelfMatches"] {
            let path = format!("demo::{owner}::tail");
            assert!(manifest.items.iter().any(|i| i.path == path && i.status == Status::Unresolved));
        }
        let previous_decisions = std::mem::take(&mut manifest.decisions);
        manifest.decisions = manifest
            .items
            .iter()
            .filter(|item| item.status == Status::Unresolved)
            .map(|item| Decision { path: item.path.clone(), signature_hash: item.signature_hash.clone(), kind: DecisionKind::Exclude, details: BTreeMap::new() })
            .collect();
        manifest.decisions[0].kind = DecisionKind::Handle;
        manifest.decisions.extend(previous_decisions);
        manifest.write(&manifest_path).expect("the manifest can be written");
        assert!(!analyze(&analysis).expect("the decisions are analyzed").summary.ready, "a handle decision is not generated yet");
        assert_eq!(generate(&complete).unwrap_err().code, ErrorCode::NotReady, "the handle decision is pending");
        let mut manifest = Manifest::read(&manifest_path).expect("the manifest reads back");
        manifest.decisions[0].kind = DecisionKind::Manual;
        manifest.write(&manifest_path).expect("the manifest can be written");
        assert!(analyze(&analysis).expect("the decisions are analyzed again").summary.ready, "exclude and manual need no generated code");
        let decided = generate(&complete).expect("a ready manifest generates without partial");
        assert_eq!((decided.emitted, decided.pending, decided.written), (generated.emitted, 0, false), "the decided items stay out of the facade");

        let mut manifest = Manifest::read(&manifest_path).expect("the manifest reads back");
        let gone = Decision { path: "demo::gone".to_owned(), signature_hash: "0000000000000000".to_owned(), kind: DecisionKind::Exclude, details: BTreeMap::new() };
        manifest.decisions.push(gone);
        manifest.write(&manifest_path).expect("the manifest can be written");
        assert!(!analyze(&analysis).expect("the orphan is analyzed").summary.ready, "a decision naming no item");
        assert_eq!(generate(&complete).unwrap_err().code, ErrorCode::NotReady, "generation follows the readiness analysis reports");
        let mut manifest = Manifest::read(&manifest_path).expect("the manifest reads back");
        manifest.decisions.pop();
        manifest.write(&manifest_path).expect("the manifest can be written");
        analyze(&analysis).expect("the surface is analyzed again");

        let mut manifest = Manifest::read(&manifest_path).expect("the manifest reads back");
        manifest.items[0].status = Status::Excluded;
        manifest.write(&manifest_path).expect("the manifest can be written");
        assert_eq!(generate(&request).unwrap_err().code, ErrorCode::StaleManifest, "items must match a fresh analysis");

        analyze(&analysis).expect("the surface is analyzed again");
        let mut manifest = Manifest::read(&manifest_path).expect("the manifest reads back");
        manifest.configuration.runtime_module = Some("crate::elsewhere".to_owned());
        manifest.write(&manifest_path).expect("the manifest can be written");
        assert_eq!(generate(&request).unwrap_err().code, ErrorCode::StaleManifest, "a changed configuration needs a new analysis");
    }

    const FACADE_LIB: &str = r#"
pub mod generated;
pub mod runtime;

// Native exports and managed bindings must use the same vector helper inventory.
pub fn ffi_inventory() -> interoptopus::inventory::RustInventory {
    use interoptopus::builtins_string;
    interoptopus::inventory::RustInventory::new()
        .register(builtins_string!())

        .register(|inventory| { crate::generated::register(inventory); })
        .validate()
}

#[cfg(test)]
mod tests {
    #[test]
    fn inventory_validates() {
        let mut inventory = interoptopus::inventory::RustInventory::new();
        crate::generated::register(&mut inventory);
        let _ = inventory.validate();
    }

    #[test]
    fn borrowed_owned_service_keeps_its_live_state() {
        use crate::generated::{BuilderOptions, demo_options_enabled};
        use interoptopus::ffi;
        let ffi::Ok(mut first) = BuilderOptions::new_() else { panic!("first constructor"); };
        assert!(matches!(BuilderOptions::optional(false), ffi::Ok(ffi::None)));
        assert!(matches!(BuilderOptions::optional(true), ffi::Ok(ffi::Some(_))));
        let ffi::Ok(second) = BuilderOptions::new_() else { panic!("second constructor"); };
        let ffi::Ok(false) = demo_options_enabled(&first) else { panic!("initial value"); };
        let ffi::Ok(()) = first.toggle(true) else { panic!("consuming builder"); };
        let ffi::Ok(true) = demo_options_enabled(&first) else { panic!("borrowed free function"); };
        let ffi::Ok(false) = first.same_as(&second) else { panic!("borrowed service method"); };
        let ffi::Ok(()) = first.reset() else { panic!("mutable method"); };
        let ffi::Ok(true) = first.same_as(&second) else { panic!("state after reset"); };
        let ffi::Ok(()) = first.enable() else { panic!("fluent mutable method"); };
        let ffi::Ok(true) = demo_options_enabled(&first) else { panic!("fluent mut Self retained state"); };
        let ffi::Ok(_repo) = crate::generated::Repo::consume_options(&mut first) else { panic!("consuming free call"); };
        let ffi::Ok(mut second) = BuilderOptions::demo_make_options() else { panic!("returned owned factory"); };
        let ffi::Err(_) = crate::generated::Repo::builder_options_into_repo(&mut second) else { panic!("consuming method returns error"); };
        let ffi::Ok(mut third) = BuilderOptions::new_() else { panic!("third constructor"); };
        let ffi::Ok(()) = third.toggle(true) else { panic!("third builder"); };
        let ffi::Ok(_repo) = crate::generated::Repo::builder_options_into_repo(&mut third) else { panic!("consuming source method"); };
    }

    #[test]
    fn owned_factory_from_another_service_keeps_its_state() {
        use crate::generated::{ProducedSettings, Repo};
        use interoptopus::ffi;
        let ffi::Ok(repo) = Repo::open(ffi::Slice::from_slice(b".")) else { panic!("repo constructor"); };
        let ffi::Ok(mut options) = ProducedSettings::repo_settings(&repo) else { panic!("owned result from a service"); };
        let ffi::Ok(false) = options.active() else { panic!("factory starts inactive"); };
        let ffi::Ok(()) = options.enable(true) else { panic!("builder changes persisted state"); };
        let ffi::Ok(true) = options.active() else { panic!("state survived the factory borrow"); };
        let ffi::Ok(mut next) = ProducedSettings::from_prior(&mut options, true) else { panic!("fallible constructor"); };
        assert!(matches!(next.active(), ffi::Ok(true)));
        assert!(matches!(ProducedSettings::from_prior(&mut next, false), ffi::Err(_)));
    }
    #[test]
    fn into_option_inputs_keep_the_inner_conversion() {
        use crate::generated::{Repo, demo_optional_name};
        use interoptopus::ffi;
        let ffi::Ok(repo) = Repo::open(ffi::Slice::from_slice(b".")) else { panic!("repo constructor"); };
        let invalid = ffi::Option::Some(ffi::Slice::from_slice(&[0xff]));
        assert!(matches!(repo.differential_optional_path(invalid), ffi::Err(crate::runtime::Error::Fail)));
        assert!(matches!(demo_optional_name(ffi::Option::None), ffi::Ok(ffi::Option::None)));
        let empty = ffi::Option::Some(ffi::String::from_string(String::new()));
        let ffi::Ok(ffi::Option::Some(name)) = demo_optional_name(empty) else { panic!("expected a present empty name") };
        assert_eq!(name.as_str(), "");
        let path = || ffi::Option::Some(ffi::Slice::from_slice(b"relative"));
        assert!(matches!(crate::generated::demo_borrowed_options(path(), path(), ffi::Option::Some(7)), ffi::Ok(true)));
    }

    #[test]
    fn path_fields_use_the_runtime_decoder() {
        use crate::generated::{PathOptions, Repo, Target};
        use interoptopus::ffi;
        let ffi::Ok(repo) = Repo::open(ffi::Slice::from_slice(b".")) else { panic!("repo constructor"); };
        for (base, output) in [(vec![0xff], None), (b"base".to_vec(), Some(vec![0xff]))] {
            let options = PathOptions { base_path: base.into(), index_output: output.map(ffi::Vec::from_vec).into() };
            assert!(matches!(repo.differential_paths(options), ffi::Err(crate::runtime::Error::Fail)));
        }
        for (anchor, overlay, roots) in [
            (vec![0xff], None, vec![]),
            (vec![], Some(vec![0xff]), vec![]),
            (vec![], None, vec![b"first".to_vec(), vec![0xff]]),
        ] {
            let locator = crate::generated::Locator {
                anchor: anchor.into(), overlay: overlay.map(ffi::Vec::from_vec).into(),
                roots: ffi::Vec::from_vec(roots.into_iter().map(ffi::Vec::from_vec).collect()), flag: false,
            };
            assert!(matches!(crate::generated::demo_read_locator(locator), ffi::Err(crate::runtime::Error::Fail)));
        }
        assert!(matches!(repo.retarget(Target::File(b"config".to_vec().into())), ffi::Ok(())));
        assert!(matches!(repo.retarget(Target::File(vec![0xff].into())), ffi::Err(crate::runtime::Error::Fail)));
    }

    #[test]
    fn system_time_accepts_exactly_representable_instants() {
        use crate::generated::{RustSystemTime, demo_borrowed_time, demo_file_times, FileTimes};
        use interoptopus::ffi;
        use std::time::{Duration, UNIX_EPOCH};

        for (seconds, nanoseconds) in [(0, 1), (-1, 999_999_999), (i64::MIN, 0), (i64::MIN, 999_999_900), (i64::MAX, 999_999_999)] {
            let total = i128::from(seconds) * 1_000_000_000 + i128::from(nanoseconds);
            let magnitude = total.unsigned_abs();
            let delta = Duration::new((magnitude / 1_000_000_000).try_into().unwrap(), (magnitude % 1_000_000_000).try_into().unwrap());
            let exact = if total < 0 {
                UNIX_EPOCH.checked_sub(delta).and_then(|t| UNIX_EPOCH.duration_since(t).ok())
            } else {
                UNIX_EPOCH.checked_add(delta).and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            } == Some(delta);
            let result = demo_borrowed_time(RustSystemTime { seconds, nanoseconds });
            match result {
                ffi::Ok(time) if exact => assert_eq!((time.seconds, time.nanoseconds), (seconds, nanoseconds)),
                ffi::Err(_) if !exact => {}
                _ => panic!("unexpected conversion for ({seconds}, {nanoseconds}), exact={exact}"),
            }
        }
        for nanoseconds in [1_000_000_000, u32::MAX] {
            let invalid = RustSystemTime { seconds: 0, nanoseconds };
            assert!(matches!(demo_borrowed_time(invalid), ffi::Err(_)));
            let record = FileTimes { modified: ffi::Option::None, samples: vec![invalid].into() };
            assert!(matches!(demo_file_times(record), ffi::Err(_)));
        }
    }

    #[test]
    fn primitive_ranges_roundtrip_exact_half_open_bounds() {
        use crate::generated::{
            RustRangeU32, RustRangeI32, RangeSelection, demo_range_identity, demo_range_vec,
            demo_maybe_range, demo_range_envelope, demo_roundtrip_range_envelope,
            demo_signed_range, demo_borrowed_range, demo_echo_optional_range,
        };
        use interoptopus::ffi;
        for (start, end) in [(2, 7), (4, 4), (12, 3)] {
            let ffi::Ok(range) = demo_range_identity(RustRangeU32 { start, end }) else { panic!("range roundtrip"); };
            assert_eq!((range.start, range.end), (start, end), "range bounds are not normalized");
        }
        let ffi::Ok(signed) = demo_signed_range(RustRangeI32 { start: -9, end: -2 }) else { panic!("signed range"); };
        assert_eq!((signed.start, signed.end), (-9, -2));
        let ffi::Ok(borrowed) = demo_borrowed_range(RustRangeU32 { start: 8, end: 1 }) else { panic!("borrowed range"); };
        assert_eq!((borrowed.start, borrowed.end), (8, 1));
        let ffi::Ok(option) = demo_echo_optional_range(ffi::Option::Some(RustRangeU32 { start: 7, end: 7 })) else { panic!("optional input"); };
        let ffi::Option::Some(option) = option else { panic!("optional input not forwarded"); };
        assert_eq!((option.start, option.end), (7, 7));
        let ranges = [RustRangeU32 { start: 5, end: 10 }, RustRangeU32 { start: 9, end: 2 }];
        let ffi::Ok(returned) = demo_range_vec(ffi::Slice::from_slice(&ranges)) else { panic!("vector of ranges"); };
        assert_eq!(returned.into_vec().into_iter().map(|r| (r.start, r.end)).collect::<Vec<_>>(), [(5, 10), (9, 2)]);
        let ffi::Ok(option) = demo_maybe_range() else { panic!("optional range"); };
        let ffi::Option::Some(range) = option else { panic!("range missing"); };
        assert_eq!((range.start, range.end), (4, 9));
        let ffi::Ok(envelope) = demo_range_envelope() else { panic!("range record"); };
        assert_eq!((envelope.current.start, envelope.current.end), (2, 7));
        assert!(matches!(envelope.optional, ffi::Option::Some(RustRangeU32 { start: 5, end: 5 })));
        let ffi::Ok(envelope) = demo_roundtrip_range_envelope(envelope) else { panic!("range record input"); };
        let RangeSelection::Partial(ranges) = envelope.selection else { panic!("expected partial ranges"); };
        assert_eq!(ranges.into_vec().into_iter().map(|r| (r.start, r.end)).collect::<Vec<_>>(), [(8, 12), (1, 3)]);
    }
    #[test]
    fn btree_maps_return_ordered_key_value_snapshots() {
        use crate::generated::{demo_map_pairs, demo_map_pairs_result, demo_map_paths, demo_maybe_map_pairs};
        use interoptopus::ffi;
        let pairs = |result: ffi::Vec<crate::generated::DemoMapPairsTuple>| {
            result.into_vec().into_iter().map(|pair| (pair.item0, pair.item1.into_string())).collect::<Vec<_>>()
        };
        let ffi::Ok(result) = demo_map_pairs() else { panic!("map output"); };
        assert_eq!(pairs(result), [(2, "two".to_owned()), (5, "five".to_owned()), (9, "nine".to_owned())]);
        let ffi::Ok(result) = demo_map_pairs_result() else { panic!("result map"); };
        let got = result.into_vec().into_iter().map(|pair| pair.item0).collect::<Vec<_>>();
        assert_eq!(got, [2, 5, 9]);
        let ffi::Ok(option) = demo_maybe_map_pairs() else { panic!("optional map"); };
        let ffi::Option::Some(result) = option else { panic!("some map"); };
        let got = result.into_vec().into_iter().map(|pair| pair.item0).collect::<Vec<_>>();
        assert_eq!(got, [2, 5, 9]);
        let ffi::Ok(result) = demo_map_paths() else { panic!("nested path map"); };
        let pairs = result.into_vec().into_iter().map(|pair| {
            (pair.item0.into_string(), pair.item1.into_vec().into_iter().map(ffi::Vec::into_vec).collect::<Vec<_>>())
        }).collect::<Vec<_>>();
        assert_eq!(pairs, [
            ("alpha".to_owned(), [b"a/1".to_vec(), b"a/2".to_vec()].to_vec()),
            ("zeta".to_owned(), [b"z/1".to_vec()].to_vec()),
        ]);
    }
    #[test]
    fn btree_sets_snapshot_elements_in_sorted_order() {
        use crate::generated::{demo_maybe_sorted_numbers, demo_sorted_numbers, demo_sorted_numbers_result, demo_sorted_words};
        use interoptopus::ffi;
        let ffi::Ok(numbers) = demo_sorted_numbers() else { panic!("set of numbers"); };
        assert_eq!(numbers.into_vec(), [1, 2, 3], "ordered and deduplicated");
        let ffi::Ok(words) = demo_sorted_words() else { panic!("set of borrowed strings"); };
        let strings = words.into_vec().into_iter().map(ffi::String::into_string).collect::<Vec<_>>();
        assert_eq!(strings, ["alpha", "zeta"], "borrowed elements become independent strings");
        let ffi::Ok(maybe) = demo_maybe_sorted_numbers() else { panic!("optional set"); };
        let ffi::Option::Some(maybe) = maybe else { panic!("expected set"); };
        assert_eq!(maybe.into_vec(), [4, 9], "optional return remains ordered");
        let ffi::Ok(numbers) = demo_sorted_numbers_result() else { panic!("result set"); };
        assert_eq!(numbers.into_vec(), [5, 7], "fallible return remains ordered");
    }
    #[test]
    fn shared_alias_clone_preserves_identity_and_reference_counts() {
        use crate::generated::{
            SharingToken, Repo, demo_shared_token_count, demo_shared_token_identity, demo_consume_shared_token,
        };
        use interoptopus::ffi;
        let ffi::Ok(token) = SharingToken::demo_create_shared_token() else { panic!("create shared token"); };
        let ffi::Ok(mut clone) = SharingToken::clone_shared(&token) else { panic!("explicit Arc clone"); };
        let ffi::Ok(true) = demo_shared_token_identity(&token, &clone) else { panic!("same Arc allocation"); };
        let ffi::Ok(2) = demo_shared_token_count(&token) else { panic!("two strong references"); };
        let ffi::Ok(2) = demo_consume_shared_token(&mut clone) else { panic!("consuming exactly one reference"); };
        let ffi::Ok(1) = demo_shared_token_count(&token) else { panic!("other owner survives the move"); };
        let ffi::Ok(repo) = Repo::open(ffi::Slice::from_slice(b".")) else { panic!("runtime service"); };
        let ffi::Ok(from_repo) = SharingToken::repo_shared_token(&repo) else { panic!("shared factory from service"); };
        let ffi::Ok(1) = demo_shared_token_count(&from_repo) else { panic!("independent shared result"); };
        assert!(matches!(SharingToken::demo_optional_token(false), ffi::Ok(ffi::Option::None)));
        assert!(matches!(SharingToken::demo_optional_token(true), ffi::Ok(ffi::Option::Some(_))));
        assert!(matches!(SharingToken::repo_optional_token(&repo, 0), ffi::Ok(ffi::Option::None)));
        assert!(matches!(SharingToken::repo_optional_token(&repo, 2), ffi::Err(_)));
    }
    #[test]
    fn smallvec_and_nonzero_outputs_are_lossless() {
        use crate::generated::{
            demo_maybe_nonzero, demo_maybe_small_numbers, demo_nonzero_count,
            demo_nonzero_ref, demo_small_nonzero, demo_small_numbers,
            demo_small_numbers_result, demo_small_record, demo_small_words,
        };
        use interoptopus::ffi;
        let ffi::Ok(words) = demo_small_words() else { panic!("small words"); };
        let words = words.into_vec().into_iter().map(ffi::String::into_string).collect::<Vec<_>>();
        assert_eq!(words, ["alpha", "zeta"]);
        let ffi::Ok(numbers) = demo_small_numbers() else { panic!("small numbers"); };
        assert_eq!(numbers.into_vec(), [2, 3, 5]);
        let ffi::Ok(nonzero) = demo_small_nonzero() else { panic!("small nonzero"); };
        assert_eq!(nonzero.into_vec(), [7, 11]);
        let ffi::Ok(maybe) = demo_maybe_small_numbers() else { panic!("optional smallvec"); };
        let ffi::Option::Some(numbers) = maybe else { panic!("expected numbers"); };
        assert_eq!(numbers.into_vec(), [2, 3, 5]);
        let ffi::Ok(numbers) = demo_small_numbers_result() else { panic!("fallible smallvec"); };
        assert_eq!(numbers.into_vec(), [2, 3, 5]);
        let ffi::Ok(record) = demo_small_record() else { panic!("mirrored SmallRecord"); };
        assert_eq!(record.count, 3);
        assert_eq!(record.ranks.into_vec(), [7, 11]);
        let words = record.words.into_vec().into_iter().map(ffi::String::into_string).collect::<Vec<_>>();
        assert_eq!(words, ["delta", "alpha"]);
        let ffi::Ok(nonzero) = demo_nonzero_count() else { panic!("nonzero value"); };
        assert_eq!(nonzero, 42);
        let ffi::Ok(nonzero) = demo_nonzero_ref() else { panic!("borrowed nonzero"); };
        assert_eq!(nonzero, 1);
        let ffi::Ok(maybe) = demo_maybe_nonzero() else { panic!("optional nonzero"); };
        let ffi::Option::Some(nonzero) = maybe else { panic!("expected nonzero"); };
        assert_eq!(nonzero, 4);
    }
    #[test]
    fn native_os_strings_preserve_encoded_bytes() {
        use crate::generated::{demo_maybe_native_name, demo_native_name, demo_native_name_ref, demo_native_record};
        use interoptopus::ffi;
        let ffi::Ok(name) = demo_native_name() else { panic!("native name"); };
        assert_eq!(name.into_vec(), std::ffi::OsString::from("tool").as_encoded_bytes());
        let ffi::Ok(maybe) = demo_maybe_native_name() else { panic!("optional native name"); };
        let ffi::Option::Some(fallback) = maybe else { panic!("optional name missing"); };
        assert_eq!(fallback.into_vec(), std::ffi::OsString::from("fallback").as_encoded_bytes());
        let ffi::Ok(reference) = demo_native_name_ref() else { panic!("borrowed native name"); };
        assert_eq!(reference.into_vec(), std::ffi::OsString::from("static").as_encoded_bytes());
        let ffi::Ok(record) = demo_native_record() else { panic!("native record"); };
        assert_eq!(record.program.into_vec(), std::ffi::OsString::from("program").as_encoded_bytes());
        let ffi::Option::Some(alternative) = record.fallback else { panic!("record fallback missing"); };
        assert_eq!(alternative.into_vec(), std::ffi::OsString::from("alternative").as_encoded_bytes());
    }
    #[test]
    fn csharp_bindings_generate() -> Result<(), Box<dyn std::error::Error>> {
        // The backend refuses an `ffi::Vec` whose helpers are not registered: the generated
        // `register` adds those of mirrors, and a target those of std element types.
        let inventory = crate::ffi_inventory();
        let generated = interoptopus_csharp::RustLibrary::builder(inventory)
            .dll_name("facade")
            .dispatch(interoptopus_csharp::dispatch::Dispatch::single_file("Facade"))
            .build()
            .process()?;
        let temp = tempfile::tempdir()?;
        generated.write_buffers_to(temp.path())?;
        // Stage the generated C# source for semantic comparison in this temp workspace.
        let differential = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent().expect("fixture workspace").join("differential");
        std::fs::create_dir_all(&differential)?;
        generated.write_buffers_to(&differential)?;
        let source = std::fs::read_dir(temp.path())?
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "cs"))
            .map(|entry| std::fs::read_to_string(entry.path()))
            .collect::<Result<Vec<_>, _>>()?
            .join("\n");
        assert!(source.contains("options.Dispose();"), "C# must invalidate a consumed options parameter");
        assert!(source.contains("owner_.Dispose();"), "C# must invalidate a consumed method receiver");
        assert!(source.contains("options.__ReleaseCall(true);"), "C# must release a consumed exclusive service reference");
        assert!(source.contains("owner_.__ReleaseCall(true);"), "C# must release a consumed method receiver");
        Ok(())
    }
}
"#;

    const FACADE_RUNTIME: &str = r#"
use interoptopus::ffi;

#[ffi]
#[derive(Debug, PartialOrd, PartialEq, Copy, Clone)]
pub enum Error {
    Fail,
}

pub fn error<E: std::fmt::Display>(_: E) -> Error {
    Error::Fail
}

#[repr(align(32))]
pub struct Repo(demo::Repo);

#[cfg(test)]
thread_local! { static DROPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(test)]
impl Drop for Repo {
    fn drop(&mut self) { DROPS.set(DROPS.get() + 1); }
}

#[test]
fn scoped_services_have_independent_storage_and_drop_their_payload_once() {
    use crate::generated::Repo as Service;
    assert_eq!(std::mem::size_of::<Repo>(), 0);
    assert_eq!(std::mem::align_of::<Repo>(), 32);
    let open = || match Service::open(ffi::Slice::from_slice(b".")) { ffi::Ok(r) => r, _ => panic!("open") };
    let before = DROPS.get();
    let first = open();
    let second = open();
    assert!(!std::ptr::eq(&first, &second));
    drop(first);
    assert_eq!(DROPS.get(), before + 1);
    drop(second);
    assert_eq!(DROPS.get(), before + 2);
}

// Converting through this holder deliberately loses the native counter state.
impl From<demo::SampleCounter> for Repo { fn from(_: demo::SampleCounter) -> Self { Self(demo::Repo) } }
impl Repo { pub fn sample_counter(&self) -> demo::SampleCounter { demo::seeded_counter(0) } }

impl From<demo::Repo> for Repo {
    fn from(repo: demo::Repo) -> Self {
        Self(repo)
    }
}

impl Repo {
    pub fn repo(&self) -> &demo::Repo {
        &self.0
    }

    pub fn update<T>(&mut self, body: impl FnOnce(&mut demo::Repo) -> Result<T, Error>) -> Result<T, Error> {
        body(&mut self.0)
    }
}

pub fn path(bytes: &ffi::Slice<u8>) -> Result<std::path::PathBuf, Error> {
    std::str::from_utf8(bytes.as_slice()).map(std::path::PathBuf::from).map_err(error)
}

pub fn bits(value: &u32) -> Result<demo::Bits, Error> {
    Ok(demo::Bits(*value))
}

pub fn bits_out(bits: &demo::Bits) -> u32 {
    bits.0
}

pub fn path_out(path: &std::path::Path) -> ffi::Vec<u8> {
    ffi::Vec::from_vec(path.to_string_lossy().as_bytes().to_vec())
}
"#;

    #[test]
    fn response_omits_absent_fields() {
        let json = serde_json::to_string(&run(Command::Extract, "{}")).unwrap();
        assert!(json.contains(r#""command":"extract""#));
        assert!(!json.contains(r#""result""#));
    }
}
