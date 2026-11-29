//! The public function surface of a crate: the public inherent methods of its types and its public
//! free functions, re-exported ones included, each under its public path.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use rustdoc_types::{AssocItemConstraintKind, Crate, GenericArg, GenericArgs, GenericBound, GenericParamDefKind, Id, Item, ItemEnum, ItemKind, Path, Term, TraitBoundModifier, Type, Visibility, WherePredicate};

use crate::classify::{Implementations, plain_args};
use crate::render::Renderer;

/// The rustdoc `crate_id` of the documented crate itself.
const LOCAL_CRATE: u32 = 0;

/// How a method takes `self`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Receiver {
    /// An associated or free function.
    None,
    /// `&self`.
    Shared,
    /// `&mut self`.
    Exclusive,
    /// `self` by value.
    Value,
    /// Any other receiver, such as `self: Arc<Self>`, as canonical text.
    Other(String),
}

/// One function of the public surface.
#[derive(Clone, Debug)]
pub struct Function {
    /// Public path, such as `demo::Repo::head_id`; duplicates carry a `#2`, `#3` suffix.
    pub path: String,
    /// The function name.
    pub name: String,
    /// Canonical path of the type that owns a method.
    pub owner: Option<String>,
    /// Public path of the type that owns a method.
    pub owner_public: Option<String>,
    /// Public type declaring a reader reached through documented `Deref` implementations.
    pub deref_owner: Option<String>,
    /// How the method takes `self`.
    pub receiver: Receiver,
    /// The impl applies to the general owner type. A borrowed receiver also accepts a call-scoped borrow.
    pub scoped_receiver: bool,
    /// This associated function belongs to a public struct instantiated with one local lifetime and its default type arguments.
    pub constructor_lifetime: Option<String>,
    /// Unconstrained lifetimes introduced by this method.
    pub local_lifetimes: Vec<String>,
    /// Parameters after the receiver.
    pub params: Vec<(String, Type)>,
    /// The return type, if any.
    pub output: Option<Type>,
    /// Bounds of each declared generic type parameter, from its declaration and `where` clauses.
    pub generics: BTreeMap<String, Vec<GenericBound>>,
    /// Lifetime or where-clause obligations that the facade has yet to prove for its input.
    pub has_other_bounds: bool,
    /// A named input that can use the identity `TryInto<T, Error = Infallible>`.
    pub owned_identity: Option<(usize, Type)>,
    /// Generic inputs whose concrete type can be chosen independently of the other bounds.
    pub independent_inputs: Vec<bool>,
    /// Declared const generic parameters and their types; the facade has no value for them.
    pub consts: Vec<(String, Type)>,
    /// Whether the item is deprecated.
    pub deprecated: bool,
    /// Rustdoc's function header, including the async and unsafe qualifiers.
    pub header: rustdoc_types::FunctionHeader,
}

#[cfg(test)]
pub(crate) const TEST_HEADER: rustdoc_types::FunctionHeader =
    rustdoc_types::FunctionHeader { is_const: false, is_unsafe: false, is_async: false, abi: rustdoc_types::Abi::Rust };

impl Function {
    /// An inherent dependency method whose receiver can be borrowed for this call.
    pub(crate) fn dependency_method(&self) -> bool {
        (self.receiver == Receiver::Shared || (self.receiver == Receiver::Exclusive && self.params.is_empty()))
            && self.scoped_receiver
            && !self.deprecated && !self.header.is_unsafe && !self.header.is_async && !self.has_other_bounds
            && self.generics.is_empty() && self.consts.is_empty()
    }

    /// A directly declared move whose argument and return types can be checked after resolving aliases.
    pub(crate) fn dependency_builder_candidate(&self) -> bool {
        self.receiver == Receiver::Value && self.scoped_receiver && !self.deprecated && !self.header.is_unsafe && !self.header.is_async
            && self.output.is_some()
    }

