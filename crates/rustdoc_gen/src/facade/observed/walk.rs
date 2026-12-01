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

/// Compare nominal types across rustdoc files, binding only the event lifetime.
fn input_key(path: &rustdoc_types::Path, lifetimes: &[String], classifier: &Classifier<'_>, renderer: &Renderer) -> Option<String> {
    let mut key = renderer.path(path);
    if classifier.excludes(&key) || classifier.mapping(&key).is_some() { return None; }
    let args = plain_args(path)?;
    if !args.is_empty() {
        let args = args.iter().map(|arg| match arg {
            GenericArg::Lifetime(lt) if lifetimes.contains(lt) => Some("'_".to_owned()),
            GenericArg::Type(Type::ResolvedPath(inner)) => input_key(inner, lifetimes, classifier, renderer),
            GenericArg::Type(Type::Primitive(name)) => Some(name.clone()),
            _ => None,
        }).collect::<Option<Vec<_>>>()?;
        let _ = write!(key, "<{}>", args.join(","));
    }
    Some(key)
}

type FieldPatterns = BTreeMap<String, BTreeMap<String, Vec<String>>>;
pub type Routes = Vec<(String, Option<String>)>;

#[derive(Default)]
pub(super) struct Inputs {
    direct: BTreeMap<String, Vec<String>>,
    fields: FieldPatterns,
    optional_fields: FieldPatterns,
}

impl Inputs {
    pub(super) fn record(&mut self, payload: &rustdoc_types::Path, lt: &String, pattern: &str, classifier: &Classifier<'_>, renderer: &Renderer) {
        let Some(key) = input_key(payload, std::slice::from_ref(lt), classifier, renderer) else { return };
        self.direct.entry(key).or_default().push(pattern.to_owned());
        let owner = renderer.path(payload);
        let Some(record) = classifier.implementations().observation_fields.get(&owner) else { return };
        if classifier.excludes(&record.public) || !plain_args(payload).is_some_and(|args| args.len() == record.lifetimes.len()
            && args.iter().all(|arg| matches!(arg, GenericArg::Lifetime(name) if name == lt))) { return; }
        for (field, ty) in &record.fields {
            if let Type::ResolvedPath(path) = ty
                && super::permitted_field(classifier, &owner, &record.public, field)
                && let Some(key) = input_key(path, &record.lifetimes, classifier, renderer) {
                let field_path = format!("{}::{field}", record.public);
                self.fields.entry(key).or_default().entry(field_path.clone()).or_default().push(pattern.to_owned());
                if renderer.path(path) == "core::option::Option"
                    && let Some([GenericArg::Type(Type::ResolvedPath(inner))]) = plain_args(path)
                    && let Some(inner_key) = input_key(inner, &record.lifetimes, classifier, renderer) {
                    self.optional_fields.entry(inner_key).or_default().entry(field_path).or_default().push(pattern.to_owned());
                }
            }
        }
    }

    pub(super) fn resolve(&self, key: &str) -> Option<(Routes, bool)> {
        if let Some(patterns) = self.direct.get(key) { return Some((vec![(patterns.join(" | "), None)], false)); }
        // Prefer exact field types. Unwrap one Option only when no exact field supplies this input.
        let (fields, optional) = match self.fields.get(key) {
            Some(fields) => (fields, false),
            None => (self.optional_fields.get(key)?, true),
        };
        // Different event variants can supply different fields. Within one variant the field must be unique.
        let mut seen = std::collections::BTreeSet::new();
        if !fields.values().flatten().all(|pattern| seen.insert(pattern)) { return None; }
        Some((fields.iter().map(|(field, patterns)| (patterns.join(" | "), Some(field.clone()))).collect(), optional))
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
    if lifetime.as_ref().is_some_and(|name| name != lt) { return None; }
    let key = input_key(node, &f.local_lifetimes, classifier, renderer)?;
    let [GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None }] = f.generics.get(v)?.as_slice() else { return None };
    if !generic_params.is_empty() || one_lifetime(trait_) != Some(lt) { return None; }
    let canonical = renderer.path(trait_);
    let mut visitor = classifier.implementations().event_visitors.get(&(canonical.clone(), event.to_owned()))?.clone();
    if classifier.excludes(&canonical) || classifier.excludes(&visitor.public) || classifier.mapping(&canonical).is_some() { return None; }
    visitor.hooks.retain(|hook| !classifier.excludes(&format!("{canonical}::{hook}")) && !classifier.excludes(&format!("{}::{hook}", visitor.public)));
    (!visitor.hooks.is_empty()).then_some((key, visitor))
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

    pub(super) fn count(&self, path: &str, field: Option<&str>, optional: bool) -> String {
        let callee = rust_path(path);
        let input = field.and_then(|p| p.rsplit_once("::")).map_or_else(|| "view_".to_owned(), |(_, name)| format!("&view_.{}", raw(name)));
        let argument = if optional { "value_" } else { &input };
        let mut arms = String::new();
        for i in 0..self.hooks.len() {
            let _ = write!(arms, "{i} => {{ let mut visitor = WalkCounter::<{i}>(0); {callee}(&mut visitor, {argument}); visitor.0 }}, ");
        }
        let count = format!("match hook_ {{ {arms}_ => unreachable!() }}");
        if optional { format!("::core::option::Option::as_ref({input}).map(|value_| {count})") } else { format!("Some({count})") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_require_one_field_per_variant_and_prefer_the_payload() {
        let mut inputs = Inputs::default();
        let first = vec!["First(view_)".to_owned(), "AlsoFirst(view_)".to_owned()];
        inputs.optional_fields.entry("Node".into()).or_default().insert("Pair::maybe".into(), first.clone());
        assert_eq!(inputs.resolve("Node"), Some((vec![(first.join(" | "), Some("Pair::maybe".into()))], true)));
        inputs.optional_fields.get_mut("Node").unwrap().insert("Pair::other".into(), first.clone());
        assert!(inputs.resolve("Node").is_none());
        inputs.fields.entry("Node".into()).or_default().insert("Pair::left".into(), first.clone());
        let mut expected = vec![(first.join(" | "), Some("Pair::left".into()))];
        assert_eq!(inputs.resolve("Node"), Some((expected.clone(), false)));
        inputs.fields.get_mut("Node").unwrap().insert("Triple::middle".into(), vec!["Other(view_)".into()]);
        expected.push(("Other(view_)".into(), Some("Triple::middle".into())));
        assert_eq!(inputs.resolve("Node"), Some((expected, false)));
        inputs.fields.get_mut("Node").unwrap().insert("Pair::right".into(), first.clone());
        assert!(inputs.resolve("Node").is_none());
        inputs.direct.insert("Node".into(), first.clone());
        assert_eq!(inputs.resolve("Node"), Some((vec![(first.join(" | "), None)], false)));
    }
}
