// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use crate::HasName;
use crate::HirNodeInfo;
use crate::check::errors::ToIdeDiagnostic;
use crate::hir_def::expressions::expression::InitExpr;
use crate::hir_def::expressions::expression::ParamAssign;
use crate::hir_def::expressions::spec::StructElement;
use crate::hir_def::interned::identifier::Ident;
use crate::hir_def::interned::identifier::SpanIdent;
use crate::hir_def::pous::class::MethodDecl;
use crate::hir_def::pous::interface::MethodPrototype;
use crate::hir_def::pous::pou::Pou;
use crate::hir_def::pous::variable::VariableDecl;
use crate::hir_def::program::ProgramDecl;
use crate::hir_def::using::Using;
use crate::hir_ty::oop::ClassMember;
use auto_lsp::lsp_types::DiagnosticSeverity;
use db::WorkspaceDataBase;
use ide_diagnostic::ErrorCode;
use ide_diagnostic::IdeDiagnostic;
use ide_diagnostic::Related;
use ide_diagnostic::diag;

#[derive(Debug, Clone, PartialEq, Eq, salsa::Update)]
pub enum DuplicateError<'db> {
    Variable {
        var1: VariableDecl<'db>,
        var2: VariableDecl<'db>,
    },
    Pou {
        pou1: Pou<'db>,
        pou2: Pou<'db>,
    },
    /// Two FUNCTIONs of one name that take and give the same types: one
    /// overload, declared twice. `function` is reported, `other` declared
    /// before it.
    Overload {
        function: crate::hir_def::pous::function::Function<'db>,
        other: crate::hir_def::pous::function::Function<'db>,
    },
    Parameter {
        param_1: ParamAssign<'db>,
        param_2: ParamAssign<'db>,
        /// As the second one writes it.
        name: Ident,
    },
    StructField {
        field1: StructElement<'db>,
        field2: StructElement<'db>,
    },
    EnumVariant {
        variant1: SpanIdent<'db>,
        variant2: SpanIdent<'db>,
    },
    InitExprField {
        field1: InitExpr<'db>,
        field2: InitExpr<'db>,
        /// As the second one writes it.
        name: Ident,
    },
    /// An array initializer writes one element twice: `[[3] := 7, [3] := 8]`,
    /// or `[1, 2, [0] := 9]` back over the first. `index` is the element's
    /// subscript, one value per dimension.
    InitExprElement {
        element1: InitExpr<'db>,
        element2: InitExpr<'db>,
        index: Vec<i64>,
    },
    /// A variable named like the enclosing callable. Inside a FUNCTION or
    /// METHOD that name IS the return value, so the local is a second
    /// declaration of it — one the body then binds to, at the local's type,
    /// while the signature still promises the return type's.
    VariableIsReturnValue {
        var: VariableDecl<'db>,
        pou_kind: &'static str,
    },
    MethodDecl {
        method1: MethodDecl<'db>,
        method2: MethodDecl<'db>,
    },
    MethodProt {
        method1: MethodPrototype<'db>,
        method2: MethodPrototype<'db>,
    },
    InheritedMethod {
        pou: Pou<'db>,
        method1: ClassMember<'db>,
        method2: ClassMember<'db>,
    },
    Using {
        using: Using<'db>,
        other: Using<'db>,
    },
    Program {
        prog1: ProgramDecl<'db>,
        prog2: ProgramDecl<'db>,
    },
    /// A PROGRAM and another POU of the same name: a configuration naming it
    /// could reach either, and an FB's body would share the program body's
    /// symbol. Reported at both, at the PROGRAM when `at_program`.
    ProgramPou {
        program: ProgramDecl<'db>,
        pou: Pou<'db>,
        at_program: bool,
    },
    /// Duplicate PROGRAM instance name within the same configuration or resource scope.
    ProgInstance {
        prog1: SpanIdent<'db>,
        prog2: SpanIdent<'db>,
    },
    /// A program instance and a VAR_GLOBAL of the configuration share a
    /// name, which both root a path in the debug symbols. Reported at both,
    /// at the instance when `at_instance`.
    InstanceGlobal {
        instance: SpanIdent<'db>,
        global: VariableDecl<'db>,
        at_instance: bool,
    },
    /// Duplicate TASK name within the same configuration or resource scope.
    Task {
        task1: SpanIdent<'db>,
        task2: SpanIdent<'db>,
    },
    /// Duplicate RESOURCE name within the same configuration.
    Resource {
        res1: SpanIdent<'db>,
        res2: SpanIdent<'db>,
    },
}