    /// A ready member with this signature uses the borrowed byte-slice trait implementation.
    #[must_use]
    pub fn has_borrowed_generic_input(&self) -> bool {
        self.params.iter().any(|(_, ty)| matches!(ty, Type::BorrowedRef { is_mutable: false, type_, .. }
            if matches!(type_.as_ref(), Type::ImplTrait(_)) || matches!(type_.as_ref(), Type::Generic(name) if name != "Self")))
    }

    /// The canonical, lifetime-free signature, such as `fn head_id(&self) -> ...`.
    #[must_use]
    pub fn signature(&self, renderer: &Renderer) -> String {
        let generics: Vec<String> = self
            .generics
            .iter()
            .map(|(name, bounds)| match renderer.bounds(bounds) {
                text if text.is_empty() => name.clone(),
                text => format!("{name}: {text}"),
            })
            .chain(self.consts.iter().map(|(name, ty)| format!("const {name}: {}", renderer.ty(ty))))
            .collect();
        let generics = if generics.is_empty() { String::new() } else { format!("<{}>", generics.join(", ")) };
        let receiver = match &self.receiver {
            Receiver::None => None,
            Receiver::Shared => Some("&self".to_owned()),
            Receiver::Exclusive => Some("&mut self".to_owned()),
            Receiver::Value => Some("self".to_owned()),
            Receiver::Other(ty) => Some(format!("self: {ty}")),
        };
        let params: Vec<String> =
            receiver.into_iter().chain(self.params.iter().map(|(name, ty)| format!("{name}: {}", renderer.ty(ty)))).collect();
        let output = self.output.as_ref().map_or_else(String::new, |ty| format!(" -> {}", renderer.ty(ty)));
        let qualifiers = match (self.header.is_async, self.header.is_unsafe) {
            (true, true) => "async unsafe ",
            (true, false) => "async ",
            (false, true) => "unsafe ",
            (false, false) => "",
        };
        format!("{qualifiers}fn {}{generics}({}){output}", self.name, params.join(", "))
    }
}

/// Collects the surface, sorted by path.
#[must_use]
pub fn collect(krate: &Crate, renderer: &Renderer, facts: &Implementations) -> Vec<Function> {
    let public = public_paths(krate);
    let mut functions = Vec::new();
    for item in krate.index.values().filter(|item| item.crate_id == LOCAL_CRATE) {
        let ItemEnum::Impl(imp) = &item.inner else { continue };
        if imp.trait_.is_some() || imp.is_synthetic || imp.blanket_impl.is_some() {
            continue;
        }
        let Type::ResolvedPath(owner) = &imp.for_ else { continue };
        if !krate.paths.contains_key(&owner.id) {
            continue;
        }
        let canonical = renderer.path(owner);
        let public_owner = public.get(&owner.id).cloned().unwrap_or_else(|| canonical.clone());
        let general = general_receiver(krate, imp, owner);
        let local = public.get(&owner.id).and_then(|_| local_constructor_lifetime(krate, imp, owner));
        for method in imp.items.iter().filter_map(|id| krate.index.get(id)) {
            if let Some(mut function) = function(method, &public_owner, renderer, Some(facts)) {
                function.owner = Some(canonical.clone());
                function.owner_public = Some(public_owner.clone());
                if matches!(function.receiver, Receiver::None | Receiver::Value) {
                    function.scoped_receiver = matches!(&method.inner, ItemEnum::Function(f) if f.generics.where_predicates.is_empty()
                        || (function.receiver == Receiver::Value && method_parameter_bounds(f, &function.generics)));
                }
                if function.receiver == Receiver::None { function.constructor_lifetime = local.map(str::to_owned); }
                function.scoped_receiver &= general;
                if function.receiver == Receiver::Value && !general { function.owned_identity = None; }
                functions.push(function);
            }
        }
    }
    free_functions(krate, &public, renderer, facts, &mut functions);
    disambiguate(&mut functions, renderer);
    functions
}

