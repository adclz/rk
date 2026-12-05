// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use crate::hir_ty::infer::normalize::string_capacity;
use db::WorkspaceDataBase;
use rustc_hash::FxHashMap;

use crate::HasPragmas;
use crate::check::errors::e04_init::InitError;
use crate::check::errors::e08_call::CallError;
use crate::check::errors::e14_config::ConfigError;
use crate::check::errors::e15_pragma::ExportForbiddenKind;
use crate::check::errors::e15_pragma::ExternForbiddenKind;
use crate::check::errors::e15_pragma::PragmaError;
use crate::hir_def::{pous::pou::Pou, scope::ScopeKind, semantic_index::get_scope};
use crate::{
    HasName, HirNodeInfo,
    check::errors::{
        ToIdeDiagnostic,
        e01_duplicates::DuplicateError,
        e02_resolve::ResolveError,
        e03_type::{InferLiteralError, TypeError},
        e05_array::ArrayError,
    },
    hir_def::{
        expressions::{
            expression::{Elementary, ExprKind, InitExpr, InitExprKind, PathExprKind, PrimaryExpr},
            spec::{Spec, SpecKind},
        },
        pous::variable::VariableDecl,
    },
    hir_ty::{head::init_inference::InitInference, infer::Infer, ty::Type},
};

impl<'db> InitInference<'db> {
    /// A variable declared `AT %I*`, `%Q*` or `%M*` in a PROGRAM, a
    /// FUNCTION_BLOCK or a CLASS: VAR_CONFIG gives each instance its address
    /// (E1424, E1425), so only what the declaration alone decides is checked
    /// here, RETAIN (E1420); the grammar gives it no initial value. Returns
    /// whether `var` was one; anywhere else a partial address has nothing to
    /// complete it, and it stays E1417.
    fn check_partly_located(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        var: &VariableDecl<'db>,
        dv: crate::hir_def::pous::variable::DirectVariable<'db>,
    ) -> bool {
        let in_instance = matches!(
            get_scope(db, var.get_scope_id(db)).kind,
            ScopeKind::Program(_) | ScopeKind::Pou(Pou::FunctionBlock(_) | Pou::Class(_))
        );
        if !dv.is_area_only(db) || !var.is_var(db) || !in_instance {
            return false;
        }
        if var.qualifier(db).contains(crate::Qualifier::RETAIN) {
            self.errors.push(
                ConfigError::RetainOnIoLocation {
                    var: *var,
                    address: compact_str::CompactString::from(dv.to_address(db)),
                }
                .to_diagnostic(db, self.scope.file(db)),
            );
        }
        // E1425: a test's own, which no VAR_CONFIG path reaches.
        if get_scope(db, var.get_scope_id(db)).is_test(db) {
            use crate::check::errors::e14_config::{PartlyUnlocated, UnreachablePlace};
            self.errors.push(
                ConfigError::PartlyLocatedUnlocated(PartlyUnlocated::Unreachable {
                    var: *var,
                    member: Vec::new(),
                    address: compact_str::CompactString::from(dv.to_address(db)),
                    place: UnreachablePlace::Test,
                })
                .to_diagnostic(db, self.scope.file(db)),
            );
        }
        true
    }

    /// A VAR_IN_OUT bound to the caller's variable at each call, a FUNCTION's
    /// or a METHOD's, or one of an aggregate type, takes no initial value
    /// (E0004): there is nothing of its own to give it. In a FUNCTION_BLOCK,
    /// where a scalar one is a member and its section takes `RETAIN` or
    /// `NON_RETAIN`, an aggregate one in such a section is E0906; E0208
    /// refuses the qualifier where nothing is kept at all.
    fn check_in_out_binding(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        var: &VariableDecl<'db>,
        in_function_block: bool,
    ) {
        if !var.is_in_out(db) || crate::hir_ty::layout::in_out_is_member(db, *var) {
            return;
        }
        if let Some(init) = var.init(db) {
            self.errors.push(
                crate::check::errors::e00_syntax::SyntaxError::UnexpectedVarInit(init.get_span(db))
                    .to_diagnostic(db, self.scope.file(db)),
            );
        }
        if in_function_block
            && var
                .qualifier(db)
                .intersects(crate::Qualifier::RETAIN | crate::Qualifier::NON_RETAIN)
        {
            self.errors.push(
                crate::check::errors::e09_reference::ReferenceError::QualifiedInOutReference {
                    var: *var,
                }
                .to_diagnostic(db, self.scope.file(db)),
            );
        }
    }

    /// E1425: an instance whose type holds a variable declared `AT %I*`,
    /// held where no VAR_CONFIG path can name it, or where a call copies over
    /// it: an array's element, a STRUCT's field, a VAR_GLOBAL, an instance
    /// made for each call, a VAR_INPUT, a test's. Returns whether it reported.
    fn check_unreachable_partly(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        var: &VariableDecl<'db>,
    ) -> bool {
        use crate::check::errors::e14_config::{PartlyUnlocated, UnreachablePlace};
        if var.is_external(db) || var.is_in_out(db) {
            return false;
        }
        let declared = var.spec(db).infer(db).normalize(db);
        let in_array = matches!(declared, Type::Array(_));
        let ty = declared.element_under_arrays(db);
        let (names, member, in_struct) = match crate::hir_ty::head::instances::pou_of_type(db, ty) {
            Some(pou) => {
                let paths = crate::hir_ty::head::instances::partly_located_members(db, pou);
                let Some(path) = paths.first() else {
                    return false;
                };
                let Some(member) = path.last() else {
                    return false;
                };
                (
                    path.iter().map(|m| m.name(db)).collect::<Vec<_>>(),
                    *member,
                    false,
                )
            }
            None => match crate::hir_ty::head::instances::partly_located_in_struct(
                db,
                ty,
                &mut Vec::new(),
            ) {
                Some((names, member)) => (names, member, true),
                None => return false,
            },
        };
        let scope = get_scope(db, var.get_scope_id(db));
        let per_call = var.is_temp(db)
            || matches!(
                scope.kind,
                ScopeKind::Pou(Pou::Function(_)) | ScopeKind::MethodDecl(_)
            );
        let place = if in_struct {
            UnreachablePlace::Struct
        } else if in_array {
            UnreachablePlace::Array
        } else if var.is_global(db) {
            UnreachablePlace::Global
        } else if scope.is_test(db) {
            // A test FUNCTION's is made for each call too, but nothing could
            // hold it where a VAR_CONFIG path reaches.
            UnreachablePlace::Test
        } else if per_call {
            UnreachablePlace::PerCall
        } else if var.is_input(db) {
            UnreachablePlace::Input
        } else {
            return false;
        };
        let address = member
            .location(db)
            .map(|dv| dv.to_address(db))
            .unwrap_or_default();
        self.errors.push(
            ConfigError::PartlyLocatedUnlocated(PartlyUnlocated::Unreachable {
                var: *var,
                member: names,
                address: compact_str::CompactString::from(address),
                place,
            })
            .to_diagnostic(db, self.scope.file(db)),
        );
        true
    }

    /// E1420: a RETAIN instance holding a variable declared `AT %M*`, which
    /// points at its marker and would silently not be retained with the rest.
    /// An `%I*` or `%Q*` member is not refused: neither area persists anyway.
    fn check_retain_holds_marker(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        var: &VariableDecl<'db>,
    ) {
        if !var.qualifier(db).contains(crate::Qualifier::RETAIN) {
            return;
        }
        let Some(pou) =
            crate::hir_ty::head::instances::pou_of_type(db, var.spec(db).infer(db).normalize(db))
        else {
            return;
        };
        let marker = crate::hir_ty::head::instances::partly_located_members(db, pou)
            .iter()
            .find(|path| {
                path.last()
                    .and_then(|m| m.location(db))
                    .and_then(|dv| dv.area(db))
                    == Some(crate::hir_def::pous::variable::LocationArea::Marker)
            });
        if let Some(path) = marker {
            self.errors.push(
                ConfigError::RetainHoldsPartlyLocated {
                    var: *var,
                    member: path.iter().map(|m| m.name_with_case(db)).collect(),
                }
                .to_diagnostic(db, self.scope.file(db)),
            );
        }
    }

