//! Native values that stay on their factory's stack during a synchronous callback.

use super::*;
use rustdoc_types::{AssocItemConstraintKind, Term, TraitBoundModifier};

/// One public observation of a record produced while a constructor's borrowed inputs are alive.
#[derive(Clone, Debug)]
pub struct FieldRead {
    factory: Function,
    inputs: Vec<LocalInput>,
    field: String,
    projection: FieldProjection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalInput { Supplied, Default, BorrowDefault }

#[derive(Clone, Debug)]
enum FieldProjection { Scalar(Type), Getter(String, Type), VecLength, SliceLength, DerefVecLength, NestedLength(String) }

impl FieldRead {
    fn name(&self, end: &Function) -> String {
        let field = snake(&self.field);
        let observation = match &self.projection {
            FieldProjection::Scalar(_) => field,
            FieldProjection::Getter(method, _) => format!("{field}_{}", snake(method)),
            FieldProjection::NestedLength(child) => format!("{field}_{}_len", snake(child)),
            _ => format!("{field}_len"),
        };
        format!("{}_via_{}_with_defaults_{observation}", free_name(&end.path, true), snake(&self.factory.name))
    }
}

fn local_inputs(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<Vec<LocalInput>> {
    let owner_lifetime = f.constructor_lifetime.as_deref()?;
    if f.receiver != Receiver::None || f.deprecated || f.header.is_unsafe || f.header.is_async
        || !matches!(f.header.abi, rustdoc_types::Abi::Rust) || f.has_other_bounds || !f.generics.is_empty() || !f.consts.is_empty()
        || !matches!(&f.output, Some(Type::Generic(name)) if name == "Self") || classifier.mapping(f.owner.as_deref()?).is_some() {
        return None;
    }
    let default = |ty: &Type| matches!(ty, Type::ResolvedPath(p) if matches!(plain_args(p), Some([]))
        && classifier.mapping(&renderer.path(p)).is_none() && !classifier.excludes(&renderer.path(p))
        && classifier.implementations().is_public_concrete(&renderer.path(p)) && classifier.has_default(&renderer.path(p)));
    let inputs = f.params.iter().map(|(_, ty)| match ty {
        Type::BorrowedRef { is_mutable: false, lifetime, type_ } if lifetime.as_deref().is_none_or(|lt|
            lt == "'_" || lt == owner_lifetime || f.local_lifetimes.iter().any(|local| local == lt)) => match type_.as_ref() {
            Type::Primitive(n) if n == "str" => Some(LocalInput::Supplied),
            Type::Slice(item) if matches!(item.as_ref(), Type::Primitive(n) if n == "u8") => Some(LocalInput::Supplied),
            t if default(t) => Some(LocalInput::BorrowDefault),
            _ => None,
        },
        Type::Primitive(_) if classifier.walk_scalar(ty) => Some(LocalInput::Supplied),
        t if default(t) => Some(LocalInput::Default),
        _ => None,
    }).collect::<Option<Vec<_>>>()?;
    (inputs.contains(&LocalInput::Supplied) && inputs.contains(&LocalInput::BorrowDefault)).then_some(inputs)
}

fn field_projection(ty: &Type, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<FieldProjection> {
    if matches!(ty, Type::Primitive(_)) && classifier.walk_scalar(ty) { return Some(FieldProjection::Scalar(ty.clone())); }
    let Type::ResolvedPath(path) = ty else { return None };
    let canonical = renderer.path(path);
    let facts = classifier.implementations();
    if classifier.mapping(&canonical).is_some() { return None; }
    if matches!(plain_args(path), Some([])) && facts.derefs_to_vec(&canonical) { return Some(FieldProjection::DerefVecLength); }
    let [GenericArg::Type(item)] = plain_args(path)? else { return None };
    let (element, projection) = match (canonical.as_str(), item) {
        ("alloc::vec::Vec", element) => (element, FieldProjection::VecLength),
        ("alloc::boxed::Box", Type::Slice(element)) => (element.as_ref(), FieldProjection::SliceLength),
        _ => return None,
    };
    let public = matches!(element, Type::Primitive(_)) || matches!(element, Type::ResolvedPath(p)
        if matches!(plain_args(p), Some([])) && facts.is_public_concrete(&renderer.path(p)));
    public.then_some(projection)
}

fn excluded_field(classifier: &Classifier<'_>, owner: &str, public: &str, field: &str) -> bool {
    let public_field = format!("{public}::{field}");
    classifier.excludes(&format!("{owner}::{field}")) || classifier.excludes(&public_field)
        || classifier.implementations().path_from_root(&public_field).is_some_and(|p| classifier.excludes(&p))
}

/// Each observation borrows the actual field while the outer record still owns it.
fn field_projections(ty: &Type, classifier: &Classifier<'_>, renderer: &Renderer, decided: &BTreeSet<&str>) -> Vec<FieldProjection> {
    if let Some(plain) = field_projection(ty, classifier, renderer) { return vec![plain]; }
    let Type::ResolvedPath(path) = ty else { return Vec::new() };
    let owner = renderer.path(path);
    if classifier.mapping(&owner).is_some() || !matches!(plain_args(path), Some([GenericArg::Lifetime(lt)]) if lt != "'static") {
        return Vec::new();
    }
    let facts = classifier.implementations();
    let mut projections: Vec<_> = facts.local_field_readers(&owner).filter(|f| !decided.contains(f.path.as_str()) && !classifier.excludes(&f.path)
        && !classifier.excludes(&format!("{owner}::{}", f.name)) && !facts.path_from_root(&f.path).is_some_and(|p| classifier.excludes(&p)))
        .filter_map(|f| Some(FieldProjection::Getter(f.name.clone(), f.output.clone()?))).collect();
    if let Some(fields) = facts.local_record_fields(&owner) {
        for (public, child, ty) in fields {
            if excluded_field(classifier, &owner, public, child) { continue; }
            let Type::ResolvedPath(collection) = ty else { continue };
            let canonical = renderer.path(collection);
            if classifier.mapping(&canonical).is_some() || classifier.excludes(&canonical) { continue; }
            let known_vec = canonical == "alloc::vec::Vec" && matches!(plain_args(collection), Some([GenericArg::Type(_)]));
            let indexed = facts.full_slice_indexes.get(&canonical).is_some_and(|(public, _)|
                !classifier.excludes(public) && !facts.path_from_root(public).is_some_and(|p| classifier.excludes(&p)));
            if known_vec || indexed { projections.push(FieldProjection::NestedLength(child.to_owned())); }
        }
    }
    projections
}

/// Compose a local constructor, a consuming method and a scalar observation of its actual result.
pub fn infer_fields(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let decided = decisions.iter().map(|d| d.path.as_str()).collect::<BTreeSet<_>>();
    let allowed = |f: &&Function| f.deref_owner.is_none() && !decided.contains(f.path.as_str()) && !classifier.excludes(&f.path)
        && !f.owner.as_ref().is_some_and(|owner| classifier.excludes(&format!("{owner}::{}", f.name)));
    let mut factories = BTreeMap::<_, Vec<_>>::new();
    for f in functions.iter().filter(allowed) {
        if let (Some(owner), Some(inputs)) = (f.owner.as_deref(), local_inputs(f, classifier, renderer)) {
            factories.entry(owner).or_default().push((f, inputs));
        }
    }
    if factories.is_empty() { return; }
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let mut candidates = BTreeMap::<_, Vec<_>>::new();
    let mut nested = BTreeMap::<_, Vec<_>>::new();
    for end in functions.iter().filter(allowed).filter(|f| f.dependency_builder_candidate() && f.params.is_empty()
        && !f.has_other_bounds && f.generics.is_empty() && f.consts.is_empty()) {
        let Some(group) = end.owner.as_deref().and_then(|owner| factories.get(owner)) else { continue };
        let Some(Type::ResolvedPath(result)) = &end.output else { continue };
        let record = renderer.path(result);
        if !matches!(plain_args(result), Some([GenericArg::Lifetime(lt)]) if lt != "'static")
            || classifier.mapping(&record).is_some() || emitter.callable_member(end).is_some() { continue; }
        let Some(fields) = classifier.implementations().local_record_fields(&record) else { continue };
        for (public, field, ty) in fields {
            if excluded_field(classifier, &record, public, field) { continue; }
            for projection in field_projections(ty, classifier, renderer, &decided) {
                for (factory, inputs) in group {
                    let read = FieldRead { factory: (*factory).clone(), inputs: inputs.clone(), field: field.to_owned(), projection: projection.clone() };
                    if emitter.scoped_field_member(end, &read).is_ok() {
                        let group = if matches!(projection, FieldProjection::NestedLength(_)) { &mut nested } else { &mut candidates };
                        group.entry(pascal(&read.name(end))).or_default().push((end.path.clone(), read));
                    }
                }
            }
        }
    }
    // An existing scalar, getter or direct length keeps its exported name.
    for (name, group) in nested { candidates.entry(name).or_insert(group); }
    if candidates.is_empty() { return; }
    let Some((_, reserved)) = emitter.prior_service_names(functions, decisions) else { return };
    for (path, read) in candidates.into_iter().filter(|(name, group)| group.len() == 1 && !reserved.contains(name)).flat_map(|(_, group)| group) {
        classifier.terminal_factories.entry(path).or_default().push(super::terminal::Route::ScopedField(Box::new(read)));
    }
}

impl Emitter<'_> {
    pub(super) fn scoped_field_member(&self, end: &Function, read: &FieldRead) -> Result<Planned, String> {
        self.reset();
        let factory = &read.factory;
        let owner = rust_path(factory.owner_public.as_deref().ok_or("constructor has no public owner")?);
        let name = read.name(end);
        let mut params = Vec::new();
        let mut setup = Vec::new();
        let mut args = Vec::new();
        for (i, ((param, ty), input)) in factory.params.iter().zip(&read.inputs).enumerate() {
            let arg = match input {
                LocalInput::Supplied => {
                    let param = parameter_name(param, i);
                    let input = self.parameter(factory, i, &param, ty)?;
                    if !matches!(input.conv, Conv::Same | Conv::Str | Conv::Bytes) { return Err("unsupported local constructor argument".into()); }
                    let (declaration, argument) = input.service_argument(&param, false, &mut setup)?;
                    params.push(declaration);
                    argument
                }
                LocalInput::Default => "::core::default::Default::default()".to_owned(),
                LocalInput::BorrowDefault => {
                    let local = fresh_parameter(factory, format!("workspace_{i}"), &[]);
                    setup.push(format!("let {local} = ::core::default::Default::default();"));
                    format!("&{local}")
                }
            };
            args.push(arg);
        }
        let output = fresh_parameter(factory, "result_".to_owned(), &[]);
        setup.push(format!("let {output} = <{owner}<'_>>::{}({}).{}();", raw(&factory.name), args.join(", "), raw(&end.name)));
        let field = format!("{output}.{}", raw(&read.field));
        let len = Type::Primitive("usize".into());
        let (ty, value) = match &read.projection {
            FieldProjection::Scalar(ty) => (ty, field),
            FieldProjection::Getter(method, ty) => (ty, format!("{field}.{}()", raw(method))),
            FieldProjection::VecLength => (&len, format!("::std::vec::Vec::len(&{field})")),
            FieldProjection::SliceLength => (&len, format!("<[_]>::len(&{field})")),
            FieldProjection::DerefVecLength => (&len, format!("::std::vec::Vec::len(::std::ops::Deref::deref(&{field}))")),
            FieldProjection::NestedLength(child) => (&len, format!("<[_]>::len(::core::ops::Index::index(&{field}.{}, ..))", raw(child))),
        };
        let (returns, value) = self.output(end, ty, &value)?;
        let requirements = self.requirements.take();
        let observed = match &read.projection {
            FieldProjection::Getter(method, _) => format!("the result of `{}.{method}()`", read.field),
            FieldProjection::Scalar(_) => format!("`{}`", read.field),
            FieldProjection::NestedLength(child) => format!("the length of `{}.{child}`", read.field),
            _ => format!("the length of `{}`", read.field),
        };
        let mut source = format!("/// Calls `{}` with native defaults and returns {observed} while its inputs are alive.\n", factory.path);
        source.push_str(&wrapper(Place::Free, &end.path, &name, &params, &returns, &[], &setup, &value, &requirements));
        Ok(Planned::Member(Box::new(Member { place: Place::Free, owned_type: None, owned_inputs: BTreeMap::new(), requires_handle: false,
            name, rank: 0, path: end.path.clone(), source, mirrors: self.used.take(), requirements, tuples: self.tuples.take() })))
    }
}

#[derive(Clone, Debug)]
pub struct Method {
    factory: String,
    kind: Kind,
}

#[derive(Clone, Debug)]
enum Kind {
    Workspace,
    Argument(usize),
    View { result: FactoryResult, readers: Vec<Function> },
    Reader,
    Configured { factories: Vec<Function>, operations: Vec<Function> },
    ConfiguredOp,
}

impl Method {
    pub(super) fn uses_service_identity(&self) -> bool {
        !matches!(self.kind, Kind::Configured { .. } | Kind::ConfiguredOp)
    }

    pub(super) fn additional_factories<'a>(&'a self, builder: &'a Function) -> impl Iterator<Item = (&'a Function, Continuation<'a>)> {
        let factories = match &self.kind { Kind::Configured { factories, .. } => factories.as_slice(), _ => &[] };
        factories.iter().skip(1).map(move |factory| (factory, Continuation::Configured { builder, group: &self.factory }))
    }

    /// Ordinary conversions for every argument except the workspace itself.
    pub(crate) fn projected(&self, declared: &Function) -> Function {
        let mut f = declared.clone();
        if matches!(self.kind, Kind::Configured { .. }) {
            f.receiver = Receiver::None;
            f.output = None;
        } else if let Kind::Argument(index) = self.kind {
            f.params[index].1 = Type::Primitive("usize".into());
        } else if !matches!(self.kind, Kind::Reader | Kind::ConfiguredOp) {
            f.generics.clear();
            f.output = None;
            if let Some((_, Type::ResolvedPath(option))) = f.params.first_mut()
                && let Some(GenericArgs::AngleBracketed { args, .. }) = option.args.as_deref_mut()
                && let [GenericArg::Type(Type::BorrowedRef { lifetime, .. })] = args.as_mut_slice()
            {
                // The factory check proves that the method introduces this lifetime.
                *lifetime = None;
            }
        }
        f
    }
}

fn single_argument(path: &Path, lifetime: impl Fn(&str) -> bool) -> Option<&Type> {
    let mut result = None;
    for arg in plain_args(path)? {
        match arg {
            GenericArg::Lifetime(lt) if lifetime(lt) => {}
            GenericArg::Type(ty) if result.is_none() => result = Some(ty),
            _ => return None,
        }
    }
    result
}

pub(super) fn closed(ty: &Type) -> bool {
    match ty {
        Type::Primitive(_) => true,
        Type::ResolvedPath(path) => plain_args(path).is_some_and(|args| args.iter().all(|arg| matches!(arg, GenericArg::Type(ty) if closed(ty)))),
        _ => false,
    }
}

/// Only the workspace borrows across calls. Every ordinary argument must be constructible for this call.
pub(super) fn call_input(ty: &Type) -> bool {
    call_input_with(ty, &[])
}

pub(super) fn call_input_with(ty: &Type, local: &[String]) -> bool {
    match ty {
        Type::Primitive(_) => true,
        Type::ResolvedPath(path) => call_path(path, local),
        Type::BorrowedRef { lifetime, is_mutable: false, type_ } => lifetime.as_deref().is_none_or(|lt| lt == "'_" || local.iter().any(|name| name == lt))
            && call_input_with(type_, local),
        Type::Slice(ty) => call_input_with(ty, local),
        Type::ImplTrait(bounds) => bounds.iter().all(|b| matches!(b,
            GenericBound::TraitBound { trait_, modifier: TraitBoundModifier::None, generic_params } if generic_params.is_empty() && call_path(trait_, local))),
        _ => false,
    }
}

fn call_path(path: &Path, local: &[String]) -> bool {
    match path.args.as_deref() {
        None => true,
        Some(GenericArgs::AngleBracketed { args, constraints }) => args.iter().all(|arg| matches!(arg, GenericArg::Type(ty) if call_input_with(ty, local)))
            && constraints.iter().all(|c| c.args.is_none() && matches!(&c.binding, AssocItemConstraintKind::Equality(Term::Type(ty)) if call_input_with(ty, local))),
        _ => false,
    }
}

fn factory_type(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<String> {
    let Type::ResolvedPath(state) = f.output.as_ref()? else { return None };
    let local = |lt: &str| lt == "'_" || f.local_lifetimes.iter().any(|name| name == lt);
    let Type::Generic(parameter) = single_argument(state, local)? else { return None };
    if f.generics.len() != 1 || !f.generics.get(parameter)?.is_empty() { return None; }
    let target = renderer.path(state);
    if !classifier.implementations().has_lifetime(&target) || classifier.mapping(&target).is_some() { return None; }
    match f.params.as_slice() {
        [] => {}
        [(_, Type::ResolvedPath(opt))] if renderer.path(opt) == "core::option::Option" => {
            let [GenericArg::Type(Type::BorrowedRef { is_mutable: false, lifetime, type_ })] = plain_args(opt)? else { return None };
            let Type::ResolvedPath(cache) = type_.as_ref() else { return None };
            if lifetime.as_deref().is_some_and(|lt| !local(lt)) || !matches!(plain_args(cache), Some([]))
                || classifier.mapping(&renderer.path(cache)) != Some(Mapping::Owned) { return None; }
        }
        _ => return None,
    }
    Some(target)
}

fn consumer(f: &Function, target: &str, renderer: &Renderer) -> Option<(usize, String)> {
    if !f.generics.is_empty() { return None; }
    let mut state = None;
    for (index, (_, ty)) in f.params.iter().enumerate() {
        let Type::BorrowedRef { is_mutable: true, lifetime, type_ } = ty else { continue };
        let Type::ResolvedPath(path) = type_.as_ref() else { continue };
        if renderer.path(path) != target { continue; }
        if state.is_some() || lifetime.as_deref().is_some_and(|lt| lt != "'_") { return None; }
        let arg = single_argument(path, |lt| lt == "'_")?;
        if !closed(arg) { return None; }
        state = Some((index, renderer.ty(arg)));
    }
    state
}

pub fn infer(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    let methods: Vec<_> = functions.iter().filter(|f| f.receiver == Receiver::Shared && f.scoped_receiver && !f.deprecated
        && f.deref_owner.is_none() && !f.header.is_unsafe && !f.header.is_async && !f.has_other_bounds && f.consts.is_empty()
        && f.owner.as_ref().is_some_and(|p| classifier.mapping(p) == Some(Mapping::Handle)
            && last_segment(p) == emitter.service && !classifier.implementations().is_generic(p))
        && !decided.contains(f.path.as_str()) && !classifier.excludes(&f.path)).collect();
    let mut factories: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for f in &methods {
        if let Some(target) = factory_type(f, classifier, renderer) { factories.entry(target).or_default().push(*f); }
    }
    if factories.is_empty() { return; }
    let existing: Vec<_> = functions.iter().filter_map(|f| emitter.callable_member(f)).collect();
    let reserved = emitter.exported_member_names(&existing.iter().map(AsRef::as_ref).collect::<Vec<_>>());
    let occupied = |name: &str| reserved.contains(&format!("{}_{name}", native_service_prefix(&emitter.service)));
    let mut selected = BTreeMap::new();
    for (target, candidates) in factories {
        let [factory] = candidates.as_slice() else { continue };
        let method = Method { factory: factory.name.clone(), kind: Kind::Workspace };
        let ty = scope_name(&factory.name);
        if occupied(&format!("with_{}", factory.name)) || classifier.claims_type_name(&ty)
            || classifier.claims_type_name(&format!("{ty}Callback")) || ty == emitter.service
            || methods.iter().filter(|f| f.name == factory.name).count() != 1
            || !emitter.scope_callable(factory, &method) { continue; }
        let mut choices = BTreeSet::new();
        let mut operations = Vec::new();
        for f in methods.iter().filter(|f| f.owner == factory.owner) {
            let Some((index, concrete)) = consumer(f, &target, renderer) else { continue };
            choices.insert(concrete);
            let op = Method { factory: factory.name.clone(), kind: Kind::Argument(index) };
            if !occupied(&escaped(&f.name)) && f.params.iter().enumerate().all(|(i, (_, ty))|
                i == index || (call_input(ty) && call_input(&classifier.resolve_type(ty)))) && emitter.scope_callable(f, &op) {
                operations.push((f.path.clone(), op));
            }
        }
        let names: BTreeSet<_> = operations.iter().map(|(p, _)| pascal(last_segment(p))).collect();
        if choices.len() == 1 && !operations.is_empty() && names.len() == operations.len() {
            selected.insert(factory.path.clone(), method);
            selected.extend(operations);
        }
    }
    classifier.scopes = selected;
}

pub(super) fn scope_name(factory: &str) -> String { format!("{}Scope", pascal(factory)) }

/// The factory returns the mapped view itself and can lend only its own call-scoped receiver.
fn view_result(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<(String, FactoryResult)> {
    let owner = f.owner.as_deref()?;
    if !f.params.is_empty() || classifier.mapping(owner) != Some(Mapping::Handle) || !classifier.implementations().is_concrete_value(owner) { return None; }
    let output = classifier.resolve_type(f.output.as_ref()?);
    let (Type::ResolvedPath(view), result) = factory_value(&output, renderer)? else { return None };
    let name = renderer.path(view);
    let Some(Mapping::Keyed(keyed)) = classifier.mapping(&name) else { return None };
    if keyed.key.is_some() || keyed.handle != owner || !classifier.implementations().has_lifetime(&name)
        || !matches!(plain_args(view), Some([GenericArg::Lifetime(lt)]) if lt == "'_" || f.local_lifetimes.contains(lt)) { return None; }
    if result.fallible {
        let Type::ResolvedPath(path) = &output else { return None };
        let [GenericArg::Type(_), GenericArg::Type(error)] = plain_args(path)? else { return None };
        if !classifier.displayable_call_error(error) { return None; }
    }
    Some((name, result))
}

/// Keep the actual keyless value for the callback. A usable reader must produce an owned result.
pub fn infer_views(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    if classifier.handles().filter(|h| last_segment(h) == emitter.service).count() != 1 { return; }
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    let eligible: Vec<_> = functions.iter().filter(|f| f.dependency_method() && f.receiver == Receiver::Shared && f.deref_owner.is_none()
        && !decided.contains(f.path.as_str()) && !classifier.excludes(&f.path)
        && !f.owner.as_ref().is_some_and(|owner| classifier.excludes(&format!("{owner}::{}", f.name)))).collect();
    let factories: Vec<_> = eligible.iter().filter(|f| f.owner.as_deref().is_some_and(|o| last_segment(o) == emitter.service))
        .filter_map(|f| view_result(f, classifier, renderer).map(|(target, result)| (*f, target, result))).collect();
    if factories.is_empty() { return; }
    // Respect decisions and name clashes on the existing surface, including its dependency methods.
    let (items, _) = crate::manifest::items(functions, renderer, |f, kind| crate::facade_verdict(f, &context, kind), decisions);
    let generated = crate::manifest::generated(decisions);
    let existing: Vec<_> = functions.iter().zip(&items).filter(|(_, i)| crate::generates(i, &generated)).map(|(f, _)| f).collect();
    let Ok(prior) = settle(&emitter, &existing) else { return };
    let available: BTreeSet<_> = prior.kept.values().filter(|m| m.place == Place::Service).map(|m| m.path.as_str()).collect();
    let mut members: Vec<_> = prior.kept.values().collect();
    let Ok(additional) = additional_members(&emitter, &members) else { return };
    members.extend(&additional);
    let mut reserved: BTreeSet<_> = emitter.exported_member_names(&members).iter().map(|n| pascal(n)).collect();
    let symbol = |n: &str| pascal(&format!("{}_{}", native_service_prefix(&emitter.service), n));
    let mut selected = BTreeMap::new();
    for (factory, target, result) in &factories {
        let scope = scope_name(&factory.name);
        let name = format!("with_{}", factory.name);
        if reserved.contains(&symbol(&name)) || scope == emitter.service || classifier.claims_type_name(&scope)
            || classifier.claims_type_name(&format!("{scope}Callback")) || classifier.scopes.values().any(|m| scope_name(&m.factory) == scope)
            || factories.iter().filter(|(f, _, _)| scope_name(&f.name) == scope).count() != 1 { continue; }
        let reader = Method { factory: factory.name.clone(), kind: Kind::Reader };
        let mut candidates = BTreeMap::<String, Vec<(&Function, String)>>::new();
        for f in eligible.iter().filter(|r| r.owner.as_ref() == Some(target) && r.params.len() <= 1
            && r.params.iter().all(|(_, t)| call_input(t) && call_input(&classifier.resolve_type(t)))) {
            if available.contains(f.path.as_str()) && let Ok(Planned::Member(member)) = emitter.scoped_member(f, &reader)
                && !reserved.contains(&symbol(&member.name)) {
                candidates.entry(pascal(&member.name)).or_default().push((f, member.name));
            }
        }
        let mut readers = Vec::new();
        for candidates in candidates.into_values() {
            if let [(f, name)] = candidates.as_slice() {
                readers.push((*f).clone());
                reserved.insert(symbol(name));
            }
        }
        if !readers.is_empty() {
            reserved.insert(symbol(&name));
            selected.insert(factory.path.clone(), Method { factory: factory.name.clone(), kind: Kind::View { result: *result, readers } });
        }
    }
    classifier.scopes.extend(selected);
}

/// Keep the owned result of a factory and a consuming builder on the callback's stack.
pub fn infer_configured(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    let allowed = |f: &&Function| !f.deprecated && !f.header.is_async && !f.header.is_unsafe && f.deref_owner.is_none()
        && !decided.contains(f.path.as_str()) && !classifier.excludes(&f.path)
        && !f.owner.as_ref().is_some_and(|p| classifier.excludes(&format!("{p}::{}", f.name)));
    let methods: Vec<_> = functions.iter().filter(allowed).collect();
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let facts = classifier.implementations();
    let mut builders = BTreeMap::<&str, Vec<&Function>>::new();
    for &f in &methods {
        let Some(owner) = f.owner.as_deref() else { continue };
        if f.dependency_builder_candidate() && f.params.is_empty() && f.generics.is_empty() && f.consts.is_empty() && !f.has_other_bounds
            && classifier.mapping(owner) == Some(Mapping::Handle) && facts.is_concrete_value(owner)
            && f.output.as_ref().is_some_and(|ty| match classifier.resolve_type(ty) {
                Type::Generic(name) => name == "Self",
                Type::ResolvedPath(p) => matches!(plain_args(&p), Some([])) && renderer.path(&p) == owner,
                _ => false,
            }) && verdict(f, &context).class != Class::Automatic { builders.entry(owner).or_default().push(f); }
    }
    if builders.is_empty() { return; }
    let emitter = Emitter::new(&context);
    let Some((available, mut reserved)) = emitter.prior_service_names(functions, decisions) else { return };
    let mut selected = BTreeMap::new();
    let mut entries = BTreeMap::<_, Vec<_>>::new();
    for (owner, steps) in &builders {
        let Some(public) = facts.concrete_public_path(owner) else { continue };
        let type_name = snake(last_segment(&public));
        let group = format!("{type_name}_configured");
        let scope = scope_name(&group);
        if scope == emitter.service || format!("{scope}Callback") == emitter.service || classifier.claims_type_name(&scope) || classifier.claims_type_name(&format!("{scope}Callback"))
            || classifier.scopes.values().any(|m| scope_name(&m.factory) == scope)
            || builders.keys().filter_map(|k| facts.concrete_public_path(k)).filter(|p| snake(last_segment(p)) == type_name).count() != 1 { continue; }
        let op = Method { factory: group.clone(), kind: Kind::ConfiguredOp };
        let mut operations = BTreeMap::<_, Vec<_>>::new();
        for &f in &methods {
            if f.owner.as_deref() != Some(*owner) || !matches!(f.receiver, Receiver::Shared | Receiver::Exclusive) || !f.scoped_receiver
                || f.has_other_bounds || !f.generics.is_empty() || !f.consts.is_empty() || !available.contains(&f.path)
                || !f.params.iter().all(|(_, t)| call_input_with(t, &f.local_lifetimes) && call_input_with(&classifier.resolve_type(t), &f.local_lifetimes)) { continue; }
            if let Ok(Planned::Member(member)) = emitter.scoped_member(f, &op) {
                let symbol = pascal(&member.name);
                if !reserved.contains(&symbol) { operations.entry(symbol).or_default().push(f); }
            }
        }
        let operations: Vec<_> = operations.into_iter().filter_map(|(symbol, group)| {
            let [operation] = group.as_slice() else { return None };
            reserved.insert(symbol);
            Some((*operation).clone())
        }).collect();
        if operations.is_empty() { continue; }
        for &factory in &methods {
            if !matches!(factory.receiver, Receiver::None | Receiver::Shared) || !available.contains(&factory.path)
                || (factory.receiver == Receiver::Shared && !factory.scoped_receiver) { continue; }
            let Some(output) = factory.output.as_ref().map(|t| classifier.resolve_type(t)) else { continue };
            if owned_target(&output, factory.owner.as_deref(), renderer).is_none_or(|(target, _)| target != *owner) { continue; }
            for &builder in steps {
                let route = Continuation::Configured { builder, group: &group };
                if let Ok(Planned::Member(member)) = emitter.plan_member(factory, Some(route))
                    && matches!(member.requirements.scope, Some(Part::Configured { .. })) && member.path == builder.path {
                    let symbol = pascal(&member.name);
                    if !reserved.contains(&symbol) { entries.entry(symbol).or_default().push((builder, factory)); }
                }
            }
        }
        for builder in steps {
            selected.insert(builder.path.clone(), Method { factory: group.clone(), kind: Kind::Configured {
                factories: Vec::new(), operations: operations.clone(),
            } });
        }
    }
    for (symbol, pair) in entries {
        if !reserved.contains(&symbol) && let [(builder, factory)] = pair.as_slice() && let Some(Method { kind: Kind::Configured { factories, .. }, .. }) = selected.get_mut(&builder.path) {
            factories.push((*factory).clone());
        }
    }
    selected.retain(|_, m| matches!(&m.kind, Kind::Configured { factories, .. } if !factories.is_empty()));
    classifier.scopes.extend(selected);
}

pub(super) fn view_readers(emitter: &Emitter<'_>, members: &[&Member]) -> Result<Vec<Member>, (String, String)> {
    let mut operations = Vec::new();
    let mut configured = BTreeSet::new();
    for member in members {
        let Some(scope) = emitter.context.classifier.scopes.get(&member.path) else { continue };
        let (readers, kind) = match &scope.kind {
            Kind::View { readers, .. } => (readers, Kind::Reader),
            Kind::Configured { operations, .. } if configured.insert(&scope.factory) => (operations, Kind::ConfiguredOp),
            _ => continue,
        };
        let method = Method { factory: scope.factory.clone(), kind };
        for reader in readers {
            if let Planned::Member(op) = emitter.scoped_member(reader, &method).map_err(|why| (reader.path.clone(), why))? { operations.push(*op); }
        }
    }
    Ok(operations)
}

#[derive(Clone, Debug)]
pub(super) enum Part {
    Observed { producer: String },
    Configured { group: String, native: String, factory: String, optional: bool },
    Factory { factory: String, params: Vec<String>, args: Vec<String>, accessor: String, callback: String, view: Option<FactoryResult> },
    Operation { factory: String, variant: String, fields: Vec<String>, bindings: Vec<String>, body: String, result: String },
}

impl Emitter<'_> {
    fn scope_callable(&self, f: &Function, method: &Method) -> bool {
        let projected = method.projected(f);
        self.context.classifier.classify(&projected).class == Class::Automatic && self.scoped_member(f, method).is_ok()
    }

    pub(super) fn scoped_member(&self, declared: &Function, method: &Method) -> Result<Planned, String> {
        if let Kind::Configured { factories, .. } = &method.kind {
            let factory = factories.first().ok_or("the configured scope requires an owned factory")?;
            return self.plan_member(factory, Some(Continuation::Configured { builder: declared, group: &method.factory }));
        }
        self.reset();
        let f = self.context.classifier.transparent(&method.projected(declared));
        *self.current.borrow_mut() = (f.name.clone(), f.path.clone());
        let scope = scope_name(&method.factory);
        let module = format!("scoped_{}", method.factory);
        let configured = matches!(method.kind, Kind::ConfiguredOp);
        let reader = configured || matches!(method.kind, Kind::Reader);
        let place = if configured { Place::Free } else { Place::Service };
        let parameter = if let Kind::Argument(index) = method.kind { Some(index) } else { None };
        let operation = reader || parameter.is_some();
        let name = match method.kind {
            Kind::Reader | Kind::ConfiguredOp => format!("{}_scope_{}", method.factory, f.name.trim_start_matches("r#")),
            Kind::Argument(_) => escaped(&f.name),
            _ => format!("with_{}", f.name),
        };
        let mut params = if configured { Vec::new() } else { vec!["&self".to_owned()] };
        let token = fresh_parameter(&f, "scope".into(), &[]);
        if reader { params.push(format!("{token}: {scope}")); }
        let mut consuming = Vec::new();
        let mut setup = Vec::new();
        let mut args = Vec::new();
        let mut fields = Vec::new();
        let mut bindings = Vec::new();
        let mut supplied = Vec::new();
        for (i, (param, ty)) in f.params.iter().enumerate() {
            let public = parameter_name(param, i);
            if parameter == Some(i) {
                params.push(format!("{public}: {scope}"));
                args.push("&mut state_".into());
                continue;
            }
            let input = self.parameter(&f, i, &public, ty)?;
            if configured && !self.used_owned.borrow().is_empty() {
                return Err("configured operations require data arguments independent of another live service".into());
            }
            if matches!(method.kind, Kind::Reader) && !PRIMITIVES.contains(&input.ffi.as_str()) && !matches!(input.ffi.as_str(), "ffi::String" | "ffi::Slice<u8>") {
                return Err("scoped readers require a scalar, text or byte query".into());
            }
            if is_keyed(&input.conv) { return Err("a scoped argument would require another runtime receiver".into()); }
            if matches!(input.conv, Conv::OwnedMove) { consuming.push(public.clone()); }
            params.push(format!("{public}: {}", input.ffi));
            let binding = if operation { format!("arg_{i}") } else { public.clone() };
            args.push(argument(&binding, &input.conv, "self", "", &mut setup));
            fields.push(input.ffi.replace('&', "&'call ").replace("ffi::Slice<", "ffi::Slice<'call, "));
            bindings.push(binding);
            supplied.push(public);
        }
        let (implementation, part) = if operation {
            let receiver = if reader { "state_" } else { "owner_" };
            let call = format!("{receiver}.{}({})", raw(&f.name), args.join(", "));
            // A method available through a visitor must not silently collect its iterator here.
            if configured && let Some(reason) = self.context.classifier.output_blocker(&f) { return Err(reason.detail); }
            let (result, value) = self.output(&f, f.output.as_ref().unwrap_or(&Type::Tuple(vec![])), &call)?;
            if matches!(method.kind, Kind::Reader) {
                let inner = result.strip_prefix("ffi::Option<").and_then(|s| s.strip_suffix('>')).unwrap_or(&result);
                if !PRIMITIVES.contains(&inner) && !matches!(inner, "ffi::String" | "ffi::Vec<u8>") {
                    return Err("scoped readers must return an owned scalar, text or bytes".into());
                }
            }
            let expression = format!("{} Ok({value})", setup.join(" "));
            let body = if expression.contains('?') { format!("(|| {{ {expression} }})()") }
                else if setup.is_empty() { format!("Ok({value})") }
                else { format!("{{ {expression} }}") };
            let variant = format!("Op{}", pascal(&f.name));
            let answer = fresh_parameter(&f, "answer_".into(), &[]);
            let token = parameter.map_or(token, |i| parameter_name(&f.params[i].0, i));
            supplied.push(format!("&mut {answer}"));
            let owner = if configured { "std::ptr::null()" } else { "std::ptr::from_ref(self).cast()" };
            let send = format!("{module}::SLOT.with(|slot| slot.call({owner}, {token}.id, {module}::Call::{variant}({}))).map_err(runtime::error)?;", supplied.join(", "));
            let setup = vec![format!("let mut {answer} = None;"), send];
            let value = format!("{answer}.expect(\"scoped operation returned no result\")?");
            (Some((result.clone(), setup, value)), Part::Operation { factory: method.factory.clone(), variant, fields, bindings, body, result })
        } else {
            let callback = fresh_parameter(&f, "callback".into(), &[]);
            params.push(format!("{callback}: {scope}Callback"));
            let accessor = snake(last_segment(f.owner.as_deref().expect("scoped owner")));
            let view = match method.kind { Kind::View { result, .. } => Some(result), _ => None };
            (None, Part::Factory { factory: f.name.clone(), params: params.clone(), args, accessor, callback, view })
        };
        let mut requirements = self.requirements.take();
        requirements.scope = Some(part);
        let source = implementation.map_or_else(String::new, |(result, setup, value)| {
            wrapper(place, &f.path, &name, &params, &result, &consuming, &setup, &value, &requirements)
        });
        Ok(Planned::Member(Box::new(Member { place, owned_type: None, owned_inputs: self.used_owned.take(), requires_handle: false,
            name, rank: 26, path: f.path, source, mirrors: self.used.take(), requirements, tuples: self.tuples.take() })))
    }
}

/// Emit one typed dispatch slot for all entry points lending the same scope.
pub(super) fn dispatch(factory: &str, members: &[&Member], native: Option<&str>, labeled: bool) -> Result<(String, String), String> {
    let scope = scope_name(factory);
    let module = format!("scoped_{factory}");
    let subject = if labeled { "the borrowed event" } else if native.is_some() { "the configured native value" } else { "this service's workspace" };
    let label = if labeled { ", label: ffi::String" } else { "" };
    let mut types = format!("\n/// Identifies {subject} during its synchronous callback.\n#[ffi]\n#[derive(Clone, Copy)]\npub struct {scope} {{ pub id: usize }}\n\ninteroptopus::callback!({scope}Callback(scope: {scope}{label}));\n\nmod {module} {{\n    use super::*;\n    use interoptopus::pattern::scoped::{{Requests, Slot}};\n    pub(super) enum Call<'call> {{\n");
    let mut arms = String::new();
    for m in members {
        let Some(Part::Operation { factory: group, variant, fields, bindings, body, result }) = &m.requirements.scope else { continue };
        if group != factory { continue; }
        let mut fields = fields.clone();
        fields.push(format!("&'call mut Option<Result<{result}, runtime::Error>>"));
        let _ = writeln!(types, "        {variant}({}),", fields.join(", "));
        let mut bindings = bindings.clone();
        bindings.push("answer_".into());
        let _ = write!(arms, "\n                    {module}::Call::{variant}({}) => *answer_ = Some({body}),", bindings.join(", "));
    }
    if arms.is_empty() { return Err("no callable operation remains for the scoped factory".into()); }
    let _ = writeln!(types, "    }}\n    impl Requests for Call<'static> {{ type Call<'a> = Call<'a>; }}\n    thread_local! {{ pub(super) static SLOT: Slot<Call<'static>> = const {{ Slot::new() }}; }}");
    if let Some(native) = native {
        let _ = writeln!(types, "    pub(super) fn run(state_: &mut {native}, callback: {scope}Callback) -> Result<(), runtime::Error> {{\n        SLOT.with(|slot| slot.enter(std::ptr::null(), |request| match request {{{arms}\n                }}, |id| callback.call({scope} {{ id }}))).map_err(runtime::error)\n    }}");
    }
    types.push_str("}\n");
    Ok((types, arms))
}

pub(super) fn render(factory_member: &Member, members: &[&Member]) -> Result<(String, String), String> {
    let Some(Part::Factory { factory, params, args, accessor, callback, view }) = &factory_member.requirements.scope else { unreachable!() };
    let scope = scope_name(factory);
    let module = format!("scoped_{factory}");
    let (types, arms) = dispatch(factory, members, None, false)?;
    // Evaluate factory arguments before introducing local bindings, including names from the native signature.
    let mut setup: Vec<_> = args.iter().enumerate().map(|(i, arg)| format!("let input_{i} = {arg};")).collect();
    let locals: Vec<_> = (0..args.len()).map(|i| format!("input_{i}")).collect();
    setup.push(format!("let owner_ = &self.inner.{accessor}();"));
    let mutable = if view.is_some() { "" } else { "mut " };
    let checked = if view.is_some_and(|v| v.fallible) { ".map_err(runtime::error)?" } else { "" };
    setup.push(format!("let {mutable}state_ = owner_.{}({}){checked};", raw(factory), locals.join(", ")));
    let optional = view.is_some_and(|v| v.optional);
    if optional { setup.push("let Some(state_) = state_ else { return Ok(false) };".into()); }
    let run = format!("{module}::SLOT.with(|slot| slot.enter(std::ptr::from_ref(self).cast(), |request| match request {{{arms}\n                }}, |id| {callback}.call({scope} {{ id }}))).map_err(runtime::error)?");
    let (returns, value) = if optional { ("bool", format!("{{ {run}; true }}")) } else { ("()", run) };
    let source = wrapper(Place::Service, &factory_member.path, &factory_member.name, params, returns, &[], &setup, &value, &factory_member.requirements);
    Ok((types, source))
}
