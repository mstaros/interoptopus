//! Read an enum and its actual variant during a higher-ranked synchronous callback.

pub mod walk;

use super::*;
use rustdoc_types::{GenericParamDefKind, TraitBoundModifier};

/// Event enum, producer path and the native boolean parameters in declaration order.
pub type Sources = BTreeMap<String, BTreeMap<String, Vec<String>>>;

/// Discover producers from public functions in the actual Rust dependency inventory.
pub fn record(krate: &rustdoc_types::Crate, renderer: &Renderer, public: &HashMap<rustdoc_types::Id, String>,
    facts: &mut crate::classify::Implementations) {
    walk::record_visitors(krate, renderer, public, &mut facts.event_visitors);
    for (id, path) in public {
        if let Some(item) = krate.index.get(id) && item.crate_id == 0 && item.deprecation.is_none()
            && let rustdoc_types::ItemEnum::Function(f) = &item.inner && let Some((event, flags)) = event_type(f, renderer) {
            facts.event_sources.entry(event).or_default().insert(path.clone(), flags);
        }
    }
}

/// The source owns the input text borrow and chooses fresh lifetimes for every event.
/// The label and enum value are the only arguments visible to the callback.
fn event_type(f: &rustdoc_types::Function, renderer: &Renderer) -> Option<(String, Vec<String>)> {
    let [(_, input), options @ .., (_, Type::ImplTrait(bounds))] = f.sig.inputs.as_slice() else { return None };
    if f.header.is_unsafe || f.header.is_async || f.sig.is_c_variadic || f.sig.output.is_some()
        || !f.generics.where_predicates.is_empty() || !f.generics.params.iter().all(|p|
            matches!(p.kind, GenericParamDefKind::Type { is_synthetic: true, .. }))
        || !matches!(input, Type::BorrowedRef { lifetime: None, is_mutable: false, type_ } if is_str(type_)) {
        return None;
    }
    let [GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None }] = bounds.as_slice() else { return None };
    if renderer.path(trait_) != "core::ops::function::FnMut" { return None; }
    let GenericArgs::Parenthesized { inputs, output: None } = trait_.args.as_deref()? else { return None };
    let [label, Type::ResolvedPath(event)] = inputs.as_slice() else { return None };
    if !matches!(label, Type::BorrowedRef { is_mutable: false, type_, .. } if is_str(type_)) { return None; }
    let args = plain_args(event)?;
    let lifetimes: BTreeSet<_> = generic_params.iter().filter_map(|p| {
        matches!(&p.kind, GenericParamDefKind::Lifetime { outlives } if outlives.is_empty()).then_some(&p.name)
    }).collect();
    let event_args: Option<BTreeSet<_>> = args.iter().map(|arg| match arg { GenericArg::Lifetime(lt) => Some(lt), _ => None }).collect();
    let flags = options.iter().enumerate().map(|(i, (name, ty))| {
        matches!(ty, Type::Primitive(p) if p == "bool").then(|| format!("option_{}", parameter_name(name, i)))
    }).collect::<Option<Vec<_>>>()?;
    (!lifetimes.is_empty() && lifetimes.len() == generic_params.len() && args.len() == lifetimes.len()
        && event_args.as_ref() == Some(&lifetimes) && flags.iter().collect::<BTreeSet<_>>().len() == flags.len())
        .then(|| (renderer.path(event), flags))
}

fn is_str(t: &Type) -> bool { matches!(t, Type::Primitive(n) if n == "str") }

#[derive(Clone, Debug)]
pub enum Reader {
    Source,
    Walk { producer: String, inputs: walk::Routes, visitor: walk::Visitor, event: String },
    Query { producer: String, patterns: Vec<String>, output: Output },
}

#[derive(Clone, Debug)]
pub enum Output {
    Scalar { name: String, borrowed: bool },
    Record { name: String, fields: Vec<(String, String)> },
    CellIndex { optional: bool },
    OptionalRecord { name: String, fields: Vec<(String, Self)> },
}

