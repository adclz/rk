// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use db::WorkspaceDataBase;
use ide_diagnostic::IdeDiagnostic;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::check::errors::e00_syntax::divided_argument;
use crate::check::errors::e01_duplicates::DuplicateError;
use crate::check::errors::e03_type::TypeError;
use crate::check::errors::e04_init::InitError;
use crate::check::errors::e08_call::{Ambiguity, CallError};
use crate::hir_def::expressions::expression::{Expr, ExprKind, ParamAssign, PrimaryExpr};
use crate::hir_def::expressions::spec::ElementarySpec;
use crate::hir_def::interned::identifier::Ident;
use crate::hir_def::pous::function::Function;
use crate::hir_def::pous::variable::VariableDecl;
use crate::hir_ty::def_map::FxIndexMap;
use crate::hir_ty::oop::instance_members;
use crate::hir_ty::resolver::name::{
    ArgMatch, CandidateFit, OverloadPick, classify_arg, select_overload,
};
use crate::{
    CallSite, HirNodeInfo,
    check::errors::ToIdeDiagnostic,
    hir_def::expressions::expression::{FuncCall, ParamAssignKind},
    hir_def::pous::pou::Pou,
    hir_ty::{
        body::BodyInferenceResult,
        infer::expr::InferExprCtx,
        resolver::Resolver,
        ty::{CallableType, Type},
    },
};

pub fn resolve_func_call<'db>(
    db: &'db dyn WorkspaceDataBase,
    resolver: Resolver<'db>,
    func_call: FuncCall<'db>,
    ctx: &mut BodyInferenceResult<'db>,
    // The type the call's value lands in when the consuming site knows it —
    // what a RETURN-directed overload set is picked by (`select_overload`).
    expected: Option<Type<'db>>,
) {
    let first = !ctx.calls.contains(&func_call);
    resolve_call(db, resolver, func_call, ctx, expected);
    // `g(a /= b)` is refused once, whatever the call resolved to: knowing
    // the input the argument binds, `<>` is the fix for a BOOL one.
    if first {
        for param in func_call.params(db) {
            if let Some(divided) = param.divided(db) {
                let compares = ctx
                    .variable_of_param
                    .get(param)
                    .is_some_and(|var| takes_a_bool(db, *var));
                let place = CallSite::from_scoped(db, &param.kind(db).value());
                ctx.errors
                    .push(divided_argument(db, divided, place, compares));
            }
        }
    }
}

/// Whether a parameter is a BOOL.
fn takes_a_bool<'db>(db: &'db dyn WorkspaceDataBase, var: VariableDecl<'db>) -> bool {
    matches!(
        Type::new_var(db, var).normalize(db),
        Type::Elementary(ElementarySpec::Bool)
    )
}

