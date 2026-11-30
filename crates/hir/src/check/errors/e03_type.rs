// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use crate::CallSite;
use crate::HasName;
use crate::HirNodeInfo;
use crate::check::errors::ToIdeDiagnostic;
use crate::hir_def::expressions::expression::AddOperatorKind;
use crate::hir_def::expressions::expression::Expr;
use crate::hir_def::expressions::expression::ExprKind;
use crate::hir_def::expressions::expression::MultOperatorKind;
use crate::hir_def::expressions::expression::VariableAccess;
use crate::hir_def::expressions::spec::ElementarySpec;
use crate::hir_def::expressions::spec::Spec;
use crate::hir_ty::body::Adjust;
use crate::hir_ty::body::Adjustment;
use crate::hir_ty::infer::coerce::CoerceError;
use crate::hir_ty::infer::table::InferSource;
use crate::hir_ty::ty::CallableType;
use crate::hir_ty::ty::Type;
use auto_lsp::lsp_types::CodeAction;
use auto_lsp::lsp_types::DiagnosticSeverity;
use auto_lsp::lsp_types::WorkspaceEdit;
use db::WorkspaceDataBase;
use ide_diagnostic::ErrorCode;
use ide_diagnostic::IdeDiagnostic;
use ide_diagnostic::Related;
use ide_diagnostic::diag;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq, Hash, salsa::Update)]
pub enum TypeError<'db> {
    /// `REF(x)` where a value belongs.
    RefAsValue {
        expr: Expr<'db>,
        target: Type<'db>,
    },
    /// `REF(x) < REF(y)`, of one type: a reference has no order.
    RefUnordered {
        target: Type<'db>,
        operator: &'static str,
        call_site: CallSite<'db>,
    },
    /// `REF(a[i])` bound to a `REF_TO STRING` whose capacity is not the
    /// element's: `capacity` is the element's, `None` for an element of an
    /// `ARRAY[*] OF STRING`, which has each call's.
    ElementReferenceMismatch {
        base_target: Type<'db>,
        expr: CallSite<'db>,
        capacity: Option<u32>,
    },
    NotAssignable {
        base_target: Type<'db>,
        lhs: Type<'db>,
        rhs: Type<'db>,
        adjustment: Option<Adjustment<'db>>,
        expr: CallSite<'db>,
        /// Whether a cast could be written where the value sits. False for
        /// an output binding: `o => d` names a destination, not an expression.
        suggest_cast: bool,
    },
    NotComparable {
        base_target: Type<'db>,
        lhs: Type<'db>,
        lhs_adjustment: Option<Adjustment<'db>>,
        rhs: Type<'db>,
        adjustment: Option<Adjustment<'db>>,
        expr: CallSite<'db>,
    },
    NotAddable {
        base_target: Type<'db>,
        operator: AddOperatorKind,
        lhs: Type<'db>,
        rhs: Type<'db>,
        adjustment: Option<Adjustment<'db>>,
        expr: CallSite<'db>,
    },
    NotMultiplicable {
        base_target: Type<'db>,
        operator: MultOperatorKind,
        lhs: Type<'db>,
        rhs: Type<'db>,
        adjustment: Option<Adjustment<'db>>,
        expr: CallSite<'db>,
    },
    UnsupportedOperator {
        typ: Type<'db>,
        operator: &'static str,
        call_site: CallSite<'db>,
    },
    /// `on /= off`: the operation of a place written with an operator, which
    /// its type has not. It names the operator as written. As the last place
    /// of a chain, `ne := on /= off`, a BOOL's `/=` most likely meant `<>`.
    UnsupportedCompoundOperator {
        typ: Type<'db>,
        operation: Expr<'db>,
        ends_a_chain: bool,
    },
    InferLiteralError {
        expr: Expr<'db>,
        source: Option<InferSource<'db>>,
        target: Type<'db>,
        err: InferLiteralError,
    },
    /// A `STRING[n]` whose length the compiler cannot work out. The length is
    /// part of the TYPE — it decides how many bytes the variable occupies — so
    /// one only the runtime knows leaves the layout unknowable, and silently
    /// taking the default 80 would size the storage wrongly with nothing said.
    StringLengthNotConstant {
        length: Expr<'db>,
    },
    StringLengthNegative {
        length: Expr<'db>,
        value: i64,
    },
    /// Storage past what a module addresses, whose sizes and addresses are
    /// 32 bits: a type, a variable's or an instance, reported where its size
    /// first passes them.
    StorageTooLarge {
        site: CallSite<'db>,
        /// What takes it: "this array", "an instance of 'Big'".
        what: String,
        size: u64,
    },
    /// An edge qualifier on an input of a type other than BOOL:
    /// `x : INT R_EDGE`.
    EdgeNotBool {
        spec: Spec<'db>,
        ty: Type<'db>,
        edge: &'static str,
    },
    FunctionAsType {
        expr: Spec<'db>,
        ty: Type<'db>,
    },
    /// A constant of a `VAR_CONSTANT` section named where a type goes:
    /// `x : ROWS`.
    ConstantAsType {
        expr: Spec<'db>,
        constant: crate::hir_def::pous::variable::VariableDecl<'db>,
    },
    DirectType {
        typ: Type<'db>,
        expr: CallSite<'db>,
    },
    /// A FUNCTION or METHOD named as an assignment target outside its own
    /// body, `f := 5` or `inst.m := 5`. A callable has no storage: its name
    /// is its return value inside its own body only.
    AssignFunctionOrMethod {
        typ: CallableType<'db>,
        access: CallSite<'db>,
    },
    /// The own name of a FUNCTION or METHOD declared without a return type,
    /// as an assignment target: there is no return value to store into.
    AssignVoidResult {
        callable: CallableType<'db>,
        access: CallSite<'db>,
    },
}

