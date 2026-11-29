// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! What a new instance of the component starts over: a value marked
//! `{transient}`, before the names of its declaration or before the name of
//! its TYPE. It belongs to the instance that runs the program, as a handle
//! the component model gave that instance does: in another instance the
//! same number names nothing, or another handle. So it is never retained,
//! and keeps the value `init` gives it after a warm start.

use db::WorkspaceDataBase;

use crate::Qualifier;
use crate::hir_def::pous::variable::VariableDecl;
use crate::hir_ty::infer::Infer;
use crate::hir_ty::ty::Type;

/// Whether a value of `ty` is transient whole: a TYPE marked `{transient}`,
/// another name for one, or an array of one.
pub fn is_transient_type<'db>(db: &'db dyn WorkspaceDataBase, ty: Type<'db>) -> bool {
    let mut ty = ty;
    // A cycle of names or an array of itself is reported where it is
    // declared (E1302, E1301), and ends the walk at the limit.
    for _ in 0..Type::NESTING_LIMIT {
        ty = match ty {
            Type::DataType(data_type) if data_type.transient(db) => return true,
            Type::DataType(data_type) => data_type.spec(db).infer(db),
            Type::Array(array) => array.of_type(db).infer(db),
            _ => return false,
        };
    }
    false
}

/// Whether `var` is transient: marked `{transient}` itself, or of a type
/// that is.
pub fn is_transient<'db>(db: &'db dyn WorkspaceDataBase, var: VariableDecl<'db>) -> bool {
    var.qualifier(db).contains(Qualifier::TRANSIENT)
        || is_transient_type(db, var.spec(db).infer(db))
}