fn resolve_call<'db>(
    db: &'db dyn WorkspaceDataBase,
    resolver: Resolver<'db>,
    func_call: FuncCall<'db>,
    ctx: &mut BodyInferenceResult<'db>,
    expected: Option<Type<'db>>,
) {
    // Re-entry happens (see the CallableType unwrap below), so record once.
    if !ctx.calls.contains(&func_call) {
        ctx.calls.push(func_call);
    }

    resolver.resolve_callee(db, func_call.path(db), ctx);

    // If a prior resolution already marked this path
    // as CallableType, unwrap it back to the original function/fb/method type.
    // CallableType.normalize() returns the *return type*, which would cause
    // as_callable() to fail on re-entry.
    if let Some(path_expr) = func_call.path(db).expr(db)
        && let Some(Type::CallableType(c)) = ctx.type_of_path_expr.get(&path_expr).copied()
    {
        let original = c.inner_callable();
        ctx.type_of_path_expr.insert(path_expr, original);
    }

    let access_typ = ctx.get_type_of_begin_path_expr(db, func_call.path(db));

    let target_typ = ctx
        .type_of_begin_expr_with_adjustments(db, func_call.path(db))
        .normalize(db);

    if access_typ.is_never() || target_typ.is_never() {
        type_orphan_arguments(db, resolver, func_call, ctx);
        return;
    }

    // A FUNCTION_BLOCK is called through an instance: a variable, or a
    // STRUCT field holding one (`h.c()`), not through its type's name.
    if !matches!(access_typ, Type::Variable(_) | Type::StructElement(_)) && target_typ.is_fb() {
        ctx.errors.push(
            CallError::CallNonCallableType {
                typ: target_typ,
                func_call,
            }
            .to_diagnostic(db, ctx.scope.file(db)),
        );
        type_orphan_arguments(db, resolver, func_call, ctx);
        return;
    }

    let callable = match target_typ.as_callable(db) {
        Some(callable) => callable,
        None => {
            ctx.errors.push(
                CallError::CallNonCallableType {
                    typ: target_typ,
                    func_call,
                }
                .to_diagnostic(db, ctx.scope.file(db)),
            );
            type_orphan_arguments(db, resolver, func_call, ctx);
            return;
        }
    };

    // Overload selection: name resolution binds a bare function name to the
    // first same-name FUNCTION in scope; if it's an overload set, re-select the
    // one this call's arguments fit. The ranking lives in the resolver
    // (`select_overload`); this call says how its arguments fit a candidate,
    // bound as it binds them itself, and handles an ambiguous result.
    let arg_types = call_input_arg_types(db, resolver, func_call, callable, ctx);
    let unresolved_argument = arg_types.inputs.iter().any(|t| t.is_never())
        || arg_types.outputs.iter().any(|(_, t)| t.is_never());
    let seen = crate::hir_ty::library::Seen::From(ctx.scope.file(db));
    let pick = select_overload(db, seen, callable, expected, unresolved_argument, |f| {
        candidate_fit(db, resolver, func_call, f, ctx)
    });
    let (callable, stand_in) = match pick {
        OverloadPick::One(c) => (c, false),
        OverloadPick::Unbound(c) => (c, true),
        // Reported where the argument failed; no overload is named here.
        OverloadPick::Unresolved => {
            if let Some(expr) = func_call.path(db).expr(db) {
                ctx.type_of_path_expr.insert(expr, Type::Never);
            }
            return;
        }
        OverloadPick::Ambiguous(candidates) => {
            // As the overloads write it, for the message.
            let name = match candidates.first() {
                Some(f) => f.name_with_case(db),
                None => return,
            };
            let (why, by_name) = ambiguity(db, func_call, &candidates, ctx);
            ctx.errors.push(
                CallError::AmbiguousOverload {
                    func_call,
                    name,
                    candidates,
                    why,
                    by_name,
                }
                .to_diagnostic(db, ctx.scope.file(db)),
            );
            // If no overload could be selected, we register Type::Never
            if let Some(expr) = func_call.path(db).expr(db) {
                ctx.type_of_path_expr.insert(expr, Type::Never);
            }
            return;
        }
        OverloadPick::None(candidates) => {
            // As the overloads write it, for the message.
            let name = match candidates.first() {
                Some(f) => f.name_with_case(db),
                None => return,
            };
            // A positional argument in an output's place writes it too.
            let writes_outputs = !arg_types.outputs.is_empty()
                || candidates
                    .iter()
                    .any(|f| writes_positional_output(db, func_call, *f));
            ctx.errors.push(
                CallError::NoMatchingOverload {
                    func_call,
                    name,
                    arg_types: arg_types.inputs.clone(),
                    outputs: arg_types.outputs.clone(),
                    writes_outputs,
                    candidates,
                }
                .to_diagnostic(db, ctx.scope.file(db)),
            );
            if let Some(expr) = func_call.path(db).expr(db) {
                ctx.type_of_path_expr.insert(expr, Type::Never);
            }
            return;
        }
    };

    // func call requires the type to be a [`CallableType`] otherwise the coercion layer will
    // assume we are calling a non-callable type
    if let Some(expr) = func_call.path(db).expr(db) {
        ctx.type_of_path_expr
            .insert(expr, Type::CallableType(callable));
    }

    if let CallableType::Function(f) = callable {
        crate::hir_ty::resolver::visibility::check_function_visibility(
            db,
            &CallSite::from_scoped(db, &func_call.path(db)),
            f,
            &mut ctx.errors,
        );
    }

    let reported = ctx.errors.len();
    let len = func_call.params(db).len();
    let formals = call_site_params(db, callable);
    let has_variadic = formals.values().any(|v| v.variadic(db));

    if !has_variadic && len > formals.len() {
        ctx.errors.push(
            CallError::IncorrectNumberOfParameters {
                overloads: match callable {
                    CallableType::Function(f) => {
                        use crate::hir_ty::index_graphs::{
                            namespace_pou_candidates, pou_candidates,
                        };
                        let name = f.name(db);
                        let candidates =
                            match crate::hir_ty::resolver::name::enclosing_namespace_path(
                                db,
                                f.scope_id(db),
                            ) {
                                Some(path) => namespace_pou_candidates(db, path, name),
                                None => pou_candidates(db, name),
                            };
                        candidates
                            .iter()
                            .filter(|p| matches!(p, crate::hir_def::pous::pou::Pou::Function(_)))
                            .count()
                    }
                    _ => 1,
                },
                expected: formals.len(),
                actual: len,
                func_call,
                callable,
            }
            .to_diagnostic(db, ctx.scope.file(db)),
        );
    }

    // Resolve parameter matching
    let matches = resolve_params(
        db,
        func_call.params(db),
        callable,
        &formals,
        &mut ctx.errors,
    );

    let binding_failed = ctx.errors.len() > reported;

    // The overload standing in for a call none binds says what is wrong with
    // the binding, and nothing else: an argument checked against it would name
    // a type nobody wrote.
    if stand_in {
        type_orphan_arguments(db, resolver, func_call, ctx);
    } else {
        // Apply coercion and body-level checks on matched parameters
        for m in &matches {
            match m {
                ParamMatch::Matched(param, var) => {
                    apply_param_coercion(db, resolver, callable, *param, *var, ctx);
                }
                ParamMatch::Variadic(param, var, pos) => {
                    ctx.variadic_position.insert(*param, *pos);
                    apply_param_coercion(db, resolver, callable, *param, *var, ctx);
                }
                ParamMatch::Error => {}
            }
        }
    }

    // Flag any expected param that is required-at-call-site but not supplied.
    let matched_idents: FxHashSet<Ident> = matches
        .iter()
        .filter_map(|m| match m {
            ParamMatch::Matched(_, var) | ParamMatch::Variadic(_, var, _) => Some(var.name(db)),
            ParamMatch::Error => None,
        })
        .collect();

    // What each call-site assign bound, grouped by declared parameter and
    // kept in call order (a variadic collects several).
    let mut bound: FxHashMap<VariableDecl<'db>, crate::hir_ty::body::ParamBinding<'db>> =
        FxHashMap::default();
    for m in &matches {
        let (pa, var) = match m {
            ParamMatch::Matched(pa, var) | ParamMatch::Variadic(pa, var, _) => (pa, var),
            ParamMatch::Error => continue,
        };
        match pa.kind(db) {
            // `o := x` was refused (E0818): no value goes into an output.
            ParamAssignKind::FormalInput { .. } if var.is_output(db) => {}
            ParamAssignKind::NonFormal { value } if var.is_output(db) => {
                if let Some(variable) = value.variable_access(db) {
                    bound.insert(
                        *var,
                        crate::hir_ty::body::ParamBinding::Output {
                            variable,
                            not: false,
                        },
                    );
                }
            }
            ParamAssignKind::NonFormal { value } | ParamAssignKind::FormalInput { value, .. } => {
                if let crate::hir_ty::body::ParamBinding::Values(vs) = bound
                    .entry(*var)
                    .or_insert_with(|| crate::hir_ty::body::ParamBinding::Values(Vec::new()))
                {
                    vs.push(value);
                }
            }
            ParamAssignKind::FormalOutput { value, not, .. } if var.is_output(db) => {
                if let Some(variable) = value.variable_access(db) {
                    bound.insert(
                        *var,
                        crate::hir_ty::body::ParamBinding::Output { variable, not },
                    );
                }
            }
            // `=>` on an input or an in-out was refused (E0807).
            ParamAssignKind::FormalOutput { .. } => {}
        }
    }

    let mut missing: Vec<VariableDecl<'db>> = Vec::new();
    let mut params: Vec<(VariableDecl<'db>, crate::hir_ty::body::ParamBinding<'db>)> = Vec::new();
    for (var_name, var) in &formals {
        if let Some(binding) = bound.remove(var) {
            params.push((*var, binding));
            continue;
        }
        if matched_idents.contains(var_name) {
            // Matched but not bound above: an erroneous duplicate — already
            // reported; nothing coherent to record.
            params.push((*var, crate::hir_ty::body::ParamBinding::Omitted));
            continue;
        }
        if var.variadic(db) {
            // Nothing bound to the pack: every value it could have collected
            // would have appeared in `bound` above. A fold over an empty pack
            // has no value, so this is refused here rather than reaching MIR
            // with an arity it cannot lower.
            ctx.errors.push(
                CallError::EmptyVariadicCall {
                    func: callable,
                    var: *var,
                    func_call,
                }
                .to_diagnostic(db, ctx.scope.file(db)),
            );
            params.push((*var, crate::hir_ty::body::ParamBinding::Omitted));
            continue;
        }
        if is_param_required(db, callable, *var) {
            missing.push(*var);
            params.push((*var, crate::hir_ty::body::ParamBinding::Omitted));
        } else if var.is_input(db)
            && !matches!(callable, CallableType::FunctionBlock(_))
            && let Some(expr) = input_default(db, *var)
        {
            // The omission is legal BECAUSE of this default, so what the
            // callee receives is recorded here, where that is decided. An
            // omitted FB input keeps its instance storage instead.
            params.push((*var, crate::hir_ty::body::ParamBinding::Default(expr)));
        } else {
            params.push((*var, crate::hir_ty::body::ParamBinding::Omitted));
        }
    }
    ctx.resolved_calls.insert(
        func_call,
        crate::hir_ty::body::ResolvedCall {
            callable,
            params,
            stand_in,
        },
    );

    // What a stand-in misses says nothing once the binding itself failed.
    if !missing.is_empty() && !(stand_in && binding_failed) {
        ctx.errors.push(
            CallError::MissingRequiredParameter {
                func: callable,
                vars: missing,
                func_call,
            }
            .to_diagnostic(db, ctx.scope.file(db)),
        );
    }
}

/// The arguments of a call that names nothing callable, which was reported
/// where it failed: typed for the variables they read and the imports they
/// use, which the lints and the editor ask. What typing them reports is
/// dropped, since what an argument means depends on the parameter it lands
/// on, and none is named.
fn type_orphan_arguments<'db>(
    db: &'db dyn WorkspaceDataBase,
    resolver: Resolver<'db>,
    func_call: FuncCall<'db>,
    ctx: &mut BodyInferenceResult<'db>,
) {
    let reported = ctx.errors.len();
    for p in func_call.params(db) {
        let value = match p.kind(db) {
            ParamAssignKind::NonFormal { value }
            | ParamAssignKind::FormalInput { value, .. }
            | ParamAssignKind::FormalOutput { value, .. } => value,
        };
        if !ctx.type_of_expr.contains_key(&value) {
            InferExprCtx::new(resolver).resolve_expr(db, value, ctx);
        }
    }
    ctx.errors.truncate(reported);
}

/// The types a call's arguments select an overload by.
struct CallArgTypes<'db> {
    /// The value arguments (VAR_INPUT / VAR_IN_OUT), in call order. A
    /// positional argument in an output's place is typed with them, as the
    /// variable it names.
    inputs: Vec<Type<'db>>,
    /// Each `=>` binding: the output as the call names it, and the type of
    /// the variable it is written into.
    outputs: Vec<(Ident, Type<'db>)>,
}

