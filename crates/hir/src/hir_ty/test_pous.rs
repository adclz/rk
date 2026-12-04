// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! The tests `rk test` runs: a FUNCTION marked `{test}`, which it calls
//! once, and a FUNCTION_BLOCK marked `{test}`, which it calls cycle by cycle
//! on an instance of its own. `{test}` anywhere else is refused (E1503), and
//! so is a block the runner can make no instance of. The language server
//! lists them under the names `rk test` gives them (`rk/tests`, and the "Run
//! test" lens).

use auto_lsp::default::db::file::File;
use db::WorkspaceDataBase;

use crate::hir_def::interned::identifier::Ident;
use crate::hir_def::pous::function_block::FunctionBlock;
use crate::hir_def::pous::pou::Pou;
use crate::hir_def::semantic_index::semantic_index;
use crate::hir_ty::symbol::{function_symbol, qualified_pou_ident};
use crate::hir_ty::ty::Type;
use crate::{HasPragmas, HirNodeInfo};

/// Why the runner can make no instance of the `{test}` FUNCTION_BLOCK `fb`,
/// as E1503 says it: an ABSTRACT block, or an `{extern}` one, which is an
/// import.
pub(crate) fn refused_block<'db>(
    db: &'db dyn WorkspaceDataBase,
    fb: FunctionBlock<'db>,
) -> Option<&'static str> {
    if fb.modifier(db).contains(crate::Modifier::ABSTRACT) {
        Some("FUNCTION_BLOCK declared ABSTRACT")
    } else if fb.extern_pragma(db).is_some() {
        Some("FUNCTION_BLOCK declared {extern}")
    } else {
        None
    }
}

/// Whether `rk test` runs `pou`: a FUNCTION marked `{test}` that is no
/// import, or a FUNCTION_BLOCK marked `{test}` it can make an instance of.
/// An `{extern}` FUNCTION is lowered as an import, never as a test, and
/// nothing refuses `{test}` on one.
pub fn runs_as_test<'db>(db: &'db dyn WorkspaceDataBase, pou: Pou<'db>) -> bool {
    match pou {
        Pou::Function(f) => f.test_pragma(db).is_some() && f.extern_pragma(db).is_none(),
        Pou::FunctionBlock(fb) => fb.test_pragma(db).is_some() && refused_block(db, fb).is_none(),
        _ => false,
    }
}

/// The name `rk test` prints a test under and finds it by: a FUNCTION's
/// symbol, which tells an overload from the others by its signature
/// (`t$:INT`), or a FUNCTION_BLOCK's qualified name.
pub fn test_name<'db>(db: &'db dyn WorkspaceDataBase, test: Pou<'db>) -> Ident {
    match test {
        Pou::Function(f) => function_symbol(db, f),
        other => qualified_pou_ident(db, Type::new_pou(db, other)),
    }
}

/// The tests `file` declares, at its top level and in its namespaces, in
/// source order.
pub fn file_tests<'db>(db: &'db dyn WorkspaceDataBase, file: File) -> Vec<Pou<'db>> {
    let index = semantic_index(db, file);
    let mut tests: Vec<Pou<'db>> = index
        .global_pous
        .iter()
        .chain(index.namespaces.iter().flat_map(|ns| ns.pous(db).iter()))
        .copied()
        .filter(|pou| runs_as_test(db, *pou))
        .collect();
    // The namespaces are listed after the top level: a test written after
    // a namespace comes back to its place.
    tests.sort_by_key(|pou| pou.get_span(db).start_byte);
    tests
}
