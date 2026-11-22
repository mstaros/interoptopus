//! Type-map proposals (todo E3c). `analyze` collects the types that block pending items and
//! proposes a mapping for each from what it implements: `string` for `Display` plus `FromStr` or
//! `TryFrom<&str>`; `bytes` for `From<&[u8]>` or `From<Vec<u8>>` (in) and `AsRef<[u8]>` or a
//! `Deref` to bytes (out). Owners blocked as receivers become handle candidates, measured as keyed
//! handles and listed apart, since accepting one needs its rebuild and key. Each proposal is ranked
//! by the blocked items it unblocks, and the items it removes a blocker from, when classified and
//! lowered (`facade::verdict`) with it applied. A
//! person accepts a proposal by moving it into the type map; the emitter lowers an accepted
//! mapping through the same traits (E5's convert kind).

use std::collections::{BTreeMap, HashMap, HashSet};

use rustdoc_types::Type;

use crate::classify::{
    AS_REF_BYTES, Category, Classifier, DISPLAY, FROM_BYTE_VEC, FROM_BYTES, FROM_STR, HANDLE_PLACEHOLDER, Implementations, KEY_PLACEHOLDER, Keyed,
    Mapping, Reason, TRY_FROM_STR, VALUE_PLACEHOLDER,
};
use crate::facade;
use crate::manifest::Proposal;
use crate::render::{Renderer, type_args};
use crate::surface::{Function, Receiver};

const SEND: &str = "core::marker::Send";
const SYNC: &str = "core::marker::Sync";

/// Ranked type-map proposals and handle candidates.
#[derive(Debug, Default)]
pub struct Proposals {
    /// Type-map entries a person can accept.
    pub entries: Vec<Proposal>,
    /// Types that could become handles once the per-type handle kind exists.
    pub handles: Vec<Proposal>,
}

/// What `propose` reads besides the functions.
pub struct Context<'a> {
    /// Renders paths of the root crate.
    pub renderer: &'a Renderer,
    /// The classifier with the manifest's type map.
    pub classifier: &'a Classifier<'a>,
    /// Trait implementations of the root crate and its dependencies.
    pub implementations: &'a Implementations,
    /// Public path to canonical path, as `surface::public_to_canonical` returns it.
    pub public: &'a HashMap<String, String>,
}

/// Proposes mappings for the types that block the `pending` items.
#[must_use]
pub fn propose(functions: &[Function], pending: &HashSet<&str>, context: &Context<'_>) -> Proposals {
    let blocked: Vec<(&Function, Vec<Reason>)> = functions
        .iter()
        .filter(|function| pending.contains(function.path.as_str()))
        .map(|function| (function, facade::verdict(function, &lowering(context.classifier, context)).reasons))
        .filter(|(_, reasons)| !reasons.is_empty())
        .collect();
    let mut types: BTreeMap<&str, bool> = BTreeMap::new();
    for (_, reasons) in &blocked {
        for reason in reasons {
            if let Some(ty) = reason.ty.as_deref() {
                *types.entry(ty).or_default() |= reason.category == Category::Receiver;
            }
        }
    }
    let names = public_names(context.public);
    let mut proposals = Proposals::default();
    for (ty, receiver) in types {
        let name = names.get(ty).map_or(ty, String::as_str);
        let measure = |mapping: Mapping, directions: Vec<&str>, evidence: Vec<String>| ranked(&blocked, context, ty, name, mapping, directions, evidence);
        if let Some((directions, evidence)) = string_like(ty, context.implementations) {
            proposals.entries.push(measure(Mapping::String, directions, evidence));
        }
        if let Some((directions, evidence)) = byte_like(ty, context) {
            proposals.entries.push(measure(Mapping::Bytes, directions, evidence));
        }
        if receiver {
            if !context.implementations.has_lifetime(ty) {
                let factories = owned_factories(ty, functions, context);
                if !factories.is_empty() {
                    let evidence = factories
                        .into_iter()
                        .take(5)
                        .map(|path| format!("factory: {path}"))
                        .chain(std::iter::once("opaque service retains its Rust value; Send + Sync require build validation".to_owned()))
                        .collect();
                    proposals.entries.push(measure(Mapping::Owned, Vec::new(), evidence));
                }
            }
            proposals.handles.push(measure(keyed_probe(ty, context), Vec::new(), handle_evidence(ty, functions, context)));
        }
    }
    for list in [&mut proposals.entries, &mut proposals.handles] {
        list.retain(|proposal| proposal.reduces > 0);
        list.sort_by(|a, b| {
            b.unblocks.cmp(&a.unblocks).then(b.reduces.cmp(&a.reduces)).then_with(|| a.ty.cmp(&b.ty)).then_with(|| a.mapping.cmp(&b.mapping))
        });
    }
    proposals
}

