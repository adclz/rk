// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

#![allow(unused)]
use std::ops::Deref;

use ast::generated::{ExternalVarKind, GlobalVarKind};
use auto_lsp::core::ast::AstNode;
use auto_lsp::lsp_types::{self, Position};
use auto_lsp::tree_sitter::{self, Point};
use auto_lsp::{anyhow, default::db::file::File};
use salsa::Accumulator;

use crate::builder::expression::ParseDirectVariable;
use crate::builder::semantic_index::SemanticIndexBuilder;
use crate::builder::{Parse, ParseSpec, ParseSpecInit, ParseVarSection, SpecInitResult};
use crate::check::errors::ToIdeDiagnostic;
use crate::check::errors::e00_syntax::SyntaxError;
use crate::hir_def::expressions::spec::{ElementarySpec, Spec, SpecKind};
use crate::hir_def::interned::identifier::Ident;
use crate::hir_def::pous::variable::{DirectVariable, LocatedVariable, VariableDecl, VariableKind};
use crate::{AstId, HirNodeInfo, Qualifier};
use ide_diagnostic::IdeDiagnostic;

/// Convert a RETAIN/NON_RETAIN AST token to a `Qualifier`.
/// `RETAIN` or `NON_RETAIN` as a qualifier.
pub(super) fn token_qualifier(token: &ast::generated::Operators_2) -> Qualifier {
    match token {
        ast::generated::Operators_2::Token_RETAIN(_) => Qualifier::RETAIN,
        ast::generated::Operators_2::Token_NON_RETAIN(_) => Qualifier::NON_RETAIN,
    }
}

/// The qualifier written on a section, a struct element or a program
/// instance, `on` being the span that names it. Both written is E0031, and
/// the first is kept.
pub(super) fn retain_qualifier<'db>(
    sema: &mut SemanticIndexBuilder<'db>,
    retain: &Option<
        auto_lsp::core::ast::AstNodeId<ast::generated::ERRDoubledQualifier_NONRETAIN_RETAIN>,
    >,
    on: tree_sitter::Range,
) -> Qualifier {
    type Retain = ast::generated::ERRDoubledQualifier_NONRETAIN_RETAIN;
    match retain.as_ref().map(|r| r.cast(sema.ast)) {
        Some(Retain::Token_RETAIN(_)) => Qualifier::RETAIN,
        Some(Retain::Token_NON_RETAIN(_)) => Qualifier::NON_RETAIN,
        Some(Retain::ERRDoubledQualifier(err)) => {
            let first = err.first.cast(sema.ast);
            report_doubled_qualifier(sema, on, first.get_range().to_owned(), &err.extra);
            token_qualifier(first)
        }
        None => Qualifier::empty(),
    }
}

/// `{transient}` before a declaration's names, as the qualifier it gives
/// each of them.
pub(super) fn transient_mark(
    pragma: &Option<auto_lsp::core::ast::AstNodeId<ast::generated::TransientPragma>>,
) -> Qualifier {
    match pragma {
        Some(_) => Qualifier::TRANSIENT,
        None => Qualifier::empty(),
    }
}

/// E0031 on the qualifier after the first, `on` naming what is qualified.
pub(super) fn report_doubled_qualifier<'db, T: AstNode>(
    sema: &mut SemanticIndexBuilder<'db>,
    on: tree_sitter::Range,
    first: tree_sitter::Range,
    extra: &[auto_lsp::core::ast::AstNodeId<T>],
) {
    if let Some(second) = extra.first() {
        sema.errors.push(
            SyntaxError::DoubledQualifier {
                on,
                first,
                second: second.cast(sema.ast).get_range().to_owned(),
            }
            .to_diagnostic(sema.db, sema.file),
        );
    }
}

/// The keyword opening a section, for a report on the section.
pub(super) fn section_keyword<'db>(
    sema: &SemanticIndexBuilder<'db>,
    node: &impl AstNode,
) -> tree_sitter::Range {
    crate::check::errors::first_word(sema.db, sema.file, node.get_range())
}

