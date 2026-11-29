// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! Single-pass statement visitor that dispatches to all statement-walking lint rules.
//!
//! Instead of each lint walking the entire statement tree independently,
//! this module walks once and calls into the relevant checkers at each node.

use db::{WorkspaceDataBase, config_file::LinterConfig};
use hir::{
    hir_def::{
        expressions::{
            expression::{Expr, VariableAccess},
            statement::{Stmt, StmtKind},
        },
        pous::{pou::Pou, variable::VariableDecl},
        scope::{ScopeId, ScopeKind},
        semantic_index::get_scope,
    },
    hir_ty::body::ScopeInference,
};
use ide_diagnostic::IdeDiagnostic;

use super::{
    aggregate_copy, bool_comparison, collapsible_if, constant_condition, constant_loop_bounds,
    default_for_step, duplicate_case, empty_case_branch, empty_if_branch, empty_loop_body,
    endless_loop, external_mutation, float_equality, identical_sub_expr, identity_operation,
    input_assignment, loop_var_modified, missing_input_param, missing_return,
    mixed_boolean_operators, negated_comparison, negated_condition, redundant_not, run_lint,
    self_assignment, self_comparison, string_truncation, sub_self, time_equality, transient_copy,
    uninitialized_output, unnecessary_else, unnecessary_parens, yoda_condition,
};

/// The statements of a scope's body: a FUNCTION's, a FUNCTION_BLOCK's, a
/// METHOD's or a PROGRAM's.
pub(crate) fn body_statements<'db>(
    db: &'db dyn WorkspaceDataBase,
    scope: ScopeId<'db>,
) -> Option<&'db [Stmt<'db>]> {
    match get_scope(db, scope).kind {
        ScopeKind::Pou(Pou::Function(f)) => Some(f.statements(db)),
        ScopeKind::Pou(Pou::FunctionBlock(fb)) => Some(fb.statements(db)),
        ScopeKind::MethodDecl(m) => Some(m.stmts(db)),
        ScopeKind::Program(program) => Some(program.statements(db)),
        _ => None,
    }
}

