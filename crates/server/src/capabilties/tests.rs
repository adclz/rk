// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use auto_lsp::anyhow;
use db::WorkspaceDataBase;
use ide_proto::handlers::test_list::{TestItem, TestsParams, tests_of_file, workspace_tests};

/// `rk/tests`: the tests of the document asked for, none for a document the
/// workspace does not hold, or with none asked for, the workspace's.
pub fn tests(
    db: &impl WorkspaceDataBase,
    params: Option<TestsParams>,
) -> anyhow::Result<Vec<TestItem>> {
    Ok(match params.and_then(|params| params.text_document) {
        Some(document) => db
            .get_file(&document.uri)
            .map(|file| tests_of_file(db, file))
            .unwrap_or_default(),
        None => workspace_tests(db),
    })
}