impl<'db> ParseVarSection<'db> for ast::generated::InputDecls {
    fn parse(&self, sema: &mut SemanticIndexBuilder<'db>, section: &mut Vec<VariableDecl<'db>>) {
        let qualifier = retain_qualifier(sema, &self.retain, section_keyword(sema, self));
        for child in self.children.iter() {
            match child.cast(sema.ast) {
                ast::generated::ERRVariableWithNoSpec_InputVar::ERRVariableWithNoSpec(child) => {
                    sema.errors.push(
                        SyntaxError::MissingVarType(child.get_range().to_owned())
                            .to_diagnostic(sema.db, sema.file),
                    );
                    continue;
                }
                ast::generated::ERRVariableWithNoSpec_InputVar::InputVar(child) => {
                    match child.Type.cast(sema.ast) {
                        ast::generated::InputVarKind::VarDeclInit(var_decl) => {
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = var_decl.to_spec_init(sema);
                                let Some(result) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::Input,
                                    qualifier
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    result.spec,
                                    result.init,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                        ast::generated::InputVarKind::ArrayConformand(var_decl) => {
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = var_decl.to_spec(sema);
                                let Some(spec) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::Input,
                                    qualifier
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    spec,
                                    None,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                        ast::generated::InputVarKind::EdgeDecl(edge_decl) => {
                            let edge = edge_qualifier(edge_decl, sema);
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = edge_decl.to_spec_init(sema);
                                let Some(result) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::Input,
                                    qualifier
                                        | edge
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    result.spec,
                                    result.init,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                        ast::generated::InputVarKind::VariadicDecl(variadic_decl) => {
                            // A PROGRAM's inputs parse as a FUNCTION's. It is an
                            // instance, whose inputs are its members, so a pack is
                            // refused here (E0029) and never declared.
                            if let Some(holder) = sema.instance_inputs {
                                sema.errors.push(
                                    SyntaxError::VariadicNotAllowed {
                                        span: child.get_range().to_owned(),
                                        holder,
                                    }
                                    .to_diagnostic(sema.db, sema.file),
                                );
                                continue;
                            }
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = variadic_decl.Type.cast(sema.ast).to_spec(sema);
                                let Some(spec) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::Input,
                                    qualifier
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    true,
                                    spec,
                                    None,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
}

impl<'db> ParseVarSection<'db> for ast::generated::FbInputDecls {
    fn parse(&self, sema: &mut SemanticIndexBuilder<'db>, section: &mut Vec<VariableDecl<'db>>) {
        let qualifier = retain_qualifier(sema, &self.retain, section_keyword(sema, self));
        for child in self.children.iter() {
            match child.cast(sema.ast) {
                ast::generated::ERRVariableWithNoSpec_FbInputVar::ERRVariableWithNoSpec(child) => {
                    sema.errors.push(
                        SyntaxError::MissingVarType(child.get_range().to_owned())
                            .to_diagnostic(sema.db, sema.file),
                    );
                    continue;
                }
                ast::generated::ERRVariableWithNoSpec_FbInputVar::FbInputVar(child) => {
                    match child.Type.cast(sema.ast) {
                        // Named by the parser (E0029): no variable is declared.
                        ast::generated::FbInputVarKind::ERRVariadicFbInput(_) => {
                            sema.errors.push(
                                SyntaxError::VariadicNotAllowed {
                                    span: child.get_range().to_owned(),
                                    holder: "FUNCTION_BLOCK",
                                }
                                .to_diagnostic(sema.db, sema.file),
                            );
                        }
                        ast::generated::FbInputVarKind::VarDeclInit(var_decl) => {
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = var_decl.to_spec_init(sema);
                                let Some(result) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::Input,
                                    qualifier
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    result.spec,
                                    result.init,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                        ast::generated::FbInputVarKind::ArrayConformand(var_decl) => {
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = var_decl.to_spec(sema);
                                let Some(spec) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::Input,
                                    qualifier
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    spec,
                                    None,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                        ast::generated::FbInputVarKind::EdgeDecl(edge_decl) => {
                            let edge = edge_qualifier(edge_decl, sema);
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = edge_decl.to_spec_init(sema);
                                let Some(result) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::Input,
                                    qualifier
                                        | edge
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    result.spec,
                                    result.init,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
}

impl<'db> ParseVarSection<'db> for ast::generated::OutputDecls {
    fn parse(&self, sema: &mut SemanticIndexBuilder<'db>, section: &mut Vec<VariableDecl<'db>>) {
        let qualifier = retain_qualifier(sema, &self.retain, section_keyword(sema, self));
        for child in self.children.iter() {
            match child.cast(sema.ast) {
                ast::generated::ERRVariableWithNoSpec_OutputVar::ERRVariableWithNoSpec(child) => {
                    sema.errors.push(
                        SyntaxError::MissingVarType(child.get_range().to_owned())
                            .to_diagnostic(sema.db, sema.file),
                    );
                    continue;
                }
                ast::generated::ERRVariableWithNoSpec_OutputVar::OutputVar(child) => {
                    match child.Type.cast(sema.ast) {
                        ast::generated::OutputVarKind::VarDeclInit(var_decl) => {
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = var_decl.to_spec_init(sema);
                                let Some(result) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::Output,
                                    qualifier
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    result.spec,
                                    result.init,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                        ast::generated::OutputVarKind::ArrayConformand(var_decl) => {
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = var_decl.to_spec(sema);
                                let Some(spec) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::Output,
                                    qualifier
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    spec,
                                    None,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
}

impl<'db> ParseVarSection<'db> for ast::generated::FbOutputDecls {
    fn parse(&self, sema: &mut SemanticIndexBuilder<'db>, section: &mut Vec<VariableDecl<'db>>) {
        let qualifier = retain_qualifier(sema, &self.retain, section_keyword(sema, self));
        for child in self.children.iter() {
            match child.cast(sema.ast) {
                ast::generated::ERRVariableWithNoSpec_FbOutputVar::ERRVariableWithNoSpec(child) => {
                    sema.errors.push(
                        SyntaxError::MissingVarType(child.get_range().to_owned())
                            .to_diagnostic(sema.db, sema.file),
                    );
                    continue;
                }
                ast::generated::ERRVariableWithNoSpec_FbOutputVar::FbOutputVar(child) => {
                    match child.Type.cast(sema.ast) {
                        ast::generated::FbOutputVarKind::VarDeclInit(var_decl) => {
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = var_decl.to_spec_init(sema);
                                let Some(result) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::Output,
                                    qualifier
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    result.spec,
                                    result.init,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                        ast::generated::FbOutputVarKind::ArrayConformand(var_decl) => {
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = var_decl.to_spec(sema);
                                let Some(spec) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::Output,
                                    qualifier
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    spec,
                                    None,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
}

impl<'db> ParseVarSection<'db> for ast::generated::TempVarDecls {
    fn parse(&self, sema: &mut SemanticIndexBuilder<'db>, section: &mut Vec<VariableDecl<'db>>) {
        for child in self.children.iter() {
            match child.cast(sema.ast) {
                ast::generated::ERRVariableWithNoSpec_TempVar::ERRVariableWithNoSpec(child) => {
                    sema.errors.push(
                        SyntaxError::MissingVarType(child.get_range().to_owned())
                            .to_diagnostic(sema.db, sema.file),
                    );
                    continue;
                }
                ast::generated::ERRVariableWithNoSpec_TempVar::TempVar(child) => {
                    match child.Type.cast(sema.ast) {
                        ast::generated::TempVarKind::VarDecl(var_decl) => {
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = var_decl.to_spec_init(sema);
                                let Some(result) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::Temp,
                                    Qualifier::empty()
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    result.spec,
                                    result.init,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                        ast::generated::TempVarKind::RefSpec(var_decl) => {
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = var_decl.to_spec_init(sema);
                                let Some(result) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::Temp,
                                    Qualifier::empty()
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    result.spec,
                                    result.init,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
}

impl<'db> ParseVarSection<'db> for ast::generated::InOutDecls {
    fn parse(&self, sema: &mut SemanticIndexBuilder<'db>, section: &mut Vec<VariableDecl<'db>>) {
        let qualifier = retain_qualifier(sema, &self.retain, section_keyword(sema, self));
        for child in self.children.iter() {
            match child.cast(sema.ast) {
                ast::generated::ERRVariableWithNoSpec_InOutVar::ERRVariableWithNoSpec(child) => {
                    sema.errors.push(
                        SyntaxError::MissingVarType(child.get_range().to_owned())
                            .to_diagnostic(sema.db, sema.file),
                    );
                    continue;
                }
                ast::generated::ERRVariableWithNoSpec_InOutVar::InOutVar(child) => {
                    match child.Type.cast(sema.ast) {
                        ast::generated::InOutVarKind::ArrayConformand(var_decl) => {
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = var_decl.to_spec(sema);
                                let Some(spec) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::InOut,
                                    qualifier
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    spec,
                                    None,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                        ast::generated::InOutVarKind::VarDecl(var_decl) => {
                            for variable in child.variables.cast(sema.ast).children.iter() {
                                let r =
                                    Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                                let Some(var_name) = sema.try_parse(r) else {
                                    continue;
                                };
                                let r = var_decl_spec_init(var_decl, sema, true);
                                let Some(result) = sema.try_parse(r) else {
                                    continue;
                                };
                                section.push(sema.new_variable(
                                    var_name,
                                    variable.cast(sema.ast).into(),
                                    VariableKind::InOut,
                                    qualifier
                                        | transient_mark(&child.variables.cast(sema.ast).transient),
                                    false,
                                    result.spec,
                                    result.init,
                                    child.into(),
                                    sema.current_scope,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
}

impl<'db> ParseVarSection<'db> for ast::generated::ExternalVarDecls {
    fn parse(&self, sema: &mut SemanticIndexBuilder<'db>, section: &mut Vec<VariableDecl<'db>>) {
        for child in self.children.iter() {
            match child.cast(sema.ast) {
                ast::generated::ERRVariableWithNoSpec_ExternalDecl::ExternalDecl(child) => {
                    match child.Type.cast(sema.ast) {
                        ExternalVarKind::VarDecl(var_decl) => {
                            let r = Ident::from_node(sema.db, sema.file, child.name.cast(sema.ast));
                            let Some(var_name) = sema.try_parse(r) else {
                                continue;
                            };
                            let r = var_decl.to_spec_init(sema);
                            let Some(result) = sema.try_parse(r) else {
                                continue;
                            };
                            section.push(sema.new_variable(
                                var_name,
                                child.name.cast(sema.ast).into(),
                                VariableKind::External,
                                if self.constant.is_some() {
                                    Qualifier::CONSTANT
                                } else {
                                    Qualifier::empty()
                                } | transient_mark(&child.transient),
                                false,
                                result.spec,
                                result.init,
                                child.into(),
                                sema.current_scope,
                            ));
                        }
                        ExternalVarKind::ArrayConformand(var_decl) => {
                            let r = Ident::from_node(sema.db, sema.file, child.name.cast(sema.ast));
                            let Some(var_name) = sema.try_parse(r) else {
                                continue;
                            };
                            let r = var_decl.to_spec(sema);
                            let Some(spec) = sema.try_parse(r) else {
                                continue;
                            };
                            section.push(sema.new_variable(
                                var_name,
                                child.name.cast(sema.ast).into(),
                                VariableKind::External,
                                if self.constant.is_some() {
                                    Qualifier::CONSTANT
                                } else {
                                    Qualifier::empty()
                                } | transient_mark(&child.transient),
                                false,
                                spec,
                                None,
                                child.into(),
                                sema.current_scope,
                            ));
                        }
                    }
                }
                ast::generated::ERRVariableWithNoSpec_ExternalDecl::ERRVariableWithNoSpec(
                    child,
                ) => {
                    sema.errors.push(
                        SyntaxError::MissingVarType(child.get_range().to_owned())
                            .to_diagnostic(sema.db, sema.file),
                    );
                    continue;
                }
            }
        }
    }
}

/// Build the `VariableDecl` for one `name AT %IX0.0 : BOOL;` declaration.
///
/// The address is kept on the variable (`VariableDecl::location`) rather than
/// dropped, so the binding survives into HIR. IEC allows the name to be
/// omitted for a direct-access-only declaration; there is nothing to call it
/// then, so the address stands in as the name. Either way it is refused
/// (E1417) until an I/O band exists.
fn push_located_var<'db>(
    sema: &mut SemanticIndexBuilder<'db>,
    section: &mut Vec<VariableDecl<'db>>,
    qualifier: Qualifier,
    loc_var_decl: &ast::generated::LocVarDecl,
) {
    let r = loc_var_decl
        .located_at
        .cast(sema.ast)
        .children
        .cast(sema.ast)
        .to_direct_variable(sema);
    let Some(location) = sema.try_parse(r) else {
        return;
    };

    let (name, name_node): (Ident, AstId) = match loc_var_decl.variable_name.as_ref() {
        Some(n) => {
            let r = Ident::from_node(sema.db, sema.file, n.cast(sema.ast));
            match sema.try_parse(r) {
                Some(name) => (name, n.cast(sema.ast).into()),
                None => return,
            }
        }
        None => (
            Ident::new(
                sema.db,
                compact_str::CompactString::from(location.to_address(sema.db)),
            ),
            loc_var_decl.located_at.cast(sema.ast).into(),
        ),
    };

    let r = loc_var_decl.spec_init.cast(sema.ast).to_spec_init(sema);
    let Some(result) = sema.try_parse(r) else {
        return;
    };

    section.push(sema.new_variable_at(
        name,
        name_node,
        VariableKind::Var,
        qualifier,
        false,
        result.spec,
        result.init,
        Some(location),
        loc_var_decl.into(),
        sema.current_scope,
    ));
}

impl<'db> ParseVarSection<'db> for ast::generated::VarDecls {
    fn parse(&self, sema: &mut SemanticIndexBuilder<'db>, section: &mut Vec<VariableDecl<'db>>) {
        if let Some(ast::generated::CONSTANT_ERRDoubledConstant::ERRDoubledConstant(err)) =
            self.constant.as_ref().map(|c| c.cast(sema.ast))
        {
            let first = err.first.cast(sema.ast).get_range().to_owned();
            report_doubled_qualifier(sema, section_keyword(sema, self), first, &err.extra);
        }
        let qualifier = if self.constant.is_some() {
            Qualifier::CONSTANT
        } else {
            Qualifier::empty()
        };
        for child in self.children.iter() {
            match child.cast(sema.ast) {
                ast::generated::ERRVariableWithNoSpec_LocVarDecl_VarDeclInitList::ERRVariableWithNoSpec(
                    child,
                ) => {
                    sema.errors.push(
                        SyntaxError::MissingVarType(child.get_range().to_owned())
                            .to_diagnostic(sema.db, sema.file),
                    );
                    continue;
                }
                ast::generated::ERRVariableWithNoSpec_LocVarDecl_VarDeclInitList::VarDeclInitList(
                    var_decl,
                ) => {
                    for variable in var_decl.variables.cast(sema.ast).children.iter() {
                        let r = Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                        let Some(var_name) = sema.try_parse(r) else {
                            continue;
                        };
                        let r = var_decl.Type.cast(sema.ast).to_spec_init(sema);
                        let Some(result) = sema.try_parse(r) else {
                            continue;
                        };
                        section.push(sema.new_variable(
                            var_name,
                            variable.cast(sema.ast).into(),
                            VariableKind::Var,
                            qualifier | transient_mark(&var_decl.variables.cast(sema.ast).transient),
                            false,
                            result.spec,
                            result.init,
                            var_decl.into(),
                            sema.current_scope,
                        ));
                    }
                }
                // `name AT %IX0.0 : BOOL;` — IEC declares located variables in
                // a plain VAR block (Loc_Var_Decls), so they arrive beside
                // ordinary ones and become ordinary VariableDecls that carry
                // their address.
                ast::generated::ERRVariableWithNoSpec_LocVarDecl_VarDeclInitList::LocVarDecl(
                    loc_var_decl,
                ) => push_located_var(sema, section, qualifier, loc_var_decl),
            }
        }
    }
}

impl<'db> ParseVarSection<'db> for ast::generated::RetainVarDecls {
    fn parse(&self, sema: &mut SemanticIndexBuilder<'db>, section: &mut Vec<VariableDecl<'db>>) {
        if let ast::generated::ERRDoubledRetain_RETAIN::ERRDoubledRetain(err) =
            self.retain.cast(sema.ast)
        {
            let first = err.first.cast(sema.ast).get_range().to_owned();
            report_doubled_qualifier(sema, section_keyword(sema, self), first, &err.extra);
        }
        for child in self.children.iter() {
            match child.cast(sema.ast) {
                ast::generated::ERRVariableWithNoSpec_LocVarDecl_VarDeclInitList::ERRVariableWithNoSpec(
                    child,
                ) => {
                    sema.errors.push(
                        SyntaxError::MissingVarType(child.get_range().to_owned())
                            .to_diagnostic(sema.db, sema.file),
                    );
                    continue;
                }
                ast::generated::ERRVariableWithNoSpec_LocVarDecl_VarDeclInitList::VarDeclInitList(
                    var_decl,
                ) => {
                    for variable in var_decl.variables.cast(sema.ast).children.iter() {
                        let r = Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                        let Some(var_name) = sema.try_parse(r) else {
                            continue;
                        };
                        let r = var_decl.Type.cast(sema.ast).to_spec_init(sema);
                        let Some(result) = sema.try_parse(r) else {
                            continue;
                        };
                        section.push(sema.new_variable(
                            var_name,
                            variable.cast(sema.ast).into(),
                            VariableKind::Var,
                            Qualifier::RETAIN | transient_mark(&var_decl.variables.cast(sema.ast).transient),
                            false,
                            result.spec,
                            result.init,
                            var_decl.into(),
                            sema.current_scope,
                        ));
                    }
                }
                // `name AT %IX0.0 : BOOL;` — IEC declares located variables in
                // a plain VAR block (Loc_Var_Decls), so they arrive beside
                // ordinary ones and become ordinary VariableDecls that carry
                // their address.
                ast::generated::ERRVariableWithNoSpec_LocVarDecl_VarDeclInitList::LocVarDecl(
                    loc_var_decl,
                ) => push_located_var(sema, section, Qualifier::RETAIN, loc_var_decl),
            }
        }
    }
}

impl<'db> ParseVarSection<'db> for ast::generated::NoRetainVarDecls {
    fn parse(&self, sema: &mut SemanticIndexBuilder<'db>, section: &mut Vec<VariableDecl<'db>>) {
        if let ast::generated::ERRDoubledNonRetain_NONRETAIN::ERRDoubledNonRetain(err) =
            self.retain.cast(sema.ast)
        {
            let first = err.first.cast(sema.ast).get_range().to_owned();
            report_doubled_qualifier(sema, section_keyword(sema, self), first, &err.extra);
        }
        for child in self.children.iter() {
            match child.cast(sema.ast) {
                ast::generated::ERRVariableWithNoSpec_LocVarDecl_VarDeclInitList::ERRVariableWithNoSpec(
                    err,
                ) => {
                    sema.errors.push(
                        SyntaxError::MissingVarType(err.get_range().to_owned())
                            .to_diagnostic(sema.db, sema.file),
                    );
                    continue;
                }
                ast::generated::ERRVariableWithNoSpec_LocVarDecl_VarDeclInitList::VarDeclInitList(
                    var_decl,
                ) => {
                    for variable in var_decl.variables.cast(sema.ast).children.iter() {
                        let r = Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                        let Some(var_name) = sema.try_parse(r) else {
                            continue;
                        };
                        let r = var_decl.Type.cast(sema.ast).to_spec_init(sema);
                        let Some(result) = sema.try_parse(r) else {
                            continue;
                        };
                        section.push(sema.new_variable(
                            var_name,
                            variable.cast(sema.ast).into(),
                            VariableKind::Var,
                            Qualifier::NON_RETAIN | transient_mark(&var_decl.variables.cast(sema.ast).transient),
                            false,
                            result.spec,
                            result.init,
                            var_decl.into(),
                            sema.current_scope,
                        ));
                    }
                }
                // `name AT %IX0.0 : BOOL;` — IEC declares located variables in
                // a plain VAR block (Loc_Var_Decls), so they arrive beside
                // ordinary ones and become ordinary VariableDecls that carry
                // their address.
                ast::generated::ERRVariableWithNoSpec_LocVarDecl_VarDeclInitList::LocVarDecl(
                    loc_var_decl,
                ) => push_located_var(sema, section, Qualifier::NON_RETAIN, loc_var_decl),
            }
        }
    }
}

impl<'db> ParseVarSection<'db> for ast::generated::LocPartlyVarDecl {
    fn parse(&self, sema: &mut SemanticIndexBuilder<'db>, section: &mut Vec<VariableDecl<'db>>) {
        let qualifier = retain_qualifier(sema, &self.retain, section_keyword(sema, self));
        for child in self.children.iter() {
            let r = Ident::from_node(
                sema.db,
                sema.file,
                child.cast(sema.ast).variable_name.cast(sema.ast),
            );
            let Some(var_name) = sema.try_parse(r) else {
                continue;
            };
            let r = child.cast(sema.ast).to_spec_init(sema);
            let Some(result) = sema.try_parse(r) else {
                continue;
            };
            // `%I*`: the area, and no address yet. Built with `new_variable`,
            // the location was dropped and the variable was an ordinary one.
            let area_node = child.cast(sema.ast).IQM.cast(sema.ast);
            let r = Ident::from_node(sema.db, sema.file, area_node);
            let location = sema.try_parse(r).map(|area| {
                let dv = DirectVariable::new(
                    sema.db,
                    area,
                    true,
                    vec![],
                    area_node.into(),
                    sema.current_scope,
                );
                sema.register_node(
                    area_node.into(),
                    crate::hir_def::hir_node::HirNode::DirectVariable(dv),
                );
                dv
            });
            section.push(sema.new_variable_at(
                var_name,
                child.cast(sema.ast).variable_name.cast(sema.ast).into(),
                VariableKind::Var,
                qualifier,
                false,
                result.spec,
                result.init,
                location,
                child.cast(sema.ast).into(),
                sema.current_scope,
            ));
        }
    }
}

impl<'db> ParseVarSection<'db> for ast::generated::GlobalVarDecls {
    fn parse(&self, sema: &mut SemanticIndexBuilder<'db>, section: &mut Vec<VariableDecl<'db>>) {
        type Qual = ast::generated::CONSTANT_ERRDoubledGlobalQualifier_RETAIN;
        let qualifier = match self.constant_or_retain.as_ref().map(|c| c.cast(sema.ast)) {
            Some(Qual::Token_CONSTANT(_)) => Qualifier::CONSTANT,
            Some(Qual::Token_RETAIN(_)) => Qualifier::RETAIN,
            // Both written: reported on the section (E0031), the first kept.
            Some(Qual::ERRDoubledGlobalQualifier(err)) => {
                let first = err.first.cast(sema.ast);
                let span = first.get_range().to_owned();
                report_doubled_qualifier(sema, section_keyword(sema, self), span, &err.extra);
                match first {
                    ast::generated::Operators_1::Token_CONSTANT(_) => Qualifier::CONSTANT,
                    ast::generated::Operators_1::Token_RETAIN(_) => Qualifier::RETAIN,
                }
            }
            None => Qualifier::empty(),
        };
        for child in self.children.iter() {
            match child.cast(sema.ast).Type.cast(sema.ast) {
                GlobalVarKind::NamespaceAccess(var_decl) => {
                    // `name AT %IX0.0` — the grammar admits the AT clause
                    // only alongside a single name, so one location at most.
                    let location = child
                        .cast(sema.ast)
                        .spec
                        .cast(sema.ast)
                        .children
                        .as_ref()
                        .and_then(|la| {
                            let r = la
                                .cast(sema.ast)
                                .children
                                .cast(sema.ast)
                                .to_direct_variable(sema);
                            sema.try_parse(r)
                        });
                    for variable in child.cast(sema.ast).spec.cast(sema.ast).name.iter() {
                        let r = Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                        let Some(name) = sema.try_parse(r) else {
                            continue;
                        };
                        let r = var_decl.to_spec_init(sema);
                        let Some(result) = sema.try_parse(r) else {
                            continue;
                        };
                        section.push(sema.new_variable_at(
                            name,
                            variable.cast(sema.ast).into(),
                            VariableKind::Global,
                            qualifier
                                | transient_mark(
                                    &child.cast(sema.ast).spec.cast(sema.ast).transient,
                                ),
                            false,
                            result.spec,
                            result.init,
                            location,
                            child.cast(sema.ast).into(),
                            sema.current_scope,
                        ))
                    }
                }
                // A global spec is a NAME LIST (`ga, gb : INT;`) or a single
                // located name (`sensor AT %IX0.0 : BOOL;`) — never one bare
                // identifier. Naming the variable after the whole spec node
                // took its TEXT, so the declaration produced one global
                // called "ga, gb" (or "sensor AT %IX0.0") that no reference
                // and no VAR_EXTERNAL could ever resolve. One variable per
                // declared name, each carrying its own name span, as every
                // other section does.
                GlobalVarKind::LocVarSpecInit(var_decl) => {
                    // `name AT %IX0.0` — the grammar admits the AT clause
                    // only alongside a single name, so one location at most.
                    let location = child
                        .cast(sema.ast)
                        .spec
                        .cast(sema.ast)
                        .children
                        .as_ref()
                        .and_then(|la| {
                            let r = la
                                .cast(sema.ast)
                                .children
                                .cast(sema.ast)
                                .to_direct_variable(sema);
                            sema.try_parse(r)
                        });
                    for variable in child.cast(sema.ast).spec.cast(sema.ast).name.iter() {
                        let r = Ident::from_node(sema.db, sema.file, variable.cast(sema.ast));
                        let Some(name) = sema.try_parse(r) else {
                            continue;
                        };
                        let r = var_decl.to_spec_init(sema);
                        let Some(result) = sema.try_parse(r) else {
                            continue;
                        };
                        section.push(sema.new_variable_at(
                            name,
                            variable.cast(sema.ast).into(),
                            VariableKind::Global,
                            qualifier
                                | transient_mark(
                                    &child.cast(sema.ast).spec.cast(sema.ast).transient,
                                ),
                            false,
                            result.spec,
                            result.init,
                            location,
                            child.cast(sema.ast).into(),
                            sema.current_scope,
                        ))
                    }
                }
            }
        }
    }
}

/// The type an edge input is declared with. The edge itself is a qualifier
/// of the input ([`edge_qualifier`]), not a type, and one declared on a type
/// other than BOOL is refused once the type is known (E0321).
impl<'db> ParseSpecInit<'db> for ast::generated::EdgeDecl {
    fn to_spec_init(
        &self,
        sema: &mut SemanticIndexBuilder<'db>,
    ) -> anyhow::Result<SpecInitResult<'db>, IdeDiagnostic> {
        let spec = self.Type.cast(sema.ast).to_spec(sema)?;
        Ok(SpecInitResult::new(spec, None))
    }
}

/// The qualifier an edge declaration gives its inputs: `R_EDGE`, `F_EDGE`, or
/// none for one started and not finished, which is E0014, once per
/// declaration.
fn edge_qualifier<'db>(
    edge_decl: &ast::generated::EdgeDecl,
    sema: &mut SemanticIndexBuilder<'db>,
) -> Qualifier {
    match edge_decl.edge.cast(sema.ast) {
        ast::generated::ERRInvalidEdgeQualifier_FEDGE_REDGE::ERRInvalidEdgeQualifier(err) => {
            sema.errors.push(
                SyntaxError::IncompleteEdgeQualifier(err.get_range().to_owned())
                    .to_diagnostic(sema.db, sema.file),
            );
            Qualifier::empty()
        }
        ast::generated::ERRInvalidEdgeQualifier_FEDGE_REDGE::Token_F_EDGE(_) => Qualifier::F_EDGE,
        ast::generated::ERRInvalidEdgeQualifier_FEDGE_REDGE::Token_R_EDGE(_) => Qualifier::R_EDGE,
    }
}

impl<'db> ParseSpecInit<'db> for ast::generated::LocPartlyVar {
    fn to_spec_init(
        &self,
        sema: &mut SemanticIndexBuilder<'db>,
    ) -> anyhow::Result<SpecInitResult<'db>, IdeDiagnostic> {
        let spec = self
            .spec
            .cast(sema.ast)
            .children
            .cast(sema.ast)
            .to_spec(sema)?;
        Ok(SpecInitResult::new(spec, None))
    }
}

impl<'db> ParseSpecInit<'db> for ast::generated::VarDecl {
    fn to_spec_init(
        &self,
        sema: &mut SemanticIndexBuilder<'db>,
    ) -> anyhow::Result<SpecInitResult<'db>, IdeDiagnostic> {
        var_decl_spec_init(self, sema, false)
    }
}

/// A VAR_IN_OUT's or a VAR_TEMP's declaration. A VAR_IN_OUT keeps its initial
/// value, which the head refuses unless the variable is a member of a
/// FUNCTION_BLOCK (E0004); a VAR_TEMP never takes one.
pub(super) fn var_decl_spec_init<'db>(
    decl: &ast::generated::VarDecl,
    sema: &mut SemanticIndexBuilder<'db>,
    keep_init: bool,
) -> anyhow::Result<SpecInitResult<'db>, IdeDiagnostic> {
    type Spec = ast::generated::ArrayTypeSpec_SimpleTypeSpec_StructTypeSpec_SubrangeTypeSpec;

    let spec = match decl.spec.cast(sema.ast) {
        Spec::ArrayTypeSpec(a) => a.to_spec(sema),
        Spec::SimpleTypeSpec(a) => a.to_spec(sema),
        Spec::StructTypeSpec(a) => a.to_spec(sema),
        // `VAR x : INT (0..100); END_VAR` — a subrange declared inline
        // rather than through a TYPE alias (IEC allows it).
        Spec::SubrangeTypeSpec(a) => a.to_spec(sema),
    };

    type Init = ast::generated::ArrayTypeInit_SimpleTypeInit_StructTypeInit;

    let init = match decl.init.as_ref().map(|i| i.cast(sema.ast)) {
        Some(Init::ArrayTypeInit(a)) => {
            let r = a.parse(sema);
            sema.try_parse(r)
        }
        Some(Init::SimpleTypeInit(a)) => {
            let r = a.parse(sema);
            sema.try_parse(r)
        }
        Some(Init::StructTypeInit(a)) => {
            let r = a.parse(sema);
            sema.try_parse(r)
        }
        None => None,
    };

    if let Some(init) = &decl.init
        && !keep_init
    {
        sema.errors.push(
            SyntaxError::UnexpectedVarInit(init.cast(sema.ast).get_range().to_owned())
                .to_diagnostic(sema.db, sema.file),
        );
    }

    match spec {
        Ok(spec) => Ok(SpecInitResult::new(
            spec,
            if keep_init { init } else { None },
        )),
        Err(err) => Err(err),
    }
}

impl<'db> ParseSpecInit<'db> for ast::generated::VarDeclInit {
    fn to_spec_init(
        &self,
        sema: &mut SemanticIndexBuilder<'db>,
    ) -> anyhow::Result<SpecInitResult<'db>, IdeDiagnostic> {
        type Spec =
            ast::generated::ArrayTypeSpec_RefTypeSpec_SimpleTypeSpec_StructTypeSpec_SubrangeTypeSpec;

        let spec = match self.spec.cast(sema.ast) {
            Spec::ArrayTypeSpec(a) => a.to_spec(sema),
            Spec::SimpleTypeSpec(a) => a.to_spec(sema),
            Spec::StructTypeSpec(a) => a.to_spec(sema),
            Spec::RefTypeSpec(target) => target.to_spec(sema),
            // Inline subrange with an initializer: `VAR x : INT (0..100) := 50;`
            Spec::SubrangeTypeSpec(a) => a.to_spec(sema),
        };

        type Init = ast::generated::ArrayTypeInit_SimpleTypeInit_StructTypeInit;
        let init = match self.init.as_ref().map(|i| i.cast(sema.ast)) {
            Some(Init::ArrayTypeInit(a)) => {
                let r = a.parse(sema);
                sema.try_parse(r)
            }
            Some(Init::SimpleTypeInit(a)) => {
                let r = a.parse(sema);
                sema.try_parse(r)
            }
            Some(Init::StructTypeInit(a)) => {
                let r = a.parse(sema);
                sema.try_parse(r)
            }
            None => None,
        };

        match spec {
            Ok(spec) => Ok(SpecInitResult::new(spec, init)),
            Err(err) => Err(err),
        }
    }
}

impl<'db> ParseSpecInit<'db> for ast::generated::LocVarSpecInit {
    fn to_spec_init(
        &self,
        sema: &mut SemanticIndexBuilder<'db>,
    ) -> anyhow::Result<SpecInitResult<'db>, IdeDiagnostic> {
        type Spec = ast::generated::ArrayTypeSpec_SimpleTypeSpec_StructTypeSpec_SubrangeTypeSpec;

        let spec = match self.spec.cast(sema.ast) {
            Spec::ArrayTypeSpec(a) => a.to_spec(sema),
            Spec::SimpleTypeSpec(a) => a.to_spec(sema),
            Spec::StructTypeSpec(a) => a.to_spec(sema),
            // `g : INT (0..10)` in a VAR_GLOBAL, a located VAR or a
            // VAR_CONFIG entry, as in a VAR.
            Spec::SubrangeTypeSpec(a) => a.to_spec(sema),
        };

        type Init = ast::generated::ArrayTypeInit_SimpleTypeInit_StructTypeInit;
        let init = match self.init.as_ref().map(|i| i.cast(sema.ast)) {
            Some(Init::ArrayTypeInit(a)) => {
                let r = a.parse(sema);
                sema.try_parse(r)
            }
            Some(Init::SimpleTypeInit(a)) => {
                let r = a.parse(sema);
                sema.try_parse(r)
            }
            Some(Init::StructTypeInit(a)) => {
                let r = a.parse(sema);
                sema.try_parse(r)
            }
            None => None,
        };

        match spec {
            Ok(spec) => Ok(SpecInitResult::new(spec, init)),
            Err(err) => Err(err),
        }
    }
}
