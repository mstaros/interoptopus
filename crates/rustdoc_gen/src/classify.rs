//! Sorts each surface function into automatic, needs-a-decision or excluded (design sections
//! "Classification (v1)" and "Type map"). The engine knows only std types: everything else comes
//! from the manifest's type map, and generic bounds are matched against it and against the trait
//! implementations rustdoc reports.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use rustdoc_types::{
    AssocItemConstraintKind, Attribute, Crate, Enum, GenericArg, GenericArgs, GenericBound, GenericParamDefKind, Id, Impl, Item, ItemEnum,
    ItemKind, Path, Struct, StructKind, Term, TraitBoundModifier, Type, Union, VariantKind, WherePredicate,
};
use serde::{Deserialize, Serialize};

use crate::render::{Renderer, type_args};
use crate::surface::{self, Function, Receiver};

/// How a mapped Rust type crosses the boundary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mapping {
    /// UTF-8 text.
    String,
    /// Bytes.
    Bytes,
    /// A filesystem path, converted by the runtime's `path` and `path_out`.
    Path,
    /// The runtime handle, held by the hand-written runtime.
    Handle,
    /// A persistent owned Rust value exposed as an independent opaque FFI service.
    Owned,
    /// A named non-generic type alias to Arc<T>, retained as an opaque shared service.
    /// Each wrapper owns exactly one Arc strong reference; cloning is an explicit operation.
    Shared,
    /// A type the runtime converts with the two functions the mapping names.
    Custom(Custom),
    /// A type that crosses as its key and is rebuilt from a handle on every call.
    Keyed(Keyed),
}

impl Mapping {
    /// Whether values of the type cross as data (text, bytes, a path or a custom value) rather than
    /// as a handle.
    #[must_use]
    pub const fn is_data(&self) -> bool {
        !matches!(self, Self::Handle | Self::Owned | Self::Shared | Self::Keyed(_))
    }
}

/// A mapping whose conversions the runtime provides.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Custom {
    /// How the value crosses the boundary.
    pub ffi: Carrier,
    /// The runtime function that turns a reference to the FFI value into the Rust value, or
    /// fails with the runtime error.
    pub into_rust: String,
    /// The runtime function that turns a reference to the Rust value into the FFI value.
    pub into_ffi: String,
}

/// A type that crosses as its key: every call rebuilds it from the handle `handle` names and the
/// key (see the design doc's Handles section). Without a key the type is keyless: there is one per
/// handle, rebuilt from the handle alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keyed {
    /// The handle type `{handle}` refers to; it must be mapped as `handle`.
    pub handle: String,
    /// The key's type: a primitive, or a type with a mapping that is neither a handle nor keyed;
    /// absent for a keyless type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Rust expression rebuilding the value from `{handle}`, a reference to the handle, and `{key}`
    /// (`{handle}` alone for a keyless type).
    pub rebuild: String,
    /// Whether `rebuild` returns a `Result`.
    #[serde(default)]
    pub fallible: bool,
    /// Rust expression producing the key from `{value}`, which it names exactly once: `{value}`
    /// stands for the expression producing the value, often the wrapped call itself. Absent for a
    /// keyless type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_of: Option<String>,
    /// The type's path as the type map writes it; set when the type map is resolved.
    #[serde(skip)]
    pub name: String,
}

/// The placeholders of a keyed payload: the handle reference, the key and the value.
pub const HANDLE_PLACEHOLDER: &str = "{handle}";
/// See [`HANDLE_PLACEHOLDER`].
pub const KEY_PLACEHOLDER: &str = "{key}";
/// See [`HANDLE_PLACEHOLDER`].
pub const VALUE_PLACEHOLDER: &str = "{value}";

/// The FFI form of a custom mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Carrier {
    /// Text: `ffi::String`.
    String,
    /// Bytes: `ffi::Slice<u8>` in, `ffi::Vec<u8>` out.
    Bytes,
    /// A number: `u32` both ways.
    U32,
}

/// How a generic parameter is satisfied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conversion {
    /// The mapping of the value passed.
    pub mapping: Mapping,
    /// Whether a reference is passed rather than an owned value.
    pub borrowed: bool,
}

/// The std types the engine maps itself; the manifest's type map extends and overrides them.
const STD_TYPES: [(&str, Mapping); 3] =
    [("alloc::string::String", Mapping::String), ("std::path::Path", Mapping::Path), ("std::path::PathBuf", Mapping::Path)];

/// The standard library's wall-clock instant.
pub const SYSTEM_TIME: &str = "std::time::SystemTime";

/// Primitive integers with a lossless FFI carrier.
#[must_use]
pub fn ffi_integer(name: &str) -> bool {
    matches!(name, "u8" | "u16" | "u32" | "u64" | "usize" | "i8" | "i16" | "i32" | "i64" | "isize")
}
/// The lossless primitive output carrier of a nonzero integer. Inputs are deliberately
/// not inferred: a foreign integer can be zero and must be validated explicitly.
#[must_use]
pub fn nonzero_primitive(canonical: &str) -> Option<&'static str> {
    match canonical {
        "core::num::nonzero::NonZeroU8" => Some("u8"),
        "core::num::nonzero::NonZeroU16" => Some("u16"),
        "core::num::nonzero::NonZeroU32" => Some("u32"),
        "core::num::nonzero::NonZeroU64" => Some("u64"),
        "core::num::nonzero::NonZeroUsize" => Some("usize"),
        "core::num::nonzero::NonZeroI8" => Some("i8"),
        "core::num::nonzero::NonZeroI16" => Some("i16"),
        "core::num::nonzero::NonZeroI32" => Some("i32"),
        "core::num::nonzero::NonZeroI64" => Some("i64"),
        "core::num::nonzero::NonZeroIsize" => Some("isize"),
        _ => None,
    }
}
/// Primitives that cross the boundary unchanged.
const PRIMITIVES: [&str; 13] = ["bool", "u8", "u16", "u32", "u64", "usize", "i8", "i16", "i32", "i64", "isize", "f32", "f64"];

/// Traits satisfied by any value convertible to their type argument; the first two take a
/// reference.
const CONVERTING: [&str; 4] = ["core::convert::AsRef", "core::borrow::Borrow", INTO, TRY_INTO];
/// `Into` and `TryInto`, which a borrowed target can satisfy with `&str` or `&[u8]`.
const INTO: &str = "core::convert::Into";
/// See [`INTO`].
const TRY_INTO: &str = "core::convert::TryInto";

/// The iterator trait: an `impl Iterator` result decided `collect` is collected into a `Vec`, and
/// the other results implementing it wait for a cursor template.
const ITERATOR: &str = "core::iter::traits::iterator::Iterator";
/// `IntoIterator`, whose parameters cross as slices of their items.
const INTO_ITERATOR: &str = "core::iter::traits::collect::IntoIterator";
const DEREF: &str = "core::ops::deref::Deref";

/// `Display`: a type mapped to `string` crosses out as its display text.
pub const DISPLAY: &str = "core::fmt::Display";
/// `FromStr`: a type mapped to `string` crosses in by parsing.
pub const FROM_STR: &str = "core::str::traits::FromStr";
/// `TryFrom<&str>`: a type mapped to `string` crosses in through `TryFrom`.
pub const TRY_FROM_STR: &str = "core::convert::TryFrom<&str>";
/// `AsRef<[u8]>`: a type mapped to `bytes` crosses out as a byte view.
pub const AS_REF_BYTES: &str = "core::convert::AsRef<[u8]>";
/// `From<&[u8]>`: a type mapped to `bytes` crosses in from a byte slice.
pub const FROM_BYTES: &str = "core::convert::From<&[u8]>";
/// `From<Vec<u8>>`: a type mapped to `bytes` crosses in from owned bytes.
pub const FROM_BYTE_VEC: &str = "core::convert::From<alloc::vec::Vec<u8>>";

/// The class of a surface function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// Generated without a decision.
    Automatic,
    /// Needs a manifest decision.
    Decision,
    /// Left out by rule.
    Excluded,
}

/// Why a function is not automatic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// The item is deprecated.
    Deprecated,
    /// The item is under a configured excluded path.
    ExcludedPath,
    /// The receiver is not a runtime handle.
    Receiver,
    /// `&mut self` on a keyed handle loses its changes, unless decided `rebuilt`.
    MutHandle,
    /// A by-value method of a keyed type that returns the type: its key cannot carry the change.
    Builder,
    /// A type is not in the type map.
    Unmapped,
    /// A borrowed type that cannot be copied across.
    Borrowed,
    /// A generic parameter or result without a conversion.
    Generic,
    /// A result implementing `Iterator`; a `collect` decision collects an `impl Iterator`.
    Iterator,
    /// A callback parameter.
    Callback,
    /// A cancellation flag.
    Cancellation,
    /// A reader or writer.
    Io,
    /// A construct the engine does not support, such as `async` or raw pointers.
    Unsupported,
    /// The classifier passes the item, but the emitter does not generate it yet.
    Lowering,
    /// Another generated member takes the item's member name; deciding one of the two `exclude`
    /// settles it.
    NameClash,
}

impl Category {
    /// The `snake_case` name used in the manifest.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Deprecated => "deprecated",
            Self::ExcludedPath => "excluded_path",
            Self::Receiver => "receiver",
            Self::MutHandle => "mut_handle",
            Self::Builder => "builder",
            Self::Unmapped => "unmapped",
            Self::Borrowed => "borrowed",
            Self::Generic => "generic",
            Self::Iterator => "iterator",
            Self::Callback => "callback",
            Self::Cancellation => "cancellation",
            Self::Io => "io",
            Self::Unsupported => "unsupported",
            Self::Lowering => "lowering",
            Self::NameClash => "name_clash",
        }
    }
}

/// The category and detail that keep a function from being automatic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reason {
    /// What kind of obstacle this is.
    pub category: Category,
    /// The offending type, parameter or rule.
    pub detail: String,
    /// The canonical path of the type the obstacle is about, when it is one; proposals start
    /// from it.
    pub ty: Option<String>,
}

impl Reason {
    fn new(category: Category, detail: impl Into<String>) -> Self {
        Self { category, detail: detail.into(), ty: None }
    }

    /// An item the emitter does not generate, with the emitter's reason.
    #[must_use]
    pub fn lowering(detail: impl Into<String>) -> Self {
        Self::new(Category::Lowering, detail)
    }

    /// An item whose member name another generated member takes.
    #[must_use]
    pub fn name_clash(detail: impl Into<String>) -> Self {
        Self::new(Category::NameClash, detail)
    }

    fn about(self, ty: Option<&str>) -> Self {
        Self { ty: ty.map(str::to_owned), ..self }
    }

    fn in_parameter(self, name: &str) -> Self {
        Self { detail: format!("parameter `{name}`: {}", self.detail), ..self }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.category.name(), self.detail)
    }
}

/// The classification of one function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// The class.
    pub class: Class,
    /// Why the function is not automatic: every blocker, the receiver first, then the parameters
    /// in order, then the result.
    pub reasons: Vec<Reason>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Position {
    Input,
    Output,
}

/// A public enum that can cross as an `#[ffi]` mirror (the enum kind in `facade.rs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumDef {
    /// Its public path in its own crate, such as `demo_object::Kind`.
    pub public: String,
    /// Its variants, in declaration order.
    pub variants: Vec<VariantDef>,
    /// Declared lifetimes in order when they are the enum's only parameters and have no bounds.
    pub call_lifetimes: Vec<String>,
    /// Whether another crate must match it with a wildcard arm: it is `#[non_exhaustive]` or
    /// hides variants.
    pub open: bool,
    /// Whether it has type or const parameters.
    pub generic: bool,
}

impl EnumDef {
    fn fieldless_input(&self) -> bool {
        !self.generic && !self.open && self.variants.iter().all(|v| v.constructible && v.fields.is_empty())
    }
}

/// One variant of an enum.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariantDef {
    /// The variant's name.
    pub name: String,
    /// The evaluated discriminant, when the source writes one.
    pub discriminant: Option<String>,
    /// Its fields. Payload types name items by canonical path under an id no renderer knows, so
    /// any crate's renderer reads them.
    pub fields: VariantFields,
    /// Whether another crate may construct it: `#[non_exhaustive]` on a variant forbids it.
    pub constructible: bool,
}

/// The fields of a variant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VariantFields {
    /// `A`.
    Unit,
    /// `A(..)`, possibly empty.
    Tuple(Vec<Type>),
    /// `A { .. }`, possibly empty.
    Named(Vec<(String, Type)>),
    /// Fields hidden from the documentation.
    Hidden,
}

impl VariantFields {
    /// The payload types, in declaration order.
    #[must_use]
    pub fn types(&self) -> Vec<&Type> {
        match self {
            Self::Unit | Self::Hidden => Vec::new(),
            Self::Tuple(types) => types.iter().collect(),
            Self::Named(fields) => fields.iter().map(|(_, ty)| ty).collect(),
        }
    }

    /// Whether the variant carries no data.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Unit => true,
            Self::Tuple(types) => types.is_empty(),
            Self::Named(fields) => fields.is_empty(),
            Self::Hidden => false,
        }
    }
}

/// A public struct whose named fields are all public, which can cross as an `#[ffi]` mirror (the
/// record kind in `facade.rs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructDef {
    /// Its public path in its own crate, such as `demo::create::Options`.
    pub public: String,
    /// Its fields in declaration order, typed like `VariantDef::fields`.
    pub fields: Vec<(String, Type)>,
    /// Whether it declares a lifetime.
    pub borrows: bool,
    /// One unconstrained lifetime shared by its reference fields, with optional scalar fields.
    pub call_lifetime: Option<String>,
    /// Name of the sole type parameter when it has no bounds or where clauses.
    pub sole_type_parameter: Option<String>,
    /// Whether another crate may build it with a struct literal: it is not `#[non_exhaustive]`.
    pub constructible: bool,
    /// Whether it has type or const parameters.
    pub generic: bool,
}

/// The detail for an enum or struct without a mirror name.
const UNNAMED: &str = "not nameable through the root crate, or another type claims its mirror name";

/// An id no renderer knows: a path under it renders as its written, canonical text.
pub const UNKNOWN_ID: Id = Id(u32::MAX);

/// A type alias: its type parameters with their defaults, and the type it stands for, written
/// like `StructDef::fields`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Alias {
    params: Vec<(String, Option<Type>)>,
    target: Type,
    /// A named shared handle cannot have type, const or lifetime parameters.
    generic: bool,
}

/// The canonical paths of std's `io::Result`.
const IO_RESULT: [&str; 2] = ["core::io::error::Result", "std::io::error::Result"];
/// The standard reader implemented by a shared byte slice.
const READ: &str = "std::io::Read";

/// A direct `TryFrom<&Source>` for a concrete opaque target.
#[derive(Debug)]
struct BorrowedParser {
    target_public: String,
    source_public: Option<String>,
    error: String,
}

#[derive(Debug)]
pub struct ObservationFields {
    pub public: String,
    pub lifetimes: Vec<String>,
    pub fields: Vec<(String, Type)>,
}

/// Trait implementations listed in rustdoc JSON, plus the type facts proposals need.
///
/// Each trait keeps its implementing types as the renderer writes them. Blanket and negative
/// implementations are left out.
#[derive(Debug, Default)]
pub struct Implementations {
    /// Concrete nominal values with an explicit, unconditional standard conversion into usize.
    pub(crate) usize_sources: BTreeSet<String>,
    /// Public fields that may be read while a callback owns a shared borrow of a non-packed record.
    pub(crate) observation_fields: BTreeMap<String, ObservationFields>,
    /// Public synchronous event sources, keyed by the enum they lend to the callback.
    pub(crate) event_sources: crate::facade::observed::Sources,
    /// Defaulted visitor traits and their hooks taking a callback's event by value.
    pub(crate) event_visitors: crate::facade::observed::walk::Visitors,
    by_trait: BTreeMap<String, BTreeSet<String>>,
    /// Trait references with their arguments, such as `core::convert::AsRef<[u8]>`.
    by_reference: BTreeMap<String, BTreeSet<String>>,
    /// The declared Item of a named iterator implemented for every lifetime of its source.
    borrowed_iterator_items: BTreeMap<String, Type>,
    /// The Item and obligations for Iterator on Reader<'a, R>, independent of R.
    bounded_iterator_items: BTreeMap<String, (Type, Vec<String>)>,
    /// Direct trait implementations on concrete values, including `Copy` valid for every lifetime of an enum.
    unconditional_traits: BTreeMap<String, BTreeSet<String>>,
    /// Scalar readers on lifetime-parameterized structs and exclusive readers on dependency platforms.
    platform_readers: BTreeMap<String, Vec<Function>>,
    /// Unconditional, explicit implementations on the unsized `[u8]` type.
    byte_slice_traits: BTreeSet<String>,
    /// Concrete value types with a direct, unconditional standard `Clone` implementation.
    cloneable_types: BTreeSet<String>,
    /// The sole public Vec field on a concrete, non-packed struct, including structs with private state.
    recorder_vectors: BTreeMap<String, (String, Type)>,
    /// Concrete nominal values with an unconditional standard `Default` implementation.
    default_types: BTreeSet<String>,
    /// Opaque source values and their concrete `From` destinations, with public Rust paths.
    from_opaque: BTreeMap<String, BTreeMap<String, Option<String>>>,
    /// Concrete destinations of unconditional From<Infallible> implementations.
    pub(crate) from_infallible: BTreeSet<String>,
    /// Sources that can borrow any incoming byte slice through a direct From implementation.
    borrowed_byte_views: BTreeSet<String>,
    /// Opaque targets and their unconditional parsers, indexed by the borrowed source.
    borrowed_parsers: BTreeMap<String, BTreeMap<String, BorrowedParser>>,
    /// The associated error in a direct `TryFrom<&'a str> for &'a T` for every lifetime.
    pub(crate) borrowed_text_errors: BTreeMap<String, BTreeSet<String>>,
    /// The associated error in a direct `TryFrom<&'a [u8]> for &'a T` for every lifetime.
    borrowed_byte_errors: BTreeMap<String, BTreeSet<String>>,
    /// `Deref` targets by implementing type.
    deref_targets: BTreeMap<String, String>,
    /// Concrete types whose unconditional Deref target is a standard Vec.
    vector_derefs: BTreeSet<String>,
    /// Public path for each unconditional full-range slice index, with the element's type-argument position when known.
    pub(crate) full_slice_indexes: BTreeMap<String, (String, Option<usize>)>,
    /// Concrete services implementing unconditional Deref, indexed by the exact target type.
    deref_sources: BTreeMap<String, BTreeSet<String>>,
    /// Unconditional derefs to the wrapper's sole type argument, with inherent names that shadow its readers.
    argument_derefs: BTreeMap<String, Option<BTreeSet<String>>>,
    /// The concrete primitive `Flags::Bits` type of a bitflags implementation.
    flag_bits: BTreeMap<String, String>,
    /// Types declared with generic parameters, and whether any of those are lifetimes.
    generic_types: BTreeMap<String, bool>,
    /// Nominal types without generic parameters and their public paths in the defining crate, when reachable.
    concrete_types: BTreeMap<String, Option<String>>,
    /// The crates whose rustdoc JSON was added, so their trait implementations are known.
    crates: BTreeSet<String>,
    /// Public enums by canonical path.
    enums: BTreeMap<String, EnumDef>,
    /// Public structs whose named fields are all public, by canonical path.
    structs: BTreeMap<String, StructDef>,
    /// All public inherent methods, including names that shadow a deref target's methods.
    pub(crate) dependency_inherent: BTreeMap<String, Vec<Function>>,
    /// Concrete dependency records with fields that can be borrowed, and their public paths.
    field_records: BTreeMap<String, (String, BTreeSet<String>)>,
    /// Readable fields on single-parameter record definitions, including records outside the root's re-exports.
    generic_field_records: BTreeMap<String, BTreeSet<String>>,
    /// Candidate service representations and their public Rust paths.
    services: BTreeMap<String, (Mapping, String)>,
    /// Documented types that are `Send + Sync + 'static` when all their type arguments are.
    shareable_types: BTreeMap<String, usize>,
    /// The root crate's name.
    root: Option<String>,
    /// For each crate, the crates it re-exports as modules, with the shortest path in the
    /// re-exporting crate: `pub use demo_hash as hash`, or a glob such as `pub use demo_diff::*`.
    reexports: BTreeMap<String, BTreeMap<String, String>>,
    /// The public path through the root crate of each crate it reaches through re-exports.
    crate_paths: BTreeMap<String, String>,
    /// Mirror names by canonical path; types whose name another type also claims have none.
    mirrors: BTreeMap<String, String>,
    /// Type aliases by canonical path.
    aliases: BTreeMap<String, Alias>,
}

impl Implementations {
    /// Adds the trait implementations, lifetime-generic types, public enums and structs, and the
    /// crates re-exported as modules that one crate's JSON lists.
    pub fn add(&mut self, krate: &Crate) {
        let renderer = Renderer::new(krate);
        let public_paths = surface::public_paths(krate);
        crate::facade::observed::record(krate, &renderer, &public_paths, self);
        let mut type_paths = public_paths.clone();
        for item in krate.index.values().filter(|item| matches!(item.visibility, rustdoc_types::Visibility::Public)) {
            match &item.inner {
                ItemEnum::StructField(ty) => external_type_paths(krate, ty, &mut type_paths),
                ItemEnum::Function(f) => {
                    for ty in f.sig.inputs.iter().map(|(_, ty)| ty).chain(&f.sig.output) {
                        external_type_paths(krate, ty, &mut type_paths);
                    }
                }
                _ => {}
            }
        }
        let name = krate.index.get(&krate.root).and_then(|root| root.name.clone()).unwrap_or_default();
        self.crates.insert(name.clone());
        for (id, public) in &public_paths {
            if let Some(summary) = krate.paths.get(id)
                && let [target] = summary.path.as_slice()
                && summary.crate_id != 0
                && summary.kind == ItemKind::Module
            {
                let entry = self.reexports.entry(name.clone()).or_default().entry(target.clone()).or_insert_with(|| public.clone());
                if (public.len(), public) < (entry.len(), &*entry) {
                    entry.clone_from(public);
                }
            }
        }
        for item in krate.index.values() {
            let local = krate.paths.get(&item.id).filter(|summary| summary.crate_id == 0).zip(public_paths.get(&item.id));
            match (&item.inner, local) {
                (ItemEnum::Enum(enumeration), Some((summary, public))) => {
                    let canonical = summary.path.join("::");
                    self.enums.insert(canonical.clone(), enum_def(krate, &renderer, item, enumeration, public));
                    if enumeration.generics.params.is_empty() && item.deprecation.is_none() {
                        self.add_dependency_methods(krate, &renderer, &enumeration.impls, canonical, public);
                    }
                }
                (ItemEnum::Struct(structure), Some((summary, public))) => {
                    self.add_struct(krate, &renderer, item, structure, summary.path.join("::"), public);
                }
                (ItemEnum::TypeAlias(alias), Some((summary, public))) => {
                    if alias.generics.params.is_empty() {
                        self.services.insert(summary.path.join("::"), (Mapping::Shared, public.clone()));
                    }
                    let params = alias
                        .generics
                        .params
                        .iter()
                        .filter_map(|param| match &param.kind {
                            GenericParamDefKind::Type { default, .. } => Some((param.name.clone(), default.as_ref().map(|ty| portable(ty, &renderer)))),
                            _ => None,
                        })
                        .collect();
                    self.aliases.insert(summary.path.join("::"), Alias { params, target: portable(&alias.type_, &renderer), generic: !alias.generics.params.is_empty() });
                }
                _ => {}
            }
            match &item.inner {
                ItemEnum::Impl(implementation) => {
                    self.implementation(krate, &renderer, implementation);
                    if item.deprecation.is_none() && let Some((owner, element)) = full_slice_index(krate, &renderer, implementation)
                        && let Some(public) = public_paths.get(&owner.id) {
                        self.full_slice_indexes.insert(renderer.path(owner), (public.clone(), slice_element_parameter(owner, element)));
                    }
                    if let Some(source) = borrowed_byte_view(krate, &renderer, implementation) {
                        self.borrowed_byte_views.insert(source);
                    }
                    if let Some((carrier, target, error)) = borrowed_view_error(krate, &renderer, implementation) {
                        let errors = if carrier == Carrier::Bytes { &mut self.borrowed_byte_errors } else { &mut self.borrowed_text_errors };
                        errors.entry(target).or_default().insert(error);
                    }
                    if let Some((target, source, parser)) = borrowed_parser(krate, &renderer, implementation, &type_paths) {
                        self.borrowed_parsers.entry(target).or_default().insert(source, parser);
                    }
                    if let Some((source, dest)) = from_opaque(krate, &renderer, implementation)
                        && public_paths.contains_key(&source.id)
                    {
                        let public = public_paths.get(&dest.id).cloned().or_else(|| external_root_type(krate, dest));
                        self.from_opaque.entry(renderer.path(source)).or_default().insert(renderer.path(dest), public);
                    }
                }
                ItemEnum::Struct(Struct { generics, impls, .. }) | ItemEnum::Enum(Enum { generics, impls, .. }) | ItemEnum::Union(Union { generics, impls, .. }) => {
                    let Some(summary) = krate.paths.get(&item.id) else { continue };
                    if !generics.params.is_empty() {
                        let borrows = generics.params.iter().any(|param| matches!(param.kind, GenericParamDefKind::Lifetime { .. }));
                        self.generic_types.insert(summary.path.join("::"), borrows);
                    } else if summary.crate_id == 0 {
                        self.concrete_types.insert(summary.path.join("::"), public_paths.get(&item.id).cloned());
                    }
                    if summary.crate_id == 0 && generics.params.iter().all(|p| matches!(p.kind, GenericParamDefKind::Type { .. }))
                        && thread_safe_definition(krate, &renderer, item.id, impls, generics.params.len())
                    {
                        self.shareable_types.insert(summary.path.join("::"), generics.params.len());
                    }
                }
                _ => {}
            }
        }
    }