/// Public inherent methods on a concrete dependency type. Even an unrepresentable method can shadow a deref target's reader.
pub fn dependency_methods(krate: &Crate, renderer: &Renderer, impls: &[Id], canonical: &str, public: &str) -> Vec<Function> {
    let mut methods = Vec::new();
    for implementation in impls.iter().filter_map(|id| krate.index.get(id)) {
        let ItemEnum::Impl(imp) = &implementation.inner else { continue };
        let Type::ResolvedPath(owner) = &imp.for_ else { continue };
        if imp.trait_.is_some() || imp.is_synthetic || imp.blanket_impl.is_some()
            || renderer.path(owner) != canonical || !general_receiver(krate, imp, owner) { continue; }
        for item in imp.items.iter().filter_map(|id| krate.index.get(id)) {
            let Some(mut method) = function(item, public, renderer, None) else { continue };
            if let ItemEnum::Function(declaration) = &item.inner {
                if method.receiver == Receiver::Value {
                    method.scoped_receiver = declaration.generics.params.is_empty() && declaration.generics.where_predicates.is_empty();
                }
                method.scoped_receiver &= method.params.iter().all(|(_, ty)| {
                    !matches!(ty, Type::BorrowedRef { .. }) || local_borrow_target(declaration, ty, false).is_some()
                });
            }
            method.owner = Some(canonical.to_owned());
            method.owner_public = Some(public.to_owned());
            methods.push(method);
        }
    }
    methods
}

/// Calling `<Owner<'_>>::factory` selects this impl with the declaration's default type arguments.
fn local_constructor_lifetime<'a>(krate: &Crate, imp: &'a rustdoc_types::Impl, owner: &Path) -> Option<&'a str> {
    let Item { inner: ItemEnum::Struct(def), deprecation: None, .. } = krate.index.get(&owner.id)? else { return None };
    let [lifetime] = imp.generics.params.as_slice() else { return None };
    let (first, rest) = def.generics.params.split_first()?;
    (matches!(&first.kind, GenericParamDefKind::Lifetime { outlives } if outlives.is_empty())
        && matches!(&lifetime.kind, GenericParamDefKind::Lifetime { outlives } if outlives.is_empty())
        && rest.iter().all(|p| matches!(p.kind, GenericParamDefKind::Type { default: Some(_), .. }))
        && def.generics.where_predicates.is_empty() && imp.generics.where_predicates.is_empty()
        && matches!(plain_args(owner), Some([GenericArg::Lifetime(lt)]) if *lt == lifetime.name)).then_some(lifetime.name.as_str())
}