    /// E0904: a RETAIN variable holding a reference, whose address a warm
    /// start would restore after a new build may have moved its target.
    fn check_retained_reference(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        var: &VariableDecl<'db>,
    ) {
        if !var.qualifier(db).contains(crate::Qualifier::RETAIN)
            || var.kind(db) == crate::hir_def::pous::variable::VariableKind::External
        {
            return;
        }
        if let Some(found) = crate::hir_ty::head::instances::retained_reference(
            db,
            var.spec(db).infer(db),
            &mut Vec::new(),
        ) {
            self.errors.push(
                crate::check::errors::e09_reference::ReferenceError::RetainedReference {
                    var: *var,
                    found,
                    instance: None,
                }
                .to_diagnostic(db, self.scope.file(db)),
            );
        }
    }

    /// An input declared `R_EDGE` or `F_EDGE`: only a FUNCTION_BLOCK or a
    /// PROGRAM keeps the value it compares with (E0210), and only a BOOL
    /// changes from FALSE to TRUE (E0321).
    fn check_edge(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        var: &VariableDecl<'db>,
        stateless_pou: Option<&'static str>,
    ) {
        let qualifier = var.qualifier(db);
        let edge = if qualifier.contains(crate::Qualifier::R_EDGE) {
            "R_EDGE"
        } else if qualifier.contains(crate::Qualifier::F_EDGE) {
            "F_EDGE"
        } else {
            return;
        };
        if let Some(pou_kind) = stateless_pou {
            self.errors.push(
                ResolveError::EdgeInStatelessPou {
                    var: *var,
                    pou_kind,
                }
                .to_diagnostic(db, self.scope.file(db)),
            );
        }
        let ty = var.spec(db).infer(db);
        let normalized = ty.normalize(db);
        if !normalized.is_never()
            && normalized
                != Type::Elementary(crate::hir_def::expressions::spec::ElementarySpec::Bool)
        {
            self.errors.push(
                TypeError::EdgeNotBool {
                    spec: var.spec(db),
                    ty,
                    edge,
                }
                .to_diagnostic(db, self.scope.file(db)),
            );
        }
    }

    /// An `ARRAY[*]` takes its bounds from each call: a parameter of a
    /// FUNCTION or a METHOD, or a VAR_IN_OUT of a FUNCTION_BLOCK, which every
    /// call binds (E0509). Anywhere else it would be storage of no size. One
    /// of any type is only what a FUNCTION is given, its VAR_INPUT or its
    /// VAR_IN_OUT: no code can write its elements.
    fn check_conformand(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        var: &VariableDecl<'db>,
        scope_kind: ScopeKind<'db>,
    ) {
        use crate::hir_def::pous::variable::VariableKind;
        let Some(conformand) = var.conformand(db) else {
            return;
        };
        let any_type = conformand.of_type(db).is_none();
        let function = matches!(scope_kind, ScopeKind::Pou(Pou::Function(_)));
        let method = matches!(
            scope_kind,
            ScopeKind::MethodDecl(_) | ScopeKind::MethodProt(_)
        );
        let block = matches!(scope_kind, ScopeKind::Pou(Pou::FunctionBlock(_)));
        let place = match var.kind(db) {
            VariableKind::Input | VariableKind::InOut if any_type && function => return,
            VariableKind::Output if any_type && function => "a VAR_OUTPUT",
            _ if any_type && method => "a parameter of a METHOD",
            VariableKind::InOut if any_type && block => "a VAR_IN_OUT of a FUNCTION_BLOCK",
            VariableKind::Input | VariableKind::Output | VariableKind::InOut
                if function || method =>
            {
                return;
            }
            VariableKind::InOut if block => return,
            VariableKind::Input if block => "a VAR_INPUT of a FUNCTION_BLOCK",
            VariableKind::Output if block => "a VAR_OUTPUT of a FUNCTION_BLOCK",
            VariableKind::Input => "a VAR_INPUT of a PROGRAM",
            VariableKind::Output => "a VAR_OUTPUT of a PROGRAM",
            VariableKind::InOut => "a VAR_IN_OUT of a PROGRAM",
            _ => "a VAR_EXTERNAL",
        };
        self.errors.push(
            ArrayError::ConformandNotAllowed {
                spec: var.spec(db),
                place,
                any_type,
            }
            .to_diagnostic(db, self.scope.file(db)),
        );
    }