    fn implementation(&mut self, krate: &Crate, renderer: &Renderer, implementation: &Impl) {
        let Some(trait_) = &implementation.trait_ else { return };
        if implementation.is_negative || matches!(implementation.for_, Type::Generic(_)) {
            return;
        }
        let implementer = renderer.ty(&implementation.for_);
        let trait_path = renderer.path(trait_);
        if let Some(source) = usize_source(implementation, trait_, &trait_path, renderer) {
            self.usize_sources.insert(source);
        }
        if trait_path == "core::convert::From" && !implementation.is_synthetic && implementation.blanket_impl.is_none()
            && implementation.generics.params.is_empty() && implementation.generics.where_predicates.is_empty()
            && let Some([GenericArg::Type(Type::ResolvedPath(source))]) = plain_args(trait_)
            && renderer.path(source) == "core::convert::Infallible" && matches!(plain_args(source), Some([]))
            && let Type::ResolvedPath(dest) = &implementation.for_ && matches!(plain_args(dest), Some([]))
        {
            self.from_infallible.insert(renderer.path(dest));
        }
        if !implementation.is_synthetic && implementation.blanket_impl.is_none()
            && implementation.generics.params.is_empty() && implementation.generics.where_predicates.is_empty()
            && matches!(plain_args(trait_), Some([]))
            && krate.paths.get(&trait_.id).is_some_and(|item| item.kind == ItemKind::Trait)
        {
            match &implementation.for_ {
                Type::Slice(element) if is_byte(element) => { self.byte_slice_traits.insert(trait_path.clone()); }
                Type::ResolvedPath(path) if matches!(plain_args(path), Some([]))
                    && krate.paths.get(&path.id).is_some_and(|item| matches!(item.kind, ItemKind::Struct | ItemKind::Enum | ItemKind::Union)) => {
                    self.unconditional_traits.entry(renderer.path(path)).or_default().insert(trait_path.clone());
                    match trait_path.as_str() {
                        "core::clone::Clone" => { self.cloneable_types.insert(renderer.path(path)); }
                        "core::default::Default" => { self.default_types.insert(renderer.path(path)); }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        // Trait rendering erases lifetimes. A specialized Copy impl cannot justify a move
        // of a value rebuilt with arbitrary call-local borrows.
        if trait_path == "core::marker::Copy" && !implementation.is_synthetic && implementation.blanket_impl.is_none()
            && let Type::ResolvedPath(path) = &implementation.for_
            && krate.index.get(&path.id).is_some_and(|item| matches!(item.inner, ItemEnum::Enum(_) | ItemEnum::Struct(_)))
            && plain_args(path).is_some_and(|args| !args.is_empty() && args.iter().all(|arg| matches!(arg, GenericArg::Lifetime(_))))
            && surface::general_receiver(krate, implementation, path)
        {
            self.unconditional_traits.entry(renderer.path(path)).or_default().insert(trait_path.clone());
        }
        let associated_type = |name: &str| {
            implementation.items.iter().filter_map(|id| krate.index.get(id)).find_map(|item| match &item.inner {
                ItemEnum::AssocType { type_: Some(ty), .. } if item.name.as_deref() == Some(name) => Some(ty),
                _ => None,
            })
        };
        if trait_path == ITERATOR && !implementation.is_synthetic && implementation.blanket_impl.is_none()
            && matches!(plain_args(trait_), Some([]))
            && let Type::ResolvedPath(source) = &implementation.for_
            && let Some(item) = associated_type("Item")
        {
            if plain_args(source).is_some_and(|args| !args.is_empty() && args.iter().all(|arg| matches!(arg, GenericArg::Lifetime(_))))
                && surface::general_receiver(krate, implementation, source) {
                self.borrowed_iterator_items.insert(renderer.path(source), portable(item, renderer));
            } else if let Some(bounds) = reader_iterator_bounds(krate, renderer, implementation, source) {
                self.bounded_iterator_items.insert(renderer.path(source), (portable(item, renderer), bounds));
            }
        }
        if trait_path == DEREF && let Some(target) = associated_type("Target") {
            self.deref_targets.insert(base(&implementer).to_owned(), renderer.ty(target));
            if !implementation.is_synthetic && implementation.blanket_impl.is_none()
                && implementation.generics.params.is_empty() && implementation.generics.where_predicates.is_empty()
                && matches!(plain_args(trait_), Some([]))
                && let (Type::ResolvedPath(source), Type::ResolvedPath(target)) = (&implementation.for_, target)
                && matches!(plain_args(source), Some([]))
            {
                if matches!(plain_args(target), Some([])) {
                    self.deref_sources.entry(renderer.path(target)).or_default().insert(renderer.path(source));
                } else if renderer.path(target) == "alloc::vec::Vec" && matches!(plain_args(target), Some([GenericArg::Type(_)])) {
                    self.vector_derefs.insert(renderer.path(source));
                }
            }
        }
        if trait_path == "bitflags::traits::Flags"
            && implementation.generics.params.is_empty()
            && let Some(Type::Primitive(bits)) = associated_type("Bits")
            && ffi_integer(bits)
        {
            self.flag_bits.insert(implementer.clone(), bits.clone());
        }
        self.by_reference.entry(renderer.ty(&Type::ResolvedPath(trait_.clone()))).or_default().insert(implementer.clone());
        self.by_trait.entry(trait_path).or_default().insert(implementer);
    }

    /// The types implementing a trait.
    pub fn implementers(&self, trait_path: &str) -> impl Iterator<Item = &str> {
        self.by_trait.get(trait_path).into_iter().flatten().map(String::as_str)
    }

    pub(crate) fn always_copy(&self, path: &str) -> bool {
        self.unconditional_traits.get(path).is_some_and(|traits| traits.contains("core::marker::Copy"))
    }

    /// Whether the type at `path`, with any generic arguments, implements the trait.
    #[must_use]
    pub fn implements(&self, path: &str, trait_path: &str) -> bool {
        self.implementers(trait_path).any(|implementer| base(implementer) == path)
    }

    /// Whether the type at `path`, or a borrow of it, implements a trait reference with its
    /// arguments, such as `core::convert::AsRef<[u8]>`.
    #[must_use]
    pub fn implements_reference(&self, path: &str, reference: &str) -> bool {
        self.by_reference.get(reference).into_iter().flatten().any(|implementer| base(implementer) == path)
    }

    /// Whether `implementer`, exactly as the renderer writes it (`&bstr::BStr` is not
    /// `bstr::BStr`), implements a trait reference with its arguments.
    #[must_use]
    pub fn implements_exactly(&self, implementer: &str, reference: &str) -> bool {
        self.by_reference.get(reference).is_some_and(|implementers| implementers.contains(implementer))
    }

    /// Whether the crate defining `path` was documented, so its trait implementations are known.
    #[must_use]
    pub fn documents(&self, path: &str) -> bool {
        path.split("::").next().is_some_and(|krate| self.crates.contains(krate))
    }

    /// The integer carrier and inherent accessor for a lossless scalar result.
    pub(crate) fn integer_output(&self, path: &str) -> Option<(&str, &'static str)> {
        if let Some(primitive) = nonzero_primitive(path) {
            return Some((primitive, "get"));
        }
        // The macro gives its public flags type an inherent bits() method. A handwritten
        // Flags implementation may expose only the trait method, inaccessible to the facade
        // when bitflags is a transitive dependency.
        let bits = self.flag_bits.get(path)?;
        self.implements_exactly(path, "bitflags::traits::PublicFlags").then_some((bits.as_str(), "bits"))
    }

    /// The `Deref` target of the type at `path`, as the renderer writes it.
    #[must_use]
    pub fn deref_target(&self, path: &str) -> Option<&str> {
        self.deref_targets.get(path).map(String::as_str)
    }

    /// Whether the type at `path` is declared with a lifetime parameter.
    #[must_use]
    pub fn has_lifetime(&self, path: &str) -> bool {
        self.generic_types.get(path) == Some(&true)
    }

    pub(crate) fn is_generic(&self, path: &str) -> bool {
        self.generic_types.contains_key(path)
    }

    pub(crate) fn is_concrete_value(&self, path: &str) -> bool {
        self.concrete_types.contains_key(path)
    }

    fn add_struct(&mut self, krate: &Crate, renderer: &Renderer, item: &Item, structure: &Struct, canonical: String, public: &str) {
        let dependency = canonical.split("::").next() != self.root.as_deref();
        if structure.generics.params.iter().all(|p| matches!(p.kind, GenericParamDefKind::Lifetime { .. })) && item.deprecation.is_none()
            && !item.attrs.iter().any(|attr| matches!(attr, Attribute::Repr(repr) if repr.packed.is_some()))
            && let StructKind::Plain { fields, .. } = &structure.kind
        {
            let readable: Vec<_> = fields.iter().filter_map(|id| krate.index.get(id))
                .filter(|field| field.visibility == rustdoc_types::Visibility::Public && field.deprecation.is_none())
                .filter_map(|field| match &field.inner {
                    ItemEnum::StructField(ty) => Some((field.name.clone()?, portable(ty, renderer))),
                    _ => None,
                }).collect();
            if !readable.is_empty() {
                let lifetimes = structure.generics.params.iter().map(|p| p.name.clone()).collect();
                self.observation_fields.insert(canonical.clone(), ObservationFields { public: public.to_owned(), lifetimes, fields: readable });
            }
            if structure.generics.params.is_empty() {
                let mut vectors = fields.iter().filter_map(|id| krate.index.get(id)).filter_map(|field| {
                    if field.deprecation.is_some() || field.visibility != rustdoc_types::Visibility::Public { return None; }
                    let ItemEnum::StructField(ty @ Type::ResolvedPath(path)) = &field.inner else { return None };
                    if renderer.path(path) != "alloc::vec::Vec" || !matches!(plain_args(path), Some([GenericArg::Type(_)])) { return None; }
                    Some((field.name.clone()?, portable(ty, renderer)))
                });
                if let Some(field) = vectors.next() && vectors.next().is_none() { self.recorder_vectors.insert(canonical.clone(), field); }
            }
        }
        if item.deprecation.is_none() && !structure.generics.params.is_empty()
            && structure.generics.params.iter().all(|p| matches!(p.kind, GenericParamDefKind::Lifetime { .. })) {
            let mut readers = surface::dependency_methods(krate, renderer, &structure.impls, &canonical, public);
            readers.retain(|m| m.dependency_method() && m.params.is_empty() && (match m.receiver {
                Receiver::Exclusive => dependency,
                Receiver::Shared => matches!(&m.output, Some(Type::Primitive(n)) if PRIMITIVES.contains(&n.as_str())),
                _ => false,
            }));
            for m in &mut readers { m.output = m.output.as_ref().map(|ty| portable(ty, renderer)); }
            if !readers.is_empty() { self.platform_readers.insert(canonical.clone(), readers); }
        }
        if structure.generics.params.len() == 1 {
            let entry = self.argument_derefs.entry(canonical.clone()).or_insert_with(|| Some(BTreeSet::new()));
            if item.deprecation.is_some() || !derefs_to_argument(krate, renderer, item.id, structure) {
                *entry = None;
            } else if let Some(names) = entry {
                for imp in structure.impls.iter().filter_map(|id| krate.index.get(id)) {
                    if let ItemEnum::Impl(imp) = &imp.inner && imp.trait_.is_none() {
                        names.extend(imp.items.iter().filter_map(|id| krate.index.get(id)?.name.as_deref()).map(pascal));
                    }
                }
            }
        }
        if let Some(def) = struct_def(krate, renderer, item, structure, public) {
            if item.deprecation.is_none() && (def.sole_type_parameter.is_some() || def.call_lifetime.is_some() || (dependency && structure.generics.params.is_empty()))
                && !item.attrs.iter().any(|attr| matches!(attr, Attribute::Repr(repr) if repr.packed.is_some()))
                && let StructKind::Plain { fields, .. } = &structure.kind
            {
                let readable = fields.iter().filter_map(|id| krate.index.get(id))
                    .filter(|field| field.deprecation.is_none()).filter_map(|field| field.name.clone()).collect();
                if structure.generics.params.is_empty() {
                    self.field_records.insert(canonical.clone(), (public.to_owned(), readable));
                } else {
                    self.generic_field_records.insert(canonical.clone(), readable);
                }
            }
            self.structs.insert(canonical.clone(), def);
        } else if structure.generics.params.is_empty() && has_hidden_state(krate, structure) {
            self.services.insert(canonical.clone(), (Mapping::Owned, public.to_owned()));
        }
        if item.deprecation.is_none() && structure.generics.params.is_empty()
            && (self.services.contains_key(&canonical) || (self.structs.contains_key(&canonical)
                && !item.attrs.iter().any(|attr| matches!(attr, Attribute::Repr(repr) if repr.packed.is_some()))))
        {
            self.add_dependency_methods(krate, renderer, &structure.impls, canonical, public);
        }
    }

    fn add_dependency_methods(&mut self, krate: &Crate, renderer: &Renderer, impls: &[Id], canonical: String, public: &str) {
        if canonical.split("::").next() == self.root.as_deref() { return; }
        let service = self.services.contains_key(&canonical);
        let mut methods = surface::dependency_methods(krate, renderer, impls, &canonical, public);
        if !service {
            methods.retain(|method| method.dependency_builder_candidate() || (method.dependency_method() && method.params.is_empty()));
        }
        for method in &mut methods {
            for (_, ty) in &mut method.params { *ty = portable(ty, renderer); }
            method.output = method.output.as_ref().map(|ty| portable(ty, renderer));
        }
        if service || !methods.is_empty() { self.dependency_inherent.insert(canonical, methods); }
    }

    /// Adds the root crate: what `add` collects, plus its name, through which other crates' types
    /// are named.
    pub fn add_root(&mut self, krate: &Crate) {
        self.root = krate.index.get(&krate.root).and_then(|root| root.name.clone());
        self.add(krate);
    }

    /// Resolves the paths through the root crate and names every mirror, once all crates are
    /// added; two types claiming one name both go without.
    pub fn finish(&mut self) {
        self.resolve_fields();
        self.crate_paths = self.crate_prefixes();
        self.services = std::mem::take(&mut self.services).into_iter().filter_map(|(canonical, (mapping, public))| {
            let public = self.path_from_root(&public)?;
            let eligible = match mapping {
                Mapping::Owned => self.shareable_types.get(&canonical) == Some(&0),
                Mapping::Shared => self.shared_pointee(&canonical).is_some_and(|pointee| self.shareable(&pointee)),
                _ => false,
            };
            eligible.then_some((canonical, (mapping, public)))
        }).collect();
        self.field_records = std::mem::take(&mut self.field_records).into_iter().filter_map(|(canonical, (public, fields))| {
            if canonical.split("::").next() == self.root.as_deref() || self.shareable_types.get(&canonical) != Some(&0) || fields.is_empty() { return None; }
            Some((canonical, (self.path_from_root(&public)?, fields)))
        }).collect();
        let mut inherent = std::mem::take(&mut self.dependency_inherent);
        inherent.retain(|canonical, methods| {
            if canonical.split("::").next() == self.root.as_deref() { return false; }
            let public = self.services.get(canonical).and_then(|(mapping, public)| (mapping == &Mapping::Owned).then(|| public.clone()))
                .or_else(|| self.nameable(canonical));
            let Some(public) = public else { return false };
            for method in methods {
                method.path = format!("{public}::{}", method.name);
                method.owner_public = Some(public.clone());
            }
            true
        });
        self.dependency_inherent = inherent;
        let mut claims: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for canonical in self.enums.keys().chain(self.structs.keys()) {
            if let Some(name) = self.nameable(canonical).as_deref().and_then(mirror_name) {
                claims.entry(name).or_default().push(canonical.clone());
            }
        }
        self.mirrors = claims.into_iter().filter_map(|(name, owners)| match owners.as_slice() {
            [owner] => Some((owner.clone(), name)),
            _ => None,
        }).collect();
    }

    /// `ty` with every type alias replaced by the type it stands for, its arguments or their
    /// defaults substituted: the aliases of the documented crates, and std's `io::Result`.
    #[must_use]
    pub fn resolve(&self, ty: &Type, renderer: &Renderer) -> Type {
        match ty {
            Type::ResolvedPath(path) => {
                let path = map_args(path, &|arg| self.resolve(arg, renderer));
                let canonical = renderer.path(&path);
                let Some(alias) = self.aliases.get(&canonical).cloned().or_else(|| io_result(&canonical)) else {
                    return Type::ResolvedPath(path);
                };
                let args = type_args(&path);
                let bindings = alias
                    .params
                    .iter()
                    .enumerate()
                    .filter_map(|(index, (name, default))| Some((name.clone(), args.get(index).copied().cloned().or_else(|| default.clone())?)))
                    .collect();
                self.resolve(&substitute(&alias.target, &bindings), renderer)
            }
            other => map_children(other, &|ty| self.resolve(ty, renderer)),
        }
    }

    /// A shared mapping must preserve one non-generic alias to Arc<T>, not T itself.
    /// The generated service retains an Arc strong reference without copying T.
    #[must_use]
    pub fn is_shared_alias(&self, name: &str) -> bool {
        self.shared_pointee(name).is_some()
    }

    fn shared_pointee(&self, name: &str) -> Option<Type> {
        let alias = self.aliases.get(name).filter(|alias| !alias.generic)?;
        let expanded = self.resolve(&alias.target, &Renderer::default());
        let Type::ResolvedPath(path) = expanded else { return None };
        let [GenericArg::Type(inner)] = plain_args(&path)? else { return None };
        (path.path == "alloc::sync::Arc").then(|| inner.clone())
    }

    fn shareable(&self, ty: &Type) -> bool {
        match ty {
            Type::Primitive(_) => true,
            Type::Tuple(fields) => fields.iter().all(|field| self.shareable(field)),
            Type::ResolvedPath(path) => plain_args(path).is_some_and(|args| {
                self.shareable_types.get(&path.path) == Some(&args.len())
                    && args.iter().all(|arg| matches!(arg, GenericArg::Type(inner) if self.shareable(inner)))
            }),
            _ => false,
        }
    }

    /// Keep aliases selected as `shared`, but resolve every other alias as usual,
    /// including aliases nested under Result and Option.
    #[must_use]
    pub fn resolve_mapped(&self, ty: &Type, renderer: &Renderer, mappings: &BTreeMap<String, Mapping>) -> Type {
        match ty {
            Type::ResolvedPath(path) => {
                let path = map_args(path, &|arg| self.resolve_mapped(arg, renderer, mappings));
                let canonical = renderer.path(&path);
                if mappings.get(&canonical) == Some(&Mapping::Shared) {
                    return Type::ResolvedPath(path);
                }
                let Some(alias) = self.aliases.get(&canonical).cloned().or_else(|| io_result(&canonical)) else {
                    return Type::ResolvedPath(path);
                };
                let args = type_args(&path);
                let bindings = alias
                    .params
                    .iter()
                    .enumerate()
                    .filter_map(|(index, (name, default))| Some((name.clone(), args.get(index).copied().cloned().or_else(|| default.clone())?)))
                    .collect();
                self.resolve_mapped(&substitute(&alias.target, &bindings), renderer, mappings)
            }
            other => map_children(other, &|ty| self.resolve_mapped(ty, renderer, mappings)),
        }
    }
    /// Sees through the aliases in the enums' and structs' fields.
    fn resolve_fields(&mut self) {
        let renderer = Renderer::default();
        let mut structs = std::mem::take(&mut self.structs);
        for (_, ty) in structs.values_mut().flat_map(|def| def.fields.iter_mut()) {
            *ty = self.resolve(ty, &renderer);
        }
        self.structs = structs;
        let mut enums = std::mem::take(&mut self.enums);
        for variant in enums.values_mut().flat_map(|def| def.variants.iter_mut()) {
            match &mut variant.fields {
                VariantFields::Tuple(types) => types.iter_mut().for_each(|ty| *ty = self.resolve(ty, &renderer)),
                VariantFields::Named(fields) => fields.iter_mut().for_each(|(_, ty)| *ty = self.resolve(ty, &renderer)),
                VariantFields::Unit | VariantFields::Hidden => {}
            }
        }
        self.enums = enums;
    }

    /// The public path through the root crate of every crate it reaches through re-exports,
    /// shortest first: directly (`demo_hash` at `demo::hash`), through a glob (`demo::diff`
    /// glob-imports `demo_diff`) or through another crate (`demo_diff::blob` glob-imports
    /// `demo_text_diff`, so `demo` reaches it at `demo::diff::blob`).
    fn crate_prefixes(&self) -> BTreeMap<String, String> {
        let Some(root) = &self.root else { return BTreeMap::new() };
        let mut prefixes = BTreeMap::from([(root.clone(), root.clone())]);
        let mut changed = true;
        while changed {
            changed = false;
            for (from, targets) in &self.reexports {
                let Some(prefix) = prefixes.get(from).cloned() else { continue };
                for (target, public) in targets {
                    let Some(rest) = public.strip_prefix(from.as_str()).filter(|rest| rest.is_empty() || rest.starts_with("::")) else {
                        continue;
                    };
                    let candidate = format!("{prefix}{rest}");
                    if prefixes.get(target).is_none_or(|known| (candidate.len(), &candidate) < (known.len(), known)) {
                        prefixes.insert(target.clone(), candidate);
                        changed = true;
                    }
                }
            }
        }
        prefixes.remove(root);
        prefixes
    }

    /// The public enum at `canonical`.
    #[must_use]
    pub fn enum_def(&self, canonical: &str) -> Option<&EnumDef> {
        self.enums.get(canonical)
    }

    /// The public struct at `canonical`, if its named fields are all public.
    #[must_use]
    pub fn struct_def(&self, canonical: &str) -> Option<&StructDef> {
        self.structs.get(canonical)
    }

    /// The mirror name of the enum or struct at `canonical`, if it has one.
    #[must_use]
    pub fn mirror(&self, canonical: &str) -> Option<&str> {
        self.mirrors.get(canonical).map(String::as_str)
    }

    /// Public, non-deprecated fields on a non-packed record with one unconstrained lifetime.
    pub(crate) fn local_record_fields(&self, record: &str) -> Option<impl Iterator<Item = (&str, &str, &Type)>> {
        let def = self.struct_def(record)?;
        def.call_lifetime.as_ref()?;
        let readable = self.generic_field_records.get(record)?;
        Some(def.fields.iter().filter(move |(field, _)| readable.contains(field)).map(|(field, ty)| (def.public.as_str(), field.as_str(), ty)))
    }

    pub(crate) fn local_field_readers(&self, owner: &str) -> impl Iterator<Item = &Function> {
        self.platform_readers.get(owner).into_iter().flatten().filter(|f| f.receiver == Receiver::Shared)
    }

    pub(crate) fn is_public_concrete(&self, owner: &str) -> bool {
        self.concrete_types.get(owner).is_some_and(Option::is_some)
    }

    /// A direct, unconditional Deref implementation on this concrete type has a standard Vec target.
    pub(crate) fn derefs_to_vec(&self, owner: &str) -> bool {
        self.is_public_concrete(owner) && self.vector_derefs.contains(owner)
    }

    /// The path that names the enum or struct at `canonical` through the root crate's public API.
    #[must_use]
    pub fn nameable(&self, canonical: &str) -> Option<String> {
        let public = self.enums.get(canonical).map(|def| &def.public).or_else(|| self.structs.get(canonical).map(|def| &def.public))?;
        self.path_from_root(public)
    }

    /// A concrete type reached through a public path, regardless of how its fields are represented.
    pub(crate) fn concrete_public_path(&self, canonical: &str) -> Option<String> {
        self.path_from_root(self.concrete_types.get(canonical)?.as_deref()?)
    }

    pub(crate) fn path_from_root(&self, public: &str) -> Option<String> {
        let (krate, rest) = public.split_once("::")?;
        if Some(krate) == self.root.as_deref() {
            return Some(public.to_owned());
        }
        self.crate_paths.get(krate).map(|prefix| format!("{prefix}::{rest}"))
    }

    /// Implementations from (trait, implementing type) pairs.
    #[cfg(test)]
    pub(crate) fn from_pairs<'p>(pairs: impl IntoIterator<Item = (&'p str, &'p str)>) -> Self {
        let mut implementations = Self::default();
        for (reference, implementer) in pairs {
            let trait_path = reference.split('<').next().unwrap_or(reference);
            implementations.by_trait.entry(trait_path.to_owned()).or_default().insert(implementer.to_owned());
            implementations.by_reference.entry(reference.to_owned()).or_default().insert(implementer.to_owned());
        }
        implementations
    }

    /// Records a `Deref` target and the types declared with a lifetime.
    #[cfg(test)]
    pub(crate) fn with_facts<'p>(mut self, derefs: impl IntoIterator<Item = (&'p str, &'p str)>, lifetimes: &[&str]) -> Self {
        self.deref_targets.extend(derefs.into_iter().map(|(path, target)| (path.to_owned(), target.to_owned())));
        self.generic_types.extend(lifetimes.iter().map(|path| ((*path).to_owned(), true)));
        self
    }

    #[cfg(test)]
    pub(crate) fn with_concrete_types(mut self, paths: &[&str]) -> Self {
        self.concrete_types.extend(paths.iter().map(|path| ((*path).to_owned(), Some((*path).to_owned()))));
        self
    }

    /// Marks a crate as documented.
    #[cfg(test)]
    pub(crate) fn with_crate(mut self, name: &str) -> Self {
        self.crates.insert(name.to_owned());
        self
    }

    /// Sets the root crate's name.
    #[cfg(test)]
    pub(crate) fn with_root(mut self, root: &str) -> Self {
        self.root = Some(root.to_owned());
        self
    }

    /// Adds a type alias and sees through the aliases again.
    #[cfg(test)]
    pub(crate) fn with_alias(mut self, canonical: &str, params: Vec<(&str, Option<Type>)>, target: Type) -> Self {
        let params: Vec<_> = params.into_iter().map(|(name, default)| (name.to_owned(), default)).collect();
        self.aliases.insert(canonical.to_owned(), Alias { generic: !params.is_empty(), params, target });
        self.finish();
        self
    }

    /// Adds an enum and names the mirrors again.
    #[cfg(test)]
    pub(crate) fn with_enum(mut self, canonical: &str, def: EnumDef) -> Self {
        self.enums.insert(canonical.to_owned(), def);
        self.finish();
        self
    }

    /// Adds a struct and names the mirrors again.
    #[cfg(test)]
    pub(crate) fn with_struct(mut self, canonical: &str, def: StructDef) -> Self {
        self.structs.insert(canonical.to_owned(), def);
        self.finish();
        self
    }

    /// Records that crate `from` re-exports crate `target` at `public`, and names the mirrors
    /// again.
    #[cfg(test)]
    pub(crate) fn with_reexport(mut self, from: &str, target: &str, public: &str) -> Self {
        self.reexports.entry(from.to_owned()).or_default().insert(target.to_owned(), public.to_owned());
        self.finish();
        self
    }
}

/// Record only obligations on the actual type argument of an otherwise general Iterator impl.
fn reader_iterator_bounds(krate: &Crate, renderer: &Renderer, implementation: &Impl, source: &Path) -> Option<Vec<String>> {
    let [GenericArg::Lifetime(_), GenericArg::Type(Type::Generic(param))] = plain_args(source)? else { return None };
    let mut general = implementation.clone();
    let mut required = Vec::new();
    let mut take_bounds = |bounds: Vec<GenericBound>| {
        for bound in bounds {
            let GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None } = bound else { return None };
            if !generic_params.is_empty() || !matches!(plain_args(&trait_), Some([])) { return None; }
            required.push(renderer.path(&trait_));
        }
        Some(())
    };
    for p in &mut general.generics.params {
        if let GenericParamDefKind::Type { bounds, .. } = &mut p.kind {
            if p.name != *param { return None; }
            take_bounds(std::mem::take(bounds))?;
        }
    }
    for predicate in std::mem::take(&mut general.generics.where_predicates) {
        let WherePredicate::BoundPredicate { type_: Type::Generic(name), bounds, generic_params } = predicate else { return None };
        if name != *param || !generic_params.is_empty() { return None; }
        take_bounds(bounds)?;
    }
    surface::general_receiver(krate, &general, source).then_some(required)
}

/// Emit `usize::from(value)` only for the precise, non-generic source type.
fn usize_source(implementation: &Impl, trait_: &Path, trait_path: &str, renderer: &Renderer) -> Option<String> {
    if trait_path != "core::convert::From" || implementation.is_synthetic || implementation.blanket_impl.is_some()
        || !implementation.generics.params.is_empty() || !implementation.generics.where_predicates.is_empty()
        || !matches!(&implementation.for_, Type::Primitive(n) if n == "usize") { return None; }
    let [GenericArg::Type(Type::ResolvedPath(source))] = plain_args(trait_)? else { return None };
    matches!(plain_args(source), Some([])).then(|| renderer.path(source))
}

fn consuming_no_args(f: &Function) -> bool {
    f.dependency_builder_candidate() && f.deref_owner.is_none() && f.params.is_empty() && f.generics.is_empty()
        && f.consts.is_empty() && !f.has_other_bounds
}

/// The native factory and the public record field delivered to the visitor.
#[derive(Clone, Debug)]
pub struct PlatformVisit {
    pub owner: String,
    pub factory: String,
    pub listing: String,
    pub query: Option<String>,
    pub adaptor: Option<String>,
    pub field: String,
    pub payload: Type,
}

#[derive(Clone, Debug)]
pub enum Visit {
    Listing(PlatformVisit),
    Reader { method: String, payload: Type },
    /// A configured visit is indexed by the builder method and retains its supplying factory.
    Projected { traversal: String, projection: String, payload: Type, factory: Option<Box<Function>> },
    Recorded { factory: Box<Function>, recorder: Recorder },
    /// Read an owned value from a yielded item before advancing the synchronous walk.
    Keys { factory: Box<Function>, builder: Option<Box<Function>>, traversal: String, item: Type, shape: WalkKeys },
    /// The native iterator may borrow its predicate until the last item has been visited.
    Predicate { factory: Box<Function>, builder: Option<Box<Function>>, input: Type, getter: Box<Function>, item: Type, shape: Option<WalkKeys> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalkKeys {
    One,
    Fallible,
    Collect,
}

/// The concrete Default visitor and its readable output.
#[derive(Clone, Debug)]
pub struct Recorder {
    pub public: String,
    pub field: String,
    pub vector: Type,
}

/// Classifies surface functions against a type map and exclusion rules.
#[derive(Clone)]
pub struct Classifier<'a> {
    renderer: &'a Renderer,
    types: BTreeMap<String, Mapping>,
    /// Canonical paths, chosen FFI names, and whether the constructor uses `Default`.
    inferred_services: BTreeMap<String, (Option<String>, bool)>,
    /// Methods emitted with a retained dependency service, keyed by its FFI type name.
    pub(crate) retained_methods: BTreeMap<String, Vec<Function>>,
    /// Public fields read from a retained native record, indexed by canonical record path.
    pub(crate) retained_fields: BTreeMap<String, Vec<(String, Type)>>,
    /// Root paths whose manifest decision explicitly requests collection.
    pub(crate) collected_paths: BTreeSet<String>,
    /// Factory routes that execute a terminal on its live native receiver.
    pub(crate) terminal_factories: BTreeMap<String, Vec<crate::facade::terminal::Route>>,
    /// Public native destination of an explicitly converted factory result.
    pub(crate) from_factories: BTreeMap<String, String>,
    /// Each fallible keyed builder's owned input and matching read-only accessor.
    pub(crate) builder_reads: BTreeMap<String, (Type, Function)>,
    pub(crate) scopes: BTreeMap<String, crate::facade::scoped::Method>,
    pub(crate) observations: BTreeMap<String, crate::facade::observed::Reader>,
    pub(crate) platform_visits: BTreeMap<String, Vec<Visit>>,
    exclude_paths: &'a [String],
    implementations: &'a Implementations,
    /// The enums whose payloads are being checked, against recursion.
    visiting: RefCell<Vec<String>>,
}

impl<'a> Classifier<'a> {
    /// A classifier using the std type map extended by `overrides`.
    #[must_use]
    pub fn new(
        renderer: &'a Renderer,
        overrides: &BTreeMap<String, Mapping>,
        exclude_paths: &'a [String],
        implementations: &'a Implementations,
    ) -> Self {
        let mut types: BTreeMap<String, Mapping> = STD_TYPES.iter().map(|(path, mapping)| ((*path).to_owned(), mapping.clone())).collect();
        types.extend(overrides.iter().map(|(path, mapping)| (path.clone(), mapping.clone())));
        Self { renderer, types, inferred_services: BTreeMap::new(), retained_methods: BTreeMap::new(), retained_fields: BTreeMap::new(), collected_paths: BTreeSet::new(), scopes: BTreeMap::new(), observations: BTreeMap::new(), terminal_factories: BTreeMap::new(), from_factories: BTreeMap::new(), builder_reads: BTreeMap::new(), platform_visits: BTreeMap::new(), exclude_paths, implementations, visiting: RefCell::default() }
    }

    /// This classifier with one more type-map entry, for measuring a proposal.
    #[must_use]
    pub fn with(&self, canonical: &str, mapping: Mapping) -> Self {
        let mut classifier = self.clone();
        classifier.types.insert(canonical.to_owned(), mapping);
        classifier.inferred_services.remove(canonical);
        classifier.retained_fields.remove(canonical);
        classifier
    }

    /// Preserve candidate alias names while identifying which service a factory returns.
    pub(crate) fn with_service_candidates(&self) -> Self {
        let mut lookup = self.clone();
        for (path, (mapping, _)) in &self.implementations.services {
            if self.types.contains_key(path) {
                continue;
            }
            if *mapping == Mapping::Shared {
                let target = self.resolve_type(&self.implementations.aliases[path].target);
                // An explicitly shared inner alias or mapped Arc already supplies the representation.
                if !matches!(target, Type::ResolvedPath(p) if self.renderer.path(&p) == "alloc::sync::Arc")
                    || self.types.contains_key("alloc::sync::Arc")
                {
                    continue;
                }
            }
            lookup.infer_service(path, None, false);
        }
        lookup
    }

    pub(crate) fn resolve_type(&self, ty: &Type) -> Type {
        self.implementations.resolve_mapped(ty, self.renderer, &self.types)
    }

    pub(crate) fn infer_service(&mut self, canonical: &str, name: Option<&str>, use_default: bool) {
        self.infer_as(canonical, self.implementations.services[canonical].0.clone(), name, use_default);
    }

    fn infer_as(&mut self, canonical: &str, mapping: Mapping, name: Option<&str>, use_default: bool) {
        self.types.insert(canonical.to_owned(), mapping);
        self.inferred_services.insert(canonical.to_owned(), (name.map(str::to_owned), use_default));
    }

