//! Run a terminal on the actual value returned by a factory or a fallible edit before its borrows expire.

use super::{
    BTreeMap, BTreeSet, Classifier, Context, Continuation, Conv, Decision, Emitter, Function, GenericArg, Mapping, Place,
    Planned, Receiver, Renderer, Type, VectorHelpers, argument, fresh_parameter, last_segment,
    call_scoped_key, native_service_prefix, parameter_name, pascal, plain_args, raw, snake,
};

#[derive(Clone, Debug)]
pub enum Route {
    Terminal(Function),
    ScopedField(Box<super::scoped::FieldRead>),
    BuilderCallback(Function),
    OwnedModifier(Function),
    StoredPredicate { index: usize, provider: Option<String>, setter: Option<Box<Function>> },
    Mutable { factory: Function, view: Option<Box<Function>>, end: Box<Function> },
    Summary { factory: Function, setter: Option<Box<Function>>, end: Box<Function> },
}

fn success(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<Type> {
    let Type::ResolvedPath(result) = classifier.resolve_type(f.output.as_ref()?) else { return None };
    let [GenericArg::Type(value), GenericArg::Type(error)] = plain_args(&result)? else { return None };
    (renderer.path(&result) == "core::result::Result" && classifier.displayable_call_error(error)).then(|| value.clone())
}

fn factory_target(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<String> {
    if f.receiver != Receiver::Shared || !f.dependency_method() || f.deref_owner.is_some()
        || !matches!(classifier.mapping(f.owner.as_ref()?), Some(Mapping::Handle | Mapping::Keyed(_)))
        || !f.params.iter().all(|(_, ty)| matches!(ty, Type::Primitive(_)) || classifier.optional_owned_input(f, ty).is_some()) { return None; }
    let Type::ResolvedPath(option) = success(f, classifier, renderer)? else { return None };
    let [GenericArg::Type(Type::ResolvedPath(record))] = plain_args(&option)? else { return None };
    let target = renderer.path(record);
    (renderer.path(&option) == "core::option::Option" && classifier.mapping(&target).is_none()
        && classifier.implementations().has_lifetime(&target)
        && matches!(plain_args(record), Some([GenericArg::Lifetime(lt)]) if lt != "'static")).then_some(target)
}

fn payload(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<Type> {
    if !f.dependency_builder_candidate() || f.deref_owner.is_some() || f.has_other_bounds
        || !f.generics.is_empty() || !f.consts.is_empty() || f.params.len() > 1 { return None; }
    let value = success(f, classifier, renderer)?;
    match &value {
        Type::Primitive(_) => Some(value),
        Type::ResolvedPath(path) if classifier.mapping(&renderer.path(path)).is_none()
            && classifier.implementations().struct_def(&renderer.path(path)).is_some_and(|def| !def.generic)
            && (matches!(plain_args(path), Some([])) || matches!(plain_args(path), Some([GenericArg::Lifetime(lt)]) if lt == "'static")) => Some(value),
        _ => None,
    }
}

/// Find callable factory / terminal pairs that add a distinct managed member.
pub fn infer(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    let allowed = |f: &&Function| !decided.contains(f.path.as_str()) && !classifier.excludes(&f.path)
        && !f.owner.as_ref().is_some_and(|p| classifier.excludes(&format!("{p}::{}", f.name)));
    let mut factories = BTreeMap::<_, Vec<_>>::new();
    for f in functions.iter().filter(allowed) {
        if let Some(owner) = factory_target(f, classifier, renderer) { factories.entry(owner).or_default().push(f); }
    }
    if factories.is_empty() { return; }
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let Some((available, reserved)) = emitter.prior_service_names(functions, decisions) else { return };
    let prefix = native_service_prefix(&emitter.service);
    let mut candidates = BTreeMap::<_, Vec<_>>::new();
    for end in functions.iter().filter(allowed) {
        let Some(group) = end.owner.as_ref().and_then(|owner| factories.get(owner)) else { continue };
        if payload(end, classifier, renderer).is_none() || emitter.callable_member(end).is_some() { continue; }
        for factory in group.iter().filter(|f| available.contains(f.path.as_str())
            && !classifier.scopes.contains_key(&f.path) && !classifier.platform_visits.contains_key(&f.path)) {
            if let Ok(Planned::Member(member)) = emitter.plan_member(factory, Some(Continuation::Terminal(end)))
                && member.place == Place::Service && member.path == end.path {
                let name = pascal(&format!("{prefix}_{}", member.name));
                if !reserved.contains(&name) { candidates.entry(name).or_default().push((end, *factory)); }
            }
        }
    }
    let mut selected = BTreeMap::<_, Vec<_>>::new();
    for (end, factory) in candidates.into_values().filter(|group| group.len() == 1).flatten() {
        selected.entry(end.path.clone()).or_default().push(Route::Terminal(factory.clone()));
    }
    classifier.terminal_factories = selected;
}

fn mutable_step(f: &Function) -> bool {
    f.receiver == Receiver::Exclusive && f.scoped_receiver && f.deref_owner.is_none()
        && !f.deprecated && !f.header.is_unsafe && !f.header.is_async && !f.has_other_bounds
        && f.generics.is_empty() && f.consts.is_empty()
}

fn mut_self(ty: &Type) -> bool {
    matches!(ty, Type::BorrowedRef { lifetime, is_mutable: true, type_ } if lifetime.as_deref().is_none_or(|lt| lt == "'_")
        && matches!(type_.as_ref(), Type::Generic(name) if name == "Self"))
}

fn returns_mut_self(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> bool {
    mutable_step(f) && success(f, classifier, renderer).as_ref().is_some_and(mut_self)
}

/// A live mutable receiver may lend a second value directly or through Result.
fn mutable_view(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<String> {
    if !mutable_step(f) { return None; }
    let output = f.output.as_ref()?;
    let value = success(f, classifier, renderer).unwrap_or_else(|| classifier.resolve_type(output));
    let Type::ResolvedPath(path) = value else { return None };
    let target = renderer.path(&path);
    let args = plain_args(&path)?;
    (f.owner.as_ref() != Some(&target) && !classifier.excludes(&target) && classifier.mapping(&target).is_none()
        && classifier.implementations().has_lifetime(&target)
        && args.iter().all(|arg| matches!(arg, GenericArg::Lifetime(lt) if lt != "'static"))
        && args.iter().any(|arg| matches!(arg, GenericArg::Lifetime(lt) if lt == "'_" || f.local_lifetimes.contains(lt))))
        .then_some(target)
}

fn terminal_key(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<Type> {
    if !mutable_step(f) || !f.params.is_empty() { return None; }
    let ty = classifier.resolve_type(&success(f, classifier, renderer)?);
    let Type::ResolvedPath(path) = &ty else { return None };
    let target = renderer.path(path);
    let Some(Mapping::Keyed(key)) = classifier.mapping(&target) else { return None };
    (key.key.is_some() && key.key_of.is_some() && !classifier.excludes(&target) && !classifier.excludes(&key.name)
        && plain_args(path)?.iter().all(|arg| matches!(arg, GenericArg::Lifetime(_)))).then_some(ty)
}

/// A factory may borrow its receiver, but its other arguments must be independently owned.
pub(super) fn factory_argument(conv: &Conv) -> bool {
    matches!(conv, Conv::Same | Conv::Text | Conv::BytesOwned | Conv::Custom { borrowed: false, .. } | Conv::Mirror { borrowed: false, .. })
}

fn factory_handle(factory: &Function, classifier: &Classifier<'_>) -> Option<String> {
    let owner = factory.owner.as_deref()?;
    match classifier.mapping(owner)? {
        Mapping::Handle => Some(owner.to_owned()),
        Mapping::Keyed(key) => Some(key.handle),
        _ => None,
    }
}

fn live_platform(factory: &Function, classifier: &Classifier<'_>) -> Option<String> {
    if !factory.dependency_method() || factory.receiver != Receiver::Shared || factory.deref_owner.is_some() { return None; }
    factory_handle(factory, classifier)?;
    classifier.fallible_borrowing_output(factory).filter(|platform| !classifier.excludes(platform))
}

pub fn infer_mutable(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    let mut methods = BTreeMap::<_, Vec<_>>::new();
    for f in functions {
        if let Some(owner) = &f.owner && !decided.contains(f.path.as_str()) && !classifier.excludes(&f.path)
            && !classifier.excludes(&format!("{owner}::{}", f.name)) {
            methods.entry(owner.as_str()).or_default().push(f);
        }
    }
    infer_editor_ends(classifier, renderer, functions, decisions, &methods, false);
    infer_peer_summaries(classifier, renderer, functions, decisions, &methods);
    infer_builder_callbacks(classifier, renderer, functions, decisions, &methods);
    infer_scalar_queries(classifier, renderer, functions, decisions, &methods);
    infer_editor_ends(classifier, renderer, functions, decisions, &methods, true);
}

/// Add data reads after existing routes have reserved their exported names.
fn infer_editor_ends(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision],
    methods: &BTreeMap<&str, Vec<&Function>>, reads: bool) {
    // A direct route keeps its name even when a nested route would spell it the same way.
    for nested in [false, true] {
        let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
        let emitter = Emitter::new(&context);
        let mut candidates = BTreeMap::<_, Vec<_>>::new();
        for factory in methods.values().flatten().copied() {
            let Some(platform) = live_platform(factory, classifier) else { continue };
            let Some(ops) = methods.get(platform.as_str()) else { continue };
            let groups = if nested {
                ops.iter().copied().filter_map(|view| {
                    let target = mutable_view(view, classifier, renderer)?;
                    Some((Some(view), methods.get(target.as_str())?))
                }).collect()
            } else {
                vec![(None, ops)]
            };
            for (view, group) in groups {
                for end in group.iter().copied().filter(|f| if reads { data_reader(f, classifier, renderer) } else { terminal_key(f, classifier, renderer).is_some() }) {
                    let route = Route::Mutable { factory: factory.clone(), view: view.cloned().map(Box::new), end: Box::new(end.clone()) };
                    let edits = group.iter().copied().filter(|f| returns_mut_self(f, classifier, renderer));
                    for declared in std::iter::once(end).chain(edits) {
                        if emitter.callable_member(declared).is_some() && !(reads && classifier.terminal_factories.contains_key(&declared.path)) { continue; }
                        if let Ok(Planned::Member(member)) = emitter.terminal_member(declared, &route)
                            && member.place == Place::Service && member.path == declared.path {
                            let name = pascal(&format!("{}_{}", native_service_prefix(&emitter.service), member.name));
                            candidates.entry(name).or_default().push((declared.path.clone(), route.clone()));
                        }
                    }
                }
            }
        }
        if candidates.is_empty() { continue; }
        let Some((_, reserved)) = emitter.prior_service_names(functions, decisions) else { return };
        for (path, route) in candidates.into_iter().filter(|(name, group)| group.len() == 1 && !reserved.contains(name)).flat_map(|(_, v)| v) {
            classifier.terminal_factories.entry(path).or_default().push(route);
        }
    }
}

fn data_reader(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> bool {
    if f.receiver != Receiver::Shared || !f.dependency_method() || f.deref_owner.is_some() { return false; }
    let lowered = classifier.transparent(f);
    let Some(output) = &lowered.output else { return false };
    let value = success(f, classifier, renderer);
    !matches!(value.as_ref().unwrap_or(output), Type::Tuple(items) if items.is_empty())
        && classifier.output_blocker(&lowered).is_none() && readable_errors(output, classifier, renderer)
}

/// Every Result converted by the data lowerer needs a displayable error, including inside Option or a collection.
fn readable_errors(ty: &Type, classifier: &Classifier<'_>, renderer: &Renderer) -> bool {
    match ty {
        Type::ResolvedPath(p) if renderer.path(p) == "core::result::Result" => matches!(plain_args(p),
            Some([GenericArg::Type(ok), GenericArg::Type(error)]) if classifier.displayable_call_error(error) && readable_errors(ok, classifier, renderer)),
        Type::ResolvedPath(p) => plain_args(p).is_some_and(|args| args.iter().all(|arg|
            !matches!(arg, GenericArg::Type(ty) if !readable_errors(ty, classifier, renderer)))),
        Type::Tuple(items) => items.iter().all(|ty| readable_errors(ty, classifier, renderer)),
        Type::Slice(inner) | Type::Array { type_: inner, .. } | Type::BorrowedRef { type_: inner, .. } => readable_errors(inner, classifier, renderer),
        _ => true,
    }
}

/// Checked reads of a shared peer return a complete record of owned scalars.
fn summary_record(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<Type> {
    let [(_, Type::BorrowedRef { lifetime, is_mutable: false, type_ })] = f.params.as_slice() else { return None };
    if !mutable_step(f) || lifetime.as_deref().is_some_and(|lt| lt != "'_") { return None; }
    let Type::ResolvedPath(peer) = type_.as_ref() else { return None };
    let peer_name = renderer.path(peer);
    let Some(Mapping::Keyed(key)) = classifier.mapping(&peer_name) else { return None };
    if key.key.is_none() || classifier.excludes(&peer_name) || classifier.excludes(&key.name)
        || !plain_args(peer)?.iter().all(|arg| matches!(arg, GenericArg::Lifetime(lt) if lt == "'_")) { return None; }
    let value = success(f, classifier, renderer)?;
    let Type::ResolvedPath(path) = &value else { return None };
    let name = renderer.path(path);
    let facts = classifier.implementations();
    let def = facts.struct_def(&name)?;
    let public = facts.path_from_root(&def.public);
    let names = [Some(name.as_str()), Some(def.public.as_str()), public.as_deref()];
    (plain_args(path)?.is_empty() && !def.generic && !def.borrows && !def.fields.is_empty() && facts.mirror(&name).is_some()
        && classifier.mapping(&name).is_none() && !names.iter().flatten().any(|p| classifier.excludes(p))
        && def.fields.iter().all(|(field, ty)| matches!(classifier.resolve_type(ty), Type::Primitive(n) if super::PRIMITIVES.contains(&n.as_str()))
            && !names.iter().flatten().any(|p| classifier.excludes(&format!("{p}::{field}"))))).then_some(value)
}

/// The native caller chooses when to invoke the callback on its own mutable options.
fn callback_options(f: &Function, renderer: &Renderer) -> Option<String> {
    use rustdoc_types::{GenericArgs, GenericBound, TraitBoundModifier};

    if !mutable_step(f) || !f.output.as_ref().is_some_and(mut_self) { return None; }
    let [(_, Type::ImplTrait(bounds))] = f.params.as_slice() else { return None };
    let [GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None }] = bounds.as_slice() else { return None };
    let Some(GenericArgs::Parenthesized { inputs, output }) = trait_.args.as_deref() else { return None };
    if !generic_params.is_empty() || renderer.path(trait_) != "core::ops::function::FnOnce"
        || !output.as_ref().is_none_or(|ty| matches!(ty, Type::Tuple(items) if items.is_empty())) { return None; }
    let [Type::BorrowedRef { lifetime, is_mutable: true, type_ }] = inputs.as_slice() else { return None };
    let Type::ResolvedPath(options) = type_.as_ref() else { return None };
    (lifetime.as_deref().is_none_or(|lt| lt == "'_") && plain_args(options)?.is_empty()).then(|| renderer.path(options))
}

fn infer_peer_summaries(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision],
    methods: &BTreeMap<&str, Vec<&Function>>) {
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let mut candidates = BTreeMap::<_, Vec<_>>::new();
    for factory in methods.values().flatten().copied() {
        let Some(platform) = live_platform(factory, classifier) else { continue };
        let Some(group) = methods.get(platform.as_str()) else { continue };
        for end in group.iter().copied().filter(|f| summary_record(f, classifier, renderer).is_some()) {
            let mut consider = |declared: &Function, setter: Option<&Function>| {
                if emitter.callable_member(declared).is_some() { return; }
                let route = Route::Summary { factory: factory.clone(), setter: setter.cloned().map(Box::new), end: Box::new(end.clone()) };
                if let Ok(Planned::Member(member)) = emitter.terminal_member(declared, &route)
                    && member.place == Place::Service && member.path == declared.path {
                    let name = pascal(&format!("{}_{}", native_service_prefix(&emitter.service), member.name));
                    candidates.entry(name).or_default().push((declared.path.clone(), route));
                }
            };
            consider(end, None);
            for configure in group.iter().copied() {
                let Some(options) = callback_options(configure, renderer) else { continue };
                if classifier.excludes(&options) { continue; }
                for setter in methods.get(options.as_str()).into_iter().flatten().copied() {
                    if mutable_step(setter) && setter.output.as_ref().is_some_and(mut_self) && setter.params.len() <= 1 {
                        consider(configure, Some(setter));
                    }
                }
            }
        }
    }
    if candidates.is_empty() { return; }
    let Some((_, reserved)) = emitter.prior_service_names(functions, decisions) else { return };
    for (path, route) in candidates.into_iter().filter(|(name, group)| group.len() == 1 && !reserved.contains(name)).flat_map(|(_, v)| v) {
        classifier.terminal_factories.entry(path).or_default().push(route);
    }
}

/// A native higher-ranked callback can move its builder through a setter on every invocation.
fn callback_builder(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<String> {
    use rustdoc_types::{GenericArgs, GenericParamDefKind};

    if !f.dependency_method() || !classifier.rebuilt_factory_receiver(f) || f.deref_owner.is_some() { return None; }
    let Type::ResolvedPath(result) = success(f, classifier, renderer)? else { return None };
    let result = renderer.path(&result);
    if classifier.excludes(&result) || !classifier.implementations().is_concrete_value(&result)
        || classifier.mapping(&result) != Some(Mapping::Owned) { return None; }
    let (_, Type::BorrowedRef { lifetime, is_mutable: true, type_ }) = f.params.last()? else { return None };
    let Type::DynTrait(callback) = type_.as_ref() else { return None };
    let [bound] = callback.traits.as_slice() else { return None };
    let [binder] = bound.generic_params.as_slice() else { return None };
    if lifetime.as_deref().is_some_and(|lt| lt != "'_") || callback.lifetime.as_deref().is_some_and(|lt| lt != "'_")
        || !matches!(&binder.kind, GenericParamDefKind::Lifetime { outlives } if outlives.is_empty())
        || renderer.path(&bound.trait_) != "core::ops::function::FnMut" { return None; }
    let Some(GenericArgs::Parenthesized { inputs, output: Some(output) }) = bound.trait_.args.as_deref() else { return None };
    let [input @ Type::ResolvedPath(builder)] = inputs.as_slice() else { return None };
    let args = plain_args(builder)?;
    let name = renderer.path(builder);
    (input == output && !classifier.excludes(&name) && args.iter().any(|a| matches!(a, GenericArg::Lifetime(lt) if lt == &binder.name))
        && args.iter().all(|a| match a {
            GenericArg::Lifetime(lt) => lt == &binder.name,
            GenericArg::Type(Type::ResolvedPath(p)) => matches!(plain_args(p), Some([])) && !classifier.excludes(&renderer.path(p)),
            GenericArg::Type(Type::Primitive(_)) => true,
            _ => false,
        })).then_some(name)
}

/// A one-shot callback on an existing owned service may take and return that service's native value.
fn owned_modifier(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> bool {
    use rustdoc_types::{GenericArgs, GenericBound, TraitBoundModifier};

    let Some(owner) = f.owner.as_deref() else { return false };
    if f.receiver != Receiver::Exclusive || !f.scoped_receiver || f.deref_owner.is_some() || f.deprecated
        || f.header.is_async || f.header.is_unsafe || f.has_other_bounds || !f.consts.is_empty()
        || f.output.as_ref().is_some_and(|ty| !matches!(ty, Type::Tuple(items) if items.is_empty()))
        || classifier.mapping(owner) != Some(Mapping::Owned) || !classifier.implementations().is_concrete_value(owner) { return false; }
    let [(_, callback)] = f.params.as_slice() else { return false };
    let bounds = match callback {
        Type::ImplTrait(bounds) if f.generics.is_empty() => bounds,
        Type::Generic(name) if f.generics.len() == 1 && f.generics.contains_key(name) => &f.generics[name],
        _ => return false,
    };
    let [GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None }] = bounds.as_slice() else { return false };
    let Some(GenericArgs::Parenthesized { inputs, output: Some(output) }) = trait_.args.as_deref() else { return false };
    generic_params.is_empty() && renderer.path(trait_) == "core::ops::function::FnOnce"
        && matches!(inputs.as_slice(), [ty] if native_owner(ty, owner, classifier, renderer))
        && native_owner(output, owner, classifier, renderer)
}

fn native_owner(ty: &Type, owner: &str, classifier: &Classifier<'_>, renderer: &Renderer) -> bool {
    match classifier.resolve_type(ty) {
        Type::Generic(name) => name == "Self",
        Type::ResolvedPath(path) => renderer.path(&path) == owner && matches!(plain_args(&path), Some([])),
        _ => false,
    }
}

/// Convert data before entering the native modifier. Its callback can move each argument once.
fn owned_capture(conv: &Conv) -> bool {
    match conv {
        Conv::Boxed(inner) | Conv::Option(inner) | Conv::Slice { element: inner, borrowed: false } => owned_capture(inner),
        _ => factory_argument(conv) || matches!(conv, Conv::Parse { borrowed: false, .. } | Conv::Path { borrowed: false }
            | Conv::Range { borrowed: false } | Conv::BytesFrom { owned: true, borrowed: false }),
    }
}

/// A safe Rust function pointer may be copied out of the builder. Only pass functions with static code and no captured state.
fn stored_predicate(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<(usize, Box<rustdoc_types::FunctionPointer>)> {
    let owner = f.owner.as_deref()?;
    if !f.scoped_receiver || f.deref_owner.is_some() || f.deprecated || f.header.is_async || f.header.is_unsafe
        || !f.generics.is_empty() || !f.consts.is_empty() || f.has_other_bounds || classifier.mapping(owner) != Some(Mapping::Owned) { return None; }
    match f.receiver {
        Receiver::Value if f.output.as_ref().is_some_and(|ty| native_owner(ty, owner, classifier, renderer)) => {}
        Receiver::Exclusive if f.output.as_ref().is_none_or(|ty| matches!(ty, Type::Tuple(items) if items.is_empty())) => {}
        _ => return None,
    }
    let mut pointers = f.params.iter().enumerate().filter_map(|(index, (_, ty))| match classifier.resolve_type(ty) {
        Type::FunctionPointer(pointer) => Some((index, pointer)),
        _ => None,
    });
    let (index, pointer) = pointers.next()?;
    if pointers.next().is_some() || pointer.header.is_unsafe || pointer.header.is_async || pointer.header.abi != rustdoc_types::Abi::Rust
        || pointer.sig.is_c_variadic || !matches!(pointer.sig.output.as_ref().map(|ty| classifier.resolve_type(ty)), Some(Type::Primitive(p)) if p == "bool") { return None; }
    Some((index, pointer))
}

/// The provider must accept every input permitted by the pointer, including independently borrowed arguments.
fn predicate_provider(f: &Function, pointer: &rustdoc_types::FunctionPointer, classifier: &Classifier<'_>, renderer: &Renderer) -> bool {
    if f.owner.is_some() || f.deprecated || f.header.is_unsafe || f.header.is_async || f.header.abi != rustdoc_types::Abi::Rust
        || !f.generics.is_empty() || !f.consts.is_empty() || f.has_other_bounds || f.params.len() != pointer.sig.inputs.len()
        || !matches!(f.output.as_ref().map(|ty| classifier.resolve_type(ty)), Some(Type::Primitive(p)) if p == "bool") { return false; }
    let mut used_lifetimes = BTreeSet::new();
    f.params.iter().zip(&pointer.sig.inputs).all(|((_, actual), (_, expected))| {
        let (actual, expected) = match (actual, expected) {
            (Type::BorrowedRef { lifetime, is_mutable, type_: inner }, Type::BorrowedRef { is_mutable: mutable, type_: target, .. }) if is_mutable == mutable => {
                if let Some(lt) = lifetime && lt != "'_" && !(f.local_lifetimes.contains(lt) && used_lifetimes.insert(lt.clone())) { return false; }
                (inner.as_ref(), target.as_ref())
            }
            pair => pair,
        };
        let closed = |ty: &Type| super::scoped::closed(ty) || matches!(ty, Type::Slice(inner) if super::scoped::closed(inner));
        // Check the declared types first. Resolving an alias can erase an explicit lifetime argument.
        if !closed(actual) || !closed(expected) { return false; }
        let (actual, expected) = (classifier.resolve_type(actual), classifier.resolve_type(expected));
        closed(&actual) && closed(&expected) && renderer.ty(&actual) == renderer.ty(&expected)
    })
}

fn infer_builder_callbacks(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision],
    methods: &BTreeMap<&str, Vec<&Function>>) {
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let mut candidates = BTreeMap::<_, Vec<_>>::new();
    let mut consider = |declared: &Function, route: Route| {
        if emitter.callable_member(declared).is_none()
            && let Ok(Planned::Member(m)) = emitter.terminal_member(declared, &route)
            && m.place == Place::Owned && m.path == declared.path && let Some((owner, _)) = &m.owned_type {
            let name = pascal(&format!("{}_{}", native_service_prefix(owner), m.name));
            candidates.entry(name).or_default().push((declared.path.clone(), route));
        }
    };
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    for factory in methods.values().flatten().copied() {
        if let Some((index, pointer)) = stored_predicate(factory, classifier, renderer) {
            let providers = functions.iter().filter(|f| !decided.contains(f.path.as_str()) && !classifier.excludes(&f.path)
                && predicate_provider(f, &pointer, classifier, renderer));
            let modifiers: Vec<_> = methods[factory.owner.as_deref().expect("owned builder")].iter().copied()
                .filter(|method| factory.receiver == Receiver::Value && owned_modifier(method, classifier, renderer)).collect();
            for provider in std::iter::once(None).chain(providers.map(|f| Some(f.path.clone()))) {
                consider(factory, Route::StoredPredicate { index, provider: provider.clone(), setter: None });
                for modifier in &modifiers {
                    consider(modifier, Route::StoredPredicate { index, provider: provider.clone(), setter: Some(Box::new(factory.clone())) });
                }
            }
        }
        if owned_modifier(factory, classifier, renderer) {
            let owner = factory.owner.as_deref().expect("owned modifier has an owner");
            for &setter in &methods[owner] {
                if setter.dependency_builder_candidate() && setter.deref_owner.is_none() && !setter.has_other_bounds && setter.consts.is_empty()
                    && setter.output.as_ref().is_some_and(|ty| native_owner(ty, owner, classifier, renderer))
                    && emitter.callable_member(setter).is_some() {
                    consider(factory, Route::OwnedModifier(setter.clone()));
                }
            }
        }
        let Some(builder) = callback_builder(factory, classifier, renderer) else { continue };
        let setters = methods.get(builder.as_str()).into_iter().flatten().copied().filter(|f|
            f.dependency_builder_candidate() && f.deref_owner.is_none() && !f.has_other_bounds && f.generics.is_empty() && f.consts.is_empty()
            && f.params.len() <= 1 && matches!(&f.output, Some(Type::Generic(n)) if n == "Self"));
        for declared in std::iter::once(factory).chain(setters) {
            consider(declared, Route::BuilderCallback(factory.clone()));
        }
    }
    if candidates.is_empty() { return; }
    let Some((_, reserved)) = emitter.prior_service_names(functions, decisions) else { return };
    for (path, route) in candidates.into_iter().filter(|(name, group)| group.len() == 1 && !reserved.contains(name)).flat_map(|(_, v)| v) {
        classifier.terminal_factories.entry(path).or_default().push(route);
    }
}

/// Pair each checked factory with scalar readers on its returned value.
fn infer_scalar_queries(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision],
    methods: &BTreeMap<&str, Vec<&Function>>) {
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let mut candidates = BTreeMap::<_, Vec<_>>::new();
    for factory in methods.values().flatten().copied() {
        let Some(platform) = live_platform(factory, classifier) else { continue };
        for &read in methods.get(platform.as_str()).into_iter().flatten() {
            if !(mutable_step(read) || (read.receiver == Receiver::Shared && read.dependency_method() && read.deref_owner.is_none()))
                || !read.params.iter().all(|(_, ty)| super::scoped::call_input_with(ty, &read.local_lifetimes))
                || emitter.callable_member(read).is_some() { continue; }
            let Some(output) = &read.output else { continue };
            let value = success(read, classifier, renderer).unwrap_or_else(|| classifier.resolve_type(output));
            let scalar = matches!(value, Type::Primitive(_)) || matches!(&value, Type::ResolvedPath(p)
                if renderer.path(p) == "core::option::Option" && matches!(plain_args(p), Some([GenericArg::Type(Type::Primitive(_))])));
            if !scalar { continue; }
            let route = Route::Terminal(factory.clone());
            if let Ok(Planned::Member(member)) = emitter.terminal_member(read, &route)
                && member.place == Place::Service && member.path == read.path {
                let name = pascal(&format!("{}_{}", native_service_prefix(&emitter.service), member.name));
                candidates.entry(name).or_default().push((read.path.clone(), route));
            }
        }
    }
    if candidates.is_empty() { return; }
    let Some((_, reserved)) = emitter.prior_service_names(functions, decisions) else { return };
    for (path, route) in candidates.into_iter().filter(|(name, group)| group.len() == 1 && !reserved.contains(name)).flat_map(|(_, v)| v) {
        classifier.terminal_factories.entry(path).or_default().push(route);
    }
}

/// Ordinary values and slices whose storage lasts through the factory and its reader.
pub(super) fn query_argument(conv: &Conv) -> bool {
    match conv {
        Conv::Option(inner) | Conv::Slice { element: inner, borrowed: false } => query_argument(inner),
        _ => factory_argument(conv) || matches!(conv, Conv::Str | Conv::Bytes | Conv::BytesInto),
    }
}

impl Emitter<'_> {
    pub(super) fn terminal_member(&self, declared: &Function, route: &Route) -> Result<Planned, String> {
        match route {
            Route::OwnedModifier(setter) => self.owned_builder_member(setter, Some(declared), None),
            Route::StoredPredicate { index, provider, setter } => self.owned_builder_member(setter.as_deref().unwrap_or(declared),
                setter.as_ref().map(|_| declared), Some((*index, provider.as_deref()))),
            Route::BuilderCallback(factory) => self.plan_member(factory, Some(Continuation::BuilderCallback((declared.path != factory.path).then_some(declared)))),
            Route::Terminal(factory) => self.plan_member(factory, Some(Continuation::Terminal(declared))),
            Route::ScopedField(read) => self.scoped_field_member(declared, read),
            Route::Summary { factory, setter, end } => self.plan_member(factory, Some(Continuation::Summary {
                configure: setter.as_deref().map(|s| (declared, s)), end,
            })),
            Route::Mutable { factory, view, end } => self.plan_member(factory, Some(Continuation::MutableTerminal {
                view: view.as_deref(), edit: (declared.path != end.path).then_some(declared), end,
            })),
        }
    }

    fn owned_builder_member(&self, setter: &Function, modifier: Option<&Function>, predicate: Option<(usize, Option<&str>)>) -> Result<Planned, String> {
        self.reset();
        let owner = setter.owner.as_deref().ok_or("the builder needs an owned receiver")?;
        let lowered = self.context.classifier.transparent(setter);
        let mut params = vec!["&mut self".to_owned()];
        let mut setup = Vec::new();
        let mut args = Vec::new();
        for (i, (param, ty)) in lowered.params.iter().enumerate() {
            let param = parameter_name(param, i);
            if let Some((index, provider)) = predicate && i == index {
                let native = if let Some(path) = provider { super::rust_path(path) } else {
                    let Type::FunctionPointer(pointer) = self.context.classifier.resolve_type(ty) else { return Err("expected a native predicate".into()) };
                    let ignored = vec!["_"; pointer.sig.inputs.len()].join(", ");
                    params.push(format!("{param}: bool"));
                    format!("if {param} {{ |{ignored}| true }} else {{ |{ignored}| false }}")
                };
                args.push(native);
                continue;
            }
            let input = self.parameter(&lowered, i, &param, ty)?;
            if !owned_capture(&input.conv) { return Err("the modifier needs an independently owned builder argument".into()); }
            params.push(format!("{param}: {}", input.ffi));
            let value = argument(&param, &input.conv, "", "", &mut setup);
            if value != param { setup.push(format!("let {param} = {value};")); }
            args.push(param);
        }
        let step = setter.name.trim_start_matches("r#");
        let invocation = format!("{}({})", raw(step), args.join(", "));
        let borrowed = "self.inner.as_mut().expect(\"owned Rust object already consumed\")";
        let (name, call) = if let Some(modifier) = modifier {
            let state = fresh_parameter(setter, "state_".into(), &[]);
            let join = if step.split('_').next() == Some("with") { "_" } else { "_with_" };
            (format!("{}{join}{step}", modifier.name.trim_start_matches("r#")),
                format!("{borrowed}.{}(move |{state}| {state}.{invocation})", raw(&modifier.name)))
        } else if setter.receiver == Receiver::Value {
            let previous = fresh_parameter(setter, "previous".into(), &[]);
            (step.to_owned(), format!("{{ let {previous} = self.inner.take().expect(\"owned Rust object already consumed\"); self.inner = Some({previous}.{invocation}); }}"))
        } else { (step.to_owned(), format!("{borrowed}.{invocation}")) };
        let name = if let Some((_, Some(provider))) = predicate { format!("{name}_with_{}", last_segment(provider).trim_start_matches("r#")) } else { name };
        let name = super::escaped(&name);
        let path = &modifier.unwrap_or(setter).path;
        let requirements = self.requirements.take();
        let mut source = super::wrapper(Place::Owned, path, &name, &params, "()", &[], &setup, &call, &requirements);
        if let Some((_, provider)) = predicate {
            let doc = provider.map_or_else(|| "a native predicate that always returns the supplied boolean".to_owned(), |p| format!("the native predicate `{p}`"));
            source.insert_str(0, &format!("    /// Passes {doc} to the native method.\n"));
        }
        Ok(Planned::Member(Box::new(super::Member {
            place: Place::Owned, owned_type: Some((self.owned_name(owner)?, self.owned_rust_type(owner))), owned_inputs: self.used_owned.take(),
            requires_handle: false, name, rank: 0, path: path.clone(), source, mirrors: self.used.take(), requirements, tuples: self.tuples.take(),
        })))
    }

    pub(super) fn builder_callback_argument(&self, factory: &Function, setter: Option<&Function>, capture: &str,
        declarations: &mut Vec<String>, setup: &mut Vec<String>) -> Result<String, String> {
        let Some(setter) = setter else { return Ok("&mut |builder| builder".to_owned()); };
        let local = fresh_parameter(factory, "builder_".into(), &[]);
        let lowered = self.context.classifier.transparent(setter);
        let value = if let Some((_, ty)) = lowered.params.first() {
            if !super::scoped::call_input(&setter.params[0].1) || !self.context.classifier.callback_value(ty) {
                return Err("the callback setter requires an owned data argument".into());
            }
            let input = self.input(&lowered, ty)?;
            let inner = if let Conv::Option(inner) = &input.conv { inner.as_ref() } else { &input.conv };
            if !matches!(inner, Conv::Same | Conv::Mirror { borrowed: false, fallible: false, .. }) {
                return Err("the callback must be able to rebuild its argument on every invocation".into());
            }
            declarations.push(format!("{capture}: {}", input.ffi));
            argument(capture, &input.conv, "", "", setup)
        } else { String::new() };
        Ok(format!("&mut |{local}| {local}.{}({value})", raw(&setter.name)))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn mutable_terminal_output(&self, factory: &Function, stages: (Option<&Function>, Option<&Function>, &Function), call: &str,
        holder_prefix: &str, declarations: &mut Vec<String>, setup: &mut Vec<String>) -> Result<(String, String), String> {
        let classifier = self.context.classifier;
        let (view, edit, end) = stages;
        let read = end.receiver == Receiver::Shared;
        let mut names: Vec<_> = declarations.iter().filter_map(|d| d.split_once(':').map(|(name, _)| name.to_owned()))
            .chain(classifier.handles().map(|h| format!("{holder_prefix}{}", snake(last_segment(h))))).collect();
        let mut unique = |base| {
            let name = fresh_parameter(factory, base, &names.iter().map(String::as_str).collect::<Vec<_>>());
            names.push(name.clone());
            name
        };
        let mut receiver = unique("state_".into());
        let mutable = if read && view.is_none() && edit.is_none() { "" } else { "mut " };
        setup.push(format!("let {mutable}{receiver} = {call}.map_err(runtime::error)?;"));
        let steps = [view, edit, read.then_some(end)];
        for (stage, step) in steps.iter().enumerate().filter_map(|(i, step)| step.map(|f| (i, f))) {
            let is_view = stage == 0;
            let is_reader = stage == 2;
            let handle = factory_handle(factory, classifier).ok_or("the factory requires a handle receiver")?;
            let lowered = classifier.transparent(step);
            let mut arguments = Vec::new();
            for (i, (param, ty)) in lowered.params.iter().enumerate() {
                let param = parameter_name(param, i);
                let repeated = steps.iter().enumerate().any(|(k, other)| k != stage && other.is_some_and(|f|
                    f.params.iter().enumerate().any(|(j, (p, _))| parameter_name(p, j) == param)));
                let name = unique(if repeated {
                    format!("{}_{}", step.name.trim_start_matches("r#"), param.trim_start_matches("r#"))
                } else { param });
                let input = self.parameter(&lowered, i, &name, ty)?;
                let declared = &step.params[i].1;
                let shared_key = matches!(&input.conv, Conv::Keyed { keyed, borrowed: true, mutable: false, .. } if keyed.handle == handle)
                    && matches!(ty, Type::BorrowedRef { lifetime, .. } if lifetime.as_deref().is_none_or(|lt| lt == "'_"))
                    && ty == declared && call_scoped_key(declared, &input.conv);
                let data = if is_reader {
                    query_argument(&input.conv) && super::scoped::call_input_with(declared, &step.local_lifetimes)
                        && super::scoped::call_input_with(ty, &step.local_lifetimes)
                } else {
                    (factory_argument(&input.conv) || matches!(input.conv, Conv::Str | Conv::Bytes))
                        && super::scoped::call_input(declared) && super::scoped::call_input(ty)
                };
                if !(data || !is_reader && shared_key) { return Err("the stage requires call-local data or a shared edit key".into()); }
                declarations.push(format!("{name}: {}", input.ffi));
                let value = argument(&name, &input.conv, "self", holder_prefix, setup);
                if is_reader { arguments.push(value); } else {
                    if value != name { setup.push(format!("let {name} = {value};")); }
                    arguments.push(name);
                }
            }
            let call = format!("{receiver}.{}({})", raw(&step.name), arguments.join(", "));
            if is_reader {
                *self.current.borrow_mut() = (end.name.clone(), super::item_path(&end.path).to_owned());
                let output = classifier.resolve_type(end.output.as_ref().ok_or("the reader requires a result")?);
                return self.output(end, &output, &call);
            }
            let check = if is_view && success(step, classifier, self.context.renderer).is_none() { "" } else { ".map_err(runtime::error)?" };
            if is_view {
                receiver = unique("view_".into());
                let mutable = if read && edit.is_none() { "" } else { "mut " };
                setup.push(format!("let {mutable}{receiver} = {call}{check};"));
            } else if read {
                receiver = unique("edited_".into());
                setup.push(format!("let {receiver} = {call}{check};"));
            } else {
                receiver = format!("{call}{check}");
            }
        }
        let key = terminal_key(end, classifier, self.context.renderer).ok_or("the terminal requires a mapped output key")?;
        self.output(end, &key, &format!("{receiver}.{}().map_err(runtime::error)?", raw(&end.name)))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn summary_output(&self, factory: &Function, configure: Option<(&Function, &Function)>, end: &Function, call: &str,
        holder_prefix: &str, declarations: &mut Vec<String>, setup: &mut Vec<String>) -> Result<(String, String), String> {
        let classifier = self.context.classifier;
        let record = summary_record(end, classifier, self.context.renderer).ok_or("the peer read requires an owned scalar record")?;
        let mut names: Vec<_> = declarations.iter().filter_map(|d| d.split_once(':').map(|(n, _)| n.to_owned()))
            .chain(classifier.handles().map(|h| format!("{holder_prefix}{}", snake(last_segment(h))))).collect();
        let mut unique = |base| {
            let name = fresh_parameter(factory, base, &names.iter().map(String::as_str).collect::<Vec<_>>());
            names.push(name.clone());
            name
        };
        let state = unique("state_".into());
        setup.push(format!("let mut {state} = {call}.map_err(runtime::error)?;"));
        let receiver = if let Some((configure, setter)) = configure {
            let target = unique("options_".into());
            let mut body = Vec::new();
            let mut args = Vec::new();
            let lowered = classifier.transparent(setter);
            for (i, (param, ty)) in lowered.params.iter().enumerate() {
                let name = unique(parameter_name(param, i));
                let input = self.parameter(&lowered, i, &name, ty)?;
                let inner = match &input.conv { Conv::Option(inner) => inner.as_ref(), other => other };
                if !matches!(inner, Conv::Same | Conv::Mirror { borrowed: false, fallible: false, .. })
                    || !super::scoped::call_input(ty) || !super::scoped::call_input(&setter.params[i].1) {
                    return Err("the setter requires an infallible owned value".into());
                }
                declarations.push(format!("{name}: {}", input.ffi));
                args.push(argument(&name, &input.conv, "self", holder_prefix, &mut body));
            }
            body.push(format!("{target}.{}({});", raw(&setter.name), args.join(", ")));
            let selected = unique("configured_".into());
            setup.push(format!("let {selected} = {state}.{}(|{target}| {{ {} }});", raw(&configure.name), body.join(" ")));
            selected
        } else { state };

        let (param, ty) = &end.params[0];
        let name = unique(parameter_name(param, 0));
        let input = self.parameter(end, 0, &name, ty)?;
        let handle = factory_handle(factory, classifier).ok_or("the factory requires a handle receiver")?;
        if !matches!(&input.conv, Conv::Keyed { keyed, borrowed: true, mutable: false, .. } if keyed.handle == handle)
            || !call_scoped_key(ty, &input.conv) { return Err("the peer requires a key on the same handle".into()); }
        declarations.push(format!("{name}: {}", input.ffi));
        let peer = argument(&name, &input.conv, "self", holder_prefix, setup);
        self.output(end, &record, &format!("{receiver}.{}({peer}).map_err(runtime::error)?", raw(&end.name)))
    }

    pub(super) fn terminal_output(&self, factory: &Function, end: &Function, call: &str, holder_prefix: &str, declarations: &mut Vec<String>, setup: &mut Vec<String>) -> Result<(String, String), String> {
        let classifier = self.context.classifier;
        let query = end.receiver != Receiver::Value;
        let result = if query { classifier.resolve_type(end.output.as_ref().ok_or("a scoped query requires a scalar result")?) }
            else { payload(end, classifier, self.context.renderer).ok_or("unsupported consuming result")? };
        let end = classifier.transparent(end);
        let mut arguments = Vec::new();
        let handles: Vec<_> = classifier.handles().map(|h| format!("{holder_prefix}{}", snake(last_segment(h)))).collect();
        let reserved: Vec<_> = declarations.iter().filter_map(|d| d.split_once(':').map(|(n, _)| n)).chain(handles.iter().map(String::as_str)).collect();
        let state = fresh_parameter(factory, "state_".into(), &reserved);
        if query {
            let mutable = if end.receiver == Receiver::Exclusive { "mut " } else { "" };
            setup.push(format!("let {mutable}{state} = {call}.map_err(runtime::error)?;"));
        }
        for (i, (param, ty)) in end.params.iter().enumerate() {
            let reserved: Vec<_> = declarations.iter().filter_map(|d| d.split_once(':').map(|(n, _)| n))
                .chain(handles.iter().map(String::as_str)).chain(["resolved"]).chain(query.then_some(state.as_str())).collect();
            let name = fresh_parameter(factory, parameter_name(param, i), &reserved);
            let input = self.input(&end, ty)?;
            if query {
                if !super::scoped::call_input_with(ty, &end.local_lifetimes) || !query_argument(&input.conv) {
                    return Err("a scoped query requires call-local data arguments".into());
                }
            } else if !matches!(input.conv, Conv::Same)
                && !matches!(&input.conv, Conv::Option(inner) if matches!(**inner, Conv::Text | Conv::Same)) {
                return Err("consuming method requires a scalar or optional owned argument".to_owned());
            }
            declarations.push(format!("{name}: {}", input.ffi));
            arguments.push(argument(&name, &input.conv, "self", "", setup));
        }
        let method = raw(&end.name);
        let args = arguments.join(", ");
        if query {
            return self.output(&end, &result, &format!("{state}.{method}({args})"));
        }
        let value = format!("{call}.map_err(runtime::error)?.map(|resolved| resolved.{method}({args})).transpose().map_err(runtime::error)?");
        let (carrier, converted) = self.option_output(&end, &result, &value)?;
        self.requirements.borrow_mut().note_carrier(&carrier);
        Ok((carrier, converted))
    }
}