/// A rebuild expression specifies a type path, but does not specify particular type arguments
/// or extend lifetimes. The method must apply to any instantiation that expression returns.
pub fn general_receiver(krate: &Crate, imp: &rustdoc_types::Impl, owner: &Path) -> bool {
    let Some(item) = krate.index.get(&owner.id) else { return false };
    let declaration = match &item.inner {
        ItemEnum::Struct(s) => &s.generics,
        ItemEnum::Enum(e) => &e.generics,
        ItemEnum::Union(u) => &u.generics,
        ItemEnum::TypeAlias(a) => &a.generics,
        _ => return false,
    };
    let args: &[GenericArg] = match owner.args.as_deref() {
        None => &[],
        Some(GenericArgs::AngleBracketed { args, constraints }) if constraints.is_empty() => args,
        _ => return false,
    };
    // Bounds repeated on the impl already hold for every instantiation of the type.
    let plain_trait_id = |bound: &GenericBound| match bound {
        GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None }
            if generic_params.is_empty() && matches!(plain_args(trait_), Some([])) => Some(trait_.id),
        _ => None,
    };
    let implied_bounds = |name: &str, bounds: &[GenericBound]| {
        if bounds.is_empty() { return true; }
        let args = args.iter().filter(|a| !matches!(a, GenericArg::Lifetime(_)));
        let params = declaration.params.iter().filter(|p| !matches!(p.kind, GenericParamDefKind::Lifetime { .. }));
        let Some((_, param)) = args.zip(params).find(|(arg, _)| matches!(arg, GenericArg::Type(Type::Generic(n)) if n == name))
            else { return false };
        let GenericParamDefKind::Type { bounds: direct, .. } = &param.kind else { return false };
        let predicates = declaration.where_predicates.iter().filter_map(|p| match p {
            WherePredicate::BoundPredicate { type_: Type::Generic(n), bounds, generic_params }
                if n == &param.name && generic_params.is_empty() => Some(bounds),
            _ => None,
        }).flatten();
        bounds.iter().all(|bound| plain_trait_id(bound).is_some_and(|id|
            direct.iter().chain(predicates.clone()).any(|declared| plain_trait_id(declared) == Some(id))))
    };
    let general_params = imp.generics.params.iter().all(|p| match &p.kind {
        GenericParamDefKind::Lifetime { outlives } => outlives.is_empty(),
        GenericParamDefKind::Type { bounds, .. } => implied_bounds(&p.name, bounds),
        GenericParamDefKind::Const { .. } => false,
    });
    let general_predicates = imp.generics.where_predicates.iter().all(|predicate| matches!(predicate,
        WherePredicate::BoundPredicate { type_: Type::Generic(name), bounds, generic_params }
            if generic_params.is_empty() && implied_bounds(name, bounds)));
    // Omitting a defaulted type argument specializes it. Elided lifetimes stay independent.
    let arity = declaration.params.iter().filter(|p| !matches!(p.kind, GenericParamDefKind::Lifetime { .. })).count();
    let mut used = HashSet::new();
    general_params && general_predicates
        && args.iter().filter(|arg| !matches!(arg, GenericArg::Lifetime(_))).count() == arity
        && args.iter().all(|arg| match arg {
            GenericArg::Lifetime(name) if name == "'_" => true,
            GenericArg::Lifetime(name) | GenericArg::Type(Type::Generic(name)) =>
                imp.generics.params.iter().any(|p| p.name == *name) && used.insert(name),
            _ => false,
        })
}

/// Canonical paths of local items keyed by their public paths, so a manifest may name a type
/// either way.
#[must_use]
pub fn public_to_canonical(krate: &Crate) -> HashMap<String, String> {
    public_paths(krate)
        .into_iter()
        .filter_map(|(id, public)| krate.paths.get(&id).map(|summary| (public, summary.path.join("::"))))
        .collect()
}

/// Public paths of local items, shortest first, following public modules and re-exports.
pub fn public_paths(krate: &Crate) -> HashMap<Id, String> {
    let mut paths = HashMap::new();
    let root_name = krate.index.get(&krate.root).and_then(|root| root.name.clone()).unwrap_or_default();
    let mut visited = HashSet::from([krate.root]);
    let mut pending = VecDeque::from([(krate.root, root_name)]);
    while let Some((module_id, prefix)) = pending.pop_front() {
        let Some(ItemEnum::Module(module)) = krate.index.get(&module_id).map(|item| &item.inner) else { continue };
        for id in &module.items {
            let Some(item) = krate.index.get(id).filter(|item| matches!(item.visibility, Visibility::Public)) else {
                continue;
            };
            let (target, path) = match &item.inner {
                ItemEnum::Use(import) => match import.id {
                    Some(target) if import.is_glob => (target, prefix.clone()),
                    Some(target) => (target, format!("{prefix}::{}", import.name)),
                    None => continue,
                },
                _ => match &item.name {
                    Some(name) => (*id, format!("{prefix}::{name}")),
                    None => continue,
                },
            };
            let is_module = matches!(krate.index.get(&target).map(|target| &target.inner), Some(ItemEnum::Module(_)));
            // A glob of a local module adds that module's items under this prefix (followed below); a
            // glob of another crate's module stands for that module re-exported here.
            let glob = matches!(&item.inner, ItemEnum::Use(import) if import.is_glob);
            let external_module = !krate.index.contains_key(&target) && krate.paths.get(&target).is_some_and(|summary| summary.kind == ItemKind::Module);
            if !glob || external_module {
                paths.entry(target).or_insert_with(|| path.clone());
            }
            if is_module && visited.insert(target) {
                pending.push_back((target, path));
            }
        }
    }
    paths
}