    pub(crate) fn service_name(&self, path: &str) -> Option<String> {
        self.inferred_services.get(path).and_then(|(name, _)| name.clone()).or_else(|| mirror_name(path))
    }

    pub(crate) fn has_default(&self, path: &str) -> bool {
        self.implementations.default_types.contains(path) && self.implementations.is_concrete_value(path)
    }

    pub(crate) fn uses_default_constructor(&self, name: &str) -> bool {
        self.inferred_services.iter().any(|(path, (_, use_default))| *use_default && self.service_name(path).as_deref() == Some(name))
    }

    /// Preserve conversions for opaque types that already cross as data.
    pub(crate) fn has_opaque_data_conversion(&self, path: &str) -> bool {
        let facts = self.implementations;
        facts.integer_output(path).is_some()
            || facts.from_opaque.get(path).is_some_and(|choices| choices.keys().any(|ty| self.types.get(ty) == Some(&Mapping::Bytes)))
            || facts.borrowed_parsers.get(path).is_some_and(|choices| choices.keys().any(|ty| ty == "[u8]" || self.types.get(ty) == Some(&Mapping::Bytes)))
    }

    /// Use the reachable Rust path even when a private module defines an inferred service.
    pub(crate) fn inferred_service_path(&self, canonical: &str) -> Option<&str> {
        self.inferred_services.get(canonical)?;
        self.implementations.services.get(canonical).map(|(_, path)| path.as_str())
            .or_else(|| self.implementations.field_records.get(canonical).map(|(public, _)| public.as_str()))
            .or_else(|| self.implementations.enum_def(canonical).map(|def| def.public.as_str()))
            .or_else(|| self.implementations.struct_def(canonical).map(|def| def.public.as_str()))
    }

    pub(crate) fn is_inferred_service(&self, name: &str) -> bool {
        self.inferred_services.keys().any(|path| self.service_name(path).as_deref() == Some(name))
    }

    pub(crate) fn shared_types(&self) -> impl Iterator<Item = &str> {
        self.types.iter().filter(|(_, mapping)| matches!(mapping, Mapping::Shared)).map(|(path, _)| path.as_str())
    }

    /// The trait implementations and type facts this classifier reads.
    #[must_use]
    pub const fn implementations(&self) -> &'a Implementations {
        self.implementations
    }

    pub(crate) fn excludes(&self, path: &str) -> bool {
        self.exclude_paths.iter().any(|prefix| is_under(path, prefix))
    }

    /// The verdict for one function.
    #[must_use]
    pub fn classify(&self, function: &Function) -> Verdict {
        self.classify_function(function, true)
    }

    fn classify_function(&self, function: &Function, allow_visitor: bool) -> Verdict {
        if function.deprecated {
            return Verdict { class: Class::Excluded, reasons: vec![Reason::new(Category::Deprecated, "deprecated")] };
        }
        let declared = function.deref_owner.as_ref().map(|owner| format!("{owner}::{}", function.name));
        if let Some(prefix) = self.exclude_paths.iter().find(|prefix| is_under(&function.path, prefix) || declared.as_ref().is_some_and(|p| is_under(p, prefix))) {
            return Verdict { class: Class::Excluded, reasons: vec![Reason::new(Category::ExcludedPath, prefix.clone())] };
        }
        if self.observations.contains_key(&function.path) || self.from_factories.contains_key(&function.path) || self.terminal_factories.contains_key(&function.path) || self.builder_reads.contains_key(&function.path) {
            // The full call, including the selected factory, passed the normal argument and output lowerers.
            return Verdict { class: Class::Automatic, reasons: Vec::new() };
        }
        let projected = self.scopes.get(&function.path).map(|scope| scope.projected(function));
        let mut lowered = self.transparent(projected.as_ref().unwrap_or(function));
        if let Some(visit) = self.platform_visits.get(&function.path).and_then(|visits| visits.first()) {
            lowered.output = Some(match visit {
                Visit::Recorded { .. } | Visit::Keys { .. } | Visit::Predicate { .. } | Visit::Projected { factory: Some(_), .. } => return Verdict { class: Class::Automatic, reasons: Vec::new() },
                Visit::Listing(listing) => {
                    lowered.owner = Some(listing.owner.clone());
                    lowered.receiver = Receiver::Shared;
                    lowered.params.clear();
                    listing.payload.clone()
                }
                Visit::Reader { payload, .. } | Visit::Projected { payload, .. } => payload.clone(),
            });
        }
        if allow_visitor && let Some(item) = self.byte_iterator_item(function).or_else(|| self.visitor_item(function).map(|(item, _)| item)) {
            lowered.output = Some(item.clone());
        }
        let reasons = self.blockers(&lowered, self.scoped_factory_handle(function).map(|(index, _)| index));
        let class = if reasons.is_empty() { Class::Automatic } else { Class::Decision };
        Verdict { class, reasons }
    }

    /// Resolves aliases, arguments using identity conversion and methods whose owner crosses as a value.
    #[must_use]
    pub fn transparent(&self, declared: &Function) -> Function {
        let mut function = declared.clone();
        for (index, (_, ty)) in function.params.iter_mut().enumerate() {
            if let Type::BorrowedRef { is_mutable: false, type_, .. } = ty
                && declared.independent_inputs.get(index) == Some(&true)
                && self.accepts_byte_slice(declared, type_)
            {
                **type_ = Type::Slice(Box::new(Type::Primitive("u8".to_owned())));
            }
        }
        if let Some(owner) = self.consuming_unit_owner(declared) {
            // Type::method(owner) is the same move as owner.method(). Use the ordinary
            // owned-parameter lowering so managed aliases see the move even on error.
            let owner = Type::ResolvedPath(Path { path: owner.to_owned(), id: UNKNOWN_ID, args: None });
            function.params.push(("owner".to_owned(), owner));
            function.independent_inputs.push(false);
            function.receiver = Receiver::None;
            function.owner = None;
            function.owner_public = None;
        } else if self.scoped_factory_handle(declared).is_some() {
            let owner = declared.owner.as_ref().expect("record factory has an owner");
            let bindings = BTreeMap::from([("Self".to_owned(), Type::ResolvedPath(Path { path: owner.clone(), id: UNKNOWN_ID, args: None }))]);
            function.output = function.output.as_ref().map(|ty| substitute(ty, &bindings));
        } else if let Some(owner) = self.mirror_owner(&function) {
            // A data enum's FFI mirror may own its payload, even when the native enum is Copy.
            let borrow_mirror = function.receiver == Receiver::Shared || (function.receiver == Receiver::Value
                && self.implementations.enum_def(owner).is_some_and(|def| !def.fieldless_input()));
            let owner = Type::ResolvedPath(Path { path: owner.to_owned(), id: UNKNOWN_ID, args: None });
            if function.receiver == Receiver::None {
                function.output = Some(owner);
            } else {
                // Type::method(value, ...) uses the same conversions as an ordinary input.
                let bindings = BTreeMap::from([("Self".to_owned(), owner.clone())]);
                for ty in function.params.iter_mut().map(|(_, ty)| ty).chain(&mut function.output) {
                    *ty = substitute(ty, &bindings);
                }
                let mut name = "receiver".to_owned();
                while function.params.iter().any(|(param, _)| *param == name) {
                    name.push('_');
                }
                let receiver = if borrow_mirror {
                    Type::BorrowedRef { lifetime: None, is_mutable: false, type_: Box::new(owner) }
                } else {
                    owner
                };
                function.params.insert(0, (name, receiver));
                function.independent_inputs.insert(0, false);
                function.receiver = Receiver::None;
            }
        }
        for (index, (_, ty)) in function.params.iter_mut().enumerate() {
            let bounds = match &*ty {
                Type::ImplTrait(bounds) => bounds.as_slice(),
                Type::Generic(name) => function.generics.get(name).map_or(&[][..], Vec::as_slice),
                _ => &[],
            };
            if let Some(target) = self.identity_input_target(bounds, !function.has_other_bounds, function.independent_inputs.get(index) == Some(&true)) {
                *ty = target;
            } else {
                let resolved = self.resolve_type(ty);
                // Alias expansion substitutes types but can lose a lifetime specialization.
                if (self.borrowed_record(&resolved).is_none() || resolved == *ty)
                    && (!self.is_os_str_borrow(&resolved) || matches!(ty, Type::BorrowedRef { .. })) {
                    *ty = resolved;
                }
            }
        }
        function.output = function.output.map(|output| self.resolve_type(&output));
        function
    }

    /// The native call can choose `[u8]` as the referent of this shared generic input.
    fn accepts_byte_slice(&self, function: &Function, referent: &Type) -> bool {
        let bounds = match referent {
            Type::ImplTrait(bounds) => bounds,
            Type::Generic(name) => {
                let Some(bounds) = function.generics.get(name) else { return false };
                // Other direct borrows of T can choose the same slice. A nested use can fix T
                // to another caller's type or carry it out of the call.
                if function.params.iter().any(|(_, ty)| !matches!(ty, Type::BorrowedRef { is_mutable: false, type_, .. } if **type_ == *referent)
                    && mentions_parameter(ty, name)) || function.output.as_ref().is_some_and(|ty| mentions_parameter(ty, name)) {
                    return false;
                }
                bounds
            }
            _ => return false,
        };
        if !self.can_choose_local_input(function) { return false; }
        let mut allows_unsized = false;
        let mut has_witness = false;
        for bound in bounds {
            let GenericBound::TraitBound { trait_, modifier, generic_params } = bound else { return false };
            if !generic_params.is_empty() || !matches!(plain_args(trait_), Some([])) { return false; }
            let path = self.renderer.path(trait_);
            match modifier {
                TraitBoundModifier::Maybe if path == "core::marker::Sized" => allows_unsized = true,
                TraitBoundModifier::None if self.implementations.byte_slice_traits.contains(&path) => has_witness = true,
                _ => return false,
            }
        }
        allows_unsized && has_witness
    }

    /// The runtime formats the error while the native inputs are still alive.
    pub(crate) fn displayable_call_error(&self, error: &Type) -> bool {
        let Type::ResolvedPath(path) = error else { return false };
        let name = self.renderer.path(path);
        matches!(plain_args(path), Some([])) && (matches!(name.as_str(), "std::io::error::Error" | "core::io::error::Error")
            || self.implementations.is_concrete_value(&name) && self.implementations.implements_exactly(&name, DISPLAY))
    }

    /// A byte slice can satisfy the exact `TryInto` bound for the duration of this scan.
    pub(crate) fn platform_byte_query(&self, function: &Function) -> bool {
        let [(_, Type::ImplTrait(bounds))] = function.params.as_slice() else { return false };
        let [GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None }] = bounds.as_slice() else { return false };
        let Some(GenericArgs::AngleBracketed { args, constraints }) = trait_.args.as_deref() else { return false };
        let [GenericArg::Type(Type::BorrowedRef { lifetime: Some(lt), is_mutable: false, type_ })] = args.as_slice() else { return false };
        let Type::ResolvedPath(target) = type_.as_ref() else { return false };
        let [equality] = constraints.as_slice() else { return false };
        let AssocItemConstraintKind::Equality(Term::Type(Type::ResolvedPath(error))) = &equality.binding else { return false };
        let target_name = self.renderer.path(target);
        generic_params.is_empty() && self.renderer.path(trait_) == TRY_INTO && function.local_lifetimes.contains(lt)
            && matches!(plain_args(target), Some([])) && self.mapping(&target_name).is_none()
            && equality.name == "Error" && equality.args.is_none() && matches!(plain_args(error), Some([]))
            && self.implementations.borrowed_byte_errors.get(&target_name).is_some_and(|errors| errors.len() == 1 && errors.contains(&self.renderer.path(error)))
    }

    /// A fresh dependency platform may lend its mutable buffer to a single traversal.
    pub(crate) fn reader_visits(&self, factory: &Function) -> Vec<Visit> {
        if factory.receiver != Receiver::Shared || !factory.dependency_method() || !factory.params.is_empty()
            || factory.deref_owner.is_some() || !matches!(self.owner_mapping(factory), Some(Mapping::Handle | Mapping::Keyed(_))) {
            return Vec::new();
        }
        let Some(Type::ResolvedPath(platform)) = factory.output.as_ref().map(|ty| self.resolve_type(ty)) else { return Vec::new() };
        let path = self.renderer.path(&platform);
        if self.mapping(&path).is_some() || !plain_args(&platform).is_some_and(|args| args.iter().all(|a| matches!(a, GenericArg::Lifetime(_)))) {
            return Vec::new();
        }
        self.implementations.platform_readers.get(&path).into_iter().flatten()
            .filter(|r| r.receiver == Receiver::Exclusive && !self.excludes(&r.path) && !self.excludes(&format!("{path}::{}", r.name))
                && !self.implementations.path_from_root(&r.path).is_some_and(|p| self.excludes(&p)))
            .filter_map(|r| {
                let payload = self.reader_token(r)?;
                self.value(&payload, factory, Position::Output).ok()?;
                Some(Visit::Reader { method: r.name.clone(), payload })
            }).collect()
    }

    /// A receiverless factory may move a concrete opaque success into one mapped handle.
    pub(crate) fn converted_factory_target(&self, f: &Function) -> Option<String> {
        if f.receiver != Receiver::None || f.header.is_unsafe || f.header.is_async || f.deprecated || f.deref_owner.is_some()
            || !f.consts.is_empty() || !f.local_lifetimes.is_empty()
            || ((!f.generics.is_empty() || f.has_other_bounds) && f.owned_identity.is_none()) { return None; }
        let Type::ResolvedPath(result) = self.resolve_type(f.output.as_ref()?) else { return None };
        let [GenericArg::Type(ok), GenericArg::Type(error)] = plain_args(&result)? else { return None };
        if self.renderer.path(&result) != "core::result::Result" || !self.displayable_call_error(error) { return None; }
        let source = match ok {
            Type::ResolvedPath(path) if matches!(plain_args(path), Some([])) => self.renderer.path(path),
            Type::Generic(n) if n == "Self" => f.owner.clone()?,
            _ => return None,
        };
        let facts = self.implementations;
        if f.owner.as_ref().is_some_and(|o| *o != source) || self.mapping(&source).is_some() || !facts.is_concrete_value(&source)
            || self.excludes(&source) || facts.concrete_public_path(&source).is_some_and(|path| self.excludes(&path)) { return None; }
        let mut choices = facts.from_opaque.get(&source)?.iter().filter(|(dest, _)| self.mapping(dest) == Some(Mapping::Handle));
        let (dest, public) = choices.next()?;
        let public = facts.path_from_root(public.as_ref()?)?;
        if choices.next().is_some() || !facts.is_concrete_value(dest) || self.excludes(dest) || self.excludes(&public) { return None; }
        for (i, (_, ty)) in f.params.iter().enumerate() {
            if f.owned_identity.as_ref().is_some_and(|(arg, _)| *arg == i) { continue; }
            match ty {
                Type::Primitive(n) if PRIMITIVES.contains(&n.as_str()) => {}
                Type::ResolvedPath(p) if matches!(plain_args(p), Some([])) && facts.is_concrete_value(&self.renderer.path(p)) => {}
                Type::ImplTrait(bounds) if matches!(bounds.as_slice(),
                    [GenericBound::TraitBound { trait_, modifier: TraitBoundModifier::None, generic_params }]
                    if generic_params.is_empty() && self.renderer.path(trait_) == "core::convert::AsRef"
                        && matches!(plain_args(trait_), Some([GenericArg::Type(Type::ResolvedPath(p))])
                            if self.renderer.path(p) == "std::path::Path" && matches!(plain_args(p), Some([])))) => {}
                _ => return None,
            }
        }
        Some(public)
    }

    /// A general keyed move taking one owned data value and returning the same concrete Self on success.
    pub(crate) fn keyed_builder_input(&self, f: &Function) -> Option<Type> {
        if f.receiver != Receiver::Value || f.deprecated || f.header.is_async || f.header.is_unsafe || f.deref_owner.is_some()
            || !f.consts.is_empty() || !f.local_lifetimes.is_empty() || !matches!(self.owner_mapping(f), Some(Mapping::Keyed(keyed)) if keyed.key.is_some()) { return None; }
        let [(_, param)] = f.params.as_slice() else { return None };
        let ty = match (&f.owned_identity, param) {
            (Some((0, target)), Type::Generic(_)) => target,
            (None, Type::ResolvedPath(_)) if f.scoped_receiver && !f.has_other_bounds && f.generics.is_empty() => param,
            _ => return None,
        };
        let Type::ResolvedPath(input) = ty else { return None };
        let name = self.renderer.path(input);
        if !matches!(plain_args(input), Some([])) || !self.implementations.is_concrete_value(&name)
            || !self.mapping(&name).is_some_and(|mapping| mapping.is_data()) { return None; }
        let Type::ResolvedPath(result) = self.resolve_type(f.output.as_ref()?) else { return None };
        let [GenericArg::Type(Type::Generic(ok)), GenericArg::Type(error)] = plain_args(&result)? else { return None };
        (ok == "Self" && self.renderer.path(&result) == "core::result::Result" && self.displayable_call_error(error)).then(|| ty.clone())
    }

    /// An existing getter yields an optional shared reference to exactly the value the builder accepted.
    pub(crate) fn reads_builder_input(&self, f: &Function, target: &Type) -> bool {
        if f.receiver != Receiver::Shared || !f.dependency_method() || f.deref_owner.is_some() || f.params.len() > 1
            || !f.params.iter().all(|(_, ty)| !matches!(ty, Type::BorrowedRef { .. }) && self.dependency_reader_input(ty)) { return false; }
        let Some(Type::ResolvedPath(option)) = f.output.as_ref() else { return false };
        let Some([GenericArg::Type(Type::BorrowedRef { lifetime, is_mutable: false, type_ })]) = plain_args(option) else { return false };
        let (Type::ResolvedPath(value), Type::ResolvedPath(input)) = (type_.as_ref(), target) else { return false };
        self.renderer.path(option) == "core::option::Option" && lifetime.as_deref().is_none_or(|lt| lt == "'_")
            && matches!(plain_args(value), Some([])) && self.renderer.path(value) == self.renderer.path(input)
    }

    /// A shared factory may accept owned tips. Any collection must be materialized before a callback.
    pub(crate) fn walk_platform(&self, factory: &Function) -> Option<String> {
        if factory.receiver != Receiver::Shared || !factory.dependency_method() || factory.deref_owner.is_some()
            || !matches!(self.owner_mapping(factory), Some(Mapping::Handle | Mapping::Keyed(_))) { return None; }
        if !(factory.params.is_empty() || matches!(factory.params.as_slice(), [(_, ty)] if self.walk_sequence(ty))) { return None; }
        let Type::ResolvedPath(platform) = self.resolve_type(factory.output.as_ref()?) else { return None };
        let path = self.renderer.path(&platform);
        (self.mapping(&path).is_none() && self.implementations.has_lifetime(&path)
            && matches!(plain_args(&platform), Some([GenericArg::Lifetime(lt)]) if lt != "'static")).then_some(path)
    }

    /// A shared zero-argument factory lends a platform through an ordinary, general receiver.
    pub(crate) fn recorder_platform(&self, f: &Function) -> Option<String> {
        if f.receiver != Receiver::Shared || !f.dependency_method() || f.deref_owner.is_some() || !f.params.is_empty()
            || !matches!(self.owner_mapping(f), Some(Mapping::Handle | Mapping::Keyed(_))) { return None; }
        let Type::ResolvedPath(platform) = self.resolve_type(f.output.as_ref()?) else { return None };
        let target = self.renderer.path(&platform);
        let args = plain_args(&platform)?;
        (self.mapping(&target).is_none() && self.implementations.has_lifetime(&target) && !args.is_empty()
            && args.iter().all(|arg| matches!(arg, GenericArg::Lifetime(lt) if lt != "'static"))).then_some(target)
    }

    /// Resolve the exact trait on a call-scoped mutable delegate and its one documented recorder.
    pub(crate) fn default_recorder(&self, f: &Function) -> Option<Recorder> {
        if f.receiver != Receiver::Shared || !f.scoped_receiver || f.deref_owner.is_some() || f.deprecated || f.header.is_unsafe
            || f.header.is_async || f.has_other_bounds || !f.consts.is_empty() || f.generics.len() != 1 { return None; }
        let [(_, Type::BorrowedRef { is_mutable: true, lifetime, type_ })] = f.params.as_slice() else { return None };
        if lifetime.as_deref().is_some_and(|lt| lt != "'_" && !f.local_lifetimes.iter().any(|x| x == lt)) { return None; }
        let Type::Generic(param) = type_.as_ref() else { return None };
        let [GenericBound::TraitBound { trait_, modifier: TraitBoundModifier::None, generic_params }] = f.generics.get(param)?.as_slice() else { return None };
        if !generic_params.is_empty() || !matches!(plain_args(trait_), Some([])) { return None; }
        let Type::ResolvedPath(result) = self.resolve_type(f.output.as_ref()?) else { return None };
        let [GenericArg::Type(ok), GenericArg::Type(error)] = plain_args(&result)? else { return None };
        if self.renderer.path(&result) != "core::result::Result" || !matches!(ok, Type::Tuple(items) if items.is_empty()) || !self.displayable_call_error(error) { return None; }
        let required = self.renderer.path(trait_);
        let facts = self.implementations;
        let mut choices = facts.recorder_vectors.iter().filter_map(|(ty, (field, vector))| {
            if !facts.default_types.contains(ty) || !facts.unconditional_traits.get(ty)?.contains(&required) { return None; }
            let public = facts.concrete_public_path(ty)?;
            if [ty.as_str(), &public].iter().any(|p| self.excludes(&format!("{p}::{field}"))) { return None; }
            Some(Recorder { public, field: field.clone(), vector: vector.clone() })
        });
        let choice = choices.next()?;
        choices.next().is_none().then_some(choice)
    }

    /// A collection of native values can be fully materialized before entering managed code.
    fn walk_sequence(&self, ty: &Type) -> bool {
        let Type::ImplTrait(bounds) = ty else { return false };
        let [GenericBound::TraitBound { trait_, modifier: TraitBoundModifier::None, generic_params }] = bounds.as_slice() else { return false };
        let Some(GenericArgs::AngleBracketed { args, constraints }) = trait_.args.as_deref() else { return false };
        if !generic_params.is_empty() || self.renderer.path(trait_) != INTO_ITERATOR || !args.is_empty()
            || constraints.len() != 1 || constraints[0].args.is_some() { return false; }
        match iterator_item(trait_) {
            Some(Type::Primitive(_)) => true,
            Some(Type::ImplTrait(inner)) => {
                let [GenericBound::TraitBound { trait_, modifier: TraitBoundModifier::None, generic_params }] = inner.as_slice() else { return false };
                matches!(plain_args(trait_), Some([GenericArg::Type(Type::ResolvedPath(ty))]) if generic_params.is_empty()
                    && self.renderer.path(trait_) == INTO && matches!(plain_args(ty), Some([])) && self.implementations.is_concrete_value(&self.renderer.path(ty)))
            }
            _ => false,
        }
    }

    /// Explicitly apply a single native move to the same platform before its traversal starts.
    pub(crate) fn walk_builder(&self, f: &Function) -> bool {
        if !f.dependency_builder_candidate() || f.deref_owner.is_some() || f.has_other_bounds || !f.generics.is_empty() || !f.consts.is_empty()
            || !matches!(f.output.as_ref(), Some(Type::Generic(ty)) if ty == "Self") { return false; }
        let ty = match f.params.as_slice() {
            [] => return true,
            [(_, ty)] => ty,
            _ => return false,
        };
        if self.walk_sequence(ty) { return true; }
        match &self.transparent(f).params[0].1 {
            Type::Primitive(name) => PRIMITIVES.contains(&name.as_str()),
            Type::ResolvedPath(path) if self.renderer.path(path) == "core::option::Option" => {
                matches!(plain_args(path), Some([GenericArg::Type(Type::Primitive(name))]) if PRIMITIVES.contains(&name.as_str()))
            }
            Type::ResolvedPath(path) => matches!(plain_args(path), Some([])) && self.implementations.enum_def(&self.renderer.path(path)).is_some()
                && self.copyable_field_mirror(&self.renderer.path(path), &mut BTreeSet::new(), true),
            _ => false,
        }
    }

    /// Resolves the exact Item of a documented, generally applicable Iterator implementation.
    pub(crate) fn walk_item(&self, traversal: &Function) -> Option<String> {
        if !consuming_no_args(traversal) { return None; }
        self.walk_row(traversal)
    }