#[allow(non_camel_case_types)]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum InferLiteralError {
    // Emitted by rust std library cast
    TypeMismatch(String),
    /// The literal is well-formed but outside what the type holds.
    OutOfRange {
        type_name: &'static str,
    },
    /// A radix literal with more bits than its signed type: the digits are
    /// a bit pattern, so `SINT#16#FF` is -1 and `SINT#16#1FF` is too wide.
    PatternTooWide {
        type_name: &'static str,
        bits: u32,
    },
    /// A minus sign on a literal for an unsigned type.
    NegativeUnsigned {
        type_name: &'static str,
    },
    /// A REAL or LREAL literal past the type's largest magnitude: it parsed
    /// to infinity, which no literal means.
    FloatOutOfRange {
        type_name: &'static str,
    },

    Invalid_BOOL_Literal,
    Invalid_UNSIGNED_8_BITS_Literal,
    Invalid_UNSIGNED_16_BITS_Literal,
    Invalid_UNSIGNED_32_BITS_Literal,
    Invalid_UNSIGNED_64_BITS_Literal,

    Invalid_SIGNED_8_BITS_Literal,
    Invalid_SIGNED_16_BITS_Literal,
    Invalid_SIGNED_32_BITS_Literal,
    Invalid_SIGNED_64_BITS_Literal,

    Invalid_REAL_Literal,
    Invalid_LREAL_Literal,

    Invalid_CHAR_Length(usize),
    Invalid_STRING_Length {
        max: u64,
        got: usize,
        /// The named type the capacity comes from, as written: the fix is
        /// there, not at the variable.
        alias: Option<String>,
    },

    // Inner
    ExpectedNumber,
    InvalidNumber(String),
    /// Internal overflow when accumulating duration components in
    /// `i64` nanoseconds - only reachable for absurd input like
    /// `T#9999999d`.
    DurationOverflow,
    /// Literal's integer encoding is outside the type's representable
    /// range. Bounds are pre-formatted IEC literals (e.g.
    /// `T#-24d20h31m23s648ms`, `DT#1901-12-13-20:45:52`) hard-coded per
    /// type so the diagnostic note can show them verbatim.
    DurationOutOfRange {
        /// Source-level type name (e.g. "TIME", "DT").
        type_name: &'static str,
        /// Minimum value as an IEC literal string.
        min: &'static str,
        /// Maximum value as an IEC literal string.
        max: &'static str,
        /// True when the value exceeds `max` (overflow); false when
        /// below `min` (underflow).
        above_max: bool,
    },

    Invalid_TIME_Unit(String),
    Invalid_TIME_Components,

    Invalid_TOD_Format(String),
    Invalid_LTOD_Format(String),

    Invalid_DATE_Format(String),
    Invalid_LDATE_Format(String),

    Invalid_DT_Format(String),
    Invalid_LDT_Format(String),
}

impl<'db> ErrorCode for TypeError<'db> {
    fn code(&self) -> &'static str {
        match self {
            Self::NotAssignable { .. } | Self::ElementReferenceMismatch { .. } => "E0301",
            Self::NotComparable { .. } => "E0302",
            Self::NotAddable { .. } => "E0303",
            Self::NotMultiplicable { .. } => "E0304",
            Self::UnsupportedOperator { .. } | Self::UnsupportedCompoundOperator { .. } => "E0305",
            Self::InferLiteralError { err, .. } => err.code(),
            Self::RefAsValue { .. } => "E0301",
            Self::RefUnordered { .. } => "E0305",
            Self::StringLengthNotConstant { .. } => "E0315",
            Self::StringLengthNegative { .. } => "E0320",
            Self::EdgeNotBool { .. } => "E0321",
            Self::StorageTooLarge { .. } => "E0322",
            Self::FunctionAsType { .. } => "E0316",
            Self::ConstantAsType { .. } => "E0323",
            Self::DirectType { .. } => "E0317",
            Self::AssignFunctionOrMethod { .. } => "E0318",
            Self::AssignVoidResult { .. } => "E0319",
        }
    }
}

