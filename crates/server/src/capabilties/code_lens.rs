// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use auto_lsp::{
    anyhow,
    lsp_types::{CodeLens, CodeLensParams},
};
use db::WorkspaceDataBase;

pub fn code_lens(
    db: &impl WorkspaceDataBase,
    params: CodeLensParams,
) -> anyhow::Result<Option<Vec<CodeLens>>> {
    let Some(file) = db.get_file(&params.text_document.uri) else {
        return Ok(None);
    };
    Ok(Some(ide_proto::handlers::code_lens::code_lenses(db, file)))
}