    /// Recognizes one native boolean predicate whose closure may borrow for the walk.
    pub(crate) fn predicate_walk(&self, traversal: &Function) -> Option<(String, Type)> {
        if !traversal.dependency_builder_candidate() || traversal.deref_owner.is_some() || !traversal.consts.is_empty() || traversal.has_other_bounds { return None; }
        let [(_, callback)] = traversal.params.as_slice() else { return None };
        let bounds = match callback {
            Type::ImplTrait(bounds) if traversal.generics.is_empty() => bounds,
            Type::Generic(name) if traversal.generics.len() == 1 => traversal.generics.get(name)?,
            _ => return None,
        };
        let mut obligations = bounds.iter().filter(|bound| !matches!(bound, GenericBound::Outlives(lt) if lt != "'static"));
        let GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None } = obligations.next()? else { return None };
        if obligations.next().is_some() || !matches!(self.renderer.path(trait_).as_str(),
            "core::ops::function::Fn" | "core::ops::function::FnMut" | "core::ops::function::FnOnce") { return None; }
        let GenericArgs::Parenthesized { inputs, output: Some(result) } = trait_.args.as_deref()? else { return None };
        let [ty] = inputs.as_slice() else { return None };
        if !matches!(self.resolve_type(result), Type::Primitive(p) if p == "bool") { return None; }
        if !generic_params.is_empty() && !matches!(generic_params.as_slice(), [binder]
            if matches!(&binder.kind, GenericParamDefKind::Lifetime { outlives } if outlives.is_empty())
            && matches!(ty, Type::BorrowedRef { lifetime: Some(lt), .. } if lt == &binder.name)) { return None; }
        let input = self.resolve_type(ty);
        let value = match &input {
            Type::BorrowedRef { is_mutable: false, type_, .. } => type_.as_ref(),
            other => other,
        };
        match value {
            Type::Primitive(_) => {}
            Type::Slice(element) if matches!(element.as_ref(), Type::Primitive(p) if p == "u8") => {}
            Type::ResolvedPath(path) => {
                let name = self.renderer.path(path);
                let bytes = name == "alloc::vec::Vec" && matches!(plain_args(path), Some([GenericArg::Type(Type::Primitive(p))]) if p == "u8");
                if self.excludes(&name) || (!bytes && self.mapping(&name).is_none()) { return None; }
            }
            _ => return None,
        }
        Some((self.walk_row(traversal)?, input))
    }

    fn walk_row(&self, traversal: &Function) -> Option<String> {
        let iter = self.fallible_borrowing_output(traversal)?;
        let Type::ResolvedPath(result) = self.resolve_type(self.implementations.borrowed_iterator_items.get(&iter)?) else { return None };
        let [GenericArg::Type(Type::ResolvedPath(item)), GenericArg::Type(error)] = plain_args(&result)? else { return None };
        let name = self.renderer.path(item);
        (self.renderer.path(&result) == "core::result::Result" && self.displayable_call_error(error)
            && self.mapping(&name).is_none() && self.implementations.has_lifetime(&name)
            && matches!(plain_args(item), Some([GenericArg::Lifetime(lt)]) if lt != "'static")).then_some(name)
    }

    /// An explicit native move into a concrete public record whose fields can all be copied.
    pub(crate) fn walk_record(&self, projection: &Function) -> Option<Type> {
        if !consuming_no_args(projection) { return None; }
        let payload = self.resolve_type(projection.output.as_ref()?);
        let Type::ResolvedPath(record) = &payload else { return None };
        let name = self.renderer.path(record);
        let def = self.implementations.struct_def(&name)?;
        (matches!(plain_args(record), Some([])) && self.mapping(&name).is_none() && self.implementations.is_concrete_value(&name)
            && !def.borrows && !def.generic && self.implementations.mirror(&name).is_some()
            && self.value(&payload, projection, Position::Output).is_ok()).then_some(payload)
    }

    /// A primitive or optional primitive can cross the visitor boundary by value.
    pub(crate) fn walk_scalar(&self, ty: &Type) -> bool {
        let primitive = |ty: &Type| matches!(self.resolve_type(ty), Type::Primitive(name) if PRIMITIVES.contains(&name.as_str()));
        primitive(ty) || matches!(ty, Type::ResolvedPath(p) if self.renderer.path(p) == "core::option::Option"
            && matches!(plain_args(p), Some([GenericArg::Type(item)]) if primitive(item)))
    }

    /// A shared zero-argument getter on a yielded value with an owned scalar result or mapped key.
    pub(crate) fn walk_keys(&self, getter: &Function) -> Option<(WalkKeys, Type)> {
        if getter.receiver != Receiver::Shared || !getter.dependency_method() || getter.deref_owner.is_some()
            || !getter.params.is_empty() { return None; }
        let output = self.resolve_type(getter.output.as_ref()?);
        let (shape, item) = match &output {
            Type::ResolvedPath(path) if self.renderer.path(path) == "core::result::Result" => {
                let [GenericArg::Type(item), GenericArg::Type(error)] = plain_args(path)? else { return None };
                if !self.displayable_call_error(error) { return None; }
                (WalkKeys::Fallible, item)
            }
            Type::ImplTrait(bounds) if bounds.iter().all(|b| matches!(b, GenericBound::Outlives(_)) || matches!(b,
                GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None }
                    if generic_params.is_empty() && self.renderer.path(trait_) == ITERATOR)) =>
                (WalkKeys::Collect, self.collected_item(bounds)?),
            _ => (WalkKeys::One, &output),
        };
        let ty = self.resolve_type(item);
        if shape != WalkKeys::Collect && self.walk_scalar(&ty) { return Some((shape, ty)); }
        let Type::ResolvedPath(path) = &ty else { return None };
        let name = self.renderer.path(path);
        let Some(Mapping::Keyed(key)) = self.mapping(&name) else { return None };
        (key.key.is_some() && key.key_of.is_some() && !self.excludes(&name) && !self.excludes(&key.name)
            && plain_args(path)?.iter().all(|arg| matches!(arg, GenericArg::Lifetime(_)))).then_some((shape, ty))
    }

    fn reader_token(&self, reader: &Function) -> Option<Type> {
        let Type::ResolvedPath(result) = self.resolve_type(reader.output.as_ref()?) else { return None };
        let [GenericArg::Type(Type::ResolvedPath(option)), GenericArg::Type(error)] = plain_args(&result)? else { return None };
        if self.renderer.path(&result) != "core::result::Result" || !self.displayable_call_error(error)
            || self.renderer.path(option) != "core::option::Option" { return None; }
        let [GenericArg::Type(Type::ResolvedPath(iter))] = plain_args(option)? else { return None };
        let name = self.renderer.path(iter);
        if self.mapping(&name).is_some() { return None; }
        let item = match plain_args(iter)? {
            [GenericArg::Lifetime(_)] => self.implementations.borrowed_iterator_items.get(&name)?,
            [GenericArg::Lifetime(_), GenericArg::Type(Type::ResolvedPath(arg))] if matches!(plain_args(arg), Some([])) => {
                let concrete = self.renderer.path(arg);
                let (item, bounds) = self.implementations.bounded_iterator_items.get(&name)?;
                // File has unconditional Read and Seek implementations; std rustdoc is optional.
                let documented = self.implementations.unconditional_traits.get(&concrete);
                if !(concrete == "std::fs::File" || self.implementations.is_concrete_value(&concrete)) || !bounds.iter().all(|bound|
                    (concrete == "std::fs::File" && matches!(bound.as_str(), "std::io::Read" | "std::io::Seek" | "core::io::seek::Seek"))
                        || documented.is_some_and(|traits| traits.contains(bound))) { return None; }
                item
            }
            _ => return None,
        };
        let Type::ResolvedPath(item) = self.resolve_type(item) else { return None };
        let [GenericArg::Type(token @ Type::ResolvedPath(record)), GenericArg::Type(error)] = plain_args(&item)? else { return None };
        let name = self.renderer.path(record);
        (self.renderer.path(&item) == "core::result::Result" && self.displayable_call_error(error)
            && matches!(plain_args(record), Some([] | [GenericArg::Lifetime(_)]))
            && self.mapping(&name).is_none() && self.implementations.mirror(&name).is_some()
            && self.implementations.struct_def(&name).is_some_and(|def| !def.generic)).then(|| token.clone())
    }

    /// The platform, iterator and each error are consumed in one call.
    pub(crate) fn fallible_borrowing_output(&self, function: &Function) -> Option<String> {
        let Type::ResolvedPath(result) = self.resolve_type(function.output.as_ref()?) else { return None };
        let [GenericArg::Type(Type::ResolvedPath(value)), GenericArg::Type(error)] = plain_args(&result)? else { return None };
        let name = self.renderer.path(value);
        (self.renderer.path(&result) == "core::result::Result" && self.displayable_call_error(error)
            && self.mapping(&name).is_none() && self.implementations.has_lifetime(&name)
            && plain_args(value)?.iter().all(|a| matches!(a, GenericArg::Lifetime(lt) if lt != "'static"))).then_some(name)
    }

    /// Moving the iterator through this method preserves its exact type and all its borrows.
    pub(crate) fn fallible_iterator_adaptor(&self, f: &Function) -> bool {
        if !f.dependency_builder_candidate() || f.deref_owner.is_some() || !f.params.is_empty()
            || !f.generics.is_empty() || !f.consts.is_empty() || f.has_other_bounds { return false; }
        let Some(Type::ResolvedPath(result)) = f.output.as_ref().map(|ty| self.resolve_type(ty)) else { return false };
        matches!(plain_args(&result), Some([GenericArg::Type(Type::Generic(ok)), GenericArg::Type(error)])
            if self.renderer.path(&result) == "core::result::Result" && ok == "Self" && self.displayable_call_error(error))
    }

    /// A yielded public record consists of an owner borrow and exactly one owned data record.
    pub(crate) fn platform_visit(&self, owner: &str, factory: &str, listing: &Function, iterator: &str) -> Option<PlatformVisit> {
        let Type::ResolvedPath(result) = self.implementations.borrowed_iterator_items.get(iterator)? else { return None };
        let [GenericArg::Type(Type::ResolvedPath(item)), GenericArg::Type(error)] = plain_args(result)? else { return None };
        if self.renderer.path(result) != "core::result::Result" || !self.displayable_call_error(error) && !self.boxed_dyn_error(error) { return None; }
        let item_name = self.renderer.path(item);
        if !matches!(self.mapping(&item_name), None | Some(Mapping::Keyed(_)))
            || !matches!(plain_args(item), Some([GenericArg::Lifetime(lt)]) if lt != "'static") { return None; }
        let record = self.implementations.struct_def(&item_name)?;
        let [a, b] = record.fields.as_slice() else { return None };
        let owner_ref = |ty: &Type| matches!(ty, Type::BorrowedRef { is_mutable: false, type_, .. }
            if matches!(&**type_, Type::ResolvedPath(path) if self.renderer.path(path) == owner && matches!(plain_args(path), Some([]))));
        let (field, payload) = if owner_ref(&a.1) { b } else if owner_ref(&b.1) { a } else { return None };
        let Type::ResolvedPath(path) = payload else { return None };
        let name = self.renderer.path(path);
        let data = self.implementations.struct_def(&name)?;
        if data.borrows || data.generic || !matches!(plain_args(path), Some([])) || self.mapping(&name).is_some()
            || self.implementations.mirror(&name).is_none() { return None; }
        Some(PlatformVisit {
            owner: owner.to_owned(), factory: factory.to_owned(), listing: listing.name.clone(),
            query: listing.params.first().map(|(name, _)| name.clone()), adaptor: None, field: field.clone(), payload: payload.clone(),
        })
    }

    // Error inherits Display, and Box<T> forwards Display to T.
    fn boxed_dyn_error(&self, ty: &Type) -> bool {
        let Type::ResolvedPath(path) = ty else { return false };
        let Some([GenericArg::Type(Type::DynTrait(object))]) = plain_args(path) else { return false };
        self.renderer.path(path) == "alloc::boxed::Box" && object.traits.iter().any(|bound|
            bound.generic_params.is_empty() && matches!(plain_args(&bound.trait_), Some([]))
                && self.renderer.path(&bound.trait_) == "core::error::Error")
    }

    /// An opaque iterator of byte sequences that can be copied while the native iterator is live.
    pub(crate) fn byte_iterator_item<'f>(&self, function: &'f Function) -> Option<&'f Type> {
        let Type::ImplTrait(bounds) = function.output.as_ref()? else { return None };
        if self.collected_paths.contains(&function.path) || function.header.is_unsafe || function.header.is_async
            || function.has_other_bounds || !function.generics.is_empty() || !function.consts.is_empty()
            || !function.params.iter().all(|(_, ty)| matches!(ty, Type::Primitive(p) if PRIMITIVES.contains(&p.as_str()))) { return None; }
        match function.receiver {
            Receiver::None if function.owner.is_none() => {}
            Receiver::Shared if function.scoped_receiver && matches!(self.owner_mapping(function),
                Some(Mapping::Handle | Mapping::Keyed(_) | Mapping::Owned | Mapping::Shared)) => {}
            _ => return None,
        }
        let item = self.collected_item(bounds)?;
        let bytes = match item {
            Type::BorrowedRef { is_mutable: false, type_, .. } => match type_.as_ref() {
                Type::Slice(element) => is_byte(element),
                Type::ResolvedPath(path) => matches!(plain_args(path), Some([])) && self.mapping(&self.renderer.path(path)) == Some(Mapping::Bytes),
                _ => false,
            },
            Type::ResolvedPath(path) => {
                let canonical = self.renderer.path(path);
                match (canonical.as_str(), plain_args(path)) {
                    ("std::ffi::os_str::OsString", Some([])) => self.mapping(&canonical).is_none(),
                    ("alloc::vec::Vec", Some([GenericArg::Type(element)])) => is_byte(element),
                    (_, Some([])) => self.mapping(&canonical) == Some(Mapping::Bytes),
                    _ => false,
                }
            }
            _ => false,
        };
        bytes.then_some(item)
    }

    /// A call-scoped traversal of a named iterator yielding fallible borrowed records or enums.
    pub(crate) fn visitor_item(&self, function: &Function) -> Option<(&Type, bool)> {
        if function.receiver != Receiver::Shared || !function.scoped_receiver || !function.params.is_empty()
            || function.has_other_bounds || !function.generics.is_empty() || !function.consts.is_empty()
            || !matches!(self.owner_mapping(function), Some(Mapping::Handle | Mapping::Keyed(_))) { return None; }
        let Type::ResolvedPath(result) = function.output.as_ref()? else { return None };
        let optional = self.renderer.path(result) == "core::option::Option";
        let source = if optional {
            let [GenericArg::Type(Type::ResolvedPath(source))] = plain_args(result)? else { return None };
            source
        } else { result };
        if !matches!(plain_args(source), Some([] | [GenericArg::Lifetime(_)])) { return None; }
        let path = self.renderer.path(source);
        if self.mapping(&path).is_some() { return None; }
        let Type::ResolvedPath(item) = self.implementations.borrowed_iterator_items.get(&path)? else { return None };
        if self.renderer.path(item) != "core::result::Result" { return None; }
        let [GenericArg::Type(token @ Type::ResolvedPath(path)), GenericArg::Type(error)] = plain_args(item)? else { return None };
        let canonical = self.renderer.path(path);
        (matches!(plain_args(path), Some([GenericArg::Lifetime(_)])) && self.displayable_call_error(error)
            && self.mapping(&canonical).is_none() && self.implementations.mirror(&canonical).is_some()
            && (self.implementations.enum_def(&canonical).is_some() || self.implementations.struct_def(&canonical).is_some()))
            .then_some((token, optional))
    }

    /// A terminal move of a concrete owned service exposes only unit or a fallible unit.
    pub(crate) fn consuming_unit_owner<'f>(&self, function: &'f Function) -> Option<&'f str> {
        let owner = function.owner.as_deref()?;
        if function.receiver != Receiver::Value || !function.scoped_receiver || !function.params.is_empty()
            || function.has_other_bounds || !function.generics.is_empty() || !function.consts.is_empty()
            || self.owner_mapping(function) != Some(Mapping::Owned) || !self.implementations.is_concrete_value(owner) {
            return None;
        }
        let unit = |ty: &Type| matches!(ty, Type::Tuple(parts) if parts.is_empty());
        function.output.as_ref().is_none_or(|ty| match self.resolve_type(ty) {
            Type::ResolvedPath(path) => self.renderer.path(&path) == "core::result::Result"
                && matches!(plain_args(&path), Some([GenericArg::Type(ok), GenericArg::Type(error)]) if unit(ok) && self.displayable_call_error(error)),
            ty => unit(&ty),
        }).then_some(owner)
    }

    /// A fallible record factory can borrow the primary handle until its result is copied.
    pub(crate) fn scoped_factory_handle(&self, function: &Function) -> Option<(usize, String)> {
        if function.receiver != Receiver::None || !function.scoped_receiver || function.has_other_bounds
            || !function.generics.is_empty() || !function.consts.is_empty() || self.owner_mapping(function).is_some() { return None; }
        let record = self.implementations.struct_def(function.owner.as_deref()?)?;
        let lifetime = record.call_lifetime.as_ref()?;
        let Type::ResolvedPath(result) = function.output.as_ref()? else { return None };
        if self.renderer.path(result) != "core::result::Result"
            || !matches!(plain_args(result), Some([GenericArg::Type(Type::Generic(name)), GenericArg::Type(error)]) if name == "Self" && self.displayable_call_error(error)) {
            return None;
        }
        let mut fields = record.fields.iter().filter(|(_, ty)| self.handle_reference(ty));
        let (_, Type::BorrowedRef { lifetime: Some(field_lt), type_: field, .. }) = fields.next()? else { return None };
        if field_lt != lifetime || fields.next().is_some() { return None; }
        let Type::ResolvedPath(field) = field.as_ref() else { return None };
        let handle = self.renderer.path(field);
        if !matches!(plain_args(field), Some([])) || !self.implementations.is_concrete_value(&handle) { return None; }
        let mut input = None;
        for (index, (_, ty)) in function.params.iter().enumerate() {
            match ty {
                Type::BorrowedRef { lifetime, is_mutable: false, type_ } if lifetime.as_deref() != Some("'static")
                    && matches!(type_.as_ref(), Type::ResolvedPath(path) if matches!(plain_args(path), Some([])) && self.renderer.path(path) == handle) => {
                    if input.replace(index).is_some() { return None; }
                }
                Type::Primitive(_) => {}
                Type::ResolvedPath(path) if matches!(plain_args(path), Some([])) => {
                    let name = self.renderer.path(path);
                    if !self.implementations.is_concrete_value(&name) || self.mapping(&name).is_some_and(|mapping| !mapping.is_data()) { return None; }
                }
                Type::ImplTrait(bounds) if function.independent_inputs.get(index) == Some(&true) => {
                    let [GenericBound::TraitBound { trait_, modifier: TraitBoundModifier::None, generic_params }] = bounds.as_slice() else { return None };
                    let [GenericArg::Type(Type::BorrowedRef { lifetime, is_mutable: false, type_ })] = plain_args(trait_)? else { return None };
                    let Type::ResolvedPath(target) = type_.as_ref() else { return None };
                    if !generic_params.is_empty() || self.renderer.path(trait_) != INTO || lifetime.as_deref() == Some("'static")
                        || !matches!(plain_args(target), Some([])) || self.mapping(&self.renderer.path(target)) != Some(Mapping::Bytes) { return None; }
                }
                _ => return None,
            }
        }
        input.map(|index| (index, handle))
    }

    /// The mirror type for a value method or a record factory returning bare `Self`.
    pub(crate) fn mirror_owner<'f>(&self, function: &'f Function) -> Option<&'f str> {
        let owner = function.owner.as_deref()?;
        if self.owner_mapping(function).is_some() || function.has_other_bounds {
            return None;
        }
        let record = self.implementations.struct_def(owner).is_some();
        let enumeration = self.implementations.enum_def(owner);
        match function.receiver {
            Receiver::None if record && matches!(&function.output, Some(Type::Generic(name)) if name == "Self") => {}
            Receiver::Shared if record || enumeration.is_some() => {}
            Receiver::Value if enumeration.is_some_and(EnumDef::fieldless_input)
                && self.implementations.implements_exactly(owner, "core::marker::Copy") => {}
            Receiver::Value if consuming_no_args(function)
                && enumeration.is_some_and(|def| !def.generic && !def.open && def.variants.iter().all(|v| v.constructible && v.fields != VariantFields::Hidden))
                && self.implementations.unconditional_traits.get(owner).is_some_and(|traits| traits.contains("core::marker::Copy")) => {}
            _ => return None,
        }
        // The call's input types must determine every declared type parameter.
        function.generics.keys()
            .all(|param| function.params.iter().any(|(_, ty)| matches!(ty, Type::Generic(name) if name == param)))
            .then_some(owner)
    }

    /// An option or a reconstructible record satisfies a sole `Into<T>` bound as `T` itself.
    fn identity_input_target(&self, bounds: &[GenericBound], allow_option: bool, independent: bool) -> Option<Type> {
        let [GenericBound::TraitBound { trait_, modifier: TraitBoundModifier::None, generic_params }] = bounds else { return None };
        if !generic_params.is_empty() || self.renderer.path(trait_) != INTO {
            return None;
        }
        let args = type_args(trait_);
        let [argument] = args.as_slice() else { return None };
        let target = self.resolve_type(argument);
        let Type::ResolvedPath(path) = &target else { return None };
        if self.renderer.path(path) != "core::option::Option" {
            return (independent && &target == *argument
                && self.borrowed_record(&target).is_some_and(|(_, def)| self.can_borrow_record(def))).then_some(target);
        }
        if !allow_option {
            return None;
        }
        // FFI borrows live for this call. Alias expansion substitutes types but cannot
        // prove the lifetime of a reference hidden behind an alias.
        if matches!(type_args(path).as_slice(), [Type::BorrowedRef { lifetime, .. }]
            if lifetime.as_deref() == Some("'static") || &target != *argument) {
            return None;
        }
        if &target != *argument && self.borrowed_record(&target).is_some() {
            return None;
        }
        Some(target)
    }

    /// A direct or optional by-value record with an external lifetime.
    fn borrowed_record<'t>(&self, ty: &'t Type) -> Option<(&'t Path, &StructDef)> {
        let Type::ResolvedPath(path) = ty else { return None };
        let path = if self.renderer.path(path) == "core::option::Option" {
            let Type::ResolvedPath(inner) = *type_args(path).first()? else { return None };
            inner
        } else {
            path
        };
        let canonical = self.renderer.path(path);
        let def = self.implementations.struct_def(&canonical)?;
        (def.borrows && !self.types.contains_key(&canonical)).then_some((path, def))
    }

    /// Whether all of the record's borrows can point directly into its owned FFI fields.
    #[must_use]
    pub fn can_borrow_record(&self, def: &StructDef) -> bool {
        let Some(lifetime) = &def.call_lifetime else { return false };
        def.constructible && def.fields.iter().all(|(_, ty)| match ty {
            Type::Primitive(name) => PRIMITIVES.contains(&name.as_str()),
            Type::BorrowedRef { lifetime: Some(field), is_mutable: false, type_ } if field == lifetime => match type_.as_ref() {
                Type::Primitive(name) => name == "str",
                Type::Slice(element) => is_byte(element),
                Type::ResolvedPath(path) => {
                    let canonical = self.renderer.path(path);
                    self.types.get(&canonical) == Some(&Mapping::Bytes)
                        && (!self.implementations.documents(&canonical)
                            || self.implementations.implements_exactly(&format!("&{canonical}"), FROM_BYTES))
                }
                _ => false,
            },
            _ => false,
        })
    }

    /// A directly supplied record whose native fields are one concrete owned service.
    pub(crate) fn service_record(&self, ty: &Type) -> Option<(String, &StructDef, String)> {
        let Type::ResolvedPath(path) = ty else { return None };
        let canonical = self.renderer.path(path);
        let def = self.implementations.struct_def(&canonical)?;
        let parameter = def.sole_type_parameter.as_ref()?;
        if !def.constructible || self.types.contains_key(&canonical) || def.fields.is_empty()
            || !def.fields.iter().all(|(_, ty)| matches!(ty, Type::Generic(name) if name == parameter)) { return None; }
        let [GenericArg::Type(Type::ResolvedPath(inner))] = plain_args(path)? else { return None };
        let service = self.renderer.path(inner);
        if !matches!(plain_args(inner), Some([])) || self.types.get(&service) != Some(&Mapping::Owned)
            || !self.implementations.is_concrete_value(&service) { return None; }
        Some((self.implementations.nameable(&canonical)?, def, service))
    }

    /// A path reference that can borrow a locally decoded `PathBuf`, optionally absent.
    pub(crate) fn path_field(&self, ty: &Type, lifetime: &str) -> Option<bool> {
        let (ty, optional) = match ty {
            Type::ResolvedPath(p) if self.renderer.path(p) == "core::option::Option" => {
                let [GenericArg::Type(inner)] = plain_args(p)? else { return None };
                (inner, true)
            }
            other => (other, false),
        };
        let Type::BorrowedRef { lifetime: Some(lt), is_mutable: false, type_ } = ty else { return None };
        let Type::ResolvedPath(path) = type_.as_ref() else { return None };
        let canonical = self.renderer.path(path);
        (lt == lifetime && canonical == "std::path::Path" && self.mapping(&canonical) == Some(Mapping::Path)).then_some(optional)
    }

    /// A direct by-value record with fresh path borrows and otherwise owned fields.
    pub(crate) fn path_record(&self, ty: &Type) -> Option<(String, &StructDef)> {
        let Type::ResolvedPath(path) = ty else { return None };
        let canonical = self.renderer.path(path);
        let def = self.implementations.struct_def(&canonical)?;
        let lifetime = def.call_lifetime.as_deref()?;
        if !def.constructible || self.types.contains_key(&canonical)
            || !plain_args(path)?.iter().all(|a| matches!(a, GenericArg::Lifetime(lt) if lt == "'_")) { return None; }
        let mut borrows_path = false;
        for (_, field) in &def.fields {
            if self.path_field(field, lifetime).is_some() { borrows_path = true; continue; }
            match field {
                Type::Primitive(name) if PRIMITIVES.contains(&name.as_str()) => {}
                Type::ResolvedPath(p) if matches!(plain_args(p), Some([]))
                    && !self.implementations.has_lifetime(&self.renderer.path(p)) => {}
                Type::ResolvedPath(p) if self.renderer.path(p) == "alloc::vec::Vec" && matches!(plain_args(p),
                    Some([GenericArg::Type(Type::ResolvedPath(elem))]) if self.renderer.path(elem) == "std::path::PathBuf"
                        && self.mapping("std::path::PathBuf") == Some(Mapping::Path)) => {}
                _ => return None,
            }
        }
        borrows_path.then_some((canonical, def))
    }

    /// The mapping of a canonical type path, if any.
    #[must_use]
    pub fn mapping(&self, canonical: &str) -> Option<Mapping> {
        self.types.get(canonical).cloned()
    }

    /// The unique configured byte destination of an owned opaque result, and its public path.
    pub(crate) fn byte_destination(&self, ty: &Type) -> Option<(&str, String)> {
        let Type::ResolvedPath(path) = ty else { return None };
        let source = self.renderer.path(path);
        if self.types.contains_key(&source) || !plain_args(path)?.iter().all(|arg| matches!(arg, GenericArg::Lifetime(_))) { return None; }
        let mut choices = self.implementations.from_opaque.get(&source)?.iter().filter(|(dest, _)| self.types.get(*dest) == Some(&Mapping::Bytes));
        let (dest, public) = choices.next()?;
        if choices.next().is_some() { return None; }
        Some((dest, self.implementations.path_from_root(public.as_deref()?)?))
    }

    /// The same conversion can consume a clone of a concrete, immutably borrowed value.
    pub(crate) fn cloned_byte_destination(&self, referent: &Type) -> Option<(&str, String)> {
        let Type::ResolvedPath(path) = referent else { return None };
        if !matches!(plain_args(path), Some([])) || !self.concrete_clone(&self.renderer.path(path)) { return None; }
        self.byte_destination(referent)
    }

    pub(crate) fn concrete_clone(&self, canonical: &str) -> bool {
        !self.implementations.is_generic(canonical) && self.implementations.cloneable_types.contains(canonical)
    }

    /// A concrete service or runtime handle can be detached by cloning its immutable referent.
    pub(crate) fn cloneable_service(&self, referent: &Type, function: &Function) -> Option<String> {
        if !matches!(function.receiver, Receiver::None | Receiver::Shared) || !function.generics.is_empty()
            || !self.can_choose_local_input(function) { return None; }
        let target = match referent {
            Type::ResolvedPath(path) if matches!(plain_args(path), Some([])) => self.renderer.path(path),
            Type::Generic(name) if name == "Self" => function.owner.clone()?,
            _ => return None,
        };
        (matches!(self.types.get(&target), Some(Mapping::Owned | Mapping::Handle))
            && self.concrete_clone(&target)
            // Alias expansion can erase lifetime specializations on a factory argument.
            && function.params.iter().all(|(_, ty)| self.resolve_type(ty) == *ty)).then_some(target)
    }

    /// Whether a record, enum or owned service already claims a generated type name.
    pub(crate) fn claims_type_name(&self, name: &str) -> bool {
        self.implementations.mirrors.values().any(|existing| existing == name)
            || self.types.iter().any(|(path, mapping)| matches!(mapping, Mapping::Owned | Mapping::Shared)
                && mirror_name(path).as_deref() == Some(name))
    }

    /// The paths the type map maps as keyed, keyless types included.
    pub fn keyed_types(&self) -> impl Iterator<Item = &str> {
        self.types.iter().filter(|(_, mapping)| matches!(mapping, Mapping::Keyed(_))).map(|(path, _)| path.as_str())
    }

    /// Checks the type map's keyed mappings: their placeholders, a handle behind `handle`, and a
    /// primitive key or one with a mapping that is neither a handle nor keyed (E4), and a `key_of`
    /// that names `{value}` exactly once. A keyless entry has neither `key` nor `key_of`, and its
    /// `rebuild` has no `{key}`.
    ///
    /// # Errors
    ///
    /// The first malformed entry, with the reason.
    pub fn validate(&self) -> Result<(), String> {
        for (path, mapping) in &self.types {
            if mapping == &Mapping::Shared && !self.implementations.is_shared_alias(path) {
                return Err(format!("type map entry {path}: shared requires a named non-generic alias to Arc<T>"));
            }
            if mapping == &Mapping::Owned && self.implementations.has_lifetime(path) {
                return Err(format!("type map entry {path}: owned services cannot borrow an external lifetime"));
            }
            let Mapping::Keyed(keyed) = mapping else { continue };
            let keyless = keyed.key.is_none();
            let problem = if keyless && (!keyed.rebuild.contains(HANDLE_PLACEHOLDER) || keyed.rebuild.contains(KEY_PLACEHOLDER)) {
                Some("`rebuild` without `key` needs `{handle}` and no `{key}`".to_owned())
            } else if !keyless && (!keyed.rebuild.contains(HANDLE_PLACEHOLDER) || !keyed.rebuild.contains(KEY_PLACEHOLDER)) {
                Some("`rebuild` needs `{handle}` and `{key}`".to_owned())
            } else if keyless && keyed.key_of.is_some() {
                Some("`key_of` needs `key`".to_owned())
            } else if !keyless && keyed.key_of.as_deref().is_none_or(|key_of| key_of.matches(VALUE_PLACEHOLDER).count() != 1) {
                Some("`key_of` needs `{value}` exactly once: it stands for the expression producing the value".to_owned())
            } else if self.types.get(&keyed.handle) != Some(&Mapping::Handle) {
                Some(format!("`handle` names `{}`, which is not mapped as `handle`", keyed.handle))
            } else {
                keyed
                    .key
                    .as_deref()
                    .filter(|key| !PRIMITIVES.contains(key) && !self.types.get(*key).is_some_and(Mapping::is_data))
                    .map(|key| format!("`key` names `{key}`, which needs a primitive type or a mapping that is neither a handle nor keyed"))
            };
            if let Some(problem) = problem {
                return Err(format!("type map entry `{path}`: {problem}"));
            }
        }
        Ok(())
    }

    /// Canonical paths of the types mapped to the runtime handle.
    pub fn handles(&self) -> impl Iterator<Item = &str> {
        self.types.iter().filter(|(_, mapping)| **mapping == Mapping::Handle).map(|(path, _)| path.as_str())
    }

    /// How a generic parameter's bounds are satisfied: a converting trait whose target is mapped,
    /// or a trait rustdoc lists a mapped type as implementing. The value must satisfy every bound,
    /// so a conversion one bound offers counts only when each other bound offers the same one or
    /// is a std trait its std carrier implements; `?Sized` relaxes rather than constrains and is
    /// skipped.
    #[must_use]
    pub fn conversion(&self, bounds: &[GenericBound]) -> Option<Conversion> {
        let traits: Vec<&Path> = bounds
            .iter()
            .filter_map(|bound| match bound {
                GenericBound::TraitBound { trait_, modifier, .. } if *modifier != TraitBoundModifier::Maybe => Some(trait_),
                _ => None,
            })
            .collect();
        traits.iter().filter_map(|trait_| self.offered(trait_)).find(|conversion| traits.iter().all(|trait_| self.accepts(trait_, conversion)))
    }

    /// The conversion one bound offers on its own; an `Into` or `TryInto` of a borrowed target
    /// takes what [`Self::borrowed_target`] picks.
    fn offered(&self, trait_: &Path) -> Option<Conversion> {
        let canonical = self.renderer.path(trait_);
        if CONVERTING.contains(&canonical.as_str()) {
            let arguments = type_args(trait_);
            let [target] = arguments.as_slice() else { return None };
            if (canonical == INTO || canonical == TRY_INTO)
                && let Type::BorrowedRef { is_mutable: false, type_: inner, .. } = target
            {
                return self.borrowed_target(canonical == TRY_INTO, target, inner);
            }
            let borrowed = CONVERTING[..2].contains(&canonical.as_str());
            return self.carrier(target).map(|mapping| Conversion { mapping, borrowed });
        }
        self.implemented(&canonical)
    }

    /// The value an `Into<&T>` or `TryInto<&T>` bound takes: `&str` for `TryInto<&T>` when rustdoc
    /// shows `&T` implementing `TryFrom<&str>`, and `&[u8]` when `T` maps to `bytes` and `&T`
    /// implements `From<&[u8]>`, which a type from a crate without rustdoc, such as bstr's, is
    /// assumed to.
    fn borrowed_target(&self, fallible: bool, target: &Type, inner: &Type) -> Option<Conversion> {
        let rendered = self.renderer.ty(target);
        if fallible && self.implementations.implements_exactly(&rendered, TRY_FROM_STR) {
            return Some(Conversion { mapping: Mapping::String, borrowed: true });
        }
        let Type::ResolvedPath(path) = inner else { return None };
        let canonical = self.renderer.path(path);
        let from_bytes = !self.implementations.documents(&canonical) || self.implementations.implements_exactly(&rendered, FROM_BYTES);
        (self.types.get(&canonical) == Some(&Mapping::Bytes) && from_bytes).then_some(Conversion { mapping: Mapping::Bytes, borrowed: true })
    }

    /// Whether `trait_` holds for the value `conversion` passes.
    fn accepts(&self, trait_: &Path, conversion: &Conversion) -> bool {
        self.offered(trait_).as_ref() == Some(conversion) || carrier_implements(&self.renderer.path(trait_), conversion)
    }

    /// The mapping of the type a converting bound targets.
    fn carrier(&self, target: &Type) -> Option<Mapping> {
        match target {
            Type::Primitive(name) if name == "str" => Some(Mapping::String),
            Type::Slice(element) if is_byte(element) => Some(Mapping::Bytes),
            Type::ResolvedPath(path) => {
                let canonical = self.renderer.path(path);
                match (canonical.as_str(), type_args(path).as_slice()) {
                    ("alloc::vec::Vec", [Type::Primitive(byte)]) if byte == "u8" => Some(Mapping::Bytes),
                    _ => self.types.get(&canonical).filter(|mapping| mapping.is_data()).cloned(),
                }
            }
            _ => None,
        }
    }

    /// The best conversion through a type rustdoc lists as implementing `trait_path`: borrowed std
    /// carriers first, then owned ones, then mapped types.
    fn implemented(&self, trait_path: &str) -> Option<Conversion> {
        self.implementations
            .implementers(trait_path)
            .filter_map(|implementer| self.implementer(implementer))
            // Only a custom mapping constructs the documented reader itself. The standard
            // slice reader is checked at the parameter, where its lifetime and uses are known.
            .filter(|(_, conversion)| trait_path != READ || matches!(conversion.mapping, Mapping::Custom(_)))
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, conversion)| conversion)
    }

    /// The conversion through one implementing type, with its rank.
    fn implementer(&self, implementer: &str) -> Option<(u8, Conversion)> {
        let carrier = |mapping: Mapping, borrowed: bool| Some((u8::from(!borrowed), Conversion { mapping, borrowed }));
        match implementer {
            "str" | "&str" => carrier(Mapping::String, true),
            "[u8]" | "&[u8]" => carrier(Mapping::Bytes, true),
            "alloc::string::String" => carrier(Mapping::String, false),
            "alloc::vec::Vec<u8>" => carrier(Mapping::Bytes, false),
            _ => self
                .types
                .get(implementer)
                .filter(|mapping| mapping.is_data())
                .map(|mapping| (2, Conversion { mapping: mapping.clone(), borrowed: false })),
        }
    }

    /// Every blocker: const generic parameters, which the facade has no value for, the receiver,
    /// then each parameter in order, then the result.
    fn blockers(&self, function: &Function, factory_handle: Option<usize>) -> Vec<Reason> {
        if function.header.is_async || function.header.is_unsafe {
            return vec![Reason::new(Category::Unsupported, if function.header.is_async { "async" } else { "unsafe" })];
        }
        let consts = function.consts.iter().map(|(name, _)| Reason::new(Category::Generic, format!("const generic parameter `{name}`")));
        let receiver = self.receiver(function).err().or_else(|| self.builder(function));
        let parameters = function.params.iter().enumerate().filter_map(|(index, (name, ty))| {
            if factory_handle == Some(index) { return None; }
            self.input(ty, function, function.independent_inputs.get(index) == Some(&true)).err().map(|reason| reason.in_parameter(name))
        });
        consts.chain(receiver).chain(parameters).chain(self.output_blocker(function)).collect()
    }

    /// Check the declared result as ordinary FFI data, before a visitor or collection projection.
    pub(crate) fn output_blocker(&self, function: &Function) -> Option<Reason> {
        function.output.as_ref().and_then(|ty| self.value(ty, function, Position::Output).err())
    }

    /// A by-value method of a keyed type that returns the type would lose its change.
    fn builder(&self, function: &Function) -> Option<Reason> {
        let owner = function.owner.as_deref()?;
        let keyed = matches!(self.owner_mapping(function), Some(Mapping::Keyed(_)));
        (keyed && function.receiver == Receiver::Value && function.output.as_ref().is_some_and(|output| self.returns_type(output, owner)))
            .then(|| Reason::new(Category::Builder, "returns a modified copy its key cannot carry").about(Some(owner)))
    }

    /// Whether `ty`, through `Result` and `Option`, is `Self` or the type at `path`.
    fn returns_type(&self, ty: &Type, path: &str) -> bool {
        match ty {
            Type::Generic(name) => name == "Self",
            Type::ResolvedPath(resolved) => {
                let canonical = self.renderer.path(resolved);
                canonical == path
                    || (matches!(canonical.as_str(), "core::result::Result" | "core::option::Option")
                        && type_args(resolved).first().is_some_and(|inner| self.returns_type(inner, path)))
            }
            _ => false,
        }
    }

    /// Whether a consuming method returns any type mapped to the primary handle.
    fn returns_handle(&self, ty: &Type) -> bool {
        let Type::ResolvedPath(path) = ty else { return false };
        let canonical = self.renderer.path(path);
        if matches!(canonical.as_str(), "core::result::Result" | "core::option::Option") {
            return type_args(path).first().is_some_and(|inner| self.returns_handle(inner));
        }
        self.types.get(&canonical) == Some(&Mapping::Handle)
    }

    fn owner_mapping(&self, function: &Function) -> Option<Mapping> {
        [&function.owner, &function.owner_public].into_iter().flatten().find_map(|path| self.types.get(path).cloned())
    }

    /// A direct move into a separate concrete, already available owned service.
    pub(crate) fn transfer_target(&self, function: &Function) -> Option<String> {
        if function.receiver != Receiver::Value || !function.params.is_empty() || function.has_other_bounds
            || !function.generics.is_empty() || !function.consts.is_empty() { return None; }
        let source = function.owner.as_deref()?;
        let Type::ResolvedPath(path) = function.output.as_ref()? else { return None };
        let target = self.renderer.path(path);
        (target != source && matches!(plain_args(path), Some([])) && self.types.get(&target) == Some(&Mapping::Owned)
            && self.implementations.is_concrete_value(source) && self.implementations.is_concrete_value(&target)).then_some(target)
    }

    /// A root type eligible for native ownership because a consumer can use its hidden state.
    /// Keep public records as data whenever either direction already works.
    pub(crate) fn retained_result_name(&self, function: &Function) -> Option<&str> {
        let source = function.owner.as_deref()?;
        let facts = self.implementations;
        if self.types.contains_key(source) || self.has_opaque_data_conversion(source) || !facts.is_concrete_value(source)
            || facts.shareable_types.get(source) != Some(&0) || source.split("::").next() != facts.root.as_deref() { return None; }
        match function.receiver {
            Receiver::Value => {
                let target = self.transfer_target(function)?;
                if !facts.enum_def(source)?.variants.iter().flat_map(|v| v.fields.types()).any(|ty|
                    matches!(ty, Type::ResolvedPath(path) if matches!(plain_args(path), Some([])) && self.renderer.path(path) == target)) {
                    return None;
                }
            }
            Receiver::Shared if function.scoped_receiver && function.params.is_empty() && !function.has_other_bounds
                && function.generics.is_empty() && function.consts.is_empty() => {
                let def = facts.struct_def(source)?;
                let output = function.output.as_ref()?;
                let scalar = match output {
                    Type::ResolvedPath(path) if self.renderer.path(path) == "core::option::Option" => {
                        let [GenericArg::Type(inner)] = plain_args(path)? else { return None };
                        inner
                    }
                    other => other,
                };
                if !matches!(scalar, Type::Primitive(name) if PRIMITIVES.contains(&name.as_str())) || def.fields.is_empty()
                    || self.recorded(source, def, function, Position::Output).is_ok()
                    || self.recorded(source, def, function, Position::Input).is_ok() { return None; }
            }
            _ => return None,
        }
        self.available_record_name(source)
    }

    fn available_record_name(&self, source: &str) -> Option<&str> {
        let name = self.implementations.mirror(source)?;
        let claimed = self.types.iter().any(|(path, mapping)| matches!(mapping, Mapping::Owned | Mapping::Shared | Mapping::Handle)
            && self.service_name(path).as_deref() == Some(name));
        (!claimed).then_some(name)
    }

    /// Fall back to field access only when the complete record has no working data representation.
    pub(crate) fn record_field_service(&self, source: &str, producer: &Function) -> Option<(&str, Vec<(String, Type)>)> {
        let (public, exposed) = self.implementations.field_records.get(source)?;
        if self.types.contains_key(source) || self.has_opaque_data_conversion(source) { return None; }
        let def = self.implementations.struct_def(source)?;
        if [Position::Input, Position::Output].into_iter().any(|position| self.recorded(source, def, producer, position).is_ok()) {
            return None;
        }
        let name = self.available_record_name(source)?;
        let fields: Vec<_> = def.fields.iter().filter(|(field, ty)| {
            exposed.contains(field) && self.copyable_field(ty, &mut BTreeSet::new(), false)
                && !self.exclude_paths.iter().any(|prefix| is_under(&format!("{public}::{field}"), prefix))
        }).cloned().collect();
        (!fields.is_empty()).then_some((name, fields))
    }

    /// The target and shadowed method names of the documented deref under an Arc alias.
    fn shared_deref_target(&self, source: &str) -> Option<(Path, &BTreeSet<String>)> {
        let Type::ResolvedPath(wrapper) = self.implementations.shared_pointee(source)? else { return None };
        if self.mapping(&wrapper.path).is_some() { return None; }
        let reserved = self.implementations.argument_derefs.get(&wrapper.path)?.as_ref()?;
        let [GenericArg::Type(Type::ResolvedPath(target))] = plain_args(&wrapper)? else { return None };
        Some((target.clone(), reserved))
    }

    /// Follow a single unconditional, concrete Deref edge and keep the target borrow inside the call.
    pub(crate) fn dependency_methods(&self, source: &str) -> Vec<Function> {
        let Some((Mapping::Owned, public)) = self.implementations.services.get(source) else { return Vec::new() };
        let Some(direct) = self.implementations.dependency_inherent.get(source) else { return Vec::new() };
        // Check the declaring crate's path before a re-export or Deref changes the owner.
        let eligible = |method: &Function| method.dependency_method()
            && !method.owner.as_ref().is_some_and(|owner| self.excludes(&format!("{owner}::{}", method.name)));
        let mut methods: Vec<_> = direct.iter().filter(|f| eligible(f)).cloned().collect();
        let mut targets = self.implementations.deref_sources.iter().filter_map(|(target, sources)| sources.contains(source).then_some(target));
        let Some(readers) = targets.next().and_then(|target| self.implementations.dependency_inherent.get(target)) else { return methods };
        if targets.next().is_some() { return methods; }
        let reserved: BTreeSet<_> = direct.iter().map(|f| pascal(&f.name)).collect();
        for reader in readers.iter().filter(|f| f.receiver == Receiver::Shared && eligible(f) && !reserved.contains(&pascal(&f.name))) {
            methods.push(Function {
                deref_owner: reader.owner_public.clone(),
                owner_public: Some(public.clone()),
                owner: Some(source.to_owned()),
                path: format!("{public}::{}", reader.name),
                ..reader.clone()
            });
        }
        methods
    }

    /// A retained Arc may lend its concrete target to the same readers as an owned dependency service.
    pub(crate) fn shared_dependency_readers(&self, source: &str) -> Vec<Function> {
        let Some(public) = self.inferred_service_path(source) else { return Vec::new() };
        let Some((target, reserved)) = self.shared_deref_target(source) else { return Vec::new() };
        if !matches!(plain_args(&target), Some([])) || (self.mapping(&target.path).is_some() && self.inferred_service_path(&target.path).is_none()) {
            return Vec::new();
        }
        self.dependency_methods(&target.path).into_iter().filter_map(|mut reader| {
            if reader.receiver != Receiver::Shared || reserved.contains(&pascal(&reader.name))
                || self.excludes(&reader.path) { return None; }
            reader.deref_owner = reader.deref_owner.or(reader.owner_public);
            reader.owner = Some(source.to_owned());
            reader.owner_public = Some(public.to_owned());
            reader.path = format!("{public}::{}", reader.name);
            Some(reader)
        }).collect()
    }

    /// Copy documented fields through `Arc<Wrapper<Record<T>>>` without naming the record in the facade.
    pub(crate) fn shared_record_fields(&self, source: &str) -> Option<Vec<(String, Type)>> {
        let facts = self.implementations;
        let alias = self.inferred_service_path(source)?;
        let (record, _) = self.shared_deref_target(source)?;
        if self.mapping(&record.path).is_some() { return None; }
        let [GenericArg::Type(value)] = plain_args(&record)? else { return None };
        let def = facts.struct_def(&record.path)?;
        let readable = facts.generic_field_records.get(&record.path)?;
        let bindings = BTreeMap::from([(def.sole_type_parameter.clone()?, value.clone())]);
        let public = facts.path_from_root(&def.public);
        let mut fields = Vec::new();
        for (field, ty) in &def.fields {
            if !readable.contains(field) || [Some(alias), Some(&def.public), Some(&record.path), public.as_deref()]
                .into_iter().flatten().any(|path| self.exclude_paths.iter().any(|prefix| is_under(&format!("{path}::{field}"), prefix))) { continue; }
            let ty = substitute(ty, &bindings);
            if self.copyable_field(&ty, &mut BTreeSet::new(), false) { fields.push((field.clone(), ty)); }
        }
        (!fields.is_empty()).then_some(fields)
    }

    /// The data for a repeatable callback contains no borrowed or specialized value.
    pub(crate) fn callback_value(&self, ty: &Type) -> bool {
        let ty = self.resolve_type(ty);
        match &ty {
            Type::Primitive(n) => PRIMITIVES.contains(&n.as_str()),
            Type::ResolvedPath(p) if self.renderer.path(p) == "core::option::Option" =>
                matches!(plain_args(p), Some([GenericArg::Type(inner)]) if self.callback_value(inner)),
            Type::ResolvedPath(p) if matches!(plain_args(p), Some([])) => {
                let name = self.renderer.path(p);
                let facts = self.implementations;
                if self.mapping(&name).is_some() || facts.mirror(&name).is_none() || !facts.is_concrete_value(&name) { return false; }
                let permitted = |public: &str, member: &str| {
                    let root = facts.path_from_root(public);
                    [Some(name.as_str()), Some(public), root.as_deref()].into_iter().flatten().all(|p|
                        !self.excludes(p) && !self.excludes(&format!("{p}::{member}")))
                };
                if let Some(def) = facts.struct_def(&name) {
                    !def.generic && !def.borrows && def.constructible && def.fields.iter().all(|(field, ty)|
                        permitted(&def.public, field) && self.callback_value(ty))
                } else {
                    facts.enum_def(&name).is_some_and(|def| !def.open && !def.generic && def.variants.iter().all(|v| {
                        let field = |n: &str, ty: &Type| permitted(&def.public, &format!("{}::{n}", v.name)) && self.callback_value(ty);
                        v.constructible && permitted(&def.public, &v.name) && match &v.fields {
                            VariantFields::Unit => true,
                            VariantFields::Tuple(types) => types.iter().enumerate().all(|(i, ty)| field(&i.to_string(), ty)),
                            VariantFields::Named(fields) => fields.iter().all(|(n, ty)| field(n, ty)),
                            VariantFields::Hidden => false,
                        }
                    }))
                }
            }
            _ => false,
        }
    }

    /// A retained field must copy in full through a shared borrow, including every nested field.
    fn copyable_field(&self, ty: &Type, visiting: &mut BTreeSet<String>, enum_payloads: bool) -> bool {
        match ty {
            Type::Primitive(name) => PRIMITIVES.contains(&name.as_str()),
            Type::Tuple(items) => !items.is_empty() && items.iter().all(|ty| self.copyable_field(ty, visiting, enum_payloads)),
            Type::ResolvedPath(path) => {
                let canonical = self.renderer.path(path);
                if let Some(mapping) = self.mapping(&canonical) {
                    return matches!(plain_args(path), Some([])) && matches!(mapping, Mapping::Bytes | Mapping::Path | Mapping::String | Mapping::Custom(_));
                }
                match (canonical.as_str(), plain_args(path)) {
                    ("core::option::Option" | "alloc::vec::Vec", Some([GenericArg::Type(inner)])) => self.copyable_field(inner, visiting, enum_payloads),
                    ("std::ffi::os_str::OsString", Some([])) => true,
                    (_, Some([])) => self.copyable_field_mirror(&canonical, visiting, enum_payloads),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn copyable_field_mirror(&self, path: &str, visiting: &mut BTreeSet<String>, enum_payloads: bool) -> bool {
        let facts = self.implementations;
        if facts.mirror(path).is_none() || !facts.is_concrete_value(path) || !visiting.insert(path.to_owned()) {
            return false;
        }
        let complete = if let Some(def) = facts.struct_def(path) {
            facts.field_records.get(path).is_some_and(|(public, fields)| {
                !def.fields.is_empty() && fields.len() == def.fields.len() && def.fields.iter().all(|(field, ty)| {
                    !self.exclude_paths.iter().any(|prefix| is_under(&format!("{public}::{field}"), prefix)) && self.copyable_field(ty, visiting, enum_payloads)
                })
            })
        } else {
            facts.enum_def(path).is_some_and(|def| !def.open && !def.variants.is_empty() && def.variants.iter().all(|variant| {
                variant.fields.is_empty() || (enum_payloads && variant.fields != VariantFields::Hidden
                    && variant.fields.types().into_iter().all(|ty| self.copyable_field(ty, visiting, enum_payloads)))
            }))
        };
        visiting.remove(path);
        complete
    }

    pub(crate) fn retain_result(&mut self, source: &str, name: &str) {
        self.infer_as(source, Mapping::Owned, Some(name), false);
    }

    /// The value returned by a shared dependency reader taking one reconstructible record.
    fn record_query_result<'f>(&self, method: &'f Function) -> Option<&'f Type> {
        let [(_, Type::ResolvedPath(input))] = method.params.as_slice() else { return None };
        if method.receiver != Receiver::Shared || !method.dependency_method() { return None; }
        match plain_args(input)? {
            [] => {}
            [GenericArg::Lifetime(lifetime)] if lifetime != "'static" => {}
            _ => return None,
        }
        let input = self.renderer.path(input);
        if self.mapping(&input).is_some() || !self.can_borrow_record(self.implementations.struct_def(&input)?) { return None; }
        match method.output.as_ref()? {
            Type::ResolvedPath(path) if self.renderer.path(path) == "core::option::Option" => {
                let [GenericArg::Type(inner)] = plain_args(path)? else { return None };
                Some(inner)
            }
            other => Some(other),
        }
    }

    /// A shared method can take a fresh record view and return a complete, independently owned record.
    pub(crate) fn dependency_record_reader(&self, method: &Function) -> bool {
        let Some(value @ Type::ResolvedPath(path)) = self.record_query_result(method) else { return false };
        let output = self.renderer.path(path);
        matches!(plain_args(path), Some([])) && self.mapping(&output).is_none()
            && self.implementations.struct_def(&output).is_some() && self.copyable_field(value, &mut BTreeSet::new(), true)
    }

    /// Copy a single-lifetime answer before either the query or the receiver goes out of scope.
    pub(crate) fn dependency_view_reader(&self, method: &Function) -> bool {
        let Some(Type::ResolvedPath(path)) = self.record_query_result(method) else { return false };
        let output = self.renderer.path(path);
        let facts = self.implementations;
        if self.mapping(&output).is_some() || !matches!(plain_args(path), Some([] | [GenericArg::Lifetime(_)])) { return false; }
        let (Some(def), Some(fields), Some(public)) = (facts.struct_def(&output), facts.generic_field_records.get(&output), facts.nameable(&output))
            else { return false };
        def.call_lifetime.is_some() && !def.fields.is_empty() && fields.len() == def.fields.len()
            && def.fields.iter().all(|(name, ty)| {
                ![&output, &def.public, &public].iter().any(|owner| self.excludes(&format!("{owner}::{name}"))) && self.copied_view_field(ty)
            })
    }

    fn copied_view_field(&self, ty: &Type) -> bool {
        let target = match ty {
            Type::BorrowedRef { is_mutable: false, type_, .. } => type_.as_ref(),
            Type::ResolvedPath(path) if self.renderer.path(path) == "core::option::Option" => {
                return matches!(plain_args(path), Some([GenericArg::Type(inner)]) if self.copied_view_field(inner));
            }
            Type::ResolvedPath(path) if self.renderer.path(path) == "alloc::borrow::Cow" => {
                let args = type_args(path);
                let [target] = args.as_slice() else { return false };
                *target
            }
            other => return self.copyable_field(other, &mut BTreeSet::new(), true),
        };
        match target {
            Type::Primitive(name) => name == "str" || PRIMITIVES.contains(&name.as_str()),
            Type::Slice(element) => is_byte(element),
            Type::ResolvedPath(path) => matches!(plain_args(path), Some([])) && self.mapping(&self.renderer.path(path)) == Some(Mapping::Bytes),
            _ => false,
        }
    }

    /// A value query rebuilds its receiver and copies the answer before that receiver goes out of scope.
    pub(crate) fn dependency_mirror_query(&self, method: &Function) -> bool {
        if !method.params.is_empty() || self.mirror_owner(method).is_none()
            || !(method.dependency_method() || method.dependency_builder_candidate()) { return false; }
        let Some(output) = method.output.as_ref().map(|ty| self.resolve_type(ty)) else { return false };
        let value = match &output {
            Type::ResolvedPath(path) if self.renderer.path(path) == "core::option::Option" => {
                let Some([GenericArg::Type(inner)]) = plain_args(path) else { return false };
                inner
            }
            other => other,
        };
        match value {
            Type::Primitive(name) => PRIMITIVES.contains(&name.as_str()),
            Type::BorrowedRef { is_mutable: false, type_, .. } => matches!(type_.as_ref(), Type::Primitive(name) if name == "str")
                || matches!(type_.as_ref(), Type::Slice(element) if is_byte(element)),
            Type::ResolvedPath(path) => {
                let canonical = self.renderer.path(path);
                if self.mapping(&canonical).is_some() { return false; }
                match plain_args(path) {
                    Some([]) => self.implementations.is_concrete_value(&canonical)
                        && self.implementations.enum_def(&canonical).is_some_and(|def| !def.variants.is_empty() && def.fieldless_input()),
                    Some([GenericArg::Type(Type::Primitive(integer))]) => canonical == "core::ops::range::Range" && ffi_integer(integer),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn dependency_reader_input(&self, ty: &Type) -> bool {
        match ty {
            Type::Primitive(name) => PRIMITIVES.contains(&name.as_str()),
            Type::ResolvedPath(path) if matches!(plain_args(path), Some([])) => {
                let canonical = self.renderer.path(path);
                let facts = self.implementations;
                self.mapping(&canonical).is_none() && facts.is_concrete_value(&canonical) && facts.mirror(&canonical).is_some()
                    && facts.enum_def(&canonical).is_some_and(|def| !def.variants.is_empty() && def.fieldless_input())
            }
            Type::BorrowedRef { is_mutable: false, type_, .. } => match type_.as_ref() {
                Type::Primitive(name) => name == "str",
                Type::Slice(element) => is_byte(element),
                Type::ResolvedPath(path) if matches!(plain_args(path), Some([])) => {
                    let canonical = self.renderer.path(path);
                    self.mapping(&canonical) == Some(Mapping::Bytes)
                        && (!self.implementations.documents(&canonical) || self.implementations.borrowed_byte_views.contains(&canonical))
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// A shared reader must copy its result while its receiver and borrowed arguments are live.
    pub(crate) fn dependency_method_supported(&self, method: &Function, enum_payloads: bool) -> bool {
        if !method.params.iter().all(|(_, ty)| self.dependency_reader_input(ty)) { return false; }
        if method.receiver == Receiver::Exclusive {
            return match &method.output {
                None => true,
                Some(Type::Tuple(parts)) => parts.is_empty(),
                Some(Type::Primitive(name)) => PRIMITIVES.contains(&name.as_str()),
                _ => false,
            };
        }
        let Some(output) = &method.output else { return false };
        let resolved = self.resolve_type(output);
        let value = match &resolved {
            Type::ResolvedPath(p) if self.renderer.path(p) == "core::result::Result" => {
                let Some([GenericArg::Type(ok), GenericArg::Type(Type::ResolvedPath(error))]) = plain_args(p) else { return false };
                let canonical = self.renderer.path(error);
                if !matches!(plain_args(error), Some([])) || !self.implementations.is_concrete_value(&canonical)
                    || !self.implementations.implements_exactly(&canonical, DISPLAY) { return false; }
                if matches!(ok, Type::Tuple(parts) if parts.is_empty()) { return true; }
                ok
            }
            other => other,
        };
        if self.copyable_field(value, &mut BTreeSet::new(), enum_payloads) { return true; }
        let ty = match value {
            Type::ResolvedPath(p) if self.renderer.path(p) == "core::option::Option" => {
                let Some([GenericArg::Type(inner)]) = plain_args(p) else { return false };
                inner
            }
            other => other,
        };
        match ty {
            Type::ResolvedPath(p) if self.renderer.path(p) == "core::ops::range::Range" && self.mapping("core::ops::range::Range").is_none() =>
                matches!(plain_args(p), Some([GenericArg::Type(Type::Primitive(integer))]) if ffi_integer(integer)),
            Type::BorrowedRef { is_mutable: false, type_, .. } => match type_.as_ref() {
                Type::Primitive(name) => name == "str",
                Type::Slice(elem) => is_byte(elem) || self.slice_record(elem),
                Type::ResolvedPath(p) if matches!(plain_args(p), Some([])) => matches!(self.mapping(&self.renderer.path(p)), Some(Mapping::Bytes | Mapping::Path)),
                _ => false,
            },
            _ => false,
        }
    }

    /// A detached result may outlive a receiver rebuilt for this one call.
    pub(crate) fn rebuilt_factory_receiver(&self, function: &Function) -> bool {
        function.receiver == Receiver::Shared && function.scoped_receiver && !function.has_other_bounds
            && (function.generics.is_empty() || function.independent_inputs.contains(&true))
            && matches!(self.owner_mapping(function), Some(Mapping::Keyed(_)))
    }

    /// Rust can call a by-value query through a shared reference to a concrete Copy service.
    pub(crate) fn copied_scalar_query(&self, function: &Function) -> bool {
        consuming_no_args(function) && self.owner_mapping(function) == Some(Mapping::Owned)
            && function.owner.as_deref().is_some_and(|owner| !self.implementations.is_generic(owner)
                && self.implementations.unconditional_traits.get(owner).is_some_and(|traits| traits.contains("core::marker::Copy")))
            && function.output.as_ref().is_some_and(|ty| self.walk_scalar(ty))
    }

    fn receiver(&self, function: &Function) -> Result<(), Reason> {
        match (&function.receiver, self.owner_mapping(function)) {
            // `&mut self` on the runtime handle runs in the runtime's `update`, which keeps the change.
            (Receiver::None, _) | (Receiver::Shared | Receiver::Exclusive, Some(Mapping::Handle)) => Ok(()),
            (Receiver::Value | Receiver::Other(_), Some(Mapping::Handle)) => {
                Err(Reason::new(Category::Receiver, "takes the runtime handle by value or wrapped"))
            }
            (Receiver::Shared | Receiver::Exclusive, Some(Mapping::Owned)) => Ok(()),
            (Receiver::Shared, Some(Mapping::Shared)) if function.deref_owner.is_some() => Ok(()),
            (Receiver::Value, Some(Mapping::Owned)) if self.copied_scalar_query(function) => Ok(()),
            (Receiver::Value, Some(Mapping::Owned)) if function.output.as_ref().is_some_and(|output| {
                function.owner.as_deref().is_some_and(|owner| self.returns_type(output, owner)) || self.returns_handle(output)
                    || self.transfer_target(function).is_some()
            }) => Ok(()),
            (Receiver::Value | Receiver::Other(_), Some(Mapping::Owned)) => {
                Err(Reason::new(Category::Receiver, "owned service methods consuming self must return Self"))
            }
            (Receiver::Shared | Receiver::Value, Some(Mapping::Keyed(_))) => Ok(()),
            (Receiver::Exclusive, Some(Mapping::Keyed(_))) => {
                Err(Reason::new(Category::MutHandle, "&mut self on a keyed handle loses its changes"))
            }
            (Receiver::Other(_), Some(Mapping::Keyed(_))) => Err(Reason::new(Category::Receiver, "takes the keyed handle wrapped")),
            _ => Err(Reason::new(Category::Receiver, format!("{} is not a handle", function.owner.as_deref().unwrap_or("Self")))
                .about(function.owner.as_deref())),
        }
    }

    /// The unique byte parser for an unmapped, concrete parameter borrowed for this call.
    pub(crate) fn byte_parser(&self, ty: &Type, function: &Function) -> Option<(String, String)> {
        let Type::BorrowedRef { lifetime, is_mutable: false, type_ } = ty else { return None };
        let Type::ResolvedPath(target) = type_.as_ref() else { return None };
        if lifetime.as_deref().is_some_and(|lt| lt != "'_") || !matches!(plain_args(target), Some([]))
            || !function.generics.is_empty() || !self.can_choose_local_input(function) { return None; }
        let target = self.renderer.path(target);
        if self.types.contains_key(&target) { return None; }
        let facts = self.implementations;
        let mut choices = facts.borrowed_parsers.get(&target)?.iter()
            .filter(|(key, _)| key.as_str() == "[u8]" || self.types.get(*key) == Some(&Mapping::Bytes));
        let (source, parser) = choices.next()?;
        if choices.next().is_some() || !facts.is_concrete_value(&parser.error) || !facts.implements_exactly(&parser.error, DISPLAY) { return None; }
        let public = if source == "[u8]" { source.clone() } else {
            if facts.documents(source) && !facts.borrowed_byte_views.contains(source) { return None; }
            facts.path_from_root(parser.source_public.as_deref()?)?
        };
        Some((facts.path_from_root(&parser.target_public)?, public))
    }

    /// The sole eligible opaque service that lends this handle method its concrete Deref target.
    pub(crate) fn deref_source(&self, function: &Function) -> Option<&str> {
        let [(_, Type::BorrowedRef { lifetime, is_mutable: false, type_ })] = function.params.as_slice() else { return None };
        let Type::ResolvedPath(path) = type_.as_ref() else { return None };
        if function.receiver != Receiver::Shared || !function.scoped_receiver || function.has_other_bounds
            || !function.generics.is_empty() || !function.consts.is_empty() || self.owner_mapping(function) != Some(Mapping::Handle)
            || lifetime.as_deref().is_some_and(|lt| lt != "'_") || !matches!(plain_args(path), Some([])) { return None; }
        let target = self.renderer.path(path);
        let facts = self.implementations;
        if self.types.contains_key(&target) || self.has_opaque_data_conversion(&target)
            || facts.services.get(&target)?.0 != Mapping::Owned { return None; }
        let mut sources = facts.deref_sources.get(&target)?.iter()
            .filter(|source| facts.services.get(*source).is_some_and(|(mapping, _)| *mapping == Mapping::Owned));
        let source = sources.next()?;
        sources.next().is_none().then_some(source.as_str())
    }

    pub(crate) fn owned_deref_input(&self, function: &Function) -> Option<&str> {
        self.deref_source(function).filter(|source| self.inferred_services.contains_key(*source))
    }

    /// A direct option of a shared, call-scoped reference to a concrete owned service.
    pub(crate) fn optional_owned_input(&self, function: &Function, ty: &Type) -> Option<String> {
        if !matches!(function.receiver, Receiver::Shared | Receiver::None) || !self.can_choose_local_input(function)
            || !function.generics.is_empty() || !function.consts.is_empty() { return None; }
        let Type::ResolvedPath(option) = ty else { return None };
        if self.renderer.path(option) != "core::option::Option" { return None; }
        let [GenericArg::Type(Type::BorrowedRef { lifetime, is_mutable: false, type_ })] = plain_args(option)? else { return None };
        if lifetime.as_deref().is_some_and(|lt| lt != "'_") { return None; }
        let Type::ResolvedPath(path) = type_.as_ref() else { return None };
        let canonical = self.renderer.path(path);
        (matches!(plain_args(path), Some([])) && self.types.get(&canonical) == Some(&Mapping::Owned)
            && self.implementations.is_concrete_value(&canonical)).then_some(canonical)
    }

    /// A separate owned object can be borrowed mutably by a handle method for one call.
    /// A single argument and distinct service types prevent aliasing the exclusive borrow.
    pub(crate) fn mutable_owned_input(&self, function: &Function) -> Option<String> {
        let [(_, Type::BorrowedRef { lifetime, is_mutable: true, type_ })] = function.params.as_slice() else { return None };
        let Type::ResolvedPath(path) = type_.as_ref() else { return None };
        if function.receiver != Receiver::Shared || !function.scoped_receiver || function.has_other_bounds
            || !function.generics.is_empty() || !function.consts.is_empty() || self.owner_mapping(function) != Some(Mapping::Handle)
            || lifetime.as_deref().is_some_and(|lt| lt != "'_") || !matches!(plain_args(path), Some([])) { return None; }
        let canonical = self.renderer.path(path);
        (self.types.get(&canonical) == Some(&Mapping::Owned) && self.implementations.is_concrete_value(&canonical)).then_some(canonical)
    }

    fn input(&self, ty: &Type, function: &Function, independent: bool) -> Result<(), Reason> {
        if self.mutable_owned_input(function).is_some() || self.owned_deref_input(function).is_some() { return Ok(()); }
        if function.receiver == Receiver::None && self.can_choose_local_input(function) {
            if self.service_record(ty).is_some() { return Ok(()); }
            if let Some((path, def)) = self.path_record(ty) { return self.recorded(&path, def, function, Position::Output); }
        }
        if self.byte_parser(ty, function).is_some() { return Ok(()); }
        if self.slice_reader(ty, function, independent) { return Ok(()); }
        if self.is_os_str_borrow(ty) {
            return if self.can_borrow_os_str(ty, function) { Ok(()) } else {
                Err(Reason::new(Category::Borrowed, "cannot prove the OS string is borrowed only for this call"))
            };
        }
        if let Some((path, def)) = self.borrowed_record(ty) && self.can_borrow_record(def) {
            let canonical = self.renderer.path(path);
            let fresh_lifetime = |name: &str| name == "'_" || (name != "'static"
                && !function.owner.as_deref().is_some_and(|owner| self.implementations.has_lifetime(owner)));
            let call_scoped = match path.args.as_deref() {
                None => true,
                Some(GenericArgs::AngleBracketed { args, .. }) => args.iter().all(|arg| matches!(arg, GenericArg::Lifetime(name) if fresh_lifetime(name))),
                _ => false,
            };
            if !call_scoped || (function.has_other_bounds && !independent) {
                return Err(Reason::new(Category::Borrowed, format!("{canonical}: cannot prove the input lifetime is local to the call")).about(Some(&canonical)));
            }
            // Borrowing uses the same record layout and field conversions as its output mirror.
            return self.recorded(&canonical, def, function, Position::Output);
        }
        match ty {
            Type::ImplTrait(bounds) => self.convertible(bounds, &self.renderer.ty(ty), function),
            Type::Generic(name) if name != "Self" => {
                self.convertible(function.generics.get(name).map_or(&[], Vec::as_slice), name, function)
            }
            _ => self.value(ty, function, Position::Input),
        }
    }

    /// A direct shared OS-string parameter without an explicit manifest mapping.
    pub(crate) fn is_os_str_borrow(&self, ty: &Type) -> bool {
        const OS_STR: &str = "std::ffi::os_str::OsStr";
        matches!(ty, Type::BorrowedRef { is_mutable: false, type_, .. }
            if matches!(type_.as_ref(), Type::ResolvedPath(path) if self.renderer.path(path) == OS_STR && matches!(plain_args(path), Some([]))))
            && !self.types.contains_key(OS_STR)
    }

    /// The converted value lives until the native call and its result conversion finish.
    pub(crate) fn can_borrow_os_str(&self, ty: &Type, function: &Function) -> bool {
        let Type::BorrowedRef { lifetime, .. } = ty else { return false };
        let owner = function.owner.as_deref();
        let local = lifetime.as_ref().is_none_or(|lt| lt == "'_" || (lt != "'static" && !owner.is_some_and(|p| self.implementations.has_lifetime(p))));
        local && self.can_choose_local_input(function) && (function.generics.is_empty() || function.independent_inputs.contains(&true))
    }

    pub(crate) fn can_choose_local_input(&self, function: &Function) -> bool {
        !function.has_other_bounds && match function.receiver {
            Receiver::Shared => function.scoped_receiver,
            _ => function.owner.as_deref().is_none_or(|owner| !self.implementations.is_generic(owner)),
        }
    }

    /// Whether a by-value reader can use `&[u8]` for just this native call.
    pub(crate) fn slice_reader(&self, ty: &Type, function: &Function, independent: bool) -> bool {
        if !independent || !self.can_choose_local_input(function) { return false; }
        let bounds = match ty {
            Type::ImplTrait(bounds) => bounds,
            Type::Generic(name) => {
                let Some(bounds) = function.generics.get(name) else { return false };
                if function.params.iter().any(|(_, other)| other != ty && mentions_parameter(other, name))
                    || function.output.as_ref().is_some_and(|out| mentions_parameter(out, name)) {
                    return false;
                }
                bounds
            }
            _ => return false,
        };
        let mut reads = false;
        let bytes = Conversion { mapping: Mapping::Bytes, borrowed: true };
        for bound in bounds {
            let GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None } = bound else { return false };
            if !generic_params.is_empty() || !matches!(plain_args(trait_), Some([])) { return false; }
            match self.renderer.path(trait_).as_str() {
                READ => reads = true,
                "core::marker::Sized" | "core::marker::Unpin" => {}
                marker if carrier_implements(marker, &bytes) => {}
                _ => return false,
            }
        }
        // Keep an existing mapped reader when the trait index already supplies one.
        reads && self.conversion(bounds).is_none()
    }

    fn value(&self, ty: &Type, function: &Function, position: Position) -> Result<(), Reason> {
        match ty {
            Type::Primitive(name) if name == "char" || PRIMITIVES.contains(&name.as_str()) => Ok(()),
            Type::Tuple(types) if types.is_empty() => Ok(()),
            // A tuple result crosses as a record generated for it.
            Type::Tuple(types) if position == Position::Output => types.iter().try_for_each(|ty| self.value(ty, function, position)),
            Type::Generic(name) if name == "Self" => self.owner_value(function),
            Type::ResolvedPath(_) if position == Position::Output && self.byte_destination(ty).is_some() => Ok(()),
            Type::BorrowedRef { is_mutable: false, type_, .. }
                if position == Position::Output && self.cloned_byte_destination(type_).is_some() => Ok(()),
            Type::ResolvedPath(path) => self.resolved(path, function, position),
            Type::BorrowedRef { lifetime: Some(lifetime), .. } if position == Position::Input && lifetime == "'static" => {
                Err(Reason::new(Category::Borrowed, "the input must live for 'static"))
            }
            Type::BorrowedRef { is_mutable: false, type_, .. } => self.borrowed(type_, function, position),
            // The runtime handle a `&mut self` method returns stays in its holder.
            Type::BorrowedRef { type_, .. }
                if position == Position::Output
                    && matches!(type_.as_ref(), Type::Generic(name) if name == "Self")
                    && matches!(self.owner_mapping(function), Some(Mapping::Handle | Mapping::Owned)) =>
            {
                Ok(())
            }
            Type::BorrowedRef { type_, .. } => Err(self.blocked(type_, Category::Borrowed)),
            Type::ImplTrait(bounds) => Err(Reason::new(self.bounds_category(bounds, Category::Generic), self.renderer.ty(ty))),
            Type::DynTrait(_) => Err(self.blocked(ty, Category::Unsupported)),
            Type::Generic(name) => Err(Reason::new(Category::Generic, name.clone())),
            Type::FunctionPointer(_) => Err(Reason::new(Category::Callback, self.renderer.ty(ty))),
            _ => Err(Reason::new(Category::Unsupported, self.renderer.ty(ty))),
        }
    }

    fn resolved(&self, path: &Path, function: &Function, position: Position) -> Result<(), Reason> {
        let canonical = self.renderer.path(path);
        let args = type_args(path);
        if position == Position::Output && !self.types.contains_key(&canonical)
            && let Some((key, value)) = map_items(&canonical, &args) {
            self.value(key, function, position)?;
            return self.value(value, function, position);
        }
        match (canonical.as_str(), args.as_slice()) {
            ("core::option::Option" | "alloc::boxed::Box", [inner]) => self.value(inner, function, position),
            ("alloc::vec::Vec", [Type::Primitive(byte)]) if byte == "u8" => Ok(()),
            ("alloc::vec::Vec", [inner]) => self.value(inner, function, position),
            (SYSTEM_TIME, []) if !self.types.contains_key(SYSTEM_TIME) => Ok(()),
            // A half-open integer range is exactly two FFI-safe integer bounds.
            // No normalization or start/end comparison is performed in either direction.
            ("core::ops::range::Range", [Type::Primitive(integer)])
                if !self.types.contains_key(&canonical) && ffi_integer(integer) => Ok(()),
            // SmallVec<[T; N]> becomes an owned vector snapshot on output only.
            ("smallvec::SmallVec", [Type::Array { type_: inner, .. }])
                if position == Position::Output && !self.types.contains_key(&canonical) => self.value(inner, function, position),
            // A set result becomes an ordered snapshot; set input semantics are not inferred.
            ("alloc::collections::btree::set::BTreeSet", [inner]) if position == Position::Output => {
                self.value(inner, function, position)
            }
            ("core::result::Result", [ok, _]) if position == Position::Output => self.value(ok, function, position),
            ("core::result::Result", _) => Err(Reason::new(Category::Unsupported, "Result in a parameter")),
            ("alloc::borrow::Cow", [inner]) => self.borrowed(inner, function, position),
            (_, []) if position == Position::Output && !self.types.contains_key(&canonical) && self.implementations.integer_output(&canonical).is_some() => Ok(()),
            // Preserve native OsStr encoding exactly. No reconstruction from foreign bytes is inferred.
            ("std::ffi::os_str::OsString", []) if position == Position::Output && !self.types.contains_key(&canonical) => Ok(()),
            _ => match self.types.get(&canonical) {
                Some(Mapping::Handle) if position == Position::Input => {
                    Err(Reason::new(Category::Receiver, format!("takes the runtime handle `{canonical}` by value")))
                }
                Some(Mapping::Owned | Mapping::Shared) if position == Position::Input => Ok(()),
                Some(Mapping::Owned | Mapping::Shared) if position == Position::Output => Ok(()),
                Some(_) => Ok(()),
                None => self
                    .mirrored(&canonical, function, position)
                    .unwrap_or_else(|| Err(self.unmapped(&canonical, &self.renderer.ty(&Type::ResolvedPath(path.clone()))))),
            },
        }
    }

    /// A slice can be copied element by element through an owned public record mirror.
    pub(crate) fn slice_record(&self, element: &Type) -> bool {
        let Type::ResolvedPath(path) = element else { return false };
        let canonical = self.renderer.path(path);
        matches!(plain_args(path), Some([])) && self.mapping(&canonical).is_none()
            && self.implementations.mirror(&canonical).is_some()
            && self.implementations.struct_def(&canonical).is_some_and(|def| {
                !def.generic && !def.borrows && !def.fields.is_empty() && def.fields.iter().all(|(_, ty)| !self.holds_handle(ty))
            })
    }

    /// A shared borrow is fine when the target is copied across, or is the runtime handle as a
    /// result; a parameter borrowing the handle waits until the emitter passes the service.
    fn borrowed(&self, inner: &Type, function: &Function, position: Position) -> Result<(), Reason> {
        match inner {
            Type::Primitive(name) if name == "str" || PRIMITIVES.contains(&name.as_str()) => Ok(()),
            Type::Slice(element) if is_byte(element) => Ok(()),
            Type::Slice(element) if position == Position::Input || self.slice_record(element) => self.value(element, function, position),
            Type::ResolvedPath(path) if self.renderer.path(path) == SYSTEM_TIME && !self.types.contains_key(SYSTEM_TIME) => Ok(()),
            Type::ResolvedPath(path) if self.renderer.path(path) == "core::ops::range::Range"
                && !self.types.contains_key(&self.renderer.path(path))
                && matches!(type_args(path).as_slice(), [Type::Primitive(integer)] if ffi_integer(integer)) => Ok(()),
            Type::ResolvedPath(path) if position == Position::Output && self.implementations.integer_output(&self.renderer.path(path)).is_some()
                && !self.types.contains_key(&self.renderer.path(path)) => Ok(()),
            Type::ResolvedPath(path) if position == Position::Output && self.renderer.path(path) == "std::ffi::os_str::OsString" && !self.types.contains_key(&self.renderer.path(path)) => Ok(()),
            Type::ResolvedPath(path) if self.types.contains_key(&self.renderer.path(path)) => match self.types.get(&self.renderer.path(path)) {
                Some(Mapping::Handle) if position == Position::Input => {
                    Err(Reason::new(Category::Receiver, "takes the runtime handle as a parameter"))
                }
                Some(Mapping::Owned | Mapping::Shared) if position == Position::Output && self.cloneable_service(inner, function).is_none() => Err(self.blocked(inner, Category::Borrowed)),
                _ => Ok(()),
            },
            Type::ResolvedPath(path) if self.has_mirror_definition(path) => {
                self.mirrored(&self.renderer.path(path), function, position).unwrap_or(Ok(()))
            }
            Type::Generic(name) if name == "Self" => self.owner_value(function),
            _ => Err(self.blocked(inner, Category::Borrowed)),
        }
    }

    /// Whether `path` names a public enum, or a struct whose named fields are all public.
    fn has_mirror_definition(&self, path: &Path) -> bool {
        let canonical = self.renderer.path(path);
        self.implementations.enum_def(&canonical).is_some() || self.implementations.struct_def(&canonical).is_some()
    }

    /// Whether an enum or struct crosses as its mirror; `None` when `canonical` is neither. An
    /// enum needs a mirror name, no type parameters, at least one variant, no hidden fields and no
    /// recursion, and every payload must cross as a result.
    fn mirrored(&self, canonical: &str, function: &Function, position: Position) -> Option<Result<(), Reason>> {
        if let Some(def) = self.implementations.struct_def(canonical) {
            return Some(self.recorded(canonical, def, function, position));
        }
        let def = self.implementations.enum_def(canonical)?;
        let blocked = |category: Category, detail: &str| Some(Err(Reason::new(category, format!("{canonical}: {detail}")).about(Some(canonical))));
        if def.generic {
            return blocked(Category::Generic, "a generic enum");
        }
        if self.implementations.mirror(canonical).is_none() {
            return blocked(Category::Unmapped, UNNAMED);
        }
        if def.variants.is_empty() {
            return blocked(Category::Unsupported, "an enum without variants");
        }
        if def.variants.iter().any(|variant| variant.fields == VariantFields::Hidden) {
            return blocked(Category::Unsupported, "hidden fields");
        }
        if self.visiting.borrow().iter().any(|path| path == canonical)
            || def.variants.iter().flat_map(|variant| variant.fields.types()).any(|ty| mentions_parameter(ty, "Self")) {
            return blocked(Category::Unsupported, "a recursive enum");
        }
        self.visiting.borrow_mut().push(canonical.to_owned());
        let checked = def.variants.iter().flat_map(|variant| variant.fields.types()).try_for_each(|ty| {
            self.value(ty, function, Position::Output).map_err(|reason| Reason { detail: format!("{canonical}: {}", reason.detail), ..reason })
        });
        self.visiting.borrow_mut().pop();
        Some(checked)
    }

    /// Whether a struct crosses as its mirror: it needs a mirror name, no type parameters, at least
    /// one field, no field holding the runtime handle and no recursion, and every field must cross
    /// in `position`; as a parameter it must also be owned and buildable. A result leaves out a
    /// shared reference back to the runtime handle, which the caller holds.
    fn recorded(&self, canonical: &str, def: &StructDef, function: &Function, position: Position) -> Result<(), Reason> {
        let blocked = |category: Category, detail: &str| Err(Reason::new(category, format!("{canonical}: {detail}")).about(Some(canonical)));
        if def.generic {
            return blocked(Category::Generic, "a generic struct");
        }
        if self.implementations.mirror(canonical).is_none() {
            return blocked(Category::Unmapped, UNNAMED);
        }
        if def.fields.is_empty() {
            return blocked(Category::Unsupported, "a struct without fields");
        }
        let fields: Vec<&(String, Type)> = def.fields.iter().filter(|(_, ty)| position == Position::Input || !self.handle_reference(ty)).collect();
        let holding = fields.iter().find(|(_, ty)| self.holds_handle(ty)).copied().or_else(|| def.fields.first().filter(|_| fields.is_empty()));
        if let Some((field, _)) = holding {
            return blocked(Category::Unmapped, &format!("field `{field}` holds the runtime handle"));
        }
        if position == Position::Input && def.borrows {
            return blocked(Category::Unmapped, "a borrowed record cannot be reconstructed in this position");
        }
        if position == Position::Input && !def.constructible {
            return blocked(Category::Unmapped, "`#[non_exhaustive]`, so its mirror cannot build it");
        }
        if self.visiting.borrow().iter().any(|path| path == canonical) || fields.iter().any(|(_, ty)| mentions_parameter(ty, "Self")) {
            return blocked(Category::Unsupported, "a recursive struct");
        }
        self.visiting.borrow_mut().push(canonical.to_owned());
        let checked = fields.iter().try_for_each(|(field, ty)| {
            self.value(ty, function, position).map_err(|reason| Reason { detail: format!("{canonical}: field `{field}`: {}", reason.detail), ..reason })
        });
        self.visiting.borrow_mut().pop();
        checked
    }

    /// Whether `ty`, through references, wrappers and type arguments, mentions a type mapped to
    /// the runtime handle.
    fn holds_handle(&self, ty: &Type) -> bool {
        match ty {
            Type::BorrowedRef { type_, .. } | Type::RawPointer { type_, .. } | Type::Slice(type_) | Type::Array { type_, .. } => {
                self.holds_handle(type_)
            }
            Type::Tuple(types) => types.iter().any(|ty| self.holds_handle(ty)),
            Type::ResolvedPath(path) => {
                self.types.get(&self.renderer.path(path)) == Some(&Mapping::Handle) || type_args(path).iter().any(|arg| self.holds_handle(arg))
            }
            _ => false,
        }
    }

    /// Whether `ty` is a shared reference to a type mapped to the runtime handle: a field a
    /// record's mirror leaves out of a result, since the caller holds the handle.
    #[must_use]
    pub fn handle_reference(&self, ty: &Type) -> bool {
        matches!(ty, Type::BorrowedRef { is_mutable: false, type_, .. }
            if matches!(type_.as_ref(), Type::ResolvedPath(path) if self.types.get(&self.renderer.path(path)) == Some(&Mapping::Handle)))
    }

    fn owner_value(&self, function: &Function) -> Result<(), Reason> {
        self.owner_mapping(function).map(|_| ()).ok_or_else(|| {
            Reason::new(Category::Unmapped, format!("Self ({})", function.owner.as_deref().unwrap_or("no owner"))).about(function.owner.as_deref())
        })
    }

    /// Whether some bound can be satisfied from a mapped value, or the bounds take an iterable
    /// of convertible items, which crosses as a slice.
    fn convertible(&self, bounds: &[GenericBound], label: &str, function: &Function) -> Result<(), Reason> {
        if self.conversion(bounds).is_some() || self.iterable_item(bounds).is_some_and(|item| self.input(item, function, false).is_ok()) {
            return Ok(());
        }
        let rendered = self.renderer.bounds(bounds);
        Err(Reason::new(self.bounds_category(bounds, Category::Generic), format!("{label}: {rendered}")))
    }

    /// The `Item` of an `IntoIterator<Item = ...>` among `bounds`.
    #[must_use]
    pub fn iterable_item<'b>(&self, bounds: &'b [GenericBound]) -> Option<&'b Type> {
        // Collecting an iterable produces a Vec, which cannot satisfy a simultaneous Read bound.
        if bounds.iter().any(|b| matches!(b, GenericBound::TraitBound { trait_, .. } if self.renderer.path(trait_) == READ)) { return None; }
        bounds.iter().find_map(|bound| match bound {
            GenericBound::TraitBound { trait_, .. } if self.renderer.path(trait_) == INTO_ITERATOR => iterator_item(trait_),
            _ => None,
        })
    }

    /// The `Item` of an `Iterator<Item = ...>` among `bounds`: what a `collect` decision collects.
    #[must_use]
    pub fn collected_item<'b>(&self, bounds: &'b [GenericBound]) -> Option<&'b Type> {
        bounds.iter().find_map(|bound| match bound {
            GenericBound::TraitBound { trait_, .. } if self.renderer.path(trait_) == ITERATOR => iterator_item(trait_),
            _ => None,
        })
    }

    /// The verdict for an item decided `collect`: an `impl Iterator<Item = T>` result, also inside
    /// an `Option` or a `Result`, is collected into a `Vec<T>`, which crosses when `T` does, so the
    /// result is classified by `T`. A named iterator type keeps its blocker.
    #[must_use]
    pub fn classify_collected(&self, function: &Function) -> Verdict {
        let mut collected = function.clone();
        collected.output = function.output.as_ref().map(|output| self.collected(output));
        self.classify_function(&collected, false)
    }

    /// `ty` with an `impl Iterator<Item = T>`, also inside an `Option` or a `Result`, replaced by `T`.
    fn collected(&self, ty: &Type) -> Type {
        match ty {
            Type::ImplTrait(bounds) => self.collected_item(bounds).cloned().unwrap_or_else(|| ty.clone()),
            Type::ResolvedPath(path) if matches!(self.renderer.path(path).as_str(), "core::option::Option" | "core::result::Result") => {
                let mut path = path.clone();
                if let Some(GenericArgs::AngleBracketed { args, .. }) = path.args.as_deref_mut()
                    && let Some(GenericArg::Type(first)) = args.first_mut()
                {
                    *first = self.collected(first);
                }
                Type::ResolvedPath(path)
            }
            _ => ty.clone(),
        }
    }

    /// The first specific category among the bounds, otherwise `fallback`.
    fn bounds_category(&self, bounds: &[GenericBound], fallback: Category) -> Category {
        bounds
            .iter()
            .find_map(|bound| match bound {
                GenericBound::TraitBound { trait_, .. } => trait_category(&self.renderer.path(trait_)),
                _ => None,
            })
            .unwrap_or(fallback)
    }

    /// The reason for a type that cannot cross as written, with the most specific category.
    fn blocked(&self, ty: &Type, fallback: Category) -> Reason {
        let rendered = self.renderer.ty(ty);
        let (category, about) = match ty {
            Type::DynTrait(dyn_trait) => {
                (dyn_trait.traits.iter().find_map(|poly| trait_category(&self.renderer.path(&poly.trait_))).unwrap_or(fallback), None)
            }
            Type::ResolvedPath(path) => {
                let canonical = self.renderer.path(path);
                let category = self.unmapped(&canonical, &rendered).category;
                (if category == Category::Unmapped { fallback } else { category }, Some(canonical))
            }
            _ => (fallback, None),
        };
        Reason::new(category, rendered).about(about.as_deref())
    }

    /// An unmapped type, categorized by what it implements rather than by its name.
    fn unmapped(&self, canonical: &str, rendered: &str) -> Reason {
        let category = if canonical == "core::sync::atomic::AtomicBool" {
            Category::Cancellation
        } else if self.implementations.implements(canonical, ITERATOR) {
            Category::Iterator
        } else {
            Category::Unmapped
        };
        Reason::new(category, rendered).about(Some(canonical))
    }
}

/// A rendered type without borrow or generic arguments: `&demo::Name<u8>` becomes `demo::Name`.
fn base(rendered: &str) -> &str {
    let unborrowed = rendered.trim_start_matches('&').trim_start_matches("mut ");
    unborrowed.split('<').next().unwrap_or(unborrowed)
}

/// The enum definition of `item`, whose public path in its own crate is `public`.
fn enum_def(krate: &Crate, renderer: &Renderer, item: &Item, enumeration: &Enum, public: &str) -> EnumDef {
    let field_type = |id: &Id| match krate.index.get(id).map(|field| &field.inner) {
        Some(ItemEnum::StructField(ty)) => Some(portable(ty, renderer)),
        _ => None,
    };
    let variants = enumeration
        .variants
        .iter()
        .filter_map(|id| krate.index.get(id))
        .filter_map(|variant_item| {
            let ItemEnum::Variant(variant) = &variant_item.inner else { return None };
            let fields = match &variant.kind {
                VariantKind::Plain => VariantFields::Unit,
                VariantKind::Tuple(ids) => ids
                    .iter()
                    .map(|id| id.as_ref().and_then(field_type))
                    .collect::<Option<Vec<_>>>()
                    .map_or(VariantFields::Hidden, VariantFields::Tuple),
                VariantKind::Struct { has_stripped_fields: true, .. } => VariantFields::Hidden,
                VariantKind::Struct { fields, .. } => fields
                    .iter()
                    .map(|id| Some((krate.index.get(id)?.name.clone()?, field_type(id)?)))
                    .collect::<Option<Vec<_>>>()
                    .map_or(VariantFields::Hidden, VariantFields::Named),
            };
            Some(VariantDef {
                name: variant_item.name.clone()?,
                discriminant: variant.discriminant.as_ref().map(|discriminant| discriminant.value.clone()),
                fields,
                constructible: !non_exhaustive(&variant_item.attrs),
            })
        })
        .collect();
    EnumDef {
        public: public.to_owned(),
        variants,
        call_lifetimes: if enumeration.generics.where_predicates.is_empty() && enumeration.generics.params.iter().all(|p|
            matches!(&p.kind, GenericParamDefKind::Lifetime { outlives } if outlives.is_empty())) {
            enumeration.generics.params.iter().map(|p| p.name.clone()).collect()
        } else { Vec::new() },
        open: enumeration.has_stripped_variants || non_exhaustive(&item.attrs),
        generic: enumeration.generics.params.iter().any(|param| !matches!(param.kind, GenericParamDefKind::Lifetime { .. })),
    }
}

/// The definition of `item`, a struct whose public path in its own crate is `public`; `None`
/// unless its fields are named and all public.
fn struct_def(krate: &Crate, renderer: &Renderer, item: &Item, structure: &Struct, public: &str) -> Option<StructDef> {
    let StructKind::Plain { fields, has_stripped_fields: false } = &structure.kind else { return None };
    let fields = fields
        .iter()
        .map(|id| {
            let field = krate.index.get(id).filter(|field| matches!(field.visibility, rustdoc_types::Visibility::Public))?;
            let ItemEnum::StructField(ty) = &field.inner else { return None };
            Some((field.name.clone()?, portable(ty, renderer)))
        })
        .collect::<Option<Vec<_>>>()?;
    let params = &structure.generics.params;
    let call_lifetime = match params.as_slice() {
        [param] if matches!(&param.kind, GenericParamDefKind::Lifetime { outlives } if outlives.is_empty())
            && structure.generics.where_predicates.is_empty() => Some(param.name.clone()),
        _ => None,
    };
    let sole_type_parameter = match params.as_slice() {
        [p] if matches!(&p.kind, GenericParamDefKind::Type { bounds, .. } if bounds.is_empty())
            && structure.generics.where_predicates.is_empty() => Some(p.name.clone()),
        _ => None,
    };
    Some(StructDef {
        call_lifetime,
        sole_type_parameter,
        public: public.to_owned(),
        fields,
        borrows: params.iter().any(|param| matches!(param.kind, GenericParamDefKind::Lifetime { .. })),
        constructible: !non_exhaustive(&item.attrs),
        generic: params.iter().any(|param| !matches!(param.kind, GenericParamDefKind::Lifetime { .. })),
    })
}

fn has_hidden_state(krate: &Crate, structure: &Struct) -> bool {
    let private = |id: &rustdoc_types::Id| krate.index.get(id).is_none_or(|item| !matches!(item.visibility, rustdoc_types::Visibility::Public));
    match &structure.kind {
        StructKind::Plain { fields, has_stripped_fields } => *has_stripped_fields || fields.iter().any(private),
        StructKind::Tuple(fields) => fields.iter().any(|field| field.as_ref().is_none_or(private)),
        StructKind::Unit => false,
    }
}

/// A documented signature can supply the public spelling of a type from an undocumented crate.
fn external_type_paths(krate: &Crate, ty: &Type, paths: &mut HashMap<Id, String>) {
    match ty {
        Type::BorrowedRef { type_, .. } | Type::Slice(type_) => external_type_paths(krate, type_, paths),
        Type::ResolvedPath(path) => {
            if let Some(public) = external_root_type(krate, path) { paths.entry(path.id).or_insert(public); }
            for arg in type_args(path) { external_type_paths(krate, arg, paths); }
        }
        _ => {}
    }
}

fn external_root_type(krate: &Crate, path: &Path) -> Option<String> {
    let summary = krate.paths.get(&path.id)?;
    let external = krate.external_crates.get(&summary.crate_id)?;
    let (prefix, name) = path.path.split_once("::")?;
    (prefix == external.name && summary.path.last()? == name).then(|| path.path.clone())
}

/// Source and lifetime of a standard conversion from a shared borrow of any call duration.
fn borrowed_conversion<'a>(krate: &Crate, renderer: &Renderer, imp: &'a Impl, standard: &str) -> Option<(&'a Type, Option<&'a str>)> {
    let trait_ = imp.trait_.as_ref()?;
    if imp.is_negative || imp.is_synthetic || imp.blanket_impl.is_some() || !imp.generics.where_predicates.is_empty()
        || renderer.path(trait_) != standard || krate.paths.get(&trait_.id)?.kind != ItemKind::Trait { return None; }
    let [GenericArg::Type(Type::BorrowedRef { lifetime, is_mutable: false, type_ })] = plain_args(trait_)? else { return None };
    let universal = match imp.generics.params.as_slice() {
        [] => lifetime.as_deref().is_none_or(|lt| lt == "'_"),
        [param] => lifetime.as_ref() == Some(&param.name) && matches!(&param.kind, GenericParamDefKind::Lifetime { outlives } if outlives.is_empty()),
        _ => false,
    };
    universal.then_some((type_, lifetime.as_deref()))
}

fn borrowed_byte_view(krate: &Crate, renderer: &Renderer, imp: &Impl) -> Option<String> {
    let Type::BorrowedRef { lifetime, is_mutable: false, type_ } = &imp.for_ else { return None };
    let Type::ResolvedPath(path) = type_.as_ref() else { return None };
    let (Type::Slice(element), source_lifetime) = borrowed_conversion(krate, renderer, imp, "core::convert::From")? else { return None };
    (is_byte(element) && matches!(plain_args(path), Some([])) && lifetime.as_deref() == source_lifetime).then(|| renderer.path(path))
}

fn parser_error(krate: &Crate, renderer: &Renderer, imp: &Impl) -> Option<String> {
    imp.items.iter().filter_map(|id| krate.index.get(id)).find_map(|item| match &item.inner {
        ItemEnum::AssocType { type_: Some(Type::ResolvedPath(path)), .. }
            if item.name.as_deref() == Some("Error") && matches!(plain_args(path), Some([])) => Some(renderer.path(path)),
        _ => None,
    })
}

fn borrowed_view_error(krate: &Crate, renderer: &Renderer, imp: &Impl) -> Option<(Carrier, String, String)> {
    let Type::BorrowedRef { lifetime: Some(target_lifetime), is_mutable: false, type_ } = &imp.for_ else { return None };
    let Type::ResolvedPath(target) = type_.as_ref() else { return None };
    let (source, Some(lifetime)) = borrowed_conversion(krate, renderer, imp, "core::convert::TryFrom")? else { return None };
    if target_lifetime != lifetime || imp.generics.params.len() != 1 || !plain_args(target)?.is_empty() { return None; }
    let carrier = match source {
        Type::Primitive(name) if name == "str" => Carrier::String,
        Type::Slice(element) if is_byte(element) => Carrier::Bytes,
        _ => return None,
    };
    Some((carrier, renderer.path(target), parser_error(krate, renderer, imp)?))
}

fn borrowed_parser(krate: &Crate, renderer: &Renderer, imp: &Impl, paths: &HashMap<Id, String>) -> Option<(String, String, BorrowedParser)> {
    let (type_, _) = borrowed_conversion(krate, renderer, imp, "core::convert::TryFrom")?;
    let Type::ResolvedPath(target) = &imp.for_ else { return None };
    let ItemEnum::Struct(def) = &krate.index.get(&target.id)?.inner else { return None };
    if !matches!(plain_args(target), Some([])) || !def.generics.params.is_empty() || !has_hidden_state(krate, def) { return None; }
    let (source, public) = match type_ {
        Type::Slice(element) if is_byte(element) => ("[u8]".to_owned(), None),
        Type::ResolvedPath(path) if matches!(plain_args(path), Some([])) =>
            (renderer.path(path), paths.get(&path.id).cloned().or_else(|| external_root_type(krate, path))),
        _ => return None,
    };
    let error = parser_error(krate, renderer, imp)?;
    Some((renderer.path(target), source, BorrowedParser { target_public: paths.get(&target.id)?.clone(), source_public: public, error }))
}

/// A positive standard `From<Opaque>` for a concrete nominal type. A lifetime on the
/// source must be available for every lifetime, including the borrow of this particular call.
fn from_opaque<'i>(krate: &Crate, renderer: &Renderer, imp: &'i Impl) -> Option<(&'i Path, &'i Path)> {
    let trait_ = imp.trait_.as_ref()?;
    if imp.is_negative || imp.is_synthetic || imp.blanket_impl.is_some() || !imp.generics.where_predicates.is_empty()
        || renderer.path(trait_) != "core::convert::From" || krate.paths.get(&trait_.id)?.kind != ItemKind::Trait { return None; }
    let [GenericArg::Type(Type::ResolvedPath(source))] = plain_args(trait_)? else { return None };
    let Type::ResolvedPath(dest) = &imp.for_ else { return None };
    if !plain_args(dest)?.is_empty() || !matches!(krate.paths.get(&dest.id)?.kind, ItemKind::Struct | ItemKind::Enum) { return None; }
    let ItemEnum::Struct(def) = &krate.index.get(&source.id)?.inner else { return None };
    if !has_hidden_state(krate, def) { return None; }
    let universal = match (def.generics.params.as_slice(), plain_args(source)?, imp.generics.params.as_slice()) {
        ([], [], []) => true,
        ([param], [GenericArg::Lifetime(name)], params) if matches!(&param.kind, GenericParamDefKind::Lifetime { .. }) => match params {
            [] => name == "'_",
            [param] => &param.name == name && matches!(&param.kind, GenericParamDefKind::Lifetime { outlives } if outlives.is_empty()),
            _ => false,
        },
        _ => false,
    };
    universal.then_some((source, dest))
}

/// The two payload types of a supported map. Hash state and allocator do not cross the boundary.
pub fn map_items<'a>(canonical: &str, args: &[&'a Type]) -> Option<(&'a Type, &'a Type)> {
    match (canonical, args) {
        ("alloc::collections::btree::map::BTreeMap", [key, value])
        | ("std::collections::hash::map::HashMap" | "hashbrown::map::HashMap", [key, value] | [key, value, _])
        | ("hashbrown::map::HashMap", [key, value, _, _]) => Some((*key, *value)),
        _ => None,
    }
}

