// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use crate::CallSite;
use crate::HasName;
use crate::HirNodeInfo;
use crate::check::errors::ToIdeDiagnostic;
use crate::hir_def::expressions::expression::PathExpr;
use crate::hir_def::pous::variable::VariableDecl;
use crate::hir_ty::body::NullState;
use crate::hir_ty::ty::Type;
use auto_lsp::lsp_types::DiagnosticSeverity;
use db::WorkspaceDataBase;
use ide_diagnostic::ErrorCode;
use ide_diagnostic::IdeDiagnostic;
use ide_diagnostic::Related;
use ide_diagnostic::diag;

#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::Update)]
pub enum ReferenceError<'db> {
    DerefNonRefType {
        expr: PathExpr<'db>,
        ty: Type<'db>,
    },
    DerefPossiblyNull {
        var: VariableDecl<'db>,
        expr: PathExpr<'db>,
        state: NullState<'db>,
    },
    /// A reference to the POU's own per-call storage, handed back to the
    /// caller. The storage is reused by the next invocation, so the reference
    /// silently reads whatever that call leaves behind — it does not fault,
    /// which is what makes it worth refusing at compile time.
    ReturnsReferenceToLocal {
        var: VariableDecl<'db>,
        site: CallSite<'db>,
    },
    /// The same reference kept where it outlives the call: an output, an
    /// in-out, an instance member, a global. `kept` is the place written.
    StoresReferenceToLocal {
        var: VariableDecl<'db>,
        site: CallSite<'db>,
        kept: CallSite<'db>,
    },
    /// The same storage lent to a parameter the callee keeps past its
    /// return: a VAR_IN_OUT bound to it, or a REF_TO input pointing at it.
    /// `keeping` says why the callee keeps it, `last` where that ends: an
    /// asynchronous call reading it, or a reference stored where it
    /// outlives the call ([`crate::hir_ty::calls::Kept`]).
    LentToAKeeper {
        var: VariableDecl<'db>,
        site: CallSite<'db>,
        keeping: crate::hir_ty::calls::Keeping<'db>,
        last: crate::hir_ty::calls::Keeping<'db>,
    },
    /// A reference a warm start would restore: a RETAIN variable, or one a
    /// `PROGRAM RETAIN` instance keeps, holding a REF_TO or an interface
    /// value, itself or in a field or member. What it restores is where its
    /// target was in the build that saved it, and a new build may have moved
    /// that target.
    RetainedReference {
        var: VariableDecl<'db>,
        /// The reference `var` holds: the route to it and where it is
        /// declared.
        found: crate::hir_ty::head::instances::RetainedRef,
        /// The `PROGRAM RETAIN` instance keeping `var`, when its own
        /// declaration is not RETAIN.
        instance: Option<crate::hir_def::interned::identifier::SpanIdent<'db>>,
    },
    /// `RETAIN` or `NON_RETAIN` on a FUNCTION_BLOCK's VAR_IN_OUT of an
    /// aggregate type, which is bound to the caller's variable at each call:
    /// the instance keeps nothing of it. A scalar one is a member, and its
    /// section takes the qualifier.
    QualifiedInOutReference {
        var: VariableDecl<'db>,
    },
    /// A `RETAIN` struct element holding a reference, itself or in a field
    /// or member: it persists on its own, whatever variable holds it.
    RetainedReferenceElement {
        element: crate::hir_def::expressions::spec::StructElement<'db>,
        /// The reference the element holds.
        found: crate::hir_ty::head::instances::RetainedRef,
    },
    /// `REF()` of what names no variable: a literal, an expression or a
    /// call result has no storage of its own, and a direct address or a bit
    /// is not the named variable or instance a reference points at.
    RefArgumentNotAVariable {
        expr: crate::hir_def::expressions::expression::Expr<'db>,
    },
}

/// What a part access names: a bit of the variable, or a byte, word or
/// double word of it, which has an address of its own and is still no
/// variable.
fn part_of_one(
    db: &dyn WorkspaceDataBase,
    access: crate::hir_def::expressions::expression::VariableAccess<'_>,
) -> &'static str {
    use crate::hir_def::expressions::spec::ElementarySpec;
    use crate::hir_ty::ty::Type;
    match access.multibits(db) {
        Some(part)
            if matches!(
                crate::hir_ty::infer::normalize::multibits_to_type(db, part),
                Type::Elementary(ElementarySpec::Bool)
            ) =>
        {
            "a slice of one"
        }
        _ => "a slice of one",
    }
}