    pub(crate) fn check_variables(&mut self, db: &'db dyn WorkspaceDataBase) {
        let variables = match self.scope.variables(db) {
            Some(vars) => vars,
            None => return,
        };

        // RETAIN/NON_RETAIN require instance storage: meaningless on a
        // stateless POU (FUNCTION/METHOD), in ANY of its sections (E0208).
        let scope_kind = get_scope(db, self.scope).kind;
        let stateless_pou = match scope_kind {
            ScopeKind::Pou(Pou::Function(_)) => Some("FUNCTION"),
            ScopeKind::MethodDecl(_) => Some("METHOD"),
            ScopeKind::MethodProt(_) => Some("METHOD prototype"),
            _ => None,
        };

        // `{extern}` legality. The pragma position is shared by every
        // pragma-carrying POU, so the rule that only a FUNCTION or a
        // FUNCTION_BLOCK takes one is enforced here; and an import's
        // interface is copies in, scalar results out, with the import
        // standing in for the body — so VAR_IN_OUT, aggregate outputs and
        // statements are each refused where they are declared. (E1502/E1501.)
        let extern_fn = match scope_kind {
            ScopeKind::Pou(Pou::Function(f)) => {
                if let Some((anchor, pragma)) = f.extern_pragma(db)
                    && pragma.asynchronous
                {
                    self.errors.push(
                        PragmaError::ExternAsync {
                            anchor: *anchor,
                            block: false,
                        }
                        .to_diagnostic(db, self.scope.file(db)),
                    );
                }
                self.check_test_function(db, f);
                f.extern_pragma(db)
                    .map(|(_, pragma)| (f, pragma.names_a_package()))
            }
            ScopeKind::Pou(Pou::FunctionBlock(fb)) => {
                self.check_test_block(db, fb);
                None
            }
            // CLASS/INTERFACE take no pragmas in the grammar — `{extern}`
            // there is a parse error before it can reach this check.
            ScopeKind::Program(p) => {
                self.refuse_extern_on(db, p.extern_pragma(db), "PROGRAM");
                self.refuse_test_on(db, p.test_pragma(db), "PROGRAM");
                None
            }
            ScopeKind::MethodDecl(m) => {
                self.refuse_extern_on(db, m.extern_pragma(db), "METHOD");
                self.refuse_test_on(db, m.test_pragma(db), "METHOD");
                None
            }
            _ => None,
        };
        // `{export}` legality, enforced where `{extern}`'s is. (E1508/E1509.)
        match scope_kind {
            ScopeKind::Pou(Pou::Function(f)) => self.check_export(db, f),
            ScopeKind::Pou(Pou::FunctionBlock(fb)) => {
                self.refuse_export_on(db, fb.export_pragma(db), "FUNCTION_BLOCK");
            }
            ScopeKind::Program(p) => self.refuse_export_on(db, p.export_pragma(db), "PROGRAM"),
            ScopeKind::MethodDecl(m) => self.refuse_export_on(db, m.export_pragma(db), "METHOD"),
            _ => {}
        }
        // An `{extern}` FUNCTION_BLOCK is an async import, which the same
        // rules govern (`async_import`).
        let extern_block = match scope_kind {
            ScopeKind::Pou(Pou::FunctionBlock(fb)) => match fb.extern_pragma(db) {
                Some((_, pragma)) if pragma.asynchronous => Some((fb, pragma.names_a_package())),
                Some((anchor, _)) => {
                    self.errors.push(
                        PragmaError::ExternAsync {
                            anchor: *anchor,
                            block: true,
                        }
                        .to_diagnostic(db, self.scope.file(db)),
                    );
                    None
                }
                None => None,
            },
            _ => None,
        };
        // Whether the POU is an import, and whether from a package's
        // interface.
        let extern_package = extern_fn
            .map(|(_, package)| package)
            .or(extern_block.map(|(_, package)| package));
        // A package's FUNCTION gives a string by writing it into the STRING
        // a call passes for it, its first STRING VAR_IN_OUT: no parameter of
        // the import, whose types are the package's.
        let string_in_out = |var: &crate::hir_def::pous::variable::VariableDecl<'db>| {
            var.kind(db) == crate::hir_def::pous::variable::VariableKind::InOut
                && matches!(
                    var.spec(db).infer(db).normalize(db),
                    Type::Elementary(crate::hir_def::expressions::spec::ElementarySpec::String)
                )
        };
        let package_function = extern_fn
            .filter(|(_, package)| *package)
            .map(|(func, _)| func);
        let host_string = package_function
            .and_then(|func| func.variables(db).iter().copied().find(string_in_out));
        // It gives a list into the arrays a call passes for it, its
        // ARRAY[*] VAR_IN_OUTs of scalars or STRINGs, one per field of an
        // element: no parameters of the import either.
        let list_array = |var: &crate::hir_def::pous::variable::VariableDecl<'db>| {
            var.kind(db) == crate::hir_def::pous::variable::VariableKind::InOut
                && var.conformand(db).is_some_and(|conformand| {
                    conformand.rank(db) == 1
                        && conformand.of_type(db).is_some_and(|of| {
                            let element = of.infer(db);
                            extern_scalar(db, element)
                                || matches!(
                                    element.normalize(db),
                                    Type::Elementary(
                                        crate::hir_def::expressions::spec::ElementarySpec::String
                                    )
                                )
                        })
                })
        };
        let gives_list =
            package_function.is_some_and(|func| func.variables(db).iter().any(list_array));
        // It gives the text of an error, or of a case, into its first STRING
        // VAR_OUTPUT, cut to fit: no field of the import's result either.
        let string_output = |var: &crate::hir_def::pous::variable::VariableDecl<'db>| {
            var.kind(db) == crate::hir_def::pous::variable::VariableKind::Output
                && matches!(
                    var.spec(db).infer(db).normalize(db),
                    Type::Elementary(crate::hir_def::expressions::spec::ElementarySpec::String)
                )
        };
        let host_text = package_function
            .and_then(|func| func.variables(db).iter().copied().find(string_output));
        // A stream read's bytes or handles land in its buffer, a STRING or
        // an array, which the block holds rather than the host returns: its
        // outputs are its built-in's, which E1516 checks.
        let stream_read = extern_block.is_some_and(|(fb, _)| {
            fb.extern_pragma(db).is_some_and(|(_, pragma)| {
                crate::hir_ty::async_import::AsyncKind::of(&pragma.name)
                    == crate::hir_ty::async_import::AsyncKind::StreamRead
            })
        });
        let extern_statements = match (extern_fn, extern_block) {
            (Some((f, _)), _) => Some((f.statements(db).first(), "FUNCTION")),
            (_, Some((fb, _))) => Some((fb.statements(db).first(), "FUNCTION_BLOCK")),
            _ => None,
        };
        if let Some((Some(first), pou_kind)) = extern_statements {
            self.errors.push(
                PragmaError::ExternWithBody {
                    site: first.as_call_site(db),
                    pou_kind,
                }
                .to_diagnostic(db, self.scope.file(db)),
            );
        }
        // An async import's block is its call, nothing more: a METHOD, a
        // base or an INTERFACE would be code the host has not.
        if let Some((fb, _)) = extern_block {
            use crate::check::errors::e15_pragma::ImportMember;
            let members = fb
                .extends(db)
                .iter()
                .map(|base| (base.get_span(db), ImportMember::Extends))
                .chain(
                    fb.implements(db)
                        .iter()
                        .map(|itf| (itf.get_span(db), ImportMember::Implements)),
                )
                .chain(
                    fb.methods(db)
                        .iter()
                        .map(|method| (method.get_name_span(db), ImportMember::Method)),
                )
                .collect::<Vec<_>>();
            for (span, member) in members {
                self.errors.push(
                    PragmaError::ExternBlockMember { span, member }
                        .to_diagnostic(db, self.scope.file(db)),
                );
            }
        }
        // The return type is the import's LAST result, so it answers to the
        // same scalar rule as VAR_OUTPUT. Checking only the sections left the
        // one aggregate an extern can still name — a STRING or STRUCT return —
        // to be caught by an assertion in codegen instead.
        if let Some((f, _)) = extern_fn
            && let Some(ret) = f.return_type(db)
            && !extern_scalar(db, ret.infer(db))
        {
            self.errors.push(
                PragmaError::ExternNonScalarReturn { func: f, ret: *ret }
                    .to_diagnostic(db, self.scope.file(db)),
            );
        }

        // Inside a FUNCTION or a value-returning METHOD the callable's own
        // name is the return value, so a variable declared with it (in any
        // case) is a second declaration: the body binds to the local, at the
        // local's type, while the signature still promises the return type's
        // — which is invalid wasm at exit 0, not a subtle bug.
        let return_value_name = match scope_kind {
            ScopeKind::Pou(Pou::Function(f)) => f
                .return_type(db)
                .is_some()
                .then(|| (f.get_name_ident(db), "FUNCTION")),
            ScopeKind::MethodDecl(m) => m
                .return_type(db)
                .is_some()
                .then(|| (m.get_name_ident(db), "METHOD")),
            _ => None,
        };

        let mut seen = FxHashMap::default();
        let mut first_variadic: Option<VariableDecl<'db>> = None;
        let since = self.errors.len();
        // A `{test}` E1503 refuses is no test, whose parameters are not
        // checked: that one report says what is wrong.
        let in_test = matches!(
            scope_kind,
            ScopeKind::Pou(pou) if crate::hir_ty::test_pous::is_test(db, pou)
        );

        for var in variables {
            if !self.check_unreachable_partly(db, var) {
                self.check_retain_holds_marker(db, var);
            }
            // E0208 already refuses RETAIN where nothing is retained.
            if stateless_pou.is_none() {
                self.check_retained_reference(db, var);
            }
            if let Some(pou_kind) = stateless_pou
                && var
                    .qualifier(db)
                    .intersects(crate::Qualifier::RETAIN | crate::Qualifier::NON_RETAIN)
            {
                self.errors.push(
                    ResolveError::RetainInStatelessPou {
                        var: *var,
                        pou_kind,
                    }
                    .to_diagnostic(db, self.scope.file(db)),
                );
            }
            self.check_edge(db, var, stateless_pou);
            self.check_conformand(db, var, scope_kind);
            self.check_in_out_binding(
                db,
                var,
                matches!(scope_kind, ScopeKind::Pou(Pou::FunctionBlock(_))),
            );
            // A test block's VAR_OUTPUTs are its instance's, DONE among them.
            let test_parameter = match scope_kind {
                ScopeKind::Pou(Pou::Function(_)) if in_test => {
                    (var.is_input(db) || var.is_output(db) || var.is_in_out(db))
                        .then_some("FUNCTION")
                }
                ScopeKind::Pou(Pou::FunctionBlock(_)) if in_test => {
                    (var.is_input(db) || var.is_in_out(db)).then_some("FUNCTION_BLOCK")
                }
                _ => None,
            };
            if let Some(pou_kind) = test_parameter {
                self.errors.push(
                    PragmaError::TestWithParameter {
                        var: *var,
                        pou_kind,
                    }
                    .to_diagnostic(db, self.scope.file(db)),
                );
            }
            // An instance changes when it runs: its body and its methods
            // write its variables. Declared CONSTANT, it changed anyway. Its
            // VAR_EXTERNAL is the global's, refused where that is declared.
            if var.qualifier(db).contains(crate::Qualifier::CONSTANT)
                && var.kind(db) != crate::hir_def::pous::variable::VariableKind::External
                && let block @ (Type::FunctionBlock(_) | Type::Class(_)) =
                    innermost_element(db, var.spec(db)).infer(db).normalize(db)
            {
                self.errors.push(
                    crate::check::errors::e04_init::InitError::ConstantInstance {
                        var: *var,
                        block: block.type_name(db),
                        many: matches!(
                            through_aliases(db, var.spec(db)).kind(db),
                            SpecKind::Array(_)
                        ),
                    }
                    .to_diagnostic(db, self.scope.file(db)),
                );
            }
            // A VAR_EXTERNAL aliases its VAR_GLOBAL's storage by NAME, so
            // the two declarations must agree about the TYPE, any type
            // (E0207). Cycle-safe here where a named global type resolves
            // freely; inside signature inference the same resolution
            // re-enters `infer_signature`. Absence is E0206, the signature's,
            // and an `ARRAY[*]` one is E0509. A library's has no global to
            // agree with (E1008).
            if var.kind(db) == crate::hir_def::pous::variable::VariableKind::External
                && var.conformand(db).is_none()
                && !crate::hir_ty::library::is_library_code(db, self.scope.file(db))
                && let Some(global) =
                    crate::hir_ty::index_graphs::external_var_lookup(db, var.get_name_ident(db))
                && !Type::resolve_spec(db, var.spec(db)).is_never()
                && !Type::resolve_spec(db, global.spec(db)).is_never()
                && !same_declared_type(db, var.spec(db), global.spec(db))
            {
                self.errors.push(
                    ResolveError::ExternalVarTypeMismatch {
                        var: *var,
                        global_var: global,
                    }
                    .to_diagnostic(db, self.scope.file(db)),
                );
            }
            // A VAR_GLOBAL or a PROGRAM's VAR with an `AT` clause is storage
            // in one of the three I/O bands. Any other POU's variables are
            // fields of each of its instances, so a single address cannot be
            // theirs. Same answer for an address with no area letter (`%Z0`),
            // no width letter (`%I0`) or none at all (`%I*`, which needs the
            // binding VAR_CONFIG supplies): nothing maps them (E1417).
            if let Some(dv) = var.location(db)
                && !self.check_partly_located(db, var, dv)
            {
                let address = compact_str::CompactString::from(dv.to_address(db));
                // A library names no address: it is code for any machine.
                let in_library = crate::hir_ty::library::is_library_code(db, self.scope.file(db));
                let banded = dv.area(db).filter(|_| {
                    !in_library
                        && ((var.kind(db) == crate::hir_def::pous::variable::VariableKind::Global
                            && crate::hir_ty::infer::normalize::names_a_band(db, dv))
                            || var.is_program_located(db))
                });
                match banded {
                    // `%I` is copied in before every scan and `%Q` read back
                    // after it, so neither can ALSO be restored from the
                    // retain band at startup. `%M` is the area that may.
                    Some(area)
                        if area != crate::hir_def::pous::variable::LocationArea::Marker
                            && var.qualifier(db).contains(crate::Qualifier::RETAIN) =>
                    {
                        self.errors.push(
                            ConfigError::RetainOnIoLocation { var: *var, address }
                                .to_diagnostic(db, self.scope.file(db)),
                        );
                    }
                    Some(_) => {
                        // An address is one channel. Two declarations bound
                        // to it each get storage of their own, so a write
                        // through one is invisible through the other and a
                        // host binding by address finds it twice. They may be
                        // a VAR_GLOBAL and a PROGRAM's VAR, in two files: the
                        // first in file order reports once for all of them,
                        // and points at each of the others.
                        let position = |v: &crate::hir_def::pous::variable::VariableDecl<'db>| {
                            (
                                v.get_scope_id(db).file(db).url(db).to_string(),
                                v.get_name_span(db).start_byte,
                            )
                        };
                        let mut others: Vec<_> =
                            crate::hir_def::pous::variable::LocatedAddress::of(db, dv)
                                .map(|a| {
                                    crate::hir_ty::index_graphs::located_declarations_at(db, &a)
                                })
                                .unwrap_or_default()
                                .into_iter()
                                .filter(|other| other != var)
                                .collect();
                        others.sort_by_key(|other| position(other));
                        if !others.is_empty()
                            && others.iter().all(|other| position(other) > position(var))
                        {
                            self.errors.push(
                                ConfigError::DuplicateLocation {
                                    var: *var,
                                    others,
                                    address: address.clone(),
                                }
                                .to_diagnostic(db, self.scope.file(db)),
                            );
                        }
                        // `__init` would write it, and the host's copy-in
                        // before the first scan overwrites it unread.
                        if let Some(init) = var.init(db)
                            && dv.area(db)
                                == Some(crate::hir_def::pous::variable::LocationArea::Input)
                        {
                            self.errors.push(
                                ConfigError::WriteToInputLocation {
                                    site: init.as_call_site(db),
                                    address: address.clone(),
                                    via: crate::check::errors::e14_config::InputWriteRoute::Initializer,
                                }
                                .to_diagnostic(db, self.scope.file(db)),
                            );
                        }
                        // One value as wide as the address: an elementary
                        // type of that width, reached through any alias. An
                        // enum, a subrange, an aggregate or a STRING has no
                        // such width and is refused rather than guessed at.
                        let declared = Type::resolve_spec(db, var.spec(db));
                        let declared_bits = if declared.as_subrange(db).is_some() {
                            None
                        } else {
                            located_width(declared.normalize(db))
                        };
                        let address_bits = dv
                            .size_letter(db)
                            .and_then(crate::hir_ty::infer::normalize::access_size)
                            .map(|(_, bits)| bits);
                        let type_refused = !declared.is_never()
                            && address_bits.is_some()
                            && declared_bits != address_bits;
                        if type_refused && let Some(address_bits) = address_bits {
                            self.errors.push(
                                ConfigError::LocationWidthMismatch {
                                    var: *var,
                                    address,
                                    address_bits,
                                    declared_bits,
                                    declared,
                                }
                                .to_diagnostic(db, self.scope.file(db)),
                            );
                        }
                        // Located inside a wider address the workspace
                        // mentions, the variable is that address's bits and
                        // has no storage of its own (E1423), so persistence
                        // and a startup value are the owner's to declare.
                        if let Some(located) =
                            crate::hir_def::pous::variable::LocatedAddress::of(db, dv)
                            && let Some(view) =
                                crate::hir_ty::index_graphs::located_view(db, &located)
                        {
                            use crate::check::errors::e14_config::{
                                OwnerDeclaration, WiderAddressUse,
                            };
                            // Where the RETAIN or the value can go instead.
                            let owner = if crate::hir_ty::index_graphs::located_declaration(
                                db,
                                &view.owner,
                            )
                            .is_some()
                            {
                                OwnerDeclaration::Declared
                            } else if crate::hir_ty::index_graphs::config_located(db)
                                .any(|a| *a == view.owner)
                            {
                                OwnerDeclaration::Configured
                            } else {
                                OwnerDeclaration::Bare
                            };
                            let mut refuse = |usage| {
                                self.errors.push(
                                    ConfigError::PartOfWiderAddress {
                                        site: dv.as_call_site(db),
                                        address: located.text.clone(),
                                        owner: view.owner.text.clone(),
                                        owner_decl:
                                            crate::hir_ty::index_graphs::located_declaration(
                                                db,
                                                &view.owner,
                                            ),
                                        owner_mention: crate::hir_ty::index_graphs::located_mention(
                                            db,
                                            &view.owner,
                                        ),
                                        usage,
                                    }
                                    .to_diagnostic(db, self.scope.file(db)),
                                )
                            };
                            // Only `%M` gets here RETAIN: E1420 took `%I`/`%Q`.
                            if var.qualifier(db).contains(crate::Qualifier::RETAIN) {
                                refuse(WiderAddressUse::Retain(owner));
                            }
                            // The owner's range restores the part or not,
                            // whatever the part says.
                            if var.qualifier(db).contains(crate::Qualifier::NON_RETAIN) {
                                refuse(WiderAddressUse::NonRetain);
                            }
                            // On an input E1419 below says it.
                            if var.init(db).is_some()
                                && located.area
                                    != crate::hir_def::pous::variable::LocationArea::Input
                            {
                                refuse(WiderAddressUse::Initializer(owner));
                            }
                        }
                        // Sharing bytes with addresses none of which holds
                        // them all, the variable is stored with them: they
                        // persist together or not at all (E1434), and no
                        // initial value of one would leave the others whole
                        // (E1435).
                        if let Some(located) =
                            crate::hir_def::pous::variable::LocatedAddress::of(db, dv)
                            && let Some(cell) =
                                crate::hir_ty::index_graphs::located_cell(db, &located)
                        {
                            use crate::hir_ty::index_graphs::{
                                located_declaration, located_declarations_at, located_group,
                                located_holder, located_mention, located_neighbor,
                            };
                            // Only `%M` can be RETAIN: E1420 took `%I`/`%Q`.
                            let retained = cell.retain
                                && located.area
                                    == crate::hir_def::pous::variable::LocationArea::Marker
                                && !var.qualifier(db).contains(crate::Qualifier::RETAIN);
                            if retained
                                && let Some(retained) =
                                    located_group(db, &located).find_map(|other| {
                                        located_declarations_at(db, other).into_iter().find(|v| {
                                            v.qualifier(db).contains(crate::Qualifier::RETAIN)
                                        })
                                    })
                            {
                                self.errors.push(
                                    ConfigError::SharedBytesRetain {
                                        site: dv.as_call_site(db),
                                        name: compact_str::CompactString::from(
                                            var.name_with_case(db).text(db).as_str(),
                                        ),
                                        retained,
                                        configured: false,
                                    }
                                    .to_diagnostic(db, self.scope.file(db)),
                                );
                            }
                            // Its own initial value, or the one its type starts
                            // every value at, and the type it renames. A type
                            // E1422 refused says nothing more here. On an input
                            // E1419 below says it.
                            let ty = var.spec(db).infer(db);
                            let from_type = (var.init(db).is_none()
                                && !crate::hir_ty::head::instances::type_default_inits(db, ty)
                                    .is_empty())
                            .then(|| {
                                (
                                    compact_str::CompactString::from(ty.type_name(db)),
                                    compact_str::CompactString::from(
                                        ty.normalize(db).type_name(db),
                                    ),
                                )
                            });
                            if !type_refused
                                && (var.init(db).is_some() || from_type.is_some())
                                && located.area
                                    != crate::hir_def::pous::variable::LocationArea::Input
                                && let Some(other) = located_neighbor(db, &located)
                            {
                                self.errors.push(
                                    ConfigError::SharedBytesInitializer {
                                        site: dv.as_call_site(db),
                                        address: located.text.clone(),
                                        other: other.text.clone(),
                                        other_decl: located_declaration(db, other),
                                        other_mention: located_mention(db, other),
                                        holder: located_holder(db, &located),
                                        from_type,
                                    }
                                    .to_diagnostic(db, self.scope.file(db)),
                                );
                            }
                        }
                    }
                    None => {
                        use crate::check::errors::e14_config::UnlocatableAddress;
                        // A well-formed address in a POU is the POU's fault;
                        // anything else is the address's.
                        let why = if in_library && !dv.partly(db) {
                            UnlocatableAddress::InLibrary
                        } else if dv.partly(db) && !dv.is_area_only(db) {
                            UnlocatableAddress::NotAreaOnly
                        } else if dv.partly(db) {
                            UnlocatableAddress::Incomplete
                        } else if crate::hir_ty::infer::normalize::names_a_band(db, dv) {
                            UnlocatableAddress::InPou
                        } else {
                            UnlocatableAddress::Malformed
                        };
                        self.errors.push(
                            ConfigError::DirectVariableUnsupported {
                                site: dv.as_call_site(db),
                                address,
                                why,
                            }
                            .to_diagnostic(db, self.scope.file(db)),
                        )
                    }
                }
            }
            // The host writes an async call's result into its instance when
            // it finishes, at a later scan: an instance in a call's frame is
            // gone by then (E1515). A VAR_IN_OUT is the caller's instance and
            // a VAR_EXTERNAL a global's: neither is in the frame.
            let frame = match (stateless_pou, var.kind(db)) {
                (
                    _,
                    crate::hir_def::pous::variable::VariableKind::InOut
                    | crate::hir_def::pous::variable::VariableKind::External,
                ) => None,
                (Some("METHOD prototype"), _) => None,
                (Some(pou), _) => Some(pou),
                (None, crate::hir_def::pous::variable::VariableKind::Temp) => Some("VAR_TEMP"),
                _ => None,
            };
            if let Some(frame) = frame
                && crate::hir_ty::async_import::holds_async_import(db, var.spec(db).infer(db))
            {
                let frame = match frame {
                    "VAR_TEMP" => "VAR_TEMP",
                    "FUNCTION" => "a FUNCTION's frame",
                    _ => "a METHOD's frame",
                };
                self.errors.push(
                    PragmaError::AsyncImportInFrame { var: *var, frame }
                        .to_diagnostic(db, self.scope.file(db)),
                );
            }
            // A transient value is one a variable keeps between scans until
            // the next start (E1518): a FUNCTION's or a METHOD's variable is
            // gone when the call returns, a VAR_TEMP starts over at each
            // call, a VAR_IN_OUT and a VAR_EXTERNAL name a variable declared
            // elsewhere, the one to mark, and a constant keeps the build's
            // value. A TYPE marked `{transient}` is no fault there: its
            // values are transient wherever they are.
            if var.qualifier(db).contains(crate::Qualifier::TRANSIENT) {
                use crate::check::errors::e15_pragma::TransientPlace;
                use crate::hir_def::pous::variable::VariableKind;
                let place = match (var.kind(db), stateless_pou) {
                    (VariableKind::InOut, _) => Some(TransientPlace::InOut),
                    (VariableKind::External, _) => Some(TransientPlace::External),
                    _ if var.qualifier(db).contains(crate::Qualifier::CONSTANT) => {
                        Some(TransientPlace::Constant)
                    }
                    (_, Some("FUNCTION")) => Some(TransientPlace::Function),
                    (_, Some(_)) => Some(TransientPlace::Method),
                    (VariableKind::Temp, None) => Some(TransientPlace::Temp),
                    _ => None,
                };
                if let Some(place) = place {
                    self.errors.push(
                        PragmaError::CannotBeTransient { var: *var, place }
                            .to_diagnostic(db, self.scope.file(db)),
                    );
                }
            }
            if let Some(package) = extern_package {
                use crate::hir_def::pous::variable::VariableKind;
                // A package's function keeps the types its WIT gives it,
                // which the module's core ABI matches: a REF_TO is the
                // address where a record comes back, and a STRUCT or an
                // ARRAY, which would go as an address into rk's own layout,
                // matches none. A plain module's import is typed in WIT from
                // its declaration, which has no address. Either returns a
                // record of its VAR_OUTPUTs and its return value.
                let forbidden = match var.kind(db) {
                    VariableKind::InOut if package_function.is_some() && list_array(var) => None,
                    VariableKind::InOut
                        if package_function.is_some() && var.conformand(db).is_some() =>
                    {
                        Some(ExternForbiddenKind::ListElement)
                    }
                    VariableKind::InOut if host_string == Some(*var) && gives_list => {
                        Some(ExternForbiddenKind::StringBesideList)
                    }
                    VariableKind::InOut if host_string == Some(*var) => None,
                    VariableKind::InOut if host_string.is_some() && string_in_out(var) => {
                        Some(ExternForbiddenKind::SecondString)
                    }
                    VariableKind::InOut => Some(ExternForbiddenKind::InOut),
                    VariableKind::Input if var.conformand(db).is_some() => {
                        Some(ExternForbiddenKind::Conformand)
                    }
                    VariableKind::Input if var.variadic(db) => Some(ExternForbiddenKind::Variadic),
                    VariableKind::Input => match var.spec(db).infer(db).normalize(db) {
                        Type::Elementary(_) | Type::Enum(_) | Type::SubRange(_) => None,
                        Type::Never => None,
                        Type::RefTo(_) if package => None,
                        Type::RefTo(_) => Some(ExternForbiddenKind::Reference),
                        _ if package => Some(ExternForbiddenKind::PackageAggregateInput),
                        _ => Some(ExternForbiddenKind::AggregateInput),
                    },
                    // E1516 checks every output of a stream read.
                    VariableKind::Output if stream_read => None,
                    VariableKind::Output
                        if host_text == Some(*var) && (host_string.is_some() || gives_list) =>
                    {
                        Some(ExternForbiddenKind::TextBeside)
                    }
                    VariableKind::Output if host_text == Some(*var) => None,
                    VariableKind::Output if host_text.is_some() && string_output(var) => {
                        Some(ExternForbiddenKind::TextBeside)
                    }
                    VariableKind::Output if !extern_scalar(db, var.spec(db).infer(db)) => {
                        Some(ExternForbiddenKind::AggregateOutput)
                    }
                    _ => None,
                };
                if let Some(kind) = forbidden {
                    self.errors.push(
                        PragmaError::ExternForbiddenSection { var: *var, kind }
                            .to_diagnostic(db, self.scope.file(db)),
                    );
                }
            }
            // Folded: `Count` and `count` are one identifier, so declaring
            // both is declaring the same variable twice.
            if let Some((ret_name, pou_kind)) = return_value_name
                && var.get_name_ident(db) == ret_name
            {
                self.errors.push(
                    DuplicateError::VariableIsReturnValue {
                        var: *var,
                        pou_kind,
                    }
                    .to_diagnostic(db, self.scope.file(db)),
                );
            }
            match seen.get(&var.get_name_ident(db)) {
                Some(prev) => {
                    self.errors.push(
                        DuplicateError::Variable {
                            var1: *var,
                            var2: *prev,
                        }
                        .to_diagnostic(db, self.scope.file(db)),
                    );
                }
                None => {
                    seen.insert(var.get_name_ident(db), *var);
                }
            }

            // A name list's type is reported for its first name.
            let reported = self.errors.len();
            self.check_spec(db, var.spec(db));
            crate::hir_ty::head::drop_repeated(&mut self.errors, since, reported);

            let var_type = var.spec(db).infer(db);

            if var.variadic(db) {
                if !var_type.is_never() && !var_type.can_be_variadic(db) {
                    self.errors.push(
                        CallError::NonVariadicTypeForVariable {
                            var: *var,
                            typ: var_type,
                        }
                        .to_diagnostic(db, self.scope.file(db)),
                    );
                }

                if let Some(first) = first_variadic {
                    self.errors.push(
                        CallError::MultipleVariadicVariables {
                            first,
                            second: *var,
                        }
                        .to_diagnostic(db, self.scope.file(db)),
                    );
                } else {
                    first_variadic = Some(*var);
                }
            }

            if let Some(init_expr) = var.init(db) {
                self.init_expr_result.resolve_init_expr(
                    db,
                    init_expr,
                    &mut self.body_infer_result,
                    var_type,
                );

                // Check string literal length for sized string specs
                self.check_string_init(db, var.spec(db), init_expr);

                // A FUNCTION's or METHOD's input keeps nothing between calls:
                // its default is what the caller passes, a constant. An
                // aggregate there could never apply (E0407).
                if stateless_pou.is_some()
                    && var.is_input(db)
                    && crate::hir_ty::resolver::func_call::input_default(db, *var).is_none()
                {
                    self.errors.push(
                        InitError::AggregateInputDefault {
                            var: *var,
                            init: init_expr,
                        }
                        .to_diagnostic(db, self.scope.file(db)),
                    );
                }
            }
        }

        // A variadic parameter takes the arguments left in the call, so no
        // input follows it.
        if let Some(variadic_var) = first_variadic {
            for var in variables.iter().skip_while(|var| **var != variadic_var) {
                if var.is_input(db) && !var.variadic(db) {
                    self.errors.push(
                        CallError::InputAfterVariadic {
                            variadic_var,
                            other_var: *var,
                        }
                        .to_diagnostic(db, self.scope.file(db)),
                    );
                }
            }
        }
    }

    /// Each STRING literal of an initializer against the capacity of the
    /// slot it fills (E0314): the declaration's own, an element's within
    /// `[...]`, a member's within `(...)`, wherever the declaration sits. The
    /// codegen truncates an over-long one with nothing said, and only a
    /// variable's own bare literal was measured.
    pub(crate) fn check_string_init(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        spec: Spec<'db>,
        init: InitExpr<'db>,
    ) {
        match init.kind(db) {
            InitExprKind::ConstantExpr(expr) => {
                if let Some(err) = string_literal_overflow(db, innermost_element(db, spec), expr) {
                    self.errors.push(
                        TypeError::InferLiteralError {
                            expr,
                            source: None,
                            target: Type::Elementary(
                                crate::hir_def::expressions::spec::ElementarySpec::String,
                            ),
                            err,
                        }
                        .to_diagnostic(db, self.scope.file(db)),
                    );
                }
            }
            InitExprKind::ArrayInit { values }
            | InitExprKind::ArrayIndexedElement { values, .. } => {
                for value in values {
                    self.check_string_init(db, spec, value);
                }
            }
            InitExprKind::ElementAt { value, .. } => self.check_string_init(db, spec, *value),
            InitExprKind::StructInit { values } => {
                let holder = innermost_element(db, spec);
                // A value without a name is the next free field's.
                let positional = match through_aliases(db, holder).kind(db) {
                    SpecKind::Struct(strukt) => {
                        crate::hir_ty::head::init_inference::positional_fields(db, *strukt, &values)
                    }
                    _ => rustc_hash::FxHashMap::default(),
                };
                for value in values {
                    if let InitExprKind::StructElement { name, value } = value.kind(db) {
                        if let Some(member) = member_spec(db, holder, name.ident(db)) {
                            self.check_string_init(db, member, *value);
                        }
                    } else if let Some(Some(field)) = positional.get(&value) {
                        self.check_string_init(db, field.spec(db), value);
                    }
                }
            }
            InitExprKind::StructElement { .. } => {}
        }
    }
}

