// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use crate::CallSite;
use crate::HasName;
use crate::HirNodeInfo;
use crate::check::errors::ToIdeDiagnostic;
use crate::hir_def::expressions::expression::Expr;
use crate::hir_def::expressions::expression::FuncCall;
use crate::hir_def::interned::identifier::Ident;
use crate::hir_def::interned::identifier::SpanIdent;
use crate::hir_def::pous::function::Function;
use crate::hir_def::pous::variable::VariableDecl;
use crate::hir_ty::ty::CallableType;
use crate::hir_ty::ty::Type;
use crate::query_string::method::fuzzy_callable_type_parameters;
use auto_lsp::lsp_types::DiagnosticSeverity;
use db::WorkspaceDataBase;
use ide_diagnostic::ErrorCode;
use ide_diagnostic::IdeDiagnostic;
use ide_diagnostic::Related;
use ide_diagnostic::diag;

/// Why a call fits several overloads alike (E0809).
#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::Update)]
pub enum Ambiguity<'db> {
    /// They take the same parameters and differ by return type, and the
    /// call's site expects none of them.
    Return,
    /// NULL, which is a reference of any type.
    Null,
    /// An instance implementing each interface they take.
    Implementer { instance: Type<'db> },
    /// An argument widens to each of them.
    Widening,
    /// No argument the call passes tells them apart: they differ in inputs
    /// it leaves to their defaults.
    Defaults,
    /// They take the same parameters and differ in outputs the call does not
    /// write into a variable: the first of those, as written.
    Outputs { output: Ident },
    /// An output widens into the variable the call writes it into, from
    /// each of them.
    OutputWidening,
    /// 0, which a TYPE marked `{transient}` takes for no handle, and the
    /// type it is declared of for a number: `handle` and `number`.
    NoHandle {
        handle: Type<'db>,
        number: Type<'db>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::Update)]
pub enum CallError<'db> {
    IncorrectNumberOfParameters {
        /// How many same-name FUNCTION overloads exist. Above one, naming a
        /// single arity misstates the situation: the true claim is that NO
        /// overload takes this count.
        overloads: usize,
        expected: usize,
        actual: usize,
        func_call: FuncCall<'db>,
        callable: CallableType<'db>,
    },
    /// One or more required call-site parameters (VAR_INPUT on FUNCTION/METHOD
    /// without a scalar default, or VAR_IN_OUT on any callable) were not
    /// supplied. All missing params for a single call site are collapsed into
    /// one diagnostic.
    MissingRequiredParameter {
        func: CallableType<'db>,
        vars: Vec<VariableDecl<'db>>,
        func_call: FuncCall<'db>,
    },
    UnknownInputParameter {
        func: CallableType<'db>,
        param: SpanIdent<'db>,
    },
    UnknownOutputParameter {
        func: CallableType<'db>,
        param: SpanIdent<'db>,
    },
    /// A VAR_OUTPUT bound to something that is not a variable, by `=>` or
    /// by position: the call writes the output into what it is bound to.
    OutputRequiresVariable {
        func: CallableType<'db>,
        var: VariableDecl<'db>,
        expr: Expr<'db>,
    },
    /// A VAR_OUTPUT bound with `:=`, which passes a value in: an output is
    /// bound with `=>`, the way E0807 is the other way round.
    OutputBoundWithAssign {
        func: CallableType<'db>,
        var: VariableDecl<'db>,
        param: SpanIdent<'db>,
    },
    /// An `ARRAY[*]` VAR_INPUT bound to a value: the parameter is connected
    /// to a variable, or a row of one, whose bounds it takes. A VAR_IN_OUT
    /// one is E0806.
    ConformandRequiresVariable {
        func: CallableType<'db>,
        var: VariableDecl<'db>,
        expr: Expr<'db>,
    },
    /// A VAR_IN_OUT argument is not an l-value (a variable, field, or array
    /// element). VAR_IN_OUT binds the callee to the caller's storage by
    /// reference, so a literal, arithmetic expression, or call result has no
    /// address to bind.
    InOutParameterRequiresLValue {
        func: CallableType<'db>,
        var: VariableDecl<'db>,
        expr: Expr<'db>,
        /// A slice of a variable, `b.%X1`: a variable in form, with no
        /// address of its own.
        slice: bool,
        /// A FUNCTION_BLOCK's scalar VAR_IN_OUT, which is copied back into
        /// its argument rather than bound to its address.
        member: bool,
    },
    /// A VAR_INPUT or a VAR_IN_OUT bound with `=>`, which names where an
    /// output goes: an input takes a value with `:=`, and an in-out is bound
    /// by reference at call entry with `:=`.
    InputBoundWithArrow {
        func: CallableType<'db>,
        var: VariableDecl<'db>,
        param: SpanIdent<'db>,
    },
    CallNonCallableType {
        typ: Type<'db>,
        func_call: FuncCall<'db>,
    },
    /// Several FUNCTION overloads are equally viable for the given argument
    /// types — the compiler won't guess. The caller must disambiguate with an
    /// explicit cast. `candidates` are the conflicting overloads.
    AmbiguousOverload {
        func_call: FuncCall<'db>,
        /// As the overloads write it.
        name: Ident,
        candidates: Vec<Function<'db>>,
        /// Why the call cannot tell them apart, which decides what would.
        why: Ambiguity<'db>,
        /// The names the overloads give the first positional argument that
        /// tells them apart, as written, when they differ: naming it picks one.
        by_name: Vec<Ident>,
    },
    /// No overload of the set accepts the call's argument types. The first
    /// overload used to stand in and report ITS parameter mismatch, so the
    /// message named a type nobody wrote: "expected 'CHAR', got 'DATE'" for
    /// a date assertion.
    NoMatchingOverload {
        func_call: FuncCall<'db>,
        /// As the overloads write it.
        name: Ident,
        arg_types: Vec<Type<'db>>,
        /// Each `=>` binding: the output as the call names it, and the type
        /// of the variable it is written into.
        outputs: Vec<(Ident, Type<'db>)>,
        /// Whether the call writes an output, by `=>` or by position: each
        /// overload's label then lists its outputs.
        writes_outputs: bool,
        candidates: Vec<Function<'db>>,
    },
    /// A type a pack cannot hold ([`Type::can_be_variadic`]).
    NonVariadicTypeForVariable {
        var: VariableDecl<'db>,
        typ: Type<'db>,
    },
    /// More than one variadic variable declared.
    MultipleVariadicVariables {
        first: VariableDecl<'db>,
        second: VariableDecl<'db>,
    },
    /// A call bound nothing to a variadic parameter. A fold over an empty pack
    /// has no value, so an empty pack has no lowering — the callee is refused
    /// here rather than left to fail in MIR.
    EmptyVariadicCall {
        func: CallableType<'db>,
        var: VariableDecl<'db>,
        func_call: FuncCall<'db>,
    },
    /// `...` names something other than the POU's variadic parameter: a
    /// variable that is not variadic, a member, a name that is nothing.
    NotVariadicParameter {
        call_site: CallSite<'db>,
        /// As written.
        name: Ident,
        /// The POU's variadic parameter, when it has one.
        pack: Option<VariableDecl<'db>>,
    },
    /// A variadic parameter read, written or passed as a whole: only `...`
    /// consumes it.
    VariadicAsVariable {
        expr: crate::hir_def::expressions::expression::PathExpr<'db>,
        var: VariableDecl<'db>,
    },
    /// An input declared after the variadic parameter, which takes the
    /// arguments left in the call.
    InputAfterVariadic {
        variadic_var: VariableDecl<'db>,
        other_var: VariableDecl<'db>,
    },
    /// `...values[i]` where `i` is no integer.
    NonIntegerPackIndex { expr: Expr<'db>, ty: Type<'db> },
}

impl<'db> ErrorCode for CallError<'db> {
    fn code(&self) -> &'static str {
        match self {
            Self::IncorrectNumberOfParameters { .. } => "E0801",
            Self::MissingRequiredParameter { .. } => "E0802",
            Self::UnknownInputParameter { .. } => "E0803",
            Self::UnknownOutputParameter { .. } => "E0804",
            Self::OutputRequiresVariable { .. } => "E0805",
            Self::OutputBoundWithAssign { .. } => "E0818",
            Self::InOutParameterRequiresLValue { .. } => "E0806",
            Self::ConformandRequiresVariable { .. } => "E0817",
            Self::InputBoundWithArrow { .. } => "E0807",
            Self::CallNonCallableType { .. } => "E0808",
            Self::AmbiguousOverload { .. } => "E0809",
            Self::NoMatchingOverload { .. } => "E0810",
            Self::NonVariadicTypeForVariable { .. } => "E0811",
            Self::MultipleVariadicVariables { .. } => "E0812",
            Self::EmptyVariadicCall { .. } => "E0813",
            Self::NotVariadicParameter { .. } => "E0814",
            Self::InputAfterVariadic { .. } => "E0815",
            Self::VariadicAsVariable { .. } => "E0816",
            Self::NonIntegerPackIndex { .. } => "E0819",
        }
    }
}

impl<'db> ToIdeDiagnostic<'db> for CallError<'db> {
    fn to_diagnostic(
        &self,
        db: &'db dyn WorkspaceDataBase,
        file: auto_lsp::default::db::file::File,
    ) -> IdeDiagnostic {
        match self {
            Self::InputAfterVariadic {
                variadic_var,
                other_var,
            } => {
                let mut diag = diag()
                    .message(format!(
                        "'{}' is declared after the variadic parameter '{}'",
                        other_var.name_with_case(db).text(db),
                        variadic_var.name_with_case(db).text(db),
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &other_var.get_name_span(db))
                            .unwrap_or_default(),
                    )
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "variadic parameter '{}' is declared here",
                        variadic_var.name_with_case(db).text(db)
                    ),
                    variadic_var.scope_id(db).file(db),
                    variadic_var.get_name_span(db),
                ));
                diag.with_note("a variadic parameter takes the arguments left in the call".into());
                diag
            }
            Self::IncorrectNumberOfParameters {
                overloads,
                expected,
                actual,
                func_call,
                callable,
            } => diag()
                .message(if *overloads > 1 {
                    format!(
                        "no overload of '{}' takes {} parameter{}",
                        callable.get_name_with_case(db).text(db),
                        actual,
                        match actual {
                            1 => "",
                            _ => "s",
                        },
                    )
                } else {
                    format!(
                        "'{}' expects {} parameter{}, but got {}",
                        callable.get_name_with_case(db).text(db),
                        expected,
                        match expected {
                            1 => "",
                            _ => "s",
                        },
                        actual
                    )
                })
                .severity(DiagnosticSeverity::ERROR)
                .desc(self)
                .range(
                    crate::denormalize(db, file, &func_call.path(db).get_span(db))
                        .unwrap_or_default(),
                )
                .call(),
            Self::MissingRequiredParameter {
                func,
                vars,
                func_call,
            } => {
                let names: Vec<String> = vars
                    .iter()
                    .map(|v| format!("'{}'", v.name_with_case(db).text(db)))
                    .collect();
                let names_joined = names.join(", ");

                let mut diag = diag()
                    .message(format!(
                        "call to '{}' is missing {} required parameter{}: {}",
                        func.get_name_with_case(db).text(db),
                        vars.len(),
                        if vars.len() > 1 { "s" } else { "" },
                        names_joined,
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &func_call.path(db).get_span(db))
                            .unwrap_or_default(),
                    )
                    .call();

                let any_input = vars.iter().any(|v| v.is_input(db));
                let any_in_out = vars.iter().any(|v| v.is_in_out(db));

                if any_input {
                    diag.with_note(
                        "a FUNCTION or METHOD call supplies every VAR_INPUT without a default"
                            .to_string(),
                    );
                }
                if any_in_out {
                    diag.with_note(
                        "a VAR_IN_OUT of a FUNCTION or a METHOD, or of a STRING, a reference or an aggregate, is bound to the caller's variable at each call"
                            .to_string(),
                    );
                }
                if vars
                    .iter()
                    .any(|v| !v.is_in_out(db) && v.conformand(db).is_some())
                {
                    diag.with_note(
                        "an ARRAY[*] parameter has the bounds of the array the call binds to it"
                            .to_string(),
                    );
                }

                for var in vars {
                    diag.with_related(Related::new(
                        format!(
                            "parameter '{}' is declared here",
                            var.name_with_case(db).text(db)
                        ),
                        var.scope_id(db).file(db),
                        var.get_name_span(db),
                    ));
                }

                diag
            }
            Self::UnknownInputParameter { func, param } => {
                let mut diag = diag()
                    .message(format!("unknown input parameter '{}'", param.as_str(db)))
                    .range(crate::denormalize(db, file, &param.get_span(db)).unwrap_or_default())
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .call();

                fuzzy_callable_type_parameters(
                    db,
                    *func,
                    &mut diag,
                    param.ident(db).text(db).as_str(),
                );

                diag
            }
            Self::UnknownOutputParameter { func, param } => {
                let mut diag = diag()
                    .message(format!("unknown output parameter '{}'", param.as_str(db)))
                    .range(crate::denormalize(db, file, &param.get_span(db)).unwrap_or_default())
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .call();

                fuzzy_callable_type_parameters(
                    db,
                    *func,
                    &mut diag,
                    param.ident(db).text(db).as_str(),
                );

                diag
            }
            Self::OutputRequiresVariable { func, var, expr } => {
                let mut diag = diag()
                    .message(format!(
                        "VAR_OUTPUT parameter '{}' of '{}' requires a variable, not a value",
                        var.name_with_case(db).text(db),
                        func.get_name_with_case(db).text(db),
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_note(
                    "the call writes the output into the variable bound to it".to_string(),
                );
                diag.with_related(Related::new(
                    format!(
                        "parameter '{}' is declared here",
                        var.name_with_case(db).text(db)
                    ),
                    var.scope_id(db).file(db),
                    var.get_name_span(db),
                ));
                diag
            }
            Self::OutputBoundWithAssign { func, var, param } => {
                let name = var.name_with_case(db).text(db);
                let mut diag = diag()
                    .message(format!(
                        "VAR_OUTPUT parameter '{name}' of '{}' cannot be bound with ':='",
                        func.get_name_with_case(db).text(db),
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &param.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_note(
                    "':=' passes a value in, '=>' names the variable an output is written into"
                        .to_string(),
                );
                diag.with_help(format!("bind it with '=>': {name} => <variable>"));
                diag.with_related(Related::new(
                    format!("parameter '{name}' is declared here"),
                    var.scope_id(db).file(db),
                    var.get_name_span(db),
                ));
                diag
            }
            Self::ConformandRequiresVariable { func, var, expr } => {
                let mut diag = diag()
                    .message(format!(
                        "ARRAY[*] parameter '{}' of '{}' requires a variable, not a value",
                        var.name_with_case(db).text(db),
                        func.get_name_with_case(db).text(db),
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_note(
                    "an ARRAY[*] is bound to a variable, or a row of one, and takes its bounds"
                        .to_string(),
                );
                diag.with_help("store the value in a variable, and pass the variable".to_string());
                diag.with_related(Related::new(
                    format!(
                        "parameter '{}' is declared here",
                        var.name_with_case(db).text(db)
                    ),
                    var.scope_id(db).file(db),
                    var.get_name_span(db),
                ));
                diag
            }
            Self::InOutParameterRequiresLValue {
                func,
                var,
                expr,
                slice,
                member,
            } => {
                let (what, note, help) = if *slice {
                    (
                        "a slice of one",
                        "a VAR_IN_OUT of a FUNCTION or a METHOD binds the argument's address, and a slice of a variable has none of its own, where a variable declared at whole bytes of an address has",
                        Some("copy it into a variable, pass that, and assign it back".to_string()),
                    )
                } else if *member {
                    (
                        "a value",
                        "a FUNCTION_BLOCK copies a scalar VAR_IN_OUT back into its argument when the call ends, and a literal, an expression or a call result has nowhere to receive it",
                        None,
                    )
                } else {
                    (
                        "a value",
                        "a literal, an expression or a call result has no address for a VAR_IN_OUT to bind",
                        None,
                    )
                };
                let mut diag = diag()
                    .message(format!(
                        "VAR_IN_OUT parameter '{}' of '{}' requires a variable, not {what}",
                        var.name_with_case(db).text(db),
                        func.get_name_with_case(db).text(db),
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_advice(Some(note.to_string()), help);
                diag.with_related(Related::new(
                    format!(
                        "parameter '{}' is declared here",
                        var.name_with_case(db).text(db)
                    ),
                    var.scope_id(db).file(db),
                    var.get_name_span(db),
                ));

                diag
            }
            Self::InputBoundWithArrow { func, var, param } => {
                let name = var.name_with_case(db).text(db);
                let (kind, argument) = match var.is_in_out(db) {
                    true => ("VAR_IN_OUT", "<variable>"),
                    false => ("VAR_INPUT", "<value>"),
                };
                let mut diag = diag()
                    .message(format!(
                        "{kind} parameter '{name}' of '{}' cannot be bound with '=>'",
                        func.get_name_with_case(db).text(db),
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &param.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_note(
                    "'=>' names the variable an output is written into, ':=' passes a value in"
                        .to_string(),
                );
                diag.with_help(format!("bind it with ':=': {name} := {argument}"));
                diag.with_related(Related::new(
                    format!("parameter '{name}' is declared here"),
                    var.scope_id(db).file(db),
                    var.get_name_span(db),
                ));
                diag
            }
            Self::CallNonCallableType { typ, func_call } => {
                let mut diag = diag()
                    .message(format!("'{}' is not a callable type", typ.type_name(db)))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &func_call.path(db).get_span(db))
                            .unwrap_or_default(),
                    )
                    .call();

                if let Type::FunctionBlock(_) = typ {
                    diag.with_help(
                        "declare an instance of the FUNCTION_BLOCK and call the instance".into(),
                    );
                }

                diag
            }
            Self::AmbiguousOverload {
                func_call,
                name,
                candidates,
                why,
                by_name,
            } => {
                let mut diag = diag()
                    .message(format!(
                        "call to '{}' is ambiguous: {} overloads accept these arguments",
                        name.text(db),
                        candidates.len()
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &func_call.path(db).get_span(db))
                            .unwrap_or_default(),
                    )
                    .call();

                for c in candidates {
                    diag.with_related(Related::new(
                        "a candidate is declared here".to_string(),
                        c.get_scope_id(db).file(db),
                        c.get_name_span(db),
                    ));
                }
                let (note, help) = match why {
                    Ambiguity::Return => (
                        "the overloads differ only in their return type, and nothing here expects one"
                            .to_string(),
                        Some("assign the call to a variable of that type".to_string()),
                    ),
                    Ambiguity::Null => (
                        "NULL is a reference of any type".to_string(),
                        Some("pass a variable of the reference type".to_string()),
                    ),
                    Ambiguity::Implementer { instance } => (
                        format!(
                            "'{}' implements the interface each overload takes",
                            instance.type_name(db)
                        ),
                        None,
                    ),
                    Ambiguity::NoHandle { handle, number } => (
                        format!(
                            "0 is no handle of '{}' and a number of '{}', and an overload takes each",
                            handle.type_name(db),
                            number.type_name(db)
                        ),
                        Some(format!(
                            "pass `{}#0` for the number, or a variable of '{}' for no handle",
                            number.type_name(db),
                            handle.type_name(db)
                        )),
                    ),
                    Ambiguity::Widening => (
                        "an argument widens to each overload".to_string(),
                        Some("pick one with a typed literal, such as `DINT#5`, or a variable of that type".to_string()),
                    ),
                    Ambiguity::Defaults => (
                        "the overloads differ only in inputs this call leaves to their defaults"
                            .to_string(),
                        Some("pass one of those inputs to pick an overload".to_string()),
                    ),
                    Ambiguity::Outputs { output } => (
                        "the overloads differ in outputs this call does not bind".to_string(),
                        Some(format!(
                            "bind '{}' to a variable of the type you want",
                            output.text(db)
                        )),
                    ),
                    Ambiguity::OutputWidening => (
                        "an output widens into its variable from each overload".to_string(),
                        Some("bind it to a variable of the type you want".to_string()),
                    ),
                };
                diag.with_advice(Some(note), help);
                match by_name.as_slice() {
                    [] if matches!(why, Ambiguity::Implementer { .. }) => {
                        diag.with_note(
                            "they name that parameter alike, so no call can pick one of them \
                             with this argument"
                                .to_string(),
                        );
                    }
                    [] => {}
                    names => {
                        let named: Vec<String> = names
                            .iter()
                            .map(|n| format!("'{} := ...'", n.text(db)))
                            .collect();
                        diag.with_note(format!(
                            "they name that parameter differently: naming it picks one, as {}",
                            named.join(" or ")
                        ));
                    }
                }
                diag
            }
            Self::NoMatchingOverload {
                func_call,
                name,
                arg_types,
                outputs,
                writes_outputs,
                candidates,
            } => {
                let names = |types: &[Type<'db>]| {
                    types
                        .iter()
                        // An untyped literal is named by the type it defaults
                        // to: a parameter list wants "(STRING)", not the hover
                        // form "({string} 'text')".
                        .map(|t| match t {
                            Type::Infer(it) => Type::Elementary(it.to_spec(db)).type_name(db),
                            _ => t.type_name(db),
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                // The outputs a call writes are listed after its arguments,
                // as the call writes them: `(DINT, HI => INT)`. An overload's
                // are listed only when the call writes some, by `=>` or by
                // position.
                let list = |types: &[Type<'db>], outputs: &[(Ident, Type<'db>)]| {
                    let outputs = outputs
                        .iter()
                        .map(|(output, ty)| format!("{} => {}", output.text(db), names(&[*ty])));
                    let types = (!types.is_empty()).then(|| names(types));
                    types
                        .into_iter()
                        .chain(outputs)
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let mut diag = diag()
                    .message(format!(
                        "no overload of '{}' accepts ({})",
                        name.text(db),
                        list(arg_types, outputs)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &func_call.path(db).get_span(db))
                            .unwrap_or_default(),
                    )
                    .call();

                // What each overload takes, as the reader knows it: its
                // signature, normalized, but for a handle, which is its TYPE
                // and no other (`SOCKET`, though declared `: UDINT`).
                let shown = |declared: &[Type<'db>], normalized: &[Type<'db>]| -> Vec<Type<'db>> {
                    declared
                        .iter()
                        .zip(normalized)
                        .map(
                            |(declared, normalized)| match declared.transient_identity(db) {
                                Some(handle) => Type::DataType(handle),
                                None => *normalized,
                            },
                        )
                        .collect()
                };
                let taken: Vec<(Vec<Type<'db>>, Vec<Type<'db>>)> = candidates
                    .iter()
                    .map(|c| {
                        let signature = crate::hir_ty::head::signature::function_signature(db, *c);
                        let declared = crate::hir_ty::head::signature::declared_types(db, *c);
                        (
                            shown(&declared.params, &signature.params),
                            shown(&declared.outputs, &signature.outputs),
                        )
                    })
                    .collect();
                // A handle on one side only, a call's or its overloads': the
                // TYPE is declared of a type the other side may name.
                let handles = |types: &mut dyn Iterator<Item = &Type<'db>>| {
                    types
                        .filter_map(|ty| ty.transient_identity(db))
                        .collect::<Vec<_>>()
                };
                let given = handles(&mut arg_types.iter().chain(outputs.iter().map(|(_, ty)| ty)));
                let wanted = handles(
                    &mut taken
                        .iter()
                        .flat_map(|(params, outputs)| params.iter().chain(outputs)),
                );
                if given.iter().any(|handle| !wanted.contains(handle))
                    || wanted.iter().any(|handle| !given.contains(handle))
                {
                    diag.with_note(super::e03_type::TRANSIENT_CONVERTS.to_string());
                }
                // A set over every elementary type runs to scores of overloads:
                // a few say what the set takes.
                const LISTED: usize = 8;
                if candidates.len() > LISTED {
                    diag.with_note(format!(
                        "{LISTED} of its {} overloads are listed",
                        candidates.len()
                    ));
                }
                for (c, (params, outputs)) in candidates.iter().zip(&taken).take(LISTED) {
                    let declared: Vec<(Ident, Type<'db>)> = match writes_outputs {
                        false => Vec::new(),
                        true => c
                            .variables(db)
                            .iter()
                            .filter(|v| v.is_output(db))
                            .map(|v| v.name_with_case(db))
                            .zip(outputs.iter().copied())
                            .collect(),
                    };
                    diag.with_related(Related::new(
                        format!("overload accepting ({})", list(params, &declared)),
                        c.get_scope_id(db).file(db),
                        c.get_name_span(db),
                    ));
                }
                diag
            }
            Self::NonVariadicTypeForVariable { var, typ } => {
                let mut diag = diag()
                    .message(format!("'{}' cannot be variadic", typ.type_name(db)))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &var.spec(db).get_span(db))
                            .unwrap_or_default(),
                    )
                    .call();

                diag.with_note("only an elementary type other than STRING can be variadic".into());
                diag
            }
            Self::MultipleVariadicVariables { first, second } => {
                let mut diag = diag()
                    .message(format!(
                        "'{}' is a second variadic parameter",
                        second.name_with_case(db).text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &second.get_name_span(db)).unwrap_or_default(),
                    )
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "first variadic parameter '{}' is declared here",
                        first.name_with_case(db).text(db)
                    ),
                    first.scope_id(db).file(db),
                    first.get_name_span(db),
                ));
                diag
            }
            Self::EmptyVariadicCall {
                func,
                var,
                func_call,
            } => {
                let mut diag = diag()
                    .message(format!(
                        "the call to '{}' passes no argument to the variadic parameter '{}'",
                        func.get_name_with_case(db).text(db),
                        var.name_with_case(db).text(db),
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &func_call.path(db).get_span(db))
                            .unwrap_or_default(),
                    )
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "variadic parameter '{}' is declared here",
                        var.name_with_case(db).text(db)
                    ),
                    var.scope_id(db).file(db),
                    var.get_name_span(db),
                ));

                diag
            }
            Self::NotVariadicParameter {
                call_site,
                name,
                pack,
            } => {
                let mut diag = diag()
                    .message(format!("'{}' is not a variadic parameter", name.text(db)))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &call_site.get_span(db)).unwrap_or_default(),
                    )
                    .call();
                match pack {
                    Some(pack) => {
                        let pack_name = pack.name_with_case(db).text(db);
                        diag.with_related(Related::new(
                            format!("the variadic parameter here is '{pack_name}'"),
                            pack.scope_id(db).file(db),
                            pack.get_name_span(db),
                        ));
                        diag.with_note(format!(
                            "`...{pack_name}+` adds every argument the call passed, `...{pack_name}[0]` reads the first"
                        ));
                    }
                    None => {
                        diag.with_note("the POU declares no variadic parameter".to_string());
                        diag.with_help(
                            "declare one in VAR_INPUT, as `values : INT...`".to_string(),
                        );
                    }
                }
                diag
            }
            Self::NonIntegerPackIndex { expr, ty } => diag()
                .message(format!(
                    "the index is '{}', not an integer",
                    ty.type_name(db)
                ))
                .severity(DiagnosticSeverity::ERROR)
                .desc(self)
                .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                .call(),
            Self::VariadicAsVariable { expr, var } => {
                let name = var.name_with_case(db).text(db);
                let mut diag = diag()
                    .message(format!("variadic parameter '{name}' is used as a variable"))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &expr.get_span(db)).unwrap_or_default())
                    .call();
                diag.with_related(Related::new(
                    format!("'{name}' is declared variadic here"),
                    var.scope_id(db).file(db),
                    var.get_name_span(db),
                ));
                diag.with_note(
                    "a pack stands for as many parameters as the call passed".to_string(),
                );
                diag.with_help(format!(
                    "read one with `...{name}[0]`, or all of them with a fold: `...{name}+` adds them"
                ));
                diag
            }
        }
    }
}