/// Generic arguments on a type path without associated-type constraints.
pub fn plain_args(path: &Path) -> Option<&[GenericArg]> {
    match path.args.as_deref() {
        None => Some(&[]),
        Some(GenericArgs::AngleBracketed { args, constraints }) if constraints.is_empty() => Some(args),
        _ => None,
    }
}

/// A bare impl parameter identifies the element among the collection's type arguments.
fn slice_element_parameter(owner: &Path, element: &Type) -> Option<usize> {
    let Type::Generic(_) = element else { return None };
    plain_args(owner)?.iter().filter_map(|arg| match arg { GenericArg::Type(ty) => Some(ty), _ => None }).position(|ty| ty == element)
}

/// The owner and slice element of an `Index` impl that accepts `..` on every instantiation.
fn full_slice_index<'a>(krate: &'a Crate, renderer: &Renderer, imp: &'a Impl) -> Option<(&'a Path, &'a Type)> {
    const SLICE_INDEX: &str = "core::slice::index::SliceIndex";
    let index = imp.trait_.as_ref()?;
    if imp.is_negative || imp.is_synthetic || imp.blanket_impl.is_some() || renderer.path(index) != "core::ops::index::Index" { return None; }
    let Type::ResolvedPath(source) = &imp.for_ else { return None };
    let owner = krate.index.get(&source.id)?;
    if owner.crate_id != 0 || owner.deprecation.is_some() { return None; }
    let [GenericArg::Type(subscript)] = plain_args(index)? else { return None };
    let output = imp.items.iter().filter_map(|id| krate.index.get(id)).find_map(|item| match &item.inner {
        ItemEnum::AssocType { type_: Some(ty), .. } if item.name.as_deref() == Some("Output") => Some(ty),
        _ => None,
    })?;
    if let Type::ResolvedPath(range) = subscript {
        let Type::Slice(element) = output else { return None };
        return (renderer.path(range) == "core::ops::range::RangeFull" && matches!(plain_args(range), Some([]))
            && surface::general_receiver(krate, imp, source)).then_some((source, element.as_ref()));
    }
    let Type::Generic(index_name) = subscript else { return None };
    let Type::QualifiedPath { name, args: None, self_type, trait_: Some(projection) } = output else { return None };
    if name != "Output" || self_type.as_ref() != subscript || renderer.path(projection) != SLICE_INDEX { return None; }
    let [GenericArg::Type(Type::Slice(element))] = plain_args(projection)? else { return None };
    let projection = portable_path(projection, renderer);

    // RangeFull satisfies SliceIndex<[T]> with Output = [T]. Discharge only that obligation,
    // then check that the impl covers every instantiation of the collection.
    let mut general = imp.clone();
    let position = general.generics.params.iter().position(|p| &p.name == index_name)?;
    let GenericParamDefKind::Type { mut bounds, .. } = general.generics.params.remove(position).kind else { return None };
    general.generics.where_predicates.retain(|predicate| {
        if let WherePredicate::BoundPredicate { type_, bounds: extra, generic_params } = predicate
            && type_ == subscript && generic_params.is_empty() {
            bounds.extend_from_slice(extra);
            return false;
        }
        true
    });
    (!bounds.is_empty() && bounds.iter().all(|b| matches!(b,
        GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None }
            if generic_params.is_empty() && portable_path(trait_, renderer) == projection))
        && surface::general_receiver(krate, &general, source)).then_some((source, element.as_ref()))
}