impl<'db> InitInference<'db> {
    /// A FUNCTION's or METHOD's variables take their values at each call, in
    /// the order they are declared: an initializer that reads one declared
    /// at or after it read 0 (E0406). An input, an in-out and an external
    /// hold their values before the first initializer runs, a CONSTANT's
    /// value is put in its place, and a `REF()` takes an address, not a
    /// value. A `^` on a reference set to `REF(x)` reads x.
    pub(crate) fn check_initialization_order(&mut self, db: &'db dyn WorkspaceDataBase) {
        use crate::hir_def::pous::variable::VariableKind;
        let variables: &[VariableDecl<'db>] = match get_scope(db, self.scope).kind {
            ScopeKind::Pou(Pou::Function(f)) => f.variables(db),
            ScopeKind::MethodDecl(m) => m.variables(db),
            _ => return,
        };
        let starts_at_entry = |var: &VariableDecl<'db>| {
            !matches!(
                var.kind(db),
                VariableKind::Input | VariableKind::InOut | VariableKind::External
            )
        };
        let position: FxHashMap<VariableDecl<'db>, usize> = variables
            .iter()
            .enumerate()
            .map(|(index, var)| (*var, index))
            .collect();
        let contains = |outer: auto_lsp::tree_sitter::Range,
                        inner: auto_lsp::tree_sitter::Range| {
            outer.start_byte <= inner.start_byte && inner.end_byte <= outer.end_byte
        };
        let references: Vec<auto_lsp::tree_sitter::Range> = self
            .body_infer_result
            .type_of_expr
            .keys()
            .filter(|expr| {
                matches!(
                    expr.expr(db),
                    ExprKind::PrimaryExpr(PrimaryExpr::RefValue {
                        value: crate::hir_def::expressions::expression::RefValue::Address(_)
                    })
                )
            })
            .map(|expr| expr.get_span(db))
            .collect();
        let mut reads: Vec<_> = self
            .body_infer_result
            .variable_of_path_expr
            .iter()
            .map(|(path, source)| (*path, *source, None))
            .collect();
        // `q := p^` with `p := REF(c)` reads c, through p.
        reads.extend(
            self.body_infer_result
                .type_of_path_expr
                .keys()
                .filter_map(|path| {
                    let PathExprKind::Deref(deref) = path.expr(db) else {
                        return None;
                    };
                    let reference = *self
                        .body_infer_result
                        .variable_of_path_expr
                        .get(&deref.path)?;
                    let pointee = referenced_root(db, &self.body_infer_result, reference)?;
                    Some((*path, pointee, Some(reference)))
                }),
        );
        reads.sort_by_key(|(path, _, _)| path.get_span(db).start_byte);

