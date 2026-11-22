//! Classifies each service constructor by the shape of its FFI return value.
//!
//! - `Bare`: the constructor returns `*const Service` directly (bare `Self`).
//! - `ResultWrapped`: the constructor returns `ffi::Result<*const Service, _>`.
//! - `OptionalResult`: the successful result carries an optional owned pointer.
//!
//! The C# wrapper uses the return type and the registered service to unwrap the
//! result and adopt a handle when one is present.

use crate::lang::{FunctionId, TypeId};
use crate::lang::types::kind::{TypeKind, TypePattern};
use crate::pass::Outcome::Unchanged;
use crate::pass::{ModelResult, PassInfo, model};
use std::collections::HashMap;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CtorShape {
    /// Constructor returns `*const Service` directly.
    Bare,
    /// Constructor returns `ffi::Result<*const Service, _>`.
    ResultWrapped,
    /// Constructor returns `ffi::Result<ffi::Option<*const Service>, E>`.
    OptionalResult,
}

/// Only a registered constructor can transfer ownership of its own service pointer.
pub(crate) fn optional_result_error(rval: TypeId, owner: TypeId, types: &model::common::types::all::Pass) -> Option<TypeId> {
    let TypeKind::TypePattern(TypePattern::Result(ok, error, _)) = &types.get(rval)?.kind else { return None };
    let TypeKind::TypePattern(TypePattern::Option(inner, _)) = &types.get(*ok)?.kind else { return None };
    let TypeKind::Pointer(pointer) = &types.get(*inner)?.kind else { return None };
    (pointer.target == owner).then_some(*error)
}

#[derive(Default)]
pub struct Config {}

pub struct Pass {
    info: PassInfo,
    shapes: HashMap<FunctionId, CtorShape>,
}

impl Pass {
    #[must_use]
    pub fn new(_: Config) -> Self {
        Self { info: PassInfo { name: file!() }, shapes: HashMap::default() }
    }

    pub fn process(
        &mut self,
        _pass_meta: &mut crate::pass::PassMeta,
        services: &model::common::service::all::Pass,
        fns: &model::common::fns::all::Pass,
        types: &model::common::types::all::Pass,
    ) -> ModelResult {
        let mut outcome = Unchanged;

        for (_, service) in services.iter() {
            for ctor_fn_id in &service.sources.ctors {
                if self.shapes.contains_key(ctor_fn_id) {
                    continue;
                }

                let Some(ctor_fn) = fns.get(*ctor_fn_id) else { continue };
                let Some(rval_ty) = types.get(ctor_fn.signature.rval) else { continue };

                let shape = match &rval_ty.kind {
                    _ if optional_result_error(ctor_fn.signature.rval, service.ty, types).is_some() => CtorShape::OptionalResult,
                    TypeKind::Pointer(p) => {
                        let Some(target) = types.get(p.target) else { continue };
                        if matches!(&target.kind, TypeKind::Service) { CtorShape::Bare } else { continue }
                    }
                    TypeKind::TypePattern(TypePattern::Result(ok_ty, _, _)) => {
                        let Some(ok) = types.get(*ok_ty) else { continue };
                        let TypeKind::Pointer(p) = &ok.kind else { continue };
                        let Some(target) = types.get(p.target) else { continue };
                        if matches!(&target.kind, TypeKind::Service) {
                            CtorShape::ResultWrapped
                        } else {
                            continue;
                        }
                    }
                    _ => continue,
                };

                self.shapes.insert(*ctor_fn_id, shape);
                outcome.changed();
            }
        }

        Ok(outcome)
    }

    #[must_use]
    pub fn get(&self, fn_id: FunctionId) -> Option<CtorShape> {
        self.shapes.get(&fn_id).copied()
    }
}