impl<'db> ToIdeDiagnostic<'db> for TypeError<'db> {
    fn to_diagnostic(
        &self,
        db: &'db dyn WorkspaceDataBase,
        file: auto_lsp::default::db::file::File,
    ) -> IdeDiagnostic {
        match self {
            Self::RefAsValue { expr, target } => {
                let mut diag = diag()
                    .message(format!(
                        "expected a value, got 'REF_TO {}'",
                        target.type_name(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_note("REF() gives a reference, and '^' reads what it points at".into());
                diag.with_help("read the variable itself".into());
                diag
            }
            Self::RefUnordered {
                target,
                operator,
                call_site,
            } => {
                let mut diag = diag()
                    .message(format!(
                        "operator '{operator}' cannot be applied to type 'REF_TO {}'",
                        target.type_name(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &call_site.get_span(db)).unwrap_or_default(),
                    )
                    .call();
                diag.with_note("references can only be compared with '=' or '<>'".to_string());
                diag
            }
            Self::ElementReferenceMismatch {
                base_target,
                expr,
                capacity,
            } => {
                let got = match capacity {
                    Some(capacity) => format!("'REF_TO STRING[{capacity}]'"),
                    None => "a reference to an element of an ARRAY[*] OF STRING".to_string(),
                };
                let mut diag = diag()
                    .message(format!(
                        "expected '{}', got {got}",
                        base_target.type_name(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();
                base_target.with_location(db, &mut diag);
                if capacity.is_none() {
                    diag.with_note(
                        "an element of an ARRAY[*] OF STRING has the capacity of each call's array"
                            .to_string(),
                    );
                }
                diag
            }
            Self::NotAssignable {
                base_target,
                lhs: target,
                rhs: value,
                adjustment,
                expr,
                suggest_cast,
            } => {
                let mut diag = diag()
                    .message(format!(
                        "expected '{}', got '{}'",
                        target.type_name(db),
                        adjustment_to_string(db, *value, adjustment),
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();

                base_target.with_location(db, &mut diag);
                let transient =
                    explain_transient(db, file, *target, *value, *base_target, false, &mut diag);
                if *suggest_cast && !transient {
                    explicit_cast_suggestion(db, *target, *value, *expr, &mut diag);
                }
                explain_struct_in_place(db, *target, *value, &mut diag);
                // Arrays alike but for the bounds one of them has only in a
                // call, or for bounds no DINT holds.
                if let (Type::ArrayConformand(conformand), other)
                | (other, Type::ArrayConformand(conformand)) =
                    (target.normalize(db), value.normalize(db))
                    && let Some(argument) =
                        crate::hir_ty::infer::coerce::ArrayArgument::of(db, other)
                {
                    use crate::hir_ty::infer::coerce::{ArrayArgument, binds_conformand};
                    let unbounded = ArrayArgument {
                        bounds: Vec::new(),
                        ..argument.clone()
                    };
                    if binds_conformand(db, conformand, &argument) {
                        diag.with_note(
                            "an ARRAY[*] has no bounds of its own to match another array's"
                                .to_string(),
                        );
                        diag.with_help("read and write it element by element".to_string());
                    } else if binds_conformand(db, conformand, &unbounded) {
                        diag.with_note(
                            "an ARRAY[*] takes arrays whose bounds fit a DINT".to_string(),
                        );
                    }
                }
                diag
            }
            Self::NotComparable {
                base_target,
                lhs,
                lhs_adjustment,
                rhs,
                expr,
                adjustment,
            } => {
                let mut diag = diag()
                    .message(format!(
                        "cannot compare '{}' with '{}'",
                        adjustment_to_string(db, *lhs, lhs_adjustment),
                        adjustment_to_string(db, *rhs, adjustment),
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();

                base_target.with_location(db, &mut diag);
                let transient =
                    explain_transient(db, file, *lhs, *rhs, *base_target, true, &mut diag);
                if !transient
                    && !adjustment
                        .as_ref()
                        .is_some_and(|adj| adj.kind == Adjust::Ref)
                {
                    explicit_cast_suggestion(db, *lhs, *rhs, *expr, &mut diag);
                }
                diag
            }
            Self::NotAddable {
                base_target,
                lhs,
                operator,
                rhs,
                expr,
                adjustment,
            } => {
                let mut diag = diag()
                    .message(format!(
                        "cannot {} '{}' with '{}'",
                        match operator {
                            AddOperatorKind::Plus => "add",
                            AddOperatorKind::Minus => "subtract",
                        },
                        lhs.type_name(db),
                        adjustment_to_string(db, *rhs, adjustment)
                    ))
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();

                base_target.with_location(db, &mut diag);
                explicit_cast_suggestion(db, *lhs, *rhs, *expr, &mut diag);
                diag
            }
            Self::NotMultiplicable {
                base_target,
                lhs,
                operator,
                rhs,
                expr,
                adjustment,
            } => {
                let mut diag = diag()
                    .message(format!(
                        "cannot {} '{}' with '{}'",
                        match operator {
                            MultOperatorKind::Mul => "multiply",
                            MultOperatorKind::Div => "divide",
                            MultOperatorKind::Mod => "modulus",
                        },
                        lhs.type_name(db),
                        adjustment_to_string(db, *rhs, adjustment)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();

                base_target.with_location(db, &mut diag);
                explicit_cast_suggestion(db, *lhs, *rhs, *expr, &mut diag);
                diag
            }
            Self::UnsupportedOperator {
                typ,
                operator,
                call_site,
            } => {
                let mut diag = diag()
                    .message(format!(
                        "operator '{}' cannot be applied to type '{}'",
                        operator,
                        typ.type_name(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &call_site.get_span(db)).unwrap_or_default(),
                    )
                    .call();

                typ.with_location(db, &mut diag);
                // Only an ordering reaches here for a reference: `=` and
                // `<>` are what it has.
                if matches!(typ.normalize(db), Type::RefTo(_) | Type::Null) {
                    diag.with_note("references can only be compared with '=' or '<>'".to_string());
                }
                if typ.transient_identity(db).is_some() {
                    diag.with_note(
                        "a value of a TYPE marked `{transient}` is a handle, which takes no \
                         operator but a comparison, with 0 or with its own TYPE"
                            .to_string(),
                    );
                }
                diag
            }
            Self::UnsupportedCompoundOperator {
                typ,
                operation,
                ends_a_chain,
            } => {
                let mut diag = Self::UnsupportedOperator {
                    typ: *typ,
                    operator: written_operator(db, *operation),
                    call_site: CallSite::from_scoped(db, operation),
                }
                .to_diagnostic(db, file);
                // `ne := on /= off`: a BOOL has no quotient, and '/=' is
                // "not equal" as other languages write it.
                if *ends_a_chain
                    && divides(db, *operation)
                    && matches!(typ.normalize(db), Type::Elementary(ElementarySpec::Bool))
                {
                    compare_instead(db, *operation, &mut diag);
                }
                diag
            }
            Self::InferLiteralError {
                err,
                expr,
                source,
                target,
            } => {
                let target_name = target.type_name(db);
                let mut diag = diag()
                    .message(err.to_string())
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();
                let (note, help) = err.advice(&target_name);
                diag.with_advice(note, help);

                if let Some(source) = source {
                    match source {
                        InferSource::Type(typ) => typ.with_location(db, &mut diag),
                        InferSource::CallSite(call) => diag.with_related(Related::new(
                            format!("'{}' is expected due to this", target.type_name(db)),
                            call.get_scope_id(db).file(db),
                            call.get_span(db),
                        )),
                        InferSource::Default => diag.with_note(format!(
                            "a literal with nothing typed beside it is {target_name}"
                        )),
                    }
                }

                target.with_location(db, &mut diag);

                diag
            }
            Self::StringLengthNotConstant { length } => diag()
                .message("the length is not a compile-time constant".to_string())
                .severity(DiagnosticSeverity::ERROR)
                .desc(self)
                .range(crate::denormalize(db, file, &length.get_span(db)).unwrap_or_default())
                .call(),
            Self::StringLengthNegative { length, value } => diag()
                .message(format!("the length is {value}: it cannot be negative"))
                .severity(DiagnosticSeverity::ERROR)
                .desc(self)
                .range(crate::denormalize(db, file, &length.get_span(db)).unwrap_or_default())
                .call(),
            Self::StorageTooLarge { site, what, size } => {
                let mut diag = diag()
                    .message(format!("{what} takes {size} bytes"))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &site.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_note(format!(
                    "a module's sizes and addresses are 32 bits: {} bytes at most",
                    u32::MAX
                ));
                diag
            }
            Self::EdgeNotBool { spec, ty, edge } => {
                let mut diag = diag()
                    .message(format!("expected 'BOOL', got '{}'", ty.type_name(db)))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &spec.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_note(format!("{edge} detects a change of a BOOL"));
                diag
            }
            Self::FunctionAsType { expr, ty } => diag()
                .message(format!("'{}' is a FUNCTION, not a type", ty.type_name(db)))
                .severity(DiagnosticSeverity::ERROR)
                .desc(self)
                .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                .call(),
            Self::ConstantAsType { expr, constant } => {
                let mut diag = diag()
                    .message(format!(
                        "'{}' is a constant, not a type",
                        constant.name_with_case(db).text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_related(ide_diagnostic::Related::new(
                    format!(
                        "'{}' is declared here",
                        constant.name_with_case(db).text(db)
                    ),
                    constant.get_scope_id(db).file(db),
                    constant.get_name_span(db),
                ));
                diag
            }
            Self::DirectType { expr, typ } => diag()
                .message(format!("'{}' is not a value", typ.type_name(db)))
                .severity(DiagnosticSeverity::ERROR)
                .desc(self)
                .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                .call(),
            Self::AssignFunctionOrMethod { typ, access } => {
                let kind = match typ {
                    CallableType::Function(_) => "FUNCTION",
                    CallableType::MethodDecl(_) => "METHOD",
                    // An instance is a variable, copied by an assignment.
                    CallableType::FunctionBlock(_) => "FUNCTION_BLOCK",
                };
                let mut diag = diag()
                    .message(format!(
                        "'{}' is a {kind} and cannot be assigned",
                        typ.get_name_with_case(db).text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &access.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_note(
                    "a FUNCTION or METHOD has no storage: its name is its return value inside its own body only"
                        .to_string(),
                );
                diag
            }
            Self::AssignVoidResult { callable, access } => {
                let mut diag = diag()
                    .message(format!(
                        "'{}' has no return value to assign",
                        callable.get_name_with_case(db).text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &access.get_span(db)).unwrap_or_default())
                    .call();
                callable.inner_callable().with_location(db, &mut diag);
                diag
            }
        }
    }
}

pub(crate) fn adjustment_to_string(
    db: &dyn WorkspaceDataBase,
    value: Type,
    adj: &Option<Adjustment>,
) -> String {
    match adj {
        Some(adj) => match adj.kind {
            Adjust::Ref => {
                format!("REF_TO {}", adj.target.type_name(db))
            }
            Adjust::Deref => {
                format!("DEREF {}", adj.target.type_name(db))
            }
            Adjust::Index => {
                format!("INDEX {}", adj.target.type_name(db))
            }
        },
        None => value.type_name(db),
    }
}

impl InferLiteralError {
    pub fn code(&self) -> &'static str {
        use InferLiteralError::*;
        match self {
            OutOfRange { .. }
            | PatternTooWide { .. }
            | FloatOutOfRange { .. }
            | DurationOverflow
            | DurationOutOfRange { .. } => "E0306",
            NegativeUnsigned { .. } => "E0307",
            TypeMismatch(_)
            | Invalid_BOOL_Literal
            | Invalid_UNSIGNED_8_BITS_Literal
            | Invalid_UNSIGNED_16_BITS_Literal
            | Invalid_UNSIGNED_32_BITS_Literal
            | Invalid_UNSIGNED_64_BITS_Literal
            | Invalid_SIGNED_8_BITS_Literal
            | Invalid_SIGNED_16_BITS_Literal
            | Invalid_SIGNED_32_BITS_Literal
            | Invalid_SIGNED_64_BITS_Literal
            | Invalid_REAL_Literal
            | Invalid_LREAL_Literal => "E0308",
            ExpectedNumber | InvalidNumber(_) | Invalid_TIME_Unit(_) | Invalid_TIME_Components => {
                "E0309"
            }
            Invalid_DATE_Format(_) | Invalid_LDATE_Format(_) => "E0310",
            Invalid_TOD_Format(_) | Invalid_LTOD_Format(_) => "E0311",
            Invalid_DT_Format(_) | Invalid_LDT_Format(_) => "E0312",
            Invalid_CHAR_Length(_) => "E0313",
            Invalid_STRING_Length { .. } => "E0314",
        }
    }

    /// What the type takes, as a note, and what to write instead, as a help.
    /// Short on purpose: the shape, not a tutorial.
    pub fn advice(&self, target: &str) -> (Option<String>, Option<String>) {
        use InferLiteralError::*;
        let help = match self {
            NegativeUnsigned { type_name } => Some(match signed_twin(type_name) {
                Some(t) => format!("use {t}, or drop the sign"),
                None => "drop the sign".to_string(),
            }),
            Invalid_STRING_Length {
                got,
                alias: Some(alias),
                ..
            } => Some(format!(
                "change '{alias}' to STRING[{got}] or use another type, or shorten the literal"
            )),
            Invalid_STRING_Length { got, .. } => {
                Some(format!("declare it STRING[{got}], or shorten the literal"))
            }
            _ => None,
        };
        (self.shape(target), help)
    }

    fn shape(&self, target: &str) -> Option<String> {
        use InferLiteralError::*;
        Some(match self {
            OutOfRange { type_name } => {
                let b = int_bounds(type_name)?;
                format!("{type_name} holds {b}")
            }
            PatternTooWide { type_name, bits } => {
                format!(
                    "a radix literal is a bit pattern too wide for the {bits} bits of {type_name}"
                )
            }
            DurationOutOfRange {
                type_name,
                min,
                max,
                ..
            } => {
                format!("{type_name} holds {min} to {max}")
            }
            DurationOverflow => return None,
            FloatOutOfRange { type_name } => match *type_name {
                "REAL" => "REAL holds magnitudes up to about 3.4E38".to_string(),
                _ => format!("{type_name} holds magnitudes up to about 1.8E308"),
            },
            NegativeUnsigned { .. } => return None,
            Invalid_BOOL_Literal => "BOOL is TRUE or FALSE".to_string(),
            Invalid_REAL_Literal | Invalid_LREAL_Literal => {
                format!("{target} takes a number, written like 3.14 or 1.0E3")
            }
            Invalid_UNSIGNED_8_BITS_Literal
            | Invalid_UNSIGNED_16_BITS_Literal
            | Invalid_UNSIGNED_32_BITS_Literal
            | Invalid_UNSIGNED_64_BITS_Literal
            | Invalid_SIGNED_8_BITS_Literal
            | Invalid_SIGNED_16_BITS_Literal
            | Invalid_SIGNED_32_BITS_Literal
            | Invalid_SIGNED_64_BITS_Literal => {
                format!("{target} takes a whole number, written like 42 or 16#2A")
            }
            TypeMismatch(_) => return None,
            ExpectedNumber | InvalidNumber(_) | Invalid_TIME_Unit(_) | Invalid_TIME_Components => {
                let prefix = if target.starts_with('L') { "LT" } else { "T" };
                format!("{target} is written {prefix}#1d2h3m4s5ms")
            }
            Invalid_DATE_Format(_) => "DATE is written D#2025-01-31".to_string(),
            Invalid_LDATE_Format(_) => "LDATE is written LD#2025-01-31".to_string(),
            Invalid_TOD_Format(_) => "TOD is written TOD#12:30:00.500".to_string(),
            Invalid_LTOD_Format(_) => "LTOD is written LTOD#12:30:00.500".to_string(),
            Invalid_DT_Format(_) => "DT is written DT#2025-01-31-12:30:00".to_string(),
            Invalid_LDT_Format(_) => "LDT is written LDT#2025-01-31-12:30:00".to_string(),
            Invalid_CHAR_Length(_) => "CHAR is one character, written 'a'".to_string(),
            Invalid_STRING_Length { .. } => return None,
        })
    }
}

fn int_bounds(type_name: &str) -> Option<&'static str> {
    Some(match type_name {
        "SINT" => "-128 to 127",
        "INT" => "-32768 to 32767",
        "DINT" => "-2147483648 to 2147483647",
        "LINT" => "-9223372036854775808 to 9223372036854775807",
        "USINT" | "BYTE" => "0 to 255",
        "UINT" | "WORD" => "0 to 65535",
        "UDINT" | "DWORD" => "0 to 4294967295",
        "ULINT" | "LWORD" => "0 to 18446744073709551615",
        "REAL" => "whole numbers from -2147483648 to 2147483647",
        "LREAL" => "whole numbers from -9223372036854775808 to 9223372036854775807",
        _ => return None,
    })
}

fn signed_twin(type_name: &str) -> Option<&'static str> {
    Some(match type_name {
        "USINT" => "SINT",
        "UINT" => "INT",
        "UDINT" => "DINT",
        "ULINT" => "LINT",
        _ => return None,
    })
}

impl std::fmt::Display for InferLiteralError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let msg = match self {
            InferLiteralError::TypeMismatch(st) => return f.write_str(st),
            InferLiteralError::OutOfRange { type_name }
            | InferLiteralError::PatternTooWide { type_name, .. }
            | InferLiteralError::FloatOutOfRange { type_name } => {
                return write!(f, "the value does not fit in {type_name}");
            }
            InferLiteralError::NegativeUnsigned { type_name } => {
                return write!(f, "the value is negative and {type_name} is unsigned");
            }

            InferLiteralError::Invalid_BOOL_Literal => "invalid boolean literal",
            InferLiteralError::Invalid_UNSIGNED_8_BITS_Literal => "invalid USINT literal",
            InferLiteralError::Invalid_UNSIGNED_16_BITS_Literal => "invalid UINT literal",
            InferLiteralError::Invalid_UNSIGNED_32_BITS_Literal => "invalid UDINT literal",
            InferLiteralError::Invalid_UNSIGNED_64_BITS_Literal => "invalid ULINT literal",

            InferLiteralError::Invalid_SIGNED_8_BITS_Literal => "invalid SINT literal",
            InferLiteralError::Invalid_SIGNED_16_BITS_Literal => "invalid INT literal",
            InferLiteralError::Invalid_SIGNED_32_BITS_Literal => "invalid DINT literal",
            InferLiteralError::Invalid_SIGNED_64_BITS_Literal => "invalid LINT literal",

            InferLiteralError::Invalid_REAL_Literal => "invalid REAL literal",
            InferLiteralError::Invalid_LREAL_Literal => "invalid LREAL literal",

            InferLiteralError::Invalid_CHAR_Length(len) => {
                return write!(f, "the CHAR literal has {len} characters");
            }
            InferLiteralError::Invalid_STRING_Length { max, got, .. } => {
                return write!(f, "the literal is {got} bytes, over the capacity of {max}");
            }

            InferLiteralError::ExpectedNumber => "expected number",
            InferLiteralError::InvalidNumber(st) => return f.write_str(st),
            InferLiteralError::DurationOverflow => "duration overflow",
            InferLiteralError::DurationOutOfRange {
                type_name,
                above_max,
                ..
            } => {
                return if *above_max {
                    write!(f, "{type_name} value exceeds the supported maximum")
                } else {
                    write!(f, "{type_name} value is below the supported minimum")
                };
            }

            InferLiteralError::Invalid_TIME_Unit(st) => return f.write_str(st),
            InferLiteralError::Invalid_TIME_Components => "invalid TIME components",
            InferLiteralError::Invalid_TOD_Format(st) => return f.write_str(st),
            InferLiteralError::Invalid_LTOD_Format(st) => return f.write_str(st),

            InferLiteralError::Invalid_DATE_Format(st) => return f.write_str(st),
            InferLiteralError::Invalid_LDATE_Format(st) => return f.write_str(st),

            InferLiteralError::Invalid_DT_Format(st) => return f.write_str(st),
            InferLiteralError::Invalid_LDT_Format(st) => return f.write_str(st),
        };
        f.write_str(msg)
    }
}

/// `i += 1.5`, whose result its place cannot take: no cast can be written
/// around the operation, which is the statement, so the fix writes it out,
/// `i := REAL_TO_INT(i + 1.5)`. `written` is the statement, `place` the
/// place's text and `operation` the operation's, `i + 1.5`. A link of a
/// chain, `in_chain`, is no statement to replace: the help writes it out in
/// a statement of its own.
#[allow(clippy::too_many_arguments)]
fn written_out_cast_suggestion(
    db: &dyn WorkspaceDataBase,
    expected: Type,
    actual: Type,
    written: CallSite,
    place: &str,
    operation: &str,
    in_chain: bool,
    diag: &mut IdeDiagnostic,
) {
    if let (Type::Elementary(lhs), Type::Elementary(rhs)) =
        (expected.normalize(db), actual.normalize(db))
        && lhs.explicit_cast(rhs)
    {
        let file = written.get_scope_id(db).file(db);
        let text = format!(
            "{place} := {}_TO_{}({operation})",
            rhs.type_name(),
            lhs.type_name()
        );
        if in_chain {
            diag.with_help(format!("write '{text}' in a statement of its own"));
            return;
        }
        let range = crate::denormalize(db, file, &written.get_span(db)).unwrap_or_default();
        diag.with_fix(CodeAction {
            title: format!("write '{text}'"),
            edit: Some(WorkspaceEdit::new(HashMap::from([(
                file.url(db).clone(),
                vec![auto_lsp::lsp_types::TextEdit {
                    range,
                    new_text: text,
                }],
            )]))),
            is_preferred: Some(true),
            ..Default::default()
        });
    }
}

/// `i += 1.5` whose result its place cannot take: E0301 on the operation,
/// written out in a note and in the fix, since no cast can be written around
/// it. Alone, the operation is the statement, which the fix replaces. In a
/// chain, `in_chain`, the help writes it in a statement of its own.
pub(crate) fn compound_mismatch<'db>(
    db: &'db dyn WorkspaceDataBase,
    err: CoerceError<'db>,
    base_typ: Type<'db>,
    var: VariableAccess<'db>,
    operation: Expr<'db>,
    in_chain: bool,
) -> IdeDiagnostic {
    let site = CallSite::from_scoped(db, &operation);
    let mut diag = TypeError::NotAssignable {
        base_target: base_typ,
        lhs: err.expected,
        rhs: err.actual,
        adjustment: err.adjustment,
        expr: site,
        suggest_cast: false,
    }
    .to_diagnostic(db, site.get_scope_id(db).file(db));
    let (operator, value) = match operation.expr(db) {
        ExprKind::AddOperator {
            operator, right, ..
        } => (operator.as_str(), *right),
        ExprKind::MultOperator {
            operator, right, ..
        } => (operator.as_str(), *right),
        _ => return diag,
    };
    let place = CallSite::from_scoped(db, &var).to_string(db);
    let value = CallSite::from_scoped(db, &value).to_string(db);
    let written_out = format!("{place} {operator} {value}");
    diag.with_note(format!(
        "'{place} {operator}= {value}' is '{place} := {written_out}'"
    ));
    written_out_cast_suggestion(
        db,
        err.expected,
        err.actual,
        site,
        &place,
        &written_out,
        in_chain,
        &mut diag,
    );
    diag
}

/// `count := total := 0`, a place of a chain that cannot take the value of
/// the place to its right: E0301 on that place, whose value it is. No cast
/// can be written around a place, so the help assigns the other in a
/// statement of its own. A BOOL given a quotient, `flag := a /= b`, most
/// likely meant `<>`: the place on the right was written `source_operation`.
pub(crate) fn chain_link_mismatch<'db>(
    db: &'db dyn WorkspaceDataBase,
    err: CoerceError<'db>,
    base_typ: Type<'db>,
    link: VariableAccess<'db>,
    source: VariableAccess<'db>,
    source_operation: Option<Expr<'db>>,
) -> IdeDiagnostic {
    let site = CallSite::from_scoped(db, &source);
    let mut diag = TypeError::NotAssignable {
        base_target: base_typ,
        lhs: err.expected,
        rhs: err.actual,
        adjustment: err.adjustment,
        expr: site,
        suggest_cast: false,
    }
    .to_diagnostic(db, site.get_scope_id(db).file(db));
    diag.with_note("a place in a chain takes the value of the place to its right".to_string());
    let takes_a_bool = matches!(
        err.expected.normalize(db),
        Type::Elementary(ElementarySpec::Bool)
    );
    match source_operation.filter(|operation| takes_a_bool && divides(db, *operation)) {
        // A BOOL is not divided into, and '/=' is "not equal" as other
        // languages write it.
        Some(operation) => compare_instead(db, operation, &mut diag),
        None => diag.with_help(format!(
            "assign '{}' in a statement of its own",
            CallSite::from_scoped(db, &link).to_string(db)
        )),
    }
    diag
}

/// `__CATCH(n)` with `n` no place for the message: E0301 on the variable,
/// which receives a STRING.
pub(crate) fn catch_variable_mismatch<'db>(
    db: &'db dyn WorkspaceDataBase,
    err: CoerceError<'db>,
    base_typ: Type<'db>,
    var: VariableAccess<'db>,
) -> IdeDiagnostic {
    let site = CallSite::from_scoped(db, &var);
    let mut diag = TypeError::NotAssignable {
        base_target: base_typ,
        lhs: err.expected,
        rhs: err.actual,
        adjustment: err.adjustment,
        expr: site,
        suggest_cast: false,
    }
    .to_diagnostic(db, site.get_scope_id(db).file(db));
    diag.with_note("the variable of a __CATCH receives the message as a STRING".to_string());
    diag
}

/// The operator a compound assignment's operation was written with: `+=`
/// for the `x + e` of `x += e`.
fn written_operator<'db>(db: &'db dyn WorkspaceDataBase, operation: Expr<'db>) -> &'static str {
    match operation.expr(db) {
        ExprKind::AddOperator {
            operator: AddOperatorKind::Plus,
            ..
        } => "+=",
        ExprKind::AddOperator {
            operator: AddOperatorKind::Minus,
            ..
        } => "-=",
        ExprKind::MultOperator {
            operator: MultOperatorKind::Div,
            ..
        } => "/=",
        _ => "*=",
    }
}

/// Whether an operation of a chain divides: `a /= b`.
fn divides<'db>(db: &'db dyn WorkspaceDataBase, operation: Expr<'db>) -> bool {
    matches!(
        operation.expr(db),
        ExprKind::MultOperator {
            operator: MultOperatorKind::Div,
            ..
        }
    )
}

/// `flag := a /= b`, `ne := on /= off`: the fix compares, and a note says
/// what '/=' does. The operation of the last place of a chain is marked from
/// its operator, which the fix replaces.
fn compare_instead<'db>(
    db: &'db dyn WorkspaceDataBase,
    operation: Expr<'db>,
    diag: &mut IdeDiagnostic,
) {
    let ExprKind::MultOperator { left, right, .. } = operation.expr(db) else {
        return;
    };
    let place = CallSite::from_scoped(db, left).to_string(db);
    let value = CallSite::from_scoped(db, right).to_string(db);
    diag.with_note(format!(
        "'{place} /= {value}' is '{place} := {place} / {value}'"
    ));
    let site = CallSite::from_scoped(db, &operation);
    let file = site.get_scope_id(db).file(db);
    let mut span = site.get_span(db);
    span.end_byte = span.start_byte + "/=".len();
    span.end_point = auto_lsp::tree_sitter::Point {
        row: span.start_point.row,
        column: span.start_point.column + "/=".len(),
    };
    let range = crate::denormalize(db, file, &span).unwrap_or_default();
    diag.with_fix(CodeAction {
        title: "replace '/=' with '<>'".to_string(),
        edit: Some(WorkspaceEdit::new(HashMap::from([(
            file.url(db).clone(),
            vec![auto_lsp::lsp_types::TextEdit {
                range,
                new_text: "<>".to_string(),
            }],
        )]))),
        is_preferred: Some(true),
        ..Default::default()
    });
}

/// Two STRUCTs that differ because one is written in place, which the types in
/// the message cannot show: `expected 'STRUCT', got 'STRUCT'`.
pub(crate) fn explain_struct_in_place<'db>(
    db: &'db dyn WorkspaceDataBase,
    expected: Type<'db>,
    actual: Type<'db>,
    diag: &mut IdeDiagnostic,
) {
    let is_struct = |ty: Type<'db>| matches!(ty.normalize(db), Type::Struct(_));
    if (expected.is_struct_in_place(db) || actual.is_struct_in_place(db))
        && is_struct(expected)
        && is_struct(actual)
    {
        diag.with_note(
            "a STRUCT written in place is a type of its own, for each name of a list too"
                .to_string(),
        );
        diag.with_help("declare it once in a TYPE, and use that name in both places".to_string());
    }
}

/// The rule a value of a TYPE marked `{transient}` meets wherever another
/// type would take it: E0301, E0302, and E0810 when no overload takes it.
pub(crate) const TRANSIENT_CONVERTS: &str =
    "a TYPE marked `{transient}` converts to no other type, and no other type to it";

/// A value of a TYPE marked `{transient}` that meets another type, or the
/// other way round ([`Type::transient_identity`]): the rule, and what to
/// change. `target` is where the value goes, which declared of the TYPE
/// would take it, and `comparing` says the two meet in a comparison. A
/// cast, which [`explicit_cast_suggestion`] would give, makes a handle no
/// less stale where a new instance finds it. `file` is the report's: a
/// declaration of another library, a parameter of Std's, is no place its
/// reader can change, and the rule is all that is said.
pub(crate) fn explain_transient<'db>(
    db: &'db dyn WorkspaceDataBase,
    file: auto_lsp::default::db::file::File,
    expected: Type<'db>,
    actual: Type<'db>,
    target: Type<'db>,
    comparing: bool,
    diag: &mut IdeDiagnostic,
) -> bool {
    let (wanted, given) = (
        expected.transient_identity(db),
        actual.transient_identity(db),
    );
    if wanted == given {
        return false;
    }
    diag.with_note(TRANSIENT_CONVERTS.to_string());
    let arrays = [expected, actual]
        .iter()
        .any(|ty| matches!(ty.normalize(db), Type::Array(_)));
    let of = |data_type: crate::hir_def::pous::data_type::DataType<'db>| {
        let name = data_type.name_with_case(db).text(db).to_string();
        match arrays {
            true => format!("an array of {name}"),
            false => name,
        }
    };
    let declared = match target {
        Type::Variable((var, None)) => Some((var.name_with_case(db), var.get_scope_id(db))),
        Type::StructElement(element) => {
            Some((element.name_with_case(db), element.get_scope_id(db)))
        }
        _ => None,
    };
    let help = match (wanted, given) {
        (Some(wanted), _) | (None, Some(wanted)) if comparing => {
            Some(format!("compare it with a {}, or with 0", of(wanted)))
        }
        (Some(wanted), _) if arrays => Some(format!("give it {}", of(wanted))),
        (Some(wanted), _) => Some(format!("give it a value of {}, or 0 for none", of(wanted))),
        (None, Some(given)) => match declared {
            Some((name, scope)) if db.library_of(scope.file(db)) == db.library_of(file) => {
                Some(format!("declare '{}' {}", name.text(db), of(given)))
            }
            Some(_) => None,
            None => Some(format!("keep it in a variable of {}", of(given))),
        },
        (None, None) => unreachable!("the two TYPEs differ"),
    };
    if let Some(help) = help {
        diag.with_help(help);
    }
    true
}

pub(crate) fn explicit_cast_suggestion(
    db: &dyn WorkspaceDataBase,
    expected: Type,
    actual: Type,
    actual_site: CallSite,
    diag: &mut IdeDiagnostic,
) {
    if let (Type::Elementary(lhs), Type::Elementary(rhs)) =
        (expected.normalize(db), actual.normalize(db))
        && lhs.explicit_cast(rhs)
    {
        let value = actual_site.to_string(db);
        // The fix is the advice: its title is the report's Help line, and the
        // code action writes the cast. It used to carry an empty
        // `WorkspaceEdit`, so the action appeared, applied nothing, and left
        // the reader to write the call out themselves.
        let file = actual_site.get_scope_id(db).file(db);
        let cast = format!("{}_TO_{}({})", rhs.type_name(), lhs.type_name(), value);
        let range = crate::denormalize(db, file, &actual_site.get_span(db)).unwrap_or_default();

        diag.with_fix(CodeAction {
            title: format!("insert explicit cast '{cast}'"),
            edit: Some(WorkspaceEdit::new(HashMap::from([(
                file.url(db).clone(),
                vec![auto_lsp::lsp_types::TextEdit {
                    range,
                    new_text: cast,
                }],
            )]))),
            is_preferred: Some(true),
            ..Default::default()
        });
    }
}
