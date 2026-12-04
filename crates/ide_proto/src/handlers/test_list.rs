// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! `rk/tests`: the tests `rk test` runs, so that an editor lists them
//! without reading the files itself, and the "Run test" lens on each. Both
//! read [`hir::hir_ty::test_pous`], which says what a test is and the name
//! `rk test` gives it.

use auto_lsp::default::db::file::File;
use auto_lsp::lsp_types::{CodeLens, Command, Range, TextDocumentIdentifier, Url};
use db::WorkspaceDataBase;
use hir::hir_def::pous::pou::Pou;
use hir::hir_ty::test_pous::{file_tests, test_name};
use hir::{HasName, HasPragmas, HirNodeInfo};
use serde::{Deserialize, Serialize};

/// What `rk/tests` is asked: the tests of one document of the workspace, or
/// with none, of the whole workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_document: Option<TextDocumentIdentifier>,
}

/// A test `rk test` runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestItem {
    /// The name `rk test` prints the test under and finds it by
    /// (`Plant.test_pump`).
    pub name: String,
    pub kind: TestKind,
    /// The document that declares it.
    pub uri: Url,
    /// From its `{test}` to the end of its declaration.
    pub range: Range,
    /// Its name.
    pub selection_range: Range,
}

/// How `rk test` runs a test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TestKind {
    /// A FUNCTION, called once.
    Function,
    /// A FUNCTION_BLOCK, called cycle by cycle until its `DONE` is TRUE.
    FunctionBlock,
}

/// A test, with the range of its `{test}`, where its lens is drawn.
struct Listed {
    item: TestItem,
    marker: Range,
}

fn listed(db: &dyn WorkspaceDataBase, file: File) -> Vec<Listed> {
    file_tests(db, file)
        .into_iter()
        .filter_map(|test| {
            let (marker, kind) = match test {
                Pou::Function(f) => (f.test_pragma(db)?, TestKind::Function),
                Pou::FunctionBlock(fb) => (fb.test_pragma(db)?, TestKind::FunctionBlock),
                _ => return None,
            };
            let marker = hir::denormalize(db, file, &marker.get_span(db))?;
            let declaration = hir::denormalize(db, file, &test.get_span(db))?;
            Some(Listed {
                item: TestItem {
                    name: test_name(db, test).text(db).to_string(),
                    kind,
                    uri: file.url(db).clone(),
                    range: Range::new(marker.start, declaration.end),
                    selection_range: hir::denormalize(db, file, &test.get_name_span(db))?,
                },
                marker,
            })
        })
        .collect()
}

/// The tests `file` declares, in source order.
pub fn tests_of_file(db: &dyn WorkspaceDataBase, file: File) -> Vec<TestItem> {
    listed(db, file).into_iter().map(|test| test.item).collect()
}

/// The tests of the workspace: its files' in the order of their URLs, each
/// file's in source order. A library's are left out, as `rk test` leaves
/// them out.
pub fn workspace_tests(db: &dyn WorkspaceDataBase) -> Vec<TestItem> {
    db.get_files()
        .iter()
        .flat_map(|file| tests_of_file(db, *file))
        .collect()
}

/// The "Run test" lens of each test of `file`, on its `{test}`, so that the
/// editor draws it right above the mark: it runs the test by its name.
pub fn test_lenses(db: &dyn WorkspaceDataBase, file: File) -> Vec<CodeLens> {
    listed(db, file)
        .into_iter()
        .map(|test| CodeLens {
            range: test.marker,
            command: Some(Command {
                title: "$(testing-run-icon) Run test".into(),
                command: "rk.runTest".into(),
                arguments: Some(vec![
                    serde_json::to_value(test.item.uri.as_str()).unwrap(),
                    serde_json::to_value(&test.item.name).unwrap(),
                ]),
            }),
            data: None,
        })
        .collect()
}