impl Output {
    fn from_type(ty: &Type, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<Self> {
        if let Type::ResolvedPath(option) = ty && renderer.path(option) == "core::option::Option" {
            let [GenericArg::Type(Type::BorrowedRef { is_mutable: false, type_, .. })] = plain_args(option)? else { return None };
            let Type::ResolvedPath(record) = &**type_ else { return None };
            if !plain_args(record)?.iter().all(|arg| matches!(arg, GenericArg::Lifetime(_))) { return None; }
            let canonical = renderer.path(record);
            let crate::classify::ObservationFields { public, fields, .. } = classifier.implementations().observation_fields.get(&canonical)?;
            if classifier.mapping(&canonical).is_some() || classifier.excludes(&canonical) || classifier.excludes(public) { return None; }
            let name = format!("{}Observation", pascal(&free_name(public, true)));
            if classifier.claims_type_name(&name) { return None; }
            let fields: Vec<_> = fields.iter().filter(|(key, _)| permitted_field(classifier, &canonical, public, key))
                .filter_map(|(key, ty)| {
                    let output = Self::leaf(ty, !matches!(ty, Type::Primitive(_)), classifier, renderer)?;
                    Some((key.clone(), output))
                }).collect();
            return (!fields.is_empty() && unique_fields(&fields)).then_some(Self::OptionalRecord { name, fields });
        }
        let (target, borrowed) = match ty {
            Type::BorrowedRef { is_mutable: false, type_, .. } => (&**type_, true),
            ty => (ty, false),
        };
        Self::leaf(target, borrowed, classifier, renderer)
    }

    fn leaf(target: &Type, borrowed: bool, classifier: &Classifier<'_>, renderer: &Renderer) -> Option<Self> {
        if let Type::Primitive(n) = target && PRIMITIVES.contains(&n.as_str()) {
            return Some(Self::Scalar { name: n.clone(), borrowed });
        }
        let Type::ResolvedPath(path) = target else { return None };
        let canonical = renderer.path(path);
        if !borrowed || classifier.mapping(&canonical).is_some() || classifier.excludes(&canonical) { return None; }
        if canonical == "core::cell::Cell" {
            let [GenericArg::Type(Type::ResolvedPath(inner))] = plain_args(path)? else { return None };
            let optional = renderer.path(inner) == "core::option::Option";
            let id = if optional {
                let [GenericArg::Type(Type::ResolvedPath(id))] = plain_args(inner)? else { return None };
                id
            } else { inner };
            let canonical = renderer.path(id);
            let facts = classifier.implementations();
            return (matches!(plain_args(id), Some([])) && facts.usize_sources.contains(&canonical) && facts.always_copy(&canonical)
                && classifier.mapping(&canonical).is_none() && !classifier.excludes(&canonical)).then_some(Self::CellIndex { optional });
        }
        if !matches!(plain_args(path), Some([])) { return None; }
        let crate::classify::ObservationFields { public, fields, .. } = classifier.implementations().observation_fields.get(&canonical)?;
        if classifier.excludes(public) { return None; }
        let fields = fields.iter().map(|(key, ty)| match ty {
            Type::Primitive(n) if PRIMITIVES.contains(&n.as_str()) && permitted_field(classifier, &canonical, public, key) => Some((key.clone(), n.clone())),
            _ => None,
        }).collect::<Option<Vec<_>>>()?;
        let name = format!("{}Observation", pascal(&free_name(public, true)));
        (!classifier.claims_type_name(&name) && unique_fields(&fields)).then_some(Self::Record { name, fields })
    }

    fn lower(&self, call: &str) -> (String, String, Vec<(String, String)>) {
        match self {
            Self::CellIndex { optional: false } => ("usize".into(), format!("usize::from({call}.get())"), vec![]),
            Self::CellIndex { optional: true } => ("ffi::Option<usize>".into(), format!("ffi::Option::from({call}.get().map(usize::from))"), vec![]),
            Self::Scalar { name, borrowed } => (name.clone(), format!("{}{call}", if *borrowed { "*" } else { "" }), vec![]),
            Self::Record { name, fields } => {
                let declarations = fields.iter().map(|(field, ty)| format!("    pub {}: {ty},", escaped(field))).collect::<Vec<_>>().join("\n");
                let values = fields.iter().map(|(field, _)| format!("{}: record_.{}", escaped(field), raw(field))).collect::<Vec<_>>().join(", ");
                let definition = record_definition(name, &declarations);
                (name.clone(), format!("{{ let record_ = {call}; {name} {{ {values} }} }}"), vec![(name.clone(), definition)])
            }
            Self::OptionalRecord { name, fields } => {
                let mut definitions = Vec::new();
                let mut declarations = Vec::new();
                let mut values = Vec::new();
                for (key, field) in fields {
                    let access = format!("value_.{}", raw(key));
                    let access = if matches!(field, Self::Record { .. }) { format!("&{access}") } else { access };
                    let (ty, value, nested) = field.lower(&access);
                    let key = escaped(key);
                    declarations.push(format!("    pub {key}: {ty},"));
                    values.push(format!("{key}: {value}"));
                    definitions.extend(nested);
                }
                definitions.push((name.clone(), record_definition(name, &declarations.join("\n"))));
                let fields = values.join(", ");
                (format!("ffi::Option<{name}>"), format!("ffi::Option::from({call}.map(|value_| {name} {{ {fields} }}))"), definitions)
            }
        }
    }
}

fn record_definition(name: &str, declarations: &str) -> String {
    format!("\n#[ffi]\n#[derive(Clone, Copy)]\npub struct {name} {{\n{declarations}\n}}\n")
}

fn permitted_field(classifier: &Classifier<'_>, canonical: &str, public: &str, key: &str) -> bool {
    let path = format!("{public}::{key}");
    !classifier.excludes(&format!("{canonical}::{key}")) && !classifier.excludes(&path)
        && !classifier.implementations().path_from_root(&path).is_some_and(|p| classifier.excludes(&p))
}

fn unique_fields<T>(fields: &[(String, T)]) -> bool {
    fields.iter().map(|(key, _)| escaped(key)).collect::<BTreeSet<_>>().len() == fields.len()
}

pub fn infer(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let facts = classifier.implementations();
    if facts.event_sources.is_empty() { return; }
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    let excluded = |path: &str| decided.contains(path) || classifier.excludes(path);
    let mut candidates: BTreeMap<String, Vec<Reader>> = BTreeMap::new();
    for (event, sources) in &facts.event_sources {
        let mut available = sources.keys().filter(|p| !excluded(p));
        let Some(producer) = available.next() else { continue };
        if available.next().is_some() || !facts.always_copy(event) || excluded(event) || classifier.mapping(event).is_some() { continue; }
        let Some(def) = facts.enum_def(event) else { continue };
        let group = free_name(producer, true);
        let scope = scoped::scope_name(&group);
        if def.generic || excluded(&def.public) || classifier.claims_type_name(&scope) || classifier.claims_type_name(&format!("{scope}Callback"))
            || functions.iter().any(|f| f.path != *producer && free_name(&f.path, true) == group) { continue; }
        let mut owned_variants: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut shared_variants: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut walks = walk::Inputs::default();
        for v in &def.variants {
            let VariantFields::Tuple(fields) = &v.fields else { continue };
            let [field] = fields.as_slice() else { continue };
            if !v.constructible || excluded(&format!("{event}::{}", v.name)) || excluded(&format!("{}::{}", def.public, v.name)) { continue; }
            let (payload, variants) = match field {
                Type::ResolvedPath(path) if facts.always_copy(&renderer.path(path)) => (path, &mut owned_variants),
                Type::BorrowedRef { is_mutable: false, type_, .. } => {
                    let Type::ResolvedPath(path) = &**type_ else { continue };
                    if !plain_args(path).is_some_and(|args| args.iter().all(|arg| matches!(arg, GenericArg::Lifetime(_)))) { continue; }
                    (path, &mut shared_variants)
                }
                _ => continue,
            };
            let owner = renderer.path(payload);
            if !excluded(&owner) && classifier.mapping(&owner).is_none() {
                let pattern = format!("{}::{}(view_)", rust_path(&def.public), raw(&v.name));
                if let [lt] = def.call_lifetimes.as_slice()
                    && let Type::BorrowedRef { lifetime: Some(borrow), is_mutable: false, .. } = field && borrow == lt {
                    walks.record(payload, lt, &pattern, classifier, renderer);
                }
                variants.entry(owner).or_default().push(pattern);
            }
        }
        for f in functions {
            if f.owner.is_none() && !excluded(&f.path) && def.call_lifetimes.len() == 1
                && let Some((key, visitor)) = walk::infer(f, classifier, renderer, event)
                && let Some(inputs) = walks.resolve(&key)
                && classifier.classify(f).class == Class::Decision {
                candidates.entry(f.path.clone()).or_default().push(Reader::Walk {
                    producer: producer.clone(), inputs, visitor, event: def.public.clone(),
                });
            }
            let Some(owner) = &f.owner else { continue };
            if owner != event && !owned_variants.contains_key(owner) && !shared_variants.contains_key(owner) { continue; }
            if !f.scoped_receiver || !matches!(f.receiver, Receiver::Value | Receiver::Shared) || !f.params.is_empty()
                || f.has_other_bounds || !f.generics.is_empty() || !f.consts.is_empty() || f.header.is_async || f.header.is_unsafe
                || f.deprecated || f.deref_owner.is_some() || excluded(&f.path) || excluded(&format!("{owner}::{}", f.name))
                || classifier.classify(f).class != Class::Decision { continue; }
            let Some(output) = f.output.as_ref().and_then(|t| Output::from_type(t, classifier, renderer)) else { continue };
            let mut patterns = Vec::new();
            if owner != event {
                if let Some(owned) = owned_variants.get(owner) { patterns.push(owned.join(" | ")); }
                if f.receiver == Receiver::Shared && matches!(output, Output::Scalar { borrowed: false, .. })
                    && let Some(shared) = shared_variants.get(owner) {
                    patterns.push(shared.join(" | "));
                }
                if patterns.is_empty() { continue; }
            }
            candidates.entry(f.path.clone()).or_default().push(Reader::Query { producer: producer.clone(), patterns, output });
        }
    }
    let mut routes: BTreeMap<_, _> = candidates.into_iter().filter_map(|(path, mut choices)|
        (choices.len() == 1).then(|| (path, choices.pop().unwrap()))).collect();
    let used: BTreeSet<_> = routes.values().filter_map(|reader| match reader {
        Reader::Query { producer, .. } | Reader::Walk { producer, .. } => Some(producer.clone()), Reader::Source => None,
    }).collect();
    for f in functions.iter().filter(|f| used.contains(&f.path)) {
        routes.insert(f.path.clone(), Reader::Source);
    }
    classifier.observations = routes;
}

fn free_member(path: &str, name: String, source: String, requirements: ConversionRequirements, tuples: Vec<(String, String)>) -> Member {
    Member { place: Place::Free, owned_type: None, owned_inputs: BTreeMap::new(), requires_handle: false,
        name, rank: 30, path: path.to_owned(), source, mirrors: BTreeSet::new(), requirements, tuples }
}

fn factory(producer: &str) -> Member {
    let scope = scoped::Part::Observed { producer: producer.to_owned() };
    free_member(producer, free_name(producer, true), String::new(), ConversionRequirements { scope: Some(scope), ..Default::default() }, vec![])
}

pub(super) fn factories(members: &[&Member]) -> Vec<Member> {
    let sources: BTreeSet<_> = members.iter().filter_map(|m| m.requirements.event_source.as_deref()).collect();
    sources.into_iter().filter(|s| !members.iter().any(|m| m.path == *s)).map(factory).collect()
}

fn variant_result(inner: &str, arms: impl Iterator<Item = String>) -> (String, String) {
    let arms = arms.collect::<Vec<_>>().join(", ");
    (format!("ffi::Option<{inner}>"), format!("ffi::Option::from(match state_ {{ {arms}, _ => None }})"))
}

pub(super) fn member(f: &Function, reader: &Reader) -> Member {
    let (producer, (result, value), tuples, visitor) = match reader {
        Reader::Source => return factory(&f.path),
        Reader::Query { producer, patterns, output } => {
            let call = if patterns.is_empty() { "state_" } else { "view_" };
            let (ty, value, tuples) = output.lower(&format!("{call}.{}()", raw(&f.name)));
            let result = if patterns.is_empty() { (ty, value) } else {
                variant_result(&ty, patterns.iter().map(|pattern| format!("{pattern} => Some({value})")))
            };
            (producer, result, tuples, None)
        }
        Reader::Walk { producer, inputs, visitor, .. } => {
            let result = variant_result("usize", inputs.iter().map(|(pattern, field)| {
                let count = visitor.count(&f.path, field);
                format!("{pattern} => {count}")
            }));
            (producer, result, Vec::new(), Some((visitor, inputs.iter().any(|(_, input)| input.indexed()))))
        }
    };
    let group = free_name(producer, true);
    let name = free_name(&f.path, true);
    let variant = format!("Op{}", pascal(&name));
    let mut params = vec![format!("scope: {}", scoped::scope_name(&group))];
    let mut setup = Vec::new();
    let (fields, bindings, arg) = if let Some((visitor, indexed)) = visitor {
        params.push("hook: ffi::String".into());
        setup.push(visitor.select_hook());
        if indexed {
            params.push("index: usize".into());
            (vec!["usize".into(), "usize".into()], vec!["hook_".into(), "index".into()], "hook_, index, ")
        } else { (vec!["usize".into()], vec!["hook_".into()], "hook_, ") }
    } else { (vec![], vec![], "") };
    let part = scoped::Part::Operation { factory: group.clone(), variant: variant.clone(), fields, bindings, body: format!("Ok({value})"), result: result.clone() };
    let requirements = ConversionRequirements { scope: Some(part), event_source: Some(producer.clone()), ..Default::default() };
    setup.push("let mut answer_ = None;".into());
    setup.push(format!("scoped_{group}::SLOT.with(|slot| slot.call(std::ptr::null(), scope.id, scoped_{group}::Call::{variant}({arg}&mut answer_))).map_err(runtime::error)?;"));
    let mut source = wrapper(Place::Free, &f.path, &name, &params, &result, &[], &setup, "answer_.expect(\"completed event observation\")?", &requirements);
    if let Reader::Walk { visitor, inputs, .. } = reader {
        let hooks = visitor.hooks.join(", ");
        let fields: Vec<_> = inputs.iter().filter_map(|(_, input)| input.field()).collect();
        let field = match fields.as_slice() {
            [] => String::new(),
            [path] => format!(" Borrows the public field `{path}`."),
            _ => format!(" Selects from the public fields {} by event variant.", fields.iter().map(|p| format!("`{p}`")).collect::<Vec<_>>().join(", ")),
        };
        let indexed = if inputs.iter().any(|(_, input)| input.indexed()) { " Uses a zero-based index. An out-of-range index returns None." } else { "" };
        let absent = if inputs.iter().any(|(_, input)| input.optional()) { " An absent field returns None." } else { "" };
        source.insert_str(0, &format!("/// Counts calls to one visitor hook ({hooks}).{field}{indexed}{absent} A different event variant returns None.\n"));
    }
    free_member(&f.path, name, source, requirements, tuples)
}

pub(super) fn render(member: &Member, members: &[&Member], classifier: &Classifier<'_>) -> Result<(String, String), String> {
    let Some(scoped::Part::Observed { producer }) = &member.requirements.scope else { unreachable!() };
    let group = &member.name;
    let (types, arms) = scoped::dispatch(group, members, None, true)?;
    let scope = scoped::scope_name(group);
    let native = rust_path(producer);
    let sources = &classifier.implementations().event_sources;
    let flags = sources.values().find_map(|by_path| by_path.get(producer)).ok_or_else(|| format!("missing callback source {producer}"))?;
    let mut inputs = vec!["source: ffi::String".to_owned()];
    inputs.extend(flags.iter().map(|flag| format!("{flag}: bool")));
    inputs.push(format!("callback: {scope}Callback"));
    let forwarded = std::iter::once("source.as_str()").chain(flags.iter().map(String::as_str)).collect::<Vec<_>>().join(", ");
    let call = format!("{native}({forwarded}, |event_, state_| {{
            if failure_.is_none() {{
                failure_ = scoped_{group}::SLOT.with(|slot| slot.enter(std::ptr::null(), |request| match request {{{arms}
                }}, |id| callback.call({scope} {{ id }}, ffi::String::from_string(event_.to_owned())))).err();
            }}
        }});");
    let visitors: BTreeMap<_, _> = members.iter().filter_map(|m| match classifier.observations.get(&m.path) {
        Some(Reader::Walk { producer: source, visitor, event, .. }) if source == producer =>
            Some((&visitor.public, (visitor, event))),
        _ => None,
    }).collect();
    let mut setup = Vec::new();
    if !visitors.is_empty() {
        setup.push("struct WalkCounter<const HOOK: usize>(usize);".into());
        setup.extend(visitors.values().map(|(visitor, event)| visitor.implementations(event)));
    }
    setup.extend(["let mut failure_ = None;".into(), call, "if let Some(error) = failure_ { return Err(runtime::error(error)); }".into()]);
    let source = wrapper(Place::Free, producer, group, &inputs, "()", &[], &setup, "()", &member.requirements);
    Ok((types, source))
}
