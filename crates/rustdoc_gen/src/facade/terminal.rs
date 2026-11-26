//! Consume the actual value of a fallible optional factory before its borrows expire.

use super::{
    BTreeMap, BTreeSet, Classifier, Context, Continuation, Conv, Decision, Emitter, Function, GenericArg, Mapping, Place,
    Planned, Receiver, Renderer, Type, VectorHelpers, additional_members, argument, fresh_parameter, last_segment,
    native_service_prefix, parameter_name, pascal, plain_args, raw, scoped, settle, snake,
};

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
    let (items, _) = crate::manifest::items(functions, renderer, |f, kind| crate::facade_verdict(f, &context, kind), decisions);
    let generated = crate::manifest::generated(decisions);
    let existing: Vec<_> = functions.iter().zip(&items).filter(|(_, i)| crate::generates(i, &generated)).map(|(f, _)| f).collect();
    let Ok(prior) = settle(&emitter, &existing) else { return };
    let mut members: Vec<_> = prior.kept.values().collect();
    let available: BTreeSet<_> = members.iter().filter(|m| m.place == Place::Service).map(|m| m.path.as_str()).collect();
    let Ok(additional) = additional_members(&emitter, &members) else { return };
    members.extend(&additional);
    let Ok(readers) = scoped::view_readers(&emitter, &members) else { return };
    members.extend(&readers);
    let Ok(others) = emitter.alternate_members(&existing, &members) else { return };
    members.extend(&others);
    let reserved: BTreeSet<_> = emitter.exported_member_names(&members).iter().map(|name| pascal(name)).collect();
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
        selected.entry(end.path.clone()).or_default().push(factory.clone());
    }
    classifier.terminal_factories = selected;
}

impl Emitter<'_> {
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