impl<'db> ErrorCode for DuplicateError<'db> {
    fn code(&self) -> &'static str {
        match self {
            Self::Variable { .. } => "E0101",
            Self::Pou { .. } => "E0102",
            Self::Overload { .. } => "E0117",
            Self::ProgramPou { .. } => "E0102",
            Self::Parameter { .. } => "E0103",
            Self::StructField { .. } => "E0104",
            Self::EnumVariant { .. } => "E0105",
            Self::InitExprField { .. } => "E0106",
            Self::InitExprElement { .. } => "E0116",
            Self::VariableIsReturnValue { .. } => "E0107",
            Self::MethodDecl { .. } => "E0108",
            Self::MethodProt { .. } => "E0109",
            Self::InheritedMethod { .. } => "E0110",
            Self::Using { .. } => "E0111",
            Self::Program { .. } => "E0112",
            Self::ProgInstance { .. } => "E0113",
            Self::InstanceGlobal { .. } => "E0113",
            Self::Task { .. } => "E0114",
            Self::Resource { .. } => "E0115",
        }
    }
}

/// How E0102 names an item of a namespace: its keyword, or `constant`.
fn item_kind(pou: Pou) -> &'static str {
    match pou {
        Pou::Function(_) => "FUNCTION",
        Pou::FunctionBlock(_) => "FUNCTION_BLOCK",
        Pou::Class(_) => "CLASS",
        Pou::Interface(_) => "INTERFACE",
        Pou::DataType(_) => "TYPE",
        Pou::Constant(_) => "constant",
    }
}

/// An overload as signature help shows it, `Close(s := PEER) : INT`: each
/// input and in-out `name := T` and each output `name => T`, in the order
/// they are declared, then the type of its value.
fn overload_signature<'db>(
    db: &'db dyn WorkspaceDataBase,
    function: crate::hir_def::pous::function::Function<'db>,
) -> String {
    use crate::hir_def::pous::variable::VariableKind;
    let signature = crate::hir_ty::head::signature::infer_signature(db, function.scope_id(db));
    let parts: Vec<String> = function
        .variables(db)
        .iter()
        .filter_map(|v| {
            let arrow = match v.kind(db) {
                VariableKind::Input | VariableKind::InOut => ":=",
                VariableKind::Output => "=>",
                _ => return None,
            };
            let ty = signature
                .type_of_specs
                .get(&v.spec(db))
                .map(|ty| ty.type_name(db))
                .unwrap_or_default();
            let dots = if v.variadic(db) { "..." } else { "" };
            Some(format!(
                "{} {arrow} {ty}{dots}",
                v.name_with_case(db).text(db)
            ))
        })
        .collect();
    let value = crate::hir_ty::head::signature::declared_types(db, function)
        .ret
        .map(|ty| format!(" : {}", ty.type_name(db)))
        .unwrap_or_default();
    format!(
        "{}({}){value}",
        function.get_name_with_case(db).text(db),
        parts.join(", ")
    )
}

/// Why two overloads that declare different types at a place are one: the
/// rule that makes those types one, once each.
fn one_type_because<'db>(
    db: &'db dyn WorkspaceDataBase,
    a: crate::hir_def::pous::function::Function<'db>,
    b: crate::hir_def::pous::function::Function<'db>,
) -> Vec<&'static str> {
    use crate::hir_ty::ty::Type;
    const SUBRANGE: &str = "a subrange is the integer type it narrows";
    const ALIAS: &str = "a TYPE declared of another type is that type";
    const HANDLE: &str =
        "a TYPE declared of another type is that type, unless it is marked `{transient}`";
    let (a, b) = (
        crate::hir_ty::head::signature::declared_types(db, a),
        crate::hir_ty::head::signature::declared_types(db, b),
    );
    let places = a
        .params
        .iter()
        .zip(&b.params)
        .chain(a.outputs.iter().zip(&b.outputs))
        .chain(a.ret.iter().zip(&b.ret));
    let mut rules = Vec::new();
    for (x, y) in places {
        if x.type_name(db) == y.type_name(db) {
            continue;
        }
        let rule = match (x, y) {
            (Type::SubRange(_), _) | (_, Type::SubRange(_)) => SUBRANGE,
            _ if x.transient_identity(db).is_some() || y.transient_identity(db).is_some() => HANDLE,
            _ => ALIAS,
        };
        if !rules.contains(&rule) {
            rules.push(rule);
        }
    }
    // The rule for a handle says the plain one too.
    if rules.contains(&HANDLE) {
        rules.retain(|rule| *rule != ALIAS);
    }
    rules
}