/// The types of a call's arguments, in call order: the value arguments,
/// which drive overload selection, and the variables its outputs are written
/// into, which break the ties the arguments leave. Each argument is inferred here
/// and cached in `ctx.type_of_expr`, so the later coercion pass reuses it rather
/// than re-resolving (see the guard in `coerce_with_var_target`).
///
/// A callee that is not overloaded knows each argument's parameter before the
/// argument is typed, and expects that type of it: `twice(G())` picks the
/// `G` whose return `twice` takes, as `r := G()` picks by `r`. An overloaded
/// callee is itself picked BY its arguments' types, so it has none to offer.
fn call_input_arg_types<'db>(
    db: &'db dyn WorkspaceDataBase,
    resolver: Resolver<'db>,
    func_call: FuncCall<'db>,
    callable: CallableType<'db>,
    ctx: &mut BodyInferenceResult<'db>,
) -> CallArgTypes<'db> {
    let overloaded = matches!(
        callable,
        CallableType::Function(f) if crate::hir_ty::head::signature::overload_set(db, f).len() > 1
    );
    // An output's argument is where the output goes: nothing to expect of it.
    let expected_of: FxHashMap<ParamAssign<'db>, Type<'db>> = match overloaded {
        true => FxHashMap::default(),
        false => resolve_params(
            db,
            func_call.params(db),
            callable,
            &call_site_params(db, callable),
            &mut Vec::new(),
        )
        .into_iter()
        .filter_map(|m| match m {
            ParamMatch::Matched(pa, var) | ParamMatch::Variadic(pa, var, _)
                if !var.is_output(db) =>
            {
                Some((pa, Type::new_var(db, var)))
            }
            ParamMatch::Matched(..) | ParamMatch::Variadic(..) | ParamMatch::Error => None,
        })
        .collect(),
    };
    let mut types = Vec::new();
    let mut outputs = Vec::new();
    for p in func_call.params(db) {
        let value = match p.kind(db) {
            ParamAssignKind::NonFormal { value } | ParamAssignKind::FormalInput { value, .. } => {
                value
            }
            // Typed too: the variable an output is written into breaks a
            // tie the arguments leave, and `a => x` on an input picks as an
            // argument does.
            ParamAssignKind::FormalOutput { value, param, .. } => {
                if !ctx.type_of_expr.contains_key(&value) {
                    InferExprCtx::new(resolver).resolve_expr(db, value, ctx);
                }
                outputs.push((
                    param.with_case,
                    ctx.type_of_expr_with_adjustments(db, value),
                ));
                continue;
            }
        };
        let mut ictx = InferExprCtx::new(resolver);
        if !ctx.type_of_expr.contains_key(&value) {
            // An `ARRAY[*]` takes a row of an array, which a bracket leaving
            // dimensions names: not E0510 there.
            let expected = expected_of.get(p).copied();
            ctx.row_argument = expected
                .filter(|ty| matches!(ty.normalize(db), Type::ArrayConformand(_)))
                .and_then(|_| argument_path(db, value));
            ictx.resolve_expr_expecting(db, value, ctx, expected);
            ctx.row_argument = None;
        }
        // Adjusted, not raw: indexing and dereference are recorded as
        // ADJUSTMENTS over the base type, so the raw type of `arr[0]` is the
        // ARRAY, not its element. Overload resolution classifying that raw type
        // matched no elementary parameter and silently picked an unrelated
        // overload (`ASSERT_EQ(arr[0], 5)` selected the CHAR one).
        types.push(ctx.type_of_expr_with_adjustments(db, value));
    }
    CallArgTypes {
        inputs: types,
        outputs,
    }
}

/// How this call's arguments fit the overload `f`, bound as the call binds
/// them (by name, with defaults and variadics) and matched against the
/// parameter each lands on, by that parameter's rules: a VAR_IN_OUT takes a
/// variable of its own type, an input what the plain call's coercion takes.
/// The binder's own diagnostics are dropped: they belong to the overload
/// finally picked, which is bound again for real.
fn candidate_fit<'db>(
    db: &'db dyn WorkspaceDataBase,
    resolver: Resolver<'db>,
    func_call: FuncCall<'db>,
    f: Function<'db>,
    ctx: &BodyInferenceResult<'db>,
) -> CandidateFit {
    let callable = CallableType::Function(f);
    let formals = call_site_params(db, callable);
    let mut errors = Vec::new();
    let matches = resolve_params(db, func_call.params(db), callable, &formals, &mut errors);
    if !errors.is_empty() || matches.iter().any(|m| matches!(m, ParamMatch::Error)) {
        return CandidateFit::Unbound;
    }

    let bound: FxHashSet<VariableDecl<'db>> = matches
        .iter()
        .filter_map(|m| match m {
            ParamMatch::Matched(_, var) | ParamMatch::Variadic(_, var, _) => Some(*var),
            ParamMatch::Error => None,
        })
        .collect();
    let mut padded = false;
    for var in formals.values().filter(|v| !bound.contains(v)) {
        // A pack with no value has no arity to specialize (E0813).
        if var.variadic(db) || is_param_required(db, callable, *var) {
            return CandidateFit::Unbound;
        }
        padded |= var.is_input(db);
    }

    let mut args = Vec::new();
    let mut outputs = Vec::new();
    for m in &matches {
        let (pa, var) = match m {
            ParamMatch::Matched(pa, var) | ParamMatch::Variadic(pa, var, _) => (*pa, *var),
            ParamMatch::Error => return CandidateFit::Unbound,
        };
        let value = match pa.kind(db) {
            // `o := x` is refused on the overload picked (E0818), not by
            // every overload.
            ParamAssignKind::FormalInput { .. } if var.is_output(db) => continue,
            // `a => x` on an input or an in-out is refused on the overload
            // picked (E0807): `x` picks it as an argument would.
            ParamAssignKind::NonFormal { value }
            | ParamAssignKind::FormalInput { value, .. }
            | ParamAssignKind::FormalOutput { value, .. } => value,
        };
        let fit = if var.is_output(db) {
            // Where the output goes, by `=>` or by position.
            output_fit(db, resolver, var, value, ctx)
        } else if let Some(conformand) = var.conformand(db) {
            conformand_fit(db, conformand, var, value, ctx)
        } else if var.is_in_out(db) {
            in_out_fit(db, resolver, var, value, ctx)
        } else if var.is_input(db) {
            classify_arg(
                db,
                resolver,
                ctx.type_of_expr_with_adjustments(db, value),
                ctx.adjustments_of_expr(db, value),
                Type::new_var(db, var),
            )
        } else {
            // A value handed to an output or a local is no argument.
            return CandidateFit::Unbound;
        };
        match fit {
            ArgMatch::No => return CandidateFit::Mismatch,
            fit if var.is_output(db) => outputs.push(fit),
            fit => args.push(fit),
        }
    }
    CandidateFit::Fits {
        args,
        outputs,
        padded,
    }
}

