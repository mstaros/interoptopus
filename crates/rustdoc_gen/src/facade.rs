//! Emits the Rust facade (design step 3, "generate"; todo E5) for the ready items of a manifest.
//!
//! Types mapped to `handle` become one interoptopus service, named after the shortest of
//! them. Functions that return the handle become its constructors (a `&self` method that does
//! becomes a constructor taking the service by reference). Shared methods and functions that need
//! the service to rebuild an input become its methods. Other functions keep their module-qualified
//! free-function names. When two members take one name and both
//! are the service's, wrapping functions of that name at different ranks (the same method of two
//! handle types, or a free function and a handle constructor of its name), one is the other's
//! duplicate: a free function wins over a method of the service's own type, which wins over the
//! other handle types. Any other clash, such as a keyed member `{type}_{method}` named like a
//! method of the handle, or two module paths joined into one free-function name, is a decision
//! (`name_clash`, see [`clashes`]). A shared method of a secondary handle can construct a
//! service from the concrete owned handle it returns. Existing members keep their names. A `&mut self`
//! method of the service's own type becomes a `&mut self` method that runs in the runtime's
//! `update`, which keeps the change for later calls; a result that is the handle itself
//! (`&mut Self`) returns nothing, and one taking a keyed handle is a decision, since that handle
//! would be rebuilt from the one being changed.
//!
//! A keyed type crosses as its key: its members become service methods named `{type}_{method}`
//! that take the key first and rebuild the value from the handle and the key (`rebuild`); keyed
//! parameters are rebuilt the same way, and keyed results return their key (`key_of`). Members
//! that return the handle become constructors named the same way, taking the service by
//! reference before the key, and a `&mut self` member decided `rebuilt` runs on a mutable
//! rebuilt value, whose changes end with the call; a by-value member decided `rebuilt` that
//! returns the type returns the key of the value it returns. A receiverless function taking a keyed
//! input gets its module-qualified name on the service. Constructors taking keyed inputs still
//! require a decision. A keyless type (a keyed entry without `key`) is
//! rebuilt from the handle alone: its members become service methods named `{type}_{method}`
//! without a key. A shared, zero-argument factory can also lend its returned keyless value to a
//! synchronous callback. Readers use that same native value until the callback returns.
//! An absent optional value skips the callback, and a fallible factory propagates its error.
//! `{type}` is the type's name in snake case, or, when another keyed type in the type map has that
//! name too, its path below the root crate (`note_platform_get` for `demo::note::Platform::get`
//! beside `demo::describe::Platform`).
//!
//! A public enum crosses as an `#[ffi]` mirror named after its public path through the root
//! crate (`RemoteDirection` for `demo::remote::Direction`), with explicit discriminants copied
//! and empty tuple or struct variants as unit variants. `to_<mirror>` copies a result into the
//! mirror, converting payloads from references (primitives, text, bytes, paths, custom mappings,
//! keys, options, nested mirrors and `Cow`s of them); an open enum's unknown variant becomes
//! `runtime::error(UnknownVariant(..))`. `from_<mirror>` turns a mirror back for parameters,
//! building payloads as it builds record fields; variants that are `#[non_exhaustive]` cannot be
//! built. A shared query can borrow the reconstructed variant. A by-value query can move it when
//! the enum implements `Copy` for every lifetime.
//! The caller supplies an owner per keyed field of the active variant, including fields sharing a lifetime.
//!
//! A public struct whose named fields are all public crosses the same way, as a record: its mirror
//! has the same fields, `to_<mirror>` copies them, and `from_<mirror>` builds an owned struct that
//! is not `#[non_exhaustive]` from primitives, text, bytes, parsed text, custom values with a text
//! or number carrier, options and nested mirrors. A direct or optional record can also borrow
//! text and bytes from the mirror for the duration of the call. A `from_<mirror>` returns a `Result` when a
//! payload or field parses. A result's mirror leaves out a shared reference back to the runtime
//! handle, which the caller holds, and copies `Vec` fields item by item. A tuple result crosses
//! as a record generated for it, named after the member (`PairTuple` for a member `pair`), with
//! fields `item0`, `item1`, …, and so does a tuple in a result's record field, the record named
//! after the mirror and the field (`ChunkSpanTuple` for a field `span` of `Chunk`); a tuple in the
//! tuple does not cross.
//!
//! A type mapped to `string` or `bytes` other than `String` (the convert kind) converts through the
//! traits its crate's rustdoc lists: text in through `FromStr` or `TryFrom<&str>` and out through
//! `Display`; bytes in through `From<&[u8]>` or `From<Vec<u8>>` and out through a `Deref` to bytes
//! or `AsRef<[u8]>`. A direction without them is a decision. A borrowed parameter whose reference
//! type converts itself, as `&BStr` does from bytes, is built directly rather than borrowed from a
//! converted value. A type from a crate without rustdoc, such as bstr's, is assumed to parse and
//! display, and to convert from and dereference to bytes.
//!
//! An iterable parameter (`impl IntoIterator<Item = T>`), a slice parameter (`&[T]`) and a `Vec<T>`
//! parameter cross as an `ffi::Slice` of `T`'s FFI form and are collected into a `Vec` before the
//! call, which a slice parameter borrows; items cross as primitives, text, parsed text, custom
//! values, bytes and paths (as nested slices) and mirrors, and a borrowed path borrows from the
//! paths converted first.
//! A call-scoped `&(impl Trait + ?Sized)` or `&T` with equivalent bounds can borrow an
//! `ffi::Slice<u8>` directly when the traits have no explicit generic arguments and rustdoc
//! records an unconditional implementation on `[u8]` for each one.
//! A direct borrow of a concrete opaque value can take a byte slice when rustdoc provides
//! one applicable `TryFrom` from raw or mapped bytes and a concrete displayable error.
//! The parsed value lives through the call and a conversion failure uses the runtime error.
//! A by-value `impl std::io::Read` or equivalent named parameter can borrow the full
//! contents of an `ffi::Slice<u8>` when the call can choose `&[u8]` as its concrete reader.
//! A direct shared `&OsStr` input uses raw bytes on Unix and WASI, little-endian UTF-16
//! code units on Windows (including unpaired surrogates), and UTF-8 on other targets.
//!
//! A `Vec<T>` result crosses as an `ffi::Vec` of `T`'s FFI form, each item converted on its own,
//! and so does the `impl Iterator<Item = T>` result, also inside an `Option` or a `Result`, of an
//! item decided `collect`, collected before the call returns. A conversion that can fail, such as
//! an item that is itself a `Result`, ends the call at the first item that fails. `register` adds
//! the `builtins_vec!` helpers of the mirrors these `ffi::Vec`s carry, which is why mirrors derive
//! `Clone`; the target's inventory registers those of std element types, such as `ffi::String`
//! and `ffi::Vec<u8>`, which its own exports share.
//!
//! `verdict` runs the emitter on every function the classifier passes and turns what it does not
//! generate into a decision, so an automatic item is a generated one by construction.
//!
//! A service factory can return `Option<T>` or `Result<Option<T>, E>` for a runtime handle,
//! an owned service or a shared service.
//! Only a present value becomes an owned handle. Absence crosses as `ffi::Option::None`.
//! An immutable borrow of a concrete owned service or runtime handle can cross as an owned
//! clone when rustdoc records an unconditional standard `Clone` implementation on the value.
//! An owned dependency value can forward inherent builders that take it by value and return
//! the same type. Their primitive arguments pass directly, and the returned value replaces the original.
//! A concrete owned builder with no usable inherent factory can start from its standard
//! `Default` implementation. A factory-produced value can also become an owned service
//! when a method on a separate runtime handle takes it as its sole mutable argument.
//! The mutation acts directly on the owned value, including when the native method fails.
//! A factory-produced service may also lend its concrete `Deref` target when rustdoc shows
//! just one eligible source and the shared borrow lasts for a single handle call.
//! An optional shared reference to an owned service borrows its native value for one call.
//! A callable producer and such a consumer can establish an otherwise opaque service.
//! Hash map results and fields copy their key/value pairs in native iteration order.
//! A concrete thread-safe enum with an owned service payload can remain intact across
//! calls when a factory produces it and a consuming method moves it into that service.
//! A record without a working data mirror can likewise stay owned for a shared scalar query.
//! A method on an inferred owned service returning `&mut Self` can similarly clone the actual
//! referent. Its constructor takes the original service mutably and preserves its mutations.
//! An opaque result with a unique standard `From` conversion to a mapped byte type can be
//! moved into that type before its bytes are copied. A returned tuple can transfer such fields.
//! An immutable borrow can use the same conversion if the concrete source implements `Clone`.
//! A read-only factory on a keyed type borrows the source service, rebuilds the receiver
//! with its configured recipe, and transfers its detached result to the destination service.
//!
//! Every member returns `ffi::Result<T, runtime::Error>`, and an `Option<Result<T, E>>` result
//! crosses inside it as `ffi::Option<T>`. Text and bytes convert inline; the rest goes through
//! the hand-written runtime module (configuration `runtime_module`, default `crate::runtime`),
//! which provides:
//!
//! - `Error`, an FFI type, and `error(e) -> Error` for every error a wrapped call returns;
//! - the handle holder, named like the service, with `From` for each type mapped to `handle`
//!   and one accessor per such type, named after it in snake case (a type `Store` gives
//!   `store()`), whose result dereferences to that type, and `update(body)`, which runs `body` on
//!   a mutable value of the service's own type and keeps its changes for later calls, also when
//!   `body` fails: a Rust caller, too, keeps what a failing `&mut self` method changed;
//! - `path(&ffi::Slice<u8>) -> Result<PathBuf, Error>` and `path_out(&Path) -> ffi::Vec<u8>`;
//! - for each custom mapping, its `into_rust(&ffi value) -> Result<T, Error>` and
//!   `into_ffi(&T) -> ffi value` functions.

pub mod observed;
pub mod scoped;
pub mod terminal;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use rustdoc_types::{GenericArg, GenericArgs, GenericBound, Path, Type};

use crate::classify::{
    AS_REF_BYTES, Carrier, Class, Classifier, Conversion, DISPLAY, EnumDef, FROM_BYTE_VEC, FROM_BYTES, FROM_STR, HANDLE_PLACEHOLDER, KEY_PLACEHOLDER,
    Keyed, Mapping, Reason, StructDef, SYSTEM_TIME, TRY_FROM_STR, VALUE_PLACEHOLDER, VariantFields, Verdict, WalkKeys, ffi_integer, map_items, plain_args,
};
use crate::forbidden::escaped;
use crate::render::{Renderer, last_segment, type_args};
use crate::manifest::{Decision, VectorHelpers};
use crate::surface::{Function, Receiver};

/// The std text type, which `string` maps unchanged.
const STRING: &str = "alloc::string::String";
/// Borrow the target of a retained Arc's documented, single-argument Deref wrapper.
const SHARED_DEREF: &str = "std::ops::Deref::deref(std::sync::Arc::as_ref(self.inner.as_ref().expect(\"shared value already consumed\")))";

const VISIT_ITEMS: &str = r"
fn visit_items<T, U, E: std::fmt::Display>(
    iter: impl Iterator<Item = Result<T, E>>,
    copy: impl Fn(T) -> Result<U, runtime::Error>,
    visitor: impl Fn(ffi::Result<U, ffi::String>) -> ffi::Bool,
) -> Result<bool, runtime::Error> {
    for item in iter {
        let item = match item {
            Ok(token) => ffi::Ok(copy(token)?),
            Err(error) => ffi::Err(ffi::String::from_string(error.to_string())),
        };
        if !bool::from(visitor(item)) { return Ok(false); }
    }
    Ok(true)
}
";

const OS_STR_INPUT: &str = r#"

mod os_str_input {
    use super::runtime;
    use std::{borrow::Cow, ffi::OsStr};

    pub(super) fn decode(bytes: &[u8]) -> Result<Cow<'_, OsStr>, runtime::Error> {
        #[cfg(any(unix, target_os = "wasi"))]
        {
            #[cfg(unix)]
            use std::os::unix::ffi::OsStrExt;
            #[cfg(target_os = "wasi")]
            use std::os::wasi::ffi::OsStrExt;
            Ok(Cow::Borrowed(OsStr::from_bytes(bytes)))
        }
        #[cfg(windows)]
        {
            use std::{ffi::OsString, os::windows::ffi::OsStringExt};
            let (units, tail) = bytes.as_chunks::<2>();
            if !tail.is_empty() {
                return Err(runtime::error(std::io::Error::new(std::io::ErrorKind::InvalidInput, "incomplete UTF-16LE code unit")));
            }
            let wide: Vec<_> = units.iter().copied().map(u16::from_le_bytes).collect();
            Ok(Cow::Owned(OsString::from_wide(&wide)))
        }
        #[cfg(not(any(unix, windows, target_os = "wasi")))]
        {
            Ok(Cow::Borrowed(OsStr::new(std::str::from_utf8(bytes).map_err(runtime::error)?)))
        }
    }
}
"#;

/// Rust source for the timestamp carrier and its checked conversions.
const SYSTEM_TIME_DEFINITION: &str = r#"
/// An instant expressed as whole Unix seconds (rounded down) and nanoseconds into that second.
#[ffi]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RustSystemTime {
    pub seconds: i64,
    pub nanoseconds: u32,
}

impl RustSystemTime {
    fn from_native(time: &std::time::SystemTime) -> Result<Self, runtime::Error> {
        let total = match time.duration_since(std::time::UNIX_EPOCH) {
            Ok(delta) => i128::try_from(delta.as_nanos()).map_err(runtime::error)?,
            Err(error) => -i128::try_from(error.duration().as_nanos()).map_err(runtime::error)?,
        };
        Ok(Self {
            seconds: i64::try_from(total.div_euclid(1_000_000_000)).map_err(runtime::error)?,
            nanoseconds: u32::try_from(total.rem_euclid(1_000_000_000)).map_err(runtime::error)?,
        })
    }
}

impl TryFrom<&RustSystemTime> for std::time::SystemTime {
    type Error = runtime::Error;

    fn try_from(value: &RustSystemTime) -> Result<Self, Self::Error> {
        let invalid = |message: &'static str| runtime::error(std::io::Error::new(std::io::ErrorKind::InvalidInput, message));
        if value.nanoseconds >= 1_000_000_000 {
            return Err(invalid("timestamp nanoseconds must be less than one billion"));
        }
        let seconds = value.seconds.unsigned_abs();
        let delta = if value.seconds < 0 && value.nanoseconds != 0 {
            std::time::Duration::new(seconds - 1, 1_000_000_000 - value.nanoseconds)
        } else {
            std::time::Duration::new(seconds, value.nanoseconds)
        };
        let time = if value.seconds < 0 {
            std::time::UNIX_EPOCH.checked_sub(delta)
        } else {
            std::time::UNIX_EPOCH.checked_add(delta)
        }.ok_or_else(|| invalid("timestamp is outside this platform's SystemTime range"))?;
        if RustSystemTime::from_native(&time)? != *value {
            return Err(invalid("timestamp cannot be represented at this platform's SystemTime precision"));
        }
        Ok(time)
    }
}
"#;

/// Primitives that cross the boundary unchanged.
const PRIMITIVES: [&str; 13] = ["bool", "u8", "u16", "u32", "u64", "usize", "i8", "i16", "i32", "i64", "isize", "f32", "f64"];

/// Rust keywords, which need a raw identifier in a pattern and another name in a mirror.
const RUST_KEYWORDS: &[&str] = &[
    "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match",
    "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use",
    "where", "while", "async", "await", "dyn", "abstract", "become", "box", "do", "final", "macro", "override", "priv", "typeof",
    "unsized", "virtual", "yield", "try", "gen",
];

/// Which conversion a mirror needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Flow {
    /// Only the field layout: native borrows are built at the call site.
    Layout,
    /// Into the mirror, for results.
    Out,
    /// Back from the mirror, for parameters.
    In,
}

/// A type crossing as an `#[ffi]` mirror.
#[derive(Clone, Copy)]
enum Mirror<'d> {
    Enum(&'d EnumDef),
    Struct(&'d StructDef),
}

/// What the emitter needs besides the functions.
pub struct Context<'a> {
    /// Renders canonical paths.
    pub renderer: &'a Renderer,
    /// Supplies the type map and the conversion table.
    pub classifier: &'a Classifier<'a>,
    /// The runtime module path, such as `crate::runtime`.
    pub runtime: &'a str,
    /// The generated file's first line, recording its provenance.
    pub provenance: &'a str,
    /// Vector helper export ownership (manual compatibility or generated). 
    pub vector_helpers: VectorHelpers,
}

/// The emitted facade module.
#[derive(Debug)]
pub struct Facade {
    /// Rust source of the module.
    pub source: String,
    /// Paths of the emitted items, sorted.
    pub emitted: Vec<String>,
    /// Paths left out, with the reason, sorted.
    pub dropped: Vec<(String, String)>,
}

/// Where a member goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    /// A constructor or method of the service.
    Service,
    /// An independent owned opaque object.
    Owned,
    /// A free function.
    Free,
}

/// A vector element type whose generated helper symbols must be exported.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct VectorElement(String);

/// The native exports required by one conversion. This is deliberately smaller
/// than a general conversion IR: it records helper dependencies, not emitted code.
#[derive(Clone, Debug, Default)]
struct ConversionRequirements {
    /// Direct OS-string arguments that require the decoder and wire-format documentation.
    os_str_inputs: Vec<String>,
    /// Reader parameters served from a call-scoped slice.
    reader_inputs: Vec<String>,
    /// Parameters parsed from complete byte slices through a concrete standard `TryFrom`.
    parsed_inputs: Vec<(String, String)>,
    /// Input borrowed through an unconditional standard Deref implementation.
    deref_input: Option<String>,
    /// Parameters lowered as nullable pointers to owned services.
    optional_owned_inputs: usize,
    /// A separate service is borrowed mutably for this call.
    mutable_owned_input: Option<String>,
    /// The returned service owns a clone of the borrowed Rust value.
    cloned_result: bool,
    /// An owned result was moved through a documented conversion into a mapped byte type.
    byte_destinations: BTreeSet<String>,
    /// A byte conversion first clones an immutable referent.
    cloned_bytes: bool,
    /// Every distinct `ffi::Vec<Element>` needs one native helper set.
    vectors: BTreeSet<VectorElement>,
    /// Primitive integer types requiring a two-bound half-open FFI range record.
    ranges: BTreeSet<String>,
    /// The callback type and the owned token it delivers for a scoped traversal.
    visitor: Option<(String, String)>,
    /// The native predicate receives its own copy of each argument.
    predicate: Option<(String, String)>,
    /// The callback receiving one owned byte vector per call.
    byte_visitor: Option<String>,
    scope: Option<scoped::Part>,
    event_source: Option<String>,
    /// Name of the timestamp carrier when used by this member or its mirrors.
    system_time: Option<String>,
}

impl ConversionRequirements {
    /// Track vector elements from the lowered FFI type, never from Rust source.
    fn note_carrier(&mut self, ffi: &str) {
        if let Some(inner) = ffi.strip_prefix("ffi::Option<").and_then(|tail| tail.strip_suffix('>')) {
            self.note_carrier(inner);
        }
        if let Some(element) = ffi.strip_prefix("ffi::Vec<").and_then(|tail| tail.strip_suffix('>')) {
            self.vectors.insert(VectorElement(element.to_owned()));
            self.note_carrier(element);
        }
    }
}
/// One generated member before name clashes are resolved.
struct Member {
    place: Place,
    /// The generated service name and its owned Rust type, for owned members.
    owned_type: Option<(String, String)>,
    /// Other owned services whose values this member borrows as parameters.
    owned_inputs: BTreeMap<String, String>,
    /// This member borrows the primary runtime service as a factory source.
    requires_handle: bool,
    name: String,
    /// Lower wins a name clash.
    rank: u8,
    path: String,
    source: String,
    /// The mirrors it uses, with the conversion each needs.
    mirrors: BTreeSet<(String, Flow)>,
    /// The FFI element types of its `ffi::Vec` results.
    requirements: ConversionRequirements,
    /// The records generated for its tuple results: name and definition.
    tuples: Vec<(String, String)>,
}

impl Member {
    /// Preserve service names when a newer conversion makes another service usable.
    const fn conversion_rank(&self) -> u8 { self.rank.saturating_sub(8) }
}

/// A function's fate.
enum Planned {
    Member(Box<Member>),
    Dropped(String),
}

/// How an FFI argument becomes the Rust argument.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Conv {
    /// Unchanged.
    Same,
    /// A Unicode scalar checked before the native call.
    Char,
    /// A reference to the value.
    Ref,
    /// `&str` from text.
    Str,
    /// `String` from text.
    Text,
    /// `&String` from text.
    TextRef,
    /// `&[u8]` from bytes.
    Bytes,
    /// A call-scoped native OS string from the platform's wire bytes.
    OsStr,
    /// A call-scoped opaque value parsed through its native `TryFrom` implementation.
    ParsedBytes { target: String, source: String },
    /// A byte-string type converted from `&[u8]` with `Into`.
    BytesInto,
    /// `Vec<u8>`, which also converts into owned byte strings.
    BytesOwned,
    /// A type mapped to `bytes`, built with `From<&[u8]>`, or with `From<Vec<u8>>` when `owned`;
    /// `borrowed` passes a reference.
    BytesFrom { owned: bool, borrowed: bool },
    /// A type mapped to `string`, parsed with `FromStr`, or with `TryFrom<&str>` when `try_from`;
    /// `borrowed` passes a reference.
    Parse { try_from: bool, borrowed: bool },
    /// A path through the runtime; `borrowed` passes `&Path`.
    Path { borrowed: bool },
    /// A custom mapping through the runtime function it names; `borrowed` passes a reference.
    Custom { function: String, borrowed: bool },
    /// A primitive half-open `Range<T>`, rebuilt from its start and end fields.
    Range { borrowed: bool },
    /// A borrowed opaque owned service passed by reference, without transferring ownership.
    OwnedBorrow,
    /// A nullable shared reference to a service, borrowed for one call.
    OptionalOwnedBorrow,
    /// A shared reference to the owned service's Deref target.
    OwnedDeref,
    /// An exclusive borrow of a separate, live service.
    OwnedMut,
    /// Explicit transfer of an owned Rust value while keeping the FFI service pointer valid.
    OwnedMove,
    /// An optional value.
    Option(Box<Self>),
    /// A keyed handle rebuilt from its key: `key` converts the FFI key (`None` for a keyless
    /// type), `accessor` names the holder accessor of the handle it is rebuilt from; `borrowed`
    /// passes a reference, and `mutable` binds the rebuilt value mutably.
    Keyed { keyed: Box<Keyed>, key: Option<Box<Self>>, accessor: String, borrowed: bool, mutable: bool },
    /// A boxed value.
    Boxed(Box<Self>),
    /// A `Cow` borrowing the value.
    Cow(Box<Self>),
    /// An enum or a record built back from its mirror by the named conversion, which returns a
    /// `Result` when `fallible`; `borrowed` passes a reference.
    Mirror { function: String, borrowed: bool, fallible: bool },
    /// A slice collected into a `Vec`, each element converted by `element`; `borrowed` passes a
    /// reference to it, for a slice parameter.
    Slice { element: Box<Self>, borrowed: bool },
}

/// The slice lowerer collects each converted element before the first callback.
fn owned_walk_sequence(conv: &Conv) -> bool {
    matches!(conv, Conv::Slice { element, borrowed: false }
        if matches!(**element, Conv::Same | Conv::Text | Conv::Custom { borrowed: false, .. } | Conv::Parse { borrowed: false, .. }))
}

/// A lowered parameter: the FFI type and how it converts.
struct Input {
    ffi: String,
    conv: Conv,
}

impl Input {
    fn new(ffi: &str, conv: Conv) -> Self {
        Self { ffi: ffi.to_owned(), conv }
    }

    /// The service wrapper's parameter and the native argument it supplies.
    fn service_argument(&self, name: &str, borrow_record: bool, setup: &mut Vec<String>) -> Result<(String, String), String> {
        if borrow_record && let Conv::Mirror { function, borrowed: false, fallible } = &self.conv {
            return Ok((format!("{name}: &{}", self.ffi), format!("{function}({name}){}", if *fallible { "?" } else { "" })));
        }
        if is_keyed(&self.conv) {
            return Err(format!("parameter {name} is a keyed value, which the owned service cannot rebuild"));
        }
        Ok((format!("{name}: {}", self.ffi), argument(name, &self.conv, "self", "", setup)))
    }
}

/// Emits the facade module for `functions`, all of which must be ready.
///
/// # Errors
///
/// The path of a function the emitter cannot lower, or of one whose member name another member
/// takes (see [`clashes`]), with the reason.
pub fn emit(functions: &[&Function], context: &Context<'_>) -> Result<Facade, (String, String)> {
    let emitter = Emitter::new(context);
    let Settled { kept, mut dropped, clashes } = settle(&emitter, functions)?;
    if let Some(clash) = clashes.into_iter().next() {
        return Err(clash);
    }
    dropped.sort();
    let mut paths: Vec<String> = kept.values().map(|member| member.path.clone()).collect();
    paths.sort();
    let mut members: Vec<_> = kept.values().collect();
    let additional = additional_members(&emitter, &members)?;
    members.extend(&additional);
    let scope_readers = scoped::view_readers(&emitter, &members)?;
    members.extend(&scope_readers);
    let others = emitter.alternate_members(functions, &members)?;
    members.extend(&others);
    let observers = observed::factories(&members);
    members.extend(&observers);
    Ok(Facade { source: emitter.module(&members)?, emitted: paths, dropped })
}

/// Members that existing root APIs expose on their retained services and data mirrors.
fn additional_members(emitter: &Emitter<'_>, kept: &[&Member]) -> Result<Vec<Member>, (String, String)> {
    let mut methods = Vec::new();
    for (name, functions) in &emitter.context.classifier.retained_methods {
        if !kept.iter().any(|m| m.owned_type.as_ref().is_some_and(|(ty, _)| ty == name) || m.owned_inputs.contains_key(name)) { continue; }
        for f in functions {
            if let Planned::Member(member) = emitter.member(f).map_err(|why| (f.path.clone(), why))? {
                methods.push(*member);
            }
        }
    }
    let mut field_tuple_names = BTreeSet::new();
    for (source, fields) in &emitter.context.classifier.retained_fields {
        let name = emitter.owned_name(source).map_err(|why| (source.clone(), why))?;
        if !kept.iter().any(|m| m.owned_type.as_ref().is_some_and(|(ty, _)| ty == &name)) { continue; }
        for (field, ty) in fields {
            methods.push(emitter.field_member(source, field, ty, &mut field_tuple_names).map_err(|why| (format!("{source}::{field}"), why))?);
        }
    }
    let mut members = kept.to_vec();
    members.extend(&methods);
    let builders = emitter.dependency_builders(members.iter().copied());
    members.extend(&builders);
    let readers = emitter.dependency_readers(&members, |m| emitter.context.classifier.dependency_record_reader(m));
    members.extend(&readers);
    let queries = emitter.dependency_mirror_queries(&members);
    members.extend(&queries);
    let byte_visitors = emitter.dependency_readers(&members, |m| emitter.context.classifier.byte_iterator_item(m).is_some());
    members.extend(&byte_visitors);
    let views = emitter.dependency_readers(&members, |m| emitter.context.classifier.dependency_view_reader(m));
    methods.extend(builders);
    methods.extend(readers);
    methods.extend(queries);
    methods.extend(byte_visitors);
    methods.extend(views);
    Ok(methods)
}

/// The functions among `functions`, all of which generate, whose member name another one takes,
/// with the reason; analysis makes them decisions. The duplicates `emit` drops are not clashes.
#[must_use]
pub fn clashes(functions: &[&Function], context: &Context<'_>) -> BTreeMap<String, String> {
    settle(&Emitter::new(context), functions).map(|settled| settled.clashes).unwrap_or_default()
}

/// The members by place and name, and the functions that lost a name.
struct Settled {
    kept: BTreeMap<(Place, String), Member>,
    /// Duplicates, and functions the emitter drops, with the reason.
    dropped: Vec<(String, String)>,
    /// Functions whose member name another member takes, with the reason.
    clashes: BTreeMap<String, String>,
}

/// Lowers `functions` and settles their names: the lower rank keeps a name, and of two equal ranks
/// the first. The other is a duplicate when both are the service's and wrap functions of the same
/// name at two ranks below the keyed types', and a clash otherwise.
fn settle(emitter: &Emitter<'_>, functions: &[&Function]) -> Result<Settled, (String, String)> {
    let names: HashMap<&str, &str> = functions.iter().map(|function| (function.path.as_str(), function.name.as_str())).collect();
    let duplicate = |winner: &Member, loser: &Member| {
        winner.place == Place::Service && winner.rank < loser.rank && loser.rank < 3 && names.get(winner.path.as_str()) == names.get(loser.path.as_str())
    };
    let mut settled = Settled { kept: BTreeMap::new(), dropped: Vec::new(), clashes: BTreeMap::new() };
    for function in functions {
        match emitter.member(function).map_err(|why| (function.path.clone(), why))? {
            Planned::Member(member) => {
                let key = (member.place, member.owned_type.as_ref().map_or_else(|| member.name.clone(), |(name, _)| format!("{name}::{}", member.name)));
                let (winner, loser) = match settled.kept.remove(&key) {
                    None => {
                        settled.kept.insert(key, *member);
                        continue;
                    }
                    Some(existing) if existing.rank <= member.rank => (existing, *member),
                    Some(existing) => (*member, existing),
                };
                if duplicate(&winner, &loser) {
                    settled.dropped.push((loser.path, format!("duplicate of `{}`", winner.path)));
                } else {
                    settled.clashes.insert(loser.path, format!("its member name `{}` is taken by `{}`", loser.name, winner.path));
                }
                settled.kept.insert(key, winner);
            }
            Planned::Dropped(reason) => settled.dropped.push((function.path.clone(), reason)),
        }
    }
    Ok(settled)
}

/// The classifier's verdict, with an automatic function the emitter does not generate turned
/// into a decision (category `lowering`, with the emitter's reason).
#[must_use]
pub fn verdict(function: &Function, context: &Context<'_>) -> Verdict {
    lowered(function, context, context.classifier.classify(function))
}

/// The success and error cases a native service factory can return.
#[derive(Clone, Copy, Debug)]
pub struct FactoryResult {
    fallible: bool,
    optional: bool,
    cloned: bool,
}

impl FactoryResult {
    fn wrap(self, call: &str, store: &str, fields: &str) -> (&'static str, String) {
        let value = if self.fallible { format!("{call}.map_err(runtime::error)?") } else { call.to_owned() };
        let value = match (self.cloned, self.optional) {
            (true, true) => format!("({value}).cloned()"),
            (true, false) => format!("std::clone::Clone::clone({value})"),
            (false, _) => value,
        };
        if self.optional {
            ("ffi::Option<Self>", format!("ffi::Option::from(({value}).map(|value| Self {{ inner: {store}(value){fields} }}))"))
        } else {
            ("Self", format!("Self {{ inner: {store}({value}){fields} }}"))
        }
    }
}

/// An owned value or `Self`, optionally inside one `Option` and one outer `Result`.
#[must_use]
pub fn owned_target(output: &Type, owner: Option<&str>, renderer: &Renderer) -> Option<(String, FactoryResult)> {
    let (value, result) = factory_value(output, renderer)?;
    let target = match value {
        Type::Generic(name) if name == "Self" => owner?.to_owned(),
        Type::ResolvedPath(path) => renderer.path(path),
        _ => return None,
    };
    Some((target, result))
}

/// Factories may also return an immutable borrow of a proven cloneable owned service.
fn factory_target(output: &Type, owner: Option<&str>, declared: &Function, classifier: &Classifier, renderer: &Renderer) -> Option<(String, FactoryResult)> {
    owned_target(output, owner, renderer).or_else(|| {
        let (Type::BorrowedRef { is_mutable: false, type_, .. }, mut result) = factory_value(output, renderer)? else { return None };
        let target = classifier.cloneable_service(type_, declared)?;
        result.cloned = true;
        Some((target, result))
    })
}

/// The value transferred to a new service, with the outer error and absence cases.
fn factory_value<'a>(output: &'a Type, renderer: &Renderer) -> Option<(&'a Type, FactoryResult)> {
    let (value, fallible) = match output {
        Type::ResolvedPath(path) if renderer.path(path) == "core::result::Result" => {
            let args = type_args(path);
            let [ok, _] = args.as_slice() else { return None };
            (*ok, true)
        }
        ty => (ty, false),
    };
    let (value, optional) = match value {
        Type::ResolvedPath(path) if renderer.path(path) == "core::option::Option" => {
            let args = type_args(path);
            let [inner] = args.as_slice() else { return None };
            (*inner, true)
        }
        ty => (ty, false),
    };
    Some((value, FactoryResult { fallible, optional, cloned: false }))
}

/// Infer a service only with a way to obtain it and an operation that can use it.
/// Check each candidate independently against the configured mappings.
pub fn infer_services(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let decided: BTreeSet<_> = decisions.iter().map(|decision| decision.path.as_str()).collect();
    let lookup = classifier.with_service_candidates();
    let mut factories = BTreeMap::<String, Vec<&Function>>::new();
    let mut builders = BTreeMap::<String, Vec<&Function>>::new();
    let mut mutators = BTreeMap::<String, Vec<&Function>>::new();
    let mut optional_consumers = BTreeMap::<String, Vec<&Function>>::new();
    let mut deref_consumers = BTreeMap::<&str, Vec<&Function>>::new();
    for function in functions {
        if decided.contains(function.path.as_str()) {
            continue;
        }
        for (_, ty) in &function.params {
            if let Some(target) = lookup.optional_owned_input(function, ty) {
                optional_consumers.entry(target).or_default().push(function);
            }
        }
        if let Some(target) = lookup.mutable_owned_input(function) {
            mutators.entry(target).or_default().push(function);
        } else if let Some(source) = classifier.deref_source(function) {
            deref_consumers.entry(source).or_default().push(function);
        }
        let Some(output) = function.output.as_ref() else { continue };
        let resolved = lookup.resolve_type(output);
        let owner = function.owner.as_deref();
        let Some((target, result)) = factory_target(&resolved, owner, function, &lookup, renderer).filter(|(path, _)| lookup.inferred_service_path(path).is_some()) else { continue };
        let on_handle = owner.is_some_and(|path| classifier.mapping(path) == Some(Mapping::Handle));
        if function.receiver == Receiver::Value && owner == Some(&target) && !result.fallible && !result.optional {
            builders.entry(target).or_default().push(function);
        } else if function.receiver == Receiver::None || (function.receiver == Receiver::Shared && on_handle)
            || classifier.rebuilt_factory_receiver(function)
        {
            factories.entry(target).or_default().push(function);
        }
    }
    let mut selected = BTreeMap::<String, BTreeMap<(u8, u8, bool), Vec<&str>>>::new();
    let candidates: BTreeSet<_> = factories.keys().chain(builders.keys()).collect();
    for path in candidates {
        let methods = builders.get(path);
        let consumers = mutators.get(path);
        let deref = deref_consumers.get(path.as_str());
        let optional = optional_consumers.get(path);
        let shared = lookup.mapping(path) == Some(Mapping::Shared);
        if !shared && methods.is_none() && consumers.is_none() && deref.is_none() && optional.is_none() { continue; }
        let mut trial = classifier.clone();
        trial.infer_service(path, None, false);
        let context = Context { renderer, classifier: &trial, runtime: "crate::runtime", provenance: "", vector_helpers: VectorHelpers::Manual };
        let emitter = Emitter::new(&context);
        let Ok(name) = emitter.owned_name(path) else { continue };
        // Preserve existing service names. Within each group prefer a factory that can be
        // called without rebuilding its receiver.
        let factory = factories.get(path).into_iter().flatten().filter_map(|factory| {
            let member = emitter.callable_member(factory)?;
            (member.owned_type.as_ref().is_some_and(|(service, _)| service == &name) && !member.owned_inputs.contains_key(&name))
                .then(|| (member.conversion_rank(), classifier.rebuilt_factory_receiver(factory)))
        }).min();
        let builder = methods.into_iter().flatten().filter_map(|method| emitter.callable_member(method).map(|member| member.conversion_rank())).min();
        // First retain existing factory-backed builders and shared aliases. A mutable consumer
        // or a trait constructor is a fallback, and cannot replace a working data conversion.
        let priority = match (factory, builder) {
            (Some((rank, rebuilt)), Some(builder)) => (0, rank.max(builder), rebuilt),
            (Some((rank, rebuilt)), None) if shared => (0, rank, rebuilt),
            _ if classifier.has_opaque_data_conversion(path) => continue,
            (Some((rank, rebuilt)), None) if consumers.into_iter().flatten().any(|f| emitter.callable_member(f).is_some()) => (1, rank, rebuilt),
            (None, Some(rank)) if lookup.has_default(path) && name != "Default"
                && !functions.iter().any(|f| f.owner.as_ref() == Some(path) && pascal(&f.name) == "Default") => (2, rank, false),
            (Some((rank, rebuilt)), _) if deref.into_iter().flatten().any(|f| emitter.callable_member(f).is_some()) => (3, rank, rebuilt),
            (Some((rank, rebuilt)), _) if optional.into_iter().flatten().any(|f| emitter.callable_member(f).is_some()) => (4, rank, rebuilt),
            _ => continue,
        };
        // Use the visible module path for a newly exposed dependency service.
        let name = if priority.0 >= 3 {
            let Some(name) = lookup.inferred_service_path(path).and_then(crate::classify::mirror_name) else { continue };
            name
        } else { name };
        if classifier.claims_type_name(&name) || name == emitter.service { continue; }
        selected.entry(name).or_default().entry(priority).or_default().push(path);
    }
    for (name, group) in selected {
        let Some(((priority, _, _), paths)) = group.first_key_value() else { continue };
        if let [path] = paths.as_slice() {
            classifier.infer_service(path, Some(&name), *priority == 2);
        } else {
            // A new shared alias cannot displace an existing automatic builder with the same name.
            let mut owned = paths.iter().filter(|path| lookup.mapping(path) == Some(Mapping::Owned));
            if let Some(path) = owned.next() && owned.next().is_none() {
                classifier.infer_service(path, Some(&name), *priority == 2);
            }
        }
    }
    infer_retained_results(classifier, renderer, functions, &decided);
    infer_dependency_results(classifier, renderer, functions, &decided);
    infer_field_results(classifier, renderer, functions, &decided);
}