/// Public functions that can create a detached, owned value without inventing a
/// reconstruction expression. A mapped service's shared receiver is safe: it supplies
/// a borrow for the factory call, while the return value owns its state independently.
/// These are candidates, not proofs of Send + Sync or valid generic substitutions.
fn owned_factories(ty: &str, functions: &[Function], context: &Context<'_>) -> Vec<String> {
    let renderer = context.renderer;
    let mut factories: Vec<String> = functions
        .iter()
        .filter(|function| !function.header.is_async && !function.header.is_unsafe)
        .filter(|function| match function.receiver {
            Receiver::None => function.owner.as_deref().is_none_or(|owner| {
                owner == ty || context.classifier.mapping(owner) != Some(Mapping::Owned)
            }),
            Receiver::Shared => function.owner.as_deref().is_some_and(|owner| context.classifier.mapping(owner) == Some(Mapping::Handle)),
            _ => false,
        })
        .filter(|function| function.output.as_ref().is_some_and(|output| match output {
            Type::Generic(name) if name == "Self" => function.owner.as_deref() == Some(ty),
            _ => returns_owned(output, ty, renderer),
        }))
        .map(|function| function.path.clone())
        .collect();
    factories.sort();
    factories.dedup();
    factories
}

/// Only a direct owned result, or Result<T, E> thereof, can be a service factory.
/// Option<T>, borrowed T and other wrappers do not imply a constructible service.
fn returns_owned(output: &Type, ty: &str, renderer: &Renderer) -> bool {
    let Type::ResolvedPath(path) = output else { return false };
    let canonical = renderer.path(path);
    canonical == ty || (canonical == "core::result::Result" && type_args(path).first().is_some_and(|inner| returns_owned(inner, ty, renderer)))
}
/// The proposal for `ty`, measured by re-classifying the items it blocks with `mapping` applied.
fn ranked(
    blocked: &[(&Function, Vec<Reason>)],
    context: &Context<'_>,
    ty: &str,
    name: &str,
    mapping: Mapping,
    directions: Vec<&str>,
    evidence: Vec<String>,
) -> Proposal {
    let label = match &mapping {
        Mapping::String => "string",
        Mapping::Bytes => "bytes",
        Mapping::Path => "path",
        Mapping::Handle => "handle",
        Mapping::Owned => "owned",
        Mapping::Shared => "shared",
        Mapping::Custom(_) => "custom",
        Mapping::Keyed(_) => "keyed",
    };
    let applied = context.classifier.with(ty, mapping);
    let (mut unblocks, mut reduces) = (0, 0);
    for (function, reasons) in blocked.iter().filter(|(_, reasons)| reasons.iter().any(|reason| reason.ty.as_deref() == Some(ty))) {
        let remaining = facade::verdict(function, &lowering(&applied, context)).reasons.len();
        if remaining == 0 {
            unblocks += 1;
        }
        if remaining < reasons.len() {
            reduces += 1;
        }
    }
    Proposal {
        ty: name.to_owned(),
        mapping: label.to_owned(),
        directions: directions.into_iter().map(str::to_owned).collect(),
        evidence,
        unblocks,
        reduces,
        probe: None,
    }
}