/// Why the call fits the tied overloads alike, and the names they give the
/// argument that tells them apart when they differ: what E0809 suggests
/// depends on it. A cast is no help for a call with nothing to cast, for
/// NULL, or for an instance of both interfaces.
fn ambiguity<'db>(
    db: &'db dyn WorkspaceDataBase,
    func_call: FuncCall<'db>,
    candidates: &[Function<'db>],
    ctx: &BodyInferenceResult<'db>,
) -> (Ambiguity<'db>, Vec<Ident>) {
    use crate::hir_ty::head::signature::{function_signature, same_parameters};
    let Some((first_f, rest_f)) = candidates.split_first() else {
        return (Ambiguity::Defaults, Vec::new());
    };
    let first = function_signature(db, *first_f);
    let rest: Vec<_> = rest_f.iter().map(|f| function_signature(db, *f)).collect();
    let same_params = rest_f.iter().all(|f| same_parameters(db, *first_f, *f));
    if same_params && rest.iter().all(|s| s.same_outputs(db, &first)) {
        return (Ambiguity::Return, Vec::new());
    }

    // The parameter each overload binds each argument to.
    let bindings: Vec<FxHashMap<ParamAssign<'db>, VariableDecl<'db>>> = candidates
        .iter()
        .map(|f| {
            let callable = CallableType::Function(*f);
            resolve_params(
                db,
                func_call.params(db),
                callable,
                &call_site_params(db, callable),
                &mut Vec::new(),
            )
            .into_iter()
            .filter_map(|m| match m {
                ParamMatch::Matched(pa, var) | ParamMatch::Variadic(pa, var, _) => Some((pa, var)),
                ParamMatch::Error => None,
            })
            .collect()
        })
        .collect();

    for pa in func_call.params(db) {
        let (value, positional) = match pa.kind(db) {
            ParamAssignKind::NonFormal { value } => (value, true),
            ParamAssignKind::FormalInput { value, .. }
            | ParamAssignKind::FormalOutput { value, .. } => (value, false),
        };
        let vars: Vec<VariableDecl<'db>> =
            bindings.iter().filter_map(|b| b.get(pa).copied()).collect();
        let types: Vec<Type<'db>> = vars
            .iter()
            .map(|v| Type::new_var(db, *v).normalize(db))
            .collect();
        // A handle's TYPE is no other type, its base included.
        let handles: Vec<_> = vars
            .iter()
            .map(|v| Type::new_var(db, *v).transient_identity(db))
            .collect();
        // Every overload takes this one alike: it is not where they differ.
        if types
            .windows(2)
            .all(|w| crate::hir_ty::infer::coerce::same_type(db, w[0], w[1]))
            && handles.windows(2).all(|w| w[0] == w[1])
        {
            continue;
        }
        // Where an output goes: the variable it is written into takes each
        // overload's output. `o := x` says nothing of the output (E0818),
        // nor does what is no variable (E0805).
        if vars.iter().any(|v| v.is_output(db)) {
            match pa.kind(db) {
                ParamAssignKind::FormalInput { .. } => continue,
                _ if value.variable_access(db).is_none() => continue,
                _ => return (Ambiguity::OutputWidening, Vec::new()),
            }
        }

        let mut names: Vec<(Ident, Ident)> = Vec::new();
        for v in &vars {
            if positional && !names.iter().any(|(folded, _)| *folded == v.name(db)) {
                names.push((v.name(db), v.name_with_case(db)));
            }
        }
        let by_name = match names.len() {
            0 | 1 => Vec::new(),
            _ => names.into_iter().map(|(_, written)| written).collect(),
        };

        let arg = ctx.type_of_expr_with_adjustments(db, value).normalize(db);
        let why = match value.expr(db) {
            ExprKind::PrimaryExpr(PrimaryExpr::RefValue {
                value: crate::hir_def::expressions::expression::RefValue::Null,
            }) => Ambiguity::Null,
            _ if matches!(arg, Type::FunctionBlock(_) | Type::Class(_))
                && types.iter().all(|t| matches!(t, Type::Interface(_))) =>
            {
                Ambiguity::Implementer { instance: arg }
            }
            // 0, which a handle's TYPE takes for no handle, and its base
            // for a number.
            _ => match (
                handles.iter().find_map(|handle| *handle),
                types
                    .iter()
                    .zip(&handles)
                    .find_map(|(ty, handle)| handle.is_none().then_some(*ty)),
            ) {
                (Some(handle), Some(number)) => Ambiguity::NoHandle {
                    handle: Type::DataType(handle),
                    number,
                },
                _ => Ambiguity::Widening,
            },
        };
        return (why, by_name);
    }
    match first_differing_output(db, candidates) {
        Some(output) if same_params => (Ambiguity::Outputs { output }, Vec::new()),
        _ => (Ambiguity::Defaults, Vec::new()),
    }
}

/// Whether the call hands `f` an output by position: an argument in the
/// place of one of its VAR_OUTPUTs.
fn writes_positional_output<'db>(
    db: &'db dyn WorkspaceDataBase,
    func_call: FuncCall<'db>,
    f: Function<'db>,
) -> bool {
    let callable = CallableType::Function(f);
    resolve_params(
        db,
        func_call.params(db),
        callable,
        &call_site_params(db, callable),
        &mut Vec::new(),
    )
    .iter()
    .any(|m| {
        matches!(m, ParamMatch::Matched(pa, var)
            if var.is_output(db) && matches!(pa.kind(db), ParamAssignKind::NonFormal { .. }))
    })
}

/// The first output the overloads type differently, or one declares and
/// another does not, as the first to declare it writes it.
fn first_differing_output<'db>(
    db: &'db dyn WorkspaceDataBase,
    candidates: &[Function<'db>],
) -> Option<Ident> {
    let outputs: Vec<Vec<VariableDecl<'db>>> = candidates
        .iter()
        .map(|f| {
            f.variables(db)
                .iter()
                .filter(|v| v.is_output(db))
                .copied()
                .collect()
        })
        .collect();
    let longest = outputs.iter().map(Vec::len).max().unwrap_or(0);
    (0..longest).find_map(|i| {
        let at: Vec<Option<VariableDecl<'db>>> =
            outputs.iter().map(|o| o.get(i).copied()).collect();
        let alike = at.iter().all(Option::is_some)
            && at.windows(2).all(|w| match (w[0], w[1]) {
                (Some(a), Some(b)) => crate::hir_ty::infer::coerce::same_type(
                    db,
                    Type::new_var(db, a).normalize(db),
                    Type::new_var(db, b).normalize(db),
                ),
                _ => false,
            });
        match alike {
            true => None,
            false => at.iter().flatten().next().map(|v| v.name_with_case(db)),
        }
    })
}

/// A VAR_IN_OUT binds the caller's own storage: a variable (not a slice of
/// one) of the parameter's own type, or, for an interface, any implementer.
/// A literal or a wider variable is no match, though a VAR_INPUT of the same
/// type would take it.
/// How an argument fits an `ARRAY[*]` parameter: as an array of its element
/// type, below a parameter declaring the bounds too, and more loosely to one
/// of any type, which takes every array. A VAR_IN_OUT takes a variable.
fn conformand_fit<'db>(
    db: &'db dyn WorkspaceDataBase,
    conformand: crate::hir_def::expressions::spec::ArrayConformand<'db>,
    var: VariableDecl<'db>,
    value: Expr<'db>,
    ctx: &BodyInferenceResult<'db>,
) -> ArgMatch {
    if var.is_in_out(db)
        && !matches!(
            value.expr(db),
            ExprKind::PrimaryExpr(PrimaryExpr::VariableAccess(_))
        )
    {
        return ArgMatch::No;
    }
    let binds = crate::hir_ty::infer::coerce::ArrayArgument::of(
        db,
        ctx.type_of_expr_with_adjustments(db, value),
    )
    .is_some_and(|argument| {
        crate::hir_ty::infer::coerce::binds_conformand(db, conformand, &argument)
    });
    match (binds, conformand.of_type(db)) {
        (false, _) => ArgMatch::No,
        (true, Some(_)) => ArgMatch::Bounds,
        (true, None) => ArgMatch::Widen,
    }
}

/// How the variable a call writes the output `var` into fits it: the output
/// converts into it as [`bind_output`] checks it, exactly when it is of the
/// output's own type. What is no variable (E0805 on the overload picked)
/// tells no overload apart.
fn output_fit<'db>(
    db: &'db dyn WorkspaceDataBase,
    resolver: Resolver<'db>,
    var: VariableDecl<'db>,
    value: Expr<'db>,
    ctx: &BodyInferenceResult<'db>,
) -> ArgMatch {
    let Some(variable) = value.variable_access(db) else {
        return ArgMatch::Exact;
    };
    if let Some(conformand) = var.conformand(db) {
        return conformand_fit(db, conformand, var, value, ctx);
    }
    classify_arg(
        db,
        resolver,
        Type::new_var(db, var),
        None,
        ctx.type_of_variable_access_with_adjustments(db, variable),
    )
}