/// E0102's message at the item reported, `kind` `name`, and its label at
/// the other one: `FUNCTION 'f' is declared twice` for two of one kind,
/// `constant 'Row' has the name of a TYPE` for two of two kinds. `when` says
/// whether the other is declared `already` or `also`.
fn named_twice(
    kind: &str,
    name: &str,
    other_kind: &str,
    other_name: &str,
    when: &str,
) -> (String, String) {
    let message = match kind == other_kind {
        true => format!("{kind} '{name}' is declared twice"),
        false => {
            let article = match other_kind.starts_with(['A', 'E', 'I', 'O', 'U']) {
                true => "an",
                false => "a",
            };
            format!("{kind} '{name}' has the name of {article} {other_kind}")
        }
    };
    (
        message,
        format!("{other_kind} '{other_name}' is {when} declared here"),
    )
}

impl<'db> ToIdeDiagnostic<'db> for DuplicateError<'db> {
    fn to_diagnostic(
        &self,
        db: &'db dyn WorkspaceDataBase,
        file: auto_lsp::default::db::file::File,
    ) -> IdeDiagnostic {
        match self {
            Self::Variable { var1, var2 } => {
                let mut diag = diag()
                    .message(format!(
                        "duplicate variable '{}'",
                        var1.get_name_with_case(db).text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &var1.get_name_span(db)).unwrap_or_default(),
                    )
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "variable '{}' is already declared here",
                        var2.get_name_with_case(db).text(db)
                    ),
                    var2.get_scope_id(db).file(db),
                    var2.get_name_span(db),
                ));

                diag
            }
            Self::Pou { pou1, pou2 } => {
                let (kind1, kind2) = (item_kind(*pou1), item_kind(*pou2));
                let (message, label) = named_twice(
                    kind1,
                    pou1.get_name_with_case(db).text(db),
                    kind2,
                    pou2.get_name_with_case(db).text(db),
                    "already",
                );
                let mut diag = diag()
                    .message(message)
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &pou1.get_name_span(db)).unwrap_or_default(),
                    )
                    .call();

                diag.with_related(Related::new(
                    label,
                    pou2.get_scope_id(db).file(db),
                    pou2.get_name_span(db),
                ));

                diag
            }
            Self::Overload { function, other } => {
                let mut diag = diag()
                    .message(format!(
                        "'{}' repeats an overload",
                        overload_signature(db, *function)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &function.get_name_span(db))
                            .unwrap_or_default(),
                    )
                    .call();
                diag.with_related(Related::new(
                    format!("'{}' is declared here", overload_signature(db, *other)),
                    other.get_scope_id(db).file(db),
                    other.get_name_span(db),
                ));
                diag.with_note(
                    "overloads are told apart by the types they take and give".to_string(),
                );
                for rule in one_type_because(db, *function, *other) {
                    diag.with_note(rule.to_string());
                }
                diag.with_help("change what one of them takes or gives, or rename it".to_string());
                diag
            }
            Self::ProgramPou {
                program,
                pou,
                at_program,
            } => {
                let name = program.get_name_with_case(db).text(db);
                let other_name = pou.get_name_with_case(db).text(db);
                // Reported at both, but with a constant at the later of the
                // two only: what the other one is "already".
                let when = match pou {
                    Pou::Constant(_) => "already",
                    _ => "also",
                };
                let (span, other_file, other_span, (message, label)) = match at_program {
                    true => (
                        program.get_name_span(db),
                        pou.get_scope_id(db).file(db),
                        pou.get_name_span(db),
                        named_twice("PROGRAM", name, item_kind(*pou), other_name, when),
                    ),
                    false => (
                        pou.get_name_span(db),
                        program.get_scope_id(db).file(db),
                        program.get_name_span(db),
                        named_twice(item_kind(*pou), other_name, "PROGRAM", name, when),
                    ),
                };
                let mut diag = diag()
                    .message(message)
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &span).unwrap_or_default())
                    .call();
                diag.with_related(Related::new(label, other_file, other_span));
                diag
            }
            Self::Parameter {
                param_1,
                param_2,
                name,
            } => {
                let mut diag = diag()
                    .message(format!("duplicate parameter '{}'", name.text(db)))
                    .range(crate::denormalize(db, file, &param_2.get_span(db)).unwrap_or_default())
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .call();

                diag.with_related(Related::new(
                    "already passed here".to_string(),
                    param_1.get_scope_id(db).file(db),
                    param_1.get_span(db),
                ));

                diag
            }
            Self::StructField { field1, field2 } => {
                let mut diag = diag()
                    .message(format!(
                        "duplicate field '{}'",
                        field1.get_name_with_case(db).text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &field1.get_name_span(db)).unwrap_or_default(),
                    )
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "field '{}' is already declared here",
                        field2.get_name_with_case(db).text(db)
                    ),
                    field2.get_scope_id(db).file(db),
                    field2.get_name_span(db),
                ));

                diag
            }
            Self::EnumVariant { variant1, variant2 } => {
                let mut diag = diag()
                    .message(format!(
                        "duplicate enum variant '{}'",
                        variant1.with_case.text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &variant1.get_span(db)).unwrap_or_default())
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "enum variant '{}' is already declared here",
                        variant2.with_case.text(db)
                    ),
                    variant2.get_scope_id(db).file(db),
                    variant2.get_span(db),
                ));

                diag
            }
            Self::InitExprField {
                name,
                field1,
                field2,
            } => {
                let mut diag = diag()
                    .message(format!(
                        "duplicate field '{}' in initializer expression",
                        name.text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &field1.get_span(db)).unwrap_or_default())
                    .call();

                diag.with_related(Related::new(
                    format!("field '{}' is already initialized here", name.text(db)),
                    field2.get_scope_id(db).file(db),
                    field2.get_span(db),
                ));

                diag
            }
            Self::InitExprElement {
                element1,
                element2,
                index,
            } => {
                let index = index
                    .iter()
                    .map(|i| i.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut diag = diag()
                    .message(format!(
                        "duplicate element [{index}] in initializer expression"
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &element1.get_span(db)).unwrap_or_default())
                    .call();

                diag.with_related(Related::new(
                    format!("element [{index}] is already initialized here"),
                    element2.get_scope_id(db).file(db),
                    element2.get_span(db),
                ));

                diag
            }
            Self::VariableIsReturnValue { var, pou_kind } => diag()
                .message(format!(
                    "variable '{}' is the {pou_kind}'s return value",
                    var.get_name_with_case(db).text(db)
                ))
                .severity(DiagnosticSeverity::ERROR)
                .desc(self)
                .range(crate::denormalize(db, file, &var.get_name_span(db)).unwrap_or_default())
                .call(),
            Self::MethodDecl { method1, method2 } => {
                let mut diag = diag()
                    .message(format!(
                        "duplicate method '{}'",
                        method1.get_name_with_case(db).text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &method1.get_name_span(db))
                            .unwrap_or_default(),
                    )
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "method '{}' is already declared here",
                        method2.get_name_with_case(db).text(db)
                    ),
                    method2.get_scope_id(db).file(db),
                    method2.get_name_span(db),
                ));

                diag
            }
            Self::MethodProt { method1, method2 } => {
                let mut diag = diag()
                    .message(format!(
                        "duplicate method '{}'",
                        method1.get_name_with_case(db).text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &method1.get_name_span(db))
                            .unwrap_or_default(),
                    )
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "method '{}' is already declared here",
                        method2.get_name_with_case(db).text(db)
                    ),
                    method2.get_scope_id(db).file(db),
                    method2.get_name_span(db),
                ));

                diag
            }
            Self::InheritedMethod {
                pou,
                method1,
                method2,
            } => {
                let mut diag = diag()
                    .message(format!(
                        "duplicate method '{}'",
                        method1.method.get_name_with_case(db).text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &pou.get_name_span(db)).unwrap_or_default())
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "method '{}' is declared here",
                        method1.method.get_name_with_case(db).text(db)
                    ),
                    method1.method.get_scope_id(db).file(db),
                    method1.method.get_name_span(db),
                ));
                diag.with_related(Related::new(
                    format!(
                        "method '{}' is already declared here",
                        method2.method.get_name_with_case(db).text(db)
                    ),
                    method2.method.get_scope_id(db).file(db),
                    method2.method.get_name_span(db),
                ));

                diag.with_note(format!(
                    "interfaces '{}' and '{}' both declare a method '{}'",
                    method1.owner.get_name_with_case(db).text(db),
                    method2.owner.get_name_with_case(db).text(db),
                    method1.method.get_name_with_case(db).text(db)
                ));

                diag
            }
            Self::Using { using, other } => {
                let mut diag = diag()
                    .message(format!(
                        "duplicate USING of namespace '{}'",
                        using.path(db).path_with_case.to_string(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &using.get_span(db)).unwrap_or_default())
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "namespace '{}' is already imported here",
                        other.path(db).path_with_case.to_string(db)
                    ),
                    other.scope_id(db).file(db),
                    other.get_span(db),
                ));

                diag
            }
            Self::Program { prog1, prog2 } => {
                let mut diag = diag()
                    .message(format!(
                        "duplicate program '{}'",
                        prog1.get_name_with_case(db).text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(
                        crate::denormalize(db, file, &prog1.get_name_span(db)).unwrap_or_default(),
                    )
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "program '{}' is already declared here",
                        prog2.get_name_with_case(db).text(db)
                    ),
                    prog2.get_scope_id(db).file(db),
                    prog2.get_name_span(db),
                ));

                diag
            }
            Self::ProgInstance { prog1, prog2 } => {
                let mut diag = diag()
                    .message(format!(
                        "duplicate program instance '{}'",
                        prog1.with_case.text(db)
                    ))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &prog1.get_span(db)).unwrap_or_default())
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "program instance '{}' is already declared here",
                        prog2.with_case.text(db)
                    ),
                    prog2.get_scope_id(db).file(db),
                    prog2.get_span(db),
                ));

                diag
            }
            Self::InstanceGlobal {
                instance,
                global,
                at_instance,
            } => {
                let name = instance.with_case.text(db);
                let (message, span, related) = match at_instance {
                    true => (
                        format!("program instance '{name}' has the name of a VAR_GLOBAL"),
                        instance.get_span(db),
                        Related::new(
                            format!(
                                "VAR_GLOBAL '{}' is declared here",
                                global.get_name_with_case(db).text(db)
                            ),
                            global.get_scope_id(db).file(db),
                            global.get_name_span(db),
                        ),
                    ),
                    false => (
                        format!(
                            "VAR_GLOBAL '{}' has the name of a program instance",
                            global.get_name_with_case(db).text(db)
                        ),
                        global.get_name_span(db),
                        Related::new(
                            format!("program instance '{name}' is declared here"),
                            instance.get_scope_id(db).file(db),
                            instance.get_span(db),
                        ),
                    ),
                };
                let mut diag = diag()
                    .message(message)
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &span).unwrap_or_default())
                    .call();
                diag.with_related(related);
                diag
            }
            Self::Task { task1, task2 } => {
                let mut diag = diag()
                    .message(format!("duplicate task '{}'", task1.with_case.text(db)))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &task1.get_span(db)).unwrap_or_default())
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "task '{}' is already declared here",
                        task2.with_case.text(db)
                    ),
                    task2.get_scope_id(db).file(db),
                    task2.get_span(db),
                ));

                diag
            }
            Self::Resource { res1, res2 } => {
                let mut diag = diag()
                    .message(format!("duplicate resource '{}'", res1.with_case.text(db)))
                    .severity(DiagnosticSeverity::ERROR)
                    .desc(self)
                    .range(crate::denormalize(db, file, &res1.get_span(db)).unwrap_or_default())
                    .call();

                diag.with_related(Related::new(
                    format!(
                        "resource '{}' is already declared here",
                        res2.with_case.text(db)
                    ),
                    res2.get_scope_id(db).file(db),
                    res2.get_span(db),
                ));

                diag
            }
        }
    }
}
