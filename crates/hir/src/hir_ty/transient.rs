// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! What a new instance of the component starts over: a value marked
//! `{transient}`, before the names of its declaration or before the name of
//! its TYPE. It belongs to the instance that runs the program, as a handle
//! the component model gave that instance does: in another instance the
//! same number names nothing, or another handle. So it is never retained,
//! and keeps the value `init` gives it after a warm start.
//!
//! A value of a TYPE so marked converts to and from no other type, has no
//! parts and takes no operator but a comparison
//! ([`Type::transient_identity`]): it takes the literal 0, no handle, and
//! compares with 0 and with its own type. A
//! `{wasm}` body is the one way its bits cross, which rk-bindgen's helpers
//! take to move a handle through the words of a result.

use db::WorkspaceDataBase;

use crate::Qualifier;
use crate::hir_def::pous::variable::VariableDecl;
use crate::hir_ty::infer::Infer;
use crate::hir_ty::ty::Type;

/// Whether a value of `ty` is transient whole: a TYPE marked `{transient}`,
/// another name for one, or an array of one
/// ([`Type::transient_identity`]).
pub fn is_transient_type<'db>(db: &'db dyn WorkspaceDataBase, ty: Type<'db>) -> bool {
    ty.transient_identity(db).is_some()
}

/// Whether `var` is transient: marked `{transient}` itself, or of a type
/// that is.
pub fn is_transient<'db>(db: &'db dyn WorkspaceDataBase, var: VariableDecl<'db>) -> bool {
    var.qualifier(db).contains(Qualifier::TRANSIENT)
        || is_transient_type(db, var.spec(db).infer(db))
}