fn in_out_fit<'db>(
    db: &'db dyn WorkspaceDataBase,
    resolver: Resolver<'db>,
    var: VariableDecl<'db>,
    value: Expr<'db>,
    ctx: &BodyInferenceResult<'db>,
) -> ArgMatch {
    let ExprKind::PrimaryExpr(PrimaryExpr::VariableAccess(va)) = value.expr(db) else {
        return ArgMatch::No;
    };
    if va.multibits(db).is_some() {
        return ArgMatch::No;
    }
    let param = Type::new_var(db, var);
    let arg = ctx.type_of_variable_access_with_adjustments(db, *va);
    if crate::hir_ty::infer::coerce::same_type(db, param.normalize(db), arg.normalize(db)) {
        return ArgMatch::Exact;
    }
    if matches!(param.normalize(db), Type::Interface(_))
        && param.coerce_with_type(db, arg, None, resolver).is_ok()
    {
        return ArgMatch::Widen;
    }
    ArgMatch::No
}

/// The expression a call site passes for `var` when it omits it: the input's
/// compile-time-constant default. `None` makes the input required
/// ([`is_param_required`]); `Some` is recorded per omitting call in
/// [`BodyInferenceResult::omitted_param_defaults`].
///
/// [`BodyInferenceResult::omitted_param_defaults`]: crate::hir_ty::body::BodyInferenceResult::omitted_param_defaults
pub(crate) fn input_default<'db>(
    db: &'db dyn WorkspaceDataBase,
    var: VariableDecl<'db>,
) -> Option<crate::hir_def::expressions::expression::Expr<'db>> {
    match var.init(db)?.kind(db) {
        crate::hir_def::expressions::expression::InitExprKind::ConstantExpr(expr) => Some(expr),
        _ => None,
    }
}

/// Returns `true` if `var` must be supplied as an argument at every call site
/// of `callable`.
fn is_param_required<'db>(
    db: &'db dyn WorkspaceDataBase,
    callable: CallableType<'db>,
    var: VariableDecl<'db>,
) -> bool {
    // A FUNCTION_BLOCK keeps a scalar VAR_IN_OUT as a member; any other
    // is bound at each call.
    if var.is_in_out(db) {
        return !crate::hir_ty::layout::in_out_is_member(db, var);
    }
    // The bounds of an `ARRAY[*]` come from what the call binds to it.
    if var.conformand(db).is_some() {
        return true;
    }
    if !var.is_input(db) {
        // Non-parameter locals (Var, Temp, Output, External, ...) aren't required at call sites.
        return false;
    }
    match callable {
        // An omitted FB input keeps its instance storage.
        CallableType::FunctionBlock(_) => false,
        CallableType::Function(_) | CallableType::MethodDecl(_) => input_default(db, var).is_none(),
    }
}

/// E0806: a VAR_IN_OUT argument must be an l-value (a variable, field, or
/// array-element access) — it binds the callee to the caller's storage by
/// reference, so a literal, arithmetic expression, or call result has no
/// address to bind. Constants are caught separately (AssignToConstant).
///
/// A partial access (`b.%X1`, `d.3`) is a VariableAccess SYNTACTICALLY but
/// names a slice of a variable, and a slice has no address either. The
/// syntax check alone waved it through, and the argument then reached the
/// callee as a bit VALUE standing where a pointer belongs — writes through
/// it corrupted memory at address 0 or 1, from code `rk check` called clean.
/// A VAR_IN_OUT or VAR_OUTPUT binding hands the callee a writable alias into
/// the argument, so an argument located in `%I` is written just as surely as
/// one on the left of a `:=` — and the next copy-in overwrites it either way
/// (E1419). The plain assignment path is [`Type::check_assignable`].
fn refuse_input_location_target<'db>(
    db: &'db dyn WorkspaceDataBase,
    value: Expr<'db>,
    ctx: &mut BodyInferenceResult<'db>,
) {
    let dv = match ctx.get_type_of_expr(value) {
        Type::Variable((var, _)) => crate::hir_ty::index_graphs::effective_location(db, var),
        // A bare address binds the same way a named one does.
        Type::DirectVariable((dv, _)) => Some(dv),
        _ => None,
    };
    let Some(dv) = dv else {
        return;
    };
    if dv.area(db) != Some(crate::hir_def::pous::variable::LocationArea::Input) {
        return;
    }
    ctx.errors.push(
        crate::check::errors::e14_config::ConfigError::WriteToInputLocation {
            site: CallSite::from_scoped(db, &value),
            address: compact_str::CompactString::from(dv.to_address(db)),
            via: crate::check::errors::e14_config::InputWriteRoute::Assignment,
        }
        .to_diagnostic(db, ctx.scope.file(db)),
    );
}

fn check_in_out_lvalue<'db>(
    db: &'db dyn WorkspaceDataBase,
    callable: CallableType<'db>,
    var: VariableDecl<'db>,
    value: Expr<'db>,
    ctx: &mut BodyInferenceResult<'db>,
) {
    // What the access says, whatever its path runs through: `b.%X1`, `s.b.1`,
    // `a[1].1`, `p^.1`.
    let is_partial_access = matches!(
        value.expr(db),
        ExprKind::PrimaryExpr(PrimaryExpr::VariableAccess(access))
            if access.multibits(db).is_some()
    );
    // A member is copied in and back, and a slice of a variable can be:
    // `f(v := w.%X3)`. A reference binds the whole variable or nothing.
    if var.is_in_out(db)
        && ((is_partial_access && !crate::hir_ty::layout::in_out_is_member(db, var))
            || !matches!(
                value.expr(db),
                ExprKind::PrimaryExpr(PrimaryExpr::VariableAccess(_))
            ))
    {
        ctx.errors.push(
            CallError::InOutParameterRequiresLValue {
                func: callable,
                var,
                expr: value,
                slice: is_partial_access,
                member: crate::hir_ty::layout::in_out_is_member(db, var),
            }
            .to_diagnostic(db, ctx.scope.file(db)),
        );
    }
}

/// A VAR_IN_OUT aliases the caller's storage, so its two ends must be the
/// SAME type: the value table's widening (an INT into a REAL) would have the
/// callee read and write four bytes over the caller's two. Only reported
/// where the value coercion passed, so a plain mismatch keeps its one E0301.
fn check_by_ref_invariance<'db>(
    db: &'db dyn WorkspaceDataBase,
    resolver: Resolver<'db>,
    var: VariableDecl<'db>,
    arg_ty: Type<'db>,
    value: Expr<'db>,
    ctx: &mut BodyInferenceResult<'db>,
) {
    let param_ty = Type::new_var(db, var);
    // An interface-typed parameter takes any implementer: that is dispatch,
    // not a reinterpretation of the caller's slot, and IMPLEMENTS is checked
    // by the coercion itself. An `ARRAY[*]` takes any bounds, checked where
    // the argument is.
    if matches!(
        param_ty.normalize(db),
        Type::Interface(_) | Type::ArrayConformand(_)
    ) || crate::hir_ty::infer::coerce::same_type(
        db,
        param_ty.normalize(db),
        arg_ty.normalize(db),
    ) || param_ty
        .coerce_with_type(db, arg_ty, None, resolver)
        .is_err()
    {
        return;
    }
    ctx.errors.push(
        TypeError::NotAssignable {
            suggest_cast: false,
            base_target: param_ty,
            lhs: param_ty,
            rhs: arg_ty,
            adjustment: None,
            expr: CallSite::from_scoped(db, &value),
        }
        .to_diagnostic(db, ctx.scope.file(db)),
    );
}

/// E0704: the two ends of a by-reference binding must agree about the
/// subrange. A VAR_IN_OUT aliases the caller's storage for reads AND writes,
/// so any disagreement lets one side escape the other's bounds: an INT param
/// scribbling 99 into the caller's `INT (0..10)` goes around the range check
/// entirely. An `=>` output flows callee to caller only, so only a subrange
/// DESTINATION constrains; a checked subrange output landing in a plain
/// variable is already in range.
///
/// Bases that differ are the coercion machinery's complaint, not this one's.
fn check_by_ref_subrange<'db>(
    db: &'db dyn WorkspaceDataBase,
    var: VariableDecl<'db>,
    value_ty: Type<'db>,
    span: auto_lsp::tree_sitter::Range,
    output_binding: bool,
    ctx: &mut BodyInferenceResult<'db>,
) {
    let param_ty = Type::new_var(db, var);
    if param_ty.normalize(db) != value_ty.normalize(db) {
        return;
    }
    let bounds = |t: Type<'db>| {
        t.as_subrange(db)
            .map(|s| crate::hir_ty::infer::const_eval::subrange_bounds(db, s))
    };
    let agree = match (bounds(param_ty), bounds(value_ty)) {
        (None, None) => true,
        (Some(p), Some(a)) => p == a,
        (Some(_), None) => output_binding,
        (None, Some(_)) => false,
    };
    if !agree {
        ctx.errors.push(
            crate::check::errors::e07_subrange::SubRangeError::ByRefSubrangeMismatch {
                span,
                param: param_ty,
                arg: value_ty,
            }
            .to_diagnostic(db, ctx.scope.file(db)),
        );
    }
}

