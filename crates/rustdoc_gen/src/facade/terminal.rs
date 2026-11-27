//! Run a terminal on the actual value returned by a factory or a fallible edit before its borrows expire.

use super::{
    BTreeMap, BTreeSet, Classifier, Context, Continuation, Conv, Decision, Emitter, Function, GenericArg, Mapping, Place,
    Planned, Receiver, Renderer, Type, VectorHelpers, argument, fresh_parameter, last_segment,
    call_scoped_key, native_service_prefix, parameter_name, pascal, plain_args, raw, snake,
};

#[derive(Clone, Debug)]
pub enum Route {
    Optional(Function),
    Mutable { factory: Function, end: Box<Function> },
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
        selected.entry(end.path.clone()).or_default().push(Route::Optional(factory.clone()));
    }
    classifier.terminal_factories = selected;
}

fn mutable_step(f: &Function) -> bool {
    f.receiver == Receiver::Exclusive && f.scoped_receiver && f.deref_owner.is_none()
        && !f.deprecated && !f.header.is_unsafe && !f.header.is_async && !f.has_other_bounds
        && f.generics.is_empty() && f.consts.is_empty()
}

fn returns_mut_self(f: &Function, classifier: &Classifier<'_>, renderer: &Renderer) -> bool {
    mutable_step(f) && matches!(success(f, classifier, renderer),
        Some(Type::BorrowedRef { lifetime, is_mutable: true, type_ }) if lifetime.as_deref().is_none_or(|lt| lt == "'_")
            && matches!(type_.as_ref(), Type::Generic(name) if name == "Self"))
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

pub fn infer_mutable(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    let mut methods = BTreeMap::<_, Vec<_>>::new();
    for f in functions {
        if let Some(owner) = &f.owner && !decided.contains(f.path.as_str()) && !classifier.excludes(&f.path)
            && !classifier.excludes(&format!("{owner}::{}", f.name)) {
            methods.entry(owner.as_str()).or_default().push(f);
        }
    }
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let mut candidates = BTreeMap::<_, Vec<_>>::new();
    for factory in methods.values().flatten().copied() {
        if !factory.dependency_method() || factory.receiver != Receiver::Shared || factory.deref_owner.is_some()
            || !matches!(factory.owner.as_ref().and_then(|p| classifier.mapping(p)), Some(Mapping::Handle | Mapping::Keyed(_))) { continue; }
        let Some(platform) = classifier.fallible_borrowing_output(factory) else { continue };
        let Some(ops) = methods.get(platform.as_str()) else { continue };
        if classifier.excludes(&platform) { continue; }
        for end in ops.iter().copied().filter(|f| terminal_key(f, classifier, renderer).is_some()) {
            let route = Route::Mutable { factory: factory.clone(), end: Box::new(end.clone()) };
            let steps = ops.iter().copied().filter(|f| returns_mut_self(f, classifier, renderer));
            for declared in std::iter::once(end).chain(steps) {
                if emitter.callable_member(declared).is_some() { continue; }
                if let Ok(Planned::Member(member)) = emitter.terminal_member(declared, &route)
                    && member.place == Place::Service && member.path == declared.path {
                    let name = pascal(&format!("{}_{}", native_service_prefix(&emitter.service), member.name));
                    candidates.entry(name).or_default().push((declared.path.clone(), route.clone()));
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

impl Emitter<'_> {
    pub(super) fn terminal_member(&self, declared: &Function, route: &Route) -> Result<Planned, String> {
        match route {
            Route::Optional(factory) => self.plan_member(factory, Some(Continuation::Terminal(declared))),
            Route::Mutable { factory, end } => self.plan_member(factory, Some(Continuation::MutableTerminal {
                edit: (declared.path != end.path).then_some(declared), end,
            })),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn mutable_terminal_output(&self, factory: &Function, edit: Option<&Function>, end: &Function, call: &str,
        holder_prefix: &str, declarations: &mut Vec<String>, setup: &mut Vec<String>) -> Result<(String, String), String> {
        let classifier = self.context.classifier;
        let key = terminal_key(end, classifier, self.context.renderer).ok_or("the terminal requires a mapped output key")?;
        let mut names: Vec<_> = declarations.iter().filter_map(|d| d.split_once(':').map(|(name, _)| name.to_owned()))
            .chain(classifier.handles().map(|h| format!("{holder_prefix}{}", snake(last_segment(h))))).collect();
        let mut unique = |base| {
            let name = fresh_parameter(factory, base, &names.iter().map(String::as_str).collect::<Vec<_>>());
            names.push(name.clone());
            name
        };
        let local = unique("state_".into());
        setup.push(format!("let mut {local} = {call}.map_err(runtime::error)?;"));
        let receiver = if let Some(edit) = edit {
            let owner = factory.owner.as_deref().ok_or("a platform requires a handle receiver")?;
            let handle = match classifier.mapping(owner) {
                Some(Mapping::Handle) => owner.to_owned(),
                Some(Mapping::Keyed(key)) => key.handle,
                _ => return Err("a platform requires a handle receiver".into()),
            };
            let lowered = classifier.transparent(edit);
            let mut arguments = Vec::new();
            for (i, (param, ty)) in lowered.params.iter().enumerate() {
                let name = unique(parameter_name(param, i));
                let input = self.parameter(&lowered, i, &name, ty)?;
                let declared = &edit.params[i].1;
                let shared_key = matches!(&input.conv, Conv::Keyed { keyed, borrowed: true, mutable: false, .. } if keyed.handle == handle)
                    && matches!(ty, Type::BorrowedRef { lifetime, .. } if lifetime.as_deref().is_none_or(|lt| lt == "'_"))
                    && ty == declared && call_scoped_key(declared, &input.conv);
                let data = (factory_argument(&input.conv) || matches!(input.conv, Conv::Str | Conv::Bytes))
                    && super::scoped::call_input(declared) && super::scoped::call_input(ty);
                if !data && !shared_key {
                    return Err("a fluent edit requires data or a call-scoped shared key".into());
                }
                declarations.push(format!("{name}: {}", input.ffi));
                let value = argument(&name, &input.conv, "self", holder_prefix, setup);
                if value != name { setup.push(format!("let {name} = {value};")); }
                arguments.push(name);
            }
            format!("{local}.{}({}).map_err(runtime::error)?", raw(&edit.name), arguments.join(", "))
        } else {
            local
        };
        self.output(end, &key, &format!("{receiver}.{}().map_err(runtime::error)?", raw(&end.name)))
    }

    pub(super) fn terminal_output(&self, factory: &Function, end: &Function, call: &str, holder_prefix: &str, declarations: &mut Vec<String>, setup: &mut Vec<String>) -> Result<(String, String), String> {
        let classifier = self.context.classifier;
        let result = payload(end, classifier, self.context.renderer).ok_or("unsupported consuming result")?;
        let end = classifier.transparent(end);
        let mut arguments = Vec::new();
        let handles: Vec<_> = classifier.handles().map(|h| format!("{holder_prefix}{}", snake(last_segment(h)))).collect();
        for (i, (param, ty)) in end.params.iter().enumerate() {
            let reserved: Vec<_> = declarations.iter().filter_map(|d| d.split_once(':').map(|(n, _)| n))
                .chain(handles.iter().map(String::as_str)).chain(["resolved"]).collect();
            let name = fresh_parameter(factory, parameter_name(param, i), &reserved);
            let input = self.input(&end, ty)?;
            if !matches!(input.conv, Conv::Same)
                && !matches!(&input.conv, Conv::Option(inner) if matches!(**inner, Conv::Text | Conv::Same)) {
                return Err("consuming method requires a scalar or optional owned argument".to_owned());
            }
            declarations.push(format!("{name}: {}", input.ffi));
            arguments.push(argument(&name, &input.conv, "self", "", setup));
        }
        let method = raw(&end.name);
        let args = arguments.join(", ");
        let value = format!("{call}.map_err(runtime::error)?.map(|resolved| resolved.{method}({args})).transpose().map_err(runtime::error)?");
        let (carrier, converted) = self.option_output(&end, &result, &value)?;
        self.requirements.borrow_mut().note_carrier(&carrier);
        Ok((carrier, converted))
    }
}