/// Run all statement-walking lints in a single pass over the statement tree.
pub fn check<'db>(
    db: &'db dyn WorkspaceDataBase,
    config: &LinterConfig,
    scope: ScopeId<'db>,
    body: ScopeInference<'db>,
    diagnostics: &mut Vec<IdeDiagnostic>,
) {
    let Some(statements) = body_statements(db, scope) else {
        return;
    };

    let mut ctx = VisitorCtx {
        input_assignment: crate::rules::is_enabled(config, input_assignment::NAME),
        aggregate_copy: crate::rules::is_enabled(config, aggregate_copy::NAME),
        self_assignment: crate::rules::is_enabled(config, self_assignment::NAME),
        string_truncation: crate::rules::is_enabled(config, string_truncation::NAME),
        transient_copy: crate::rules::is_enabled(config, transient_copy::NAME),
        collapsible_if: crate::rules::is_enabled(config, collapsible_if::NAME),
        empty_if_branch: crate::rules::is_enabled(config, empty_if_branch::NAME),
        empty_loop_body: crate::rules::is_enabled(config, empty_loop_body::NAME),
        endless_loop: crate::rules::is_enabled(config, endless_loop::NAME),
        external_mutation: crate::rules::is_enabled(config, external_mutation::NAME),
        constant_condition: crate::rules::is_enabled(config, constant_condition::NAME),
        constant_loop_bounds: crate::rules::is_enabled(config, constant_loop_bounds::NAME),
        unnecessary_else: crate::rules::is_enabled(config, unnecessary_else::NAME),
        uninitialized_output: crate::rules::is_enabled(config, uninitialized_output::NAME),
        negated_condition: crate::rules::is_enabled(config, negated_condition::NAME),
        missing_input_param: crate::rules::is_enabled(config, missing_input_param::NAME),
        missing_return: crate::rules::is_enabled(config, missing_return::NAME),
        bool_comparison: crate::rules::is_enabled(config, bool_comparison::NAME),
        float_equality: crate::rules::is_enabled(config, float_equality::NAME),
        time_equality: crate::rules::is_enabled(config, time_equality::NAME),
        mixed_boolean_operators: crate::rules::is_enabled(config, mixed_boolean_operators::NAME),
        self_comparison: crate::rules::is_enabled(config, self_comparison::NAME),
        identical_sub_expr: crate::rules::is_enabled(config, identical_sub_expr::NAME),
        identity_operation: crate::rules::is_enabled(config, identity_operation::NAME),
        redundant_not: crate::rules::is_enabled(config, redundant_not::NAME),
        sub_self: crate::rules::is_enabled(config, sub_self::NAME),
        negated_comparison: crate::rules::is_enabled(config, negated_comparison::NAME),
        duplicate_case: crate::rules::is_enabled(config, duplicate_case::NAME),
        empty_case_branch: crate::rules::is_enabled(config, empty_case_branch::NAME),
        default_for_step: crate::rules::is_enabled(config, default_for_step::NAME),
        loop_var_modified: crate::rules::is_enabled(config, loop_var_modified::NAME),
        unnecessary_parens: crate::rules::is_enabled(config, unnecessary_parens::NAME),
        yoda_condition: crate::rules::is_enabled(config, yoda_condition::NAME),
        written_inputs: Default::default(),
    };

    if !ctx.any_enabled() {
        return;
    }
    if ctx.missing_input_param {
        ctx.written_inputs = missing_input_param::written_inputs(db, body, statements);
    }

    let mut return_assigned = false;

    let mut active_loop_vars: Vec<(VariableDecl<'db>, VariableAccess<'db>)> = Vec::new();
    visit_statements(
        db,
        body,
        &ctx,
        scope,
        statements,
        diagnostics,
        &mut active_loop_vars,
        &mut return_assigned,
    );

    // Post-walk: missing return
    if ctx.missing_return {
        run_lint(missing_return::NAME, diagnostics, |d| {
            missing_return::check_result(db, body, scope, return_assigned, d)
        });
    }

    if ctx.uninitialized_output {
        let mut written = uninitialized_output::written(db, body, statements);
        written.extend(uninitialized_output::written_by_methods(db, scope));
        run_lint(uninitialized_output::NAME, diagnostics, |d| {
            uninitialized_output::check_outputs(db, scope, &written, d)
        });
    }
}

struct VisitorCtx<'db> {
    aggregate_copy: bool,
    input_assignment: bool,
    self_assignment: bool,
    string_truncation: bool,
    transient_copy: bool,
    collapsible_if: bool,
    empty_if_branch: bool,
    empty_loop_body: bool,
    endless_loop: bool,
    external_mutation: bool,
    constant_condition: bool,
    constant_loop_bounds: bool,
    unnecessary_else: bool,
    uninitialized_output: bool,
    negated_condition: bool,
    missing_input_param: bool,
    missing_return: bool,
    bool_comparison: bool,
    float_equality: bool,
    time_equality: bool,
    mixed_boolean_operators: bool,
    self_comparison: bool,
    identical_sub_expr: bool,
    redundant_not: bool,
    identity_operation: bool,
    sub_self: bool,
    negated_comparison: bool,
    duplicate_case: bool,
    empty_case_branch: bool,
    default_for_step: bool,
    loop_var_modified: bool,
    unnecessary_parens: bool,
    yoda_condition: bool,
    /// The inputs the body writes through an instance, for
    /// `missing_input_param`.
    written_inputs: missing_input_param::WrittenInputs<'db>,
}