/// A constant passed where the callee could change it (E0404): a
/// VAR_IN_OUT binds to it, and an output writes it.
fn refuse_constant_argument<'db>(
    db: &'db dyn WorkspaceDataBase,
    var: VariableDecl<'db>,
    value: Expr<'db>,
    ctx: &mut BodyInferenceResult<'db>,
) {
    if !(var.is_in_out(db) || var.is_output(db)) || !ctx.is_constant_value(db, value) {
        return;
    }
    let access = CallSite::from_scoped(db, &value);
    let constant = ctx.constant_root_value(db, value);
    let err = if var.is_in_out(db) {
        InitError::ConstantHandedOut {
            access,
            route: crate::check::errors::e04_init::ConstantRoute::InOut,
            constant,
        }
    } else {
        InitError::AssignToConstant { access, constant }
    };
    ctx.errors.push(err.to_diagnostic(db, ctx.scope.file(db)));
}

/// A STRING literal passed to an input it does not fit (E0314): the copy
/// into the parameter cuts it, as an assignment's would.
fn check_string_argument<'db>(
    db: &'db dyn WorkspaceDataBase,
    var: VariableDecl<'db>,
    value: Expr<'db>,
    ctx: &mut BodyInferenceResult<'db>,
) {
    if var.is_input(db)
        && let Some(err) =
            crate::hir_ty::head::checks::variables::string_literal_overflow(db, var.spec(db), value)
    {
        ctx.errors.push(
            crate::check::errors::e03_type::TypeError::InferLiteralError {
                expr: value,
                source: None,
                target: Type::Elementary(crate::hir_def::expressions::spec::ElementarySpec::String),
                err,
            }
            .to_diagnostic(db, ctx.scope.file(db)),
        );
    }
}

fn apply_param_coercion<'db>(
    db: &'db dyn WorkspaceDataBase,
    resolver: Resolver<'db>,
    callable: CallableType<'db>,
    param: ParamAssign<'db>,
    var: VariableDecl<'db>,
    ctx: &mut BodyInferenceResult<'db>,
) {
    match param.kind(db) {
        // In an output's place, a positional argument receives the output.
        ParamAssignKind::NonFormal { value } if var.is_output(db) => {
            bind_output(db, resolver, callable, param, var, value, false, ctx);
        }
        ParamAssignKind::NonFormal { value } => {
            coerce_argument(db, resolver, param, value, var, ctx);
            check_string_argument(db, var, value, ctx);

            refuse_constant_argument(db, var, value, ctx);
            if var.is_in_out(db) || var.is_output(db) {
                refuse_input_location_target(db, value, ctx);
            }
            // A member is copied in and back, and a part is read and written
            // like any variable; a reference needs an address, which a bit
            // has not.
            if var.is_in_out(db)
                && !crate::hir_ty::layout::in_out_is_member(db, var)
                && let Some(err) = crate::hir_ty::index_graphs::refuse_part_of_wider(
                    db,
                    CallSite::from_scoped(db, &value),
                    ctx.get_type_of_expr(value),
                    crate::check::errors::e14_config::WiderAddressUse::InOut,
                )
            {
                ctx.errors.push(err.to_diagnostic(db, ctx.scope.file(db)));
            }
            if var.is_in_out(db)
                && let ExprKind::PrimaryExpr(PrimaryExpr::VariableAccess(access)) = value.expr(db)
            {
                crate::hir_ty::body::statements::refuse_edge_input_as_storage(
                    db,
                    *access,
                    crate::check::errors::e02_resolve::EdgeUse::InOut,
                    ctx,
                );
            }

            check_in_out_lvalue(db, callable, var, value, ctx);
            check_conformand_variable(db, callable, var, value, ctx);
            if let Some(err) = ctx.ref_subrange_mismatch(db, Type::new_var(db, var), value) {
                ctx.errors.push(err.to_diagnostic(db, ctx.scope.file(db)));
            }
            if let Some(err) = ctx.ref_capacity_mismatch(db, Type::new_var(db, var), value) {
                ctx.errors.push(err.to_diagnostic(db, ctx.scope.file(db)));
            }

            if var.is_in_out(db)
                && let ExprKind::PrimaryExpr(PrimaryExpr::VariableAccess(va)) = value.expr(db)
            {
                let arg_ty = ctx.type_of_variable_access_with_adjustments(db, *va);
                check_by_ref_invariance(db, resolver, var, arg_ty, value, ctx);
                check_by_ref_subrange(db, var, arg_ty, va.get_span(db), false, ctx);
            }

            ctx.variable_of_param.insert(param, var);
        }
        // `o := x` passes a value into an output, which the call never reads.
        ParamAssignKind::FormalInput {
            param: param_ident, ..
        } if var.is_output(db) => {
            ctx.errors.push(
                CallError::OutputBoundWithAssign {
                    func: callable,
                    var,
                    param: param_ident,
                }
                .to_diagnostic(db, ctx.scope.file(db)),
            );
            ctx.variable_of_param.insert(param, var);
        }
        ParamAssignKind::FormalInput { value, .. } => {
            coerce_argument(db, resolver, param, value, var, ctx);
            check_string_argument(db, var, value, ctx);

            refuse_constant_argument(db, var, value, ctx);
            if var.is_in_out(db) || var.is_output(db) {
                refuse_input_location_target(db, value, ctx);
            }
            // A member is copied in and back, and a part is read and written
            // like any variable; a reference needs an address, which a bit
            // has not.
            if var.is_in_out(db)
                && !crate::hir_ty::layout::in_out_is_member(db, var)
                && let Some(err) = crate::hir_ty::index_graphs::refuse_part_of_wider(
                    db,
                    CallSite::from_scoped(db, &value),
                    ctx.get_type_of_expr(value),
                    crate::check::errors::e14_config::WiderAddressUse::InOut,
                )
            {
                ctx.errors.push(err.to_diagnostic(db, ctx.scope.file(db)));
            }
            if var.is_in_out(db)
                && let ExprKind::PrimaryExpr(PrimaryExpr::VariableAccess(access)) = value.expr(db)
            {
                crate::hir_ty::body::statements::refuse_edge_input_as_storage(
                    db,
                    *access,
                    crate::check::errors::e02_resolve::EdgeUse::InOut,
                    ctx,
                );
            }

            check_in_out_lvalue(db, callable, var, value, ctx);
            check_conformand_variable(db, callable, var, value, ctx);
            if let Some(err) = ctx.ref_subrange_mismatch(db, Type::new_var(db, var), value) {
                ctx.errors.push(err.to_diagnostic(db, ctx.scope.file(db)));
            }
            if let Some(err) = ctx.ref_capacity_mismatch(db, Type::new_var(db, var), value) {
                ctx.errors.push(err.to_diagnostic(db, ctx.scope.file(db)));
            }

            if var.is_in_out(db)
                && let ExprKind::PrimaryExpr(PrimaryExpr::VariableAccess(va)) = value.expr(db)
            {
                let arg_ty = ctx.type_of_variable_access_with_adjustments(db, *va);
                check_by_ref_invariance(db, resolver, var, arg_ty, value, ctx);
                check_by_ref_subrange(db, var, arg_ty, va.get_span(db), false, ctx);
            }

            ctx.variable_of_param.insert(param, var);
        }
        // E0807: `=>` names where an output goes. An input or an in-out is
        // bound with `:=`.
        ParamAssignKind::FormalOutput {
            value,
            param: param_ident,
            ..
        } if !var.is_output(db) => {
            ctx.errors.push(
                CallError::InputBoundWithArrow {
                    func: callable,
                    var,
                    param: param_ident,
                }
                .to_diagnostic(db, ctx.scope.file(db)),
            );
            ctx.variable_of_param.insert(param, var);
            if !ctx.type_of_expr.contains_key(&value) {
                InferExprCtx::new(resolver).resolve_expr(db, value, ctx);
            }
        }
        ParamAssignKind::FormalOutput { value, not, .. } => {
            bind_output(db, resolver, callable, param, var, value, not, ctx);
        }
    }
}