/// Keep an opaque value only when a callable producer and a callable dependency method are both available.
fn infer_dependency_results(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decided: &BTreeSet<&str>) {
    let lookup = classifier.with_service_candidates();
    let facts = lookup.implementations();
    let mut producers = BTreeMap::<String, Vec<&Function>>::new();
    for f in functions.iter().filter(|f| !decided.contains(f.path.as_str())) {
        let Some(output) = &f.output else { continue };
        let Some((source, _)) = factory_target(&lookup.resolve_type(output), f.owner.as_deref(), f, &lookup, renderer) else { continue };
        if (facts.dependency_inherent.contains_key(&source) || classifier.mapping(&source) == Some(Mapping::Shared))
            && !classifier.has_opaque_data_conversion(&source)
            && (classifier.mapping(&source).is_none() || classifier.inferred_service_path(&source).is_some()) {
            producers.entry(source).or_default().push(f);
        }
    }
    let mut candidates = BTreeMap::<String, Vec<(String, Vec<Function>)>>::new();
    for (source, functions) in producers {
        let mut trial = classifier.clone();
        let name = if classifier.inferred_service_path(&source).is_some() {
            let Some(name) = classifier.service_name(&source) else { continue };
            name
        } else {
            let Some(name) = lookup.inferred_service_path(&source).and_then(crate::classify::mirror_name) else { continue };
            if name == service_name(classifier) || classifier.claims_type_name(&name) || classifier.is_inferred_service(&name) { continue; }
            trial.infer_service(&source, Some(&name), false);
            name
        };
        let context = Context { renderer, classifier: &trial, runtime: "crate::runtime", provenance: "", vector_helpers: VectorHelpers::Manual };
        let emitter = Emitter::new(&context);
        let mut factories = emitter.factory_names(&functions, &name);
        if factories.is_empty() { continue; }
        if trial.uses_default_constructor(&name) { factories.insert("Default".to_owned()); }
        let mut methods = BTreeMap::<String, Vec<Function>>::new();
        let readers = if classifier.mapping(&source) == Some(Mapping::Shared) {
            factories.insert("CloneShared".to_owned());
            trial.shared_dependency_readers(&source)
        } else { trial.dependency_methods(&source) };
        for f in readers {
            if !trial.dependency_method_supported(&f, true) || emitter.callable_member(&f).is_none() { continue; }
            let member = pascal(&escaped(&f.name));
            if available_service_member(&member, &name, &factories) {
                methods.entry(member).or_default().push(f);
            }
        }
        let methods: Vec<_> = methods.into_values().filter_map(|mut group| {
            // Preserve established names for no-argument readers, then for single borrowed queries.
            if group.len() > 1 {
                let priority = |f: &Function| match f.params.as_slice() {
                    [] if trial.dependency_method_supported(f, false) => 0,
                    [(_, Type::BorrowedRef { .. })] if trial.dependency_method_supported(f, false) => 1,
                    _ => 2,
                };
                let best = group.iter().map(priority).min()?;
                group.retain(|f| priority(f) == best);
            }
            (group.len() == 1).then(|| group.pop().expect("one reader"))
        }).collect();
        if !methods.is_empty() { candidates.entry(name).or_default().push((source, methods)); }
    }
    for (name, mut group) in candidates {
        if group.len() == 1 {
            let (source, methods) = group.pop().expect("one dependency service");
            if classifier.mapping(&source).is_none() { classifier.infer_service(&source, Some(&name), false); }
            classifier.retained_methods.insert(name, methods);
        }
    }
}

/// Managed names already used on each selected native service.
fn service_member_names<'m>(members: impl Iterator<Item = &'m Member>) -> BTreeMap<(&'m str, &'m str), BTreeSet<String>> {
    let mut names = BTreeMap::<(&str, &str), BTreeSet<String>>::new();
    for member in members {
        if let Some((owner, native)) = &member.owned_type {
            names.entry((owner, native)).or_default().insert(pascal(&member.name));
        }
    }
    names
}

fn available_service_member(member: &str, service: &str, factories: &BTreeSet<String>) -> bool {
    member != service && !factories.contains(member) && !matches!(member, "Dispose" | "GetType" | "GetHashCode" | "ToString" | "Finalize" | "MemberwiseClone")
}

/// Reading a field keeps the original native value available, including its unrepresentable state.
fn infer_field_results(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decided: &BTreeSet<&str>) {
    let mut producers = BTreeMap::<String, Vec<&Function>>::new();
    for f in functions.iter().filter(|f| !decided.contains(f.path.as_str())) {
        let Some(output) = &f.output else { continue };
        if let Some((source, _)) = owned_target(&classifier.resolve_type(output), f.owner.as_deref(), renderer) {
            producers.entry(source).or_default().push(f);
        }
    }
    let mut retained = Vec::new();
    for (source, producers) in producers {
        let mut trial = classifier.clone();
        let shared = classifier.mapping(&source) == Some(Mapping::Shared);
        let (name, fields) = if shared {
            let (Some(name), Some(fields)) = (classifier.service_name(&source), classifier.shared_record_fields(&source)) else { continue };
            (name, fields)
        } else {
            let Some((name, fields)) = classifier.record_field_service(&source, producers[0]) else { continue };
            if name == service_name(classifier) || classifier.is_inferred_service(name) { continue; }
            trial.retain_result(&source, name);
            (name.to_owned(), fields)
        };
        let context = Context { renderer, classifier: &trial, runtime: "crate::runtime", provenance: "", vector_helpers: VectorHelpers::Manual };
        let emitter = Emitter::new(&context);
        let mut factories = emitter.factory_names(&producers, &name);
        if factories.is_empty() { continue; }
        if shared { factories.insert("CloneShared".to_owned()); }
        let mut members = BTreeMap::<String, Vec<(String, Type)>>::new();
        for (field, ty) in fields {
            let member = pascal(&mirror_field(&field));
            if available_service_member(&member, &name, &factories) && emitter.field_member(&source, &field, &ty, &mut BTreeSet::new()).is_ok() {
                members.entry(member).or_default().push((field, ty));
            }
        }
        let fields: Vec<_> = members.into_values().filter(|group| group.len() == 1).flatten().collect();
        if !fields.is_empty() { retained.push((source, name, fields)); }
    }
    for (source, name, fields) in retained {
        if classifier.mapping(&source).is_none() { classifier.retain_result(&source, &name); }
        classifier.retained_fields.insert(source, fields);
    }
}

/// Pair a callable native producer with an operation on the retained result.
/// Determine eligible types from the same preceding set of services, independent of iteration order.
fn infer_retained_results(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decided: &BTreeSet<&str>) {
    let available = |f: &Function| !decided.contains(f.path.as_str());
    let primary = service_name(classifier);
    let mut retained = BTreeMap::new();
    for consumer in functions.iter().filter(|f| available(f)) {
        let Some(source) = consumer.owner.as_deref() else { continue };
        if retained.contains_key(source) { continue; }
        let Some(name) = classifier.retained_result_name(consumer) else { continue };
        if name == primary { continue; }
        let mut trial = classifier.clone();
        trial.retain_result(source, name);
        let context = Context { renderer, classifier: &trial, runtime: "crate::runtime", provenance: "", vector_helpers: VectorHelpers::Manual };
        let emitter = Emitter::new(&context);
        if emitter.callable_member(consumer).is_none() { continue; }
        let produced = functions.iter().filter(|f| available(f) && matches!(f.receiver, Receiver::None | Receiver::Shared)).any(|f| {
            if f.receiver == Receiver::Shared && f.owner.as_deref() == Some(source) { return false; }
            let Some(output) = f.output.as_ref() else { return false };
            if owned_target(&trial.resolve_type(output), f.owner.as_deref(), renderer).is_none_or(|(path, _)| path != source) {
                return false;
            }
            emitter.callable_member(f).is_some_and(|m| m.owned_type.as_ref().is_some_and(|(ty, _)| ty == name) && !m.owned_inputs.contains_key(name))
        });
        if produced { retained.insert(source, name.to_owned()); }
    }
    for (source, name) in retained {
        classifier.retain_result(source, &name);
    }
}

/// The verdict for an item decided `rebuilt`: a `&mut self` method of a keyed type is no longer
/// blocked for losing its changes, since it runs on the value rebuilt for the call, and a by-value
/// method returning the type is no longer blocked as a builder, since it returns the key of the
/// value it returns; its other blockers remain.
#[must_use]
pub fn rebuilt_verdict(function: &Function, context: &Context<'_>) -> Verdict {
    let mut verdict = context.classifier.classify(function);
    let emitter = Emitter::new(context);
    let lifted = match function.receiver {
        Receiver::Exclusive => Some(crate::classify::Category::MutHandle),
        Receiver::Value => Some(crate::classify::Category::Builder),
        _ => None,
    };
    if let Some(lifted) = lifted.filter(|_| emitter.keyed_owner(function).is_some()) {
        verdict.reasons.retain(|reason| reason.category != lifted);
        if verdict.class == Class::Decision && verdict.reasons.is_empty() {
            verdict.class = Class::Automatic;
        }
    }
    lowered(function, context, verdict)
}

/// The verdict for an item decided `collect`: its `impl Iterator` result is collected into a
/// `Vec`, so it is classified by its items (see [`Classifier::classify_collected`]); its other
/// blockers remain.
#[must_use]
pub fn collect_verdict(function: &Function, context: &Context<'_>) -> Verdict {
    lowered(function, context, context.classifier.classify_collected(function))
}

/// `verdict` after the emitter: an automatic function it does not generate becomes a decision.
fn lowered(function: &Function, context: &Context<'_>, verdict: Verdict) -> Verdict {
    if verdict.class != Class::Automatic {
        return verdict;
    }
    let emitter = Emitter::new(context);
    match emitter.member(function) {
        Ok(Planned::Member(_)) => verdict,
        Ok(Planned::Dropped(why)) | Err(why) => Verdict { class: Class::Decision, reasons: vec![Reason::lowering(why)] },
    }
}

/// Compose a unique borrowing factory with readers on its returned platform.
pub fn infer_platform_visits(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let service = service_name(classifier);
    if classifier.handles().filter(|h| last_segment(h) == service).count() != 1 { return; }
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    let methods: Vec<_> = functions.iter().filter(|f| f.receiver == Receiver::Shared && f.dependency_method()
        && f.deref_owner.is_none() && (f.params.is_empty() || classifier.platform_byte_query(f)) && !classifier.excludes(&f.path)
        && !decided.contains(f.path.as_str())).collect();
    let mut factories: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for f in &methods {
        let Some(owner) = f.owner.as_deref() else { continue };
        if f.params.is_empty() && last_segment(owner) == service && classifier.mapping(owner) == Some(Mapping::Handle)
            && classifier.implementations().is_concrete_value(owner) && let Some(platform) = classifier.fallible_borrowing_output(f) {
            factories.entry(platform).or_default().push((owner, f.name.as_str()));
        }
    }
    if factories.is_empty() { return; }
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let existing: Vec<_> = functions.iter().filter_map(|f| emitter.callable_member(f)).collect();
    let mut reserved = emitter.exported_member_names(&existing.iter().map(AsRef::as_ref).collect::<Vec<_>>());
    let prefix = native_service_prefix(&service);
    let mut visits = BTreeMap::new();
    let mut sources = BTreeMap::<String, Vec<_>>::new();
    for f in methods {
        let Some(owner) = f.owner.as_ref() else { continue };
        let Some(&[(handle, factory)]) = factories.get(owner).map(Vec::as_slice) else { continue };
        if let Some(iterator) = classifier.fallible_borrowing_output(f)
            && let Some(visit) = classifier.platform_visit(handle, factory, f, &iterator)
            && emitter.callable_member(f).is_none()
            && let Ok(Planned::Member(member)) = emitter.platform_visit_member(f, &visit)
            && !reserved.contains(&format!("{prefix}_{}", member.name)) {
            sources.entry(iterator).or_default().push(visit.clone());
            visits.insert(f.path.clone(), vec![visit]);
        }
    }
    let mut candidates = BTreeMap::<_, Vec<_>>::new();
    for f in functions.iter().filter(|f| classifier.fallible_iterator_adaptor(f) && !classifier.excludes(&f.path) && !decided.contains(f.path.as_str())) {
        let Some(listings) = f.owner.as_ref().and_then(|owner| sources.get(owner)) else { continue };
        if emitter.callable_member(f).is_some() { continue; }
        for listing in listings {
            let visit = crate::classify::PlatformVisit { adaptor: Some(f.name.clone()), ..listing.clone() };
            if let Ok(Planned::Member(member)) = emitter.platform_visit_member(f, &visit) {
                candidates.entry(format!("{prefix}_{}", member.name)).or_default().push((f, visit));
            }
        }
    }
    for listing in visits.values().flatten() {
        reserved.insert(format!("{prefix}_{}", listing.member_name()));
    }
    for (f, visit) in candidates.into_iter().filter(|(name, group)| group.len() == 1 && !reserved.contains(name)).flat_map(|(_, group)| group) {
        visits.entry(f.path.clone()).or_default().push(visit);
    }
    classifier.platform_visits = visits.into_iter().map(|(p, v)| (p, v.into_iter().map(crate::classify::Visit::Listing).collect())).collect();
}

/// Compose a shared factory with an exclusive reader of its call-local dependency value.
pub fn infer_reader_visits(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    let factories: Vec<_> = functions.iter().filter(|f| !classifier.excludes(&f.path) && !decided.contains(f.path.as_str()))
        .map(|f| (f, classifier.reader_visits(f))).filter(|(_, visits)| !visits.is_empty()).collect();
    if factories.is_empty() { return; }
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let existing: Vec<_> = functions.iter().filter_map(|f| emitter.callable_member(f)).collect();
    let mut members: Vec<_> = existing.iter().map(AsRef::as_ref).collect();
    let Ok(additional) = additional_members(&emitter, &members) else { return };
    members.extend(&additional);
    let Ok(scoped) = scoped::view_readers(&emitter, &members) else { return };
    members.extend(&scoped);
    let mut reserved = emitter.exported_member_names(&members);
    let prefix = native_service_prefix(&emitter.service);
    for visits in classifier.platform_visits.values() {
        for visit in visits {
            if let crate::classify::Visit::Listing(listing) = visit { reserved.insert(format!("{prefix}_{}", listing.member_name())); }
        }
    }
    let reserved: BTreeSet<_> = reserved.iter().map(|name| pascal(name)).collect();
    let mut candidates = BTreeMap::<_, Vec<_>>::new();
    for (f, visits) in factories {
        if emitter.callable_member(f).is_some() { continue; }
        for visit in visits {
            if let Ok(Planned::Member(member)) = emitter.visit_member(f, &visit)
                && !reserved.contains(&pascal(&format!("{prefix}_{}", member.name))) {
                candidates.entry(pascal(&member.name)).or_default().push((f.path.clone(), visit));
            }
        }
    }
    for (path, visit) in candidates.into_values().filter(|group| group.len() == 1).flatten() {
        classifier.platform_visits.entry(path).or_default().push(visit);
    }
}

/// Visit an owned projection of each item from a consuming traversal of a call-local platform.
pub fn infer_projected_visits(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    let mut by_owner = BTreeMap::<_, Vec<_>>::new();
    for f in functions {
        if let Some(owner) = &f.owner && !decided.contains(f.path.as_str())
            && !classifier.excludes(&f.path) && !classifier.excludes(&format!("{owner}::{}", f.name)) {
            by_owner.entry(owner.as_str()).or_default().push(f);
        }
    }
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let mut candidates = BTreeMap::<_, Vec<_>>::new();
    let prefix = native_service_prefix(&emitter.service);
    for factory in by_owner.values().flatten() {
        let Some(platform) = classifier.walk_platform(factory) else { continue };
        if emitter.callable_member(factory).is_some() { continue; }
        for traversal in by_owner.get(platform.as_str()).into_iter().flatten() {
            let Some(item) = classifier.walk_item(traversal) else { continue };
            for projection in by_owner.get(item.as_str()).into_iter().flatten() {
                let Some(payload) = classifier.walk_record(projection) else { continue };
                let visit = crate::classify::Visit::Projected { traversal: traversal.name.clone(), projection: projection.name.clone(), payload, factory: None };
                if let Ok(Planned::Member(member)) = emitter.visit_member(factory, &visit) {
                    candidates.entry(pascal(&format!("{prefix}_{}", member.name))).or_default().push((factory.path.clone(), visit));
                }
            }
        }
    }
    if candidates.is_empty() { return; }
    let Some((_, reserved)) = emitter.prior_service_names(functions, decisions) else { return };
    for (path, visit) in candidates.into_iter().filter(|(name, group)| group.len() == 1 && !reserved.contains(name)).flat_map(|(_, group)| group) {
        classifier.platform_visits.entry(path).or_default().push(visit);
    }

    // Extend only the direct visits that survived decisions and symbol selection.
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let Some((available, reserved)) = emitter.prior_service_names(functions, decisions) else { return };
    let mut configured = BTreeMap::<_, Vec<_>>::new();
    for factory in functions.iter().filter(|f| available.contains(&f.path)) {
        let Some(visits) = classifier.platform_visits.get(&factory.path) else { continue };
        let Some(platform) = classifier.walk_platform(factory) else { continue };
        for visit in visits {
            let crate::classify::Visit::Projected { traversal, projection, payload, factory: None } = visit else { continue };
            for builder in by_owner.get(platform.as_str()).into_iter().flatten().filter(|b| classifier.walk_builder(b)) {
                if emitter.callable_member(builder).is_some() { continue; }
                let configured_visit = crate::classify::Visit::Projected { traversal: traversal.clone(), projection: projection.clone(),
                    payload: payload.clone(), factory: Some(Box::new(factory.clone())) };
                if let Ok(Planned::Member(member)) = emitter.visit_member(builder, &configured_visit) {
                    let name = pascal(&format!("{prefix}_{}", member.name));
                    if !reserved.contains(&name) { configured.entry(name).or_default().push((builder.path.clone(), configured_visit)); }
                }
            }
        }
    }
    for (path, visit) in configured.into_values().filter(|group| group.len() == 1).flatten() {
        classifier.platform_visits.entry(path).or_default().push(visit);
    }
}

/// Only add an explicitly named conversion when the ordinary factory has no binding.
pub fn infer_from_factories(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let mut candidates = BTreeMap::<_, Vec<_>>::new();
    for f in functions {
        if decided.contains(f.path.as_str()) || classifier.excludes(&f.path)
            || f.owner.as_ref().is_some_and(|o| classifier.excludes(&format!("{o}::{}", f.name))) { continue; }
        let Some(dest) = classifier.converted_factory_target(f) else { continue };
        if emitter.callable_member(f).is_some() { continue; }
        if let Ok(Planned::Member(member)) = emitter.converted_factory_member(f, &dest) {
            let name = pascal(&format!("{}_{}", native_service_prefix(&emitter.service), member.name));
            candidates.entry(name).or_default().push((f.path.clone(), dest));
        }
    }
    if candidates.is_empty() { return; }
    let Some((_, reserved)) = emitter.prior_service_names(functions, decisions) else { return };
    classifier.from_factories = candidates.into_iter().filter(|(name, group)| group.len() == 1 && !reserved.contains(name))
        .flat_map(|(_, group)| group).collect();
}

/// Materialize a call-local Default traversal delegate and return its owned records.
pub fn infer_recorders(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    let allowed = |f: &&Function| !decided.contains(f.path.as_str()) && !classifier.excludes(&f.path)
        && !f.owner.as_ref().is_some_and(|owner| classifier.excludes(&format!("{owner}::{}", f.name)));
    let mut factories = BTreeMap::<_, Vec<_>>::new();
    for f in functions.iter().filter(allowed) {
        if let Some(platform) = classifier.recorder_platform(f) { factories.entry(platform).or_default().push(f); }
    }
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let mut candidates = BTreeMap::<_, Vec<_>>::new();
    for method in functions.iter().filter(allowed) {
        let Some(group) = method.owner.as_ref().and_then(|owner| factories.get(owner)) else { continue };
        let Some(recorder) = classifier.default_recorder(method) else { continue };
        if emitter.callable_member(method).is_some() { continue; }
        for factory in group {
            let visit = crate::classify::Visit::Recorded { factory: Box::new((*factory).clone()), recorder: recorder.clone() };
            if let Ok(Planned::Member(member)) = emitter.visit_member(method, &visit) {
                let name = pascal(&format!("{}_{}", native_service_prefix(&emitter.service), member.name));
                candidates.entry(name).or_default().push((method.path.clone(), visit));
            }
        }
    }
    if candidates.is_empty() { return; }
    let Some((_, reserved)) = emitter.prior_service_names(functions, decisions) else { return };
    for (path, visit) in candidates.into_iter().filter(|(name, group)| group.len() == 1 && !reserved.contains(name)).flat_map(|(_, v)| v) {
        classifier.platform_visits.entry(path).or_default().push(visit);
    }
}

/// Read an optional value from the actual keyed builder result while its native owner is alive.
pub fn infer_keyed_builder_reads(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    let decided: BTreeSet<_> = decisions.iter().map(|d| d.path.as_str()).collect();
    let allowed = |f: &&Function| !decided.contains(f.path.as_str()) && !classifier.excludes(&f.path)
        && !f.owner.as_ref().is_some_and(|owner| classifier.excludes(&format!("{owner}::{}", f.name)));
    let builders: Vec<_> = functions.iter().filter(allowed).filter_map(|f| Some((f, classifier.keyed_builder_input(f)?))).collect();
    if builders.is_empty() { return; }
    let context = Context { renderer, classifier, runtime: "", provenance: "", vector_helpers: VectorHelpers::Manual };
    let emitter = Emitter::new(&context);
    let Some((available, reserved)) = emitter.prior_service_names(functions, decisions) else { return };
    let mut candidates = BTreeMap::<_, Vec<_>>::new();
    for (builder, input) in builders {
        if emitter.callable_member(builder).is_some() { continue; }
        let mut getters = functions.iter().filter(allowed).filter(|r| r.owner == builder.owner && available.contains(&r.path)
            && classifier.reads_builder_input(r, &input));
        let Some(getter) = getters.next() else { continue };
        if getters.next().is_some() { continue; }
        if let Ok(Planned::Member(member)) = emitter.plan_member(getter, Some(Continuation::BuilderRead { builder, input: &input })) {
            let name = pascal(&format!("{}_{}", native_service_prefix(&emitter.service), member.name));
            if !reserved.contains(&name) { candidates.entry(name).or_default().push((builder.path.clone(), (input, getter.clone()))); }
        }
    }
    classifier.builder_reads = candidates.into_values().filter(|v| v.len() == 1).flatten().collect();
}

/// Compose a documented walk with its builders, optional native predicate, and owned item projections.
pub fn infer_walk_keys(classifier: &mut Classifier<'_>, renderer: &Renderer, functions: &[Function], decisions: &[Decision]) {
    use crate::classify::Visit;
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
        let Some(platform) = classifier.walk_platform(factory) else { continue };
        let Some(steps) = methods.get(platform.as_str()) else { continue };
        let builders: Vec<_> = std::iter::once(None).chain(steps.iter().copied().filter(|f| classifier.walk_builder(f)).map(Some)).collect();
        for &traversal in steps {
            let (row, predicate) = if let Some((row, input)) = classifier.predicate_walk(traversal) {
                if emitter.callable_member(traversal).is_some() { continue; }
                (row, Some(input))
            } else if let Some(row) = classifier.walk_item(traversal) { (row, None) } else { continue };
            for &getter in methods.get(row.as_str()).into_iter().flatten() {
                let projection = classifier.walk_keys(getter).map(|(shape, item)| (Some(shape), item))
                    .or_else(|| predicate.as_ref().and_then(|_| classifier.walk_record(getter)).map(|item| (None, item)));
                let Some((shape, item)) = projection else { continue };
                let root = if predicate.is_some() { traversal } else {
                    if emitter.callable_member(getter).is_some() { continue; }
                    getter
                };
                for &builder in &builders {
                    let factory = Box::new(factory.clone());
                    let builder = builder.cloned().map(Box::new);
                    let visit = if let Some(input) = &predicate {
                        Visit::Predicate { factory, builder, input: input.clone(), getter: Box::new(getter.clone()), item: item.clone(), shape }
                    } else if let Some(shape) = shape {
                        Visit::Keys { factory, builder, traversal: traversal.name.clone(), item: item.clone(), shape }
                    } else { continue };
                    if let Ok(Planned::Member(member)) = emitter.visit_member(root, &visit)
                        && member.place == Place::Service && member.path == root.path {
                        let name = pascal(&format!("{}_{}", native_service_prefix(&emitter.service), member.name));
                        candidates.entry(name).or_default().push((root.path.clone(), visit));
                    }
                }
            }
        }
    }
    if candidates.is_empty() { return; }
    let Some((_, reserved)) = emitter.prior_service_names(functions, decisions) else { return };
    for (path, visit) in candidates.into_iter().filter(|(name, group)| group.len() == 1 && !reserved.contains(name)).flat_map(|(_, v)| v) {
        classifier.platform_visits.entry(path).or_default().push(visit);
    }
}

impl crate::classify::PlatformVisit {
    fn member_name(&self) -> String {
        let mut name = format!("visit_{}_{}", self.factory.trim_start_matches("r#"), self.listing.trim_start_matches("r#"));
        if let Some(adaptor) = &self.adaptor {
            name.push('_');
            name.push_str(adaptor.trim_start_matches("r#"));
        }
        name
    }
}

/// The service is named after the shortest type mapped to the runtime handle.
fn service_name(classifier: &Classifier<'_>) -> String {
    classifier
        .handles()
        .map(last_segment)
        .min_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)))
        .unwrap_or("Handle")
        .to_owned()
}