impl VisitorCtx<'_> {
    fn any_enabled(&self) -> bool {
        self.aggregate_copy
            || self.input_assignment
            || self.self_assignment
            || self.string_truncation
            || self.transient_copy
            || self.collapsible_if
            || self.empty_if_branch
            || self.empty_loop_body
            || self.endless_loop
            || self.external_mutation
            || self.constant_condition
            || self.constant_loop_bounds
            || self.unnecessary_else
            || self.uninitialized_output
            || self.negated_condition
            || self.missing_input_param
            || self.missing_return
            || self.bool_comparison
            || self.float_equality
            || self.time_equality
            || self.mixed_boolean_operators
            || self.self_comparison
            || self.identical_sub_expr
            || self.redundant_not
            || self.identity_operation
            || self.sub_self
            || self.negated_comparison
            || self.duplicate_case
            || self.empty_case_branch
            || self.default_for_step
            || self.loop_var_modified
            || self.unnecessary_parens
            || self.yoda_condition
    }

    fn any_expr_lint(&self) -> bool {
        self.bool_comparison
            || self.constant_condition
            || self.float_equality
            || self.time_equality
            || self.mixed_boolean_operators
            || self.self_comparison
            || self.identical_sub_expr
            || self.redundant_not
            || self.identity_operation
            || self.sub_self
            || self.negated_comparison
            || self.unnecessary_parens
            || self.yoda_condition
    }
}