/// A single standard Deref impl for Wrapper<P> with Target = P. Any extra obligation could specialize the impl.
fn derefs_to_argument(krate: &Crate, renderer: &Renderer, owner: Id, def: &Struct) -> bool {
    let [formal] = def.generics.params.as_slice() else { return false };
    let GenericParamDefKind::Type { bounds: declared, .. } = &formal.kind else { return false };
    // An outer public field can take precedence over a field on its deref target.
    if let StructKind::Plain { fields, .. } = &def.kind
        && fields.iter().any(|id| krate.index.get(id).is_some_and(|f| matches!(f.visibility, rustdoc_types::Visibility::Public))) { return false; }
    let mut impls = def.impls.iter().filter_map(|id| match &krate.index.get(id)?.inner {
        ItemEnum::Impl(imp) if imp.trait_.as_ref().is_some_and(|p| renderer.path(p) == DEREF && matches!(plain_args(p), Some([]))) => Some(imp),
        _ => None,
    });
    let Some(imp) = impls.next() else { return false };
    if impls.next().is_some() || imp.is_negative || imp.is_synthetic || imp.blanket_impl.is_some() { return false; }
    let (Type::ResolvedPath(path), [param]) = (&imp.for_, imp.generics.params.as_slice()) else { return false };
    let GenericParamDefKind::Type { bounds, .. } = &param.kind else { return false };
    if path.id != owner || !matches!(plain_args(path), Some([GenericArg::Type(Type::Generic(name))]) if name == &param.name)
        || bounds != declared || imp.generics.where_predicates != def.generics.where_predicates { return false; }
    imp.items.iter().filter_map(|id| krate.index.get(id)).any(|i| i.name.as_deref() == Some("Target")
        && matches!(&i.inner, ItemEnum::AssocType { type_: Some(Type::Generic(name)), .. } if name == &param.name))
}