/// The crate's public free functions under their public paths (see [`public_paths`]), each once:
/// those of public modules and those a `pub use` re-exports from other modules. A function another
/// crate defines is that crate's.
fn free_functions(krate: &Crate, public: &HashMap<Id, String>, renderer: &Renderer, facts: &Implementations, out: &mut Vec<Function>) {
    for (id, path) in public {
        let Some(item) = krate.index.get(id).filter(|item| item.crate_id == LOCAL_CRATE && matches!(item.inner, ItemEnum::Function(_))) else {
            continue;
        };
        let Some((prefix, name)) = path.rsplit_once("::") else { continue };
        out.extend(function(item, prefix, renderer, Some(facts)).map(|function| Function { name: name.to_owned(), path: path.clone(), ..function }));
    }
}

/// Bounds on a method's own type parameters can be checked without specializing its receiver.
fn method_parameter_bounds(function: &rustdoc_types::Function, generics: &BTreeMap<String, Vec<GenericBound>>) -> bool {
    function.generics.where_predicates.iter().all(|predicate| matches!(predicate,
        WherePredicate::BoundPredicate { type_: Type::Generic(name), generic_params, .. } if generic_params.is_empty() && generics.contains_key(name)))
}

/// The surface function for a public function item under `prefix`.
fn function(item: &Item, prefix: &str, renderer: &Renderer, facts: Option<&Implementations>) -> Option<Function> {
    let ItemEnum::Function(function) = &item.inner else { return None };
    if !matches!(item.visibility, Visibility::Public) {
        return None;
    }
    let name = item.name.clone()?;
    let (receiver, params) = match function.sig.inputs.split_first() {
        Some(((first, ty), rest)) if first == "self" => (receiver(ty, renderer), rest),
        _ => (Receiver::None, function.sig.inputs.as_slice()),
    };
    let generics = generic_bounds(function);
    let bounded_lifetimes = matches!(function.sig.inputs.first(), Some((name, Type::BorrowedRef { lifetime: Some(lifetime), .. }))
        if name == "self" && lifetime == "'static")
        || function.generics.params.iter().any(|p| matches!(&p.kind, GenericParamDefKind::Lifetime { outlives } if !outlives.is_empty()));
    let independent_inputs = if bounded_lifetimes { vec![false; params.len()] } else { independent_inputs(function, params, &generics) };
    let text_bound = independent_inputs == [true] && facts.is_some_and(|facts| proven_text_bound(function, params, &generics, renderer, facts).is_some());
    let local_borrow = function.sig.inputs.first().is_some_and(|(name, ty)| name == "self" && local_borrow_target(function, ty, true).is_some());
    // Bounds on Self or an impl parameter can specialize a method even on a general impl.
    let scoped_receiver = local_borrow && (text_bound || method_parameter_bounds(function, &generics));
    let owned_identity = if matches!(receiver, Receiver::None | Receiver::Value) {
        facts.and_then(|facts| owned_identity(function, params, &generics, renderer, facts))
    } else { None };
    Some(Function {
        path: format!("{prefix}::{name}"),
        name,
        owner: None,
        owner_public: None,
        deref_owner: None,
        receiver,
        scoped_receiver,
        constructor_lifetime: None,
        local_lifetimes: function.generics.params.iter().filter(|p| matches!(&p.kind, GenericParamDefKind::Lifetime { outlives } if outlives.is_empty()))
            .map(|p| p.name.clone()).collect(),
        params: params.to_vec(),
        output: function.sig.output.clone(),
        generics,
        has_other_bounds: bounded_lifetimes || (!text_bound && function.generics.where_predicates.iter().any(|predicate| {
            !matches!(predicate, WherePredicate::BoundPredicate { type_: Type::Generic(_), generic_params, .. } if generic_params.is_empty())
        })),
        owned_identity,
        independent_inputs,
        consts: const_generics(function),
        deprecated: item.deprecation.is_some(),
        header: function.header.clone(),
    })
}