#[derive(Clone, Copy)]
enum Continuation<'a> {
    Visit { method: &'a str, projection: Option<&'a str>, payload: &'a Type, builder: Option<&'a Function>, keys: Option<(WalkKeys, &'a Function)>, predicate: Option<(&'a Function, &'a Type)> },
    Terminal(&'a Function),
    Configured { builder: &'a Function, group: &'a str },
    BuilderCallback(Option<&'a Function>),
    Summary { configure: Option<(&'a Function, &'a Function)>, end: &'a Function },
    MutableTerminal { view: Option<&'a Function>, edit: Option<&'a Function>, end: &'a Function },
    BuilderRead { builder: &'a Function, input: &'a Type },
    Recorded { method: &'a Function, recorder: &'a crate::classify::Recorder },
}

struct Emitter<'a> {
    context: &'a Context<'a>,
    service: String,
    /// The mirrors the member being lowered uses.
    used: RefCell<BTreeSet<(String, Flow)>>,
    /// The FFI element types of the `ffi::Vec` results of the member being lowered.
    requirements: RefCell<ConversionRequirements>,
    /// Owned services referenced by the member's borrowed parameters.
    used_owned: RefCell<BTreeMap<String, String>>,
    /// The member being lowered: the name its tuple record takes, and its path.
    current: RefCell<(String, String)>,
    /// The records generated for the tuple results of the member being lowered: name and
    /// definition.
    tuples: RefCell<Vec<(String, String)>>,
    /// The record a tuple in the record field being lowered takes: its name and doc comment.
    field_tuple: RefCell<Option<(String, String)>>,
    /// The records generated for tuples in record fields, by name: their definitions.
    field_tuples: RefCell<BTreeMap<String, String>>,
}

impl<'a> Emitter<'a> {
    fn new(context: &'a Context<'a>) -> Self {
        let service = service_name(context.classifier);
        Self {
            context,
            service,
            used: RefCell::default(),
            requirements: RefCell::default(),
            used_owned: RefCell::default(),
            current: RefCell::default(),
            tuples: RefCell::default(),
            field_tuple: RefCell::default(),
            field_tuples: RefCell::default(),
        }
    }

    /// Forgets what the previous member used.
    fn reset(&self) {
        self.used.borrow_mut().clear();
        self.requirements.take();
        self.used_owned.borrow_mut().clear();
        self.tuples.borrow_mut().clear();
    }
}

impl Emitter<'_> {
    /// Consider only mirrors used by the preceding surface. A query cannot pull in another round of queries.
    fn dependency_mirror_queries(&self, members: &[&Member]) -> Vec<Member> {
        let classifier = self.context.classifier;
        let owners: BTreeSet<_> = members.iter().flat_map(|member| member.mirrors.iter().map(|(path, _)| path)).collect();
        let reserved = self.exported_member_names(members);
        let mut candidates = BTreeMap::<String, Vec<Member>>::new();
        for owner in owners {
            let Some(methods) = classifier.implementations().dependency_inherent.get(owner) else { continue };
            for method in methods {
                if classifier.excludes(&format!("{owner}::{}", method.name)) || !classifier.dependency_mirror_query(method) { continue; }
                if let Some(member) = self.callable_member(method)
                    && member.place == Place::Free && !reserved.contains(member.name.as_str())
                {
                    candidates.entry(member.name.clone()).or_default().push(*member);
                }
            }
        }
        candidates.into_values().filter(|group| group.len() == 1).flatten().collect()
    }

    /// Free wrappers share the native symbol namespace with service methods and their generated helpers.
    fn exported_member_names(&self, members: &[&Member]) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        let mut services = BTreeSet::new();
        for member in members {
            let owner = match member.place {
                Place::Service => Some(self.service.as_str()),
                Place::Owned => member.owned_type.as_ref().map(|(name, _)| name.as_str()),
                Place::Free => None,
            };
            if let Some(owner) = owner {
                services.insert(owner);
                names.insert(format!("{}_{}", native_service_prefix(owner), member.name));
            } else {
                names.insert(member.name.clone());
            }
            if member.requires_handle { services.insert(&self.service); }
            services.extend(member.owned_inputs.keys().map(String::as_str));
        }
        for owner in services {
            let prefix = native_service_prefix(owner);
            names.insert(format!("{prefix}_destroy"));
            if self.context.classifier.uses_default_constructor(owner) { names.insert(format!("{prefix}_default_")); }
            if self.context.classifier.shared_types().any(|path| self.context.classifier.service_name(path).as_deref() == Some(owner)) {
                names.insert(format!("{prefix}_clone_shared"));
            }
        }
        names
    }

    /// Add builders only to native values already owned by the selected surface.
    fn dependency_builders<'m>(&self, members: impl Iterator<Item = &'m Member>) -> Vec<Member> {
        let reserved = service_member_names(members);
        let classifier = self.context.classifier;
        let mut builders = Vec::new();
        for (source, methods) in &classifier.implementations().dependency_inherent {
            if self.mapping(source) != Some(Mapping::Owned) { continue; }
            let Ok(owner) = self.owned_name(source) else { continue };
            let native = self.owned_rust_type(source);
            let Some(names) = reserved.get(&(owner.as_str(), native.as_str())) else { continue };
            let mut candidates = BTreeMap::<String, Vec<Member>>::new();
            for method in methods.iter().filter(|m| m.dependency_builder_candidate()) {
                let Some((target, result)) = method.output.as_ref().and_then(|ty|
                    owned_target(&classifier.resolve_type(ty), Some(source), self.context.renderer)) else { continue };
                if target != *source || result.fallible || result.optional
                    || !method.params.iter().all(|(_, ty)| matches!(classifier.resolve_type(ty), Type::Primitive(_))) { continue; }
                let name = pascal(&escaped(&method.name));
                if !classifier.excludes(&format!("{source}::{}", method.name)) && available_service_member(&name, &owner, names)
                    && !(name == "Default" && classifier.uses_default_constructor(&owner))
                    && let Some(member) = self.callable_member(method)
                {
                    candidates.entry(name).or_default().push(*member);
                }
            }
            builders.extend(candidates.into_values().filter(|group| group.len() == 1).flatten());
        }
        builders
    }

    /// Add readers only to retained services and preserve the managed names already in use.
    fn dependency_readers(&self, members: &[&Member], eligible: impl Fn(&Function) -> bool) -> Vec<Member> {
        let reserved = service_member_names(members.iter().copied());
        let exported = self.exported_member_names(members);
        let classifier = self.context.classifier;
        let facts = classifier.implementations();
        let dependency_types = facts.dependency_inherent.keys().map(String::as_str).filter(|path| self.mapping(path) == Some(Mapping::Owned));
        let mut readers = Vec::new();
        for source in dependency_types.chain(classifier.shared_types()) {
            let Ok(owner) = self.owned_name(source) else { continue };
            let native = self.owned_rust_type(source);
            let Some(names) = reserved.get(&(owner.as_str(), native.as_str())) else { continue };
            let methods = if self.mapping(source) == Some(Mapping::Shared) {
                classifier.shared_dependency_readers(source)
            } else { classifier.dependency_methods(source) };
            let mut candidates = BTreeMap::<String, Vec<Member>>::new();
            for method in methods.iter().filter(|method| eligible(method)) {
                if classifier.excludes(&format!("{source}::{}", method.name)) || classifier.classify(method).class != Class::Automatic { continue; }
                self.reset();
                let Ok(Planned::Member(member)) = self.owned_member(method, source, None, true) else { continue };
                if exported.contains(&format!("{}_{}", native_service_prefix(&owner), member.name)) { continue; }
                let name = pascal(&member.name);
                if available_service_member(&name, &owner, names) && !(name == "Default" && classifier.uses_default_constructor(&owner))
                    && !(name == "CloneShared" && self.mapping(source) == Some(Mapping::Shared)) {
                    candidates.entry(name).or_default().push(*member);
                }
            }
            readers.extend(candidates.into_values().filter(|group| group.len() == 1).flatten());
        }
        readers
    }

    fn scope_identity_field(&self, place: Place) -> &'static str {
        if place == Place::Service && self.uses_service_scopes() { ", _scope_identity: std::default::Default::default()" } else { "" }
    }

    fn mapping(&self, canonical: &str) -> Option<Mapping> {
        self.context.classifier.mapping(canonical)
    }

    /// Registers the timestamp carrier under a free name unless the type map overrides it.
    fn system_time_carrier(&self, canonical: &str) -> Option<String> {
        if canonical != SYSTEM_TIME || self.mapping(canonical).is_some() {
            return None;
        }
        let mut requirements = self.requirements.borrow_mut();
        let name = requirements.system_time.get_or_insert_with(|| {
            let mut name = "RustSystemTime".to_owned();
            let mut suffix = 2;
            while name == self.service || self.context.classifier.claims_type_name(&name) {
                name = format!("RustSystemTime{suffix}");
                suffix += 1;
            }
            name
        });
        Some(name.clone())
    }

    /// The public primitive-range carrier, registered once per integer type.
    /// This does not reinterpret Rust ranges as inclusive or validate their order.
    fn range_carrier(&self, path: &Path) -> Option<String> {
        if self.context.renderer.path(path) != "core::ops::range::Range"
            || self.mapping("core::ops::range::Range").is_some()
        {
            return None;
        }
        let [Type::Primitive(integer)] = type_args(path).as_slice() else { return None };
        if !ffi_integer(integer) { return None; }
        self.requirements.borrow_mut().ranges.insert(integer.clone());
        Some(format!("RustRange{}", pascal(integer)))
    }
    /// The value of a half-open integer range, preserving both bounds unchanged.
    fn range_output(&self, path: &Path, value: &str) -> Option<(String, String)> {
        let name = self.range_carrier(path)?;
        let converted = format!("match {value} {{ range => {name} {{ start: range.start, end: range.end }} }}");
        Some((name, converted))
    }

    /// The opaque service name shared by owned declarations and borrowed parameters.
    fn owned_name(&self, canonical: &str) -> Result<String, String> {
        self.context.classifier.service_name(canonical).filter(|name| name != &self.service)
            .ok_or_else(|| format!("owned service for {canonical} has no distinct name"))
    }

    fn owned_rust_type(&self, canonical: &str) -> String {
        rust_path(self.context.classifier.inferred_service_path(canonical).unwrap_or(canonical))
    }

    fn shared_service(&self, rust_type: &str) -> bool {
        self.context.classifier.shared_types().any(|path| self.owned_rust_type(path) == rust_type)
    }

    fn rendered(&self, ty: &Type) -> String {
        self.context.renderer.ty(ty)
    }

    /// The owning handle type, if the function belongs to one.
    fn handle_owner<'f>(&self, function: &'f Function) -> Option<&'f str> {
        [&function.owner, &function.owner_public]
            .into_iter()
            .flatten()
            .find(|path| self.mapping(path) == Some(Mapping::Handle))
            .map(String::as_str)
    }

    /// A factory transfers an owned runtime handle or clones one while its borrow is valid.
    fn handle_result(&self, function: &Function, ty: &Type) -> Option<FactoryResult> {
        let (value, mut result) = factory_value(ty, self.context.renderer)?;
        let target = match value {
            Type::Generic(name) if name == "Self" => self.handle_owner(function)?.to_owned(),
            Type::ResolvedPath(path) if !result.optional || matches!(plain_args(path), Some([])) => self.context.renderer.path(path),
            Type::BorrowedRef { is_mutable: false, type_, .. } => {
                result.cloned = true;
                self.context.classifier.cloneable_service(type_, function)?
            }
            _ => return None,
        };
        if self.mapping(&target) != Some(Mapping::Handle) { return None; }
        if result.optional {
            // A returned handle must be independent of the borrow used to call the factory.
            let facts = self.context.classifier.implementations();
            let callable = match function.receiver {
                Receiver::Shared => function.scoped_receiver,
                Receiver::None => function.owner.as_deref().is_none_or(|owner| !facts.is_generic(owner)),
                Receiver::Value => function.owner.as_deref().is_some_and(|owner| self.mapping(owner) == Some(Mapping::Owned) && !facts.is_generic(owner)),
                _ => false,
            };
            if !callable || facts.is_generic(&target) || function.has_other_bounds
                || (!function.generics.is_empty() && !function.independent_inputs.contains(&true)) {
                return None;
            }
        }
        Some(result)
    }

    /// A secondary accessor lends its receiver for this call. Only a concrete owned result
    /// can be moved into the new holder, and alias expansion must preserve input lifetimes.
    fn can_move_secondary_result(&self, declared: &Function, output: &Type) -> bool {
        let classifier = self.context.classifier;
        let facts = classifier.implementations();
        if !classifier.can_choose_local_input(declared) || !declared.generics.is_empty()
            || !declared.owner.as_deref().is_some_and(|owner| facts.is_concrete_value(owner))
            || declared.params.iter().any(|(_, ty)| classifier.resolve_type(ty) != *ty) {
            return false;
        }
        match factory_value(output, self.context.renderer) {
            Some((Type::ResolvedPath(path), _)) => matches!(plain_args(path), Some([])) && facts.is_concrete_value(&self.context.renderer.path(path)),
            Some((Type::Generic(name), _)) => name == "Self",
            _ => false,
        }
    }

    /// The detached value returned by a service factory.
    fn owned_result(&self, function: &Function, ty: &Type) -> Option<(String, String, FactoryResult)> {
        let (canonical, result) = factory_target(ty, None, function, self.context.classifier, self.context.renderer)?;
        if !matches!(self.mapping(&canonical), Some(Mapping::Owned | Mapping::Shared)) { return None; }
        Some((self.owned_name(&canonical).ok()?, self.owned_rust_type(&canonical), result))
    }

    /// Moves a source owned service into a constructor. The source wrapper remains valid for destruction.
    fn owned_conversion(&self, function: &Function, path: &str, result: FactoryResult, destination: Option<(String, String)>) -> Result<Planned, String> {
        let source_name = self.owned_name(path)?;
        let owner_name = fresh_parameter(function, "owner_".to_owned(), &[]);
        let mut declarations = vec![format!("{owner_name}: &mut {source_name}")];
        let mut consuming = vec![owner_name.clone()];
        let mut setup = Vec::new();
        let mut arguments = Vec::new();
        for (index, (name, ty)) in function.params.iter().enumerate() {
            let name = parameter_name(name, index);
            let input = self.parameter(function, index, &name, ty).map_err(|why| format!("parameter {name}: {why}"))?;
            if is_keyed(&input.conv) { return Err("a consumed service cannot reconstruct keyed arguments".to_owned()); }
            if matches!(&input.conv, Conv::OwnedMove) { consuming.push(name.clone()); }
            declarations.push(format!("{name}: {}", input.ffi));
            arguments.push(argument(&name, &input.conv, &owner_name, "", &mut setup));
        }
        let call = format!("{owner_name}.inner.take().expect(\"owned Rust object already consumed\").{}({})", raw(&function.name), arguments.join(", "));
        let (place, store, rank) = if destination.is_some() {
            (Place::Owned, "Some".to_owned(), 21)
        } else {
            (Place::Service, format!("runtime::{}::from", self.service), if result.optional { 8 } else { 0 })
        };
        let (returns, holder) = result.wrap(&call, &store, self.scope_identity_field(place));
        let target = destination.as_ref().map_or(self.service.as_str(), |(name, _)| name.as_str());
        let name = escaped(&factory_name(format!("{}_{}", snake(&source_name), function.name), target));
        let source = wrapper(place, &function.path, &name, &declarations, returns, &consuming, &setup, &holder, &self.requirements.borrow());
        let (mirrors, requirements, tuples) = (self.used.take(), self.requirements.take(), self.tuples.take());
        let mut owned_inputs = self.used_owned.take();
        owned_inputs.insert(source_name, self.owned_rust_type(path));
        Ok(Planned::Member(Box::new(Member { place, owned_type: destination, owned_inputs, requires_handle: false, name, rank, path: function.path.clone(), source, mirrors, requirements, tuples })))
    }
    /// A method on a mapped service may manufacture a detached owned object.
    /// A mutable primary receiver uses the same persistent update as its other methods.
    #[allow(clippy::too_many_lines)]
    fn owned_factory_from_handle(
        &self, function: &Function, owner: &str, name: String, rust_type: String, result: FactoryResult,
    ) -> Result<Planned, String> {
        let source_name = fresh_parameter(function, "source_".to_owned(), &[]);
        let exclusive = function.receiver == Receiver::Exclusive;
        let borrow = if exclusive { "&mut " } else { "&" };
        let mut declarations = vec![format!("{source_name}: {borrow}{}", self.service)];
        let mut setup = Vec::new();
        let mut consuming = Vec::new();
        let mut arguments = Vec::new();
        for (index, (param, ty)) in function.params.iter().enumerate() {
            let param = parameter_name(param, index);
            let input = self.parameter(function, index, &param, ty).map_err(|why| format!("parameter {param}: {why}"))?;
            if is_keyed(&input.conv) {
                return Err(format!("parameter {param} requires keyed reconstruction in a factory"));
            }
            if matches!(&input.conv, Conv::OwnedMove) { consuming.push(param.clone()); }
            declarations.push(format!("{param}: {}", input.ffi));
            arguments.push(argument(&param, &input.conv, &source_name, "", &mut setup));
        }
        let accessor = snake(last_segment(owner));
        let receiver = if exclusive { accessor.clone() } else { format!("{source_name}.inner.{accessor}()") };
        let call = format!("{receiver}.{}({})", raw(&function.name), arguments.join(", "));
        let (returns, mut output) = result.wrap(&call, "Some", "");
        if exclusive { output = format!("{source_name}.inner.update(|{accessor}| Ok({output}))?"); }
        self.requirements.borrow_mut().cloned_result = result.cloned;
        let method_name = escaped(&factory_name(format!("{}_{}", snake(last_segment(owner)), function.name), &name));
        let source = wrapper(Place::Owned, &function.path, &method_name, &declarations, returns, &consuming, &setup, &output, &self.requirements.borrow());
        let (mirrors, requirements, tuples) = (self.used.take(), self.requirements.take(), self.tuples.take());
        Ok(Planned::Member(Box::new(Member {
            place: Place::Owned, owned_type: Some((name, rust_type)), owned_inputs: self.used_owned.take(),
            requires_handle: true, name: method_name, rank: 0, path: function.path.clone(),
            source, mirrors, requirements, tuples,
        })))
    }
    /// An owned Rust type becomes a separate opaque service.
    /// Consuming builders returning Self update its owned value in place, without consuming
    /// the pointer that the managed interop layer still owns.
    fn owned_member(&self, function: &Function, path: &str, self_result: Option<FactoryResult>, borrow_record: bool) -> Result<Planned, String> {
        if function.receiver == Receiver::Value
            && let Some(result) = function.output.as_ref().and_then(|output| self.handle_result(function, output))
        {
            return self.owned_conversion(function, path, result, None);
        }
        let service_name = self.owned_name(path)?;
        let rust_type = self.owned_rust_type(path);
        let returns_mut_self = function.output.as_ref().is_some_and(|output| {
            matches!(output, Type::BorrowedRef { is_mutable: true, type_, .. }
                if matches!(type_.as_ref(), Type::Generic(name) if name == "Self"))
        });
        let clone_mut_result = returns_mut_self && self.context.classifier.inferred_service_path(path).is_some();
        if clone_mut_result && (function.receiver != Receiver::Exclusive || !function.scoped_receiver
            || !self.context.classifier.concrete_clone(path) || !function.generics.is_empty() || function.has_other_bounds)
        {
            return Err("the returned mutable reference may identify another instance".to_owned());
        }
        let source_name = fresh_parameter(function, "source_".to_owned(), &[]);
        let (receiver, constructor, builder) = match &function.receiver {
            Receiver::None if self_result.is_some() => ("", self_result, false),
            Receiver::Shared => ("&self", None, false),
            Receiver::Exclusive => ("&mut self", None, false),
            Receiver::Value if self_result.is_some_and(|r| !r.fallible && !r.optional) => ("&mut self", None, true),
            Receiver::Value if self.context.classifier.copied_scalar_query(function) => ("&self", None, false),
            Receiver::Value => return Err("an owned service cannot consume its value without returning Self".to_owned()),
            Receiver::None => return Err("not an owned-service constructor".to_owned()),
            Receiver::Other(_) => return Err("an owned service has a wrapped receiver".to_owned()),
        };
        let mut declarations = Vec::new();
        let mut consuming = Vec::new();
        let mut setup = Vec::new();
        let mut arguments = Vec::new();
        for (index, (name, ty)) in function.params.iter().enumerate() {
            let name = parameter_name(name, index);
            let input = self.parameter(function, index, &name, ty).map_err(|why| format!("parameter {name}: {why}"))?;
            let (declaration, value) = input.service_argument(&name, borrow_record, &mut setup)?;
            if matches!(&input.conv, Conv::OwnedMove) { consuming.push(name.clone()); }
            declarations.push(declaration);
            arguments.push(value);
        }
        if clone_mut_result && self.used_owned.borrow().contains_key(&service_name) {
            return Err("another argument could alias the mutably borrowed source service".to_owned());
        }
        let method = raw(&function.name);
        let call = format!("{}({})", method, arguments.join(", "));
        let (returns, value) = if let Some(result) = constructor {
            self.requirements.borrow_mut().cloned_result = result.cloned;
            let (returns, value) = result.wrap(&format!("{rust_type}::{call}"), "Some", "");
            (returns.to_owned(), value)
        } else if clone_mut_result {
            self.requirements.borrow_mut().cloned_result = true;
            let call = format!("{source_name}.inner.as_mut().expect(\"owned Rust object already consumed\").{call}");
            let (returns, value) = FactoryResult { fallible: false, optional: false, cloned: true }.wrap(&call, "Some", "");
            (returns.to_owned(), value)
        } else if builder {
            ("()".to_owned(), format!(
                "{{ let previous = self.inner.take().expect(\"owned Rust object already consumed\"); self.inner = Some(previous.{call}); }}"
            ))
        } else {
            let borrow = if receiver == "&mut self" { "as_mut" } else { "as_ref" };
            let inner = format!("self.inner.{borrow}().expect(\"owned Rust object already consumed\")");
            let call = if let Some(owner) = &function.deref_owner {
                let target = if self.mapping(path) == Some(Mapping::Shared) { SHARED_DEREF.to_owned() } else { format!("std::ops::Deref::deref({inner})") };
                let mut inputs = vec![target];
                inputs.extend(arguments);
                format!("{owner}::{method}({})", inputs.join(", "))
            } else { format!("{inner}.{call}") };
            let unit = Type::Tuple(Vec::new());
            *self.current.borrow_mut() = (function.name.clone(), item_path(&function.path).to_owned());
            if returns_mut_self && receiver == "&mut self" {
                ("()".to_owned(), format!("{{ {call}; }}"))
            } else if let Some(item) = self.context.classifier.byte_iterator_item(function) {
                self.byte_visitor_output(function, item, &call, &mut declarations)?
            } else {
                self.output(function, function.output.as_ref().unwrap_or(&unit), &call)?
            }
        };
        let mut parameters = declarations;
        if clone_mut_result {
            // A service constructor owns the cloned return. Its source stays live after the call.
            parameters.insert(0, format!("{source_name}: &mut Self"));
        } else if !receiver.is_empty() {
            parameters.insert(0, receiver.to_owned());
        }
        let name = if self.requirements.borrow().byte_visitor.is_some() { format!("visit_{}", function.name) } else { escaped(&function.name) };
        let source = wrapper(Place::Owned, &function.path, &name, &parameters, &returns, &consuming, &setup, &value, &self.requirements.borrow());
        let (mirrors, requirements, tuples) = (self.used.take(), self.requirements.take(), self.tuples.take());
        Ok(Planned::Member(Box::new(Member {
            place: Place::Owned,
            owned_type: Some((service_name, rust_type)),
            owned_inputs: self.used_owned.take(),
            requires_handle: false,
            name,
            rank: if requirements.byte_visitor.is_some() { 25 } else if clone_mut_result { 17 } else { 0 },
            path: function.path.clone(),
            source,
            mirrors,
            requirements,
            tuples,
        })))
    }
    fn field_member(&self, record: &str, field: &str, ty: &Type, tuple_names: &mut BTreeSet<String>) -> Result<Member, String> {
        self.reset();
        let owner = self.owned_name(record)?;
        let native = self.owned_rust_type(record);
        let name = mirror_field(field);
        let path = format!("{native}::{field}");
        let record = if self.context.classifier.mapping(record) == Some(Mapping::Shared) {
            SHARED_DEREF
        } else { "self.inner.as_ref().expect(\"owned Rust object already consumed\")" };
        let setup = format!("let field = &{record}.{};", raw(field));
        // Member and mirror tuple names end in Tuple. Keep getter tuples distinct, including
        // when two owner/field pairs or an existing public type would claim the same name.
        let stem = format!("{owner}{}Field", pascal(&name));
        let mut tuple = stem.clone();
        let mut suffix = 2;
        while tuple == self.service || tuple_names.contains(&tuple) || self.context.classifier.claims_type_name(&tuple) {
            tuple = format!("{stem}{suffix}");
            suffix += 1;
        }
        let doc = format!("The tuple in the field `{field}` of `{native}`.");
        let (returns, value) = self.with_field_tuple(tuple.clone(), doc, || self.payload_out(ty, "field"))?;
        let mut tuples = Vec::new();
        if let Some(definition) = self.field_tuples.borrow_mut().remove(&tuple) {
            tuple_names.insert(tuple.clone());
            tuples.push((tuple, definition));
        }
        let requirements = self.requirements.take();
        let source = wrapper(Place::Owned, &path, &name, &["&self".to_owned()], &returns, &[], &[setup], &value, &requirements);
        Ok(Member {
            place: Place::Owned, owned_type: Some((owner, native)), owned_inputs: BTreeMap::new(), requires_handle: false,
            name, rank: 0, path, source, mirrors: self.used.take(), requirements, tuples,
        })
    }

    fn uses_service_scopes(&self) -> bool {
        self.context.classifier.scopes.values().any(scoped::Method::uses_service_identity)
    }

    /// Already emitted service roots and reserved native names, including secondary wrappers.
    fn prior_service_names(&self, functions: &[Function], decisions: &[Decision]) -> Option<(BTreeSet<String>, BTreeSet<String>)> {
        let (items, _) = crate::manifest::items(functions, self.context.renderer, |f, kind| crate::facade_verdict(f, self.context, kind), decisions);
        let generated = crate::manifest::generated(decisions);
        let existing: Vec<_> = functions.iter().zip(&items).filter(|(_, i)| crate::generates(i, &generated)).map(|(f, _)| f).collect();
        let prior = settle(self, &existing).ok()?;
        let mut members: Vec<_> = prior.kept.values().collect();
        let available = members.iter().filter(|m| m.place == Place::Service).map(|m| m.path.clone()).collect();
        let additional = additional_members(self, &members).ok()?;
        members.extend(&additional);
        let readers = scoped::view_readers(self, &members).ok()?;
        members.extend(&readers);
        let others = self.alternate_members(&existing, &members).ok()?;
        members.extend(&others);
        Some((available, self.exported_member_names(&members).iter().map(|name| pascal(name)).collect()))
    }

    /// Secondary wrappers for a root with several callable native paths.
    fn alternate_members(&self, functions: &[&Function], prior: &[&Member]) -> Result<Vec<Member>, (String, String)> {
        let mut reserved = self.exported_member_names(prior);
        let mut members = Vec::new();
        let mut insert = |f: &Function, plan: Result<Planned, String>| -> Result<(), (String, String)> {
            if let Planned::Member(member) = plan.map_err(|why| (f.path.clone(), why))?
                && reserved.insert(if member.place == Place::Free { member.name.clone() } else {
                    format!("{}_{}", native_service_prefix(member.owned_type.as_ref().map_or(self.service.as_str(), |(n, _)| n.as_str())), member.name)
                }) {
                members.push(*member);
            }
            Ok(())
        };
        for f in functions {
            if let Some(scope) = self.context.classifier.scopes.get(&f.path) {
                for (factory, route) in scope.additional_factories(f) { insert(f, self.plan_member(factory, Some(route)))?; }
            }
            for visit in self.context.classifier.platform_visits.get(&f.path).into_iter().flatten().skip(1) {
                insert(f, self.visit_member(f, visit))?;
            }
            for route in self.context.classifier.terminal_factories.get(&f.path).into_iter().flatten().skip(1) {
                insert(f, self.terminal_member(f, route))?;
            }
        }
        Ok(members)
    }

    fn member(&self, declared: &Function) -> Result<Planned, String> {
        if let Some(reader) = self.context.classifier.observations.get(&declared.path) {
            return Ok(Planned::Member(Box::new(observed::member(declared, reader))));
        }
        if let Some((input, getter)) = self.context.classifier.builder_reads.get(&declared.path) {
            return self.plan_member(getter, Some(Continuation::BuilderRead { builder: declared, input }));
        }
        if let Some(dest) = self.context.classifier.from_factories.get(&declared.path) {
            return self.converted_factory_member(declared, dest);
        }
        if let Some(visit) = self.context.classifier.platform_visits.get(&declared.path).and_then(|visits| visits.first()) {
            return self.visit_member(declared, visit);
        }
        if let Some(route) = self.context.classifier.terminal_factories.get(&declared.path).and_then(|group| group.first()) {
            return self.terminal_member(declared, route);
        }
        if let Some(scope) = self.context.classifier.scopes.get(&declared.path) { return self.scoped_member(declared, scope); }
        let mut plan = self.plan_member(declared, None)?;
        if let Planned::Member(member) = &plan && member.name == "clone_shared"
            && member.owned_type.as_ref().is_some_and(|(_, rust_type)| self.shared_service(rust_type))
        {
            return Err("the shared service reserves this name for cloning a strong reference".to_owned());
        }
        if let Planned::Member(member) = &mut plan
            && member.owned_type.iter().map(|(name, _)| name).chain(member.owned_inputs.keys())
                .any(|name| self.context.classifier.is_inferred_service(name))
        {
            let generic_owner = declared.receiver == Receiver::None
                && declared.owner.as_deref().is_some_and(|owner| self.context.classifier.implementations().is_generic(owner));
            if generic_owner || declared.has_other_bounds || (!declared.generics.is_empty() && !declared.independent_inputs.contains(&true)) {
                return Err("cannot infer the call's generic or lifetime requirements from its inputs".to_owned());
            }
            // Previously generated symbols on the primary service or at module scope take precedence.
            if member.place != Place::Owned {
                member.rank = member.rank.max(7);
            }
        }
        if let Planned::Member(member) = &mut plan {
            if member.requirements.optional_owned_inputs != 0 {
                // Lowering a data receiver may prepend it to the parameter list.
                // Every optional service borrow must already be present in the declared signature.
                let declared_borrows = declared.params.iter().filter(|(_, ty)|
                    self.context.classifier.optional_owned_input(declared, ty).is_some()).count();
                if declared_borrows != member.requirements.optional_owned_inputs {
                    return Err("cannot prove the optional service borrow from its declared parameter".to_owned());
                }
                member.rank = member.rank.max(22);
            }
            if member.requirements.deref_input.is_some() {
                if self.context.classifier.owned_deref_input(declared).is_none() {
                    return Err("cannot prove the Deref borrow from the declared parameter".to_owned());
                }
                member.rank = member.rank.max(20);
            }
            if member.requirements.mutable_owned_input.is_some() {
                if self.context.classifier.mutable_owned_input(declared).is_none() {
                    return Err("cannot prove the exclusive borrow from the declared parameter".to_owned());
                }
                member.rank = member.rank.max(19);
            }
            let parsed = !member.requirements.parsed_inputs.is_empty();
            if (parsed || (declared.receiver == Receiver::Exclusive && member.requirements.cloned_result))
                && declared.params.iter().any(|(_, ty)| self.context.classifier.resolve_type(ty) != *ty) {
                return Err("cannot prove a call-scoped input through a specialized alias".to_owned());
            }
            if parsed {
                if !self.context.classifier.can_choose_local_input(declared) || !declared.generics.is_empty() {
                    return Err("the parsed value must be borrowed only for this call".to_owned());
                }
                member.rank = member.rank.max(18);
            }
            let conversion_rank = if !member.requirements.byte_destinations.is_empty() {
                let classifier = self.context.classifier;
                if !classifier.can_choose_local_input(declared)
                    || (!declared.generics.is_empty() && !declared.independent_inputs.contains(&true))
                    || declared.params.iter().any(|(_, ty)| classifier.resolve_type(ty) != *ty) {
                    return Err("cannot prove the byte conversion's native call from its declared inputs".to_owned());
                }
                if member.requirements.cloned_bytes { 15 } else { 13 }
            } else if member.requirements.cloned_result {
                if member.place == Place::Service { 14 } else { 12 }
            } else if !member.requirements.reader_inputs.is_empty() { 11 }
            else if !member.requirements.os_str_inputs.is_empty() { 10 }
            else if declared.has_borrowed_generic_input() { 9 }
            else { 0 };
            member.rank = member.rank.max(conversion_rank);
        }
        Ok(plan)
    }

    /// Reserve every callable factory name if at least one factory can create the first instance.
    fn factory_names(&self, functions: &[&Function], name: &str) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        let mut has_producer = false;
        for member in functions.iter().filter_map(|f| self.callable_member(f)) {
            if member.owned_type.as_ref().is_some_and(|(ty, _)| ty == name) {
                has_producer |= !member.owned_inputs.contains_key(name);
                names.insert(pascal(&member.name));
            }
        }
        if has_producer { names } else { BTreeSet::new() }
    }

    /// A method that both classification and lowering can expose with the current type mappings.
    fn callable_member(&self, function: &Function) -> Option<Box<Member>> {
        if self.context.classifier.classify(function).class == Class::Automatic
            && let Ok(Planned::Member(member)) = self.member(function) { Some(member) } else { None }
    }

    fn owned_identity_argument(&self, ty: &Type, value: &str) -> Result<String, String> {
        let Type::ResolvedPath(target) = ty else { return Err("identity argument needs a concrete target".into()) };
        let target = self.context.classifier.implementations().concrete_public_path(&self.context.renderer.path(target))
            .ok_or("identity target has no public Rust path")?;
        Ok(format!("std::convert::identity::<{}>({value})", rust_path(&target)))
    }

    fn converted_factory_member(&self, f: &Function, destination: &str) -> Result<Planned, String> {
        self.reset();
        let mut params = Vec::new();
        let mut setup = Vec::new();
        let mut args = Vec::new();
        let mut consuming = Vec::new();
        for (i, (param, ty)) in f.params.iter().enumerate() {
            let name = parameter_name(param, i);
            let identity = f.owned_identity.as_ref().filter(|(index, _)| *index == i);
            let ty = identity.map_or(ty, |(_, target)| target);
            let input = self.input(f, ty)?;
            let mut value = argument(&name, &input.conv, "self", "", &mut setup);
            match &input.conv {
                Conv::OwnedMove if consuming.is_empty() && identity.is_none() => {
                    // The by-value input transfers on entry, even if another input fails to convert.
                    consuming.push(name.clone());
                    let local = fresh_parameter(f, "moved_".into(), &[]);
                    setup.insert(0, format!("let {local} = {value};"));
                    value = local;
                }
                Conv::Same | Conv::Text | Conv::Path { borrowed: false } | Conv::Custom { borrowed: false, .. }
                | Conv::Mirror { borrowed: false, .. } => {}
                _ => return Err("factory argument needs an owned native input".into()),
            }
            if identity.is_some() {
                value = self.owned_identity_argument(ty, &value)?;
            }
            params.push(format!("{name}: {}", input.ffi));
            args.push(value);
        }
        let owner = f.owner_public.as_deref().map(|p| format!("{}_", snake(last_segment(p)))).unwrap_or_default();
        let name = format!("{owner}{}_into_{}", snake(&f.name), snake(last_segment(destination)));
        let factory = rust_path(item_path(&f.path));
        let call = format!("{factory}({}).map(<{} as std::convert::From<_>>::from)", args.join(", "), rust_path(destination));
        let result = FactoryResult { fallible: true, optional: false, cloned: false };
        let (returns, value) = result.wrap(&call, &format!("runtime::{}::from", self.service), self.scope_identity_field(Place::Service));
        let requirements = self.requirements.take();
        let source = wrapper(Place::Service, &f.path, &name, &params, returns, &consuming, &setup, &value, &requirements);
        Ok(Planned::Member(Box::new(Member { place: Place::Service, name, rank: 29, path: f.path.clone(), source, owned_type: None,
            owned_inputs: self.used_owned.take(), requires_handle: false, mirrors: self.used.take(), requirements, tuples: self.tuples.take() })))
    }

    fn visit_member(&self, declared: &Function, visit: &crate::classify::Visit) -> Result<Planned, String> {
        match visit {
            crate::classify::Visit::Listing(listing) => self.platform_visit_member(declared, listing),
            crate::classify::Visit::Recorded { factory, recorder } => self.plan_member(factory, Some(Continuation::Recorded { method: declared, recorder })),
            crate::classify::Visit::Projected { traversal, projection, payload, factory } => self.plan_member(factory.as_deref().unwrap_or(declared),
                Some(Continuation::Visit { method: traversal, projection: Some(projection), payload, builder: factory.as_ref().map(|_| declared), keys: None, predicate: None })),
            crate::classify::Visit::Reader { method, payload } => self.plan_member(declared, Some(Continuation::Visit { method, projection: None, payload, builder: None, keys: None, predicate: None })),
            crate::classify::Visit::Keys { factory, builder, traversal, item, shape } => self.plan_member(factory,
                Some(Continuation::Visit { method: traversal, projection: Some(&declared.name), payload: item,
                    builder: builder.as_deref(), keys: Some((*shape, declared)), predicate: None })),
            crate::classify::Visit::Predicate { factory, builder, input, getter, item, shape } => self.plan_member(factory,
                Some(Continuation::Visit { method: &declared.name, projection: Some(&getter.name), payload: item, builder: builder.as_deref(),
                    keys: shape.map(|s| (s, getter.as_ref())), predicate: Some((declared, input)) })),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn plan_member(&self, declared: &Function, continuation: Option<Continuation<'_>>) -> Result<Planned, String> {
        let keys = match continuation { Some(Continuation::Visit { keys, .. }) => keys, _ => None };
        let predicate = match continuation { Some(Continuation::Visit { predicate, .. }) => predicate, _ => None };
        let reader = match continuation { Some(Continuation::Visit { method, projection, payload, .. }) => Some((method, projection, payload)), _ => None };
        let builder = match continuation { Some(Continuation::Visit { builder, .. }) => builder, _ => None };
        let mutable_end = match continuation { Some(Continuation::MutableTerminal { view, edit, end }) => Some((view, edit, end)), _ => None };
        let builder_callback = match continuation { Some(Continuation::BuilderCallback(setter)) => Some(setter), _ => None };
        let summary = match continuation { Some(Continuation::Summary { configure, end }) => Some((configure, end)), _ => None };
        let configured = match continuation { Some(Continuation::Configured { builder, group }) => Some((builder, group)), _ => None };
        let terminal = match continuation { Some(Continuation::Terminal(method)) => Some(method), _ => None };
        let query = terminal.is_some_and(|end| end.receiver != Receiver::Value);
        let builder_read = match continuation { Some(Continuation::BuilderRead { builder, input }) => Some((builder, input)), _ => None };
        let recorded = match continuation { Some(Continuation::Recorded { method, recorder }) => Some((method, recorder)), _ => None };
        let function = &self.context.classifier.transparent(declared);
        self.reset();
        if let Some(path) = [&function.owner, &function.owner_public].into_iter().flatten().find(|path| {
            self.mapping(path) == Some(Mapping::Owned) || (function.deref_owner.is_some() && self.mapping(path) == Some(Mapping::Shared))
        }) {
            if let Some(target) = self.context.classifier.transfer_target(declared) {
                let destination = (self.owned_name(&target)?, self.owned_rust_type(&target));
                return self.owned_conversion(function, path, FactoryResult { fallible: false, optional: false, cloned: false }, Some(destination));
            }
            let inferred = self.context.classifier.inferred_service_path(path).is_some();
            let self_result = function.output.as_ref().and_then(|ty| factory_target(ty, Some(path), declared, self.context.classifier, self.context.renderer))
                .filter(|(target, _)| target == path).map(|(_, result)| result);
            // An unrelated associated function keeps its ordinary free-function lowering.
            if !inferred || function.receiver != Receiver::None || self_result.is_some() {
                return self.owned_member(function, path, self_result, false);
            }
        }
        let owner = self.handle_owner(function);
        if let Some(owner) = owner
            && (function.receiver == Receiver::Shared || (function.receiver == Receiver::Exclusive && function.scoped_receiver && last_segment(owner) == self.service))
            && let Some((name, rust_type, result)) = function.output.as_ref().and_then(|output| self.owned_result(declared, output))
        {
            return self.owned_factory_from_handle(function, owner, name, rust_type, result);
        }
        // A receiverless function on a keyed type needs no key for its owner.
        let keyed_owner = self.keyed_owner(function).filter(|_| function.receiver != Receiver::None);
        let factory_handle = self.context.classifier.scoped_factory_handle(declared);
        let mirror_member = self.context.classifier.mirror_owner(declared).is_some() || factory_handle.is_some();
        let mirror_receiver = mirror_member && declared.receiver != Receiver::None;
        let terminal_move = self.context.classifier.consuming_unit_owner(declared).is_some();
        let rank = match (owner, &keyed_owner) {
            // New by-value methods rank after existing shared methods and record factories.
            _ if mirror_receiver && declared.receiver == Receiver::Value => 6,
            _ if mirror_receiver => 5,
            _ if mirror_member => 4,
            (_, Some(_)) => 3,
            (None, None) => 0,
            (Some(owner), None) if last_segment(owner) == self.service => 1,
            (Some(_), None) => 2,
        };
        let constructor = function.output.as_ref().and_then(|output| self.handle_result(declared, output));
        let owned_constructor = (function.receiver == Receiver::None || self.context.classifier.rebuilt_factory_receiver(declared))
            .then(|| function.output.as_ref().and_then(|output| self.owned_result(declared, output)))
            .flatten();
        let rebuilt_factory = function.receiver == Receiver::Shared && owned_constructor.is_some();
        // `&mut self` on the service's own type runs in the runtime's `update`, which keeps the change.
        let persistent = rank == 1 && function.receiver == Receiver::Exclusive;
        // `&mut self` on a keyed type reaches the emitter only when decided `rebuilt`.
        let method = function.receiver == Receiver::Shared || persistent || (keyed_owner.is_some() && matches!(function.receiver, Receiver::Value | Receiver::Exclusive));
        let secondary_factory = method && rank == 2 && constructor.is_some();
        if secondary_factory && !function.output.as_ref().is_some_and(|ty| self.can_move_secondary_result(declared, ty)) {
            return Err("cannot prove a call-scoped conversion into an owned runtime handle".to_owned());
        }
        if persistent && constructor.is_some() {
            return Err("a `&mut self` method returning a handle".to_owned());
        }
        if !method && function.receiver != Receiver::None {
            return Err(format!("receiver {:?}", function.receiver));
        }
        let accessor = owner.map(|owner| snake(last_segment(owner)));
        let handle_parameter = fresh_parameter(function, if rebuilt_factory { "source_".to_owned() } else { snake(&self.service) }, &[]);
        // Keyed values are rebuilt from the handle the service holds: `self` in methods, the
        // `&Self` parameter in constructors.
        let service = if constructor.is_some() || rebuilt_factory { handle_parameter.as_str() } else { "self" };
        // Keep local handle bindings distinct from the public parameters, even across several keys.
        let visit = self.context.classifier.visitor_item(declared);
        let byte_item = self.context.classifier.byte_iterator_item(declared);
        let visiting = visit.is_some() || byte_item.is_some() || reader.is_some();
        let projected = matches!(reader, Some((_, Some(_), _)));
        let callback_param = if projected { fresh_parameter(function, "visitor".to_owned(), &[]) } else { "visitor".to_owned() };
        let mut holder_prefix = String::new();
        while self.context.classifier.handles().any(|handle| {
            let binding = format!("{holder_prefix}{}", snake(last_segment(handle)));
            (visiting && binding == callback_param) || function.params.iter().enumerate().any(|(i, (name, _))| parameter_name(name, i) == binding)
        }) {
            holder_prefix.push_str("holder_");
        }
        let mut declarations = Vec::new();
        let mut consuming = Vec::new();
        let mut setup = Vec::new();
        let mut arguments = Vec::new();
        let mut takes_keyed = false;
        let mut record_fields = Vec::<String>::new();
        let mut uses_record_input = false;
        let mut enum_query = None;
        for (index, (param, ty)) in function.params.iter().enumerate() {
            if let Some((bound, handle)) = &factory_handle && *bound == index {
                arguments.push(format!("&self.inner.{}()", snake(last_segment(handle))));
                continue;
            }
            let name = parameter_name(param, index);
            if let Some(setter) = builder_callback && index + 1 == function.params.len() {
                arguments.push(self.builder_callback_argument(declared, setter, &name, &mut declarations, &mut setup)?);
                continue;
            }
            if builder_callback.is_some() && !self.context.classifier.callback_value(ty) {
                return Err("the callback factory requires independent data arguments".into());
            }
            if declared.receiver == Receiver::None && self.context.classifier.can_choose_local_input(declared)
                && declared.params.get(index).is_some_and(|(_, original)| original == ty) {
                if let Some((path, def, service)) = self.context.classifier.service_record(ty) {
                    let service_name = self.owned_name(&service)?;
                    self.used_owned.borrow_mut().insert(service_name.clone(), self.owned_rust_type(&service));
                    let mut fields = Vec::new();
                    for (field, _) in &def.fields {
                        let reserved: Vec<_> = record_fields.iter().map(String::as_str).chain([handle_parameter.as_str()]).collect();
                        let arg = fresh_parameter(function, format!("{name}_{}", mirror_field(field)), &reserved);
                        declarations.push(format!("{arg}: &mut {service_name}"));
                        consuming.push(arg.clone());
                        fields.push(format!("{}: {arg}.inner.take().expect(\"owned Rust object already consumed\")", raw(field)));
                        record_fields.push(arg);
                    }
                    arguments.push(format!("{} {{ {} }}", rust_path(&path), fields.join(", ")));
                    uses_record_input = true;
                    continue;
                }
                if let Some((canonical, def)) = self.context.classifier.path_record(ty) {
                    let (mirror, value) = self.path_record_argument(&canonical, def, &name)?;
                    declarations.push(format!("{name}: {mirror}"));
                    arguments.push(value);
                    uses_record_input = true;
                    continue;
                }
            }
            let native_receiver = || if index == 0 && declared.receiver == Receiver::Value { name.clone() } else { format!("&{name}") };
            if mirror_receiver && index == 0 {
                enum_query = self.scoped_enum_receiver(declared, &name, &mut declarations, &mut setup)?;
                if enum_query.is_some() { arguments.push(native_receiver()); continue; }
            }
            let input = self.parameter(function, index, &name, ty).map_err(|why| format!("parameter `{name}`: {why}"))?;
            if (mutable_end.is_some() || summary.is_some()) && !(terminal::factory_argument(&input.conv) && scoped::call_input(&declared.params[index].1) && scoped::call_input(ty)) {
                return Err("a mutable platform factory requires owned arguments".into());
            }
            if query && !(terminal::query_argument(&input.conv) && scoped::call_input_with(&declared.params[index].1, &declared.local_lifetimes)
                && scoped::call_input_with(ty, &declared.local_lifetimes)) {
                return Err("a scoped query factory requires call-local data arguments".into());
            }
            if projected && !owned_walk_sequence(&input.conv) {
                return Err("a traversal requires owned iterator inputs before the first callback".to_owned());
            }
            if mirror_receiver && let Conv::Mirror { function: rebuild, borrowed: true, fallible } = &input.conv {
                // Keep the receiver and any other shared mirror inputs usable by the caller after this call.
                declarations.push(format!("{name}: &{}", input.ffi));
                setup.push(format!("let {name} = {rebuild}({name}){};", if *fallible { "?" } else { "" }));
                arguments.push(native_receiver());
                continue;
            }
            if is_keyed(&input.conv) {
                takes_keyed = true;
                if !method {
                    // Alias expansion can erase a lifetime specialization from the declared input.
                    let original = declared.params.iter().find(|(name, _)| name == param).map(|(_, ty)| ty);
                    if original != Some(ty) || !call_scoped_key(ty, &input.conv) {
                        return Err(format!("parameter `{name}`: cannot prove the keyed value can be rebuilt for this call"));
                    }
                }
            }
            if matches!(&input.conv, Conv::OwnedMove) {
                consuming.push(name.clone());
            }
            declarations.push(format!("{name}: {}", input.ffi));
            arguments.push(argument(&name, &input.conv, service, &holder_prefix, &mut setup));
        }
        if takes_keyed && (constructor.is_some() || owned_constructor.is_some()) {
            return Ok(Planned::Dropped("takes a keyed handle and constructs a service".to_owned()));
        }
        if takes_keyed && !method && (declared.has_other_bounds || (!declared.generics.is_empty() && !declared.independent_inputs.contains(&true))) {
            return Err("cannot infer the function's generic or lifetime requirements from its inputs".to_owned());
        }
        if takes_keyed && persistent {
            return Err("takes a keyed handle, rebuilt from the handle `&mut self` changes".to_owned());
        }
        let mut member_name = keyed_owner.as_ref().map_or_else(|| function.name.clone(), |(path, _)| {
            let prefix = self.keyed_prefix(path);
            if let Some((builder, _)) = builder_read {
                format!("{prefix}_{}_then_{}", builder.name.trim_start_matches("r#"), function.name.trim_start_matches("r#"))
            } else { format!("{prefix}_{}", function.name) }
        });
        if let Some(Some(setter)) = builder_callback {
            member_name.push_str("_with_");
            member_name.push_str(setter.name.trim_start_matches("r#"));
        }
        let call = if let Some((path, keyed)) = &keyed_owner {
            let accessor = snake(last_segment(&keyed.handle));
            let prefix = self.keyed_prefix(path);
            let name = if keyed.key.is_some() { format!("{prefix}_key") } else { raw(&prefix) };
            let holder_name = format!("{holder_prefix}{accessor}");
            let mut reserved = vec![service, holder_name.as_str()];
            if visiting { reserved.push(&callback_param); }
            let parameter = fresh_parameter(function, name, &reserved);
            let key = if keyed.key.is_some() {
                let key = self.key_input(keyed).map_err(|why| format!("receiver: {why}"))?;
                declarations.insert(0, format!("{parameter}: {}", key.ffi));
                Some(Box::new(key.conv))
            } else {
                None
            };
            if rebuilt_factory {
                declarations.insert(0, format!("{service}: &{}", self.service));
            } else if constructor.is_some() {
                declarations.insert(0, format!("{handle_parameter}: &Self"));
            }
            let mutable = function.receiver == Receiver::Exclusive;
            let conv = Conv::Keyed { keyed: Box::new(keyed.clone()), key, accessor, borrowed: false, mutable };
            let mut receiver = argument(&parameter, &conv, service, &holder_prefix, &mut setup);
            if let Some((builder, target)) = builder_read {
                let name = fresh_parameter(function, parameter_name(&builder.params[0].0, 0), &[&parameter, &holder_name]);
                let input = self.input(builder, target)?;
                declarations.insert(1, format!("{name}: {}", input.ffi));
                let mut value = argument(&name, &input.conv, service, &holder_prefix, &mut setup);
                if builder.owned_identity.is_some() { value = self.owned_identity_argument(target, &value)?; }
                let local = fresh_parameter(function, "configured_".into(), &[&parameter, &holder_name, &name]);
                setup.push(format!("let {local} = {receiver}.{}({value}).map_err(runtime::error)?;", raw(&builder.name)));
                receiver = local;
            }
            format!("{receiver}.{}({})", raw(&function.name), arguments.join(", "))
        } else {
            match (method, &accessor) {
            (true, Some(accessor)) if persistent => format!("{accessor}.{}({})", function.name, arguments.join(", ")),
            (true, Some(accessor)) if constructor.is_some() => {
                declarations.insert(0, format!("{handle_parameter}: &Self"));
                format!("{handle_parameter}.inner.{accessor}().{}({})", raw(&function.name), arguments.join(", "))
            }
            (true, Some(accessor)) => {
                let binding = format!("{holder_prefix}{accessor}");
                let holder = format!("let {binding} = &self.inner.{accessor}();");
                if (mutable_end.is_some() || summary.is_some() || query) && !setup.contains(&holder) { setup.push(holder.clone()); }
                let receiver = if setup.contains(&holder) { binding } else { format!("self.inner.{accessor}()") };
                format!("{receiver}.{}({})", function.name, arguments.join(", "))
            }
            (true, None) => return Err("a method of a type that is not a handle".to_owned()),
            (false, _) => format!("{}({})", rust_path(item_path(&function.path)), arguments.join(", ")),
            }
        };
        let (place, name, receiver, returns, value) = if let Some(result) = constructor {
            let member_name = if uses_record_input && rank == 2 {
                format!("{}_{}", snake(last_segment(owner.expect("a secondary constructor has an owner"))), member_name)
            } else { member_name };
            let name = if secondary_factory || result.optional || result.cloned { factory_name(member_name, &self.service) } else { member_name };
            if let Some((builder, group)) = configured {
                let public = builder.owner_public.as_deref().ok_or("configured handle has no public type")?;
                let callback = fresh_parameter(function, "callback".into(), &declarations.iter().filter_map(|d| d.split_once(':').map(|(n, _)| n)).collect::<Vec<_>>());
                for decl in &mut declarations {
                    if let Some(param) = decl.strip_suffix(": &Self") { *decl = format!("{param}: &{}", self.service); }
                }
                declarations.push(format!("{callback}: {}Callback", scoped::scope_name(group)));
                let value = if result.fallible { format!("{call}.map_err(runtime::error)?") } else { call };
                let method = raw(&builder.name);
                let run = |v: &str| format!("scoped_{group}::run(&mut {v}.{method}(), {callback})?");
                let (returns, value) = if result.optional {
                    ("bool", format!("match {value} {{ Some(value) => {{ {}; true }}, None => false }}", run("value")))
                } else { ("()", run(&value)) };
                self.requirements.borrow_mut().scope = Some(scoped::Part::Configured {
                    group: group.into(), native: rust_path(public), factory: declared.path.clone(), optional: result.optional,
                });
                let name = format!("{}_{}_{}_scoped", native_service_prefix(&self.service), name.trim_end_matches('_'), builder.name.trim_start_matches("r#"));
                (Place::Free, name, "", returns.into(), value)
            } else {
                self.requirements.borrow_mut().cloned_result = result.cloned;
                let (returns, holder) = result.wrap(&call, &format!("runtime::{}::from", self.service), self.scope_identity_field(Place::Service));
                (Place::Service, escaped(&name), "", returns.to_owned(), holder)
            }
        } else if let Some((destination, _, result)) = &owned_constructor {
            self.requirements.borrow_mut().cloned_result = result.cloned;
            let (returns, holder) = result.wrap(&call, "Some", "");
            let member = if rebuilt_factory { member_name } else { free_name(&function.path, mirror_member) };
            let name = factory_name(member, destination);
            (Place::Owned, escaped(&name), "", returns.to_owned(), holder)
        } else {
            let unit = Type::Tuple(Vec::new());
            let base = if method { member_name } else { free_name(&function.path, mirror_member || terminal_move) };
            let name = if let Some((method, projection, _)) = reader {
                let mut name = format!("visit_{base}");
                if let Some(builder) = builder { name.push('_'); name.push_str(builder.name.trim_start_matches("r#")); }
                name.push('_'); name.push_str(method.trim_start_matches("r#"));
                if let Some(projection) = projection {
                    name.push('_');
                    if matches!(keys, Some((WalkKeys::Collect, _))) { name.push_str("collect_"); }
                    name.push_str(projection.trim_start_matches("r#"));
                }
                name
            }
                else if let Some((method, recorder)) = recorded {
                    format!("{}_{}_with_{}", base.trim_start_matches("r#"), method.name.trim_start_matches("r#"), snake(last_segment(&recorder.public)))
                }
                else if let Some((configure, end)) = summary {
                    let base = base.trim_start_matches("r#");
                    let end = end.name.trim_start_matches("r#");
                    configure.map_or_else(|| format!("{base}_{end}"), |(method, setter)| format!("{base}_{}_{}_then_{end}",
                        method.name.trim_start_matches("r#"), setter.name.trim_start_matches("r#")))
                }
                else if let Some((view, edit, end)) = mutable_end {
                    let mut base = base.trim_start_matches("r#").to_owned();
                    if let Some(view) = view { base.push('_'); base.push_str(view.name.trim_start_matches("r#")); }
                    let end = end.name.trim_start_matches("r#");
                    edit.map_or_else(|| format!("{base}_{end}"), |step| format!("{base}_{}_then_{end}", step.name.trim_start_matches("r#")))
                }
                else if let Some(end) = terminal { format!("{}_{}", base.trim_start_matches("r#"), end.name.trim_start_matches("r#")) }
                else if visiting { format!("visit_{base}") } else { escaped(&base) };
            *self.current.borrow_mut() = (base, item_path(&function.path).to_owned());
            let (returns, value) = if let Some((method, projection, token)) = reader {
                let (traversal, payload) = if let Some(projection) = projection {
                    // Keep even a temporary keyed receiver alive for the entire expression.
                    let call = if let Some(builder) = builder {
                        format!("{call}{}", self.walk_builder_suffix(function, builder, &callback_param, &holder_prefix, &mut declarations, &mut setup)?)
                    } else { call };
                    let filter = if let Some((traversal, input)) = predicate {
                        self.walk_predicate(function, traversal, input, &callback_param, &mut declarations)?
                    } else { String::new() };
                    (format!("{call}.{}({filter}).map_err(runtime::error)?", raw(method)), format!("token.{}()", raw(projection)))
                } else {
                    setup.push(format!("let mut platform = {call};"));
                    (format!("platform.{}().map_err(runtime::error)?", raw(method)), "token".to_owned())
                };
                let (callback, returns, value) = if let Some((shape, getter)) = keys {
                    self.walk_key_output(getter, shape, token, &payload, &traversal, &callback_param)?
                } else { self.visitor_output(function, token, &payload, projection.is_none(), &traversal, &callback_param)? };
                declarations.push(format!("{callback_param}: {callback}"));
                (returns, value)
            } else if let Some((method, recorder)) = recorded {
                setup.push(format!("let mut recorder_ = <{} as std::default::Default>::default();", rust_path(&recorder.public)));
                setup.push(format!("{call}.{}(&mut recorder_).map_err(runtime::error)?;", raw(&method.name)));
                self.payload_out(&recorder.vector, &format!("recorder_.{}", raw(&recorder.field)))?
            } else if let Some((configure, end)) = summary {
                self.summary_output(function, configure, end, &call, &holder_prefix, &mut declarations, &mut setup)?
            } else if let Some(stages) = mutable_end {
                self.mutable_terminal_output(function, stages, &call, &holder_prefix, &mut declarations, &mut setup)?
            } else if let Some(end) = terminal {
                self.terminal_output(function, end, &call, &holder_prefix, &mut declarations, &mut setup)?
            } else if let Some((token, optional)) = visit {
                let (callback, returns, value) = self.visitor_output(function, token, "token", optional, &call, "visitor")?;
                declarations.push(format!("visitor: {callback}"));
                (returns, value)
            } else if let Some(item) = byte_item {
                self.byte_visitor_output(function, item, &call, &mut declarations)?
            } else { self.output(function, function.output.as_ref().unwrap_or(&unit), &call)? };
            if persistent {
                let accessor = accessor.as_deref().unwrap_or_default();
                (Place::Service, name, "&mut self", returns, format!("self.inner.update(|{accessor}| Ok({value}))?"))
            } else if method || takes_keyed || factory_handle.is_some() {
                (Place::Service, name, "&self", returns, value)
            } else {
                (Place::Free, name, "", returns, value)
            }
        };
        let mut parameters = declarations;
        if !receiver.is_empty() {
            parameters.insert(0, receiver.to_owned());
        }
        let path = &predicate.map(|(traversal, _)| traversal).or_else(|| builder_callback.flatten()).or_else(|| summary.map(|(configure, end)| configure.map_or(end, |(method, _)| method))).or_else(|| mutable_end.map(|(_, edit, end)| edit.unwrap_or(end))).or_else(|| keys.map(|(_, getter)| getter)).or(builder).or(terminal).or_else(|| configured.map(|(b, _)| b)).or_else(|| recorded.map(|(method, _)| method)).or_else(|| builder_read.map(|(method, _)| method)).unwrap_or(function).path;
        let value = if let Some((call, _)) = &enum_query { format!("{call} Ok({value}))?") } else { value };
        let mut source = wrapper(place, path, &name, &parameters, &returns, &consuming, &setup, &value, &self.requirements.borrow());
        if predicate.is_some() {
            source.insert_str(0, "    /// The predicate receives an owned value. Its return value is passed to the native traversal.\n");
        }
        if let Some(setter) = builder_callback {
            let adjustment = setter.map_or_else(|| "the unchanged builder".to_owned(), |f| format!("the return value of `{}`", f.path));
            source.insert_str(0, &format!("    /// Supplies {adjustment} whenever `{}` invokes its callback.\n", declared.path));
        }
        if let Some((shape, _)) = keys {
            let keys = if shape == WalkKeys::Collect { "the ordered list of keys" }
                else if reader.is_some_and(|(_, _, ty)| self.context.classifier.walk_scalar(ty)) { "the scalar result" } else { "an owned key" };
            let failure = if shape == WalkKeys::Fallible { " A getter error ends the call." } else { "" };
            source.insert_str(0, &format!("    /// Visits {keys} for each item from `{}`. Iterator errors reach the callback.{failure} Returning false stops the walk.\n", function.path));
        }
        if builder_read.is_some() {
            source.insert_str(0, &format!("    /// Reads `{}` on the builder result before dropping it.\n", declared.path));
        }
        if let Some((_, recorder)) = recorded {
            source.insert_str(0, &format!("    /// Returns `{}::{}` after a successful traversal with its default recorder.\n", recorder.public, recorder.field));
        }
        if let Some((Some((_, setter)), end)) = summary {
            source.insert_str(0, &format!("    /// Applies `{}` inside the options callback and reads `{}` on its returned receiver.\n", setter.path, end.path));
        }
        if let Some((Some(view), _, _)) = mutable_end {
            source.insert_str(0, &format!("    /// Operates on the view returned by `{}` inside this call.\n", view.path));
        }
        if let Some((_, Some(_), end)) = mutable_end {
            let result = if end.receiver == Receiver::Shared { "copies its result" } else { "returns its key" };
            source.insert_str(0, &format!("    /// Calls `{}` on the mutable reference returned by the edit and {result}.\n", end.path));
        }
        if query {
            source.insert_str(0, &format!("    /// Creates a fresh receiver with `{}` for this query.\n", function.path));
        } else if terminal.is_some() {
            source.insert_str(0, &format!("    /// Consumes the present value returned by `{}` in the same call.\n", function.path));
        }
        let (mirrors, requirements, tuples) = (self.used.take(), self.requirements.take(), self.tuples.take());
        // A newly service-bound function yields its name to any pre-existing service member.
        let rank = if configured.is_some() { 38 } else if enum_query.is_some() { 37 } else if query { 36 } else if builder_callback.is_some() { 35 } else if summary.is_some() { 34 } else if mutable_end.is_some() { 33 } else if keys.is_some() { 32 } else if builder_read.is_some() { 31 } else if recorded.is_some() { 30 } else if terminal.is_some() { 28 } else if visiting { 25 } else if factory_handle.is_some() || terminal_move { 24 } else if uses_record_input { 23 } else if secondary_factory { 16 }
            else if constructor.is_some_and(|result| result.optional) { 8 }
            else if rebuilt_factory { 7 }
            else if takes_keyed && !method { 6 }
            else { rank };
        let requires_handle = rebuilt_factory || (configured.is_some() && method) || enum_query.as_ref().is_some_and(|(_, docs)| !docs.is_empty());
        if let Some((_, docs)) = enum_query { source.insert_str(0, &docs); }
        Ok(Planned::Member(Box::new(Member { place, owned_type: owned_constructor.map(|(name, rust_type, _)| (name, rust_type)), owned_inputs: self.used_owned.take(), requires_handle, name, rank, path: path.clone(), source, mirrors, requirements, tuples })))
    }

    fn walk_predicate(&self, factory: &Function, traversal: &Function, input: &Type, visitor: &str, declarations: &mut Vec<String>) -> Result<String, String> {
        let (carrier, converted) = self.output(traversal, input, "value_")?;
        // A native predicate has no error return for a fallible conversion or a manifest key expression using `?`.
        if !(PRIMITIVES.contains(&carrier.as_str()) || matches!(carrier.as_str(), "ffi::String" | "ffi::Vec<u8>")) || converted.contains('?') {
            return Err("a walk predicate requires an infallible owned value".into());
        }
        let label: String = carrier.trim_start_matches("ffi::").split(|c: char| !c.is_ascii_alphanumeric()).map(pascal).collect();
        let stem = format!("Walk{label}Predicate");
        let mut callback = stem.clone();
        let mut suffix = 2;
        while callback == self.service || self.context.classifier.claims_type_name(&callback) {
            callback = format!("{stem}{suffix}");
            suffix += 1;
        }
        let reserved: Vec<_> = declarations.iter().filter_map(|d| d.split_once(':').map(|(n, _)| n)).chain([visitor]).collect();
        let name = fresh_parameter(factory, "predicate".to_owned(), &reserved);
        declarations.push(format!("{name}: {callback}"));
        self.requirements.borrow_mut().predicate = Some((callback, carrier));
        Ok(format!("|value_| bool::from({name}.call({converted}))"))
    }

    fn walk_builder_suffix(&self, factory: &Function, builder: &Function, callback: &str, holder_prefix: &str,
        declarations: &mut Vec<String>, setup: &mut Vec<String>) -> Result<String, String> {
        let builder = self.context.classifier.transparent(builder);
        let mut args = Vec::new();
        for (i, (param, ty)) in builder.params.iter().enumerate() {
            let holders: Vec<_> = self.context.classifier.handles().map(|h| format!("{holder_prefix}{}", snake(last_segment(h)))).collect();
            let reserved: Vec<_> = declarations.iter().filter_map(|d| d.split_once(':').map(|(n, _)| n))
                .chain(holders.iter().map(String::as_str)).chain([callback]).collect();
            let name = fresh_parameter(factory, parameter_name(param, i), &reserved);
            let input = self.input(&builder, ty)?;
            match &input.conv {
                Conv::Same | Conv::Mirror { borrowed: false, .. } => {}
                Conv::Option(item) if matches!(**item, Conv::Same) => {}
                conv if owned_walk_sequence(conv) => {}
                _ => return Err("a walk builder requires owned arguments before the first callback".to_owned()),
            }
            declarations.push(format!("{name}: {}", input.ffi));
            args.push(argument(&name, &input.conv, "self", holder_prefix, setup));
        }
        Ok(format!(".{}({})", raw(&builder.name), args.join(", ")))
    }

    fn parameter(&self, function: &Function, index: usize, name: &str, ty: &Type) -> Result<Input, String> {
        if let Some(path) = self.context.classifier.optional_owned_input(function, ty) {
            let service = self.owned_name(&path)?;
            self.used_owned.borrow_mut().insert(service.clone(), self.owned_rust_type(&path));
            self.requirements.borrow_mut().optional_owned_inputs += 1;
            return Ok(Input::new(&format!("Option<&{service}>"), Conv::OptionalOwnedBorrow));
        }
        if let Some(path) = self.context.classifier.owned_deref_input(function) {
            let service = self.owned_name(path)?;
            self.used_owned.borrow_mut().insert(service.clone(), self.owned_rust_type(path));
            self.requirements.borrow_mut().deref_input = Some(name.to_owned());
            return Ok(Input::new(&format!("&{service}"), Conv::OwnedDeref));
        }
        if let Some(path) = self.context.classifier.mutable_owned_input(function) {
            let service = self.owned_name(&path)?;
            self.used_owned.borrow_mut().insert(service.clone(), self.owned_rust_type(&path));
            self.requirements.borrow_mut().mutable_owned_input = Some(name.to_owned());
            return Ok(Input::new(&format!("&mut {service}"), Conv::OwnedMut));
        }
        if self.context.classifier.slice_reader(ty, function, function.independent_inputs.get(index) == Some(&true)) {
            self.requirements.borrow_mut().reader_inputs.push(name.to_owned());
            return Ok(Input::new("ffi::Slice<u8>", Conv::Bytes));
        }
        if let Some((target, source)) = self.context.classifier.byte_parser(ty, function) {
            self.requirements.borrow_mut().parsed_inputs.push((name.to_owned(), target.clone()));
            return Ok(Input::new("ffi::Slice<u8>", Conv::ParsedBytes { target: rust_path(&target), source: rust_path(&source) }));
        }
        if self.context.classifier.is_os_str_borrow(ty) {
            if !self.context.classifier.can_borrow_os_str(ty, function) {
                return Err("the OS string requires a longer borrow".to_owned());
            }
            self.requirements.borrow_mut().os_str_inputs.push(name.to_owned());
            return Ok(Input::new("ffi::Slice<u8>", Conv::OsStr));
        }
        self.input(function, ty)
    }

    fn input(&self, function: &Function, ty: &Type) -> Result<Input, String> {
        match ty {
            Type::ImplTrait(bounds) => self.converted(function, bounds),
            Type::Generic(name) if name != "Self" => self.converted(function, function.generics.get(name).map_or(&[][..], Vec::as_slice)),
            Type::Generic(_) => self.owner_input(function, false),
            Type::Primitive(name) if name == "char" => Ok(Input::new("u32", Conv::Char)),
            Type::Primitive(name) if PRIMITIVES.contains(&name.as_str()) => Ok(Input::new(name, Conv::Same)),
            Type::BorrowedRef { is_mutable: false, type_, .. } => self.borrowed_input(function, type_),
            Type::ResolvedPath(path) => {
                if let Some(carrier) = self.range_carrier(path) {
                    return Ok(Input::new(&carrier, Conv::Range { borrowed: false }));
                }
                let canonical = self.context.renderer.path(path);
                match (canonical.as_str(), type_args(path).as_slice()) {
                    ("core::option::Option", [inner]) => {
                        let inner = self.input(function, inner)?;
                        let simple = matches!(
                            inner.conv,
                            Conv::Same
                                | Conv::Char
                                | Conv::Ref
                                | Conv::Str
                                | Conv::Text
                                | Conv::Bytes
                                | Conv::BytesInto
                                | Conv::BytesOwned
                                | Conv::Path { .. }
                                | Conv::Custom { .. }
                                | Conv::BytesFrom { .. }
                                | Conv::Parse { .. }
                                | Conv::Mirror { borrowed: false, .. }
                                | Conv::Range { borrowed: false }
                        );
                        if !simple {
                            return Err(format!("an optional {}", self.rendered(ty)));
                        }
                        Ok(Input { ffi: format!("ffi::Option<{}>", inner.ffi), conv: Conv::Option(Box::new(inner.conv)) })
                    }
                    ("alloc::vec::Vec", [Type::Primitive(byte)]) if byte == "u8" => Ok(Input::new("ffi::Slice<u8>", Conv::BytesOwned)),
                    ("alloc::vec::Vec", [item]) => self.slice_input(function, item, false),
                    ("alloc::boxed::Box", [inner]) => {
                        let inner = self.input(function, inner)?;
                        Ok(Input { ffi: inner.ffi, conv: Conv::Boxed(Box::new(inner.conv)) })
                    }
                    ("alloc::borrow::Cow", [inner]) => {
                        let inner = self.borrowed_input(function, inner)?;
                        Ok(Input { ffi: inner.ffi, conv: Conv::Cow(Box::new(inner.conv)) })
                    }
                    _ => match self.mapped_input(&canonical, self.mapping(&canonical), false)? {
                        Some(input) => Ok(input),
                        None => self.mirror_input(&canonical, false)?.ok_or_else(|| self.rendered(ty)),
                    },
                }
            }
            _ => Err(self.rendered(ty)),
        }
    }

    fn borrowed_input(&self, function: &Function, inner: &Type) -> Result<Input, String> {
        match inner {
            Type::Primitive(name) if name == "str" => Ok(Input::new("ffi::String", Conv::Str)),
            Type::Primitive(name) if PRIMITIVES.contains(&name.as_str()) => Ok(Input::new(name, Conv::Ref)),
            Type::Slice(element) if is_byte(element) => Ok(Input::new("ffi::Slice<u8>", Conv::Bytes)),
            Type::Slice(element) => self.slice_input(function, element, true),
            Type::ResolvedPath(path) => {
                if let Some(carrier) = self.range_carrier(path) {
                    return Ok(Input::new(&carrier, Conv::Range { borrowed: true }));
                }
                let canonical = self.context.renderer.path(path);
                match self.mapped_input(&canonical, self.mapping(&canonical), true)? {
                    Some(input) => Ok(input),
                    None => self.mirror_input(&canonical, true)?.ok_or_else(|| format!("&{}", self.rendered(inner))),
                }
            }
            Type::Generic(name) if name == "Self" => self.owner_input(function, true),
            _ => Err(format!("&{}", self.rendered(inner))),
        }
    }

    /// A generic parameter, satisfied through a converting bound or a trait implementation, or an
    /// iterable, which crosses as a slice of its items.
    fn converted(&self, function: &Function, bounds: &[GenericBound]) -> Result<Input, String> {
        let unsupported = || format!("generic parameter `{}`", self.context.renderer.bounds(bounds));
        let Some(Conversion { mapping, borrowed }) = self.context.classifier.conversion(bounds) else {
            return match self.context.classifier.iterable_item(bounds) {
                Some(item) => self.slice_input(function, item, false),
                None => Err(unsupported()),
            };
        };
        match mapping {
            Mapping::String => Ok(Input::new("ffi::String", if borrowed { Conv::Str } else { Conv::Text })),
            Mapping::Bytes => Ok(Input::new("ffi::Slice<u8>", if borrowed { Conv::Bytes } else { Conv::BytesOwned })),
            Mapping::Path => Ok(Input::new("ffi::Slice<u8>", Conv::Path { borrowed: false })),
            Mapping::Custom(custom) => Ok(Input::new(carrier_in(custom.ffi), Conv::Custom { function: custom.into_rust, borrowed: false })),
            Mapping::Handle | Mapping::Owned | Mapping::Shared | Mapping::Keyed(_) => Err(unsupported()),
        }
    }

    /// An iterable, slice or `Vec` parameter: a slice of its items' FFI form, each converted on
    /// its own and collected into a `Vec`, which a slice parameter (`borrowed`) borrows.
    fn slice_input(&self, function: &Function, item: &Type, borrowed: bool) -> Result<Input, String> {
        let element = self.input(function, item)?;
        if element_adapter(&element.conv).is_none() {
            return Err(format!("an iterable of {}", self.rendered(item)));
        }
        Ok(Input { ffi: format!("ffi::Slice<{}>", element.ffi), conv: Conv::Slice { element: Box::new(element.conv), borrowed } })
    }

    /// Transfer each byte vector to the visitor. `Iterator::all` stops on the first false result.
    fn byte_visitor_output(&self, function: &Function, item: &Type, call: &str, declarations: &mut Vec<String>) -> Result<(String, String), String> {
        let (_, convert) = self.output(function, item, "item")?;
        let mut callback = "VisitBytesCallback".to_owned();
        let mut suffix = 2;
        while callback == self.service || self.context.classifier.claims_type_name(&callback) {
            callback = format!("VisitBytesCallback{suffix}");
            suffix += 1;
        }
        let param = fresh_parameter(function, "visitor".to_owned(), &[]);
        declarations.push(format!("{param}: {callback}"));
        self.requirements.borrow_mut().byte_visitor = Some(callback);
        Ok(("bool".to_owned(), format!("std::iter::Iterator::all(&mut ({call}), |item| bool::from({param}.call({convert})))")))
    }

    fn walk_key_output(&self, getter: &Function, shape: WalkKeys, ty: &Type, call: &str, iter: &str, visitor: &str) -> Result<(String, String, String), String> {
        let (carrier, converted) = match shape {
            WalkKeys::One => self.output(getter, ty, call)?,
            WalkKeys::Fallible => self.output(getter, ty, &format!("{call}.map_err(runtime::error)?"))?,
            WalkKeys::Collect => self.collected_output(getter, ty, call, None)?,
        };
        // Build a Rust identifier from the scalar or key carrier, including its Option or Vec wrappers.
        let parts = carrier.replace("ffi::", "");
        let label: String = parts.split(|c: char| !c.is_ascii_alphanumeric()).filter(|s| !s.is_empty()).map(pascal).collect();
        let kind = if self.context.classifier.walk_scalar(ty) { "Value" } else { "Key" };
        let base = format!("Walk{label}{kind}");
        let mut stem = base.clone();
        let mut suffix = 2;
        while self.context.classifier.claims_type_name(&stem) || self.context.classifier.claims_type_name(&format!("{stem}Visitor"))
            || format!("{stem}Visitor") == self.service {
            stem = format!("{base}{suffix}"); suffix += 1;
        }
        let callback = format!("{stem}Visitor");
        self.requirements.borrow_mut().visitor = Some((callback.clone(), carrier));
        let value = format!("visit_items({iter}, |token| Ok({converted}), |item| {visitor}.call(item))?");
        Ok((callback, "bool".to_owned(), value))
    }

    /// Copies one item before the next iteration. A false callback result stops pulling the source.
    fn visitor_output(&self, function: &Function, token: &Type, payload: &str, optional: bool, call: &str, callback_param: &str) -> Result<(String, String, String), String> {
        let (mirror, converted) = self.output(function, token, payload)?;
        let mut callback = format!("{mirror}Visitor");
        let mut suffix = 2;
        while callback == self.service || self.context.classifier.claims_type_name(&callback) {
            callback = format!("{mirror}Visitor{suffix}");
            suffix += 1;
        }
        self.requirements.borrow_mut().visitor = Some((callback.clone(), mirror));
        let visit = |iter: &str| format!("visit_items({iter}, |token| Ok({converted}), |item| {callback_param}.call(item))");
        let (returns, value) = if optional {
            ("ffi::Option<bool>", format!("ffi::Option::from({call}.map(|iter| {}).transpose()?)", visit("iter")))
        } else {
            ("bool", format!("{}?", visit(call)))
        };
        Ok((callback, returns.to_owned(), value))
    }

    fn platform_visit_member(&self, function: &Function, visit: &crate::classify::PlatformVisit) -> Result<Planned, String> {
        self.reset();
        let name = visit.member_name();
        *self.current.borrow_mut() = (name.clone(), function.path.clone());
        let payload = format!("token.{}", raw(&visit.field));
        let (callback, returns, value) = self.visitor_output(function, &visit.payload, &payload, false, "iter", "visitor")?;
        let owner = snake(last_segment(&visit.owner));
        let mut params = vec!["&self".to_owned()];
        let mut setup = Vec::new();
        let mut source = format!("    /// Opens `{}` for this scan and copies each yielded record's `{}` field.\n", visit.factory, visit.field);
        let argument = if let Some(param) = &visit.query {
            let name = parameter_name(param, 0);
            let name = if name == "visitor" { "query" } else { name.as_str() };
            params.push(format!("{name}: ffi::Slice<u8>"));
            setup.push(format!("let query_bytes = {name}.as_slice().to_vec();"));
            source.push_str("    /// Copies the query bytes before the first callback so the iterator can borrow them throughout the scan.\n");
            "query_bytes.as_slice()"
        } else { "" };
        setup.extend([
            format!("let owner = &self.inner.{owner}();"),
            format!("let platform = owner.{}().map_err(runtime::error)?;", raw(&visit.factory)),
            format!("let iter = platform.{}({argument}).map_err(runtime::error)?;", raw(&visit.listing)),
        ]);
        if let Some(adaptor) = &visit.adaptor {
            setup.push(format!("let iter = iter.{}().map_err(runtime::error)?;", raw(adaptor)));
        }
        params.push(format!("visitor: {callback}"));
        let requirements = self.requirements.take();
        source.push_str(&wrapper(Place::Service, &function.path, &name, &params, &returns, &[], &setup, &value, &requirements));
        Ok(Planned::Member(Box::new(Member { place: Place::Service, owned_type: None, owned_inputs: self.used_owned.take(), requires_handle: false,
            name, rank: 27, path: function.path.clone(), source, mirrors: self.used.take(), requirements, tuples: self.tuples.take() })))
    }

    /// The FFI type of a result and the conversion of `value` into it.
    fn output(&self, function: &Function, ty: &Type, value: &str) -> Result<(String, String), String> {
        let lowered = self.output_untracked(function, ty, value)?;
        self.requirements.borrow_mut().note_carrier(&lowered.0);
        Ok(lowered)
    }

    fn output_untracked(&self, function: &Function, ty: &Type, value: &str) -> Result<(String, String), String> {
        if let Type::ResolvedPath(path) = ty
            && let Some(converted) = self.range_output(path, value)
        {
            return Ok(converted);
        }
        match ty {
            Type::Generic(name) if name == "Self" => self.owner_output(function, value, ty),
            Type::Tuple(types) if types.is_empty() => Ok(("()".to_owned(), value.to_owned())),
            Type::Tuple(types) => self.tuple_output(types, value),
            Type::Primitive(name) if name == "char" => Ok(("u32".to_owned(), format!("{value} as u32"))),
            Type::Primitive(name) if PRIMITIVES.contains(&name.as_str()) => Ok((name.clone(), value.to_owned())),
            // The handle a `&mut self` method returns stays in the holder: there is nothing to return.
            Type::BorrowedRef { is_mutable: true, type_, .. }
                if matches!(type_.as_ref(), Type::Generic(name) if name == "Self") && self.handle_owner(function).is_some() =>
            {
                Ok(("()".to_owned(), format!("{{ {value}; }}")))
            }
            Type::BorrowedRef { is_mutable: false, type_, .. } => match type_.as_ref() {
                Type::Primitive(name) if name == "str" => Ok(text_out(value)),
                Type::Primitive(name) if PRIMITIVES.contains(&name.as_str()) => Ok((name.clone(), format!("*{value}"))),
                Type::Slice(element) if is_byte(element) => Ok(bytes_out(value)),
                Type::Slice(element) if self.context.classifier.slice_record(element) => self.payload_sequence(element, value),
                Type::ResolvedPath(path) => self.range_output(path, value).map_or_else(
                    || self.mapped_output(&self.context.renderer.path(path), value, ty)
                        .or_else(|why| self.cloned_byte_output(type_, value).unwrap_or(Err(why))),
                    Ok,
                ),
                Type::Generic(name) if name == "Self" => self.owner_output(function, value, ty),
                _ => Err(self.rendered(ty)),
            },
            Type::ResolvedPath(path) => {
                let canonical = self.context.renderer.path(path);
                let args = type_args(path);
                if self.mapping(&canonical).is_none() && let Some((key, mapped)) = map_items(&canonical, &args) {
                    let pair = Type::Tuple(vec![key.clone(), mapped.clone()]);
                    return self.collected_output(function, &pair, &format!("{value}.into_iter()"), None);
                }
                match (canonical.as_str(), args.as_slice()) {
                    ("core::option::Option", [inner]) => match self.result_ok(inner) {
                        // An option of a result crosses like a result of an option.
                        Some(ok) => self.option_output(function, ok, &format!("{value}.transpose().map_err(runtime::error)?")),
                        None => self.option_output(function, inner, value),
                    },
                    ("core::result::Result", [ok, _]) => self.output(function, ok, &format!("{value}.map_err(runtime::error)?")),
                    ("alloc::vec::Vec", [Type::Primitive(byte)]) if byte == "u8" => Ok(bytes_out(value)),
                    ("alloc::vec::Vec", [item]) => self.collected_output(function, item, &format!("{value}.into_iter()"), Some(value)),
                    // Only the output array element type matters; the inline capacity does not cross FFI.
                    ("smallvec::SmallVec", [Type::Array { type_: item, .. }]) if self.mapping(&canonical).is_none() => {
                        self.collected_output(function, item, &format!("{value}.into_iter()"), None)
                    }
                    // The set is consumed in sorted iteration order; no set-valued input is implied.
                    ("alloc::collections::btree::set::BTreeSet", [item]) => {
                        self.collected_output(function, item, &format!("{value}.into_iter()"), None)
                    }
                    ("alloc::boxed::Box", [inner]) => self.output(function, inner, &format!("(*{value})")),
                    ("alloc::borrow::Cow", [inner]) => self.output(function, &borrowed(inner), &format!("(&*{value})")),
                    _ => self.owned_byte_output(ty, value).unwrap_or_else(|| self.mapped_output(&canonical, value, ty)),
                }
            }
            // Reached for items decided `collect` only: the classifier blocks other iterators.
            Type::ImplTrait(bounds) => match self.context.classifier.collected_item(bounds) {
                Some(item) => self.collected_output(function, item, value, None),
                None => Err(self.rendered(ty)),
            },
            _ => Err(self.rendered(ty)),
        }
    }

    /// A tuple result as the record generated for it, named after the member (`{Member}Tuple`),
    /// with fields `item0`, `item1`, … converted like record fields. A `match` keeps the
    /// temporaries the tuple borrows alive.
    fn tuple_output(&self, types: &[Type], value: &str) -> Result<(String, String), String> {
        if !self.tuples.borrow().is_empty() {
            return Err("a second tuple in one result".to_owned());
        }
        let (member, path) = self.current.borrow().clone();
        let name = format!("{}Tuple", pascal(&member));
        let mut fields = Vec::new();
        let mut values = Vec::new();
        let mut bindings = Vec::new();
        let moves = types.iter().any(|ty| self.context.classifier.byte_destination(ty).is_some());
        for (index, ty) in types.iter().enumerate() {
            let binding = format!("field{index}");
            let (pattern, output) = if let Some(output) = self.owned_byte_output(ty, &binding) {
                (binding, output)
            } else {
                let output = self.payload_out(ty, &binding);
                (if moves { format!("ref {binding}") } else { binding }, output)
            };
            let (ffi, convert) = output.map_err(|why| format!("tuple item {index}: {why}"))?;
            bindings.push(pattern);
            fields.push(format!("    pub item{index}: {ffi},\n"));
            values.push(format!("item{index}: {convert}"));
        }
        let pattern = if bindings.len() == 1 { format!("({},)", bindings[0]) } else { format!("({})", bindings.join(", ")) };
        let definition = format!("\n/// The tuple `{path}` returns.\n#[ffi]\n#[derive(Clone)]\npub struct {name} {{\n{}}}\n", fields.concat());
        self.tuples.borrow_mut().push((name.clone(), definition));
        let matched = if moves { value.to_owned() } else { format!("&({value})") };
        Ok((name.clone(), format!("match {matched} {{ {pattern} => {name} {{ {} }} }}", values.join(", "))))
    }

    /// Consume the value itself and use the configured destination's existing byte conversion.
    fn owned_byte_output(&self, ty: &Type, value: &str) -> Option<Result<(String, String), String>> {
        Some(self.convert_to_bytes(self.context.classifier.byte_destination(ty)?, value))
    }

    fn cloned_byte_output(&self, referent: &Type, value: &str) -> Option<Result<(String, String), String>> {
        let destination = self.context.classifier.cloned_byte_destination(referent)?;
        self.requirements.borrow_mut().cloned_bytes = true;
        Some(self.convert_to_bytes(destination, &format!("std::clone::Clone::clone({value})")))
    }

    fn convert_to_bytes(&self, (canonical, public): (&str, String), value: &str) -> Result<(String, String), String> {
        let converted = format!("<{} as std::convert::From<_>>::from({value})", rust_path(&public));
        let mut requirements = self.requirements.borrow_mut();
        requirements.byte_destinations.insert(public);
        requirements.note_carrier("ffi::Vec<u8>");
        self.bytes_output(canonical, &converted)
    }

    /// A mapped type as a parameter, owned or borrowed; `None` when it does not cross.
    fn mapped_input(&self, canonical: &str, mapping: Option<Mapping>, borrowed: bool) -> Result<Option<Input>, String> {
        Ok(Some(match mapping {
            Some(Mapping::String) if canonical == STRING && borrowed => Input::new("ffi::String", Conv::TextRef),
            Some(Mapping::String) if canonical == STRING => Input::new("ffi::String", Conv::Text),
            Some(Mapping::String) => return self.text_input(canonical, borrowed).map(Some),
            Some(Mapping::Bytes) => return self.bytes_input(canonical, borrowed).map(Some),
            Some(Mapping::Path) => Input::new("ffi::Slice<u8>", Conv::Path { borrowed }),
            Some(Mapping::Custom(custom)) => Input::new(carrier_in(custom.ffi), Conv::Custom { function: custom.into_rust, borrowed }),
            Some(Mapping::Keyed(keyed)) => return self.keyed_input(&keyed, borrowed).map(Some),
            Some(Mapping::Owned | Mapping::Shared) => {
                let name = self.owned_name(canonical)?;
                self.used_owned.borrow_mut().insert(name.clone(), self.owned_rust_type(canonical));
                if borrowed {
                    Input::new(&format!("&{name}"), Conv::OwnedBorrow)
                } else {
                    Input::new(&format!("&mut {name}"), Conv::OwnedMove)
                }
            }
            Some(Mapping::Handle) | None => return Ok(None),
        }))
    }

    /// The owner's canonical or public path, whichever the type map has.
    fn owner_canonical<'f>(&self, function: &'f Function) -> Option<&'f str> {
        [&function.owner, &function.owner_public].into_iter().flatten().find(|path| self.mapping(path).is_some()).map(String::as_str)
    }

    /// `Self` or `&Self` as a parameter, through the owner's mapping.
    fn owner_input(&self, function: &Function, borrowed: bool) -> Result<Input, String> {
        let owner = self.owner_canonical(function).unwrap_or_default();
        self.mapped_input(owner, self.mapping(owner), borrowed)?.ok_or_else(|| if borrowed { "&Self".to_owned() } else { "Self".to_owned() })
    }

    /// `Self` or `&Self` as a result, through the owner's mapping.
    fn owner_output(&self, function: &Function, value: &str, ty: &Type) -> Result<(String, String), String> {
        let owner = self.owner_canonical(function).ok_or_else(|| self.rendered(ty))?;
        self.mapped_output(owner, value, ty)
    }

    fn mapped_output(&self, canonical: &str, value: &str, ty: &Type) -> Result<(String, String), String> {
        if let Some(name) = self.system_time_carrier(canonical) {
            let convert = format!("{name}::from_native(&({value}))?");
            return Ok((name, convert));
        }
        if self.mapping(canonical).is_none() && let Some((primitive, accessor)) = self.context.classifier.implementations().integer_output(canonical) {
            return Ok((primitive.to_owned(), format!("({value}).{accessor}()")));
        }
        // OsString has no guaranteed UTF-8 representation; preserve its opaque encoded bytes.
        // A manifest mapping, if present, overrides this built-in output-only rule.
        if canonical == "std::ffi::os_str::OsString" && self.mapping(canonical).is_none() {
            return Ok(("ffi::Vec<u8>".to_owned(), format!("ffi::Vec::from_vec(({value}).as_encoded_bytes().to_vec())")));
        }
        match self.mapping(canonical) {
            Some(Mapping::String) => self.text_output(canonical, value),
            Some(Mapping::Bytes) => self.bytes_output(canonical, value),
            Some(Mapping::Path) => Ok(("ffi::Vec<u8>".to_owned(), format!("runtime::path_out(&{value})"))),
            Some(Mapping::Custom(custom)) => {
                Ok((carrier_out(custom.ffi).to_owned(), format!("runtime::{}(&{value})", custom.into_ffi)))
            }
            Some(Mapping::Keyed(keyed)) => match &keyed.key_of {
                Some(key_of) => self.key_output(&keyed, &key_of.replace(VALUE_PLACEHOLDER, &format!("({value})"))),
                None => Err(format!("`{}` is keyless, so there is no key to return", keyed.name)),
            },
            Some(Mapping::Handle | Mapping::Owned | Mapping::Shared) => Err(self.rendered(ty)),
            None => self.mirror_output(canonical, value).unwrap_or_else(|| Err(self.rendered(ty))),
        }
    }

    /// Text into a type mapped to `string`: parsed with `FromStr`, or with `TryFrom<&str>`. A
    /// borrowed parameter whose reference type implements `TryFrom<&str>`, as an unsized name's
    /// does, is built directly: borrowing a parsed value would need the unsized type itself to
    /// implement it. Without rustdoc for its crate, `FromStr` is assumed.
    fn text_input(&self, canonical: &str, borrowed: bool) -> Result<Input, String> {
        let implementations = self.context.classifier.implementations();
        if borrowed && implementations.implements_exactly(&format!("&{canonical}"), TRY_FROM_STR) {
            return Ok(Input::new("ffi::String", Conv::Parse { try_from: true, borrowed: false }));
        }
        let try_from = if !implementations.documents(canonical) || implementations.implements_reference(canonical, FROM_STR) {
            false
        } else if implementations.implements_reference(canonical, TRY_FROM_STR) {
            true
        } else {
            return Err(format!("`{canonical}` maps to string but implements neither `FromStr` nor `TryFrom<&str>`"));
        };
        Ok(Input::new("ffi::String", Conv::Parse { try_from, borrowed }))
    }

    /// Bytes into a type mapped to `bytes`: `into()` when the parameter's own type implements
    /// `From<&[u8]>` (as bstr's `&BStr` does), otherwise built with `From<&[u8]>` or
    /// `From<Vec<u8>>`. Without rustdoc for its crate, `into()` is assumed.
    fn bytes_input(&self, canonical: &str, borrowed: bool) -> Result<Input, String> {
        let implementations = self.context.classifier.implementations();
        let parameter = if borrowed { format!("&{canonical}") } else { canonical.to_owned() };
        if !implementations.documents(canonical) || implementations.implements_exactly(&parameter, FROM_BYTES) {
            return Ok(Input::new("ffi::Slice<u8>", Conv::BytesInto));
        }
        let owned = if implementations.implements_exactly(canonical, FROM_BYTES) {
            false
        } else if implementations.implements_exactly(canonical, FROM_BYTE_VEC) {
            true
        } else {
            return Err(format!("`{canonical}` maps to bytes but implements neither `From<&[u8]>` nor `From<Vec<u8>>`"));
        };
        Ok(Input::new("ffi::Slice<u8>", Conv::BytesFrom { owned, borrowed }))
    }

    /// A type mapped to `string` as a result: its `Display` text. Without rustdoc for its crate,
    /// `Display` is assumed.
    fn text_output(&self, canonical: &str, value: &str) -> Result<(String, String), String> {
        let implementations = self.context.classifier.implementations();
        if canonical == STRING || !implementations.documents(canonical) || implementations.implements(canonical, DISPLAY) {
            Ok(text_out(value))
        } else {
            Err(format!("`{canonical}` maps to string but does not implement `Display`"))
        }
    }

    /// A type mapped to `bytes` as a result: copied through its `Deref` to bytes, or through
    /// `AsRef<[u8]>`. Without rustdoc for its crate, a `Deref` to bytes is assumed.
    fn bytes_output(&self, canonical: &str, value: &str) -> Result<(String, String), String> {
        let implementations = self.context.classifier.implementations();
        let derefs = implementations
            .deref_target(canonical)
            .is_some_and(|target| matches!(target, "[u8]" | "alloc::vec::Vec<u8>") || self.mapping(target) == Some(Mapping::Bytes));
        if !implementations.documents(canonical) || derefs {
            Ok(bytes_out(value))
        } else if implementations.implements_reference(canonical, AS_REF_BYTES) {
            Ok(("ffi::Vec<u8>".to_owned(), format!("ffi::Vec::from_vec(AsRef::<[u8]>::as_ref(&{value}).to_vec())")))
        } else {
            Err(format!("`{canonical}` maps to bytes but neither dereferences to bytes nor implements `AsRef<[u8]>`"))
        }
    }

    /// The FFI option of `inner` and the conversion of the option `value` into it.
    fn option_output(&self, function: &Function, inner: &Type, value: &str) -> Result<(String, String), String> {
        let (ffi, convert) = self.output(function, inner, "value")?;
        let mapped = if convert == "value" {
            value.to_owned()
        } else if !convert.contains('?') {
            format!("{value}.map(|value| {convert})")
        } else {
            format!("{value}.map(|value| Ok::<_, runtime::Error>({convert})).transpose()?")
        };
        Ok((format!("ffi::Option<{ffi}>"), format!("ffi::Option::from({mapped})")))
    }

    /// A `Vec` result, or an iterator collected into one, as an `ffi::Vec` of its items' FFI form:
    /// `items` iterates over the values, and `whole` is the `Vec` itself, passed on unchanged when
    /// its items cross as they are. A conversion that can fail ends the call at the first item
    /// that fails.
    fn collected_output(&self, function: &Function, item: &Type, items: &str, whole: Option<&str>) -> Result<(String, String), String> {
        let (ffi, convert) = self.output(function, item, "item")?;
        self.requirements.borrow_mut().note_carrier(&format!("ffi::Vec<{ffi}>"));
        let collected = if convert == "item" {
            whole.map_or_else(|| format!("{items}.collect()"), str::to_owned)
        } else if convert.contains('?') {
            format!("{items}.map(|item| Ok::<_, runtime::Error>({convert})).collect::<Result<Vec<_>, _>>()?")
        } else {
            format!("{items}.map(|item| {convert}).collect()")
        };
        Ok((format!("ffi::Vec<{ffi}>"), format!("ffi::Vec::from_vec({collected})")))
    }

    /// The `Ok` type of a `Result`.
    fn result_ok<'t>(&self, ty: &'t Type) -> Option<&'t Type> {
        let Type::ResolvedPath(path) = ty else { return None };
        match (self.context.renderer.path(path).as_str(), type_args(path).as_slice()) {
            ("core::result::Result", [ok, _]) => Some(*ok),
            _ => None,
        }
    }

    /// The mirror's name, unless it would take the service's.
    fn mirror_name(&self, canonical: &str) -> Result<String, String> {
        let name = self.context.classifier.implementations().mirror(canonical).ok_or_else(|| format!("`{canonical}` has no mirror name"))?;
        if name == self.service {
            return Err(format!("the mirror of `{canonical}` would take the service's name"));
        }
        Ok(name.to_owned())
    }

    /// Reuse owner arguments across alternative variants. Coexisting fields can have distinct
    /// owners even when their declared lifetimes and handle types are identical.
    fn enum_owners(&self, def: &EnumDef) -> Option<Vec<(String, String)>> {
        if def.call_lifetimes.is_empty() { return None; }
        let mut owners = BTreeSet::new();
        let mut borrows = false;
        for variant in &def.variants {
            let mut occurrences = BTreeMap::new();
            for ty in variant.fields.types() {
                borrows |= matches!(ty, Type::BorrowedRef { .. });
                if let Type::ResolvedPath(p) = ty && let Some(Mapping::Keyed(keyed)) = self.mapping(&self.context.renderer.path(p)) {
                    let [GenericArg::Lifetime(lt)] = plain_args(p)? else { return None };
                    self.context.classifier.implementations().concrete_public_path(&keyed.handle)?;
                    let index = def.call_lifetimes.iter().position(|name| name == lt)?;
                    let occurrence = occurrences.entry((index, keyed.handle.clone())).or_insert(0usize);
                    owners.insert((index, keyed.handle, *occurrence));
                    *occurrence += 1;
                }
            }
        }
        (borrows || !owners.is_empty()).then(|| owners.into_iter().map(|(i, h, _)| (def.call_lifetimes[i].clone(), h)).collect())
    }

    fn enum_field_in(&self, def: &EnumDef, owners: Option<&[(String, String)]>, assigned: &mut Vec<(usize, String)>, ty: &Type, binding: &str) -> Result<(String, String), String> {
        let Some(owners) = owners else { return self.payload_in(ty, binding) };
        if let Type::BorrowedRef { lifetime: Some(lt), is_mutable: false, type_ } = ty
            && def.call_lifetimes.contains(lt) {
            return match type_.as_ref() {
                Type::Primitive(p) if p == "str" => Ok(("ffi::String".into(), format!("{binding}.as_str()"))),
                Type::Primitive(p) if PRIMITIVES.contains(&p.as_str()) => Ok((p.clone(), binding.into())),
                Type::Slice(t) if is_byte(t) => Ok(("ffi::Vec<u8>".into(), format!("{binding}.as_slice()"))),
                Type::ResolvedPath(p) if matches!(plain_args(p), Some([])) => {
                    let name = self.context.renderer.path(p);
                    if self.mapping(&name) == Some(Mapping::Bytes) && matches!(self.bytes_input(&name, true)?.conv, Conv::BytesInto) {
                        Ok(("ffi::Vec<u8>".into(), format!("{binding}.as_slice().into()")))
                    } else { Err(self.rendered(ty)) }
                }
                _ => Err(self.rendered(ty)),
            };
        }
        if let Type::ResolvedPath(p) = ty && let Some(Mapping::Keyed(keyed)) = self.mapping(&self.context.renderer.path(p)) {
            let Some([GenericArg::Lifetime(lt)]) = plain_args(p) else { return Err(self.rendered(ty)) };
            let index = owners.iter().enumerate().find(|(i, (l, h))| l == lt && h == &keyed.handle && !assigned.iter().any(|(slot, _)| slot == i))
                .map(|(i, _)| i).ok_or("missing owner for enum field")?;
            let key = keyed.key.as_ref().ok_or("enum field has no key")?;
            let key_ty = if PRIMITIVES.contains(&key.as_str()) { Type::Primitive(key.clone()) } else {
                Type::ResolvedPath(Path { path: key.clone(), id: crate::classify::UNKNOWN_ID, args: None })
            };
            let (ffi, key) = self.payload_in(&key_ty, binding)?;
            // Keep the converted key in the active arm. The native value may borrow it as well as the handle.
            assigned.push((index, key));
            let native = keyed.rebuild.replace(HANDLE_PLACEHOLDER, &format!("owner{index}")).replace(KEY_PLACEHOLDER, &format!("key{index}"));
            return Ok((ffi, if keyed.fallible { format!("{native}.map_err(runtime::error)?") } else { native }));
        }
        if !scoped::call_input(ty) || !scoped::call_input(&self.context.classifier.resolve_type(ty)) { return Err(self.rendered(ty)); }
        self.payload_in(ty, binding)
    }

    /// Reconstruct the active variant and call the native method while its owners and fields are live.
    fn scoped_enum_receiver(&self, f: &Function, receiver: &str, declarations: &mut Vec<String>, setup: &mut Vec<String>) -> Result<Option<(String, String)>, String> {
        if !f.params.is_empty() || !(f.receiver == Receiver::Shared && f.dependency_method() || f.dependency_builder_candidate()) {
            return Ok(None);
        }
        let Some(canonical) = f.owner.as_deref() else { return Ok(None) };
        let Some(def) = self.context.classifier.implementations().enum_def(canonical) else { return Ok(None) };
        let Some(owners) = self.enum_owners(def) else { return Ok(None) };
        let mirror = self.mirror_name(canonical)?;
        let mut fields = vec![Vec::new(); owners.len()];
        for variant in &def.variants {
            if !variant.constructible || variant.fields == VariantFields::Hidden {
                return Err(format!("variant {} cannot be constructed", variant.name));
            }
            let mut assigned = Vec::new();
            for (i, ty) in variant.fields.types().into_iter().enumerate() {
                let prior = assigned.len();
                let (carrier, _) = self.enum_field_in(def, Some(&owners), &mut assigned, ty, "field")?;
                if let Some((slot, _)) = assigned.get(prior) {
                    let field = match &variant.fields { VariantFields::Named(names) => names[i].0.clone(), _ => i.to_string() };
                    fields[*slot].push(format!("`{}.{field}`", variant.name));
                }
                // Only the carrier is needed here. Keep the nested input conversions selected above.
                let inputs = self.used.borrow().clone();
                let (layout, _) = self.variant_payload(&mirror, &variant.name, i, ty, "field")?;
                self.used.replace(inputs);
                if carrier != layout { return Err(format!("incompatible carriers for {}", self.rendered(ty))); }
            }
        }
        declarations.push(format!("{receiver}: &{mirror}"));
        let mut args = vec![receiver.to_owned()];
        for (i, (lt, handle)) in owners.iter().enumerate() {
            let accessor = snake(last_segment(handle));
            let base = format!("{}_{accessor}", snake(lt.trim_start_matches('\'')));
            let occurrence = owners[..i].iter().filter(|owner| *owner == &owners[i]).count() + 1;
            let base = if occurrence == 1 { base } else { format!("{base}_{occurrence}") };
            let reserved = args.iter().map(String::as_str).collect::<Vec<_>>();
            let name = fresh_parameter(f, base, &reserved);
            declarations.push(format!("{name}: &{}", self.service));
            setup.push(format!("let {name} = &{name}.inner.{accessor}();"));
            args.push(name);
        }
        self.used.borrow_mut().insert((canonical.to_owned(), Flow::In));
        let call = format!("with_{}({}, |{receiver}|", snake(&mirror), args.join(", "));
        let mut docs = String::new();
        for (arg, fields) in args[1..].iter().zip(fields) {
            let _ = writeln!(docs, "/// `{arg}` supplies the owner for {}.", fields.join(", "));
        }
        Ok(Some((call, docs)))
    }

    /// A parameter crossing as its mirror: an enum turned back, or a record built from its fields,
    /// fallibly when a payload or field parses; `None` when `canonical` is neither a public enum
    /// nor a struct with public fields.
    fn mirror_input(&self, canonical: &str, borrowed: bool) -> Result<Option<Input>, String> {
        if let Some(name) = self.system_time_carrier(canonical) {
            return Ok(Some(Input::new(&name, Conv::Mirror { function: "std::time::SystemTime::try_from".to_owned(), borrowed, fallible: true })));
        }
        let implementations = self.context.classifier.implementations();
        let (structure, enumeration) = (implementations.struct_def(canonical), implementations.enum_def(canonical));
        if structure.is_none() && enumeration.is_none() {
            return Ok(None);
        }
        let name = self.mirror_name(canonical)?;
        let mut fallible = false;
        if let Some(def) = structure {
            if def.borrows && !self.context.classifier.can_borrow_record(def) {
                return Err(format!("`{canonical}` cannot borrow its fields from the input mirror"));
            }
            if !def.constructible {
                return Err(format!("`{canonical}` is `#[non_exhaustive]`, so its mirror cannot build it"));
            }
            for (field, ty) in &def.fields {
                let (_, convert) = self.struct_field_in(def, ty, "field").map_err(|why| format!("`{canonical}`, field `{field}`: {why}"))?;
                fallible |= convert.contains('?');
            }
        }
        for variant in enumeration.map_or(&[][..], |def| def.variants.as_slice()) {
            if !variant.constructible {
                return Err(format!("`{canonical}`, variant `{}` is `#[non_exhaustive]`, so its mirror cannot build it", variant.name));
            }
            if variant.fields == VariantFields::Hidden {
                return Err(format!("`{canonical}`, variant `{}`: hidden fields", variant.name));
            }
            for ty in variant.fields.types() {
                let (_, convert) = self.payload_in(ty, "field").map_err(|why| format!("`{canonical}`, variant `{}`: {why}", variant.name))?;
                fallible |= convert.contains('?');
            }
        }
        self.used.borrow_mut().insert((canonical.to_owned(), Flow::In));
        Ok(Some(Input::new(&name, Conv::Mirror { function: format!("from_{}", snake(&name)), borrowed, fallible })))
    }

    /// A result copied into its mirror; `None` when `canonical` is neither a public enum nor a
    /// struct with public fields.
    fn mirror_output(&self, canonical: &str, value: &str) -> Option<Result<(String, String), String>> {
        let implementations = self.context.classifier.implementations();
        let (structure, enumeration) = (implementations.struct_def(canonical), implementations.enum_def(canonical));
        if structure.is_none() && enumeration.is_none() {
            return None;
        }
        let lowered = self.mirror_name(canonical).and_then(|name| {
            for (field, ty) in structure.map(|def| self.mirrored_fields(def)).unwrap_or_default() {
                self.in_field(&name, field, canonical, || self.payload_out(ty, "field")).map_err(|why| format!("`{canonical}`, field `{field}`: {why}"))?;
            }
            for variant in enumeration.map_or(&[][..], |def| def.variants.as_slice()) {
                if variant.fields == VariantFields::Hidden {
                    return Err(format!("`{canonical}`, variant `{}`: hidden fields", variant.name));
                }
                for (index, ty) in variant.fields.types().into_iter().enumerate() {
                    self.variant_payload(&name, &variant.name, index, ty, &format!("field{index}")).map_err(|why| format!("`{canonical}`, variant `{}`: {why}", variant.name))?;
                }
            }
            self.used.borrow_mut().insert((canonical.to_owned(), Flow::Out));
            Ok((name.clone(), format!("to_{}(&{value})?", snake(&name))))
        });
        Some(lowered)
    }

    /// A record's fields as its mirror carries them: a shared reference back to the runtime handle
    /// is left out, since the caller holds the handle.
    fn mirrored_fields<'d>(&self, def: &'d StructDef) -> Vec<&'d (String, Type)> {
        def.fields.iter().filter(|(_, ty)| !self.context.classifier.handle_reference(ty)).collect()
    }

    /// Runs `body`, which lowers the field `field` of the mirror `mirror` of `path`, with the name
    /// a tuple in the field takes: `{Mirror}{Field}Tuple`.
    fn in_field<T>(&self, mirror: &str, field: &str, path: &str, body: impl FnOnce() -> T) -> T {
        self.with_field_tuple(format!("{mirror}{}Tuple", pascal(&mirror_field(field))), format!("The tuple in the field `{field}` of `{path}`."), body)
    }

    fn with_field_tuple<T>(&self, name: String, doc: String, body: impl FnOnce() -> T) -> T {
        let outer = self.field_tuple.replace(Some((name, doc)));
        let lowered = body();
        *self.field_tuple.borrow_mut() = outer;
        lowered
    }

    /// A tuple nested inside an enum payload needs its own ABI record.
    fn variant_payload(&self, mirror: &str, variant: &str, index: usize, ty: &Type, binding: &str) -> Result<(String, String), String> {
        if !matches!(ty, Type::Tuple(_)) { return self.payload_out(ty, binding); }
        let name = format!("{mirror}{variant}Field{index}Tuple");
        if self.context.classifier.claims_type_name(&name) || name == self.service {
            return Err(format!("tuple carrier name `{name}` is already in use"));
        }
        self.with_field_tuple(name, format!("Tuple field {index} of `{mirror}::{variant}`."), || self.payload_out(ty, binding))
    }

    /// A tuple in a record field as the record generated for it (see [`Self::in_field`]), with
    /// fields `item0`, `item1`, … converted like record fields from `binding`, a reference to
    /// the tuple; `None` outside a record field. A tuple in the tuple has no record of its own.
    fn field_tuple_out(&self, types: &[Type], binding: &str) -> Option<Result<(String, String), String>> {
        let (name, doc) = self.field_tuple.take()?;
        let items = self.tuple_items(types);
        *self.field_tuple.borrow_mut() = Some((name.clone(), doc.clone()));
        Some(items.map(|(fields, values)| {
            let bindings: Vec<String> = (0..types.len()).map(|index| format!("part{index}")).collect();
            let pattern = if bindings.len() == 1 { format!("({},)", bindings[0]) } else { format!("({})", bindings.join(", ")) };
            let definition = format!("\n/// {doc}\n#[ffi]\n#[derive(Clone)]\npub struct {name} {{\n{}}}\n", fields.concat());
            self.field_tuples.borrow_mut().insert(name.clone(), definition);
            (name.clone(), format!("match {binding} {{ {pattern} => {name} {{ {} }} }}", values.join(", ")))
        }))
    }

    /// The fields of a tuple's record, and their values converted from the bindings `part0`,
    /// `part1`, … of its items.
    fn tuple_items(&self, types: &[Type]) -> Result<(Vec<String>, Vec<String>), String> {
        let mut fields = Vec::new();
        let mut values = Vec::new();
        for (index, ty) in types.iter().enumerate() {
            let (ffi, convert) = self.payload_out(ty, &format!("part{index}")).map_err(|why| format!("tuple item {index}: {why}"))?;
            fields.push(format!("    pub item{index}: {ffi},\n"));
            values.push(format!("item{index}: {convert}"));
        }
        Ok((fields, values))
    }

    /// The FFI type of a payload field and its conversion from `binding`, a reference to it.
    fn payload_out(&self, ty: &Type, binding: &str) -> Result<(String, String), String> {
        let lowered = self.payload_out_untracked(ty, binding)?;
        self.requirements.borrow_mut().note_carrier(&lowered.0);
        Ok(lowered)
    }

    fn payload_out_untracked(&self, ty: &Type, binding: &str) -> Result<(String, String), String> {
        match ty {
            Type::Primitive(name) if name == "char" => Ok(("u32".to_owned(), format!("*{binding} as u32"))),
            Type::Primitive(name) if PRIMITIVES.contains(&name.as_str()) => Ok((name.clone(), format!("*{binding}"))),
            Type::BorrowedRef { is_mutable: false, type_, .. } => match type_.as_ref() {
                Type::Primitive(name) if name == "str" => Ok(text_out(binding)),
                Type::Primitive(name) if PRIMITIVES.contains(&name.as_str()) => Ok((name.clone(), format!("**{binding}"))),
                Type::Slice(element) if is_byte(element) => Ok(bytes_out(binding)),
                Type::Slice(element) if self.context.classifier.slice_record(element) => self.payload_sequence(element, binding),
                Type::ResolvedPath(path) => self.payload_path(path, binding, ty)
                    .or_else(|why| self.cloned_byte_output(type_, &format!("*({binding})")).unwrap_or(Err(why))),
                _ => Err(self.rendered(ty)),
            },
            Type::ResolvedPath(path) => self.payload_path(path, binding, ty),
            Type::Tuple(types) if !types.is_empty() => self.field_tuple_out(types, binding).unwrap_or_else(|| Err(self.rendered(ty))),
            _ => Err(self.rendered(ty)),
        }
    }

    fn payload_path(&self, path: &Path, binding: &str, ty: &Type) -> Result<(String, String), String> {
        if let Some(name) = self.range_carrier(path) {
            return Ok((name.clone(), format!("{name} {{ start: {binding}.start, end: {binding}.end }}")));
        }
        let canonical = self.context.renderer.path(path);
        let args = type_args(path);
        if self.mapping(&canonical).is_none() && let Some((key, value)) = map_items(&canonical, &args) {
            return self.payload_sequence(&Type::Tuple(vec![key.clone(), value.clone()]), binding);
        }
        match (canonical.as_str(), args.as_slice()) {
            ("alloc::vec::Vec", [Type::Primitive(byte)]) if byte == "u8" => Ok(bytes_out(binding)),
            ("alloc::vec::Vec", [item]) => self.payload_sequence(item, binding),
            ("smallvec::SmallVec", [Type::Array { type_: item, .. }]) if self.mapping(&canonical).is_none() => {
                self.payload_sequence(item, binding)
            }
            ("core::option::Option", [inner]) => {
                let (ffi, convert) = self.payload_out(inner, "value")?;
                let mapped = if convert.contains('?') {
                    format!("{binding}.as_ref().map(|value| Ok::<_, runtime::Error>({convert})).transpose()?")
                } else {
                    option_map(binding, &convert)
                };
                Ok((format!("ffi::Option<{ffi}>"), format!("ffi::Option::from({mapped})")))
            }
            ("alloc::borrow::Cow", [inner]) => {
                if let Type::ResolvedPath(target) = inner
                    && let target = self.context.renderer.path(target)
                    && self.mapping(&target) == Some(Mapping::Bytes)
                    && self.context.classifier.implementations().implements_reference(&target, AS_REF_BYTES)
                {
                    // Cow exposes its target, but does not inherit the target's AsRef<[u8]> implementation.
                    return self.bytes_output(&target, &format!("std::ops::Deref::deref({binding})"));
                }
                self.payload_out(&borrowed(inner), binding)
            }
            (_, []) => self.mapped_output(&canonical, binding, ty),
            _ => Err(self.rendered(ty)),
        }
    }

    /// Copy a borrowed collection while its owner is live.
    fn payload_sequence(&self, item: &Type, binding: &str) -> Result<(String, String), String> {
        let (ffi, convert) = self.payload_out(item, "item")?;
        self.requirements.borrow_mut().note_carrier(&format!("ffi::Vec<{ffi}>"));
        let collected = if convert == "*item" {
            format!("{binding}.iter().copied().collect()")
        } else if convert.contains('?') {
            format!("{binding}.iter().map(|item| Ok::<_, runtime::Error>({convert})).collect::<Result<Vec<_>, _>>()?")
        } else {
            format!("{binding}.iter().map(|item| {convert}).collect()")
        };
        Ok((format!("ffi::Vec<{ffi}>"), format!("ffi::Vec::from_vec({collected})")))
    }
    /// Build borrowed paths inside the call expression so their decoded storage lives through the call.
    fn path_record_argument(&self, canonical: &str, def: &StructDef, name: &str) -> Result<(String, String), String> {
        let classifier = self.context.classifier;
        let native = classifier.implementations().nameable(canonical).ok_or_else(|| format!("no public Rust path for `{canonical}`"))?;
        let mirror = self.mirror_name(canonical)?;
        let lifetime = def.call_lifetime.as_deref().expect("one verified record lifetime");
        let mut fields = Vec::new();
        for (field, ty) in &def.fields {
            let access = format!("{name}.{}", mirror_field(field));
            let value = match classifier.path_field(ty, lifetime) {
                Some(true) => format!("{access}.as_ref().map(|v| runtime::path(&ffi::Slice::from_slice(v.as_slice()))).transpose()?.as_deref()"),
                Some(false) => format!("runtime::path(&ffi::Slice::from_slice({access}.as_slice()))?.as_path()"),
                None if matches!(ty, Type::Primitive(_)) => access,
                None => {
                    let (_, convert) = self.payload_in(ty, "field")?;
                    format!("{{ let field = &{access}; {convert} }}")
                }
            };
            self.payload_out(ty, "field")?;
            fields.push(format!("{}: {value}", raw(field)));
        }
        self.used.borrow_mut().insert((canonical.to_owned(), Flow::Layout));
        Ok((mirror, format!("{} {{ {} }}", rust_path(&native), fields.join(", "))))
    }

    /// A borrowed record lends text and bytes directly from its existing mirror.
    fn struct_field_in(&self, def: &StructDef, ty: &Type, binding: &str) -> Result<(String, String), String> {
        if def.borrows && let Type::BorrowedRef { type_, .. } = ty {
            return match type_.as_ref() {
                Type::Primitive(name) if name == "str" => Ok(("ffi::String".to_owned(), format!("{binding}.as_str()"))),
                Type::Slice(element) if is_byte(element) => Ok(("ffi::Vec<u8>".to_owned(), format!("{binding}.as_slice()"))),
                Type::ResolvedPath(path) if self.mapping(&self.context.renderer.path(path)) == Some(Mapping::Bytes) =>
                    Ok(("ffi::Vec<u8>".to_owned(), format!("{binding}.as_slice().into()"))),
                _ => Err(self.rendered(ty)),
            };
        }
        self.payload_in(ty, binding)
    }

    /// The FFI type of a field built back from a mirror and its conversion from `binding`, a
    /// reference to the mirror's field.
    fn payload_in(&self, ty: &Type, binding: &str) -> Result<(String, String), String> {
        let lowered = self.payload_in_untracked(ty, binding)?;
        self.requirements.borrow_mut().note_carrier(&lowered.0);
        Ok(lowered)
    }

    fn payload_in_untracked(&self, ty: &Type, binding: &str) -> Result<(String, String), String> {
        if let Type::ResolvedPath(path) = ty
            && let Some(carrier) = self.range_carrier(path)
        {
            return Ok((carrier, format!("std::ops::Range {{ start: {binding}.start, end: {binding}.end }}")));
        }
        match ty {
            Type::Primitive(name) if name == "char" => Ok(("u32".to_owned(), format!("{}?", checked_char(&format!("*{binding}"))))),
            Type::Primitive(name) if PRIMITIVES.contains(&name.as_str()) => Ok((name.clone(), format!("*{binding}"))),
            Type::ResolvedPath(path) => {
                let canonical = self.context.renderer.path(path);
                // Reconstruct the vector in order from its elements' FFI carriers.
                if canonical == "alloc::vec::Vec"
                    && let [Type::ResolvedPath(inner)] = type_args(path).as_slice()
                {
                    if self.context.renderer.path(inner) == "std::path::PathBuf" && self.mapping("std::path::PathBuf") == Some(Mapping::Path) {
                        return Ok(("ffi::Vec<ffi::Vec<u8>>".to_owned(),
                            format!("{binding}.as_slice().iter().map(|v| runtime::path(&ffi::Slice::from_slice(v.as_slice()))).collect::<Result<Vec<_>, _>>()?")));
                    }
                    if let Some(carrier) = self.range_carrier(inner) {
                        return Ok((
                            format!("ffi::Vec<{carrier}>"),
                            format!("{binding}.clone().into_vec().into_iter().map(|item| std::ops::Range {{ start: item.start, end: item.end }}).collect()"),
                        ));
                    }
                    if let Some(carrier) = self.system_time_carrier(&self.context.renderer.path(inner)) {
                        return Ok((
                            format!("ffi::Vec<{carrier}>"),
                            format!("{binding}.clone().into_vec().iter().map(std::time::SystemTime::try_from).collect::<Result<Vec<_>, _>>()?"),
                        ));
                    }
                }
                match (canonical.as_str(), type_args(path).as_slice()) {
                    ("alloc::string::String", []) => Ok(("ffi::String".to_owned(), format!("{binding}.as_str().to_owned()"))),
                    ("alloc::vec::Vec", [Type::Primitive(byte)]) if byte == "u8" => {
                        Ok(("ffi::Vec<u8>".to_owned(), format!("{binding}.clone().into_vec()")))
                    }
                    ("core::option::Option", [inner]) => {
                        let (ffi, convert) = self.payload_in(inner, "value")?;
                        let mapped = if let Some(call) = convert.strip_suffix('?').filter(|call| !call.contains('?')) {
                            format!("{}.transpose()?", option_map(binding, call))
                        } else if convert.contains('?') {
                            format!("{binding}.as_ref().map(|value| Ok::<_, runtime::Error>({convert})).transpose()?")
                        } else {
                            option_map(binding, &convert)
                        };
                        Ok((format!("ffi::Option<{ffi}>"), mapped))
                    }
                    (_, []) => match self.mapping(&canonical) {
                        Some(Mapping::Path) if canonical == "std::path::PathBuf" => Ok((
                            "ffi::Vec<u8>".to_owned(),
                            format!("runtime::path(&ffi::Slice::from_slice(&{binding}.clone().into_vec()))?"),
                        )),
                        Some(Mapping::Bytes) => {
                            let implementations = self.context.classifier.implementations();
                            if !implementations.documents(&canonical) || implementations.implements_exactly(&canonical, FROM_BYTE_VEC) {
                                Ok(("ffi::Vec<u8>".to_owned(), format!("{binding}.clone().into_vec().into()")))
                            } else if implementations.implements_exactly(&canonical, FROM_BYTES) {
                                Ok(("ffi::Vec<u8>".to_owned(), format!("From::from({binding}.clone().into_vec().as_slice())")))
                            } else {
                                Err(format!("`{canonical}` maps to bytes but implements neither `From<&[u8]>` nor `From<Vec<u8>>`"))
                            }
                        }
                        Some(Mapping::String) => {
                            let Input { conv: Conv::Parse { try_from, .. }, .. } = self.text_input(&canonical, false)? else {
                                unreachable!("text input parses")
                            };
                            Ok(("ffi::String".to_owned(), format!("{}.map_err(runtime::error)?", parse_text(binding, try_from))))
                        }
                        Some(Mapping::Custom(custom)) if custom.ffi != Carrier::Bytes => {
                            Ok((carrier_in(custom.ffi).to_owned(), format!("runtime::{}({binding})?", custom.into_rust)))
                        }
                        Some(_) => Err(format!("{} cannot be built from a mirror yet", self.rendered(ty))),
                        None => match self.mirror_input(&canonical, false)? {
                            Some(Input { ffi, conv: Conv::Mirror { function, fallible, .. } }) => {
                                Ok((ffi, format!("{function}({binding}){}", if fallible { "?" } else { "" })))
                            }
                            _ => Err(self.rendered(ty)),
                        },
                    },
                    _ => Err(format!("{} cannot be built from a mirror yet", self.rendered(ty))),
                }
            }
            _ => Err(format!("{} cannot be built from a mirror yet", self.rendered(ty))),
        }
    }

    /// The mirrors `members` use, with the conversions each needs.
    fn mirror_items(&self, members: &[&Member]) -> Result<String, (String, String)> {
        // Collected afresh while the mirrors below are written: lowering the members filled it too.
        self.field_tuples.borrow_mut().clear();
        let implementations = self.context.classifier.implementations();
        let mut flows: BTreeMap<&str, BTreeSet<Flow>> = BTreeMap::new();
        for (canonical, flow) in members.iter().flat_map(|member| member.mirrors.iter()) {
            flows.entry(canonical.as_str()).or_default().insert(*flow);
        }
        let mut mirrors = Vec::new();
        for (canonical, flows) in flows {
            let failed = |why: String| (canonical.to_owned(), why);
            let def = match (implementations.enum_def(canonical), implementations.struct_def(canonical)) {
                (Some(def), _) => Mirror::Enum(def),
                (None, Some(def)) => Mirror::Struct(def),
                (None, None) => return Err(failed("neither a public enum nor a struct with public fields".to_owned())),
            };
            let name = self.mirror_name(canonical).map_err(failed)?;
            let path = implementations.nameable(canonical).map(|path| rust_path(&path)).ok_or_else(|| failed("not nameable through the root crate".to_owned()))?;
            mirrors.push((name, def, path, flows));
        }
        mirrors.sort_by(|a, b| a.0.cmp(&b.0));
        let mut out = String::new();
        if mirrors.iter().any(|(_, def, _, flows)| matches!(def, Mirror::Enum(def) if def.open) && flows.contains(&Flow::Out)) {
            let _ = writeln!(out);
            let _ = writeln!(out, "/// A variant this facade does not know: the enum is `#[non_exhaustive]` or hides variants.");
            let _ = writeln!(out, "#[derive(Debug)]");
            let _ = writeln!(out, "struct UnknownVariant(&'static str);");
            let _ = writeln!(out);
            let _ = writeln!(out, "impl std::fmt::Display for UnknownVariant {{");
            let _ = writeln!(out, "    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {{");
            let _ = writeln!(out, "        write!(f, \"a variant of `{{}}` this facade does not know\", self.0)");
            let _ = writeln!(out, "    }}");
            let _ = writeln!(out, "}}");
            let _ = writeln!(out);
            let _ = writeln!(out, "impl std::error::Error for UnknownVariant {{}}");
        }
        for (name, def, path, flows) in &mirrors {
            self.mirror_definition(&mut out, name, *def, path, flows).map_err(|why| (path.clone(), why))?;
        }
        for definition in self.field_tuples.borrow().values() {
            out.push_str(definition);
        }
        Ok(out)
    }

    /// One mirror and the conversions `flows` asks for.
    fn mirror_definition(&self, out: &mut String, name: &str, def: Mirror<'_>, path: &str, flows: &BTreeSet<Flow>) -> Result<(), String> {
        match def {
            Mirror::Enum(def) => {
                self.mirror_enum(out, name, def, path)?;
                if flows.contains(&Flow::Out) {
                    self.mirror_out(out, name, def, path)?;
                }
                if flows.contains(&Flow::In) {
                    self.mirror_in(out, name, def, path)?;
                }
            }
            Mirror::Struct(def) => {
                self.mirror_struct(out, name, def, path)?;
                if flows.contains(&Flow::Out) {
                    self.struct_out(out, name, def, path)?;
                }
                if flows.contains(&Flow::In) {
                    self.struct_in(out, name, def, path)?;
                }
            }
        }
        Ok(())
    }

    /// The `#[ffi]` mirror of a struct.
    fn mirror_struct(&self, out: &mut String, name: &str, def: &StructDef, path: &str) -> Result<(), String> {
        let fields = self
            .mirrored_fields(def)
            .into_iter()
            .map(|(field, ty)| {
                self.in_field(name, field, path, || self.payload_out(ty, "field"))
                    .map(|(ffi, _)| format!("    pub {}: {ffi},", mirror_field(field)))
                    .map_err(|why| format!("field `{field}`: {why}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let _ = writeln!(out);
        let _ = writeln!(out, "/// Mirrors `{path}`.");
        let _ = writeln!(out, "#[ffi]");
        let _ = writeln!(out, "#[derive(Clone)]");
        let _ = writeln!(out, "pub struct {name} {{");
        for field in fields {
            let _ = writeln!(out, "{field}");
        }
        let _ = writeln!(out, "}}");
        Ok(())
    }

    /// `to_<mirror>`, which copies a struct into its mirror.
    fn struct_out(&self, out: &mut String, name: &str, def: &StructDef, path: &str) -> Result<(), String> {
        let fields = self.mirrored_fields(def);
        let patterns: Vec<String> = fields.iter().enumerate().map(|(index, (field, _))| format!("{}: field{index}", raw(field))).collect();
        let values = fields
            .iter()
            .enumerate()
            .map(|(index, (field, ty))| {
                self.in_field(name, field, path, || self.payload_out(ty, &format!("field{index}")))
                    .map(|(_, value)| format!("{}: {value}", mirror_field(field)))
                    .map_err(|why| format!("field `{field}`: {why}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let _ = writeln!(out);
        let _ = writeln!(out, "/// Copies a `{path}` into its mirror.");
        let _ = writeln!(out, "fn to_{}(value: &{path}) -> Result<{name}, runtime::Error> {{", snake(name));
        let _ = writeln!(out, "    let {path} {{ {}, .. }} = value;", patterns.join(", "));
        let _ = writeln!(out, "    Ok({name} {{ {} }})", values.join(", "));
        let _ = writeln!(out, "}}");
        Ok(())
    }

    /// `from_<mirror>`, which builds a struct from its mirror.
    fn struct_in(&self, out: &mut String, name: &str, def: &StructDef, path: &str) -> Result<(), String> {
        let patterns: Vec<String> = def.fields.iter().enumerate().map(|(index, (field, _))| format!("{}: field{index}", mirror_field(field))).collect();
        let values = def
            .fields
            .iter()
            .enumerate()
            .map(|(index, (field, ty))| {
                self.struct_field_in(def, ty, &format!("field{index}")).map(|(_, value)| format!("{}: {value}", raw(field))).map_err(|why| format!("field `{field}`: {why}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let built = format!("{path} {{ {} }}", values.join(", "));
        let lifetime = if def.borrows { "<'_>" } else { "" };
        let _ = writeln!(out);
        let _ = writeln!(out, "/// Builds a `{path}` from its mirror.");
        if built.contains('?') {
            let _ = writeln!(out, "fn from_{}(value: &{name}) -> Result<{path}{lifetime}, runtime::Error> {{", snake(name));
            let _ = writeln!(out, "    let {name} {{ {} }} = value;", patterns.join(", "));
            let _ = writeln!(out, "    Ok({built})");
        } else {
            let _ = writeln!(out, "fn from_{}(value: &{name}) -> {path}{lifetime} {{", snake(name));
            let _ = writeln!(out, "    let {name} {{ {} }} = value;", patterns.join(", "));
            let _ = writeln!(out, "    {built}");
        }
        let _ = writeln!(out, "}}");
        Ok(())
    }

    /// The `#[ffi]` mirror of an enum.
    fn mirror_enum(&self, out: &mut String, name: &str, def: &EnumDef, path: &str) -> Result<(), String> {
        let _ = writeln!(out);
        let _ = writeln!(out, "/// Mirrors `{path}`.");
        let _ = writeln!(out, "#[ffi]");
        let _ = writeln!(out, "#[derive(Clone)]");
        let _ = writeln!(out, "pub enum {name} {{");
        for variant in &def.variants {
            let discriminant = variant.discriminant.as_ref().map_or_else(String::new, |value| format!(" = {value}"));
            let payload = match &variant.fields {
                fields if fields.is_empty() => String::new(),
                VariantFields::Tuple(types) => {
                    let types = types.iter().enumerate().map(|(i, ty)| self.variant_payload(name, &variant.name, i, ty, "field").map(|(ffi, _)| ffi)).collect::<Result<Vec<_>, _>>()?;
                    format!("({})", types.join(", "))
                }
                VariantFields::Named(fields) => {
                    let fields = fields
                        .iter()
                        .enumerate().map(|(i, (field, ty))| self.variant_payload(name, &variant.name, i, ty, "field").map(|(ffi, _)| format!("{}: {ffi}", mirror_field(field))))
                        .collect::<Result<Vec<_>, _>>()?;
                    format!(" {{ {} }}", fields.join(", "))
                }
                VariantFields::Unit | VariantFields::Hidden => return Err(format!("variant `{}`: hidden fields", variant.name)),
            };
            let _ = writeln!(out, "    {}{payload}{discriminant},", escaped(&variant.name));
        }
        let _ = writeln!(out, "}}");
        Ok(())
    }

    /// `to_<mirror>`, which copies a value into the mirror.
    fn mirror_out(&self, out: &mut String, name: &str, def: &EnumDef, path: &str) -> Result<(), String> {
        let _ = writeln!(out);
        let _ = writeln!(out, "/// Copies a `{path}` into its mirror.");
        let _ = writeln!(out, "fn to_{}(value: &{path}) -> Result<{name}, runtime::Error> {{", snake(name));
        let _ = writeln!(out, "    Ok(match value {{");
        for variant in &def.variants {
            let source = format!("{path}::{}", variant.name);
            let target = format!("{name}::{}", escaped(&variant.name));
            let (pattern, value) = match &variant.fields {
                VariantFields::Unit => (source, target),
                VariantFields::Tuple(types) if types.is_empty() => (format!("{source}()"), target),
                VariantFields::Named(fields) if fields.is_empty() => (format!("{source} {{ .. }}"), target),
                VariantFields::Tuple(types) => {
                    let bindings: Vec<String> = (0..types.len()).map(|index| format!("field{index}")).collect();
                    let values = types.iter().zip(&bindings).enumerate().map(|(i, (ty, binding))| self.variant_payload(name, &variant.name, i, ty, binding).map(|(_, value)| value)).collect::<Result<Vec<_>, _>>()?;
                    (format!("{source}({}, ..)", bindings.join(", ")), format!("{target}({})", values.join(", ")))
                }
                VariantFields::Named(fields) => {
                    let patterns: Vec<String> = fields.iter().enumerate().map(|(index, (field, _))| format!("{}: field{index}", raw(field))).collect();
                    let values = fields
                        .iter()
                        .enumerate()
                        .map(|(index, (field, ty))| self.variant_payload(name, &variant.name, index, ty, &format!("field{index}")).map(|(_, value)| format!("{}: {value}", mirror_field(field))))
                        .collect::<Result<Vec<_>, _>>()?;
                    (format!("{source} {{ {}, .. }}", patterns.join(", ")), format!("{target} {{ {} }}", values.join(", ")))
                }
                VariantFields::Hidden => return Err(format!("variant `{}`: hidden fields", variant.name)),
            };
            let _ = writeln!(out, "        {pattern} => {value},");
        }
        if def.open {
            let _ = writeln!(out, "        _ => return Err(runtime::error(UnknownVariant(\"{path}\"))),");
        }
        let _ = writeln!(out, "    }})");
        let _ = writeln!(out, "}}");
        Ok(())
    }

    /// `from_<mirror>`, which turns a mirror back into the enum, building payloads like record
    /// fields; it returns a `Result` when a payload parses.
    fn mirror_in(&self, out: &mut String, name: &str, def: &EnumDef, path: &str) -> Result<(), String> {
        let owners = self.enum_owners(def);
        let mut arms = Vec::new();
        for variant in &def.variants {
            let source = format!("{name}::{}", escaped(&variant.name));
            let target = format!("{path}::{}", variant.name);
            let mut assigned = Vec::new();
            let mut setup = String::new();
            let mut bindings = Vec::new();
            let mut values = Vec::new();
            for (i, ty) in variant.fields.types().into_iter().enumerate() {
                let field = format!("field{i}");
                let prior = assigned.len();
                let (_, value) = self.enum_field_in(def, owners.as_deref(), &mut assigned, ty, &field)?;
                bindings.push(field);
                if owners.is_some() {
                    if let Some((slot, key)) = assigned.get(prior) { let _ = writeln!(setup, "            let key{slot} = {key};"); }
                    let _ = writeln!(setup, "            let value{i} = {value};");
                    values.push(format!("value{i}"));
                } else { values.push(value); }
            }
            let (pattern, value) = match &variant.fields {
                VariantFields::Tuple(types) if types.is_empty() => (source, format!("{target}()")),
                VariantFields::Named(fields) if fields.is_empty() => (source, format!("{target} {{}}")),
                VariantFields::Tuple(_) => (format!("{source}({})", bindings.join(", ")), format!("{target}({})", values.join(", "))),
                VariantFields::Named(fields) => {
                    let patterns = fields.iter().zip(bindings).map(|((f, _), b)| format!("{}: {b}", mirror_field(f))).collect::<Vec<_>>();
                    let values = fields.iter().zip(values).map(|((f, _), v)| format!("{}: {v}", raw(f))).collect::<Vec<_>>();
                    (format!("{source} {{ {} }}", patterns.join(", ")), format!("{target} {{ {} }}", values.join(", ")))
                }
                VariantFields::Unit | VariantFields::Hidden => (source, target),
            };
            arms.push(if owners.is_some() {
                if setup.is_empty() { format!("{pattern} => read({value})") }
                else { format!("{pattern} => {{\n{setup}            read({value})\n        }}") }
            } else { format!("{pattern} => {value}") });
        }
        let fallible = owners.is_none() && arms.iter().any(|arm| arm.contains('?'));
        let _ = writeln!(out);
        if let Some(owners) = owners {
            let _ = writeln!(out, "/// Reads a reconstructed variant while its keys and fields are live.");
            let mut inputs = vec![format!("value: &{name}")];
            for (i, (_, handle)) in owners.iter().enumerate() {
                let public = self.context.classifier.implementations().concrete_public_path(handle).ok_or("no public path for keyed owner")?;
                inputs.push(format!("owner{i}: &{}", rust_path(&public)));
            }
            let lifetimes = vec!["'_"; def.call_lifetimes.len()].join(", ");
            inputs.push(format!("read: impl FnOnce({path}<{lifetimes}>) -> Result<T, runtime::Error>"));
            let _ = writeln!(out, "fn with_{}<T>({}) -> Result<T, runtime::Error> {{", snake(name), inputs.join(", "));
        } else {
            let _ = writeln!(out, "/// Turns the mirror back into a `{path}`.");
            let result = if fallible { format!("Result<{path}, runtime::Error>") } else { path.to_owned() };
            let _ = writeln!(out, "fn from_{}(value: &{name}) -> {result} {{", snake(name));
        }
        let _ = writeln!(out, "    {}match value {{", if fallible { "Ok(" } else { "" });
        for arm in arms { let _ = writeln!(out, "        {arm},"); }
        let _ = writeln!(out, "    }}{}", if fallible { ")" } else { "" });
        let _ = writeln!(out, "}}");
        Ok(())
    }

    /// The owning keyed type and its mapping, if the function belongs to one.
    fn keyed_owner<'f>(&self, function: &'f Function) -> Option<(&'f str, Keyed)> {
        [&function.owner, &function.owner_public].into_iter().flatten().find_map(|path| match self.mapping(path) {
            Some(Mapping::Keyed(keyed)) => Some((path.as_str(), keyed)),
            _ => None,
        })
    }

    /// The prefix of a keyed type's members (`{prefix}_{method}`) and of its key parameter
    /// (`{prefix}_key`): the type's name in snake case, or, when another keyed type in the type
    /// map has that name too, its path below the root crate in snake case (`note_platform` for
    /// `demo::note::Platform` beside `demo::describe::Platform`), so that the members of the
    /// two neither collide nor hide which type they belong to.
    fn keyed_prefix(&self, path: &str) -> String {
        let name = last_segment(path);
        if self.context.classifier.keyed_types().filter(|other| last_segment(other) == name).count() < 2 {
            return snake(name);
        }
        path.split("::").skip(1).map(snake).collect::<Vec<_>>().join("_")
    }

    /// A keyed handle parameter: its key's FFI form, rebuilt in the body.
    fn keyed_input(&self, keyed: &Keyed, borrowed: bool) -> Result<Input, String> {
        let key = self.key_input(keyed)?;
        let accessor = snake(last_segment(&keyed.handle));
        Ok(Input { ffi: key.ffi, conv: Conv::Keyed { keyed: Box::new(keyed.clone()), key: Some(Box::new(key.conv)), accessor, borrowed, mutable: false } })
    }

    /// How a keyed handle's key crosses into Rust; a keyless type has none.
    fn key_input(&self, keyed: &Keyed) -> Result<Input, String> {
        let key = keyed.key.as_deref().ok_or_else(|| format!("`{}` is keyless, so there is no key to cross", keyed.name))?;
        if PRIMITIVES.contains(&key) {
            return Ok(Input::new(key, Conv::Same));
        }
        match self.mapping(key) {
            Some(Mapping::String) if key == STRING => Ok(Input::new("ffi::String", Conv::Text)),
            Some(Mapping::String) => self.text_input(key, false),
            Some(Mapping::Bytes) => self.bytes_input(key, false),
            Some(Mapping::Path) => Ok(Input::new("ffi::Slice<u8>", Conv::Path { borrowed: false })),
            Some(Mapping::Custom(custom)) => Ok(Input::new(carrier_in(custom.ffi), Conv::Custom { function: custom.into_rust, borrowed: false })),
            _ => Err(format!("the key `{key}` of `{}`", keyed.name)),
        }
    }

    /// The FFI form of a keyed handle's key; `value` is the key expression.
    fn key_output(&self, keyed: &Keyed, value: &str) -> Result<(String, String), String> {
        let key = keyed.key.as_deref().ok_or_else(|| format!("`{}` is keyless, so there is no key to return", keyed.name))?;
        if PRIMITIVES.contains(&key) {
            return Ok((key.to_owned(), value.to_owned()));
        }
        match self.mapping(key) {
            Some(Mapping::String) => self.text_output(key, value),
            Some(Mapping::Bytes) => self.bytes_output(key, value),
            Some(Mapping::Path) => Ok(("ffi::Vec<u8>".to_owned(), format!("runtime::path_out(&{value})"))),
            Some(Mapping::Custom(custom)) => Ok((carrier_out(custom.ffi).to_owned(), format!("runtime::{}(&{value})", custom.into_ffi))),
            _ => Err(format!("the key `{key}` of `{}`", keyed.name)),
        }
    }

    /// The whole module.
    #[allow(clippy::too_many_lines)]
    fn module(&self, members: &[&Member]) -> Result<String, (String, String)> {
        let service: Vec<&&Member> = members.iter().filter(|member| member.place == Place::Service).collect();
        let needs_handle = !service.is_empty() || members.iter().any(|member| member.requires_handle);
        let mut owned: BTreeMap<String, (String, Vec<&&Member>)> = BTreeMap::new();
        for member in members {
            for (name, rust_type) in &member.owned_inputs {
                owned.entry(name.clone()).or_insert_with(|| (rust_type.clone(), Vec::new()));
            }
            if let Some((name, rust_type)) = &member.owned_type {
                owned.entry(name.clone()).or_insert_with(|| (rust_type.clone(), Vec::new())).1.push(member);
            }
        }
        let free: Vec<&&Member> = members.iter().filter(|member| member.place == Place::Free).collect();
        let mut out = String::new();
        let _ = writeln!(out, "//! {}", self.context.provenance);
        let _ = writeln!(out, "//!");
        let _ = writeln!(out, "//! The runtime contract is documented in `crates/rustdoc_gen/src/facade.rs` of interoptopus.");
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "#![allow(clippy::needless_question_mark, clippy::needless_borrow, clippy::unit_arg, clippy::unnecessary_wraps, clippy::enum_variant_names, clippy::upper_case_acronyms, clippy::large_enum_variant, clippy::match_single_binding, reason = \"generated wrappers and mirrors share one shape\")]"
        );
        let _ = writeln!(out);
        let _ = writeln!(out, "use interoptopus::inventory::RustInventory;");
        // The ordinary and scoped wrappers for a method share its tuple record.
        let mut seen_tuples = BTreeMap::new();
        let mut tuples = Vec::new();
        for member in members {
            for tuple in &member.tuples {
                match seen_tuples.insert(&tuple.0, &tuple.1) {
                    None => tuples.push(tuple),
                    Some(prior) if prior != &tuple.1 => return Err((member.path.clone(), format!("conflicting tuple definitions for {}", tuple.0))),
                    Some(_) => {}
                }
            }
        }
        // The mirrors come first: writing them collects the records their tuple fields take.
        self.requirements.take();
        let mirror_items = self.mirror_items(members)?;
        let system_time = self.requirements.borrow().system_time.clone()
            .or_else(|| members.iter().find_map(|member| member.requirements.system_time.clone()));
        let mut ranges = self.requirements.borrow().ranges.clone();
        for member in members {
            ranges.extend(member.requirements.ranges.iter().cloned());
        }
        let mirrors: BTreeSet<String> = members
            .iter()
            .flat_map(|member| member.mirrors.iter())
            .filter_map(|(canonical, _)| self.mirror_name(canonical).ok())
            .chain(tuples.iter().map(|(name, _)| name.clone()))
            .chain(self.field_tuples.borrow().keys().cloned())
            .chain(ranges.iter().map(|integer| format!("RustRange{}", pascal(integer))))
            .chain(system_time.iter().cloned())
            .collect();
        // The member plans and mirrored-field plans together own the helper requirements.
        // Legacy targets own standard helpers; generated mode owns all of them.
        let mirrored_requirements = self.requirements.borrow();
        let vectors: BTreeSet<&VectorElement> = members
            .iter()
            .flat_map(|member| member.requirements.vectors.iter())
            .chain(mirrored_requirements.vectors.iter())
            .filter(|element| self.context.vector_helpers == VectorHelpers::Generated || mirrors.contains(&element.0))
            .collect();
        let mut imports = vec!["ffi"];
        if !vectors.is_empty() {
            imports.insert(0, "builtins_vec");
        }
        if !free.is_empty() {
            imports.push("function");
        }
        if !service.is_empty() || !owned.is_empty() {
            imports.push("service");
        }
        let _ = writeln!(out, "use interoptopus::{{{}}};", imports.join(", "));
        let _ = writeln!(out);
        if last_segment(self.context.runtime) == "runtime" {
            let _ = writeln!(out, "use {};", self.context.runtime);
        } else {
            let _ = writeln!(out, "use {} as runtime;", self.context.runtime);
        }
        let _ = writeln!(out);
        let _ = writeln!(out, "/// Turns a wrapper body's result into an FFI result.");
        let _ = writeln!(out, "fn finish<T>(body: impl FnOnce() -> Result<T, runtime::Error>) -> ffi::Result<T, runtime::Error> {{");
        let _ = writeln!(out, "    match body() {{");
        let _ = writeln!(out, "        Ok(value) => ffi::Ok(value),");
        let _ = writeln!(out, "        Err(error) => ffi::Err(error),");
        let _ = writeln!(out, "    }}");
        let _ = writeln!(out, "}}");
        out.push_str(&mirror_items);
        let mut scoped_sources = BTreeMap::new();
        for member in members.iter().filter(|m| matches!(m.requirements.scope, Some(scoped::Part::Factory { .. }))) {
            let (types, source) = scoped::render(member, members).map_err(|why| (member.path.clone(), why))?;
            out.push_str(&types);
            scoped_sources.insert(&member.path, source);
        }
        let groups: BTreeMap<_, _> = members.iter().filter_map(|m| match &m.requirements.scope {
            Some(scoped::Part::Configured { group, native, .. }) => Some((group, native)), _ => None,
        }).collect();
        for (group, native) in groups {
            let (types, _) = scoped::dispatch(group, members, Some(native), false).map_err(|why| (group.clone(), why))?;
            out.push_str(&types);
        }
        for member in members.iter().filter(|m| matches!(m.requirements.scope, Some(scoped::Part::Observed { .. }))) {
            let (types, source) = observed::render(member, members, &self.context.classifier.implementations().event_sources).map_err(|why| (member.path.clone(), why))?;
            out.push_str(&types);
            scoped_sources.insert(&member.path, source);
        }
        let visitors: BTreeSet<_> = members.iter().filter_map(|member| member.requirements.visitor.as_ref()).collect();
        if !visitors.is_empty() { out.push_str(VISIT_ITEMS); }
        for (callback, token) in visitors {
            let _ = writeln!(out, "\ninteroptopus::callback!({callback}(item: ffi::Result<{token}, ffi::String>) -> ffi::Bool);");
        }
        let predicates: BTreeSet<_> = members.iter().filter_map(|member| member.requirements.predicate.as_ref()).collect();
        for (callback, carrier) in predicates {
            let _ = writeln!(out, "\ninteroptopus::callback!({callback}(value: {carrier}) -> ffi::Bool);");
        }
        if let Some(callback) = members.iter().find_map(|member| member.requirements.byte_visitor.as_ref()) {
            let _ = writeln!(out, "\ninteroptopus::callback!({callback}(item: ffi::Vec<u8>) -> ffi::Bool);");
        }
        if members.iter().any(|member| !member.requirements.os_str_inputs.is_empty()) {
            out.push_str(OS_STR_INPUT);
        }
        if let Some(name) = system_time {
            out.push_str(&SYSTEM_TIME_DEFINITION.replace("RustSystemTime", &name));
        }
        for integer in &ranges {
            let name = format!("RustRange{}", pascal(integer));
            let _ = writeln!(out);
            let _ = writeln!(out, "/// A half-open Rust `Range<{integer}>`; `end` is exclusive.");
            let _ = writeln!(out, "#[ffi]");
            let _ = writeln!(out, "#[derive(Clone, Copy)]");
            let _ = writeln!(out, "pub struct {name} {{ pub start: {integer}, pub end: {integer} }}");
        }
        for (_, definition) in &tuples {
            out.push_str(definition);
        }
        if needs_handle {
            let _ = writeln!(out);
            let _ = writeln!(out, "/// The runtime handle.");
            let _ = writeln!(out, "#[ffi(service)]");
            let _ = writeln!(out, "pub struct {} {{", self.service);
            let _ = writeln!(out, "    inner: runtime::{},", self.service);
            if self.uses_service_scopes() {
                let _ = writeln!(out, "    // Scope tokens compare service addresses. Distinct live handles need distinct storage.");
                let _ = writeln!(out, "    _scope_identity: [u8; (std::mem::size_of::<runtime::{}>() == 0) as usize],", self.service);
            }
            let _ = writeln!(out, "}}");
            let _ = writeln!(out);
            let _ = writeln!(out, "#[ffi]");
            let _ = writeln!(out, "impl {} {{", self.service);
            for (index, member) in service.iter().enumerate() {
                if index > 0 {
                    let _ = writeln!(out);
                }
                out.push_str(scoped_sources.get(&member.path).unwrap_or(&member.source));
            }
            let _ = writeln!(out, "}}");
        }
        for (name, (rust_type, methods)) in &owned {
            let _ = writeln!(out);
            let _ = writeln!(out, "/// An owned opaque Rust value of type `{rust_type}`.");
            let _ = writeln!(out, "#[ffi(service)]");
            let _ = writeln!(out, "pub struct {name} {{ inner: Option<{rust_type}> }}");
            let _ = writeln!(out, "#[ffi(unique)]");
            let _ = writeln!(out, "impl {name} {{");
            if self.context.classifier.uses_default_constructor(name) {
                let _ = writeln!(out, "    /// Constructs the native value using `Default::default`.");
                let _ = writeln!(out, "    pub fn default_() -> ffi::Result<Self, runtime::Error> {{");
                let _ = writeln!(out, "        finish(|| Ok(Self {{ inner: Some(<{rust_type} as std::default::Default>::default()) }}))");
                let _ = writeln!(out, "    }}");
            }
            for member in methods {
                out.push_str(&member.source);
            }
            if self.shared_service(rust_type) {
                let _ = writeln!(out);
                let _ = writeln!(out, "    /// Explicitly duplicates one Arc strong reference; it never clones the pointee.");
                let _ = writeln!(out, "    pub fn clone_shared(source: &Self) -> ffi::Result<Self, runtime::Error> {{");
                let _ = writeln!(out, "        finish(|| Ok(Self {{ inner: Some(std::sync::Arc::clone(source.inner.as_ref().expect(\"shared value already consumed\"))) }}))");
                let _ = writeln!(out, "    }}");
            }
            let _ = writeln!(out, "}}");
        }
        for member in &free {
            let _ = writeln!(out);
            out.push_str(scoped_sources.get(&member.path).unwrap_or(&member.source));
        }
        let _ = writeln!(out);
        let _ = writeln!(out, "/// Registers the generated items with an inventory.");
        let _ = writeln!(out, "pub fn register(inventory: &mut RustInventory) -> &mut RustInventory {{");
        let _ = writeln!(out, "    inventory");
        for element in &vectors {
            let _ = writeln!(out, "        .register(builtins_vec!({}))", element.0);
        }
        if needs_handle {
            let _ = writeln!(out, "        .register(service!({}))", self.service);
        }
        for name in owned.keys() {
            let _ = writeln!(out, "        .register(service!({name}))");
        }
        for member in &free {
            let _ = writeln!(out, "        .register(function!({}))", member.name);
        }
        let _ = writeln!(out, "}}");
        Ok(out)
    }
}


/// `binding.as_ref()` mapped through `body`, which reads `value`: no map for `value` itself,
/// `copied` for `*value`, the function itself when `body` only calls it, otherwise a closure.
fn option_map(binding: &str, body: &str) -> String {
    let function = body.strip_suffix("(value)").filter(|function| !function.is_empty() && function.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':'));
    match (body, function) {
        ("value", _) => format!("{binding}.as_ref()"),
        ("*value", _) => format!("{binding}.as_ref().copied()"),
        (_, Some(function)) => format!("{binding}.as_ref().map({function})"),
        _ => format!("{binding}.as_ref().map(|value| {body})"),
    }
}

/// A path usable in Rust code: segments that are keywords, such as a module named `move`,
/// become raw identifiers.
fn rust_path(path: &str) -> String {
    path.split("::").map(raw).collect::<Vec<_>>().join("::")
}

/// A field name usable in a pattern: Rust keywords become raw identifiers.
fn raw(name: &str) -> String {
    let bare = name.trim_start_matches("r#");
    if RUST_KEYWORDS.contains(&bare) { format!("r#{bare}") } else { bare.to_owned() }
}

/// A mirror field's name: Rust keywords and names interoptopus forbids get a trailing underscore.
fn mirror_field(name: &str) -> String {
    let bare = name.trim_start_matches("r#");
    if RUST_KEYWORDS.contains(&bare) { format!("{bare}_") } else { escaped(bare) }
}

/// A wrapper's source: its doc comment, signature and body.
#[allow(clippy::too_many_arguments)]
fn wrapper(place: Place, path: &str, name: &str, parameters: &[String], returns: &str, consuming: &[String], setup: &[String], value: &str, requirements: &ConversionRequirements) -> String {
    let indent = if place == Place::Free { "" } else { "    " };
    let mut source = String::new();
    let _ = writeln!(source, "{indent}/// Wraps `{}`.", item_path(path));
    if requirements.cloned_result {
        let _ = writeln!(source, "{indent}/// Returns an owned clone of the borrowed Rust value.");
    }
    if requirements.cloned_bytes {
        let _ = writeln!(source, "{indent}/// Clones the borrowed Rust value before converting it to bytes.");
    }
    for destination in &requirements.byte_destinations {
        let _ = writeln!(source, "{indent}/// Converts the opaque value into `{destination}` with Rust's `From` implementation before copying its bytes.");
    }
    if let Some(parameter) = &requirements.deref_input {
        let _ = writeln!(source, "{indent}/// Borrows the native Deref target of `{parameter}` for this call.");
    }
    if let Some(parameter) = &requirements.mutable_owned_input {
        let _ = writeln!(source, "{indent}/// Borrows `{parameter}` mutably. Changes made before an error remain in the supplied service.");
    }
    for (parameter, target) in &requirements.parsed_inputs {
        let _ = writeln!(source, "{indent}/// Parses `{parameter}` into `{target}` with its Rust `TryFrom` implementation for this call.");
    }
    for parameter in &requirements.reader_inputs {
        let _ = writeln!(source, "{indent}/// `{parameter}` supplies the reader's entire contents in memory for this call.");
    }
    for parameter in &requirements.os_str_inputs {
        let _ = writeln!(source, "{indent}/// `{parameter}` takes raw bytes on Unix and WASI, little-endian UTF-16 code units on Windows, and UTF-8 on other targets.");
    }
    match &requirements.scope {
        Some(scoped::Part::Observed { .. }) => {
            let _ = writeln!(source, "{indent}/// Runs each callback while its event is alive. Each callback receives an owned event label.");
        }
        Some(scoped::Part::Factory { view: Some(view), .. }) => {
            let _ = writeln!(source, "{indent}/// Readers use the value returned by this call until the callback returns, on this service and thread.");
            if view.optional {
                let _ = writeln!(source, "{indent}/// Returns true when a view was present and the callback ran.");
            }
        }
        Some(scoped::Part::Factory { .. }) => {
            let _ = writeln!(source, "{indent}/// The callback can reuse its workspace on this service and thread until it returns.");
        }
        Some(scoped::Part::Configured { factory, optional, .. }) => {
            let _ = writeln!(source, "{indent}/// Applies this builder to the owned result of `{factory}` and lends it for the synchronous callback.");
            if *optional { let _ = writeln!(source, "{indent}/// Returns true when the factory supplied a value and the callback ran."); }
        }
        Some(scoped::Part::Operation { .. }) if requirements.event_source.is_some() => {
            let _ = writeln!(source, "{indent}/// Reads the current callback event. A variant-specific reader returns an empty option for other variants.");
        }
        Some(scoped::Part::Operation { .. }) if place == Place::Free => {
            let _ = writeln!(source, "{indent}/// Requires this thread's active configured scope token.");
        }
        Some(scoped::Part::Operation { .. }) => {
            let _ = writeln!(source, "{indent}/// Requires the active workspace token from this service's callback.");
        }
        None => {}
    }
    if requirements.byte_visitor.is_some() {
        let _ = writeln!(source, "{indent}/// Each callback owns its bytes. Return false to stop. The result is true on exhaustion.");
    }
    if requirements.visitor.is_some() {
        let _ = writeln!(source, "{indent}/// Visits in order. Each callback owns its token or error text. Return false to stop.");
        let _ = writeln!(source, "{indent}/// The result is true on exhaustion and false on early stop.");
        if returns.starts_with("ffi::Option<") {
            let _ = writeln!(source, "{indent}/// None means the Rust method returned no iterator.");
        }
    }
    if consuming.is_empty() {
        if place == Place::Free {
            let _ = writeln!(source, "#[ffi]");
        }
    } else {
        let args = consuming.iter().map(|name| format!("consume = \"{name}\"")).collect::<Vec<_>>().join(", ");
        let _ = writeln!(source, "{indent}#[ffi({args})]");
    }
    let _ = writeln!(source, "{indent}pub fn {name}({}) -> ffi::Result<{returns}, runtime::Error> {{", parameters.join(", "));
    if setup.is_empty() {
        let _ = writeln!(source, "{indent}    finish(|| Ok({value}))");
    } else {
        let _ = writeln!(source, "{indent}    finish(|| {{");
        for line in setup {
            let _ = writeln!(source, "{indent}        {line}");
        }
        let _ = writeln!(source, "{indent}        Ok({value})");
        let _ = writeln!(source, "{indent}    }})");
    }
    let _ = writeln!(source, "{indent}}}");
    source
}

/// The Rust argument built from the FFI parameter `name`, adding any statements it needs first;
/// keyed values are rebuilt from the handle `service` holds (`self`, or a constructor's `&Self`
/// parameter).
fn argument(name: &str, conv: &Conv, service: &str, holder_prefix: &str, setup: &mut Vec<String>) -> String {
    match conv {
        Conv::Same => name.to_owned(),
        Conv::Char => format!("{}?", checked_char(name)),
        Conv::Ref => format!("&{name}"),
        Conv::Str => format!("{name}.as_str()"),
        Conv::Text => format!("{name}.into_string()"),
        Conv::TextRef => format!("&{name}.into_string()"),
        Conv::Bytes => format!("{name}.as_slice()"),
        Conv::OsStr => {
            setup.push(format!("let {name} = self::os_str_input::decode({name}.as_slice())?;"));
            format!("{name}.as_ref()")
        }
        Conv::ParsedBytes { target, source } => {
            let bytes = if source == "[u8]" { format!("{name}.as_slice()") } else { format!("{name}.as_slice().into()") };
            setup.push(format!("let {name} = <{target} as std::convert::TryFrom<&{source}>>::try_from({bytes}).map_err(runtime::error)?;"));
            format!("&{name}")
        }
        Conv::BytesInto => format!("{name}.as_slice().into()"),
        Conv::BytesOwned => format!("{name}.as_slice().to_vec()"),
        Conv::BytesFrom { owned, borrowed } => format!("{}{}", if *borrowed { "&" } else { "" }, bytes_from(name, *owned)),
        Conv::Parse { try_from, borrowed } => format!("{}{}.map_err(runtime::error)?", if *borrowed { "&" } else { "" }, parse_text(name, *try_from)),
        Conv::Path { borrowed } => format!("{}runtime::path(&{name})?", if *borrowed { "&" } else { "" }),
        Conv::Custom { function, borrowed } => format!("{}runtime::{function}(&{name})?", if *borrowed { "&" } else { "" }),
        Conv::Range { borrowed } => format!(
            "{}std::ops::Range {{ start: {name}.start, end: {name}.end }}",
            if *borrowed { "&" } else { "" }
        ),
        Conv::OwnedDeref => format!("std::ops::Deref::deref({name}.inner.as_ref().expect(\"owned Rust object already consumed\"))"),
        Conv::OwnedMut => format!("{name}.inner.as_mut().expect(\"owned Rust object already consumed\")"),
        Conv::OptionalOwnedBorrow => format!("{name}.map(|service| service.inner.as_ref().expect(\"owned Rust object already consumed\"))"),
        Conv::OwnedBorrow => format!("{name}.inner.as_ref().expect(\"owned Rust object already consumed\")"),
        Conv::OwnedMove => format!("{name}.inner.take().expect(\"owned Rust object already consumed\")"),
        Conv::Keyed { keyed, key, accessor, borrowed, mutable } => {
            let key = key.as_ref().map(|key| argument(name, key, service, holder_prefix, setup));
            // A reference to the holder's temporary, kept alive for the body; `{handle}` names it.
            let binding = format!("{holder_prefix}{accessor}");
            let holder = format!("let {binding} = &{service}.inner.{accessor}();");
            if !setup.contains(&holder) {
                setup.push(holder);
            }
            let mut rebuilt = keyed.rebuild.replace(HANDLE_PLACEHOLDER, &binding);
            if let Some(key) = key {
                rebuilt = rebuilt.replace(KEY_PLACEHOLDER, &key);
            }
            let fallible = if keyed.fallible { ".map_err(runtime::error)?" } else { "" };
            setup.push(format!("let {}{name} = {rebuilt}{fallible};", if *mutable { "mut " } else { "" }));
            if *borrowed { format!("&{name}") } else { name.to_owned() }
        }
        Conv::Boxed(inner) => format!("Box::new({})", argument(name, inner, service, holder_prefix, setup)),
        Conv::Cow(inner) => format!("std::borrow::Cow::Borrowed({})", argument(name, inner, service, holder_prefix, setup)),
        Conv::Mirror { function, borrowed, fallible } => format!("{}{function}(&{name}){}", if *borrowed { "&" } else { "" }, if *fallible { "?" } else { "" }),
        Conv::Slice { element, borrowed } => {
            if **element == Conv::Same {
                return if *borrowed { format!("{name}.as_slice()") } else { format!("{name}.as_slice().to_vec()") };
            }
            let Some((adapter, fallible)) = element_adapter(element) else { unreachable!("only convertible elements pass lowering") };
            let collect = if fallible { ".collect::<Result<Vec<_>, runtime::Error>>()?" } else { ".collect::<Vec<_>>()" };
            let mut collected = format!("{name}.as_slice().iter(){adapter}{collect}");
            // Borrowed items borrow from the values converted first.
            if let Some(reference) = element_reference(element) {
                setup.push(format!("let {name} = {collected};"));
                collected = format!("{name}.iter(){reference}.collect::<Vec<_>>()");
            }
            if *borrowed { format!("&{collected}") } else { collected }
        }
        Conv::Option(inner) => {
            setup.push(format!("let {name} = {name}.into_option();"));
            // `after` turns the optional value into the reference a borrowed parameter takes.
            let (body, fallible, after) = match inner.as_ref() {
                Conv::Same => ("*value".to_owned(), false, ""),
                Conv::Char => (checked_char("*value"), true, ""),
                Conv::Ref => ("value".to_owned(), false, ""),
                Conv::Str => ("value.as_str()".to_owned(), false, ""),
                Conv::Text => ("value.as_str().to_owned()".to_owned(), false, ""),
                Conv::Bytes => ("value.as_slice()".to_owned(), false, ""),
                Conv::BytesInto => ("value.as_slice().into()".to_owned(), false, ""),
                Conv::BytesOwned => ("value.as_slice().to_vec()".to_owned(), false, ""),
                Conv::BytesFrom { owned, borrowed } => (bytes_from("value", *owned), false, if *borrowed { ".as_ref()" } else { "" }),
                Conv::Parse { try_from, borrowed } => {
                    (format!("{}.map_err(runtime::error)", parse_text("value", *try_from)), true, if *borrowed { ".as_ref()" } else { "" })
                }
                // Coerce the reference inside Some so either &PathBuf or &Path can be passed.
                Conv::Path { borrowed } => ("runtime::path(value)".to_owned(), true, if *borrowed { ".as_ref().map(|value| value as &_)" } else { "" }),
                Conv::Custom { function, borrowed } => (format!("runtime::{function}(value)"), true, if *borrowed { ".as_ref().map(|value| value as &_)" } else { "" }),
                Conv::Mirror { function, fallible, .. } => (format!("{function}(value)"), *fallible, ""),
                Conv::Range { borrowed: false } => ("std::ops::Range { start: value.start, end: value.end }".to_owned(), false, ""),
                Conv::Option(_) => unreachable!("nested options are rejected when lowering"),
                Conv::OsStr | Conv::ParsedBytes { .. } | Conv::Keyed { .. } | Conv::OwnedBorrow | Conv::OptionalOwnedBorrow | Conv::OwnedDeref | Conv::OwnedMut | Conv::OwnedMove | Conv::TextRef | Conv::Boxed(_) | Conv::Cow(_) | Conv::Slice { .. } | Conv::Range { borrowed: true } => {
                    unreachable!("only simple optional parameters pass lowering")
                }
            };
            let mut expression = option_map(name, &body);
            if fallible {
                expression.push_str(".transpose()?");
            }
            expression.push_str(after);
            expression
        }
    }
}

/// The iterator adapter converting each element of a slice, and whether it yields `Result`s; the
/// elements are references to the FFI items, and a borrowed path converts to the path it borrows
/// (see [`element_reference`]). Keyed handles, other borrowed items and bytes built by inference
/// are not lowered.
fn element_adapter(conv: &Conv) -> Option<(String, bool)> {
    Some(match conv {
        Conv::Same => (".copied()".to_owned(), false),
        Conv::Char => (format!(".map(|value| {})", checked_char("*value")), true),
        Conv::Range { borrowed: false } => (".map(|value| std::ops::Range { start: value.start, end: value.end })".to_owned(), false),
        Conv::Str => (".map(|value| value.as_str())".to_owned(), false),
        Conv::Text => (".map(|value| value.as_str().to_owned())".to_owned(), false),
        Conv::Bytes => (".map(|value| value.as_slice())".to_owned(), false),
        Conv::BytesOwned => (".map(|value| value.as_slice().to_vec())".to_owned(), false),
        Conv::Parse { try_from, borrowed: false } => (format!(".map(|value| {}.map_err(runtime::error))", parse_text("value", *try_from)), true),
        Conv::Custom { function, borrowed: false } => (format!(".map(runtime::{function})"), true),
        Conv::Path { .. } => (".map(runtime::path)".to_owned(), true),
        Conv::Mirror { function, fallible, borrowed: false } => (format!(".map({function})"), *fallible),
        _ => return None,
    })
}

/// For a borrowed path item, the adapter borrowing each path [`element_adapter`] converted, once
/// they are collected.
const fn element_reference(conv: &Conv) -> Option<&'static str> {
    match conv {
        Conv::Path { borrowed: true } => Some(".map(std::path::PathBuf::as_path)"),
        _ => None,
    }
}

/// Validate an integer before it is passed into Rust as a Unicode scalar.
fn checked_char(value: &str) -> String {
    format!("char::try_from({value}).map_err(runtime::error)")
}

/// Text in `name` parsed into the parameter's type, by inference.
fn parse_text(name: &str, try_from: bool) -> String {
    if try_from { format!("TryFrom::try_from({name}.as_str())") } else { format!("{name}.as_str().parse()") }
}

/// Bytes in `name` built into the parameter's type, by inference.
fn bytes_from(name: &str, owned: bool) -> String {
    if owned { format!("From::from({name}.as_slice().to_vec())") } else { format!("From::from({name}.as_slice())") }
}

/// Whether a lowered parameter is a keyed handle, directly or wrapped.
fn is_keyed(conv: &Conv) -> bool {
    match conv {
        Conv::Keyed { .. } => true,
        Conv::Boxed(inner) | Conv::Cow(inner) | Conv::Option(inner) => is_keyed(inner),
        _ => false,
    }
}

/// Whether the keyed value (possibly inside a known wrapper) can borrow its handle for one call.
fn call_scoped_key(ty: &Type, conv: &Conv) -> bool {
    if let Type::BorrowedRef { lifetime, type_, .. } = ty {
        return lifetime.as_deref() != Some("'static") && call_scoped_key(type_, conv);
    }
    let Type::ResolvedPath(path) = ty else { return false };
    let Some(args) = path.args.as_deref() else { return true };
    let GenericArgs::AngleBracketed { args, constraints } = args else { return false };
    constraints.is_empty() && args.iter().all(|arg| match arg {
        GenericArg::Lifetime(name) => name != "'static",
        GenericArg::Type(ty) => matches!(conv, Conv::Boxed(inner) | Conv::Cow(inner) | Conv::Option(inner) if call_scoped_key(ty, inner)),
        _ => false,
    })
}

/// A shared borrow of `ty`.
fn borrowed(ty: &Type) -> Type {
    Type::BorrowedRef { lifetime: None, is_mutable: false, type_: Box::new(ty.clone()) }
}

fn text_out(value: &str) -> (String, String) {
    ("ffi::String".to_owned(), format!("ffi::String::from_string({value}.to_string())"))
}

fn bytes_out(value: &str) -> (String, String) {
    ("ffi::Vec<u8>".to_owned(), format!("ffi::Vec::from_vec({value}.to_vec())"))
}

/// The FFI parameter type of a custom carrier.
const fn carrier_in(carrier: Carrier) -> &'static str {
    match carrier {
        Carrier::String => "ffi::String",
        Carrier::Bytes => "ffi::Slice<u8>",
        Carrier::U32 => "u32",
    }
}

/// The FFI result type of a custom carrier.
const fn carrier_out(carrier: Carrier) -> &'static str {
    match carrier {
        Carrier::String => "ffi::String",
        Carrier::Bytes => "ffi::Vec<u8>",
        Carrier::U32 => "u32",
    }
}

fn is_byte(ty: &Type) -> bool {
    matches!(ty, Type::Primitive(name) if name == "u8")
}

/// A surface path without its duplicate suffix.
fn item_path(path: &str) -> &str {
    path.split('#').next().unwrap_or(path)
}

/// The default service prefix used by the FFI macro, including its treatment of capital-letter runs.
fn native_service_prefix(service: &str) -> String {
    let mut prefix = String::new();
    let mut chars = service.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch.is_uppercase() && !prefix.is_empty() && chars.peek().is_some_and(|next| next.is_lowercase()) {
            prefix.push('_');
        }
        prefix.push(ch.to_lowercase().next().unwrap_or(ch));
    }
    prefix
}

/// The free-function name for a surface path, such as `demo_env_agent` for `demo::env::agent`.
fn free_name(path: &str, mirror_member: bool) -> String {
    let parts = item_path(path);
    let base = if mirror_member { parts.split("::").map(snake).collect::<Vec<_>>().join("_") } else { parts.replace("::", "_") };
    path.split_once('#').map_or_else(|| base.clone(), |(_, suffix)| format!("{base}_{suffix}"))
}

/// A usable parameter name.
fn parameter_name(name: &str, index: usize) -> String {
    let valid = !name.is_empty() && name != "_" && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    if valid { escaped(name) } else { format!("arg{index}") }
}

fn fresh_parameter(function: &Function, mut name: String, reserved: &[&str]) -> String {
    while reserved.contains(&name.as_str()) || function.params.iter().enumerate().any(|(i, (param, _))| parameter_name(param, i) == name) {
        name.push('_');
    }
    name
}

/// A factory and its enclosing type must have distinct managed names.
fn factory_name(member: String, destination: &str) -> String {
    if pascal(&member) == destination { format!("from_{member}") } else { member }
}

/// `head_prior_names` becomes `HeadPriorNames`.
fn pascal(name: &str) -> String {
    name.split('_')
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
        })
        .collect()
}

/// `ThreadSafeStore` becomes `thread_safe_store`.
fn snake(name: &str) -> String {
    let mut out = String::new();
    for (index, c) in name.chars().enumerate() {
        if c.is_uppercase() {
            if index > 0 {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::{Custom, Implementations, StructDef, VariantDef};
    use crate::render::tests::{bound, resolved, shared};
    use rustdoc_types::{AssocItemConstraint, AssocItemConstraintKind, GenericArg, GenericArgs, Id, Term, TraitBoundModifier};

    #[test]
    fn vector_requirements_are_typed_and_nested() {
        let mut requirements = ConversionRequirements::default();
        requirements.note_carrier("ffi::Option<ffi::Vec<ffi::Vec<u8>>>");
        requirements.note_carrier("ffi::Vec<u8>");
        assert_eq!(
            requirements.vectors,
            [VectorElement("u8".to_owned()), VectorElement("ffi::Vec<u8>".to_owned())].into(),
            "nested vector helpers are deduplicated even through options"
        );
    }

    #[test]
    fn system_time_respects_existing_type_names_and_mappings() {
        let renderer = Renderer::from_paths([(1, SYSTEM_TIME)]);
        let mappings = BTreeMap::from([("demo::RustSystemTime".to_owned(), Mapping::Owned)]);
        let facts = Implementations::default();
        let classifier = Classifier::new(&renderer, &mappings, &[], &facts);
        let item = function("demo::echo", None, Receiver::None, vec![("time", ty(1))], Some(ty(1)));
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let source = emit(&[&item], &context).unwrap().source;
        assert!(source.contains("pub struct RustSystemTime2 {") && source.contains("time: RustSystemTime2"));
        let custom = Custom { ffi: Carrier::U32, into_rust: "decode_time".to_owned(), into_ffi: "encode_time".to_owned() };
        let mapped = classifier.with(SYSTEM_TIME, Mapping::Custom(custom));
        let source = emit(&[&item], &Context { classifier: &mapped, ..context }).unwrap().source;
        assert!(source.contains("runtime::decode_time") && source.contains("runtime::encode_time"));
        assert!(!source.contains("pub struct RustSystemTime"));
    }

    #[test]
    fn helper_mode_defaults_to_legacy_registration() {
        let r = renderer();
        let mappings = types();
        let impls = Implementations::default();
        let classifier = Classifier::new(&r, &mappings, &[], &impls);
        let function = function("demo::numbers", None, Receiver::None, vec![], Some(generic(15, vec![Type::Primitive("u32".to_owned())])));
        let context = Context { renderer: &r, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let legacy = emit(&[&function], &context).unwrap().source;
        assert!(!legacy.contains(".register(builtins_vec!(u32))"));
        let generated = Context { vector_helpers: VectorHelpers::Generated, ..context };
        let owned = emit(&[&function], &generated).unwrap().source;
        assert!(owned.contains(".register(builtins_vec!(u32))"));
    }
    fn renderer() -> Renderer {
        Renderer::from_paths([
            (1, "alloc::string::String"),
            (2, "std::path::Path"),
            (3, "core::result::Result"),
            (4, "demo::Repo"),
            (5, "demo::Error"),
            (6, "core::convert::AsRef"),
            (7, "bstr::bstr::BStr"),
            (8, "core::option::Option"),
            (9, "bstr::bstring::BString"),
            (10, "demo::ThreadSafeRepo"),
            (11, "demo::Oid"),
            (12, "demo::Commit"),
            (13, "alloc::boxed::Box"),
            (14, "alloc::borrow::Cow"),
            (15, "alloc::vec::Vec"),
            (16, "demo::Mode"),
            (17, "demo::inner::Event"),
            (18, "demo::Shape"),
            (19, "demo::Stats"),
            (20, "demo::Label"),
            (21, "demo::Name"),
            (22, "demo::Tag"),
            (23, "demo::Blob"),
            (24, "demo::Chunk"),
            (25, "demo::Opaque"),
            (26, "other::Ext"),
            (27, "demo::Head"),
            (28, "core::iter::traits::collect::IntoIterator"),
            (29, "core::convert::Into"),
            (30, "core::iter::traits::iterator::Iterator"),
            (31, "demo::Span"),
        ])
    }

    fn ty(id: u32) -> Type {
        resolved(id, Vec::new())
    }

    fn generic(id: u32, args: Vec<Type>) -> Type {
        resolved(id, args.into_iter().map(GenericArg::Type).collect())
    }

    fn function(path: &str, owner: Option<&str>, receiver: Receiver, params: Vec<(&str, Type)>, output: Option<Type>) -> Function {
        Function {
            path: path.to_owned(),
            name: last_segment(path).to_owned(),
            owner: owner.map(str::to_owned),
            owner_public: owner.map(str::to_owned),
            deref_owner: None,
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

    /// Two handle types, bstr's byte strings, a custom object id, a commit keyed by it and a
    /// keyless head.
    fn types() -> BTreeMap<String, Mapping> {
        let oid = Mapping::Custom(Custom { ffi: Carrier::String, into_rust: "oid".to_owned(), into_ffi: "oid_out".to_owned() });
        let commit = Mapping::Keyed(Keyed {
            handle: "demo::Repo".to_owned(),
            key: Some("demo::Oid".to_owned()),
            rebuild: "{handle}.find_commit({key})".to_owned(),
            fallible: true,
            key_of: Some("{value}.id".to_owned()),
            name: "demo::Commit".to_owned(),
        });
        let head = Mapping::Keyed(Keyed {
            handle: "demo::Repo".to_owned(),
            key: None,
            rebuild: "{handle}.head()".to_owned(),
            fallible: true,
            key_of: None,
            name: "demo::Head".to_owned(),
        });
        [
            ("demo::Commit", commit),
            ("demo::Head", head),
            ("demo::Repo", Mapping::Handle),
            ("demo::ThreadSafeRepo", Mapping::Handle),
            ("bstr::bstr::BStr", Mapping::Bytes),
            ("bstr::bstring::BString", Mapping::Bytes),
            ("demo::Oid", oid),
        ]
        .into_iter()
        .map(|(path, mapping)| (path.to_owned(), mapping))
        .collect()
    }

    fn facade(functions: &[Function]) -> Facade {
        facade_with(functions, &Implementations::default())
    }

    fn unit(name: &str) -> VariantDef {
        VariantDef { name: name.to_owned(), discriminant: None, fields: VariantFields::Unit, constructible: true }
    }

    /// A fieldless enum with an explicit discriminant and an empty tuple variant, an open data enum
    /// and a data enum whose payload the emitter does not lower yet.
    fn enums() -> Implementations {
        let mode = EnumDef {
            public: "demo::Mode".to_owned(),
            call_lifetimes: Vec::new(),
            variants: vec![unit("Read"), VariantDef { discriminant: Some("5".to_owned()), ..unit("Write") }, VariantDef { fields: VariantFields::Tuple(Vec::new()), ..unit("Admin") }],
            open: false,
            generic: false,
        };
        let event = EnumDef {
            public: "demo::Event".to_owned(),
            call_lifetimes: Vec::new(),
            variants: vec![
                VariantDef { fields: VariantFields::Tuple(vec![Type::Primitive("u32".to_owned()), ty(11)]), ..unit("Opened") },
                VariantDef { fields: VariantFields::Named(vec![("from".to_owned(), ty(1)), ("type".to_owned(), ty(16))]), ..unit("Renamed") },
                unit("Closed"),
            ],
            open: true,
            generic: false,
        };
        let shape = EnumDef { public: "demo::Shape".to_owned(), call_lifetimes: Vec::new(), variants: vec![VariantDef { fields: VariantFields::Tuple(vec![generic(15, vec![ty(1)])]), ..unit("Maybe") }], open: false, generic: false };
        Implementations::default().with_root("demo").with_enum("demo::Mode", mode).with_enum("demo::inner::Event", event).with_enum("demo::Shape", shape)
    }

    /// The enums plus a record with a keyword field, an enum and an option, and a borrowed view.
    fn records() -> Implementations {
        let field = |name: &str, ty: Type| (name.to_owned(), ty);
        let stats = StructDef {
            public: "demo::Stats".to_owned(),
            fields: vec![field("count", Type::Primitive("u32".to_owned())), field("type", ty(1)), field("mode", ty(16)), field("note", generic(8, vec![ty(1)]))],
            borrows: false,
            call_lifetime: None,
            sole_type_parameter: None,
            constructible: true,
            generic: false,
        };
        let field_ref = |ty| Type::BorrowedRef { lifetime: Some("'a".to_owned()), is_mutable: false, type_: Box::new(ty) };
        let bytes = field_ref(Type::Slice(Box::new(Type::Primitive("u8".to_owned()))));
        let label = StructDef {
            public: "demo::Label".to_owned(),
            fields: vec![field("text", field_ref(Type::Primitive("str".to_owned()))), field("data", bytes)],
            borrows: true,
            call_lifetime: Some("'a".to_owned()),
            sole_type_parameter: None,
            constructible: true,
            generic: false,
        };
        enums().with_struct("demo::Stats", stats).with_struct("demo::Label", label)
    }

    fn facade_with(functions: &[Function], implementations: &Implementations) -> Facade {
        let renderer = renderer();
        let types = types();
        let classifier = Classifier::new(&renderer, &types, &[], implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let functions: Vec<&Function> = functions.iter().collect();
        emit(&functions, &context).expect("the functions lower")
    }

    #[test]
    fn borrowed_enum_getters_require_constructible_call_local_fields() {
        let renderer = renderer();
        let types = types();
        let getter = function("demo::Event::size", Some("demo::Event"), Receiver::Shared, vec![], Some(Type::Primitive("u32".into())));
        for (lifetime, mutable, constructible, general, accepted) in [
            ("'data", false, true, true, true),
            ("'static", false, true, true, false),
            ("'data", true, true, true, false),
            ("'data", false, false, true, false),
            ("'data", false, true, false, false),
        ] {
            let ty = Type::BorrowedRef { lifetime: Some(lifetime.into()), is_mutable: mutable, type_: Box::new(Type::Primitive("str".into())) };
            let def = EnumDef { public: "demo::Event".into(), call_lifetimes: vec!["'data".into()], generic: false, open: false,
                variants: vec![VariantDef { fields: VariantFields::Tuple(vec![ty]), constructible, ..unit("Text") }] };
            let facts = Implementations::default().with_root("demo").with_enum("demo::Event", def);
            let classifier = Classifier::new(&renderer, &types, &[], &facts);
            let ctx = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
            let f = Function { scoped_receiver: general, ..getter.clone() };
            let result = emit(&[&f], &ctx);
            assert_eq!(result.is_ok(), accepted);
            if let Ok(facade) = result {
                assert!(facade.source.contains("fn with_event<T>(value: &Event, read: impl FnOnce(demo::Event<'_>)"));
                assert!(facade.source.contains("field0.as_str()"));
            }
        }
    }

    #[test]
    fn dependency_queries_require_a_selected_mirror_and_yield_existing_exports() {
        let mut facts = enums();
        let owner = "demo::Mode";
        let queries = ["read", "destroy", "size", "active"].map(|name| {
            function(&format!("{owner}::{name}"), Some(owner), Receiver::Shared, Vec::new(), Some(Type::Primitive("bool".to_owned())))
        });
        facts.dependency_inherent.insert(owner.to_owned(), queries.into());
        let renderer = renderer();
        let types = BTreeMap::from([("demo::DemoMode".to_owned(), Mapping::Handle)]);
        let classifier = Classifier::new(&renderer, &types, &[], &facts);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let free = function("demo::mode_size", None, Receiver::None, Vec::new(), None);
        let service = function("demo::DemoMode::read", Some("demo::DemoMode"), Receiver::Shared, Vec::new(), None);
        let producer = function("demo::mode", None, Receiver::None, Vec::new(), Some(ty(16)));
        let absent = emit(&[&free, &service], &context).unwrap().source;
        assert!(!absent.contains("Wraps `demo::Mode::"));
        let source = emit(&[&free, &service, &producer], &context).unwrap().source;
        assert!(source.contains("Wraps `demo::Mode::active`"));
        for name in ["read", "destroy", "size"] {
            assert!(!source.contains(&format!("Wraps `demo::Mode::{name}`")));
        }
    }

    #[test]
    fn factory_only_selection_registers_its_source_and_owned_service() {
        let renderer = Renderer::from_paths([(1, "demo::Repo"), (2, "demo::produced::Settings")]);
        let mut mappings = types();
        mappings.insert("demo::produced::Settings".to_owned(), Mapping::Owned);
        let implementations = Implementations::default();
        let classifier = Classifier::new(&renderer, &mappings, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        for (owner, method) in [("demo::Repo", "repo_settings"), ("demo::Head", "head_settings")] {
            let factory = function(&format!("{owner}::settings"), Some(owner), Receiver::Shared, Vec::new(), Some(resolved(2, Vec::new())));
            assert_eq!(classifier.classify(&factory).class, Class::Automatic);
            let source = emit(&[&factory], &context).unwrap().source;
            assert!(source.contains("pub struct Repo {"), "{source}");
            assert!(source.contains("pub struct ProducedSettings { inner: Option<demo::produced::Settings> }"), "{source}");
            assert!(source.contains(&format!("pub fn {method}(source_: &Repo) -> ffi::Result<Self, runtime::Error>")), "{source}");
            assert!(source.contains(".register(service!(Repo))"), "{source}");
            assert!(source.contains(".register(service!(ProducedSettings))"), "{source}");
        }
    }
    #[test]
    fn borrowed_owned_values_cross_as_typed_service_parameters() {
        let renderer = Renderer::from_paths([(1, "demo::Options"), (2, "demo::Repo")]);
        let types = BTreeMap::from([
            ("demo::Options".to_owned(), Mapping::Owned),
            ("demo::Repo".to_owned(), Mapping::Handle),
        ]);
        let implementations = Implementations::default();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let borrowed_options = shared(ty(1));
        let inspect = function(
            "demo::inspect", None, Receiver::None,
            vec![("options", borrowed_options.clone())], Some(Type::Primitive("bool".to_owned())),
        );
        let repo = function(
            "demo::Repo::inspect", Some("demo::Repo"), Receiver::Shared,
            vec![("options", borrowed_options.clone())], Some(Type::Primitive("bool".to_owned())),
        );
        let construct = function(
            "demo::Options::new", Some("demo::Options"), Receiver::None,
            Vec::new(), Some(Type::Generic("Self".to_owned())),
        );
        let compare = function(
            "demo::Options::same_as", Some("demo::Options"), Receiver::Shared,
            vec![("other", borrowed_options.clone())], Some(Type::Primitive("bool".to_owned())),
        );
        let fluent = function(
            "demo::Options::enable", Some("demo::Options"), Receiver::Exclusive, Vec::new(),
            Some(Type::BorrowedRef {
                lifetime: None, is_mutable: true, type_: Box::new(Type::Generic("Self".to_owned())),
            }),
        );
        for item in [&inspect, &repo, &construct, &compare, &fluent] {
            assert_eq!(classifier.classify(item).class, Class::Automatic, "{}", item.path);
        }
        let by_value = function(
            "demo::takes_value", None, Receiver::None, vec![("options", ty(1))], None,
        );
        assert_eq!(classifier.classify(&by_value).class, Class::Automatic, "a by-value owned service crosses with explicit move metadata");
        let returning_borrow = function("demo::returns_borrow", None, Receiver::None, Vec::new(), Some(borrowed_options));
        assert_eq!(classifier.classify(&returning_borrow).class, Class::Decision, "a borrowed result must not escape without its owner");

        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let source = emit(&[&inspect, &repo, &construct, &compare, &fluent], &context).unwrap().source;
        assert!(source.contains("pub fn demo_inspect(options: &Options) -> ffi::Result<bool, runtime::Error>"), "{source}");
        assert!(source.contains("demo::inspect(options.inner.as_ref().expect("), "{source}");
        assert!(source.contains("pub fn inspect(&self, options: &Options) -> ffi::Result<bool, runtime::Error>"), "{source}");
        assert!(source.contains("pub fn same_as(&self, other: &Options) -> ffi::Result<bool, runtime::Error>"), "{source}");
        assert!(source.contains("pub fn enable(&mut self) -> ffi::Result<(), runtime::Error>"), "{source}");
        assert!(source.contains("pub struct Options { inner: Option<demo::Options> }"), "{source}");
        assert_eq!(source.matches(".register(service!(Options))").count(), 1, "the owned service is registered once");

        let consumed = emit(&[&by_value], &context).unwrap().source;
        assert!(consumed.contains("#[ffi(consume = \"options\")]"), "{consumed}");
        assert!(consumed.contains("pub fn demo_takes_value(options: &mut Options)"), "{consumed}");
        let only_reference = emit(&[&inspect], &context).unwrap().source;
        assert!(only_reference.contains("pub struct Options { inner: Option<demo::Options> }"), "{only_reference}");
        assert!(only_reference.contains(".register(service!(Options))"), "{only_reference}");
    }
    #[test]
    fn owned_builder_is_a_persistent_opaque_service() {
        let renderer = Renderer::from_paths([(1, "demo::open::Options")]);
        let types = BTreeMap::from([("demo::open::Options".to_owned(), Mapping::Owned)]);
        let implementations = Implementations::default();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let isolated = function(
            "demo::open::Options::isolated", Some("demo::open::Options"),
            Receiver::None, Vec::new(), Some(Type::Generic("Self".to_owned())),
        );
        let toggle = function(
            "demo::open::Options::bail_if_untrusted", Some("demo::open::Options"),
            Receiver::Value, vec![("toggle", Type::Primitive("bool".to_owned()))], Some(Type::Generic("Self".to_owned())),
        );
        let slots = function(
            "demo::open::Options::slots", Some("demo::open::Options"),
            Receiver::Shared, Vec::new(), Some(Type::Primitive("u32".to_owned())),
        );
        let reset = function(
            "demo::open::Options::reset", Some("demo::open::Options"),
            Receiver::Exclusive, Vec::new(), None,
        );
        let consume = function(
            "demo::open::Options::open", Some("demo::open::Options"),
            Receiver::Value, Vec::new(), Some(Type::Primitive("u32".to_owned())),
        );
        for item in [&isolated, &toggle, &slots, &reset] {
            assert_eq!(classifier.classify(item).class, Class::Automatic, "{}", item.path);
        }
        assert_eq!(classifier.classify(&consume).class, Class::Decision, "consuming the object for another return type is not safe");
        let ctx = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let source = emit(&[&isolated, &toggle, &slots, &reset], &ctx).unwrap().source;
        assert!(source.contains("pub struct OpenOptions { inner: Option<demo::open::Options> }"), "{source}");
        assert!(source.contains("pub fn isolated() -> ffi::Result<Self, runtime::Error>"), "{source}");
        assert!(source.contains("Self { inner: Some(demo::open::Options::isolated()) }"), "{source}");
        assert!(source.contains("pub fn bail_if_untrusted(&mut self, toggle: bool) -> ffi::Result<(), runtime::Error>"), "{source}");
        assert!(source.contains("self.inner = Some(previous.bail_if_untrusted(toggle))"), "{source}");
        assert!(source.contains("pub fn slots(&self) -> ffi::Result<u32, runtime::Error>"), "{source}");
        assert!(source.contains("pub fn reset(&mut self) -> ffi::Result<(), runtime::Error>"), "{source}");
        assert!(source.contains(".register(service!(OpenOptions))"), "{source}");
        assert_eq!(serde_json::from_str::<Mapping>(r#""owned""#).unwrap(), Mapping::Owned);
    }
    #[test]
    fn enums_cross_as_mirrors() {
        let mode = function("demo::Repo::mode", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(ty(16)));
        let set_mode = function("demo::Repo::set_mode", Some("demo::Repo"), Receiver::Shared, vec![("mode", ty(16)), ("fallback", generic(8, vec![ty(16)]))], None);
        let event = function("demo::Repo::last_event", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(generic(8, vec![ty(17)])));
        let source = facade_with(&[mode, set_mode, event], &enums()).source;
        assert!(source.contains("/// Mirrors `demo::Mode`.\n#[ffi]\n#[derive(Clone)]\npub enum Mode {\n    Read,\n    Write = 5,\n    Admin,\n}\n"), "{source}");
        assert!(source.contains("fn to_mode(value: &demo::Mode) -> Result<Mode, runtime::Error> {\n    Ok(match value {\n        demo::Mode::Read => Mode::Read,\n        demo::Mode::Write => Mode::Write,\n        demo::Mode::Admin() => Mode::Admin,\n    })\n}\n"), "{source}");
        assert!(source.contains("fn from_mode(value: &Mode) -> demo::Mode {\n    match value {\n        Mode::Read => demo::Mode::Read,\n        Mode::Write => demo::Mode::Write,\n        Mode::Admin => demo::Mode::Admin(),\n    }\n}\n"), "{source}");
        assert!(source.contains("pub enum Event {\n    Opened(u32, ffi::String),\n    Renamed { from_: ffi::String, type_: Mode },\n    Closed,\n}\n"), "`from` is a name interoptopus forbids: {source}");
        assert!(source.contains("        demo::Event::Opened(field0, field1, ..) => Event::Opened(*field0, runtime::oid_out(&field1)),\n"), "{source}");
        assert!(source.contains("        demo::Event::Renamed { from: field0, r#type: field1, .. } => Event::Renamed { from_: ffi::String::from_string(field0.to_string()), type_: to_mode(&field1)? },\n"), "{source}");
        assert!(source.contains("        _ => return Err(runtime::error(UnknownVariant(\"demo::Event\"))),\n"), "an open enum falls back: {source}");
        assert!(source.contains("struct UnknownVariant(&'static str);"), "{source}");
        assert!(source.contains("Ok(to_mode(&self.inner.repo().mode())?)"), "{source}");
        assert!(source.contains("pub fn set_mode(&self, mode: Mode, fallback: ffi::Option<Mode>)"), "{source}");
        assert!(source.contains("self.inner.repo().set_mode(from_mode(&mode), fallback.as_ref().map(from_mode))"), "{source}");
        assert!(source.contains("Ok(ffi::Option::from(self.inner.repo().last_event().map(|value| Ok::<_, runtime::Error>(to_event(&value)?)).transpose()?))"), "{source}");
    }

    #[test]
    fn structs_cross_as_mirrors() {
        let stats = function("demo::Repo::stats", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(ty(19)));
        let set_stats = function("demo::Repo::set_stats", Some("demo::Repo"), Receiver::Shared, vec![("stats", ty(19))], None);
        let label = function("demo::Repo::label", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(ty(20)));
        let source = facade_with(&[stats, set_stats, label], &records()).source;
        assert!(source.contains("/// Mirrors `demo::Stats`.\n#[ffi]\n#[derive(Clone)]\npub struct Stats {\n    pub count: u32,\n    pub type_: ffi::String,\n    pub mode: Mode,\n    pub note: ffi::Option<ffi::String>,\n}\n"), "{source}");
        assert!(source.contains("fn to_stats(value: &demo::Stats) -> Result<Stats, runtime::Error> {\n    let demo::Stats { count: field0, r#type: field1, mode: field2, note: field3, .. } = value;\n    Ok(Stats { count: *field0, type_: ffi::String::from_string(field1.to_string()), mode: to_mode(&field2)?, note: ffi::Option::from(field3.as_ref().map(|value| ffi::String::from_string(value.to_string()))) })\n}\n"), "{source}");
        assert!(source.contains("fn from_stats(value: &Stats) -> demo::Stats {\n    let Stats { count: field0, type_: field1, mode: field2, note: field3 } = value;\n    demo::Stats { count: *field0, r#type: field1.as_str().to_owned(), mode: from_mode(field2), note: field3.as_ref().map(|value| value.as_str().to_owned()) }\n}\n"), "{source}");
        assert!(source.contains("pub struct Label {\n    pub text: ffi::String,\n    pub data: ffi::Vec<u8>,\n}\n"), "{source}");
        assert!(source.contains("    let demo::Label { text: field0, data: field1, .. } = value;\n    Ok(Label { text: ffi::String::from_string(field0.to_string()), data: ffi::Vec::from_vec(field1.to_vec()) })\n"), "{source}");
        assert!(!source.contains("fn from_label"), "a return-only use needs only the output conversion: {source}");
        assert!(source.contains("Ok(to_stats(&self.inner.repo().stats())?)"), "{source}");
        assert!(source.contains("self.inner.repo().set_stats(from_stats(&stats))"), "{source}");
    }

    #[test]
    fn string_and_bytes_mappings_convert_through_trait_evidence() {
        let mut types = types();
        for (path, mapping) in [
            ("demo::Name", Mapping::String),
            ("demo::Tag", Mapping::String),
            ("demo::Blob", Mapping::Bytes),
            ("demo::Chunk", Mapping::Bytes),
            ("demo::Opaque", Mapping::String),
            ("other::Ext", Mapping::String),
            ("demo::Label", Mapping::String),
        ] {
            types.insert(path.to_owned(), mapping);
        }
        let implementations = Implementations::from_pairs([
            (FROM_STR, "demo::Name"),
            (DISPLAY, "demo::Name"),
            (TRY_FROM_STR, "demo::Tag"),
            (TRY_FROM_STR, "&demo::Label"),
            (FROM_BYTES, "demo::Blob"),
            (AS_REF_BYTES, "demo::Blob"),
            (FROM_BYTE_VEC, "demo::Chunk"),
        ])
        .with_facts([("demo::Chunk", "[u8]")], &[])
        .with_crate("demo");
        let renderer = renderer();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let repo = |name: &str, params: Vec<(&str, Type)>, output: Option<Type>| function(&format!("demo::Repo::{name}"), Some("demo::Repo"), Receiver::Shared, params, output);
        let functions = [
            repo("relabel", vec![("name", ty(21)), ("tag", shared(ty(22))), ("fallback", generic(8, vec![ty(21)]))], Some(ty(21))),
            repo("store", vec![("blob", shared(ty(23))), ("chunk", ty(24))], Some(ty(23))),
            repo("chunk", Vec::new(), Some(ty(24))),
            repo("external", vec![("ext", ty(26))], Some(ty(26))),
            repo("retag", vec![("label", shared(ty(20)))], None),
        ];
        let functions: Vec<&Function> = functions.iter().collect();
        let source = emit(&functions, &context).expect("the functions lower").source;
        assert!(source.contains("self.inner.repo().retag(TryFrom::try_from(label.as_str()).map_err(runtime::error)?)"), "a reference that parses text itself is built without a borrow: {source}");
        assert!(source.contains("self.inner.repo().relabel(name.as_str().parse().map_err(runtime::error)?, &TryFrom::try_from(tag.as_str()).map_err(runtime::error)?, fallback.as_ref().map(|value| value.as_str().parse().map_err(runtime::error)).transpose()?).to_string()"), "{source}");
        assert!(source.contains("Ok(ffi::Vec::from_vec(AsRef::<[u8]>::as_ref(&self.inner.repo().store(&From::from(blob.as_slice()), From::from(chunk.as_slice().to_vec()))).to_vec()))"), "{source}");
        assert!(source.contains("Ok(ffi::Vec::from_vec(self.inner.repo().chunk().to_vec()))"), "a `Deref` to bytes: {source}");
        assert!(source.contains("Ok(ffi::String::from_string(self.inner.repo().external(ext.as_str().parse().map_err(runtime::error)?).to_string()))"), "a crate without rustdoc is assumed to parse: {source}");
        let opaque_in = repo("opaque", vec![("value", ty(25))], None);
        let opaque_out = repo("opaque_out", Vec::new(), Some(ty(25)));
        for (function, missing) in [(opaque_in, "implements neither `FromStr` nor `TryFrom<&str>`"), (opaque_out, "does not implement `Display`")] {
            let verdict = verdict(&function, &context);
            assert_eq!(verdict.reasons[0].category, crate::classify::Category::Lowering, "{verdict:?}");
            assert!(verdict.reasons[0].detail.contains(missing), "{verdict:?}");
        }
    }

    #[test]
    fn unlowered_enum_payloads_are_decisions() {
        let renderer = renderer();
        let types = types();
        let implementations = enums();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let reshape = function("demo::Repo::reshape", Some("demo::Repo"), Receiver::Shared, vec![("shape", ty(18))], None);
        let shape = function("demo::Repo::shape", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(ty(18)));
        assert_eq!(classifier.classify(&reshape).class, Class::Automatic, "the classifier passes `reshape`");
        let reshaped = verdict(&reshape, &context);
        assert_eq!(reshaped.reasons[0].category, crate::classify::Category::Lowering, "{reshaped:?}");
        assert!(reshaped.reasons[0].detail.contains("`demo::Shape`, variant `Maybe`"), "a `Vec` payload cannot be built back: {reshaped:?}");
        assert_eq!(verdict(&shape, &context).class, Class::Automatic, "a `Vec` payload crosses as a result");
    }

    #[test]
    fn enum_parameters_with_data_are_built_back_from_their_mirrors() {
        let renderer = renderer();
        let types = types();
        let implementations = enums();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let replay = function("demo::Repo::replay", Some("demo::Repo"), Receiver::Shared, vec![("event", ty(17))], None);
        let source = emit(&[&replay], &context).expect("the function lowers").source;
        assert!(source.contains("self.inner.repo().replay(from_event(&event_)?)"), "a payload that parses makes the conversion fallible: {source}");
        assert!(source.contains("fn from_event(value: &Event) -> Result<demo::Event, runtime::Error> {\n    Ok(match value {\n"), "{source}");
        assert!(source.contains("        Event::Opened(field0, field1) => demo::Event::Opened(*field0, runtime::oid(field1)?),\n"), "{source}");
        assert!(source.contains("        Event::Renamed { from_: field0, type_: field1 } => demo::Event::Renamed { from: field0.as_str().to_owned(), r#type: from_mode(field1) },\n"), "{source}");
        assert!(source.contains("        Event::Closed => demo::Event::Closed,\n    })\n}\n"), "{source}");
        assert!(source.contains("fn from_mode(value: &Mode) -> demo::Mode {\n    match value {\n"), "a nested mirror without parsed payloads stays infallible: {source}");
    }

    #[test]
    fn cow_payloads_convert_like_what_they_borrow() {
        let name = EnumDef {
            public: "demo::Name".to_owned(),
            call_lifetimes: Vec::new(),
            variants: vec![
                VariantDef { fields: VariantFields::Tuple(vec![generic(14, vec![ty(7)])]), ..unit("Symbol") },
                VariantDef { fields: VariantFields::Tuple(vec![generic(14, vec![Type::Primitive("str".to_owned())])]), ..unit("Url") },
            ],
            open: false,
            generic: false,
        };
        let implementations = Implementations::default().with_root("demo").with_enum("demo::Name", name);
        let remote = function("demo::Repo::remote_name", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(generic(8, vec![ty(21)])));
        let source = facade_with(&[remote], &implementations).source;
        assert!(source.contains("pub enum Name {\n    Symbol(ffi::Vec<u8>),\n    Url(ffi::String),\n}\n"), "{source}");
        assert!(source.contains("        demo::Name::Symbol(field0, ..) => Name::Symbol(ffi::Vec::from_vec(field0.to_vec())),\n"), "{source}");
        assert!(source.contains("        demo::Name::Url(field0, ..) => Name::Url(ffi::String::from_string(field0.to_string())),\n"), "{source}");
    }

    #[test]
    fn records_with_parsed_fields_are_built_back_fallibly() {
        let renderer = renderer();
        let types = types();
        let stats = StructDef {
            public: "demo::Stats".to_owned(),
            fields: vec![("id".to_owned(), ty(11)), ("parent".to_owned(), generic(8, vec![ty(11)]))],
            borrows: false,
            call_lifetime: None,
            sole_type_parameter: None,
            constructible: true,
            generic: false,
        };
        let implementations = Implementations::default().with_root("demo").with_struct("demo::Stats", stats);
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let record = function("demo::Repo::record", Some("demo::Repo"), Receiver::Shared, vec![("stats", ty(19))], None);
        let source = emit(&[&record], &context).expect("the function lowers").source;
        assert!(source.contains("self.inner.repo().record(from_stats(&stats)?)"), "{source}");
        assert!(
            source.contains("fn from_stats(value: &Stats) -> Result<demo::Stats, runtime::Error> {\n    let Stats { id: field0, parent: field1 } = value;\n    Ok(demo::Stats { id: runtime::oid(field0)?, parent: field1.as_ref().map(runtime::oid).transpose()? })\n}\n"),
            "{source}"
        );
    }

    #[test]
    fn cloning_a_reference_does_not_make_a_runtime_handle_factory() {
        let renderer = renderer();
        let types = types();
        let facts = Implementations::from_pairs([("core::clone::Clone", "&demo::Repo")]);
        let classifier = Classifier::new(&renderer, &types, &[], &facts);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let get = function("demo::Commit::repo", Some("demo::Commit"), Receiver::Shared, vec![], Some(shared(ty(4))));
        assert_eq!(verdict(&get, &context).class, Class::Decision);
    }

    #[test]
    fn keyed_handles_cross_as_keys_and_are_rebuilt_per_call() {
        let tree = function("demo::Commit::tree", Some("demo::Commit"), Receiver::Shared, Vec::new(), Some(generic(3, vec![ty(12), ty(5)])));
        let detach = function("demo::Commit::detach", Some("demo::Commit"), Receiver::Value, Vec::new(), Some(ty(11)));
        let head = function("demo::Repo::head_commit", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(generic(8, vec![ty(12)])));
        let describe = function("demo::Repo::describe", Some("demo::Repo"), Receiver::Shared, vec![("commit", shared(ty(12)))], Some(ty(1)));
        let free = function("demo::describe", None, Receiver::None, vec![("commit", shared(ty(12)))], Some(ty(1)));
        let constructor = function("demo::reopen", None, Receiver::None, vec![("commit", ty(12))], Some(ty(4)));
        let facade = facade(&[tree, detach, head, describe, free, constructor]);
        let source = &facade.source;
        assert!(source.contains("    pub fn commit_tree(&self, commit_key: ffi::String) -> ffi::Result<ffi::String, runtime::Error> {\n        finish(|| {\n            let repo = &self.inner.repo();\n            let commit_key = repo.find_commit(runtime::oid(&commit_key)?).map_err(runtime::error)?;\n            Ok(runtime::oid_out(&(commit_key.tree().map_err(runtime::error)?).id))\n"), "{source}");
        assert!(source.contains("Ok(runtime::oid_out(&commit_key.detach()))"), "by-value methods consume the rebuilt value: {source}");
        assert!(source.contains("Ok(ffi::Option::from(self.inner.repo().head_commit().map(|value| runtime::oid_out(&(value).id))))"), "{source}");
        assert!(source.contains("            let commit = repo.find_commit(runtime::oid(&commit)?).map_err(runtime::error)?;\n            Ok(ffi::String::from_string(repo.describe(&commit).to_string()))\n"), "keyed parameters reuse the handle they were rebuilt from: {source}");
        assert!(source.contains("pub fn demo_describe(&self, commit: ffi::String)") && source.contains("demo::describe(&commit)"), "{source}");
        assert!(facade.dropped.iter().any(|(path, why)| path == "demo::reopen" && why.contains("constructs a service")), "{:?}", facade.dropped);
    }

    /// `impl IntoIterator<Item = item>`.
    fn iterable(item: Type) -> Type {
        with_item(28, "IntoIterator", item)
    }

    /// `impl Iterator<Item = item>`.
    fn iterator(item: Type) -> Type {
        with_item(30, "Iterator", item)
    }

    /// `impl Trait<Item = item>`, for the trait the path id `id` names.
    fn with_item(id: u32, name: &str, item: Type) -> Type {
        let constraint = AssocItemConstraint { name: "Item".to_owned(), args: None, binding: AssocItemConstraintKind::Equality(Term::Type(item)) };
        let trait_ = Path { path: name.to_owned(), id: Id(id), args: Some(Box::new(GenericArgs::AngleBracketed { args: Vec::new(), constraints: vec![constraint] })) };
        Type::ImplTrait(vec![GenericBound::TraitBound { trait_, generic_params: Vec::new(), modifier: TraitBoundModifier::None }])
    }

    #[test]
    fn iterables_cross_as_slices_of_their_items() {
        let ids = iterable(Type::ImplTrait(vec![bound(29, vec![GenericArg::Type(ty(11))])]));
        let merge = function("demo::Repo::merge", Some("demo::Repo"), Receiver::Shared, vec![("ids", ids)], None);
        let source = facade(&[merge]).source;
        assert!(source.contains("pub fn merge(&self, ids: ffi::Slice<ffi::String>)"), "{source}");
        assert!(source.contains("self.inner.repo().merge(ids.as_slice().iter().map(runtime::oid).collect::<Result<Vec<_>, runtime::Error>>()?)"), "{source}");
        let renderer = renderer();
        let types = types();
        let implementations = records();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let patterns = iterable(Type::ImplTrait(vec![bound(6, vec![GenericArg::Type(ty(7))])]));
        let stage = function("demo::Repo::stage", Some("demo::Repo"), Receiver::Shared, vec![("patterns", patterns)], None);
        assert_eq!(verdict(&stage, &context).class, Class::Automatic, "byte items cross as nested slices");
        let checkout = function("demo::Repo::checkout", Some("demo::Repo"), Receiver::Shared, vec![("paths", shared(Type::Slice(Box::new(shared(ty(2))))))], None);
        let bases = function("demo::Repo::bases", Some("demo::Repo"), Receiver::Shared, vec![("ids", shared(Type::Slice(Box::new(ty(11)))))], None);
        let save = function("demo::Repo::save", Some("demo::Repo"), Receiver::Shared, vec![("stats", generic(15, vec![ty(19)]))], None);
        let source = emit(&[&stage, &checkout, &bases, &save], &context).expect("the functions lower").source;
        assert!(source.contains("pub fn stage(&self, patterns: ffi::Slice<ffi::Slice<u8>>)"), "{source}");
        assert!(source.contains("self.inner.repo().stage(patterns.as_slice().iter().map(|value| value.as_slice()).collect::<Vec<_>>())"), "{source}");
        assert!(
            source.contains("            let paths = paths.as_slice().iter().map(runtime::path).collect::<Result<Vec<_>, runtime::Error>>()?;\n            Ok(self.inner.repo().checkout(&paths.iter().map(std::path::PathBuf::as_path).collect::<Vec<_>>()))\n"),
            "borrowed paths borrow from the paths converted first: {source}"
        );
        assert!(source.contains("self.inner.repo().bases(&ids.as_slice().iter().map(runtime::oid).collect::<Result<Vec<_>, runtime::Error>>()?)"), "a slice parameter borrows the collected values: {source}");
        assert!(source.contains("pub fn save(&self, stats: ffi::Slice<Stats>)"), "{source}");
        assert!(source.contains("self.inner.repo().save(stats.as_slice().iter().map(from_stats).collect::<Vec<_>>())"), "a `Vec` of mirrors: {source}");
    }

    #[test]
    fn records_leave_out_the_handle_and_tuples_cross_as_records() {
        let mut types = types();
        let size = Mapping::Custom(Custom { ffi: Carrier::U32, into_rust: "size".to_owned(), into_ffi: "size_out".to_owned() });
        types.insert("demo::Opaque".to_owned(), size);
        let field = |name: &str, ty: Type| (name.to_owned(), ty);
        let chunk = StructDef {
            public: "demo::Chunk".to_owned(),
            fields: vec![field("size", ty(25)), field("names", generic(15, vec![ty(1)])), field("repo", shared(ty(4)))],
            borrows: true,
            call_lifetime: None,
            sole_type_parameter: None,
            constructible: true,
            generic: false,
        };
        let implementations = records().with_struct("demo::Chunk", chunk);
        let renderer = renderer();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let chunk = function("demo::Repo::chunk", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(ty(24)));
        let store = function("demo::Repo::store", Some("demo::Repo"), Receiver::Shared, vec![("chunk", ty(24))], None);
        let pairs = function("demo::Repo::pairs", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(generic(15, vec![Type::Tuple(vec![ty(25), ty(16)])])));
        assert_eq!(verdict(&chunk, &context).class, Class::Automatic, "a result leaves the handle out");
        assert!(verdict(&store, &context).reasons[0].detail.ends_with("demo::Chunk: field `repo` holds the runtime handle"), "a parameter cannot be built without it");
        let source = emit(&[&chunk, &pairs], &context).expect("the functions lower").source;
        assert!(source.contains("pub struct Chunk {\n    pub size: u32,\n    pub names: ffi::Vec<ffi::String>,\n}\n"), "{source}");
        assert!(
            source.contains("    let demo::Chunk { size: field0, names: field1, .. } = value;\n    Ok(Chunk { size: runtime::size_out(&field0), names: ffi::Vec::from_vec(field1.iter().map(|item| ffi::String::from_string(item.to_string())).collect()) })\n"),
            "{source}"
        );
        assert!(source.contains("/// The tuple `demo::Repo::pairs` returns.\n#[ffi]\n#[derive(Clone)]\npub struct PairsTuple {\n    pub item0: u32,\n    pub item1: Mode,\n}\n"), "{source}");
        assert!(
            source.contains("Ok(ffi::Vec::from_vec(self.inner.repo().pairs().into_iter().map(|item| Ok::<_, runtime::Error>(match &(item) { (field0, field1) => PairsTuple { item0: runtime::size_out(&field0), item1: to_mode(&field1)? } })).collect::<Result<Vec<_>, _>>()?))"),
            "{source}"
        );
        assert!(source.contains("        .register(builtins_vec!(PairsTuple))\n"), "a Vec of a tuple record registers its helpers: {source}");
    }

    #[test]
    fn vecs_and_collected_iterators_cross_as_ffi_vecs() {
        let renderer = renderer();
        let types = types();
        let implementations = records();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let names = function("demo::Repo::names", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(generic(15, vec![ty(1)])));
        let history = function("demo::Repo::history", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(generic(15, vec![ty(19)])));
        let parents = function("demo::Commit::parents", Some("demo::Commit"), Receiver::Shared, Vec::new(), Some(iterator(ty(12))));
        let results = iterator(generic(3, vec![Type::Primitive("u32".to_owned()), ty(5)]));
        let sizes = function("demo::Repo::sizes", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(generic(3, vec![generic(8, vec![results]), ty(5)])));
        let chunks = function("demo::Repo::chunks", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(iterator(ty(24))));
        assert_eq!(verdict(&names, &context).class, Class::Automatic, "a Vec needs no decision");
        assert_eq!(verdict(&parents, &context).reasons[0].category, crate::classify::Category::Iterator, "undecided, an iterator waits");
        for collected in [&parents, &sizes] {
            assert_eq!(collect_verdict(collected, &context).class, Class::Automatic, "{} is collected", collected.path);
        }
        assert_eq!(collect_verdict(&chunks, &context).reasons[0].category, crate::classify::Category::Unmapped, "items that do not cross keep it blocked");
        let source = emit(&[&names, &history, &parents, &sizes], &context).expect("the functions lower").source;
        assert!(source.contains("    pub fn names(&self) -> ffi::Result<ffi::Vec<ffi::String>, runtime::Error> {\n"), "{source}");
        assert!(source.contains("Ok(ffi::Vec::from_vec(self.inner.repo().names().into_iter().map(|item| ffi::String::from_string(item.to_string())).collect()))"), "{source}");
        assert!(source.contains("Ok(ffi::Vec::from_vec(self.inner.repo().history().into_iter().map(|item| Ok::<_, runtime::Error>(to_stats(&item)?)).collect::<Result<Vec<_>, _>>()?))"), "a conversion that can fail stops at the first failure: {source}");
        assert!(source.contains("Ok(ffi::Vec::from_vec(commit_key.parents().map(|item| runtime::oid_out(&(item).id)).collect()))"), "a collected iterator returns keys: {source}");
        assert!(source.contains("    pub fn sizes(&self) -> ffi::Result<ffi::Option<ffi::Vec<u32>>, runtime::Error> {\n"), "{source}");
        assert!(source.contains("ffi::Vec::from_vec(value.map(|item| Ok::<_, runtime::Error>(item.map_err(runtime::error)?)).collect::<Result<Vec<_>, _>>()?)"), "items that are results: {source}");
        assert!(source.contains("use interoptopus::{builtins_vec, ffi, service};\n"), "{source}");
        assert!(source.contains("    inventory\n        .register(builtins_vec!(Stats))\n        .register(service!(Repo))\n"), "a Vec of a mirror registers its helpers, and std element types are the target's: {source}");
    }

    #[test]
    fn keyless_handles_are_rebuilt_from_the_handle_alone() {
        let name = function("demo::Head::name", Some("demo::Head"), Receiver::Shared, Vec::new(), Some(ty(1)));
        let source = facade(&[name]).source;
        assert!(source.contains("    pub fn head_name(&self) -> ffi::Result<ffi::String, runtime::Error> {\n        finish(|| {\n            let repo = &self.inner.repo();\n            let head = repo.head().map_err(runtime::error)?;\n            Ok(ffi::String::from_string(head.name().to_string()))\n"), "{source}");
        let renderer = renderer();
        let types = types();
        let implementations = Implementations::default();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let head = function("demo::Repo::head", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(generic(3, vec![ty(27), ty(5)])));
        let describe = function("demo::Repo::describe", Some("demo::Repo"), Receiver::Shared, vec![("head", shared(ty(27)))], Some(ty(1)));
        for item in [head, describe] {
            let verdict = verdict(&item, &context);
            assert_eq!(verdict.class, Class::Decision, "{} has no key to cross", item.path);
            assert!(verdict.reasons[0].detail.contains("is keyless"), "{:?}", verdict.reasons);
        }
    }

    #[test]
    fn boxes_cows_string_references_and_self_lower() {
        let boxed = function("demo::Repo::boxed", Some("demo::Repo"), Receiver::Shared, vec![("name", generic(13, vec![ty(1)]))], Some(generic(13, vec![ty(9)])));
        let cow = function("demo::Repo::cow", Some("demo::Repo"), Receiver::Shared, vec![("name", generic(14, vec![ty(7)]))], Some(generic(14, vec![ty(7)])));
        let find = function("demo::Repo::find", Some("demo::Repo"), Receiver::Shared, vec![("name", shared(ty(1)))], None);
        let same = function("demo::Commit::same", Some("demo::Commit"), Receiver::Shared, vec![("other", shared(Type::Generic("Self".to_owned())))], Some(Type::Generic("Self".to_owned())));
        let source = facade(&[boxed, cow, find, same]).source;
        assert!(source.contains("Ok(ffi::Vec::from_vec((*self.inner.repo().boxed(Box::new(name.into_string()))).to_vec()))"), "{source}");
        assert!(source.contains("Ok(ffi::Vec::from_vec((&*self.inner.repo().cow(std::borrow::Cow::Borrowed(name.as_slice().into()))).to_vec()))"), "{source}");
        assert!(source.contains("Ok(self.inner.repo().find(&name.into_string()))"), "{source}");
        assert!(source.contains("            let other = repo.find_commit(runtime::oid(&other)?).map_err(runtime::error)?;\n"), "{source}");
        assert!(source.contains("Ok(runtime::oid_out(&(commit_key.same(&other)).id))"), "{source}");
    }

    #[test]
    fn the_verdict_makes_what_the_emitter_cannot_lower_a_decision() {
        let renderer = renderer();
        let types = types();
        let implementations = Implementations::default();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let heads = function("demo::Repo::heads", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(generic(15, vec![ty(27)])));
        assert_eq!(classifier.classify(&heads).class, Class::Automatic, "the classifier passes a Vec of a keyless type");
        let verdict = verdict(&heads, &context);
        assert_eq!(verdict.class, Class::Decision);
        assert_eq!(verdict.reasons[0].category, crate::classify::Category::Lowering);
        let git_dir = function("demo::Repo::git_dir", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(shared(ty(2))));
        assert_eq!(verdict_class(&git_dir, &context), Class::Automatic);
    }

    fn verdict_class(function: &Function, context: &Context<'_>) -> Class {
        verdict(function, context).class
    }

    #[test]
    fn methods_borrow_the_handle_and_convert_results() {
        let git_dir = function("demo::Repo::git_dir", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(shared(ty(2))));
        let source = facade(&[git_dir]).source;
        assert!(source.contains("    pub fn git_dir(&self) -> ffi::Result<ffi::Vec<u8>, runtime::Error> {\n"), "{source}");
        assert!(source.contains("finish(|| Ok(runtime::path_out(&self.inner.repo().git_dir())))"), "{source}");
        assert!(source.contains("pub struct Repo {\n    inner: runtime::Repo,\n}"), "{source}");
        assert!(source.contains("use crate::runtime;\n"), "{source}");
    }

    #[test]
    fn functions_returning_the_handle_become_constructors() {
        let directory = Type::ImplTrait(vec![bound(6, vec![GenericArg::Type(ty(2))])]);
        let open = function("demo::open", None, Receiver::None, vec![("directory", directory)], Some(generic(3, vec![ty(4), ty(5)])));
        let source = facade(&[open]).source;
        assert!(source.contains("    pub fn open(directory: ffi::Slice<u8>) -> ffi::Result<Self, runtime::Error> {\n"), "{source}");
        assert!(
            source.contains("Ok(Self { inner: runtime::Repo::from(demo::open(runtime::path(&directory)?).map_err(runtime::error)?) })"),
            "{source}"
        );
    }

    #[test]
    fn optional_handle_factories_preserve_type_and_lifetime_arguments() {
        let renderer = renderer();
        let mappings = types();
        let facts = Implementations::default();
        let classifier = Classifier::new(&renderer, &mappings, &[], &facts);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        for argument in [GenericArg::Lifetime("'a".to_owned()), GenericArg::Type(ty(11))] {
            let handle = resolved(4, vec![argument]);
            let factory = function("demo::open", None, Receiver::None, Vec::new(), Some(generic(8, vec![handle])));
            assert_eq!(verdict(&factory, &context).class, Class::Decision);
        }
    }

    #[test]
    fn methods_returning_the_handle_become_constructors_taking_it() {
        let main = function("demo::Repo::main", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(generic(3, vec![ty(4), ty(5)])));
        let source = facade(&[main]).source;
        assert!(source.contains("    pub fn main(repo: &Self) -> ffi::Result<Self, runtime::Error> {\n"), "{source}");
        assert!(source.contains("runtime::Repo::from(repo.inner.repo().main().map_err(runtime::error)?)"), "{source}");
    }

    #[test]
    fn keyed_members_returning_the_handle_become_constructors_taking_it() {
        let open = function("demo::Commit::open", Some("demo::Commit"), Receiver::Value, Vec::new(), Some(generic(3, vec![ty(4), ty(5)])));
        let reopen = function("demo::Head::reopen", Some("demo::Head"), Receiver::Shared, Vec::new(), Some(ty(4)));
        let source = facade(&[open, reopen]).source;
        assert!(source.contains("    pub fn commit_open(repo: &Self, commit_key: ffi::String) -> ffi::Result<Self, runtime::Error> {\n        finish(|| {\n            let repo = &repo.inner.repo();\n            let commit_key = repo.find_commit(runtime::oid(&commit_key)?).map_err(runtime::error)?;\n            Ok(Self { inner: runtime::Repo::from(commit_key.open().map_err(runtime::error)?) })\n"), "{source}");
        assert!(source.contains("    pub fn head_reopen(repo: &Self) -> ffi::Result<Self, runtime::Error> {\n        finish(|| {\n            let repo = &repo.inner.repo();\n            let head = repo.head().map_err(runtime::error)?;\n            Ok(Self { inner: runtime::Repo::from(head.reopen()) })\n"), "{source}");
    }

    #[test]
    fn rebuilt_decisions_run_mut_methods_on_the_rebuilt_value() {
        let renderer = renderer();
        let types = types();
        let implementations = Implementations::default();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let peel = function("demo::Commit::peel", Some("demo::Commit"), Receiver::Exclusive, Vec::new(), Some(ty(11)));
        assert_eq!(verdict(&peel, &context).reasons[0].category, crate::classify::Category::MutHandle, "undecided, it loses its changes");
        assert_eq!(rebuilt_verdict(&peel, &context).class, Class::Automatic);
        let reload = function("demo::Repo::reload", Some("demo::Repo"), Receiver::Exclusive, Vec::new(), None);
        assert_eq!(verdict(&reload, &context).class, Class::Automatic, "the runtime handle's own `&mut self` runs in its holder, undecided");
        let peeled = function("demo::Commit::peeled", Some("demo::Commit"), Receiver::Value, Vec::new(), Some(generic(3, vec![Type::Generic("Self".to_owned()), ty(5)])));
        assert_eq!(verdict(&peeled, &context).reasons[0].category, crate::classify::Category::Builder, "undecided, a by-value method returning the type is a builder");
        assert_eq!(rebuilt_verdict(&peeled, &context).class, Class::Automatic, "decided, it returns the key of the value it returns");
        let source = emit(&[&peel, &peeled], &context).expect("the functions lower").source;
        assert!(source.contains("            let mut commit_key = repo.find_commit(runtime::oid(&commit_key)?).map_err(runtime::error)?;\n            Ok(runtime::oid_out(&commit_key.peel()))\n"), "{source}");
        assert!(source.contains("Ok(runtime::oid_out(&(commit_key.peeled().map_err(runtime::error)?).id))"), "{source}");
    }

    #[test]
    fn mut_methods_of_the_handle_keep_their_changes_in_the_holder() {
        let renderer = renderer();
        let types = types();
        let implementations = Implementations::default();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let rename = function("demo::Repo::rename", Some("demo::Repo"), Receiver::Exclusive, vec![("name", shared(Type::Primitive("str".to_owned())))], None);
        let itself = Type::BorrowedRef { lifetime: None, is_mutable: true, type_: Box::new(Type::Generic("Self".to_owned())) };
        let reload = function("demo::Repo::reload", Some("demo::Repo"), Receiver::Exclusive, Vec::new(), Some(generic(3, vec![itself, ty(5)])));
        let source = emit(&[&rename, &reload], &context).expect("the functions lower").source;
        assert!(source.contains("    pub fn rename(&mut self, name: ffi::String) -> ffi::Result<(), runtime::Error> {\n        finish(|| Ok(self.inner.update(|repo| Ok(repo.rename(name.as_str())))?))\n"), "{source}");
        assert!(
            source.contains("    pub fn reload(&mut self) -> ffi::Result<(), runtime::Error> {\n        finish(|| Ok(self.inner.update(|repo| Ok({ repo.reload().map_err(runtime::error)?; }))?))\n"),
            "a method returning the handle it changed returns nothing: {source}"
        );
        let retarget = function("demo::Repo::retarget", Some("demo::Repo"), Receiver::Exclusive, vec![("commit", shared(ty(12)))], None);
        let verdict = verdict(&retarget, &context);
        assert_eq!(verdict.reasons[0].category, crate::classify::Category::Lowering, "a keyed parameter would be rebuilt from the handle being changed: {verdict:?}");
    }

    #[test]
    fn options_of_results_cross_as_results_of_options() {
        let upstream = function("demo::Repo::upstream", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(generic(8, vec![generic(3, vec![ty(1), ty(5)])])));
        let parent = function("demo::Repo::parent", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(generic(8, vec![generic(3, vec![ty(12), ty(5)])])));
        let source = facade(&[upstream, parent]).source;
        assert!(source.contains("    pub fn upstream(&self) -> ffi::Result<ffi::Option<ffi::String>, runtime::Error> {\n"), "{source}");
        assert!(source.contains("Ok(ffi::Option::from(self.inner.repo().upstream().transpose().map_err(runtime::error)?.map(|value| ffi::String::from_string(value.to_string()))))"), "{source}");
        assert!(source.contains("Ok(ffi::Option::from(self.inner.repo().parent().transpose().map_err(runtime::error)?.map(|value| runtime::oid_out(&(value).id))))"), "keyed values return their key: {source}");
    }

    #[test]
    fn free_functions_convert_text_and_bytes_inline() {
        let params =
            vec![("operation", shared(Type::Primitive("str".to_owned()))), ("message", shared(ty(7))), ("count", Type::Primitive("usize".to_owned()))];
        let message = function("demo::log::message", None, Receiver::None, params, Some(ty(9)));
        let source = facade(&[message]).source;
        assert!(
            source.contains(
                "#[ffi]\npub fn demo_log_message(operation: ffi::String, message: ffi::Slice<u8>, count: usize) -> ffi::Result<ffi::Vec<u8>, runtime::Error> {\n"
            ),
            "{source}"
        );
        assert!(source.contains("ffi::Vec::from_vec(demo::log::message(operation.as_str(), message.as_slice().into(), count).to_vec())"), "{source}");
        assert!(source.contains("        .register(function!(demo_log_message))"), "{source}");
        assert!(!source.contains("service!"), "{source}");
    }

    #[test]
    fn optional_borrowed_inputs_are_bound_before_the_call() {
        let reason = generic(8, vec![shared(ty(7))]);
        let output = generic(8, vec![Type::Primitive("bool".to_owned())]);
        let lock = function("demo::Repo::lock", Some("demo::Repo"), Receiver::Shared, vec![("reason", reason)], Some(output));
        let source = facade(&[lock]).source;
        assert!(
            source.contains("    pub fn lock_(&self, reason: ffi::Option<ffi::Slice<u8>>) -> ffi::Result<ffi::Option<bool>, runtime::Error> {\n"),
            "{source}"
        );
        assert!(source.contains("            let reason = reason.into_option();\n"), "{source}");
        assert!(source.contains("Ok(ffi::Option::from(self.inner.repo().lock(reason.as_ref().map(|value| value.as_slice().into()))))"), "{source}");
    }

    #[test]
    fn secondary_handle_methods_return_owned_results_through_the_runtime() {
        let primary = function("demo::Repo::git_dir", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(shared(ty(2))));
        let duplicate =
            function("demo::ThreadSafeRepo::git_dir", Some("demo::ThreadSafeRepo"), Receiver::Shared, Vec::new(), Some(shared(ty(2))));
        let owner = Some("demo::ThreadSafeRepo");
        let local = function("demo::ThreadSafeRepo::to_local", owner, Receiver::Shared, Vec::new(), Some(ty(4)));
        let optional = function("demo::ThreadSafeRepo::repo", owner, Receiver::Shared, vec![("repo", Type::Primitive("bool".to_owned()))],
            Some(generic(3, vec![generic(8, vec![ty(4)]), ty(5)])));
        let objects =
            function("demo::ThreadSafeRepo::objects_dir", Some("demo::ThreadSafeRepo"), Receiver::Shared, Vec::new(), Some(shared(ty(2))));
        let facts = Implementations::default().with_concrete_types(&["demo::ThreadSafeRepo", "demo::Repo"]);
        let facade = facade_with(&[duplicate, local, primary, objects, optional], &facts);
        assert_eq!(facade.emitted, ["demo::Repo::git_dir", "demo::ThreadSafeRepo::objects_dir", "demo::ThreadSafeRepo::repo", "demo::ThreadSafeRepo::to_local"]);
        assert_eq!(facade.dropped, [("demo::ThreadSafeRepo::git_dir".to_owned(), "duplicate of `demo::Repo::git_dir`".to_owned())]);
        assert!(facade.source.contains("pub fn to_local(repo: &Self) -> ffi::Result<Self, runtime::Error>"));
        assert!(facade.source.contains("runtime::Repo::from(repo.inner.thread_safe_repo().to_local())"));
        assert!(facade.source.contains("pub fn from_repo(repo_: &Self, repo: bool) -> ffi::Result<ffi::Option<Self>, runtime::Error>"));
        assert!(facade.source.contains("repo_.inner.thread_safe_repo().repo(repo).map_err(runtime::error)?"));
        assert!(facade.source.contains("runtime::path_out(&self.inner.thread_safe_repo().objects_dir())"), "{}", facade.source);
        assert!(facade.source.contains("        .register(service!(Repo))"), "{}", facade.source);
    }

    #[test]
    fn secondary_handle_factories_require_a_callable_receiver_and_concrete_result() {
        let renderer = renderer();
        let types = types();
        let facts = Implementations::default().with_concrete_types(&["demo::ThreadSafeRepo", "demo::Repo"]);
        let classifier = Classifier::new(&renderer, &types, &[], &facts);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let factory = |out| function("demo::ThreadSafeRepo::to_local", Some("demo::ThreadSafeRepo"), Receiver::Shared, Vec::new(), Some(out));
        let mut permanent = factory(ty(4));
        permanent.scoped_receiver = false;
        let mut uninferred = factory(ty(4));
        uninferred.generics.insert("T".to_owned(), Vec::new());
        for blocked in [permanent, uninferred, factory(shared(ty(4))), factory(generic(4, vec![ty(1)])), factory(generic(8, vec![generic(8, vec![ty(4)])]))] {
            assert_eq!(verdict(&blocked, &context).class, Class::Decision);
        }
        let missing = Implementations::default().with_concrete_types(&["demo::ThreadSafeRepo"]);
        let incomplete = Classifier::new(&renderer, &types, &[], &missing);
        assert_eq!(verdict(&factory(ty(4)), &Context { classifier: &incomplete, ..context }).class, Class::Decision);
    }

    #[test]
    fn other_name_clashes_are_decisions() {
        let renderer = renderer();
        let types = types();
        let implementations = records().with_concrete_types(&["demo::ThreadSafeRepo", "demo::Repo"]);
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let flag = || Some(Type::Primitive("bool".to_owned()));
        let functions = [
            function("demo::factories::head_id", None, Receiver::None, Vec::new(), Some(generic(8, vec![ty(4)]))),
            function("demo::Repo::head_id", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(ty(11))),
            function("demo::Head::id", Some("demo::Head"), Receiver::Shared, Vec::new(), Some(ty(11))),
            function("demo::Stats::preset", Some("demo::Stats"), Receiver::None, Vec::new(), Some(Type::Generic("Self".to_owned()))),
            function("demo::stats_preset", None, Receiver::None, Vec::new(), flag()),
            function("demo::a_b::c", None, Receiver::None, Vec::new(), flag()),
            function("demo::a::b_c", None, Receiver::None, Vec::new(), flag()),
            function("demo::Repo::git_dir", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(shared(ty(2)))),
            function("demo::ThreadSafeRepo::git_dir", Some("demo::ThreadSafeRepo"), Receiver::Shared, Vec::new(), Some(shared(ty(2)))),
            function("demo::describe", None, Receiver::None, vec![("commit", ty(12))], flag()),
            function("demo::Repo::demo_describe", Some("demo::Repo"), Receiver::Shared, Vec::new(), flag()),
            function("demo::ThreadSafeRepo::head_summary", Some("demo::ThreadSafeRepo"), Receiver::Shared, Vec::new(), Some(ty(4))),
            function("demo::Head::summary", Some("demo::Head"), Receiver::Shared, Vec::new(), flag()),
        ];
        let functions: Vec<&Function> = functions.iter().collect();
        let expected = BTreeMap::from([
            ("demo::factories::head_id".to_owned(), "its member name `head_id` is taken by `demo::Repo::head_id`".to_owned()),
            ("demo::Head::id".to_owned(), "its member name `head_id` is taken by `demo::Repo::head_id`".to_owned()),
            ("demo::a::b_c".to_owned(), "its member name `demo_a_b_c` is taken by `demo::a_b::c`".to_owned()),
            ("demo::Stats::preset".to_owned(), "its member name `demo_stats_preset` is taken by `demo::stats_preset`".to_owned()),
            ("demo::describe".to_owned(), "its member name `demo_describe` is taken by `demo::Repo::demo_describe`".to_owned()),
            ("demo::ThreadSafeRepo::head_summary".to_owned(), "its member name `head_summary` is taken by `demo::Head::summary`".to_owned()),
        ]);
        assert_eq!(clashes(&functions, &context), expected, "the same method of another handle type is a duplicate, not a clash");
        assert_eq!(emit(&functions, &context).unwrap_err().0, "demo::Head::id", "generation refuses a clash analysis did not settle");
        let settled: Vec<&Function> = functions.into_iter().filter(|function| !expected.contains_key(&function.path)).collect();
        assert_eq!(emit(&settled, &context).expect("the rest lowers").dropped.len(), 1, "once decided, only the duplicate is dropped");
    }

    #[test]
    fn custom_mappings_convert_through_their_runtime_functions() {
        let id = Type::ImplTrait(vec![bound(6, vec![GenericArg::Type(ty(11))])]);
        let peel = function("demo::Repo::peel", Some("demo::Repo"), Receiver::Shared, vec![("id", id)], Some(ty(11)));
        let source = facade(&[peel]).source;
        assert!(source.contains("    pub fn peel(&self, id: ffi::String) -> ffi::Result<ffi::String, runtime::Error> {\n"), "{source}");
        assert!(source.contains("finish(|| Ok(runtime::oid_out(&self.inner.repo().peel(runtime::oid(&id)?))))"), "{source}");
    }

    #[test]
    fn unlowerable_items_name_the_parameter() {
        let renderer = renderer();
        let handles = BTreeMap::new();
        let implementations = Implementations::default();
        let classifier = Classifier::new(&renderer, &handles, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let take = function("demo::take", None, Receiver::None, vec![("repo", ty(4))], None);
        let error = emit(&[&take], &context).unwrap_err();
        assert_eq!(error.0, "demo::take");
        assert!(error.1.starts_with("parameter `repo`"), "{}", error.1);
    }

    #[test]
    fn forbidden_names_are_escaped() {
        let init = function("demo::init", None, Receiver::None, vec![("value", Type::Primitive("bool".to_owned()))], Some(generic(3, vec![ty(4), ty(5)])));
        let source = facade(&[init]).source;
        assert!(source.contains("    pub fn init_(value_: bool) -> ffi::Result<Self, runtime::Error> {\n"), "{source}");
        assert!(source.contains("runtime::Repo::from(demo::init(value_).map_err(runtime::error)?)"), "{source}");
    }

    #[test]
    fn names_follow_rust_paths() {
        assert_eq!(free_name("demo::env::agent", false), "demo_env_agent");
        assert_eq!(free_name("demo::PathOptions::open#2", false), "demo_PathOptions_open_2");
        assert_eq!(free_name("demo::PathOptions::open#2", true), "demo_path_options_open_2");
        assert_eq!(rust_path("demo::admin::move::Options"), "demo::admin::r#move::Options");
        assert_eq!(snake("ThreadSafeStore"), "thread_safe_store");
        assert_eq!(parameter_name("_", 3), "arg3");
    }

    #[test]
    fn tuple_fields_cross_as_records_named_after_the_mirror_and_the_field() {
        let field = |name: &str, ty: Type| (name.to_owned(), ty);
        let span = StructDef {
            public: "demo::Span".to_owned(),
            fields: vec![field("path", generic(8, vec![Type::Tuple(vec![ty(9), ty(16)])])), field("repo", shared(ty(4)))],
            borrows: true,
            call_lifetime: None,
            sole_type_parameter: None,
            constructible: true,
            generic: false,
        };
        let implementations = records().with_struct("demo::Span", span);
        let span = function("demo::Repo::span", Some("demo::Repo"), Receiver::Shared, Vec::new(), Some(ty(31)));
        let source = facade_with(&[span], &implementations).source;
        assert!(source.contains("pub struct Span {\n    pub path: ffi::Option<SpanPathTuple>,\n}\n"), "the handle is left out: {source}");
        assert!(source.contains("/// The tuple in the field `path` of `demo::Span`.\n#[ffi]\n#[derive(Clone)]\npub struct SpanPathTuple {\n    pub item0: ffi::Vec<u8>,\n    pub item1: Mode,\n}\n"), "{source}");
        assert!(
            source.contains("path: ffi::Option::from(field0.as_ref().map(|value| Ok::<_, runtime::Error>(match value { (part0, part1) => SpanPathTuple { item0: ffi::Vec::from_vec(part0.to_vec()), item1: to_mode(&part1)? } })).transpose()?)"),
            "{source}"
        );
        assert!(source.contains("Ok(to_span(&self.inner.repo().span())?)"), "{source}");
    }

    #[test]
    fn keyed_types_sharing_a_name_take_their_paths_as_prefixes() {
        let mut types = types();
        let keyless = |name: &str, rebuild: &str| {
            Mapping::Keyed(Keyed { handle: "demo::Repo".to_owned(), key: None, rebuild: rebuild.to_owned(), fallible: false, key_of: None, name: name.to_owned() })
        };
        types.insert("demo::note::Platform".to_owned(), keyless("demo::note::Platform", "{handle}.notes()"));
        types.insert("demo::describe::Platform".to_owned(), keyless("demo::describe::Platform", "{handle}.describe()"));
        let renderer = renderer();
        let implementations = Implementations::default();
        let classifier = Classifier::new(&renderer, &types, &[], &implementations);
        let context = Context { renderer: &renderer, classifier: &classifier, runtime: "crate::runtime", provenance: "test", vector_helpers: VectorHelpers::Manual };
        let get = function("demo::note::Platform::get", Some("demo::note::Platform"), Receiver::Shared, Vec::new(), Some(ty(1)));
        let format = function("demo::describe::Platform::format", Some("demo::describe::Platform"), Receiver::Shared, Vec::new(), Some(ty(1)));
        let tree = function("demo::Commit::tree", Some("demo::Commit"), Receiver::Shared, Vec::new(), Some(ty(12)));
        let source = emit(&[&get, &format, &tree], &context).expect("the functions lower").source;
        assert!(source.contains("    pub fn note_platform_get(&self) -> ffi::Result<ffi::String, runtime::Error> {\n"), "{source}");
        assert!(source.contains("Ok(ffi::String::from_string(note_platform.get().to_string()))"), "{source}");
        assert!(source.contains("    pub fn describe_platform_format(&self) -> ffi::Result<ffi::String, runtime::Error> {\n"), "{source}");
        assert!(source.contains("    pub fn commit_tree(&self, commit_key: ffi::String)"), "a name no other keyed type has stays short: {source}");
    }
}