/// Recursively walk an expression tree and run all expression-level lints at each node.
/// Each lint only checks the current node - the recursion is handled here.
fn check_expr_lints<'db>(
    db: &'db dyn WorkspaceDataBase,
    body: ScopeInference<'db>,
    ctx: &VisitorCtx<'db>,
    expr: &Expr<'db>,
    diagnostics: &mut Vec<IdeDiagnostic>,
) {
    use hir::hir_def::expressions::expression::{ExprKind, PrimaryExpr};

    if !ctx.any_expr_lint() {
        return;
    }

    // Run all lints on the current node
    if ctx.bool_comparison {
        run_lint(bool_comparison::NAME, diagnostics, |d| {
            bool_comparison::check_node(db, expr, d)
        });
    }
    if ctx.constant_condition {
        run_lint(constant_condition::NAME, diagnostics, |d| {
            constant_condition::check_comparison(db, body, expr, d)
        });
    }
    if ctx.float_equality {
        run_lint(float_equality::NAME, diagnostics, |d| {
            float_equality::check_node(db, body, expr, d)
        });
    }
    if ctx.time_equality {
        run_lint(time_equality::NAME, diagnostics, |d| {
            time_equality::check_node(db, body, expr, d)
        });
    }
    if ctx.mixed_boolean_operators {
        run_lint(mixed_boolean_operators::NAME, diagnostics, |d| {
            mixed_boolean_operators::check_node(db, expr, d)
        });
    }
    if ctx.self_comparison {
        run_lint(self_comparison::NAME, diagnostics, |d| {
            self_comparison::check_node(db, body, expr, d)
        });
    }
    if ctx.identical_sub_expr {
        run_lint(identical_sub_expr::NAME, diagnostics, |d| {
            identical_sub_expr::check_node(db, body, expr, d)
        });
    }
    if ctx.redundant_not {
        run_lint(redundant_not::NAME, diagnostics, |d| {
            redundant_not::check_node(db, expr, d)
        });
    }
    if ctx.identity_operation {
        run_lint(identity_operation::NAME, diagnostics, |d| {
            identity_operation::check_node(db, expr, d)
        });
    }
    if ctx.sub_self {
        run_lint(sub_self::NAME, diagnostics, |d| {
            sub_self::check_node(db, body, expr, d)
        });
    }
    if ctx.negated_comparison {
        run_lint(negated_comparison::NAME, diagnostics, |d| {
            negated_comparison::check_node(db, expr, d)
        });
    }
    if ctx.unnecessary_parens {
        run_lint(unnecessary_parens::NAME, diagnostics, |d| {
            unnecessary_parens::check_node(db, expr, d)
        });
    }
    if ctx.yoda_condition {
        run_lint(yoda_condition::NAME, diagnostics, |d| {
            yoda_condition::check_node(db, expr, d)
        });
    }

    // Recurse into sub-expressions (single place for all lints)
    match expr.expr(db) {
        ExprKind::AddOperator { left, right, .. }
        | ExprKind::MultOperator { left, right, .. }
        | ExprKind::BooleanOperator { left, right, .. }
        | ExprKind::ComparisonOperator { left, right, .. }
        | ExprKind::PowerOperator { left, right } => {
            check_expr_lints(db, body, ctx, left, diagnostics);
            check_expr_lints(db, body, ctx, right, diagnostics);
        }
        ExprKind::UnaryOperator { expr, .. } | ExprKind::PackElement { index: expr, .. } => {
            check_expr_lints(db, body, ctx, expr, diagnostics);
        }
        ExprKind::PrimaryExpr(PrimaryExpr::ParenthesizedExpr { expr }) => {
            check_expr_lints(db, body, ctx, expr, diagnostics);
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn visit_statements<'db>(
    db: &'db dyn WorkspaceDataBase,
    body: ScopeInference<'db>,
    ctx: &VisitorCtx<'db>,
    scope: ScopeId<'db>,
    stmts: &[Stmt<'db>],
    diagnostics: &mut Vec<IdeDiagnostic>,
    active_loop_vars: &mut Vec<(VariableDecl<'db>, VariableAccess<'db>)>,
    return_assigned: &mut bool,
) {
    for stmt in stmts {
        match stmt.stmt(db) {
            // Every place of a chain is written: `a := b := e` is two
            // assignments, `b := e` and `a := b`, and `a += b := e` writes
            // `a` the operation `a + b`.
            StmtKind::Assignment {
                vars,
                target,
                operations,
                ..
            } => {
                check_expr_lints(db, body, ctx, target, diagnostics);
                for operation in operations.iter().flatten() {
                    check_expr_lints(db, body, ctx, operation, diagnostics);
                }
                if ctx.input_assignment {
                    run_lint(input_assignment::NAME, diagnostics, |d| {
                        for var in vars {
                            input_assignment::check_assignment(db, body, *var, d);
                        }
                    });
                }
                if ctx.external_mutation {
                    run_lint(external_mutation::NAME, diagnostics, |d| {
                        for var in vars {
                            external_mutation::check_assignment(db, body, *var, d);
                        }
                    });
                }
                if ctx.self_assignment {
                    run_lint(self_assignment::NAME, diagnostics, |d| {
                        self_assignment::check_chain(db, body, *stmt, vars, operations, *target, d)
                    });
                }
                // One value is copied into each place: one report says it.
                if ctx.aggregate_copy
                    && let Some(var) = vars.last()
                {
                    run_lint(aggregate_copy::NAME, diagnostics, |d| {
                        aggregate_copy::check_assignment(db, body, *stmt, *var, d)
                    });
                }
                if ctx.string_truncation {
                    run_lint(string_truncation::NAME, diagnostics, |d| {
                        string_truncation::check_chain(db, body, vars, operations, target, d)
                    });
                }
                if ctx.transient_copy {
                    run_lint(transient_copy::NAME, diagnostics, |d| {
                        transient_copy::check_chain(db, body, vars, operations, target, d)
                    });
                }
                if ctx.loop_var_modified {
                    run_lint(loop_var_modified::NAME, diagnostics, |d| {
                        for var in vars {
                            loop_var_modified::check_assignment(
                                db,
                                body,
                                *var,
                                active_loop_vars,
                                d,
                            );
                        }
                    });
                }
                if ctx.missing_return
                    && !*return_assigned
                    && vars
                        .iter()
                        .any(|var| missing_return::check_assignment(body, *var))
                {
                    *return_assigned = true;
                }
            }
            StmtKind::If {
                condition,
                then,
                else_if,
                else_,
            } => {
                check_expr_lints(db, body, ctx, condition, diagnostics);
                if ctx.constant_condition {
                    run_lint(constant_condition::NAME, diagnostics, |d| {
                        constant_condition::check_condition(db, condition, "IF", d)
                    });
                }
                if let Some(stmts) = then {
                    visit_statements(
                        db,
                        body,
                        ctx,
                        scope,
                        stmts,
                        diagnostics,
                        active_loop_vars,
                        return_assigned,
                    );
                }
                for (cond, stmts) in else_if {
                    check_expr_lints(db, body, ctx, cond, diagnostics);
                    if ctx.constant_condition {
                        run_lint(constant_condition::NAME, diagnostics, |d| {
                            constant_condition::check_condition(db, cond, "ELSIF", d)
                        });
                    }
                    visit_statements(
                        db,
                        body,
                        ctx,
                        scope,
                        stmts,
                        diagnostics,
                        active_loop_vars,
                        return_assigned,
                    );
                }
                if let Some(stmts) = else_ {
                    visit_statements(
                        db,
                        body,
                        ctx,
                        scope,
                        stmts,
                        diagnostics,
                        active_loop_vars,
                        return_assigned,
                    );
                }
                if ctx.unnecessary_else {
                    run_lint(unnecessary_else::NAME, diagnostics, |d| {
                        unnecessary_else::check_if(db, *stmt, then, else_if, else_, d)
                    });
                }
                if ctx.negated_condition && else_if.is_empty() {
                    run_lint(negated_condition::NAME, diagnostics, |d| {
                        negated_condition::check_if(db, condition, then, else_, d)
                    });
                }
                if ctx.collapsible_if {
                    run_lint(collapsible_if::NAME, diagnostics, |d| {
                        collapsible_if::check_if(db, *stmt, condition, then, else_if, else_, d)
                    });
                }
                if ctx.empty_if_branch {
                    run_lint(empty_if_branch::NAME, diagnostics, |d| {
                        empty_if_branch::check_if(db, *stmt, condition, then, else_if, else_, d)
                    });
                }
            }
            StmtKind::While {
                condition,
                body: loop_body,
            } => {
                check_expr_lints(db, body, ctx, condition, diagnostics);
                if ctx.constant_condition {
                    run_lint(constant_condition::NAME, diagnostics, |d| {
                        constant_condition::check_condition(db, condition, "WHILE", d)
                    });
                }
                if ctx.empty_loop_body {
                    run_lint(empty_loop_body::NAME, diagnostics, |d| {
                        empty_loop_body::check_while(db, condition, loop_body, d)
                    });
                }
                if ctx.endless_loop {
                    run_lint(endless_loop::NAME, diagnostics, |d| {
                        endless_loop::check_loop(db, body, scope, condition, loop_body, d)
                    });
                }
                visit_statements(
                    db,
                    body,
                    ctx,
                    scope,
                    loop_body,
                    diagnostics,
                    active_loop_vars,
                    return_assigned,
                );
            }
            StmtKind::For {
                body: loop_body,
                start,
                end,
                step,
                control_variable,
            } => {
                let pushed = if ctx.loop_var_modified {
                    if let Some(decl) =
                        loop_var_modified::resolve_control_var(db, body, *control_variable)
                    {
                        active_loop_vars.push((decl, *control_variable));
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                visit_statements(
                    db,
                    body,
                    ctx,
                    scope,
                    loop_body,
                    diagnostics,
                    active_loop_vars,
                    return_assigned,
                );
                if pushed {
                    active_loop_vars.pop();
                }
                check_expr_lints(db, body, ctx, start, diagnostics);
                check_expr_lints(db, body, ctx, end, diagnostics);
                if ctx.constant_loop_bounds {
                    run_lint(constant_loop_bounds::NAME, diagnostics, |d| {
                        constant_loop_bounds::check(db, start, end, d);
                    });
                }
                if ctx.empty_loop_body {
                    run_lint(empty_loop_body::NAME, diagnostics, |d| {
                        empty_loop_body::check_for(db, *stmt, loop_body, d)
                    });
                }
                if let Some(step) = step {
                    check_expr_lints(db, body, ctx, step, diagnostics);
                    if ctx.default_for_step {
                        run_lint(default_for_step::NAME, diagnostics, |d| {
                            default_for_step::check_step(db, step, d)
                        });
                    }
                }
            }
            StmtKind::Repeat {
                condition,
                body: loop_body,
            } => {
                check_expr_lints(db, body, ctx, condition, diagnostics);
                if ctx.constant_condition {
                    run_lint(constant_condition::NAME, diagnostics, |d| {
                        constant_condition::check_condition(db, condition, "UNTIL", d)
                    });
                }
                if ctx.empty_loop_body {
                    run_lint(empty_loop_body::NAME, diagnostics, |d| {
                        empty_loop_body::check_repeat(db, condition, loop_body, d)
                    });
                }
                if ctx.endless_loop {
                    run_lint(endless_loop::NAME, diagnostics, |d| {
                        endless_loop::check_loop(db, body, scope, condition, loop_body, d)
                    });
                }
                visit_statements(
                    db,
                    body,
                    ctx,
                    scope,
                    loop_body,
                    diagnostics,
                    active_loop_vars,
                    return_assigned,
                );
            }
            StmtKind::Try {
                body: stmts,
                catch,
                finally,
            } => {
                // The variable a __CATCH names is written the message: an
                // assignment's left side, for the rules that look at one.
                if let Some(var) = catch.as_ref().and_then(|catch| catch.variable) {
                    if ctx.input_assignment {
                        run_lint(input_assignment::NAME, diagnostics, |d| {
                            input_assignment::check_assignment(db, body, var, d)
                        });
                    }
                    if ctx.external_mutation {
                        run_lint(external_mutation::NAME, diagnostics, |d| {
                            external_mutation::check_assignment(db, body, var, d)
                        });
                    }
                    if ctx.loop_var_modified {
                        run_lint(loop_var_modified::NAME, diagnostics, |d| {
                            loop_var_modified::check_assignment(db, body, var, active_loop_vars, d)
                        });
                    }
                    if ctx.missing_return
                        && !*return_assigned
                        && missing_return::check_assignment(body, var)
                    {
                        *return_assigned = true;
                    }
                }
                let bodies = [
                    Some(stmts),
                    catch.as_ref().map(|catch| &catch.body),
                    finally.as_ref(),
                ];
                for stmts in bodies.into_iter().flatten() {
                    visit_statements(
                        db,
                        body,
                        ctx,
                        scope,
                        stmts,
                        diagnostics,
                        active_loop_vars,
                        return_assigned,
                    );
                }
            }
            StmtKind::Case {
                condition,
                cases,
                else_,
            } => {
                check_expr_lints(db, body, ctx, condition, diagnostics);
                if ctx.duplicate_case {
                    run_lint(duplicate_case::NAME, diagnostics, |d| {
                        duplicate_case::check_case(db, body, cases, d)
                    });
                }
                if ctx.empty_case_branch {
                    run_lint(empty_case_branch::NAME, diagnostics, |d| {
                        empty_case_branch::check_case(db, cases, d)
                    });
                }
                for (_, stmts) in cases {
                    visit_statements(
                        db,
                        body,
                        ctx,
                        scope,
                        stmts,
                        diagnostics,
                        active_loop_vars,
                        return_assigned,
                    );
                }
                if let Some(stmts) = else_ {
                    visit_statements(
                        db,
                        body,
                        ctx,
                        scope,
                        stmts,
                        diagnostics,
                        active_loop_vars,
                        return_assigned,
                    );
                }
            }
            StmtKind::FuncCall(call) if ctx.missing_input_param || ctx.transient_copy => {
                if ctx.missing_input_param {
                    run_lint(missing_input_param::NAME, diagnostics, |d| {
                        missing_input_param::check_func_call(
                            db,
                            body,
                            *stmt,
                            *call,
                            &ctx.written_inputs,
                            d,
                        )
                    });
                }
                if ctx.transient_copy {
                    run_lint(transient_copy::NAME, diagnostics, |d| {
                        transient_copy::check_call(db, body, *call, d)
                    });
                }
            }
            StmtKind::WasmPragma(decl)
                if ctx.missing_return
                    && !*return_assigned
                    && missing_return::check_pragma(db, decl, scope) =>
            {
                *return_assigned = true;
            }
            _ => {}
        }
    }
}
