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

/// The TYPE marked `{transient}` a value of `ty` is a handle of, by its
/// path from the root and its name as declared: `Wasi.Sockets.Types.TCP_SOCKET`,
/// `SOCKET` at the workspace's top level. Another name of it, or an array
/// of it, gives the TYPE's own; a type that is no handle gives `None`.
/// What rk.forget's variables and the move map's cells are keyed by: one
/// name for one TYPE.
pub fn handle_type_name<'db>(db: &'db dyn WorkspaceDataBase, ty: Type<'db>) -> Option<String> {
    use crate::HirNodeInfo;
    let data_type = ty.transient_identity(db)?;
    let name = data_type.name_with_case(db).text(db);
    // As its declarations spell it: the path is matched folded.
    Some(
        match crate::hir_ty::resolver::name::enclosing_namespace_path(
            db,
            data_type.get_scope_id(db),
        ) {
            Some(path) => format!(
                "{}.{name}",
                crate::hir_ty::display::namespace_spelling(db, path)
            ),
            None => name.to_string(),
        },
    )
}

/// Whether `var` is transient: marked `{transient}` itself, or of a type
/// that is.
pub fn is_transient<'db>(db: &'db dyn WorkspaceDataBase, var: VariableDecl<'db>) -> bool {
    var.qualifier(db).contains(Qualifier::TRANSIENT)
        || is_transient_type(db, var.spec(db).infer(db))
}
