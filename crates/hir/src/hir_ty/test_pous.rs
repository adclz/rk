// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! The tests `rk test` runs: a FUNCTION marked `{test}`, which it calls
//! once, and a FUNCTION_BLOCK marked `{test}`, which it calls cycle by cycle
//! on an instance of its own. `{test}` anywhere else is refused (E1503), and
//! so are an `{extern}` FUNCTION, which is an import, a block the runner can
//! make no instance of, and a FUNCTION that shares its name with an
//! overload (E1519): a test is run by its name. The language server lists
//! them under the names `rk test` gives them (`rk/tests`, and the "Run test"
//! lens).

use auto_lsp::default::db::file::File;
use db::WorkspaceDataBase;

use crate::hir_def::interned::identifier::Ident;
use crate::hir_def::pous::function::Function;
use crate::hir_def::pous::function_block::FunctionBlock;
use crate::hir_def::pous::pou::Pou;
use crate::hir_def::semantic_index::semantic_index;
use crate::hir_ty::symbol::qualified_pou_ident;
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

/// Why the runner cannot run the `{test}` FUNCTION `f`, as E1503 says it:
/// an `{extern}` one is an import, whose body is the host's.
pub(crate) fn refused_function<'db>(
    db: &'db dyn WorkspaceDataBase,
    f: Function<'db>,
) -> Option<&'static str> {
    f.extern_pragma(db)
        .is_some()
        .then_some("FUNCTION declared {extern}")
}

/// The overloads of the `{test}` FUNCTION `f`, as E1519 names them: the
/// FUNCTIONs of its name that take or give other types. One declared alike
/// is E0117's, a duplicate.
pub(crate) fn test_overloads<'db>(
    db: &'db dyn WorkspaceDataBase,
    f: Function<'db>,
) -> Vec<Function<'db>> {
    crate::hir_ty::resolver::name::overload_set(db, f)
        .into_iter()
        .filter(|other| {
            *other != f && !crate::hir_ty::head::signature::same_overload(db, f, *other)
        })
        .collect()
}

/// Whether `pou` is a test, which the checks hold to a test's rules: a
/// FUNCTION or FUNCTION_BLOCK marked `{test}` that E1503 lets stand. A
/// `{test}` E1503 refuses is no test, so E1503 is its one report; one E1519
/// refuses is still a test.
pub(crate) fn is_test<'db>(db: &'db dyn WorkspaceDataBase, pou: Pou<'db>) -> bool {
    match pou {
        Pou::Function(f) => f.test_pragma(db).is_some() && refused_function(db, f).is_none(),
        Pou::FunctionBlock(fb) => fb.test_pragma(db).is_some() && refused_block(db, fb).is_none(),
        _ => false,
    }
}

/// Whether `rk test` runs `pou`: a test that is no FUNCTION sharing its
/// name with an overload.
pub fn runs_as_test<'db>(db: &'db dyn WorkspaceDataBase, pou: Pou<'db>) -> bool {
    is_test(db, pou)
        && match pou {
            Pou::Function(f) => test_overloads(db, f).is_empty(),
            _ => true,
        }
}

/// The name `rk test` prints a test under and finds it by: its qualified
/// name, `Plant.test_pump`. A test FUNCTION has no overload (E1519), so the
/// name is its own.
pub fn test_name<'db>(db: &'db dyn WorkspaceDataBase, test: Pou<'db>) -> Ident {
    qualified_pou_ident(db, Type::new_pou(db, test))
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