/// `var => value`, or `value` in the place of output `var` in a positional
/// list: the call writes the output into the variable `value` names (E0805
/// when it names none), or its negation for `NOT var => value`.
#[allow(clippy::too_many_arguments)]
fn bind_output<'db>(
    db: &'db dyn WorkspaceDataBase,
    resolver: Resolver<'db>,
    callable: CallableType<'db>,
    param: ParamAssign<'db>,
    var: VariableDecl<'db>,
    value: Expr<'db>,
    not: bool,
    ctx: &mut BodyInferenceResult<'db>,
) {
    ctx.variable_of_param.insert(param, var);
    // A positional argument was typed with the call's other arguments.
    if !ctx.type_of_expr.contains_key(&value) {
        InferExprCtx::new(resolver).resolve_expr(db, value, ctx);
    }
    if ctx.get_type_of_expr(value).is_never() {
        return;
    }
    // A slice of a variable is a place the output is written into, as an
    // assignment writes it: `o => w.%X3` lands in bit 3 of `w`.
    let Some(variable) = value.variable_access(db) else {
        ctx.errors.push(
            CallError::OutputRequiresVariable {
                func: callable,
                var,
                expr: value,
            }
            .to_diagnostic(db, ctx.scope.file(db)),
        );
        return;
    };

    let lhs_typ = Type::new_var(db, var);

    // NOT negates a BOOL or a bit string, as the operator does (E0305).
    if not {
        use crate::hir_def::expressions::spec::ElementarySpec;
        let negates = matches!(
            lhs_typ.normalize(db),
            Type::Elementary(
                ElementarySpec::Bool
                    | ElementarySpec::Byte
                    | ElementarySpec::Word
                    | ElementarySpec::DWord
                    | ElementarySpec::LWord
            )
        );
        if !negates {
            ctx.errors.push(
                TypeError::UnsupportedOperator {
                    typ: lhs_typ,
                    operator: "NOT",
                    call_site: CallSite::from_scoped(db, &param),
                }
                .to_diagnostic(db, ctx.scope.file(db)),
            );
            return;
        }
    }

    crate::hir_ty::body::statements::refuse_edge_input_as_storage(
        db,
        variable,
        crate::check::errors::e02_resolve::EdgeUse::Written,
        ctx,
    );
    let call_site = CallSite::from_scoped(db, &variable);
    let rhs_typ = ctx.type_of_variable_access_with_adjustments(db, variable);

    if !var.is_in_out(db) {
        check_by_ref_subrange(db, var, rhs_typ, variable.get_span(db), true, ctx);
    }

    // A field or an element of a constant is the constant. A
    // CONSTANT variable itself is refused by `check_assignable`,
    // from the place: `arr[1]` is the variable with a subscript.
    let place_typ = ctx.get_type_of_variable_access(db, variable);
    if (var.is_in_out(db) || var.is_output(db))
        && ctx.is_constant_place(db, variable)
        && !crate::hir_ty::body::statements::is_constant_variable(db, place_typ)
    {
        ctx.errors.push(
            InitError::AssignToConstant {
                access: call_site,
                constant: ctx.constant_root(db, variable),
            }
            .to_diagnostic(db, ctx.scope.file(db)),
        );
    }

    // `o => d` writes the output INTO d, so d is the target. Checked
    // the other way, every widening binding was refused and every
    // narrowing one accepted. Reported around the OUTPUT though: the
    // caret is on `d`, so the type named is the one `d` had to hold.
    // Assignability is the place's, as for an assignment: checked
    // on the adjusted type, a struct element read as a type name
    // used as a value (E0317).
    if place_typ.check_assignable(db, call_site, ctx) {
        // An `ARRAY[*]` output is written into an array of any bounds.
        let binds = match var.conformand(db) {
            Some(conformand) => {
                rhs_typ.is_never()
                    || crate::hir_ty::infer::coerce::ArrayArgument::of(db, rhs_typ).is_some_and(
                        |arg| crate::hir_ty::infer::coerce::binds_conformand(db, conformand, &arg),
                    )
            }
            None => rhs_typ
                .coerce_with_type(db, lhs_typ, None, resolver)
                .is_ok(),
        };
        if !binds {
            ctx.errors.push(
                TypeError::NotAssignable {
                    base_target: lhs_typ,
                    lhs: lhs_typ,
                    rhs: rhs_typ,
                    adjustment: None,
                    expr: call_site,
                    suggest_cast: false,
                }
                .to_diagnostic(db, ctx.scope.file(db)),
            );
        } else {
            // The output is copied whole over the target, as by an
            // assignment (E1427).
            crate::hir_ty::body::statements::check_copy_keeps_location(db, rhs_typ, call_site, ctx);
        }
    }
}

/// An argument's value converted to its input, except `g(a /= b)` for a
/// BOOL one: E0033 offers `<>` there, and the value alone is no mismatch.
fn coerce_argument<'db>(
    db: &'db dyn WorkspaceDataBase,
    resolver: Resolver<'db>,
    param: ParamAssign<'db>,
    value: Expr<'db>,
    var: VariableDecl<'db>,
    ctx: &mut BodyInferenceResult<'db>,
) {
    if param.divided(db).is_some() && takes_a_bool(db, var) {
        let mut infer = InferExprCtx::new(resolver);
        if !ctx.type_of_expr.contains_key(&value) {
            infer.resolve_expr(db, value, ctx);
        }
        infer.check_expr(db, value, ctx);
        return;
    }
    coerce_with_var_target(db, resolver, value, var, ctx);
}

fn coerce_with_var_target<'db>(
    db: &'db dyn WorkspaceDataBase,
    resolver: Resolver<'db>,
    expr: Expr<'db>,
    var: VariableDecl<'db>,
    ctx: &mut BodyInferenceResult<'db>,
) {
    let mut caller_infer_ctx = InferExprCtx::new(resolver);
    // Only resolve if not already resolved (e.g. by infer_generic_types_from_args).
    // Re-resolving causes stale adjustments to corrupt the walk.
    if !ctx.type_of_expr.contains_key(&expr) {
        caller_infer_ctx.resolve_expr(db, expr, ctx);
    }
    caller_infer_ctx.check_expr(db, expr, ctx);

    // An `ARRAY[*]` takes an array of any bounds, which no assignment does,
    // and a row of one: what a bracket leaving dimensions names.
    if let Some(conformand) = var.conformand(db) {
        let arg = ctx.type_of_expr_with_adjustments(db, expr);
        let argument = match argument_row(db, expr, ctx) {
            Some(row) => Some(crate::hir_ty::infer::coerce::ArrayArgument::row(db, row)),
            None => crate::hir_ty::infer::coerce::ArrayArgument::of(db, arg),
        };
        let binds = argument.is_some_and(|argument| {
            crate::hir_ty::infer::coerce::binds_conformand(db, conformand, &argument)
        });
        if !arg.is_never() && !binds {
            let param = Type::new_var(db, var);
            ctx.errors.push(
                TypeError::NotAssignable {
                    suggest_cast: false,
                    base_target: param,
                    lhs: param,
                    rhs: arg,
                    adjustment: None,
                    expr: CallSite::from_scoped(db, &expr),
                }
                .to_diagnostic(db, ctx.scope.file(db)),
            );
        }
        return;
    }

    if let Err(e) = caller_infer_ctx.coerce_var_decl_with_expr(db, var, expr, ctx) {
        let base_target = Type::new_var(db, var);
        ctx.errors.push(
            TypeError::NotAssignable {
                suggest_cast: true,
                base_target,
                lhs: e.expected,
                rhs: e.actual,
                adjustment: e.adjustment,
                expr: CallSite::from_scoped(db, &expr),
            }
            .to_diagnostic(db, ctx.scope.file(db)),
        );
    }
}