/// An impl for the whole type, with at most `Send` or `Sync` obligations on its type parameters.
/// The caller checks both markers on every concrete argument before using a conditional impl.
fn thread_safe_definition(krate: &Crate, renderer: &Renderer, owner: Id, impls: &[Id], arity: usize) -> bool {
    const MARKERS: [&str; 2] = ["core::marker::Send", "core::marker::Sync"];
    let marker_bound = |bound: &GenericBound| matches!(bound,
        GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::None }
        if generic_params.is_empty() && MARKERS.contains(&renderer.path(trait_).as_str()));
    let markers = impls.iter().filter_map(|id| {
        let ItemEnum::Impl(imp) = &krate.index.get(id)?.inner else { return None };
        let marker = renderer.path(imp.trait_.as_ref()?);
        if !MARKERS.contains(&marker.as_str()) || imp.is_negative || imp.blanket_impl.is_some() {
            return None;
        }
        let Type::ResolvedPath(path) = &imp.for_ else { return None };
        let args = plain_args(path)?;
        let params = &imp.generics.params;
        if path.id != owner || args.len() != arity || params.len() != arity {
            return None;
        }
        let general = params.iter().zip(args).all(|(param, arg)|
            matches!(&param.kind, GenericParamDefKind::Type { bounds, .. } if bounds.iter().all(marker_bound))
                && matches!(arg, GenericArg::Type(Type::Generic(name)) if *name == param.name));
        let supported = imp.generics.where_predicates.iter().all(|pred| matches!(pred,
            WherePredicate::BoundPredicate { type_: Type::Generic(name), bounds, generic_params }
            if generic_params.is_empty() && params.iter().any(|p| p.name == *name) && bounds.iter().all(marker_bound)));
        (general && supported).then_some(marker)
    });
    MARKERS.iter().all(|required| markers.clone().any(|path| path == *required))
}

fn non_exhaustive(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attribute| matches!(attribute, Attribute::NonExhaustive))
}

/// `ty` with every path written canonically under an id no renderer knows.
fn portable(ty: &Type, renderer: &Renderer) -> Type {
    match ty {
        Type::ResolvedPath(path) => Type::ResolvedPath(portable_path(path, renderer)),
        Type::DynTrait(object) => {
            let mut object = object.clone();
            for bound in &mut object.traits { bound.trait_ = portable_path(&bound.trait_, renderer); }
            Type::DynTrait(object)
        }
        Type::ImplTrait(bounds) => {
            let mut bounds = bounds.clone();
            for bound in &mut bounds {
                if let GenericBound::TraitBound { trait_, .. } = bound {
                    *trait_ = portable_path(trait_, renderer);
                }
            }
            Type::ImplTrait(bounds)
        }
        other => map_children(other, &|ty| portable(ty, renderer)),
    }
}

/// Trait paths and associated type equalities have IDs local to the declaring rustdoc document.
fn portable_path(path: &Path, renderer: &Renderer) -> Path {
    let mut mapped = map_args(path, &|ty| portable(ty, renderer));
    mapped.path = renderer.path(path);
    mapped.id = UNKNOWN_ID;
    if let Some(GenericArgs::AngleBracketed { constraints, .. }) = mapped.args.as_deref_mut() {
        for constraint in constraints {
            if let AssocItemConstraintKind::Equality(Term::Type(item)) = &mut constraint.binding {
                *item = portable(item, renderer);
            }
        }
    }
    mapped
}

/// `ty` with `f` applied to the types it holds through a reference, pointer, slice, array or
/// tuple; other types come back unchanged.
fn map_children(ty: &Type, f: &dyn Fn(&Type) -> Type) -> Type {
    match ty {
        Type::BorrowedRef { lifetime, is_mutable, type_ } => Type::BorrowedRef { lifetime: lifetime.clone(), is_mutable: *is_mutable, type_: Box::new(f(type_)) },
        Type::RawPointer { is_mutable, type_ } => Type::RawPointer { is_mutable: *is_mutable, type_: Box::new(f(type_)) },
        Type::Slice(inner) => Type::Slice(Box::new(f(inner))),
        Type::Array { type_, len } => Type::Array { type_: Box::new(f(type_)), len: len.clone() },
        Type::Tuple(types) => Type::Tuple(types.iter().map(f).collect()),
        other => other.clone(),
    }
}

/// `path` with `f` applied to its type arguments.
fn map_args(path: &Path, f: &dyn Fn(&Type) -> Type) -> Path {
    let args = path.args.as_deref().map(|args| {
        Box::new(match args {
            GenericArgs::AngleBracketed { args, constraints } => GenericArgs::AngleBracketed {
                args: args
                    .iter()
                    .map(|arg| match arg {
                        GenericArg::Type(ty) => GenericArg::Type(f(ty)),
                        other => other.clone(),
                    })
                    .collect(),
                constraints: constraints.clone(),
            },
            other => other.clone(),
        })
    });
    Path { path: path.path.clone(), id: path.id, args }
}

/// `ty` with the type parameters in `bindings` replaced.
fn substitute(ty: &Type, bindings: &BTreeMap<String, Type>) -> Type {
    match ty {
        Type::Generic(name) => bindings.get(name).cloned().unwrap_or_else(|| ty.clone()),
        Type::ResolvedPath(path) => Type::ResolvedPath(map_args(path, &|arg| substitute(arg, bindings))),
        other => map_children(other, &|ty| substitute(ty, bindings)),
    }
}

/// std's `io::Result<T>`, an alias of `Result<T, io::Error>`; std has no rustdoc JSON to read it
/// from.
fn io_result(canonical: &str) -> Option<Alias> {
    IO_RESULT.contains(&canonical).then(|| {
        let written = |path: &str, args: Vec<GenericArg>| {
            let args = (!args.is_empty()).then(|| Box::new(GenericArgs::AngleBracketed { args, constraints: Vec::new() }));
            Type::ResolvedPath(Path { path: path.to_owned(), id: UNKNOWN_ID, args })
        };
        let ok = GenericArg::Type(Type::Generic("T".to_owned()));
        let error = GenericArg::Type(written("core::io::error::Error", Vec::new()));
        Alias { params: vec![("T".to_owned(), None)], target: written("core::result::Result", vec![ok, error]), generic: true }
    })
}

/// The mirror name of a public path through the root crate: `demo::remote::Direction` becomes
/// `RemoteDirection`.
#[must_use]
pub fn mirror_name(path: &str) -> Option<String> {
    let mut segments = path.split("::");
    segments.next()?;
    let name: String = segments.map(pascal).collect();
    (!name.is_empty()).then_some(name)
}

/// `tree_diff` becomes `TreeDiff`; names already in Pascal case stay.
fn pascal(segment: &str) -> String {
    segment
        .trim_start_matches("r#")
        .split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map(|first| first.to_uppercase().chain(chars).collect::<String>()).unwrap_or_default()
        })
        .collect()
}

/// Whether a value's type contains the named generic parameter.
fn mentions_parameter(ty: &Type, parameter: &str) -> bool {
    match ty {
        Type::Generic(name) => name == parameter,
        Type::BorrowedRef { type_, .. } | Type::RawPointer { type_, .. } | Type::Slice(type_) | Type::Array { type_, .. } => mentions_parameter(type_, parameter),
        Type::Tuple(types) => types.iter().any(|ty| mentions_parameter(ty, parameter)),
        Type::ResolvedPath(path) => type_args(path).iter().any(|arg| mentions_parameter(arg, parameter)),
        _ => false,
    }
}
/// The specific category of a std trait, if it has one.
fn trait_category(canonical: &str) -> Option<Category> {
    match canonical {
        "core::ops::function::Fn" | "core::ops::function::FnMut" | "core::ops::function::FnOnce" => Some(Category::Callback),
        READ | "std::io::Write" | "std::io::BufRead" => Some(Category::Io),
        ITERATOR | "core::iter::traits::double_ended::DoubleEndedIterator" | "core::iter::traits::exact_size::ExactSizeIterator" => {
            Some(Category::Iterator)
        }
        _ => None,
    }
}

/// The `Item` type of an `Iterator<Item = ...>` or `IntoIterator<Item = ...>` bound.
fn iterator_item(trait_: &Path) -> Option<&Type> {
    let Some(GenericArgs::AngleBracketed { constraints, .. }) = trait_.args.as_deref() else { return None };
    constraints.iter().find_map(|constraint| match &constraint.binding {
        AssocItemConstraintKind::Equality(Term::Type(item)) if constraint.name == "Item" => Some(item),
        _ => None,
    })
}

fn is_byte(ty: &Type) -> bool {
    matches!(ty, Type::Primitive(name) if name == "u8")
}

/// Whether the std carrier a conversion passes implements a std trait: `&str`, `String`,
/// `&[u8]`, `Vec<u8>` and `PathBuf` are `Clone`, `Send` and `Sync`, and `&str` and `&[u8]` are
/// `Copy`.
fn carrier_implements(trait_path: &str, conversion: &Conversion) -> bool {
    match trait_path {
        "core::clone::Clone" | "core::marker::Send" | "core::marker::Sync" => matches!(conversion.mapping, Mapping::String | Mapping::Bytes | Mapping::Path),
        "core::marker::Copy" => conversion.borrowed && matches!(conversion.mapping, Mapping::String | Mapping::Bytes),
        _ => false,
    }
}