        let mut reported = rustc_hash::FxHashSet::default();
        for (path, source, through) in reads {
            let Some(&from) = position.get(&source) else {
                continue;
            };
            if !starts_at_entry(&source)
                || source.qualifier(db).contains(crate::Qualifier::CONSTANT)
            {
                continue;
            }
            let span = path.get_span(db);
            if references
                .iter()
                .any(|reference| contains(*reference, span))
            {
                continue;
            }
            let Some((index, var)) = variables.iter().enumerate().find(|(_, var)| {
                starts_at_entry(var)
                    && var
                        .init(db)
                        .is_some_and(|init| contains(init.get_span(db), span))
            }) else {
                continue;
            };
            // A reference read before its own value is reported as itself.
            let reference_ready = through
                .and_then(|reference| position.get(&reference))
                .is_none_or(|at| *at < index);
            if from >= index && reference_ready && reported.insert((*var, source)) {
                self.errors.push(
                    crate::check::errors::e04_init::InitError::ReadBeforeInitialized {
                        read: crate::CallSite::from_scoped(db, &path),
                        var: *var,
                        source,
                        through,
                    }
                    .to_diagnostic(db, self.scope.file(db)),
                );
            }
        }
    }
}

/// The variable a reference's initializer `REF(x...)` points into: x.
fn referenced_root<'db>(
    db: &'db dyn WorkspaceDataBase,
    result: &crate::hir_ty::body::BodyInferenceResult<'db>,
    reference: VariableDecl<'db>,
) -> Option<VariableDecl<'db>> {
    let InitExprKind::ConstantExpr(init) = reference.init(db)?.kind(db) else {
        return None;
    };
    let ExprKind::PrimaryExpr(PrimaryExpr::RefValue {
        value: crate::hir_def::expressions::expression::RefValue::Address(address),
    }) = init.expr(db)
    else {
        return None;
    };
    let root = address.expr(db)?.flatten(db).first()?.get_expr(db);
    result.variable_of_path_expr.get(&root).copied()
}