/// Where the last of a route's names is declared, for the advice: the TYPE
/// or POU by name, or the struct written in place.
fn declared_in(
    db: &dyn WorkspaceDataBase,
    found: &crate::hir_ty::head::instances::RetainedRef,
) -> String {
    match found.declared_in {
        Some(name) => format!("'{}'", name.text(db)),
        None => "the struct that declares it".to_string(),
    }
}

impl<'db> ErrorCode for ReferenceError<'db> {
    fn code(&self) -> &'static str {
        match self {
            Self::DerefNonRefType { .. } => "E0901",
            Self::DerefPossiblyNull { .. } => "E0902",
            Self::ReturnsReferenceToLocal { .. }
            | Self::StoresReferenceToLocal { .. }
            | Self::LentToAKeeper { .. } => "E0903",
            Self::RetainedReference { .. } | Self::RetainedReferenceElement { .. } => "E0904",
            Self::RefArgumentNotAVariable { .. } => "E0905",
            Self::QualifiedInOutReference { .. } => "E0906",
        }
    }
}

impl<'db> ToIdeDiagnostic<'db> for ReferenceError<'db> {
    fn to_diagnostic(
        &self,
        db: &'db dyn WorkspaceDataBase,
        file: auto_lsp::default::db::file::File,
    ) -> IdeDiagnostic {
        match self {
            Self::RefArgumentNotAVariable { expr } => {
                use crate::hir_def::expressions::expression::{
                    ExprKind, PrimaryExpr, VariableAccessKind,
                };
                let access = match expr.expr(db) {
                    ExprKind::PrimaryExpr(PrimaryExpr::VariableAccess(access)) => Some(*access),
                    _ => None,
                };
                let (what, note, help) = match access {
                    Some(access) if access.multibits(db).is_some() => (
                        part_of_one(db, access),
                        "a slice of a variable has no address of its own, where a variable declared at whole bytes of an address has",
                        None,
                    ),
                    Some(access) if matches!(access.kind(db), VariableAccessKind::Direct(_)) => (
                        "a direct address",
                        "a reference points at a named variable or instance",
                        Some("declare a variable AT the address, and take REF() of it"),
                    ),
                    _ => (
                        "a value",
                        "a literal, an expression or a call result has no storage to point at",
                        Some("store the value in a variable, and take REF() of the variable"),
                    ),
                };
                let mut diag = diag()
                    .message(format!("REF() takes a variable, not {what}"))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_note(note.to_string());
                if let Some(help) = help {
                    diag.with_help(help.to_string());
                }
                diag
            }
            Self::QualifiedInOutReference { var } => {
                let name = var.get_name_with_case(db).text(db);
                let word = if var.qualifier(db).contains(crate::Qualifier::RETAIN) {
                    "RETAIN"
                } else {
                    "NON_RETAIN"
                };
                let mut diag = diag()
                    .message(format!(
                        "'{name}' is bound to the caller's variable at each call"
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &var.get_name_span(db)).unwrap_or_default())
                    .call();
                diag.with_note(
                    "a FUNCTION_BLOCK keeps a VAR_IN_OUT of a scalar type as a member, and nothing of a STRING, a reference or an aggregate"
                        .to_string(),
                );
                diag.with_help(format!("declare '{name}' in a section without {word}"));
                diag
            }
            Self::DerefNonRefType { expr, ty } => diag()
                .message(format!(
                    "cannot dereference non-reference type '{}'",
                    ty.type_name(db)
                ))
                .severity(DiagnosticSeverity::ERROR)
                .desc(self)
                .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                .call(),
            Self::DerefPossiblyNull { var, expr, state } => {
                let name = var.get_name_with_case(db).text(db);
                // The related span may belong to ANOTHER variable: a state
                // propagates through `ptr := ptr_2`, so name whichever
                // variable the span actually declares or assigns.
                let (message, related_msg, site) = match state {
                    NullState::Uninitialized(origin) => {
                        let from = origin.var.get_name_with_case(db).text(db);
                        (
                            format!("'{name}' is dereferenced and never set"),
                            format!("'{from}' is declared without an initial value here"),
                            &origin.site,
                        )
                    }
                    NullState::Null(origin) => {
                        let from = origin.var.get_name_with_case(db).text(db);
                        (
                            format!("'{name}' is dereferenced and is NULL"),
                            format!("'{from}' is set to NULL here"),
                            &origin.site,
                        )
                    }
                    _ => unreachable!(),
                };
                let mut diag = diag()
                    .message(message)
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_related(Related::new(
                    related_msg,
                    site.scope.file(db),
                    site.get_span(db),
                ));
                diag
            }
            Self::ReturnsReferenceToLocal { var, site } => {
                let mut diag = diag()
                    .message(format!(
                        "reference to '{}' outlives the call that owns it",
                        var.name_with_case(db).text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &site.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_related(Related::new(
                    format!(
                        "'{}' is per-call storage, declared here",
                        var.name_with_case(db).text(db),
                    ),
                    var.get_scope_id(db).file(db),
                    var.get_name_span(db),
                ));
                diag.with_help(
                    "return a reference to instance state, or to storage the caller owns (a VAR_IN_OUT)"
                        .into(),
                );
                diag
            }
            Self::StoresReferenceToLocal { var, site, kept } => {
                let mut diag = diag()
                    .message(format!(
                        "reference to '{}' outlives the call that owns it",
                        var.name_with_case(db).text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &site.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_related(Related::new(
                    format!(
                        "'{}' is per-call storage, declared here",
                        var.name_with_case(db).text(db),
                    ),
                    var.get_scope_id(db).file(db),
                    var.get_name_span(db),
                ));
                diag.with_related(Related::new(
                    format!("'{}' outlives the call", kept.to_string(db)),
                    kept.scope.file(db),
                    kept.get_span(db),
                ));
                diag.with_help(
                    "keep the reference in a local of the call, or point it at storage that outlives it"
                        .into(),
                );
                diag
            }
            Self::LentToAKeeper {
                var,
                site,
                keeping,
                last,
            } => {
                use crate::hir_def::pous::{pou::Pou, variable::VariableKind};
                use crate::hir_def::scope::ScopeKind;
                use crate::hir_def::semantic_index::get_scope;
                use crate::hir_ty::calls::Keeping;
                let name = var.name_with_case(db).text(db);
                let mut diag = diag()
                    .message(format!(
                        "reference to '{name}' outlives the call that owns it"
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &site.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_related(Related::new(
                    format!("'{name}' is per-call storage, declared here"),
                    var.get_scope_id(db).file(db),
                    var.get_name_span(db),
                ));
                let named = |param: &VariableDecl<'db>| param.name_with_case(db).text(db);
                diag.with_related(match keeping {
                    Keeping::Async { input } => Related::new(
                        format!(
                            "'{}' is read until the asynchronous call ends",
                            named(input)
                        ),
                        input.get_scope_id(db).file(db),
                        input.get_name_span(db),
                    ),
                    Keeping::Stored { param, site } => Related::new(
                        format!("a reference to '{}' outlives the call here", named(param)),
                        site.scope.file(db),
                        site.get_span(db),
                    ),
                    Keeping::LentOn { param, site, .. } => Related::new(
                        format!(
                            "'{}' is lent on here, to a call that keeps it",
                            named(param)
                        ),
                        site.scope.file(db),
                        site.get_span(db),
                    ),
                });
                // Where a chain of loans ends, when the label does not say.
                if matches!(keeping, Keeping::LentOn { .. }) {
                    diag.with_note(
                        match last {
                            Keeping::Async { .. } => {
                                "an asynchronous call reads what it is lent until it ends, \
                                 over the scans that follow"
                            }
                            _ => {
                                "a call it is lent on to stores a reference to it where it \
                                  outlives the call"
                            }
                        }
                        .to_string(),
                    );
                } else if matches!(keeping, Keeping::Async { .. }) {
                    diag.with_note(
                        "an asynchronous call reads what it is lent until it ends, over the \
                         scans that follow"
                            .to_string(),
                    );
                }
                let help = match get_scope(db, var.get_scope_id(db)).kind {
                    ScopeKind::Pou(Pou::Function(_)) => {
                        format!(
                            "bind a global, or take '{name}' as a VAR_IN_OUT, which the caller lends"
                        )
                    }
                    ScopeKind::MethodDecl(_) => format!(
                        "bind a member of the instance or a global, or take '{name}' as a VAR_IN_OUT, which the caller lends"
                    ),
                    _ if var.kind(db) == VariableKind::Temp => {
                        format!("declare '{name}' in VAR, which lasts between calls")
                    }
                    _ => "bind storage that outlives the call".to_string(),
                };
                diag.with_help(help);
                diag
            }
            Self::RetainedReference {
                var,
                found,
                instance,
            } => {
                let held = found.path(db, var.name_with_case(db));
                let (message, range) = match (instance, found.direct()) {
                    (Some(instance), true) => (
                        format!(
                            "PROGRAM RETAIN '{}' keeps '{held}', a reference: its address does not survive a new build",
                            instance.with_case.text(db)
                        ),
                        instance.get_span(db),
                    ),
                    (Some(instance), false) => (
                        format!(
                            "PROGRAM RETAIN '{}' keeps '{held}', which holds references: their addresses do not survive a new build",
                            instance.with_case.text(db)
                        ),
                        instance.get_span(db),
                    ),
                    (None, true) => (
                        format!(
                            "'{held}' is a reference in RETAIN storage: its address does not survive a new build"
                        ),
                        var.get_name_span(db),
                    ),
                    (None, false) => (
                        format!(
                            "'{held}' holds references in RETAIN storage: their addresses do not survive a new build"
                        ),
                        var.get_name_span(db),
                    ),
                };
                // A member kept by what holds it is marked NON_RETAIN where
                // it is declared; the variable itself, when it is the
                // reference and its own section is RETAIN, leaves it.
                let set = if found.direct() { "set it" } else { "set them" };
                let help = match (found.last_field(), instance) {
                    (None, None) => format!(
                        "move '{}' out of RETAIN and {set} in the first scan",
                        var.name_with_case(db).text(db)
                    ),
                    (last, _) => format!(
                        "mark '{}' NON_RETAIN in {} and {set} in the first scan",
                        last.unwrap_or(var.name_with_case(db)).text(db),
                        declared_in(db, found)
                    ),
                };
                let mut diag = diag()
                    .message(message)
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &range).unwrap_or_default())
                    .call();
                if instance.is_some() {
                    diag.with_related(Related::new(
                        format!("'{}' is declared here", var.name_with_case(db).text(db)),
                        var.get_scope_id(db).file(db),
                        var.get_name_span(db),
                    ));
                }
                diag.with_note(
                    "a warm start restores the address even where a new build moved its target"
                        .into(),
                );
                diag.with_help(help);
                diag
            }
            Self::RetainedReferenceElement { element, found } => {
                let name = element.name_with_case(db).text(db).to_string();
                let held = found.path(db, element.name_with_case(db));
                // The element is the reference, an array of them, or holds
                // one down a struct of its own: the advice names the fix
                // that keeps the rest of what it holds.
                let (message, help) = match (found.last_field(), found.direct()) {
                    (None, true) => (
                        format!(
                            "'{held}' is a reference marked RETAIN: its address does not survive a new build"
                        ),
                        format!(
                            "leave the qualifier off '{name}' and set the reference in the first scan"
                        ),
                    ),
                    (None, false) => (
                        format!(
                            "'{held}' is marked RETAIN and holds references: their addresses do not survive a new build"
                        ),
                        format!("leave the qualifier off '{name}' and set them in the first scan"),
                    ),
                    (Some(last), true) => (
                        format!(
                            "'{name}' is marked RETAIN and holds the reference '{held}': its address does not survive a new build"
                        ),
                        format!(
                            "mark '{}' NON_RETAIN in {} and set it in the first scan",
                            last.text(db),
                            declared_in(db, found)
                        ),
                    ),
                    (Some(last), false) => (
                        format!(
                            "'{name}' is marked RETAIN and holds references in '{held}': their addresses do not survive a new build"
                        ),
                        format!(
                            "mark '{}' NON_RETAIN in {} and set them in the first scan",
                            last.text(db),
                            declared_in(db, found)
                        ),
                    ),
                };
                let mut diag = diag()
                    .message(message)
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &element.get_name_span(db))
                            .unwrap_or_default(),
                    )
                    .call();
                diag.with_note(
                    "a warm start restores the address even where a new build moved its target"
                        .into(),
                );
                diag.with_help(help);
                diag
            }
        }
    }
}