/// Whether `path` is `prefix` or lies below it.
fn is_under(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix).is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::tests::{bound, resolved, shared};
    use rustdoc_types::{AssocItemConstraint, GenericArg};

    const REPO: &str = "demo::inner::Repo";

    fn renderer() -> Renderer {
        Renderer::from_paths([
            (1, "alloc::string::String"),
            (2, "bstr::bstr::BStr"),
            (3, "core::convert::AsRef"),
            (4, "std::path::Path"),
            (5, "core::result::Result"),
            (6, "core::option::Option"),
            (7, "demo::Error"),
            (8, "demo::Iter"),
            (9, "core::ops::function::FnMut"),
            (10, "core::iter::traits::collect::IntoIterator"),
            (11, "core::sync::atomic::AtomicBool"),
            (12, "demo::AsBytes"),
            (13, "demo::Platform"),
            (14, "demo::Repo"),
            (15, "demo::Mode"),
            (16, "demo::Event"),
            (17, "demo::List"),
            (18, "demo::Pair"),
            (19, "demo::Stats"),
            (20, "demo::Label"),
            (21, "demo::Holder"),
            (22, "demo::Open"),
            (23, "demo::Count"),
            (24, "demo::Res"),
            (25, "core::io::error::Result"),
            (26, "demo::Counted"),
            (27, "core::marker::Sized"),
            (28, "core::convert::TryInto"),
            (29, "core::clone::Clone"),
            (30, "demo::Name"),
            (31, "core::convert::Into"),
            (32, "demo::Entry"),
        ])
    }

    fn method(receiver: Receiver, params: Vec<(&str, Type)>, output: Option<Type>) -> Function {
        Function {
            path: "demo::Repo::method".to_owned(),
            deref_owner: None,
            name: "method".to_owned(),
            owner: Some(REPO.to_owned()),
            owner_public: Some("demo::Repo".to_owned()),
            scoped_receiver: true,
            constructor_lifetime: None,
            local_lifetimes: Vec::new(),
            receiver,
            params: params.into_iter().map(|(name, ty)| (name.to_owned(), ty)).collect(),
            output,
            generics: BTreeMap::new(),
            has_other_bounds: false,
            owned_identity: None,
            independent_inputs: Vec::new(),
            consts: Vec::new(),
            deprecated: false,
            header: crate::surface::TEST_HEADER,
        }
    }

    fn implementations() -> Implementations {
        Implementations::from_pairs([(ITERATOR, "demo::Iter"), ("demo::AsBytes", "[u8]")])
    }

    fn classify(function: &Function) -> Verdict {
        let renderer = renderer();
        let overrides = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle), ("bstr::bstr::BStr".to_owned(), Mapping::Bytes)]);
        let excluded = vec!["demo::schema".to_owned()];
        let implementations = implementations();
        Classifier::new(&renderer, &overrides, &excluded, &implementations).classify(function)
    }

    fn category(function: &Function) -> Option<Category> {
        classify(function).reasons.first().map(|reason| reason.category)
    }

    fn unit(name: &str) -> VariantDef {
        VariantDef { name: name.to_owned(), discriminant: None, fields: VariantFields::Unit, constructible: true }
    }

    fn enum_def(public: &str, variants: Vec<VariantDef>) -> EnumDef {
        EnumDef { public: public.to_owned(), variants, call_lifetimes: Vec::new(), open: false, generic: false }
    }

    /// A fieldless enum, a data enum, a recursive one and a generic one, all under `demo`.
    fn enums() -> Implementations {
        let renamed = VariantDef { fields: VariantFields::Named(vec![("to".to_owned(), resolved(1, Vec::new()))]), ..unit("Renamed") };
        let next = VariantDef { fields: VariantFields::Tuple(vec![resolved(17, Vec::new())]), ..unit("Next") };
        Implementations::from_pairs([(ITERATOR, "demo::Iter")])
            .with_root("demo")
            .with_enum("demo::Mode", enum_def("demo::Mode", vec![unit("Read"), unit("Write")]))
            .with_enum("demo::Event", EnumDef { open: true, ..enum_def("demo::Event", vec![renamed, unit("Closed")]) })
            .with_enum("demo::List", enum_def("demo::List", vec![next, unit("End")]))
            .with_enum("demo::Pair", EnumDef { generic: true, ..enum_def("demo::Pair", vec![unit("Left")]) })
    }

    #[test]
    fn enums_cross_as_mirrors_unless_recursive_generic_or_unnamed() {
        let renderer = renderer();
        let implementations = enums();
        let overrides = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle)]);
        let classifier = Classifier::new(&renderer, &overrides, &[], &implementations);
        let category = |output: Type| classifier.classify(&method(Receiver::Shared, Vec::new(), Some(output))).reasons.first().map(|reason| reason.category);
        assert_eq!(category(resolved(15, Vec::new())), None, "a fieldless enum");
        assert_eq!(category(resolved(16, Vec::new())), None, "a data enum whose payload maps");
        assert_eq!(category(shared(resolved(16, Vec::new()))), None, "a borrowed data enum");
        assert_eq!(category(resolved(17, Vec::new())), Some(Category::Unsupported), "a recursive enum");
        assert_eq!(category(resolved(18, Vec::new())), Some(Category::Generic), "a generic enum");
        let parameter = classifier.classify(&method(Receiver::Shared, vec![("mode", resolved(15, Vec::new()))], None));
        assert_eq!(parameter.class, Class::Automatic);
        assert_eq!(implementations.mirror("demo::Mode"), Some("Mode"));
        assert_eq!(implementations.nameable("demo::Mode").as_deref(), Some("demo::Mode"));
    }

    #[test]
    fn consuming_mirror_methods_require_a_closed_copy_enum() {
        let renderer = renderer();
        let owner = "demo::Mode";
        let overrides = BTreeMap::new();
        let function = Function {
            path: "demo::Mode::method".to_owned(), owner: Some(owner.to_owned()), owner_public: Some(owner.to_owned()),
            ..method(Receiver::Value, Vec::new(), Some(Type::Generic("Self".to_owned())))
        };
        let classify = |def: EnumDef, copy_type: &str| {
            let facts = Implementations::from_pairs([("core::marker::Copy", copy_type)]).with_root("demo").with_enum(owner, def);
            Classifier::new(&renderer, &overrides, &[], &facts).classify(&function).class
        };
        let closed = enum_def(owner, vec![unit("Read"), unit("Write")]);
        assert_eq!(classify(closed.clone(), owner), Class::Automatic);
        assert_eq!(classify(closed.clone(), "&demo::Mode"), Class::Decision);
        assert_eq!(classify(EnumDef { open: true, ..closed.clone() }, owner), Class::Decision);
        assert_eq!(classify(EnumDef { generic: true, ..closed }, owner), Class::Decision);
        let data = VariantDef { fields: VariantFields::Tuple(vec![Type::Primitive("u8".into())]), ..unit("Value") };
        let payload = enum_def(owner, vec![data]);
        assert_eq!(classify(payload.clone(), owner), Class::Decision, "an erased trait reference alone cannot prove Copy");
        let mut facts = Implementations::default().with_root("demo").with_enum(owner, payload);
        facts.unconditional_traits.entry(owner.into()).or_default().insert("core::marker::Copy".into());
        let types = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle)]);
        let classifier = Classifier::new(&renderer, &types, &[], &facts);
        assert_eq!(classifier.classify(&function).class, Class::Automatic);
        assert!(classifier.mirror_owner(&Function { scoped_receiver: false, ..function.clone() }).is_none());
        assert!(classifier.mirror_owner(&Function { params: vec![("arg".into(), Type::Primitive("u8".into()))], ..function.clone() }).is_none());
        let ctx = crate::facade::Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "", vector_helpers: crate::manifest::VectorHelpers::Manual };
        let source = crate::facade::emit(&[&function], &ctx).unwrap().source;
        assert!(source.contains("receiver: &Mode") && source.contains("from_mode(receiver)") && source.contains("demo::Mode::method(receiver)"));
    }

    #[test]
    fn owned_scalar_query_copies_only_a_concrete_copy_receiver() {
        let renderer = renderer();
        let owner = "demo::Open";
        let types = BTreeMap::from([(owner.to_owned(), Mapping::Owned)]);
        let query = Function {
            path: format!("{owner}::score"), name: "score".into(), owner: Some(owner.into()), owner_public: Some(owner.into()),
            ..method(Receiver::Value, Vec::new(), Some(Type::Primitive("u32".into())))
        };
        let mut facts = Implementations::from_pairs([("core::marker::Copy", "&demo::Open"), ("core::clone::Clone", owner)]);
        assert_eq!(Classifier::new(&renderer, &types, &[], &facts).classify(&query).class, Class::Decision);
        facts.unconditional_traits.entry(owner.into()).or_default().insert("core::marker::Copy".into());
        let classifier = Classifier::new(&renderer, &types, &[], &facts);
        assert_eq!(classifier.classify(&query).class, Class::Automatic);
        assert!(!classifier.copied_scalar_query(&Function { scoped_receiver: false, ..query.clone() }));
        assert!(!classifier.copied_scalar_query(&Function { output: Some(shared(Type::Primitive("u32".into()))), ..query.clone() }));
        let ctor = Function { path: format!("{owner}::new"), name: "new".into(), receiver: Receiver::None, output: Some(Type::Generic("Self".into())), ..query.clone() };
        let ctx = crate::facade::Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "", vector_helpers: crate::manifest::VectorHelpers::Manual };
        let source = crate::facade::emit(&[&ctor, &query], &ctx).unwrap().source;
        assert!(source.contains("pub fn score(&self)") && source.contains("self.inner.as_ref().expect(\"owned Rust object already consumed\").score()"), "{source}");
        let specialized = facts.with_facts([], &[owner]);
        assert!(!Classifier::new(&renderer, &types, &[], &specialized).copied_scalar_query(&query));
    }

    #[test]
    fn const_generic_parameters_are_blockers() {
        let mut sized = method(Receiver::Shared, Vec::new(), Some(Type::Primitive("usize".to_owned())));
        assert_eq!(classify(&sized).class, Class::Automatic);
        sized.consts = vec![("N".to_owned(), Type::Primitive("usize".to_owned()))];
        let reasons: Vec<String> = classify(&sized).reasons.iter().map(ToString::to_string).collect();
        assert_eq!(reasons, ["generic: const generic parameter `N`"], "the facade has no value for it");
        assert_eq!(sized.signature(&renderer()), "fn method<const N: usize>(&self) -> usize", "and it is part of the signature hash");
    }

    #[test]
    fn mirror_names_follow_the_public_path_and_drop_clashes() {
        assert_eq!(mirror_name("demo::remote::Direction").as_deref(), Some("RemoteDirection"));
        assert_eq!(mirror_name("demo::tree_diff::r#Change").as_deref(), Some("TreeDiffChange"));
        let clash = Implementations::default()
            .with_root("demo")
            .with_enum("demo::a::B", enum_def("demo::a::B", vec![unit("X")]))
            .with_enum("demo::inner::AB", enum_def("demo::AB", vec![unit("Y")]));
        assert_eq!((clash.mirror("demo::a::B"), clash.mirror("demo::inner::AB")), (None, None));
    }

    #[test]
    fn mirror_names_follow_reexports_through_globs_and_other_crates() {
        let implementations = Implementations::default()
            .with_root("demo")
            .with_reexport("demo", "demo_diff", "demo::diff")
            .with_reexport("demo_diff", "demo_text_diff", "demo_diff::blob")
            .with_reexport("demo", "demo_hash", "demo::hash")
            .with_enum("demo_text_diff::Algorithm", enum_def("demo_text_diff::Algorithm", vec![unit("Myers")]))
            .with_enum("demo_hash::Kind", enum_def("demo_hash::Kind", vec![unit("Sha1")]));
        assert_eq!(implementations.nameable("demo_text_diff::Algorithm").as_deref(), Some("demo::diff::blob::Algorithm"));
        assert_eq!(implementations.mirror("demo_text_diff::Algorithm"), Some("DiffBlobAlgorithm"));
        assert_eq!(implementations.mirror("demo_hash::Kind"), Some("HashKind"));
    }

    /// A record, a borrowed view, a struct holding only the runtime handle, one holding a
    /// reference back to it beside its data, and a `#[non_exhaustive]` one.
    fn records() -> Implementations {
        let record = |public: &str, fields: Vec<(&str, Type)>| StructDef {
            public: public.to_owned(),
            fields: fields.into_iter().map(|(name, ty)| (name.to_owned(), ty)).collect(),
            borrows: false,
            call_lifetime: None,
            sole_type_parameter: None,
            constructible: true,
            generic: false,
        };
        let stats = record("demo::Stats", vec![("count", Type::Primitive("u32".to_owned())), ("mode", resolved(15, Vec::new()))]);
        let text = Type::BorrowedRef { lifetime: Some("'a".to_owned()), is_mutable: false, type_: Box::new(Type::Primitive("str".to_owned())) };
        let label = StructDef { borrows: true, call_lifetime: Some("'a".to_owned()), ..record("demo::Label", vec![("text", text)]) };
        let holder = record("demo::Holder", vec![("repo", shared(resolved(14, Vec::new())))]);
        let entry = record("demo::Entry", vec![("count", Type::Primitive("u32".to_owned())), ("repo", shared(resolved(14, Vec::new())))]);
        let open = StructDef { constructible: false, ..record("demo::Open", vec![("flag", Type::Primitive("bool".to_owned()))]) };
        enums()
            .with_struct("demo::Stats", stats)
            .with_struct("demo::Label", label)
            .with_struct("demo::Holder", holder)
            .with_struct("demo::Entry", entry)
            .with_struct("demo::Open", open)
    }

    #[test]
    fn record_factories_follow_the_declaring_type_and_its_mappings() {
        let renderer = renderer();
        let implementations = records();
        let overrides = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle)]);
        let classifier = Classifier::new(&renderer, &overrides, &[], &implementations);
        let factory = |owner: &str, receiver| Function {
            path: format!("{owner}::preset"),
            name: "preset".to_owned(),
            owner: Some(owner.to_owned()),
            owner_public: Some(owner.to_owned()),
            ..method(receiver, Vec::new(), Some(Type::Generic("Self".to_owned())))
        };
        assert_eq!(classifier.classify(&factory("demo::Stats", Receiver::None)).class, Class::Automatic);
        assert_eq!(classifier.classify(&factory("demo::Holder", Receiver::None)).class, Class::Decision);
        assert_eq!(classifier.classify(&factory("demo::Stats", Receiver::Shared)).class, Class::Automatic);
        for owner in ["demo::Holder", "demo::Label", "demo::Open"] {
            assert_eq!(classifier.classify(&factory(owner, Receiver::Shared)).class, Class::Decision);
        }
        for receiver in [Receiver::Exclusive, Receiver::Value] {
            assert_eq!(classifier.classify(&factory("demo::Stats", receiver)).class, Class::Decision);
        }
        let mappings = BTreeMap::from([("demo::Stats".to_owned(), Mapping::Owned)]);
        let classifier = Classifier::new(&renderer, &mappings, &[], &implementations);
        let mapped = factory("demo::Stats", Receiver::None);
        assert_eq!(classifier.transparent(&mapped).output, mapped.output);
    }

    #[test]
    fn structs_cross_as_mirrors_unless_they_hold_the_handle_or_cannot_be_built() {
        let renderer = renderer();
        let implementations = records();
        let overrides = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle)]);
        let classifier = Classifier::new(&renderer, &overrides, &[], &implementations);
        let result = |id: u32| classifier.classify(&method(Receiver::Shared, Vec::new(), Some(resolved(id, Vec::new())))).reasons;
        let parameter = |id: u32| classifier.classify(&method(Receiver::Shared, vec![("value", resolved(id, Vec::new()))], None)).reasons;
        assert!(result(19).is_empty() && parameter(19).is_empty(), "a record crosses both ways");
        assert!(result(20).is_empty(), "a borrowed view crosses as a result");
        assert!(parameter(20).is_empty(), "a record can borrow its text from the input mirror");
        assert!(result(22).is_empty(), "a `#[non_exhaustive]` struct crosses as a result");
        assert!(parameter(22)[0].detail.ends_with("demo::Open: `#[non_exhaustive]`, so its mirror cannot build it"), "{:?}", parameter(22));
        let holder = result(21);
        assert_eq!((holder[0].category, holder[0].detail.as_str()), (Category::Unmapped, "demo::Holder: field `repo` holds the runtime handle"));
        assert!(result(32).is_empty(), "a result leaves out the reference back to the handle");
        assert!(parameter(32)[0].detail.ends_with("demo::Entry: field `repo` holds the runtime handle"), "{:?}", parameter(32));
        assert_eq!(implementations.mirror("demo::Stats"), Some("Stats"));
    }

    #[test]
    fn tuple_results_and_slice_parameters_cross() {
        let renderer = renderer();
        let implementations = records();
        let overrides = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle)]);
        let classifier = Classifier::new(&renderer, &overrides, &[], &implementations);
        let reasons = |params: Vec<(&str, Type)>, output: Option<Type>| classifier.classify(&method(Receiver::Shared, params, output)).reasons;
        let pair = || Type::Tuple(vec![Type::Primitive("u32".to_owned()), resolved(19, Vec::new())]);
        assert!(reasons(Vec::new(), Some(pair())).is_empty(), "a tuple result crosses as a record");
        assert_eq!(reasons(vec![("pair", pair())], None)[0].category, Category::Unsupported, "a tuple parameter does not");
        let slice = |item: Type| shared(Type::Slice(Box::new(item)));
        assert!(reasons(vec![("names", slice(resolved(1, Vec::new())))], None).is_empty(), "a slice of text");
        assert!(reasons(vec![("paths", slice(shared(resolved(4, Vec::new()))))], None).is_empty(), "a slice of borrowed paths");
        assert!(reasons(vec![("stats", slice(resolved(19, Vec::new())))], None).is_empty(), "a slice of records");
        assert_eq!(reasons(Vec::new(), Some(slice(resolved(1, Vec::new()))))[0].category, Category::Borrowed, "a slice result waits");
    }

    #[test]
    fn half_open_ranges_only_accept_ffi_safe_integer_bounds() {
        for integer in ["u8", "u16", "u32", "u64", "usize", "i8", "i16", "i32", "i64", "isize"] {
            assert!(ffi_integer(integer), "{integer} should preserve both bounds");
        }
        for other in ["f32", "f64", "char", "bool", "u128", "i128", "String"] {
            assert!(!ffi_integer(other), "{other} has no automatic half-open range carrier");
        }
    }
    #[test]
    fn built_in_nonzero_carriers_exclude_unsupported_128_bit_types() {
        for (name, carrier) in [
            ("NonZeroU8", "u8"), ("NonZeroU16", "u16"), ("NonZeroU32", "u32"),
            ("NonZeroU64", "u64"), ("NonZeroUsize", "usize"),
            ("NonZeroI8", "i8"), ("NonZeroI16", "i16"), ("NonZeroI32", "i32"),
            ("NonZeroI64", "i64"), ("NonZeroIsize", "isize"),
        ] {
            assert_eq!(nonzero_primitive(&format!("core::num::nonzero::{name}")), Some(carrier));
        }
        assert_eq!(nonzero_primitive("core::num::nonzero::NonZeroU128"), None);
        assert_eq!(nonzero_primitive("core::num::nonzero::NonZeroI128"), None);
    }
    #[test]
    fn shared_mapping_requires_a_concrete_arc_alias_and_keeps_it_named() {
        let arc = |inner: Type| Type::ResolvedPath(Path {
            path: "alloc::sync::Arc".to_owned(), id: UNKNOWN_ID,
            args: Some(Box::new(GenericArgs::AngleBracketed {
                args: vec![GenericArg::Type(inner)], constraints: Vec::new(),
            })),
        });
        let facts = Implementations::default()
            .with_alias("demo::SharedToken", Vec::new(), arc(Type::Primitive("u32".to_owned())))
            .with_alias("demo::NotShared", Vec::new(), Type::Primitive("u32".to_owned()))
            .with_alias("demo::GenericShared", vec![("T", None)], arc(Type::Generic("T".to_owned())));
        assert!(facts.is_shared_alias("demo::SharedToken"));
        assert!(!facts.is_shared_alias("demo::NotShared"));
        assert!(!facts.is_shared_alias("demo::GenericShared"));
        let renderer = Renderer::from_paths([(1, "demo::SharedToken")]);
        let mapping = BTreeMap::from([("demo::SharedToken".to_owned(), Mapping::Shared)]);
        let classifier = Classifier::new(&renderer, &mapping, &[], &facts);
        assert!(classifier.validate().is_ok());
        assert_eq!(classifier.transparent(&method(Receiver::None, Vec::new(), Some(resolved(1, Vec::new())))).output, Some(resolved(1, Vec::new())));
        let invalid = BTreeMap::from([("demo::NotShared".to_owned(), Mapping::Shared)]);
        assert!(Classifier::new(&renderer, &invalid, &[], &facts).validate().is_err());
        let generic = BTreeMap::from([("demo::GenericShared".to_owned(), Mapping::Shared)]);
        assert!(Classifier::new(&renderer, &generic, &[], &facts).validate().is_err());
    }
    #[test]
    fn aliases_are_transparent() {
        let renderer = renderer();
        let written = |path: &str| Type::ResolvedPath(Path { path: path.to_owned(), id: UNKNOWN_ID, args: None });
        let counted = StructDef {
            public: "demo::Counted".to_owned(),
            fields: vec![("count".to_owned(), written("demo::Count"))],
            borrows: false,
            call_lifetime: None,
            sole_type_parameter: None,
            constructible: true,
            generic: false,
        };
        let result = resolved(5, vec![GenericArg::Type(Type::Generic("T".to_owned())), GenericArg::Type(Type::Generic("E".to_owned()))]);
        let implementations = records()
            .with_alias("demo::Count", Vec::new(), Type::Primitive("u32".to_owned()))
            .with_alias("demo::Res", vec![("T", None), ("E", Some(resolved(7, Vec::new())))], result)
            .with_struct("demo::Counted", counted);
        let overrides = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle)]);
        let classifier = Classifier::new(&renderer, &overrides, &[], &implementations);
        let reasons = |output: Type| classifier.classify(&method(Receiver::Shared, Vec::new(), Some(output))).reasons;
        let count = || resolved(23, Vec::new());
        assert!(reasons(count()).is_empty(), "an alias of a primitive");
        assert!(reasons(resolved(26, Vec::new())).is_empty(), "a record with an aliased field");
        assert!(reasons(resolved(24, vec![GenericArg::Type(count())])).is_empty(), "a generic alias with a default argument");
        assert!(reasons(resolved(25, vec![GenericArg::Type(count())])).is_empty(), "std's io::Result");
        assert_eq!(implementations.struct_def("demo::Counted").map(|def| def.fields[0].1.clone()), Some(Type::Primitive("u32".to_owned())));
    }

    fn as_ref(target: Type) -> Type {
        Type::ImplTrait(vec![bound(3, vec![GenericArg::Type(target)])])
    }

    #[test]
    fn mapped_methods_on_the_runtime_handle_are_automatic() {
        let result = resolved(5, vec![GenericArg::Type(resolved(6, vec![GenericArg::Type(shared(resolved(2, Vec::new())))])), GenericArg::Type(resolved(7, Vec::new()))]);
        let function = method(Receiver::Shared, vec![("path", as_ref(resolved(4, Vec::new())))], Some(result));
        assert_eq!(classify(&function), Verdict { class: Class::Automatic, reasons: Vec::new() });
    }

    #[test]
    fn receivers_take_the_runtime_handle_by_reference() {
        assert_eq!(category(&method(Receiver::Exclusive, Vec::new(), None)), None, "its holder keeps what `&mut self` changes");
        let itself = Type::BorrowedRef { lifetime: None, is_mutable: true, type_: Box::new(Type::Generic("Self".to_owned())) };
        assert_eq!(category(&method(Receiver::Exclusive, Vec::new(), Some(itself))), None, "returning itself, it returns nothing");
        assert_eq!(category(&method(Receiver::Value, Vec::new(), None)), Some(Category::Receiver));
        let mut other_owner = method(Receiver::Shared, Vec::new(), None);
        other_owner.owner = Some("demo::Commit".to_owned());
        other_owner.owner_public = None;
        assert_eq!(category(&other_owner), Some(Category::Receiver));
    }

    #[test]
    fn every_blocker_is_reported_in_order() {
        let function = method(Receiver::Value, vec![("error", resolved(7, Vec::new()))], Some(resolved(8, Vec::new())));
        let categories: Vec<Category> = classify(&function).reasons.iter().map(|reason| reason.category).collect();
        assert_eq!(categories, [Category::Receiver, Category::Unmapped, Category::Iterator]);
    }

    #[test]
    fn blockers_name_the_type_they_are_about() {
        let function = method(Receiver::Value, vec![("error", resolved(7, Vec::new()))], None);
        let verdict = classify(&function);
        let types: Vec<Option<&str>> = verdict.reasons.iter().map(|reason| reason.ty.as_deref()).collect();
        assert_eq!(types, [None, Some("demo::Error")]);
        let mut elsewhere = method(Receiver::Shared, Vec::new(), None);
        elsewhere.owner = Some("demo::Other".to_owned());
        elsewhere.owner_public = None;
        assert_eq!(classify(&elsewhere).reasons[0].ty.as_deref(), Some("demo::Other"));
    }

    #[test]
    fn references_keep_their_arguments_and_borrowed_implementers_count() {
        let implementations = Implementations::from_pairs([("core::convert::AsRef<[u8]>", "demo::Blob"), ("core::convert::From<&[u8]>", "&demo::Name")]);
        assert!(implementations.implements_reference("demo::Blob", "core::convert::AsRef<[u8]>"));
        assert!(!implementations.implements_reference("demo::Blob", "core::convert::AsRef<str>"));
        assert!(implementations.implements_reference("demo::Name", "core::convert::From<&[u8]>"));
        assert!(implementations.implements("demo::Blob", "core::convert::AsRef"));
    }

    fn keyed_classifier<'a>(renderer: &'a Renderer, implementations: &'a Implementations, rebuild: &str) -> Classifier<'a> {
        let keyed = Keyed {
            handle: "demo::Repo".to_owned(),
            key: Some("u64".to_owned()),
            rebuild: rebuild.to_owned(),
            fallible: true,
            key_of: Some("{value}.id".to_owned()),
            name: "demo::Commit".to_owned(),
        };
        let overrides = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle), ("demo::Commit".to_owned(), Mapping::Keyed(keyed))]);
        Classifier::new(renderer, &overrides, &[], implementations)
    }

    #[test]
    fn keyed_types_take_self_by_reference_or_value_but_not_mut() {
        let renderer = renderer();
        let implementations = implementations();
        let classifier = keyed_classifier(&renderer, &implementations, "{handle}.find({key})");
        let on_commit = |receiver: Receiver, output: Option<Type>| {
            let mut function = method(receiver, Vec::new(), output);
            function.owner = Some("demo::Commit".to_owned());
            function.owner_public = None;
            classifier.classify(&function).reasons.first().map(|reason| reason.category)
        };
        assert_eq!(on_commit(Receiver::Shared, None), None);
        assert_eq!(on_commit(Receiver::Value, Some(Type::Primitive("u64".to_owned()))), None);
        assert_eq!(on_commit(Receiver::Exclusive, None), Some(Category::MutHandle));
        assert_eq!(on_commit(Receiver::Value, Some(Type::Generic("Self".to_owned()))), Some(Category::Builder));
        assert_eq!(on_commit(Receiver::Shared, Some(Type::Generic("Self".to_owned()))), None);
    }

    #[test]
    fn owned_services_reject_external_lifetimes() {
        let renderer = renderer();
        let implementations = Implementations::default().with_facts([], &["demo::Commit"]);
        let types = BTreeMap::from([("demo::Commit".to_owned(), Mapping::Owned)]);
        let error = Classifier::new(&renderer, &types, &[], &implementations).validate().unwrap_err();
        assert!(error.contains("cannot borrow an external lifetime"), "{error}");
    }
    #[test]
    fn parameters_borrowing_the_handle_wait_for_the_emitter() {
        let repo = shared(resolved(14, Vec::new()));
        assert_eq!(category(&method(Receiver::None, vec![("repo", repo.clone())], None)), Some(Category::Receiver));
        assert_eq!(category(&method(Receiver::Shared, Vec::new(), Some(repo))), None, "results may borrow the handle");
    }

    #[test]
    fn keyed_payloads_are_checked() {
        let renderer = renderer();
        let implementations = implementations();
        assert_eq!(keyed_classifier(&renderer, &implementations, "{handle}.find({key})").validate(), Ok(()));
        let missing = keyed_classifier(&renderer, &implementations, "{handle}.find(7)").validate();
        assert!(missing.is_err_and(|why| why.contains("`rebuild` needs")));
        let mut overrides = BTreeMap::from([("demo::Commit".to_owned(), keyed_classifier(&renderer, &implementations, "{handle}.find({key})").mapping("demo::Commit").expect("keyed"))]);
        overrides.insert("demo::Repo".to_owned(), Mapping::Bytes);
        let wrong_repo = Classifier::new(&renderer, &overrides, &[], &implementations).validate();
        assert!(wrong_repo.is_err_and(|why| why.contains("not mapped as `handle`")));
        let with_key_of = |key_of: &str| {
            let keyed = Keyed {
                handle: "demo::Repo".to_owned(),
                key: Some("u64".to_owned()),
                rebuild: "{handle}.find({key})".to_owned(),
                fallible: true,
                key_of: Some(key_of.to_owned()),
                name: "demo::Commit".to_owned(),
            };
            let overrides = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle), ("demo::Commit".to_owned(), Mapping::Keyed(keyed))]);
            Classifier::new(&renderer, &overrides, &[], &implementations).validate()
        };
        assert!(with_key_of("{value}.id.max({value}.id)").is_err_and(|why| why.contains("exactly once")), "a second use would evaluate the value twice");
        assert!(with_key_of("7").is_err_and(|why| why.contains("exactly once")));
    }

    #[test]
    fn keyless_payloads_are_checked() {
        let renderer = renderer();
        let implementations = implementations();
        let validate = |rebuild: &str, key_of: Option<&str>| {
            let keyed = Keyed {
                handle: "demo::Repo".to_owned(),
                key: None,
                rebuild: rebuild.to_owned(),
                fallible: false,
                key_of: key_of.map(str::to_owned),
                name: "demo::Config".to_owned(),
            };
            let overrides = BTreeMap::from([("demo::Repo".to_owned(), Mapping::Handle), ("demo::Config".to_owned(), Mapping::Keyed(keyed))]);
            Classifier::new(&renderer, &overrides, &[], &implementations).validate()
        };
        assert_eq!(validate("{handle}.config()", None), Ok(()));
        assert!(validate("{handle}.config({key})", None).is_err_and(|why| why.contains("without `key`")));
        assert!(validate("{handle}.config()", Some("{value}.id")).is_err_and(|why| why.contains("`key_of` needs `key`")));
    }

    #[test]
    fn parameters_are_categorized() {
        let callback = Type::ImplTrait(vec![bound(9, Vec::new())]);
        assert_eq!(category(&method(Receiver::None, vec![("each", callback)], None)), Some(Category::Callback));
        let flag = shared(resolved(11, Vec::new()));
        assert_eq!(category(&method(Receiver::None, vec![("interrupt", flag)], None)), Some(Category::Cancellation));
        let names = Type::ImplTrait(vec![GenericBound::TraitBound {
            trait_: rustdoc_types::Path {
                path: "IntoIterator".to_owned(),
                id: rustdoc_types::Id(10),
                args: Some(Box::new(GenericArgs::AngleBracketed {
                    args: Vec::new(),
                    constraints: vec![AssocItemConstraint {
                        name: "Item".to_owned(),
                        args: None,
                        binding: AssocItemConstraintKind::Equality(Term::Type(as_ref(Type::Primitive("str".to_owned())))),
                    }],
                })),
            },
            generic_params: Vec::new(),
            modifier: rustdoc_types::TraitBoundModifier::None,
        }]);
        let verdict = classify(&method(Receiver::None, vec![("names", names)], None));
        assert_eq!(verdict, Verdict { class: Class::Automatic, reasons: Vec::new() }, "an iterable of convertible items crosses as a slice");
    }

    #[test]
    fn bounds_follow_the_type_map_and_trait_implementations() {
        let text = as_ref(Type::Primitive("str".to_owned()));
        assert_eq!(category(&method(Receiver::None, vec![("name", text)], None)), None);
        let unmapped = as_ref(resolved(7, Vec::new()));
        assert_eq!(category(&method(Receiver::None, vec![("error", unmapped)], None)), Some(Category::Generic));
        let bytes_like = vec![bound(12, Vec::new())];
        let function = method(Receiver::None, vec![("data", Type::ImplTrait(bytes_like.clone()))], None);
        assert_eq!(category(&function), None, "a trait implemented for [u8] is satisfied by bytes");
        let renderer = renderer();
        let implementations = implementations();
        let classifier = Classifier::new(&renderer, &BTreeMap::new(), &[], &implementations);
        assert_eq!(classifier.conversion(&bytes_like), Some(Conversion { mapping: Mapping::Bytes, borrowed: true }));
        let as_str = bound(3, vec![GenericArg::Type(Type::Primitive("str".to_owned()))]);
        assert_eq!(classifier.conversion(&[bytes_like[0].clone(), as_str]), None, "bytes satisfy AsBytes but not AsRef<str>");
        let as_error = bound(3, vec![GenericArg::Type(resolved(7, Vec::new()))]);
        assert_eq!(classifier.conversion(&[as_error, bytes_like[0].clone()]), None, "nothing satisfies AsRef<demo::Error>, so bytes do not either");
        let GenericBound::TraitBound { trait_, generic_params, .. } = bound(27, Vec::new()) else { unreachable!("a trait bound") };
        let maybe_sized = GenericBound::TraitBound { trait_, generic_params, modifier: TraitBoundModifier::Maybe };
        assert_eq!(classifier.conversion(&[bytes_like[0].clone(), maybe_sized]), Some(Conversion { mapping: Mapping::Bytes, borrowed: true }), "?Sized does not constrain");
    }

    #[test]
    fn reader_impls_keep_custom_conversions_and_respect_slice_lifetimes() {
        let renderer = Renderer::from_paths([(1, READ)]);
        let bounds = vec![bound(1, Vec::new())];
        let implementations = Implementations::from_pairs([(READ, "&[u8]"), (READ, "demo::Bits")]);
        let function = |bounds| Function {
            independent_inputs: vec![true],
            ..method(Receiver::None, vec![("input", Type::ImplTrait(bounds))], None)
        };
        let classifier = Classifier::new(&renderer, &BTreeMap::new(), &[], &implementations);
        let direct = function(bounds.clone());
        assert_eq!(classifier.classify(&direct).class, Class::Automatic);
        let mut retained = bounds.clone();
        retained.push(GenericBound::Outlives("'static".to_owned()));
        assert_eq!(classifier.classify(&function(retained)).class, Class::Decision);
        let mut coupled = direct.clone();
        coupled.independent_inputs[0] = false;
        assert_eq!(classifier.classify(&coupled).class, Class::Decision);

        let mapping = Mapping::Custom(Custom { ffi: Carrier::U32, into_rust: "bits".into(), into_ffi: "bits_out".into() });
        let overrides = BTreeMap::from([("demo::Bits".to_owned(), mapping.clone())]);
        let configured = Classifier::new(&renderer, &overrides, &[], &implementations);
        assert_eq!(configured.conversion(&bounds), Some(Conversion { mapping, borrowed: false }));
        assert!(!configured.slice_reader(&direct.params[0].1, &direct, true));
    }

    #[test]
    fn into_option_requires_a_supported_input_and_the_exact_bound() {
        let size = Type::Primitive("usize".to_owned());
        let option = |inner| resolved(6, vec![GenericArg::Type(inner)]);
        let conversion = |trait_id, inner| bound(trait_id, vec![GenericArg::Type(option(inner))]);
        let verdict = |bounds| classify(&method(Receiver::Shared, vec![("input", Type::ImplTrait(bounds))], None)).class;
        assert_eq!(verdict(vec![conversion(31, size.clone())]), Class::Automatic);
        assert_eq!(verdict(vec![conversion(28, size.clone())]), Class::Decision, "TryInto may fail");
        assert_eq!(verdict(vec![conversion(31, size), bound(12, Vec::new())]), Class::Decision, "an additional constraint has to hold");
        assert_eq!(verdict(vec![conversion(31, resolved(8, Vec::new()))]), Class::Decision, "the payload has no input mapping");
        let static_text = Type::BorrowedRef { lifetime: Some("'static".to_owned()), is_mutable: false, type_: Box::new(Type::Primitive("str".to_owned())) };
        assert_eq!(verdict(vec![conversion(31, static_text)]), Class::Decision);
    }

    #[test]
    fn borrowed_targets_take_text_when_they_parse_it() {
        let renderer = renderer();
        let implementations = Implementations::from_pairs([("core::convert::TryFrom<&str>", "&demo::Name")]);
        let classifier = Classifier::new(&renderer, &BTreeMap::new(), &[], &implementations);
        let text = Some(Conversion { mapping: Mapping::String, borrowed: true });
        let try_into = |id: u32| bound(28, vec![GenericArg::Type(shared(resolved(id, Vec::new())))]);
        assert_eq!(classifier.conversion(&[try_into(30)]), text, "&demo::Name implements TryFrom<&str>");
        assert_eq!(classifier.conversion(&[try_into(30), bound(29, Vec::new())]), text, "&str is Clone");
        assert_eq!(classifier.conversion(&[try_into(7)]), None, "&demo::Error does not parse text");
    }

    #[test]
    fn borrowed_byte_targets_take_bytes() {
        let renderer = renderer();
        let implementations = Implementations::default();
        let types = BTreeMap::from([("bstr::bstr::BStr".to_owned(), Mapping::Bytes)]);
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let into = |id: u32| bound(31, vec![GenericArg::Type(shared(resolved(id, Vec::new())))]);
        let bytes = Some(Conversion { mapping: Mapping::Bytes, borrowed: true });
        assert_eq!(classifier.conversion(&[into(2)]), bytes, "bstr has no rustdoc, so &BStr is assumed to convert from &[u8]");
        assert_eq!(classifier.conversion(&[into(30)]), None, "demo::Name is not mapped");
    }

    #[test]
    fn results_are_categorized_by_their_traits_not_their_names() {
        assert_eq!(category(&method(Receiver::None, Vec::new(), Some(resolved(8, Vec::new())))), Some(Category::Iterator));
        assert_eq!(category(&method(Receiver::None, Vec::new(), Some(resolved(13, Vec::new())))), Some(Category::Unmapped));
        assert_eq!(category(&method(Receiver::None, Vec::new(), Some(resolved(7, Vec::new())))), Some(Category::Unmapped));
        assert_eq!(category(&method(Receiver::None, Vec::new(), Some(resolved(1, Vec::new())))), None);
    }

    #[test]
    fn deprecated_and_configured_paths_are_excluded() {
        let mut deprecated = method(Receiver::None, Vec::new(), None);
        deprecated.deprecated = true;
        assert_eq!(classify(&deprecated).class, Class::Excluded);
        let mut schema = method(Receiver::None, Vec::new(), None);
        schema.path = "demo::schema::Key::name".to_owned();
        assert_eq!(category(&schema), Some(Category::ExcludedPath));
        schema.path = "demo::schemas::name".to_owned();
        assert_ne!(category(&schema), Some(Category::ExcludedPath), "prefixes match whole path segments");
    }

    #[test]
    fn custom_mappings_read_from_the_manifest() {
        let json = r#"{"demo::Oid": {"custom": {"ffi": "string", "into_rust": "object_id", "into_ffi": "object_id_out"}}, "demo::Mode": {"custom": {"ffi": "u32", "into_rust": "mode", "into_ffi": "mode_out"}}, "demo::Repo": "handle"}"#;
        let map: BTreeMap<String, Mapping> = serde_json::from_str(json).expect("the mappings parse");
        let custom = Custom { ffi: Carrier::String, into_rust: "object_id".to_owned(), into_ffi: "object_id_out".to_owned() };
        assert_eq!(map["demo::Oid"], Mapping::Custom(custom));
        assert_eq!(map["demo::Mode"], Mapping::Custom(Custom { ffi: Carrier::U32, into_rust: "mode".to_owned(), into_ffi: "mode_out".to_owned() }));
        assert_eq!(map["demo::Repo"], Mapping::Handle);
    }
}