/// A single text input fixes both N and E in `N: TryInto<&'a T, Error = E>`.
/// If the direct parser's error is the destination of `From<E>`, Rust's identity
/// implementation supplies that bound. The result must be independent of the input borrow.
fn proven_text_bound(
    function: &rustdoc_types::Function, params: &[(String, Type)], generics: &BTreeMap<String, Vec<GenericBound>>,
    renderer: &Renderer, facts: &Implementations,
) -> Option<()> {
    let [(_, Type::Generic(input))] = params else { return None };
    let trait_ = required_trait(generics.get(input)?, "core::convert::TryInto", renderer)?;
    let GenericArgs::AngleBracketed { args, constraints } = trait_.args.as_deref()? else { return None };
    let [GenericArg::Type(borrow @ Type::BorrowedRef { lifetime: Some(lifetime), .. })] = args.as_slice() else { return None };
    if lifetime == "'_" { return None; }
    let Type::ResolvedPath(target) = local_borrow_target(function, borrow, false)? else { return None };
    let [equality] = constraints.as_slice() else { return None };
    let AssocItemConstraintKind::Equality(Term::Type(Type::Generic(error_param))) = &equality.binding else { return None };
    if equality.name != "Error" || equality.args.is_some() || !plain_args(target)?.is_empty()
        || generics.len() != 2 || !generics.get(error_param)?.is_empty() || function.generics.params.len() != 3 { return None; }
    let errors = facts.borrowed_text_errors.get(&renderer.path(target))?;
    if errors.len() != 1 { return None; }
    let error = errors.first()?;
    if function.sig.output.as_ref().is_some_and(|ty| !owned_text_result(ty, renderer, facts, error)) { return None; }

    let mut found_from = false;
    for predicate in &function.generics.where_predicates {
        let WherePredicate::BoundPredicate { type_, bounds, generic_params } = predicate else { return None };
        if !generic_params.is_empty() { return None; }
        if matches!(type_, Type::Generic(name) if name == input) { continue; }
        let Type::ResolvedPath(destination) = type_ else { return None };
        let from = required_trait(bounds, "core::convert::From", renderer)?;
        if found_from || !plain_args(destination)?.is_empty() || renderer.path(destination) != *error
            || !matches!(plain_args(from), Some([GenericArg::Type(Type::Generic(name))]) if name == error_param) { return None; }
        found_from = true;
    }
    found_from.then_some(())
}

/// Choose the owned T itself for a sole named `V: TryInto<T, Error = E>`. Every
/// concrete obligation on `E` must accept `Infallible` with an unconditional `From` impl.
fn owned_identity(f: &rustdoc_types::Function, params: &[(String, Type)], generics: &BTreeMap<String, Vec<GenericBound>>,
    renderer: &Renderer, facts: &Implementations) -> Option<(usize, Type)> {
    if generics.len() != 2 || f.generics.params.iter().any(|p| !matches!(p.kind, GenericParamDefKind::Type { .. })) { return None; }
    let mut named = params.iter().enumerate().filter_map(|(i, (_, ty))| match ty { Type::Generic(n) => Some((i, n)), _ => None });
    let (index, name) = named.next()?;
    if named.next().is_some() { return None; }
    let bound = required_trait(generics.get(name)?, "core::convert::TryInto", renderer)?;
    let GenericArgs::AngleBracketed { args, constraints } = bound.args.as_deref()? else { return None };
    let [GenericArg::Type(Type::ResolvedPath(target))] = args.as_slice() else { return None };
    let [binding] = constraints.as_slice() else { return None };
    let AssocItemConstraintKind::Equality(Term::Type(Type::Generic(error))) = &binding.binding else { return None };
    if name == error || !generics.get(error)?.is_empty() || binding.name != "Error" || binding.args.is_some()
        || !matches!(plain_args(target), Some([])) || !facts.is_concrete_value(&renderer.path(target)) { return None; }
    for pred in &f.generics.where_predicates {
        let WherePredicate::BoundPredicate { type_, bounds, generic_params } = pred else { return None };
        if !generic_params.is_empty() { return None; }
        if matches!(type_, Type::Generic(n) if n == name) { continue; }
        let Type::ResolvedPath(dest) = type_ else { return None };
        let from = required_trait(bounds, "core::convert::From", renderer)?;
        if !matches!(plain_args(dest), Some([])) || !facts.from_infallible.contains(&renderer.path(dest))
            || !matches!(plain_args(from), Some([GenericArg::Type(Type::Generic(e))]) if e == error) { return None; }
    }
    Some((index, Type::ResolvedPath(target.clone())))
}

