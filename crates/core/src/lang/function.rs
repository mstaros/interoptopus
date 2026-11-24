//! FFI functions, arguments, and signatures.

use crate::inventory::{FunctionId, Inventory, TypeId};
use crate::lang::meta::{Docs, Emission, Visibility};

/// Implemented by companion types generated for `#[ffi]` functions.
///
/// You do not implement this manually — the `#[ffi]` attribute on a `fn` item
/// generates a zero-sized struct that implements this trait.
///
/// # Safety
///
/// The metadata returned by this trait is used to generate foreign-language
/// bindings and to wire up function pointers at runtime. Returning a wrong
/// `id()`, incorrect `signature()`, or misregistering referenced types will
/// cause call-site mismatches and undefined behaviour in FFI calls.
pub unsafe trait FunctionInfo {
    /// The unique identifier for this function.
    fn id() -> FunctionId;
    /// Returns the function's call signature.
    fn signature() -> Signature;
    /// Returns the full function description.
    fn function() -> Function;
    /// Registers this function (and all referenced types) with the given inventory.
    fn register(inventory: &mut impl Inventory);
}

/// A single named parameter of a function.
#[derive(Clone, Debug, Ord, PartialOrd, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Argument {
    /// The parameter name.
    pub name: String,
    /// The parameter's type.
    pub ty: TypeId,
    /// True when the foreign service argument is intentionally consumed by this call.
    /// Such a parameter must be a mutable reference to a registered service.
    #[cfg_attr(feature = "serde", serde(default))]
    pub consuming: bool,
    /// The declared parameter may receive a null service pointer.
    #[cfg_attr(feature = "serde", serde(default))]
    pub nullable: bool,
}

impl std::hash::Hash for Argument {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // Preserve legacy guards for required arguments without ownership transfer.
        std::hash::Hash::hash(&self.name, state);
        std::hash::Hash::hash(&self.ty, state);
        if self.consuming {
            std::hash::Hash::hash(&true, state);
        }
        if self.nullable {
            std::hash::Hash::hash("nullable-pointer", state);
        }
    }
}

impl Argument {
    pub fn new(name: impl AsRef<str>, ty: TypeId) -> Self {
        Self { name: name.as_ref().to_string(), ty, consuming: false, nullable: false }
    }

    /// Records the declared parameter type before a nullable pointer shares its ABI type ID.
    #[must_use]
    pub fn of<T: crate::lang::types::TypeInfo>(name: impl AsRef<str>) -> Self {
        Self { nullable: T::service_pointer_nullable() == Some(true), ..Self::new(name, T::id()) }
    }

    /// Marks this service parameter as consumed by an FFI call. The generated bindings
    /// invalidate the managed owner after invocation, even when the native call fails.
    #[must_use]
    pub fn consuming(mut self) -> Self {
        self.consuming = true;
        self
    }
}

/// The arguments and return type of a function or function pointer.
#[derive(Clone, Debug, Ord, PartialOrd, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Signature {
    /// Ordered list of parameters.
    pub arguments: Vec<Argument>,
    /// The return type (unit `()` when the function returns nothing).
    pub rval: TypeId,
}

/// A named function exported across the FFI boundary.
#[derive(Clone, Debug, Ord, PartialOrd, Eq, PartialEq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Function {
    /// The exported symbol name.
    pub name: String,
    /// Whether the function is public or private.
    pub visibility: Visibility,
    /// Documentation extracted from `///` comments.
    pub docs: Docs,
    /// Where the function definition should be placed.
    pub emission: Emission,
    /// The function's call signature.
    pub signature: Signature,
}

#[cfg(test)]
mod tests {
    use super::Argument;
    use crate::inventory::TypeId;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    #[test]
    fn consuming_arguments_change_the_api_hash_without_changing_legacy_hashes() {
        let normal = Argument::new("payload", TypeId::new(27));
        let moved = normal.clone().consuming();
        let hash = |argument: &Argument| {
            let mut hasher = DefaultHasher::new();
            argument.hash(&mut hasher);
            hasher.finish()
        };
        let mut previous = DefaultHasher::new();
        normal.name.hash(&mut previous);
        normal.ty.hash(&mut previous);
        assert_eq!(hash(&normal), previous.finish(), "existing APIs retain their guard hash");
        assert_ne!(hash(&normal), hash(&moved), "ownership transfer changes the wire contract");
    }
}
