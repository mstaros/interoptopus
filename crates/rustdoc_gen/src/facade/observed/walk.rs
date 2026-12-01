//! Public, defaulted visitor traits whose by-value event hooks can be counted inside a walk.
use super::{BTreeMap, Classifier, Function, GenericArg, GenericBound, GenericParamDefKind, HashMap, Renderer,
    TraitBoundModifier, Type, plain_args, raw, rust_path};
use std::fmt::Write as _;
use rustdoc_types::{Crate, Id, ItemEnum};

#[derive(Clone, Debug)]
pub struct Visitor {
    pub(super) public: String,
    pub(super) hooks: Vec<String>,
}

/// Canonical trait and event paths. IDs are local to each rustdoc file.
pub type Visitors = BTreeMap<(String, String), Visitor>;

fn one_lifetime(path: &rustdoc_types::Path) -> Option<&str> {
    match plain_args(path)? {
        [GenericArg::Lifetime(name)] => Some(name),
        _ => None,
    }
}

pub(super) fn record_visitors(krate: &Crate, renderer: &Renderer, public: &HashMap<Id, String>, visitors: &mut Visitors) {
    for (id, public_path) in public {
        let Some(item) = krate.index.get(id) else { continue };
        let ItemEnum::Trait(tr) = &item.inner else { continue };
        let [param] = tr.generics.params.as_slice() else { continue };
        if item.crate_id != 0 || item.deprecation.is_some() || tr.is_auto || tr.is_unsafe
            || !matches!(&param.kind, GenericParamDefKind::Lifetime { outlives } if outlives.is_empty())
            || !tr.generics.where_predicates.is_empty()
            || !tr.bounds.iter().all(|b| matches!(b, GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None }
                if generic_params.is_empty() && renderer.path(trait_) == "core::marker::Sized"))
            || tr.implementations.iter().any(|id| matches!(krate.index.get(id).map(|i| &i.inner),
                Some(ItemEnum::Impl(imp)) if matches!(imp.for_, Type::Generic(_)))) { continue; }
        let Some(path) = krate.paths.get(id) else { continue };
        // An independent counter can implement the trait only if every other member has a default.
        let Some(methods) = tr.items.iter().map(|id| {
            let method = krate.index.get(id)?;
            let ItemEnum::Function(f) = &method.inner else { return None };
            f.has_body.then_some((method, f))
        }).collect::<Option<Vec<_>>>() else { continue };
        let mut by_event: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (item, f) in methods {
            let [(receiver, Type::BorrowedRef { lifetime: None, is_mutable: true, type_ }), (_, Type::ResolvedPath(event))] = f.sig.inputs.as_slice() else { continue };
            if receiver != "self" || !matches!(&**type_, Type::Generic(name) if name == "Self")
                || item.deprecation.is_some() || f.header.is_async || f.header.is_unsafe || !matches!(f.header.abi, rustdoc_types::Abi::Rust)
                || !f.generics.params.is_empty() || !f.generics.where_predicates.is_empty() || f.sig.output.is_some()
                || one_lifetime(event) != Some(param.name.as_str()) { continue; }
            if let Some(name) = &item.name { by_event.entry(renderer.path(event)).or_default().push(name.clone()); }
        }
        for (event, mut hooks) in by_event {
            hooks.sort();
            visitors.insert((path.path.join("::"), event), Visitor { public: public_path.clone(), hooks });
        }
    }
}

/// The visitor, node and event must agree on the one freely chosen lifetime.
pub(super) fn infer(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer, event: &str) -> Option<(String, Visitor)> {
    if f.owner.is_some() || f.deprecated || f.header.is_unsafe || f.header.is_async || !matches!(f.header.abi, rustdoc_types::Abi::Rust)
        || f.output.is_some() || f.has_other_bounds || !f.consts.is_empty() || f.generics.len() != 1 { return None; }
    let [lt] = f.local_lifetimes.as_slice() else { return None };
    let [(_, Type::BorrowedRef { lifetime: None, is_mutable: true, type_: visitor }),
        (_, Type::BorrowedRef { lifetime, is_mutable: false, type_: node })] = f.params.as_slice() else { return None };
    let (Type::Generic(v), Type::ResolvedPath(node)) = (&**visitor, &**node) else { return None };
    if lifetime.as_ref().is_some_and(|name| name != lt) || !(matches!(plain_args(node), Some([])) || one_lifetime(node) == Some(lt)) { return None; }
    let [GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None }] = f.generics.get(v)?.as_slice() else { return None };
    if !generic_params.is_empty() || one_lifetime(trait_) != Some(lt) { return None; }
    let canonical = renderer.path(trait_);
    let mut visitor = classifier.implementations().event_visitors.get(&(canonical.clone(), event.to_owned()))?.clone();
    if classifier.excludes(&canonical) || classifier.excludes(&visitor.public) || classifier.mapping(&canonical).is_some() { return None; }
    visitor.hooks.retain(|hook| !classifier.excludes(&format!("{canonical}::{hook}")) && !classifier.excludes(&format!("{}::{hook}", visitor.public)));
    (!visitor.hooks.is_empty()).then(|| (renderer.path(node), visitor))
}

impl Visitor {
    /// Each implementation replaces exactly one hook and inherits every other default body.
    pub(super) fn implementations(&self, event: &str) -> String {
        let tr = rust_path(&self.public);
        let event = rust_path(event);
        self.hooks.iter().enumerate().map(|(i, name)| format!(
            "impl<'a> {tr}<'a> for WalkCounter<{i}> {{ fn {}(&mut self, _: {event}<'a>) {{ self.0 += 1; }} }}", raw(name)
        )).collect::<Vec<_>>().join("\n        ")
    }

    pub(super) fn select_hook(&self) -> String {
        let mut choices = String::new();
        for (i, hook) in self.hooks.iter().enumerate() { let _ = write!(choices, "{hook:?} => {i}, "); }
        format!("let hook_ = match hook.as_str() {{ {choices}_ => return Err(runtime::error(\"unknown visitor hook\")) }};")
    }

    pub(super) fn count(&self, path: &str) -> String {
        let callee = rust_path(path);
        let mut arms = String::new();
        for i in 0..self.hooks.len() {
            let _ = write!(arms, "{i} => {{ let mut visitor = WalkCounter::<{i}>(0); {callee}(&mut visitor, view_); visitor.0 }}, ");
        }
        format!("match hook_ {{ {arms}_ => unreachable!() }}")
    }
}