/// `spec` through the names it goes by: a named type is its data type's own
/// spec.
fn through_aliases<'db>(db: &'db dyn WorkspaceDataBase, mut spec: Spec<'db>) -> Spec<'db> {
    // A cyclic alias is refused elsewhere; stop regardless.
    for _ in 0..16 {
        match (spec.kind(db), spec.infer(db)) {
            (SpecKind::Target(_), Type::DataType(dt)) => spec = dt.spec(db),
            _ => break,
        }
    }
    spec
}

/// What an ARRAY spec holds past all its dimensions, as written: an
/// element's alias stays, for the message to name.
pub(crate) fn innermost_element<'db>(
    db: &'db dyn WorkspaceDataBase,
    mut spec: Spec<'db>,
) -> Spec<'db> {
    for _ in 0..16 {
        match through_aliases(db, spec).kind(db) {
            SpecKind::Array(array) => spec = array.of_type(db),
            SpecKind::ArrayConformand(conformand) => match conformand.of_type(db) {
                Some(of_type) => spec = of_type,
                None => break,
            },
            _ => break,
        }
    }
    spec
}

/// The spec of member `name` of what `holder` declares: a STRUCT's field,
/// or a variable of the FUNCTION_BLOCK or CLASS an instance initializer
/// fills.
fn member_spec<'db>(
    db: &'db dyn WorkspaceDataBase,
    holder: Spec<'db>,
    name: crate::hir_def::interned::identifier::Ident,
) -> Option<Spec<'db>> {
    use crate::hir_ty::resolver::walk::FieldLookup;
    if let SpecKind::Struct(strukt) = through_aliases(db, holder).kind(db) {
        return strukt
            .elements(db)
            .iter()
            .find(|field| field.name(db) == name)
            .map(|field| field.spec(db));
    }
    match holder.infer(db).normalize(db).resolve_field(db, &name) {
        FieldLookup::Variable(var) => Some(var.spec(db)),
        FieldLookup::StructElement(field) => Some(field.spec(db)),
        _ => None,
    }
}

