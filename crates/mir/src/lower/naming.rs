// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! Symbol naming: namespace-qualified POU names and the `$`-suffix
//! mangling.
//!
//! Every function in a module has one symbol, and two functions never share
//! one: `lower_module` refuses a second (`LowerTypeError::DuplicateSymbol`)
//! rather than let a call reach the wrong body. The spellings:
//!
//! - a FUNCTION: its qualified name (`NsA.Scale`); when the name is
//!   overloaded, one `$<type>` per `VAR_INPUT`/`VAR_IN_OUT`, then `$:<type>`
//!   for the return of a RETURN-directed set (`F$INT$:REAL`, which
//!   `F(INT, REAL)` cannot spell). HIR computes it, with every POU's
//!   qualified name (`hir::hir_ty::symbol`), and the language server names
//!   a test with it too;
//! - its specializations: `$@<implementer>` per interface parameter and
//!   `$[<bounds>]` per `ARRAY[*]` one, by parameter name, and `$<count>` per
//!   variadic arity;
//! - a METHOD: `<owner>#<name>`, specialized the same way. The owner is the
//!   instance type the body is emitted for: an inherited method is emitted
//!   on each inheritor, so `THIS` inside it is that inheritor. A base's
//!   method it overrides, reached through `SUPER.m()`, is
//!   `<owner>#<base>.<name>`;
//! - bodies: `<owner>$__body__`, a base's reached through `SUPER()`
//!   `<owner>$<base>.__body__`, and `<instance>$__scan__`.
//!
//! A `<type>` fragment is the IEC name of an elementary type, the qualified
//! name of a named one (`Motion.Axis`, never folded to `Motion_Axis`, which
//! is another type's name), or for an unnamed one its structure in brackets
//! no identifier can contain (`ARRAY[0..4](INT)`, `REF_TO(Int5)`). Everything
//! before the first `$` or `#` is the POU, which rk-runtime's debugger reads
//! back.

use compact_str::CompactString;
use db::WorkspaceDataBase;
use hir::hir_def::interned::identifier::Ident;
use hir::hir_ty::ty::Type;

pub use hir::hir_ty::symbol::{function_symbol, mangle_generic_name, qualified_pou_ident};

/// The symbol of `method` emitted for the instance type `owner`: `Owner#m`
/// when it is the method `owner` answers to by that name (its own, or the one
/// it inherits), `Owner#Base.m` for a base's method it overrides, which only
/// `SUPER.m()` reaches.
pub fn method_copy_symbol<'db>(
    db: &'db dyn WorkspaceDataBase,
    owner: hir::hir_def::pous::pou::Pou<'db>,
    method: hir::hir_def::pous::class::MethodDecl<'db>,
) -> Ident {
    let owner_q = qualified_pou_ident(db, Type::new_pou(db, owner));
    let name = method.name_with_case(db);
    let answers =
        hir::hir_ty::oop::class_members(db, owner).implementation(&method.name(db)) == Some(method);
    let text = match declaring_owner(db, method) {
        Some(declared) if !answers => format!(
            "{}#{}.{}",
            owner_q.text(db),
            qualified_pou_ident(db, Type::new_pou(db, declared)).text(db),
            name.text(db)
        ),
        _ => format!("{}#{}", owner_q.text(db), name.text(db)),
    };
    Ident::new(db, CompactString::from(text))
}

/// The symbol of `body_of`'s body emitted for the instance type `owner`:
/// `Owner$__body__` for its own, `Owner$Base.__body__` for a base's that
/// `SUPER()` reaches.
pub fn body_symbol<'db>(
    db: &'db dyn WorkspaceDataBase,
    owner: hir::hir_def::pous::pou::Pou<'db>,
    body_of: hir::hir_def::pous::pou::Pou<'db>,
) -> Ident {
    let owner_q = qualified_pou_ident(db, Type::new_pou(db, owner));
    let text = match owner == body_of {
        true => format!("{}$__body__", owner_q.text(db)),
        false => format!(
            "{}${}.__body__",
            owner_q.text(db),
            qualified_pou_ident(db, Type::new_pou(db, body_of)).text(db)
        ),
    };
    Ident::new(db, CompactString::from(text))
}

/// The FUNCTION_BLOCK or CLASS that declares `method`.
pub fn declaring_owner<'db>(
    db: &'db dyn WorkspaceDataBase,
    method: hir::hir_def::pous::class::MethodDecl<'db>,
) -> Option<hir::hir_def::pous::pou::Pou<'db>> {
    use hir::hir_def::scope::ScopeKind;
    use hir::hir_def::semantic_index::get_scope;
    let parent = get_scope(db, method.scope_id(db)).parent?;
    match get_scope(db, parent).kind {
        ScopeKind::Pou(pou) => Some(pou),
        _ => None,
    }
}

/// The fragment for an interface specialization's implementer: `@` and its
/// qualified name, which no parameter fragment starts with.
pub fn implementer_fragment(db: &dyn WorkspaceDataBase, implementer: Ident) -> String {
    format!("@{}", implementer.text(db))
}

/// The fragment for an `ARRAY[*]` specialization's array type: its bounds in
/// brackets, and an element STRING's capacity, the two that tell the arrays
/// one parameter takes apart (`[0..9]`, `[1..3,1..3]`, `[0..3]STRING[10]`).
pub fn shape_fragment(shape: &crate::types::MirType) -> String {
    let crate::types::MirType::Array(array) = shape else {
        return String::new();
    };
    let bounds: Vec<String> = array
        .dimensions
        .iter()
        .map(|(lower, upper)| format!("{lower}..{upper}"))
        .collect();
    match array.element_type.as_ref() {
        crate::types::MirType::String { capacity } => {
            format!("[{}]STRING[{capacity}]", bounds.join(","))
        }
        _ => format!("[{}]", bounds.join(",")),
    }
}
