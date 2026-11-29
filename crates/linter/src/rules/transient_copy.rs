// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use auto_lsp::lsp_types::DiagnosticSeverity;
use db::WorkspaceDataBase;
use hir::{
    HasName, HirNodeInfo, Qualifier,
    hir_def::{
        expressions::expression::{Expr, ExprKind, PrimaryExpr, VariableAccess},
        pous::variable::{StorageClass, VariableDecl},
    },
    hir_ty::{
        body::{ParamBinding, ScopeInference},
        transient::is_transient,
        ty::Type,
    },
};
use ide_diagnostic::{ErrorCode, IdeDiagnostic, diag};

pub const NAME: &str = "transient-copy";

/// L0133: the value of a variable declared `{transient}` copied whole into
/// one that is not, by an assignment or by a block's input or output. A
/// new instance of the component starts the transient variable over, and
/// keeps the copy as it was: a handle the copy holds names nothing there,
/// or another handle. A value of a TYPE marked `{transient}` converts to no
/// other type, which E0301 refuses; this is for a plain variable marked
/// `{transient}`, which the type does not tell apart.
struct TransientCopy;

impl ErrorCode for TransientCopy {
    fn code(&self) -> &'static str {
        "L0133"
    }
}

/// `a := b := e`: `e`'s value into `b`, then `b`'s into `a`, unless a link
/// computes its value with an operator.
pub fn check_chain<'db>(
    db: &'db dyn WorkspaceDataBase,
    body: ScopeInference<'db>,
    vars: &[VariableAccess<'db>],
    operations: &[Option<Expr<'db>>],
    value: &Expr<'db>,
    diagnostics: &mut Vec<IdeDiagnostic>,
) {
    let Some((&last, links)) = vars.split_last() else {
        return;
    };
    check_place(db, body, last, read_whole(db, body, value), diagnostics);
    let mut right = last;
    for (&var, operation) in links.iter().zip(operations).rev() {
        let source = match operation {
            None => declared_transient(db, body.type_of_variable_access(right)),
            Some(_) => None,
        };
        check_place(db, body, var, source, diagnostics);
        right = var;
    }
}

/// The bindings of every block's call: `in := handle` copies the value into
/// the instance's input, `out => kept` copies the instance's output out. A
/// FUNCTION's or a METHOD's parameters keep nothing between scans.
pub fn check_calls<'db>(
    db: &'db dyn WorkspaceDataBase,
    body: ScopeInference<'db>,
    diagnostics: &mut Vec<IdeDiagnostic>,
) {
    // In source order: the map is not.
    let mut calls: Vec<_> = body.resolved_calls().collect();
    calls.sort_by_key(|(call, _)| call.path(db).get_span(db).start_byte);
    for (_, resolved) in calls {
        for (param, binding) in &resolved.params {
            if param.storage_class(db) != StorageClass::InstanceMember {
                continue;
            }
            match binding {
                ParamBinding::Values(values) if param.is_input(db) && !is_transient(db, *param) => {
                    for value in values {
                        if let Some(source) = read_whole(db, body, value) {
                            diagnostics.push(report(
                                db,
                                value,
                                param.get_name_with_case(db).text(db),
                                source,
                            ));
                        }
                    }
                }
                ParamBinding::Output {
                    variable,
                    not: false,
                } if param.qualifier(db).contains(Qualifier::TRANSIENT) => {
                    check_place(db, body, *variable, Some(*param), diagnostics);
                }
                _ => {}
            }
        }
    }
}

/// `place` written the value of `source`, a variable declared
/// `{transient}`: reported unless the place starts over too.
fn check_place<'db>(
    db: &'db dyn WorkspaceDataBase,
    body: ScopeInference<'db>,
    place: VariableAccess<'db>,
    source: Option<VariableDecl<'db>>,
    diagnostics: &mut Vec<IdeDiagnostic>,
) {
    let Some(source) = source else {
        return;
    };
    let starts_over = match body.type_of_variable_access(place) {
        Type::Variable((var, _)) => is_transient(db, var),
        other => other.transient_identity(db).is_some(),
    };
    if !starts_over {
        let target = place.as_call_site(db).to_string(db);
        diagnostics.push(report(db, &place, &target, source));
    }
}

/// The variable declared `{transient}` that `value` reads whole: a bit of
/// it is a bit, and a value computed from it is no copy.
fn read_whole<'db>(
    db: &'db dyn WorkspaceDataBase,
    body: ScopeInference<'db>,
    value: &Expr<'db>,
) -> Option<VariableDecl<'db>> {
    match value.expr(db) {
        ExprKind::PrimaryExpr(PrimaryExpr::VariableAccess(_)) => {
            declared_transient(db, body.type_of_expr(*value))
        }
        ExprKind::PrimaryExpr(PrimaryExpr::ParenthesizedExpr { expr }) => {
            read_whole(db, body, expr)
        }
        _ => None,
    }
}

/// The variable `ty` is, whole, when it is declared `{transient}`.
fn declared_transient<'db>(
    db: &'db dyn WorkspaceDataBase,
    ty: Type<'db>,
) -> Option<VariableDecl<'db>> {
    match ty {
        Type::Variable((var, None)) if var.qualifier(db).contains(Qualifier::TRANSIENT) => {
            Some(var)
        }
        _ => None,
    }
}

fn report<'db>(
    db: &'db dyn WorkspaceDataBase,
    at: &impl HirNodeInfo<'db>,
    target: &str,
    source: VariableDecl<'db>,
) -> IdeDiagnostic {
    let source = source.get_name_with_case(db).text(db);
    let mut d = diag()
        .message(format!(
            "'{target}' keeps the value of '{source}', which is transient"
        ))
        .desc(&TransientCopy)
        .range(
            hir::denormalize(db, at.get_scope_id(db).file(db), &at.get_span(db))
                .unwrap_or_default(),
        )
        .severity(DiagnosticSeverity::WARNING)
        .call();
    d.with_note(
        "a new instance of the component starts a transient value over, and keeps a copy of it \
         as it was"
            .to_string(),
    );
    d.with_help(format!("declare '{target}' `{{transient}}` too"));
    d
}