fn required_trait<'a>(bounds: &'a [GenericBound], path: &str, renderer: &Renderer) -> Option<&'a Path> {
    let [GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None }] = bounds else { return None };
    (generic_params.is_empty() && renderer.path(trait_) == path).then_some(trait_)
}

fn owned_text_result(ty: &Type, renderer: &Renderer, facts: &Implementations, parser_error: &str) -> bool {
    let owned = |ty| owned_text_result(ty, renderer, facts, parser_error);
    match ty {
        Type::Primitive(_) => true,
        Type::Tuple(items) => items.iter().all(owned),
        Type::ResolvedPath(path) => {
            let name = renderer.path(path);
            match (name.as_str(), plain_args(path)) {
                ("core::option::Option" | "alloc::vec::Vec", Some([GenericArg::Type(item)])) => owned(item),
                ("core::result::Result", Some([GenericArg::Type(ok), GenericArg::Type(err)])) => owned(ok) && owned(err),
                (_, Some([])) => name == parser_error || facts.is_concrete_value(&name),
                _ => false,
            }
        }
        _ => false,
    }
}

/// A shared reference whose lifetime the caller can choose for this invocation.
fn local_borrow_target<'a>(function: &rustdoc_types::Function, ty: &'a Type, allow_mutable: bool) -> Option<&'a Type> {
    let Type::BorrowedRef { lifetime, is_mutable, type_ } = ty else { return None };
    if *is_mutable && !allow_mutable { return None; }
    let local = lifetime.as_ref().is_none_or(|lt| lt == "'_" || function.generics.params.iter().any(|p|
        p.name == *lt && matches!(&p.kind, GenericParamDefKind::Lifetime { outlives } if outlives.is_empty())));
    local.then_some(type_)
}

/// For each input, whether its type can be chosen independently of the other generic bounds.
/// A type parameter must be inferred from an argument or from one of its associated type equalities.
fn independent_inputs(function: &rustdoc_types::Function, params: &[(String, Type)], generics: &BTreeMap<String, Vec<GenericBound>>) -> Vec<bool> {
    let inputs: Vec<_> = params.iter().map(|(_, ty)| local_borrow_target(function, ty, false).unwrap_or(ty)).collect();
    let direct: HashSet<&String> = inputs.iter().filter_map(|ty| if let Type::Generic(name) = ty { Some(name) } else { None }).collect();
    let mut inferred = direct.clone();
    for bounds in direct.iter().filter_map(|name| generics.get(*name)) {
        for bound in bounds {
            if let GenericBound::TraitBound { trait_, .. } = bound
                && let Some(GenericArgs::AngleBracketed { constraints, .. }) = trait_.args.as_deref() {
                inferred.extend(constraints.iter().filter_map(|c| match &c.binding {
                    AssocItemConstraintKind::Equality(Term::Type(Type::Generic(name))) if c.args.is_none() => Some(name),
                    _ => None,
                }));
            }
        }
    }
    if !generics.keys().all(|name| inferred.contains(name)) {
        return vec![false; params.len()];
    }
    inputs.iter().map(|ty| {
        let subject = match ty {
            Type::ImplTrait(_) => None,
            Type::Generic(name) => Some(name.as_str()),
            _ => return false,
        };
        let independent = |bounds: &[GenericBound]| bounds.iter().all(|bound| matches!(bound,
            GenericBound::TraitBound { trait_, generic_params, .. } if generic_params.is_empty() && independent_path(trait_, subject)));
        // A named argument's own bounds are checked together by the classifier.
        let inline = generics.iter().all(|(name, bounds)| Some(name.as_str()) == subject || independent(bounds));
        let predicates = function.generics.where_predicates.iter().all(|predicate| match predicate {
            WherePredicate::BoundPredicate { type_, bounds, generic_params } if generic_params.is_empty() =>
                matches!(type_, Type::Generic(name) if Some(name.as_str()) == subject) || (independent_type(type_, subject) && independent(bounds)),
            _ => false,
        });
        // An anonymous parameter may also use this named type as an associated type equality.
        let anonymous = subject.is_none() || inputs.iter().all(|ty| !matches!(ty, Type::ImplTrait(bounds) if !independent(bounds)));
        inline && predicates && anonymous
    }).collect()
}