/// The emitter's context for classifying and lowering with `classifier`.
fn lowering<'a>(classifier: &'a Classifier<'a>, context: &'a Context<'a>) -> facade::Context<'a> {
    facade::Context { renderer: context.renderer, classifier, runtime: "crate::runtime", provenance: "", vector_helpers: crate::manifest::VectorHelpers::Manual }
}

/// A keyed mapping for `ty` that classifies and lowers like any keyed handle; it measures a handle
/// candidate, whose real rebuild and key a person supplies on acceptance.
fn keyed_probe(ty: &str, context: &Context<'_>) -> Mapping {
    Mapping::Keyed(Keyed {
        handle: context.classifier.handles().next().unwrap_or_default().to_owned(),
        key: Some("u64".to_owned()),
        rebuild: [HANDLE_PLACEHOLDER, KEY_PLACEHOLDER].concat(),
        fallible: false,
        key_of: Some(VALUE_PLACEHOLDER.to_owned()),
        name: ty.to_owned(),
    })
}

/// `Display` plus a way to parse: crosses as text both ways.
fn string_like(ty: &str, implementations: &Implementations) -> Option<(Vec<&'static str>, Vec<String>)> {
    if !implementations.implements(ty, DISPLAY) {
        return None;
    }
    let parsers: Vec<String> = [(FROM_STR, "FromStr"), (TRY_FROM_STR, "TryFrom<&str>")]
        .into_iter()
        .filter(|(reference, _)| implementations.implements_reference(ty, reference))
        .map(|(_, name)| name.to_owned())
        .collect();
    (!parsers.is_empty()).then(|| (vec!["in", "out"], std::iter::once("Display".to_owned()).chain(parsers).collect()))
}

/// Built from bytes (in), or viewed as bytes (out).
fn byte_like(ty: &str, context: &Context<'_>) -> Option<(Vec<&'static str>, Vec<String>)> {
    let implementations = context.implementations;
    let inputs: Vec<String> = [(FROM_BYTES, "From<&[u8]>"), (FROM_BYTE_VEC, "From<Vec<u8>>")]
        .into_iter()
        .filter(|(reference, _)| implementations.implements_reference(ty, reference))
        .map(|(_, name)| name.to_owned())
        .collect();
    let mut outputs = Vec::new();
    if implementations.implements_reference(ty, AS_REF_BYTES) {
        outputs.push("AsRef<[u8]>".to_owned());
    }
    if let Some(target) = implementations.deref_target(ty)
        && (target == "[u8]" || context.classifier.mapping(target) == Some(Mapping::Bytes))
    {
        outputs.push(format!("Deref<Target = {target}>"));
    }
    let mut directions = Vec::new();
    if !inputs.is_empty() {
        directions.push("in");
    }
    if !outputs.is_empty() {
        directions.push("out");
    }
    (!directions.is_empty()).then(|| (directions, inputs.into_iter().chain(outputs).collect()))
}

/// What speaks for or against `ty` as a handle.
fn handle_evidence(ty: &str, functions: &[Function], context: &Context<'_>) -> Vec<String> {
    let methods = functions.iter().filter(|function| function.owner.as_deref() == Some(ty) && function.receiver == Receiver::Shared).count();
    let producers = functions.iter().filter(|function| function.output.as_ref().is_some_and(|output| returns(output, ty, context.renderer))).count();
    let mut evidence = vec![format!("&self methods: {methods}"), format!("returned by: {producers}")];
    if context.implementations.has_lifetime(ty) {
        evidence.push("borrows a lifetime: needs a key".to_owned());
    }
    let shared = context.implementations.implements(ty, SEND) && context.implementations.implements(ty, SYNC);
    evidence.push(if shared { "Send + Sync" } else { "not Send + Sync" }.to_owned());
    evidence
}

/// Whether `output`, through `Result` and `Option`, is the type at `ty`.
fn returns(output: &Type, ty: &str, renderer: &Renderer) -> bool {
    let Type::ResolvedPath(path) = output else { return false };
    let canonical = renderer.path(path);
    canonical == ty
        || (matches!(canonical.as_str(), "core::result::Result" | "core::option::Option")
            && type_args(path).first().is_some_and(|inner| returns(inner, ty, renderer)))
}

