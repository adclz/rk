// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use std::ops::ControlFlow;

use auto_lsp::default::db::file::File;
use auto_lsp::lsp_types::{CodeLens, Command};
use db::WorkspaceDataBase;
use hir::hir_def::semantic_index::semantic_index;
use hir::hir_ty::oop::descendants;
use hir::{HasName, HirNodeInfo, hir_def::hir_node::HirNode, hir_def::pous::pou::Pou};
use serde_json::to_value;

use crate::handlers::CodeLensHandler;
use crate::handlers::test_list::test_lenses;
use crate::walk::WalkHir;

/// The lenses of `file`, in the order of their places: the count of a
/// block's, a class's or an interface's implementations, and "Run test" on
/// each test.
pub fn code_lenses(db: &dyn WorkspaceDataBase, file: File) -> Vec<CodeLens> {
    let mut lenses = vec![];
    let _ = semantic_index(db, file).walk_hir(db, &mut |node| {
        if let Some(lens) = node.code_lens(db) {
            lenses.push(lens);
        }
        ControlFlow::Continue(())
    });
    lenses.extend(test_lenses(db, file));
    lenses.sort_by_key(|lens| (lens.range.start.line, lens.range.start.character));
    lenses
}

impl<'db> CodeLensHandler<'db> for HirNode<'db> {
    fn code_lens(&self, db: &'db dyn WorkspaceDataBase) -> Option<CodeLens> {
        match self {
            HirNode::PouDecl(pou) => pou.code_lens(db),
            _ => None,
        }
    }
}

impl<'db> CodeLensHandler<'db> for Pou<'db> {
    fn code_lens(&'db self, db: &'db dyn WorkspaceDataBase) -> Option<CodeLens> {
        match self {
            Pou::FunctionBlock(_) | Pou::Class(_) | Pou::Interface(_) => {
                let implementations = descendants(db, *self);
                if implementations.is_empty() {
                    None
                } else {
                    Some(CodeLens {
                        range: hir::denormalize(
                            db,
                            self.get_scope_id(db).file(db),
                            &self.get_span(db),
                        )
                        .unwrap_or_default(),
                        command: Some(Command {
                            title: format!(
                                "{} implementation{}",
                                implementations.len(),
                                if implementations.len() > 1 { "s" } else { "" }
                            ),
                            command: "rk.showImplementations".into(),
                            arguments: Some(vec![
                                to_value(self.get_scope_id(db).file(db).url(db).as_str()).unwrap(),
                                to_value(
                                    hir::denormalize(
                                        db,
                                        self.get_scope_id(db).file(db),
                                        &self.get_name_span(db),
                                    )
                                    .unwrap_or_default()
                                    .start,
                                )
                                .unwrap(),
                            ]),
                        }),
                        data: None,
                    })
                }
            }
            _ => None,
        }
    }
}