/// A type-only obligation cannot tie an anonymous argument's borrows to the caller.
/// For a named argument, also reject references to that very type parameter.
fn independent_type(ty: &Type, subject: Option<&str>) -> bool {
    match ty {
        Type::Primitive(_) => true,
        Type::Generic(name) => Some(name.as_str()) != subject,
        Type::ResolvedPath(path) => independent_path(path, subject),
        _ => false,
    }
}

fn independent_path(path: &Path, subject: Option<&str>) -> bool {
    match path.args.as_deref() {
        None => true,
        Some(GenericArgs::AngleBracketed { args, constraints }) => {
            args.iter().all(|arg| matches!(arg, GenericArg::Type(ty) if independent_type(ty, subject)))
                && constraints.iter().all(|c| c.args.is_none()
                    && matches!(&c.binding, AssocItemConstraintKind::Equality(Term::Type(ty)) if independent_type(ty, subject)))
        }
        _ => false,
    }
}

fn receiver(ty: &Type, renderer: &Renderer) -> Receiver {
    let is_self = |ty: &Type| matches!(ty, Type::Generic(name) if name == "Self");
    match ty {
        _ if is_self(ty) => Receiver::Value,
        Type::BorrowedRef { is_mutable, type_, .. } if is_self(type_) => {
            if *is_mutable { Receiver::Exclusive } else { Receiver::Shared }
        }
        other => Receiver::Other(renderer.ty(other)),
    }
}

/// Bounds per declared (not synthetic) generic type parameter, including `where` clauses.
fn generic_bounds(function: &rustdoc_types::Function) -> BTreeMap<String, Vec<GenericBound>> {
    let mut generics: BTreeMap<String, Vec<GenericBound>> = function
        .generics
        .params
        .iter()
        .filter_map(|param| match &param.kind {
            GenericParamDefKind::Type { bounds, is_synthetic: false, .. } => Some((param.name.clone(), bounds.clone())),
            _ => None,
        })
        .collect();
    for predicate in &function.generics.where_predicates {
        if let WherePredicate::BoundPredicate { type_: Type::Generic(name), bounds, .. } = predicate
            && let Some(existing) = generics.get_mut(name)
        {
            existing.extend(bounds.iter().cloned());
        }
    }
    generics
}

/// The declared const generic parameters and their types.
fn const_generics(function: &rustdoc_types::Function) -> Vec<(String, Type)> {
    function
        .generics
        .params
        .iter()
        .filter_map(|param| match &param.kind {
            GenericParamDefKind::Const { type_, .. } => Some((param.name.clone(), type_.clone())),
            _ => None,
        })
        .collect()
}

/// Sorts by path and suffixes duplicate paths with `#2`, `#3`, ordered by signature.
fn disambiguate(functions: &mut [Function], renderer: &Renderer) {
    functions.sort_by_cached_key(|function| (function.path.clone(), function.signature(renderer)));
    let mut index = 0;
    while index < functions.len() {
        let end = functions[index..].iter().position(|function| function.path != functions[index].path).map_or(functions.len(), |offset| index + offset);
        for (ordinal, function) in functions[index..end].iter_mut().enumerate().skip(1) {
            function.path = format!("{}#{}", function.path, ordinal + 1);
        }
        index = end;
    }
}