/// E0314's error for a STRING literal longer than a `spec` slot holds.
/// `None` for a slot that is no STRING, or for anything but a literal: a
/// runtime string is cut by the copy, which cannot be seen from here.
pub(crate) fn string_literal_overflow<'db>(
    db: &'db dyn WorkspaceDataBase,
    spec: Spec<'db>,
    literal: crate::hir_def::expressions::expression::Expr<'db>,
) -> Option<InferLiteralError> {
    let capacity = string_capacity(db, spec)?;
    let ExprKind::PrimaryExpr(PrimaryExpr::Literal(
        Elementary::String(text) | Elementary::InferString(text),
    )) = literal.expr(db)
    else {
        return None;
    };
    let bytes = text.as_single_string(db).ok()?;
    (bytes.len() as u64 > u64::from(capacity)).then(|| InferLiteralError::Invalid_STRING_Length {
        max: capacity.into(),
        got: bytes.len(),
        alias: string_alias(db, spec),
    })
}

/// The named type a STRING variable takes its capacity from (`s : Alias5`),
/// as written.
pub(crate) fn string_alias<'db>(db: &'db dyn WorkspaceDataBase, spec: Spec<'db>) -> Option<String> {
    match (spec.kind(db), spec.infer(db)) {
        (crate::hir_def::expressions::spec::SpecKind::Target(_), Type::DataType(dt)) => {
            Some(dt.name_with_case(db).text(db).to_string())
        }
        _ => None,
    }
}

impl<'db> InitInference<'db> {
    /// Push E1503 when `pragma` is present: `{test}` on a POU the runner
    /// cannot call, neither a FUNCTION that is no import, a `()` entry, nor a
    /// FUNCTION_BLOCK it can make an instance of.
    fn refuse_test_on(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        pragma: Option<&'db crate::hir_def::interned::identifier::SpanIdent<'db>>,
        pou_kind: &'static str,
    ) {
        if let Some(anchor) = pragma {
            self.errors.push(
                PragmaError::TestOutsideFunction {
                    anchor: *anchor,
                    pou_kind,
                }
                .to_diagnostic(db, self.scope.file(db)),
            );
        }
    }

    /// A `{test}` FUNCTION is one the runner calls: an `{extern}` one is an
    /// import, whose body is the host's (E1503). It is run by its name, so it
    /// is the only FUNCTION of its name: one with overloads is refused
    /// (E1519), listing them.
    fn check_test_function(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        func: crate::hir_def::pous::function::Function<'db>,
    ) {
        let Some(anchor) = func.test_pragma(db) else {
            return;
        };
        if let Some(pou_kind) = crate::hir_ty::test_pous::refused_function(db, func) {
            self.refuse_test_on(db, Some(anchor), pou_kind);
            return;
        }
        let overloads = crate::hir_ty::test_pous::test_overloads(db, func);
        if !overloads.is_empty() {
            self.errors.push(
                PragmaError::TestOverloaded {
                    anchor: *anchor,
                    func,
                    overloads,
                }
                .to_diagnostic(db, self.scope.file(db)),
            );
        }
    }

