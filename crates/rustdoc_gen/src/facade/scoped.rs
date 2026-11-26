//! A borrowing generic factory paired with concrete, mutable consumers on the same service.

use super::*;
use rustdoc_types::{AssocItemConstraintKind, Term, TraitBoundModifier};

#[derive(Clone, Debug)]
pub struct Method {
    factory: String,
    parameter: Option<usize>,
}

impl Method {
    /// Ordinary conversions for every argument except the workspace itself.
    pub(crate) fn projected(&self, declared: &Function) -> Function {
        let mut f = declared.clone();
        if let Some(index) = self.parameter {
            f.params[index].1 = Type::Primitive("usize".into());
        } else {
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

fn closed(ty: &Type) -> bool {
    match ty {
        Type::Primitive(_) => true,
        Type::ResolvedPath(path) => plain_args(path).is_some_and(|args| args.iter().all(|arg| matches!(arg, GenericArg::Type(ty) if closed(ty)))),
        _ => false,
    }
}

/// Only the workspace borrows across calls. Every ordinary argument must be constructible for this call.
fn call_input(ty: &Type) -> bool {
    match ty {
        Type::Primitive(_) => true,
        Type::ResolvedPath(path) => call_path(path),
        Type::BorrowedRef { lifetime, is_mutable: false, type_ } => lifetime.as_deref().is_none_or(|lt| lt == "'_") && call_input(type_),
        Type::Slice(ty) => call_input(ty),
        Type::ImplTrait(bounds) => bounds.iter().all(|b| matches!(b,
            GenericBound::TraitBound { trait_, modifier: TraitBoundModifier::None, generic_params } if generic_params.is_empty() && call_path(trait_))),
        _ => false,
    }
}

fn call_path(path: &Path) -> bool {
    match path.args.as_deref() {
        None => true,
        Some(GenericArgs::AngleBracketed { args, constraints }) => args.iter().all(|arg| matches!(arg, GenericArg::Type(ty) if call_input(ty)))
            && constraints.iter().all(|c| c.args.is_none() && matches!(&c.binding, AssocItemConstraintKind::Equality(Term::Type(ty)) if call_input(ty))),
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
        let method = Method { factory: factory.name.clone(), parameter: None };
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
            let op = Method { factory: factory.name.clone(), parameter: Some(index) };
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

fn scope_name(factory: &str) -> String { format!("{}Scope", pascal(factory)) }

#[derive(Clone, Debug)]
pub(super) enum Part {
    Factory { factory: String, params: Vec<String>, args: Vec<String>, accessor: String, callback: String },
    Operation { factory: String, variant: String, fields: Vec<String>, bindings: Vec<String>, body: String, result: String },
}

impl Emitter<'_> {
    fn scope_callable(&self, f: &Function, method: &Method) -> bool {
        let projected = method.projected(f);
        self.context.classifier.classify(&projected).class == Class::Automatic && self.scoped_member(f, method).is_ok()
    }

    pub(super) fn scoped_member(&self, declared: &Function, method: &Method) -> Result<Planned, String> {
        self.reset();
        let f = self.context.classifier.transparent(&method.projected(declared));
        *self.current.borrow_mut() = (f.name.clone(), f.path.clone());
        let scope = scope_name(&method.factory);
        let module = format!("scoped_{}", method.factory);
        let name = if method.parameter.is_none() { format!("with_{}", f.name) } else { escaped(&f.name) };
        let mut params = vec!["&self".to_owned()];
        let mut consuming = Vec::new();
        let mut setup = Vec::new();
        let mut args = Vec::new();
        let mut fields = Vec::new();
        let mut bindings = Vec::new();
        let mut supplied = Vec::new();
        for (i, (param, ty)) in f.params.iter().enumerate() {
            let public = parameter_name(param, i);
            if method.parameter == Some(i) {
                params.push(format!("{public}: {scope}"));
                args.push("&mut state_".into());
                continue;
            }
            let input = self.parameter(&f, i, &public, ty)?;
            if is_keyed(&input.conv) { return Err("a scoped argument would require another runtime receiver".into()); }
            if matches!(input.conv, Conv::OwnedMove) { consuming.push(public.clone()); }
            params.push(format!("{public}: {}", input.ffi));
            let binding = if method.parameter.is_some() { format!("arg_{i}") } else { public.clone() };
            args.push(argument(&binding, &input.conv, "self", "", &mut setup));
            fields.push(input.ffi.replace('&', "&'call ").replace("ffi::Slice<", "ffi::Slice<'call, "));
            bindings.push(binding);
            supplied.push(public);
        }
        let (implementation, part) = if let Some(index) = method.parameter {
            let call = format!("owner_.{}({})", raw(&f.name), args.join(", "));
            let (result, value) = self.output(&f, f.output.as_ref().unwrap_or(&Type::Tuple(vec![])), &call)?;
            let expression = format!("{} Ok({value})", setup.join(" "));
            let body = if expression.contains('?') { format!("(|| {{ {expression} }})()") }
                else if setup.is_empty() { format!("Ok({value})") }
                else { format!("{{ {expression} }}") };
            let variant = format!("Op{}", pascal(&f.name));
            let answer = fresh_parameter(&f, "answer_".into(), &[]);
            let token = parameter_name(&f.params[index].0, index);
            supplied.push(format!("&mut {answer}"));
            let send = format!("{module}::SLOT.with(|slot| slot.call(std::ptr::from_ref(self).cast(), {token}.id, {module}::Call::{variant}({}))).map_err(runtime::error)?;", supplied.join(", "));
            let setup = vec![format!("let mut {answer} = None;"), send];
            let value = format!("{answer}.expect(\"scoped operation returned no result\")?");
            (Some((result.clone(), setup, value)), Part::Operation { factory: method.factory.clone(), variant, fields, bindings, body, result })
        } else {
            let callback = fresh_parameter(&f, "callback".into(), &[]);
            params.push(format!("{callback}: {scope}Callback"));
            let accessor = snake(last_segment(f.owner.as_deref().expect("scoped owner")));
            (None, Part::Factory { factory: f.name.clone(), params: params.clone(), args, accessor, callback })
        };
        let mut requirements = self.requirements.take();
        requirements.scope = Some(part);
        let source = implementation.map_or_else(String::new, |(result, setup, value)| {
            wrapper(Place::Service, &f.path, &name, &params, &result, &consuming, &setup, &value, &requirements)
        });
        Ok(Planned::Member(Box::new(Member { place: Place::Service, owned_type: None, owned_inputs: self.used_owned.take(), requires_handle: false,
            name, rank: 26, path: f.path, source, mirrors: self.used.take(), requirements, tuples: self.tuples.take() })))
    }
}

/// Generate only the operations retained with this factory after manifest selection and naming.
pub(super) fn render(factory_member: &Member, members: &[&Member]) -> Result<(String, String), String> {
    let Some(Part::Factory { factory, params, args, accessor, callback }) = &factory_member.requirements.scope else { unreachable!() };
    let scope = scope_name(factory);
    let module = format!("scoped_{factory}");
    let mut types = format!("\n/// Identifies this service's workspace during its synchronous callback.\n#[ffi]\n#[derive(Clone, Copy)]\npub struct {scope} {{ pub id: usize }}\n\ninteroptopus::callback!({scope}Callback(scope: {scope}));\n\nmod {module} {{\n    use super::*;\n    use interoptopus::pattern::scoped::{{Requests, Slot}};\n    pub(super) enum Call<'call> {{\n");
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
    let _ = writeln!(types, "    }}\n    impl Requests for Call<'static> {{ type Call<'a> = Call<'a>; }}\n    thread_local! {{ pub(super) static SLOT: Slot<Call<'static>> = const {{ Slot::new() }}; }}\n}}");
    // Evaluate factory arguments before introducing local bindings, including names from the native signature.
    let mut setup: Vec<_> = args.iter().enumerate().map(|(i, arg)| format!("let input_{i} = {arg};")).collect();
    let locals: Vec<_> = (0..args.len()).map(|i| format!("input_{i}")).collect();
    setup.push(format!("let owner_ = &self.inner.{accessor}();"));
    setup.push(format!("let mut state_ = owner_.{}({});", raw(factory), locals.join(", ")));
    let value = format!("{module}::SLOT.with(|slot| slot.enter(std::ptr::from_ref(self).cast(), |request| match request {{{arms}\n                }}, |id| {callback}.call({scope} {{ id }}))).map_err(runtime::error)?");
    let source = wrapper(Place::Service, &factory_member.path, &factory_member.name, params, "()", &[], &setup, &value, &factory_member.requirements);
    Ok((types, source))
}