/// The shortest public path of each canonical path.
fn public_names(public: &HashMap<String, String>) -> HashMap<&str, String> {
    let mut names: HashMap<&str, String> = HashMap::new();
    for (path, canonical) in public {
        let name = names.entry(canonical.as_str()).or_insert_with(|| path.clone());
        if (path.len(), path.as_str()) < (name.len(), name.as_str()) {
            name.clone_from(path);
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::render::tests::resolved;

    fn renderer() -> Renderer {
        Renderer::from_paths([(1, "demo::Repo"), (2, "demo::inner::Name"), (3, "demo::Blob"), (4, "demo::Commit"), (5, "core::result::Result"), (6, "demo::Error")])
    }

    fn function(path: &str, owner: Option<&str>, receiver: Receiver, params: Vec<(&str, Type)>, output: Option<Type>) -> Function {
        Function {
            path: path.to_owned(),
            name: path.rsplit("::").next().unwrap_or(path).to_owned(),
            owner: owner.map(str::to_owned),
            owner_public: owner.map(str::to_owned),
            receiver,
            params: params.into_iter().map(|(name, ty)| (name.to_owned(), ty)).collect(),
            output,
            generics: BTreeMap::new(),
            has_other_bounds: false,
            independent_inputs: Vec::new(),
            consts: Vec::new(),
            deprecated: false,
            header: crate::surface::TEST_HEADER,
        }
    }

    #[test]
    fn proposals_are_ranked_by_what_they_unblock() {
        let name = || resolved(2, Vec::new());
        let functions = vec![
            function("demo::parse", None, Receiver::None, vec![("name", name())], None),
            function("demo::Repo::blob", Some("demo::Repo"), Receiver::Shared, vec![("name", name())], Some(resolved(3, Vec::new()))),
            function("demo::Commit::name", Some("demo::Commit"), Receiver::Shared, Vec::new(), Some(name())),
            function("demo::commit", None, Receiver::None, Vec::new(), Some(resolved(4, Vec::new()))),
        ];
        let renderer = renderer();
        let implementations = Implementations::from_pairs([
            (DISPLAY, "demo::inner::Name"),
            (FROM_STR, "demo::inner::Name"),
            (AS_REF_BYTES, "demo::Blob"),
            (SEND, "demo::Commit"),
            (SYNC, "demo::Commit"),
        ])
        .with_facts([], &["demo::Commit"]);
        let type_map = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle)]);
        let classifier = Classifier::new(&renderer, &type_map, &[], &implementations);
        let public = HashMap::from([("demo::Name".to_owned(), "demo::inner::Name".to_owned())]);
        let pending: HashSet<&str> = functions.iter().map(|function| function.path.as_str()).collect();
        let context = Context { renderer: &renderer, classifier: &classifier, implementations: &implementations, public: &public };
        let proposals = propose(&functions, &pending, &context);

        let entries: Vec<(&str, &str, usize, usize)> =
            proposals.entries.iter().map(|proposal| (proposal.ty.as_str(), proposal.mapping.as_str(), proposal.unblocks, proposal.reduces)).collect();
        assert_eq!(entries, [("demo::Name", "string", 1, 3), ("demo::Blob", "bytes", 0, 1)]);
        assert_eq!(proposals.entries[0].directions, ["in", "out"]);
        assert_eq!(proposals.entries[0].evidence, ["Display", "FromStr"]);
        assert_eq!(proposals.entries[1].directions, ["out"]);

        let [commit] = proposals.handles.as_slice() else { panic!("one handle candidate: {:?}", proposals.handles) };
        assert_eq!((commit.ty.as_str(), commit.mapping.as_str(), commit.unblocks, commit.reduces), ("demo::Commit", "keyed", 1, 2));
        assert_eq!(commit.evidence, ["&self methods: 1", "returned by: 1", "borrows a lifetime: needs a key", "Send + Sync"]);
    }

    #[test]
    fn owned_service_is_proposed_for_a_persistent_builder() {
        let renderer = Renderer::from_paths([(1, "demo::Options")]);
        let implementations = Implementations::default();
        let type_map = BTreeMap::new();
        let classifier = Classifier::new(&renderer, &type_map, &[], &implementations);
        let functions = vec![
            function("demo::Options::new", Some("demo::Options"), Receiver::None, Vec::new(), Some(Type::Generic("Self".to_owned()))),
            function("demo::Options::enabled", Some("demo::Options"), Receiver::Value, vec![("enabled", Type::Primitive("bool".to_owned()))], Some(Type::Generic("Self".to_owned()))),
            function("demo::Options::is_enabled", Some("demo::Options"), Receiver::Shared, Vec::new(), Some(Type::Primitive("bool".to_owned()))),
        ];
        let public = HashMap::new();
        let pending: HashSet<&str> = functions.iter().map(|function| function.path.as_str()).collect();
        let context = Context { renderer: &renderer, classifier: &classifier, implementations: &implementations, public: &public };
        let proposals = propose(&functions, &pending, &context);
        let owned = proposals.entries.iter().find(|item| item.mapping == "owned").expect("a constructible persistent service");
        assert_eq!(owned.ty, "demo::Options");
        assert_eq!((owned.unblocks, owned.reduces), (3, 3));
    }
    #[test]
    fn owned_service_is_proposed_from_another_services_factory() {
        let renderer = Renderer::from_paths([
            (1, "demo::Repo"), (2, "demo::produced::Settings"),
            (3, "core::result::Result"), (4, "demo::Error"),
        ]);
        let type_map = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle)]);
        let implementations = Implementations::default();
        let classifier = Classifier::new(&renderer, &type_map, &[], &implementations);
        let output = resolved(3, vec![
            rustdoc_types::GenericArg::Type(resolved(2, Vec::new())),
            rustdoc_types::GenericArg::Type(resolved(4, Vec::new())),
        ]);
        let functions = vec![
            function("demo::Repo::make_settings", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(output)),
            function("demo::produced::Settings::enable", Some("demo::produced::Settings"), Receiver::Value,
                vec![("enable", Type::Primitive("bool".to_owned()))], Some(Type::Generic("Self".to_owned()))),
            function("demo::produced::Settings::active", Some("demo::produced::Settings"), Receiver::Shared,
                Vec::new(), Some(Type::Primitive("bool".to_owned()))),
        ];
        let public = HashMap::new();
        let pending: HashSet<&str> = functions.iter().map(|function| function.path.as_str()).collect();
        let context = Context { renderer: &renderer, classifier: &classifier, implementations: &implementations, public: &public };
        let proposals = propose(&functions, &pending, &context);
        let candidate = proposals.entries.iter().find(|candidate| candidate.ty == "demo::produced::Settings" && candidate.mapping == "owned")
            .expect("a shared method of a mapped service constructs the owned type");
        assert_eq!((candidate.unblocks, candidate.reduces), (3, 3));
        assert!(candidate.evidence.iter().any(|evidence| evidence == "factory: demo::Repo::make_settings"));
    }
    #[test]
    fn bytes_come_from_conversions_and_deref_targets() {
        let renderer = renderer();
        let implementations = Implementations::from_pairs([(FROM_BYTES, "&demo::Blob")]).with_facts([("demo::Blob", "[u8]")], &[]);
        let type_map = BTreeMap::new();
        let classifier = Classifier::new(&renderer, &type_map, &[], &implementations);
        let public = HashMap::new();
        let context = Context { renderer: &renderer, classifier: &classifier, implementations: &implementations, public: &public };
        let (directions, evidence) = byte_like("demo::Blob", &context).expect("byte-like");
        assert_eq!(directions, ["in", "out"]);
        assert_eq!(evidence, ["From<&[u8]>", "Deref<Target = [u8]>"]);
        assert!(string_like("demo::Blob", &implementations).is_none());
    }
}