    /// A `{test}` FUNCTION_BLOCK runs cycle by cycle on an instance the
    /// runner makes, until a cycle leaves its DONE TRUE: an ABSTRACT or
    /// `{extern}` block has no instance to make (E1503), and the block
    /// declares its DONE (E1517).
    fn check_test_block(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        fb: crate::hir_def::pous::function_block::FunctionBlock<'db>,
    ) {
        let Some(anchor) = fb.test_pragma(db) else {
            return;
        };
        if let Some(pou_kind) = crate::hir_ty::test_pous::refused_block(db, fb) {
            self.refuse_test_on(db, Some(anchor), pou_kind);
            return;
        }
        if crate::hir_ty::async_import::done_output(db, fb).is_none() {
            let found = fb
                .variables(db)
                .iter()
                .copied()
                .find(|var| crate::hir_ty::async_import::named_done(db, *var));
            self.errors.push(
                PragmaError::TestDone { block: fb, found }.to_diagnostic(db, self.scope.file(db)),
            );
        }
    }

    /// Push E1508 when `pragma` is present: `{export}` on a POU kind the
    /// host could not call. A PROGRAM is exported for the schedule already;
    /// the others need an instance.
    fn refuse_export_on(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        pragma: Option<&'db crate::hir_def::interned::identifier::SpanIdent<'db>>,
        pou_kind: &'static str,
    ) {
        if let Some(anchor) = pragma {
            self.errors.push(
                PragmaError::ExportOutsideFunction {
                    anchor: *anchor,
                    pou_kind,
                }
                .to_diagnostic(db, self.scope.file(db)),
            );
        }
    }

    /// Push E1509 when an `{export}` FUNCTION has no single export to give:
    /// it is an import, a test, or one declaration the lowering turns into
    /// several functions, or its name is one the module exports itself. The
    /// first reason that applies is the one reported. A test is exported too,
    /// so it may not take such a name either; a `{test}` E1503 refuses is no
    /// test.
    fn check_export(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        func: crate::hir_def::pous::function::Function<'db>,
    ) {
        // Exported under its bare name: top level, and not overloaded.
        let reserved = crate::hir_def::pous::pragma::MODULE_EXPORTS
            .contains(&func.name(db).text(db).as_str())
            && crate::hir_ty::resolver::name::enclosing_namespace_path(db, func.scope_id(db))
                .is_none()
            && crate::hir_ty::resolver::name::overload_discriminant(db, func).is_none();
        let Some(anchor) = func.export_pragma(db) else {
            if reserved
                && crate::hir_ty::test_pous::is_test(db, Pou::Function(func))
                && let Some(anchor) = func.test_pragma(db)
            {
                self.errors.push(
                    PragmaError::ExportForbidden {
                        anchor: *anchor,
                        func,
                        kind: ExportForbiddenKind::Reserved,
                    }
                    .to_diagnostic(db, self.scope.file(db)),
                );
            }
            return;
        };
        let kind = if func.extern_pragma(db).is_some() {
            ExportForbiddenKind::Extern
        } else if func.is_test(db) {
            ExportForbiddenKind::Test
        } else if func.variables(db).iter().any(|v| {
            matches!(
                v.kind(db),
                crate::hir_def::pous::variable::VariableKind::Input
                    | crate::hir_def::pous::variable::VariableKind::InOut
            ) && matches!(v.spec(db).infer(db).normalize(db), Type::Interface(_))
        }) {
            ExportForbiddenKind::InterfaceParam
        } else if func.variables(db).iter().any(|v| v.variadic(db)) {
            ExportForbiddenKind::Variadic
        } else if func
            .variables(db)
            .iter()
            .any(|v| v.conformand(db).is_some())
        {
            ExportForbiddenKind::Conformand
        } else if crate::hir_ty::resolver::name::overload_discriminant(db, func).is_some() {
            ExportForbiddenKind::Overloaded
        } else if reserved {
            ExportForbiddenKind::Reserved
        } else {
            return;
        };
        self.errors.push(
            PragmaError::ExportForbidden {
                anchor: *anchor,
                func,
                kind,
            }
            .to_diagnostic(db, self.scope.file(db)),
        );
    }

    /// Push E1501 when `pragma` is present: `{extern}` on a POU kind that
    /// cannot be an import.
    fn refuse_extern_on(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        pragma: Option<(
            &'db crate::hir_def::interned::identifier::SpanIdent<'db>,
            &'db crate::hir_def::pous::pragma::ExternPragma,
        )>,
        pou_kind: &'static str,
    ) {
        if let Some((anchor, _)) = pragma {
            self.errors.push(
                PragmaError::ExternOutsideFunction {
                    anchor: *anchor,
                    pou_kind,
                }
                .to_diagnostic(db, self.scope.file(db)),
            );
        }
    }
}

/// Can this type ride a WASM result? Scalars only: every elementary except
/// STRING (memory-resident), plus enums and subranges, which store at a
/// scalar lane. Aggregates have no result type to ride. A type that does
/// not resolve is reported where it is written.
fn extern_scalar<'db>(db: &'db dyn WorkspaceDataBase, ty: Type<'db>) -> bool {
    use crate::hir_def::expressions::spec::ElementarySpec;
    match ty.normalize(db) {
        Type::Elementary(es) => es != ElementarySpec::String,
        Type::Enum(_) | Type::SubRange(_) | Type::Never => true,
        _ => false,
    }
}

/// Whether two declarations name the SAME storage type, structurally where
/// the declarations are spelled inline: two `ARRAY[0..2] OF INT` specs are
/// distinct nodes but the same type. Subranges compare by base and bounds;
/// named types (structs, enums, FBs) by the declaration they resolve to.
pub(crate) fn same_storage_type<'db>(
    db: &'db dyn WorkspaceDataBase,
    a: Type<'db>,
    b: Type<'db>,
) -> bool {
    same_storage_type_within(db, a, b, 0)
}

/// Whether two declarations hold one type, as a VAR_EXTERNAL and its
/// VAR_GLOBAL do, a VAR_CONFIG entry and what it names, and the two ends of a
/// connection: one storage type, and for a STRING one capacity, which the
/// type does not carry.
pub(crate) fn same_declared_type<'db>(
    db: &'db dyn WorkspaceDataBase,
    a: Spec<'db>,
    b: Spec<'db>,
) -> bool {
    same_storage_type(db, Type::resolve_spec(db, a), Type::resolve_spec(db, b))
        && string_capacity(db, a) == string_capacity(db, b)
}

/// [`same_storage_type`], `depth` elements in: past [`Type::NESTING_LIMIT`]
/// the types contain themselves, and are not the same.
fn same_storage_type_within<'db>(
    db: &'db dyn WorkspaceDataBase,
    a: Type<'db>,
    b: Type<'db>,
    depth: u32,
) -> bool {
    if depth > Type::NESTING_LIMIT {
        return false;
    }
    let bounds = |t: Type<'db>| {
        t.as_subrange(db)
            .map(|s| crate::hir_ty::infer::const_eval::subrange_bounds(db, s))
    };
    if bounds(a) != bounds(b) {
        return false;
    }
    match (a.normalize(db), b.normalize(db)) {
        (Type::Array(x), Type::Array(y)) => {
            crate::hir_ty::infer::const_eval::array_dimensions(db, x)
                == crate::hir_ty::infer::const_eval::array_dimensions(db, y)
                && same_storage_type_within(
                    db,
                    Type::resolve_spec(db, x.of_type(db)),
                    Type::resolve_spec(db, y.of_type(db)),
                    depth + 1,
                )
                && string_capacity(db, x.of_type(db)) == string_capacity(db, y.of_type(db))
        }
        (x, y) => x == y,
    }
}

/// The width a located variable of type `ty` fills: every elementary type
/// but STRING has one. `Type::get_size` leaves CHAR out, and it is 8 bits.
pub(crate) fn located_width(ty: Type<'_>) -> Option<usize> {
    match ty {
        Type::Elementary(crate::hir_def::expressions::spec::ElementarySpec::Char) => Some(8),
        Type::Elementary(_) => match ty.get_size() {
            crate::hir_ty::ty::Size::Size(bits) => Some(bits),
            crate::hir_ty::ty::Size::Null => None,
        },
        _ => None,
    }
}