/// E0817: an `ARRAY[*]` VAR_INPUT is connected to a variable, or a row of
/// one, whose bounds it takes. A VAR_IN_OUT is E0806's.
fn check_conformand_variable<'db>(
    db: &'db dyn WorkspaceDataBase,
    callable: CallableType<'db>,
    var: VariableDecl<'db>,
    value: Expr<'db>,
    ctx: &mut BodyInferenceResult<'db>,
) {
    if var.conformand(db).is_none()
        || var.is_in_out(db)
        || matches!(
            value.expr(db),
            ExprKind::PrimaryExpr(PrimaryExpr::VariableAccess(_))
        )
        || ctx.type_of_expr_with_adjustments(db, value).is_never()
    {
        return;
    }
    ctx.errors.push(
        CallError::ConformandRequiresVariable {
            func: callable,
            var,
            expr: value,
        }
        .to_diagnostic(db, ctx.scope.file(db)),
    );
}

/// The row `expr` names, when it is a path ending in a bracket that leaves
/// dimensions of a multi-dimensional array: `m[i]` of `m : ARRAY[1..3,
/// 1..4] OF INT`. Only an `ARRAY[*]` argument is one (E0510 elsewhere).
pub(crate) fn argument_row<'db>(
    db: &'db dyn WorkspaceDataBase,
    expr: Expr<'db>,
    ctx: &BodyInferenceResult<'db>,
) -> Option<crate::hir_ty::body::IndexedArray<'db>> {
    let path = argument_path(db, expr)?;
    ctx.indexed_arrays
        .get(&path)
        .copied()
        .filter(|indexed| indexed.is_partial(db))
}

/// The path an argument names, when it is a variable access.
fn argument_path<'db>(
    db: &'db dyn WorkspaceDataBase,
    expr: Expr<'db>,
) -> Option<crate::hir_def::expressions::expression::PathExpr<'db>> {
    use crate::hir_def::expressions::expression::VariableAccessKind;
    let ExprKind::PrimaryExpr(PrimaryExpr::VariableAccess(access)) = expr.expr(db) else {
        return None;
    };
    match access.kind(db) {
        VariableAccessKind::Symbolic(begin) => begin.expr(db),
        VariableAccessKind::Direct(_) => None,
    }
}

/// Result of resolving a single parameter against a callable's signature.
pub enum ParamMatch<'db> {
    /// Positional or named param matched a variable declaration.
    Matched(ParamAssign<'db>, VariableDecl<'db>),
    /// Matched a variadic parameter, with the variadic position (1-indexed).
    Variadic(ParamAssign<'db>, VariableDecl<'db>, usize),
    /// No match - error already emitted.
    Error,
}

/// Every parameter bindable at a call site of `callable`, by caseless name,
/// in binding order.
///
/// For an FB this is the flattened `EXTENDS` view — [`instance_members`]
/// filtered to Input/Output/InOut, base parameters first — because a call
/// site binds inherited parameters too. Reading only the scope's own
/// `def_map` left them unknown here: naming one was E0803, and omitting an
/// inherited VAR_IN_OUT went unreported. Transient on purpose: the chain
/// walk is already memoized in `instance_members`, so this is a re-keying,
/// not a query.
pub fn call_site_params<'db>(
    db: &'db dyn WorkspaceDataBase,
    callable: CallableType<'db>,
) -> FxIndexMap<Ident, VariableDecl<'db>> {
    match callable {
        CallableType::FunctionBlock(fb) => instance_members(db, Pou::FunctionBlock(fb))
            .iter()
            .filter(|m| m.var.is_input(db) || m.var.is_output(db) || m.var.is_in_out(db))
            .map(|m| (m.var.name(db), m.var))
            .collect(),
        _ => callable.def_map(db).local_variables.clone(),
    }
}

/// Resolve a list of parameters against a callable's signature.
///
/// Handles positional/named param resolution, variadic parameters, duplicate
/// detection, and emits errors for unknown params.
pub fn resolve_params<'db>(
    db: &'db dyn WorkspaceDataBase,
    params: &[ParamAssign<'db>],
    callable: CallableType<'db>,
    formals: &FxIndexMap<Ident, VariableDecl<'db>>,
    errors: &mut Vec<IdeDiagnostic>,
) -> Vec<ParamMatch<'db>> {
    let mut results = vec![];
    let mut seen: FxHashMap<Ident, ParamAssign<'db>> = FxHashMap::default();
    let mut formal_idx = 0;
    let mut variadic_count = 0;

    let has_variadic = formals.values().any(|v| v.variadic(db));

    // Pre-collect named parameter idents so positional args skip them
    let named_params: FxHashSet<_> = params
        .iter()
        .filter_map(|p| match p.kind(db) {
            ParamAssignKind::FormalInput { param, .. } => Some(param.ident(db)),
            ParamAssignKind::FormalOutput { param, .. } => Some(param.ident(db)),
            _ => None,
        })
        .collect();

    for parameter in params {
        // Where the call is written, which need not be where the callee is.
        let file = parameter.scope_id(db).file(db);
        match parameter.kind(db) {
            ParamAssignKind::NonFormal { value } => {
                // Skip parameters already filled by named arguments
                while formal_idx < formals.len() {
                    if let Some((name, _)) = formals.get_index(formal_idx)
                        && named_params.contains(name)
                    {
                        formal_idx += 1;
                        continue;
                    }
                    break;
                }

                let var = formals.values().nth(formal_idx);

                // If past the last param, check if a variadic param exists
                let var = var.or_else(|| {
                    if has_variadic {
                        formals.values().rev().find(|v| v.variadic(db))
                    } else {
                        None
                    }
                });

                if let Some(var) = var {
                    if var.variadic(db) {
                        variadic_count += 1;
                        results.push(ParamMatch::Variadic(*parameter, *var, variadic_count));
                    } else {
                        results.push(ParamMatch::Matched(*parameter, *var));
                        formal_idx += 1;
                    }
                } else {
                    // Past the last parameter: the arg count already exceeds
                    // the callable's, which the caller reported as E0801 —
                    // a per-argument error here would restate it.
                    results.push(ParamMatch::Error);
                    formal_idx += 1;
                }
            }
            ParamAssignKind::FormalInput { param, .. } => {
                if let Some(prev) = seen.insert(param.ident(db), *parameter) {
                    errors.push(
                        DuplicateError::Parameter {
                            param_1: prev,
                            param_2: *parameter,
                            name: param.with_case,
                        }
                        .to_diagnostic(db, file),
                    );
                    results.push(ParamMatch::Error);
                    continue;
                }

                if let Some(var) = formals.get(&param.ident(db)) {
                    results.push(ParamMatch::Matched(*parameter, *var));
                } else {
                    errors.push(
                        CallError::UnknownInputParameter {
                            func: callable,
                            param,
                        }
                        .to_diagnostic(db, file),
                    );
                    results.push(ParamMatch::Error);
                }
            }
            ParamAssignKind::FormalOutput { param, .. } => {
                if let Some(prev) = seen.insert(param.ident(db), *parameter) {
                    errors.push(
                        DuplicateError::Parameter {
                            param_1: prev,
                            param_2: *parameter,
                            name: param.with_case,
                        }
                        .to_diagnostic(db, file),
                    );
                    results.push(ParamMatch::Error);
                    continue;
                }

                if let Some(var) = formals.get(&param.ident(db)) {
                    results.push(ParamMatch::Matched(*parameter, *var));
                } else {
                    errors.push(
                        CallError::UnknownOutputParameter {
                            func: callable,
                            param,
                        }
                        .to_diagnostic(db, file),
                    );
                    results.push(ParamMatch::Error);
                }
            }
        }
    }

    results
}
