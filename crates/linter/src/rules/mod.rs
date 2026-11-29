// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use auto_lsp::default::db::file::File;
use db::{
    WorkspaceDataBase,
    config_file::{LinterConfig, Select},
};
use hir::{
    HirNodeInfo,
    hir_def::{
        namespace::NamespaceDecl,
        pous::pou::Pou,
        scope::{ScopeId, ScopeKind},
        semantic_index::{get_scope, semantic_index},
        using::Using,
    },
    hir_ty::calls::CallGraph,
};
use ide_diagnostic::IdeDiagnostic;

pub(crate) mod accesses;
pub mod address_in_body;
pub mod aggregate_copy;
pub mod allow;
pub mod bool_comparison;
pub mod case_without_else;
pub mod collapsible_if;
pub mod commented_out_code;
pub mod constant_condition;
pub mod constant_loop_bounds;
pub mod constant_overflow;
pub mod dead_code;
pub mod default_for_step;
pub mod division_by_zero;
pub mod double_writer;
pub mod duplicate_case;
pub mod duplicate_configuration;
pub mod duplicate_namespace;
pub mod duplicate_var_section;
pub mod effectless_statement;
pub mod empty_body;
pub mod empty_case_branch;
pub mod empty_if_branch;
pub mod empty_loop_body;
pub mod empty_type;
pub mod endless_loop;
pub mod external_mutation;
pub mod float_equality;
pub mod for_loop_step_sign;
pub mod global_without_external;
pub mod identical_sub_expr;
pub mod identity_operation;
pub mod in_out_alias;
pub mod input_assignment;
pub mod instance_in_function;
pub mod invalid_pragma;
pub mod latin1_escape;
pub mod loop_var_after_loop;
pub mod loop_var_modified;
pub mod method_shadows_member;
pub mod missing_input_param;
pub mod missing_return;
pub mod mixed_boolean_operators;
pub mod must_call_conditional;
pub mod must_call_violation;
pub mod name_case;
pub mod negated_comparison;
pub mod negated_condition;
pub mod negative_radix_literal;
pub mod once_violation;
pub mod positional_output;
pub mod recursion;
pub mod redundant_not;
pub mod self_assignment;
pub mod self_comparison;
pub mod self_shadowing;
pub mod shadowing_variable;
pub mod single_element_array;
pub mod stmt_visitor;
pub mod string_truncation;
pub mod sub_self;
pub mod task_runs_block;
pub mod time_equality;
pub mod transient_copy;
pub mod uninitialized_output;
pub mod unnecessary_else;
pub mod unnecessary_parens;
pub mod unused_import;
pub mod unused_pou;
pub mod unused_return_type;
pub mod unused_variable;
pub mod var_could_be_temp;
pub mod variable_method_name;
pub mod warn_pragma;
pub mod yoda_condition;

/// The rules that report a matter of style: code that does what it says,
/// and reads better written another way. They report at hint severity
/// (L03xx), and `Select::Recommended` leaves them out.
pub const STYLE_RULE_NAMES: &[&str] = &[
    duplicate_var_section::NAME,
    duplicate_namespace::NAME,
    duplicate_configuration::NAME,
    negated_condition::NAME,
    negated_comparison::NAME,
    bool_comparison::NAME,
    redundant_not::NAME,
    unnecessary_else::NAME,
    default_for_step::NAME,
    unnecessary_parens::NAME,
    collapsible_if::NAME,
    yoda_condition::NAME,
    positional_output::NAME,
    mixed_boolean_operators::NAME,
    name_case::NAME,
    task_runs_block::NAME,
    var_could_be_temp::NAME,
    commented_out_code::NAME,
];

/// Whether `Select::Recommended` runs `name`: every rule but the style ones,
/// so a probable bug (a warning) and a likely mistake (an info) are reported
/// in a workspace that says nothing about linting.
pub fn is_recommended(name: &str) -> bool {
    !STYLE_RULE_NAMES.contains(&name)
}

/// Whether `name` runs under `config`: an explicit entry in `[linter.rules]`
/// wins, otherwise the `select` baseline decides.
pub fn is_enabled(config: &LinterConfig, name: &str) -> bool {
    if let Some(explicit) = config.rule_override(name) {
        return explicit;
    }
    match config.select() {
        Select::All => true,
        Select::Recommended => is_recommended(name),
        Select::None => false,
    }
}

/// All lint rule names, for building configs that enable/disable specific rules.
pub const ALL_RULE_NAMES: &[&str] = &[
    address_in_body::NAME,
    aggregate_copy::NAME,
    allow::NAME,
    bool_comparison::NAME,
    case_without_else::NAME,
    collapsible_if::NAME,
    commented_out_code::NAME,
    constant_condition::NAME,
    constant_loop_bounds::NAME,
    constant_overflow::NAME,
    dead_code::NAME,
    default_for_step::NAME,
    division_by_zero::NAME,
    double_writer::NAME,
    duplicate_case::NAME,
    duplicate_configuration::NAME,
    duplicate_namespace::NAME,
    duplicate_var_section::NAME,
    effectless_statement::NAME,
    empty_body::NAME,
    empty_case_branch::NAME,
    external_mutation::NAME,
    empty_if_branch::NAME,
    empty_loop_body::NAME,
    empty_type::NAME,
    endless_loop::NAME,
    float_equality::NAME,
    for_loop_step_sign::NAME,
    global_without_external::NAME,
    identical_sub_expr::NAME,
    identity_operation::NAME,
    in_out_alias::NAME,
    input_assignment::NAME,
    instance_in_function::NAME,
    invalid_pragma::NAME,
    latin1_escape::NAME,
    loop_var_after_loop::NAME,
    loop_var_modified::NAME,
    method_shadows_member::NAME,
    missing_input_param::NAME,
    missing_return::NAME,
    mixed_boolean_operators::NAME,
    must_call_conditional::NAME,
    must_call_violation::NAME,
    name_case::NAME,
    negated_comparison::NAME,
    negated_condition::NAME,
    negative_radix_literal::NAME,
    once_violation::NAME,
    positional_output::NAME,
    recursion::NAME,
    redundant_not::NAME,
    self_assignment::NAME,
    self_comparison::NAME,
    self_shadowing::NAME,
    shadowing_variable::NAME,
    single_element_array::NAME,
    string_truncation::NAME,
    sub_self::NAME,
    task_runs_block::NAME,
    time_equality::NAME,
    transient_copy::NAME,
    uninitialized_output::NAME,
    unnecessary_else::NAME,
    unnecessary_parens::NAME,
    unused_import::NAME,
    unused_pou::NAME,
    unused_return_type::NAME,
    unused_variable::NAME,
    var_could_be_temp::NAME,
    variable_method_name::NAME,
    warn_pragma::NAME,
    yoda_condition::NAME,
];

/// What a lint pass works out once for all the files it lints, rather than
/// again for each: the call graph they reach, and what the application
/// reaches when the unused-POU rule asks.
pub struct Pass<'p, 'db> {
    /// One the roots of every file the pass lints reach
    /// ([`CallGraph::of_files`]).
    pub graph: &'p CallGraph<'db>,
    /// The scopes the application reaches, for L0216: `None` when the rule is
    /// off, or the workspace has no configuration.
    pub(crate) reached: Option<rustc_hash::FxHashSet<ScopeId<'db>>>,
}

impl<'p, 'db> Pass<'p, 'db> {
    /// A pass linting with `config`, over the files `graph` was built from.
    pub fn new(
        db: &'db dyn WorkspaceDataBase,
        config: &LinterConfig,
        graph: &'p CallGraph<'db>,
    ) -> Self {
        let reached = is_enabled(config, unused_pou::NAME)
            .then(|| unused_pou::reached_by_the_application(db))
            .flatten();
        Pass { graph, reached }
    }
}

/// Run all lint rules on a file, appending warnings to `diagnostics`.
/// `pass` is one over the file and the others linted with it.
pub fn lint_file<'db>(
    db: &'db dyn WorkspaceDataBase,
    file: File,
    config: &LinterConfig,
    pass: &Pass<'_, 'db>,
    diagnostics: &mut Vec<IdeDiagnostic>,
) {
    let graph = pass.graph;
    // File-level lints
    run_lint(duplicate_var_section::NAME, diagnostics, |d| {
        duplicate_var_section::check(db, file, config, d)
    });

    if is_enabled(config, duplicate_configuration::NAME) {
        run_lint(duplicate_configuration::NAME, diagnostics, |d| {
            duplicate_configuration::check(db, file, d)
        });
    }

    if is_enabled(config, double_writer::NAME) {
        run_lint(double_writer::NAME, diagnostics, |d| {
            double_writer::check(db, file, d)
        });
    }

    if is_enabled(config, unused_variable::NAME) {
        run_lint(unused_variable::NAME, diagnostics, |d| {
            unused_variable::check_globals(db, file, d)
        });
    }

    if is_enabled(config, task_runs_block::NAME) {
        run_lint(task_runs_block::NAME, diagnostics, |d| {
            task_runs_block::check(db, file, d)
        });
    }

    if is_enabled(config, var_could_be_temp::NAME) {
        run_lint(var_could_be_temp::NAME, diagnostics, |d| {
            var_could_be_temp::check(db, file, d)
        });
    }

    if is_enabled(config, commented_out_code::NAME) {
        run_lint(commented_out_code::NAME, diagnostics, |d| {
            commented_out_code::check(db, file, d)
        });
    }

    if is_enabled(config, unused_pou::NAME) {
        run_lint(unused_pou::NAME, diagnostics, |d| {
            unused_pou::check(db, pass, file, d)
        });
    }

    if is_enabled(config, duplicate_namespace::NAME) {
        run_lint(duplicate_namespace::NAME, diagnostics, |d| {
            duplicate_namespace::check(db, file, d)
        });
    }

    // Scope-level lints (HIR based)
    let sema = semantic_index(db, file);

    // Collect all body scopes, all signature scopes, and usings for file-level lints
    let mut body_scopes = vec![];
    let mut all_scopes: Vec<ScopeId> = vec![];
    let mut all_usings: Vec<Using> = vec![];

    // Global usings
    all_usings.extend_from_slice(sema.scope.usings(db));

    lint_scope(db, config, graph, sema.scope, &mut body_scopes, diagnostics);

    for pou in sema.global_pous.iter() {
        let scope = pou.get_scope_id(db);
        all_usings.extend_from_slice(scope.usings(db));
        all_scopes.push(scope);
        lint_scope(db, config, graph, scope, &mut body_scopes, diagnostics);

        if let Some(methods) = scope.method_declarations(db) {
            for method in methods {
                let method_scope = method.get_scope_id(db);
                all_usings.extend_from_slice(method_scope.usings(db));
                all_scopes.push(method_scope);
                lint_scope(
                    db,
                    config,
                    graph,
                    method_scope,
                    &mut body_scopes,
                    diagnostics,
                );
            }
        }

        // DataType-level lints
        if is_enabled(config, empty_type::NAME)
            && let Pou::DataType(dt) = pou
        {
            run_lint(empty_type::NAME, diagnostics, |d| {
                empty_type::check(db, *dt, d)
            });
        }
    }

    for ns in sema.namespaces.iter() {
        collect_namespace_scopes(
            db,
            config,
            graph,
            *ns,
            &mut all_scopes,
            &mut body_scopes,
            &mut all_usings,
            diagnostics,
        );
    }

    for program in sema.programs.iter() {
        let scope = program.get_scope_id(db);
        all_usings.extend_from_slice(scope.usings(db));
        all_scopes.push(scope);
        lint_scope(db, config, graph, scope, &mut body_scopes, diagnostics);
    }

    // File-level lint: unused imports (needs all scopes collected)
    if is_enabled(config, unused_import::NAME) {
        run_lint(unused_import::NAME, diagnostics, |d| {
            unused_import::check(db, &all_scopes, &body_scopes, &all_usings, d)
        });
    }
}

/// Collect scopes and usings from ONE namespace's own POUs.
///
/// Not recursive: `SemanticIndex::namespaces` is flat and already holds every
/// nested namespace, so descending here as well linted a POU once per
/// ancestor — every lint inside `NAMESPACE Std.Convert / NAMESPACE Test`
/// was reported twice.
#[allow(clippy::too_many_arguments)]
fn collect_namespace_scopes<'db>(
    db: &'db dyn WorkspaceDataBase,
    config: &LinterConfig,
    graph: &CallGraph<'db>,
    ns: NamespaceDecl<'db>,
    all_scopes: &mut Vec<ScopeId<'db>>,
    body_scopes: &mut Vec<ScopeId<'db>>,
    all_usings: &mut Vec<Using<'db>>,
    diagnostics: &mut Vec<IdeDiagnostic>,
) {
    all_usings.extend_from_slice(ns.get_scope_id(db).usings(db));

    for pou in ns.pous(db) {
        let scope = pou.get_scope_id(db);
        all_usings.extend_from_slice(scope.usings(db));
        all_scopes.push(scope);
        lint_scope(db, config, graph, scope, body_scopes, diagnostics);

        if let Some(methods) = scope.method_declarations(db) {
            for method in methods {
                let method_scope = method.get_scope_id(db);
                all_usings.extend_from_slice(method_scope.usings(db));
                all_scopes.push(method_scope);
                lint_scope(db, config, graph, method_scope, body_scopes, diagnostics);
            }
        }
    }
}

/// `config` with the given rules forced off — a POU-level `{allow}` folded in.
fn with_disabled(config: &LinterConfig, names: &[compact_str::CompactString]) -> LinterConfig {
    let mut effective = config.clone();
    let rules = effective.rules.get_or_insert_with(Default::default);
    for name in names {
        rules.insert(name.to_string(), false);
    }
    effective
}

/// Run a lint check and tag each new diagnostic with a note showing the rule name.
///
/// Newborns inside an active statement-level `{allow}` region naming this rule
/// are dropped here — at birth, with the rule name in hand — rather than by a
/// later pass over the finished diagnostics.
pub(crate) fn run_lint(
    name: &str,
    diagnostics: &mut Vec<IdeDiagnostic>,
    f: impl FnOnce(&mut Vec<IdeDiagnostic>),
) {
    let before = diagnostics.len();
    f(diagnostics);
    let mut kept = Vec::new();
    for mut d in diagnostics.split_off(before) {
        if allow::silenced(name, &d.diagnostic.range) {
            continue;
        }
        d.with_note(format!("lint rule: {}", name));
        kept.push(d);
    }
    diagnostics.extend(kept);
}

/// Run all scope-level lint rules against a single scope.
#[allow(clippy::too_many_arguments)]
fn lint_scope<'db>(
    db: &'db dyn WorkspaceDataBase,
    config: &LinterConfig,
    graph: &CallGraph<'db>,
    scope: ScopeId<'db>,
    body_scopes: &mut Vec<ScopeId<'db>>,
    diagnostics: &mut Vec<IdeDiagnostic>,
) {
    // A POU-level {allow} IS configuration, scoped to this POU: fold it into
    // an effective config so a silenced rule is never executed at all.
    let report_unknown = is_enabled(config, allow::NAME);
    let suppressed = allow::scope_allows(db, scope, report_unknown, diagnostics);
    let effective;
    let config = if suppressed.is_empty() {
        config
    } else {
        effective = with_disabled(config, &suppressed);
        &effective
    };
    // Statement-level {allow} cannot skip a rule (it covers a slice of the
    // body, not the scope), so its regions apply where a diagnostic is born:
    // run_lint consults them while this guard lives.
    let _regions = allow::install_regions(allow::statement_regions(
        db,
        scope,
        report_unknown,
        diagnostics,
    ));
    // Declarations of a block, CLASSes included, which have no body.
    if is_enabled(config, variable_method_name::NAME) {
        run_lint(variable_method_name::NAME, diagnostics, |d| {
            variable_method_name::check(db, scope, d)
        });
    }

    let has_body = matches!(
        get_scope(db, scope).kind,
        ScopeKind::Pou(Pou::Function(_))
            | ScopeKind::Pou(Pou::FunctionBlock(_))
            | ScopeKind::MethodDecl(_)
            | ScopeKind::Program(_)
    );
    // Initializers too, so a TYPE's or a CLASS's default is read as well.
    if is_enabled(config, latin1_escape::NAME) {
        run_lint(latin1_escape::NAME, diagnostics, |d| {
            latin1_escape::check(db, scope, d)
        });
    }
    if is_enabled(config, negative_radix_literal::NAME) {
        run_lint(negative_radix_literal::NAME, diagnostics, |d| {
            negative_radix_literal::check(db, scope, d)
        });
    }
    if is_enabled(config, constant_overflow::NAME) {
        run_lint(constant_overflow::NAME, diagnostics, |d| {
            constant_overflow::check(db, scope, d)
        });
    }
    // A CLASS's instances too, which its methods call.
    if is_enabled(config, must_call_violation::NAME) {
        run_lint(must_call_violation::NAME, diagnostics, |d| {
            must_call_violation::check(db, scope, d)
        });
    }
    if is_enabled(config, name_case::NAME) {
        let body = has_body.then(|| scope.inference(db));
        run_lint(name_case::NAME, diagnostics, |d| {
            name_case::check(db, scope, body, d)
        });
    }
    if !has_body {
        return;
    }

    body_scopes.push(scope);

    if is_enabled(config, empty_body::NAME) {
        run_lint(empty_body::NAME, diagnostics, |d| {
            empty_body::check(db, scope, d)
        });
    }
    if is_enabled(config, invalid_pragma::NAME) {
        run_lint(invalid_pragma::NAME, diagnostics, |d| {
            invalid_pragma::check(db, scope, d)
        });
    }
    if is_enabled(config, self_shadowing::NAME) {
        run_lint(self_shadowing::NAME, diagnostics, |d| {
            self_shadowing::check(db, scope, d)
        });
    }
    if is_enabled(config, instance_in_function::NAME) {
        run_lint(instance_in_function::NAME, diagnostics, |d| {
            instance_in_function::check(db, scope, d)
        });
    }
    if is_enabled(config, recursion::NAME) {
        run_lint(recursion::NAME, diagnostics, |d| {
            recursion::check(db, graph, scope, d)
        });
    }
    if is_enabled(config, single_element_array::NAME) {
        let variables: &[hir::hir_def::pous::variable::VariableDecl] =
            match get_scope(db, scope).kind {
                ScopeKind::Pou(Pou::Function(f)) => f.variables(db),
                ScopeKind::Pou(Pou::FunctionBlock(fb)) => fb.variables(db),
                ScopeKind::Pou(Pou::Class(cl)) => cl.variables(db),
                ScopeKind::MethodDecl(m) => m.variables(db),
                ScopeKind::Program(program) => program.variables(db),
                _ => &[],
            };
        run_lint(single_element_array::NAME, diagnostics, |d| {
            for var in variables {
                single_element_array::check_spec(db, var.spec(db).kind(db), d);
            }
        });
    }

    let body = scope.inference(db);

    if is_enabled(config, aggregate_copy::NAME) {
        run_lint(aggregate_copy::NAME, diagnostics, |d| {
            aggregate_copy::check_calls(db, body, d)
        });
    }
    if is_enabled(config, transient_copy::NAME) {
        run_lint(transient_copy::NAME, diagnostics, |d| {
            transient_copy::check_calls(db, body, d)
        });
    }
    if is_enabled(config, in_out_alias::NAME) {
        run_lint(in_out_alias::NAME, diagnostics, |d| {
            in_out_alias::check(db, body, d)
        });
    }
    if is_enabled(config, string_truncation::NAME) {
        run_lint(string_truncation::NAME, diagnostics, |d| {
            string_truncation::check_calls(db, body, d)
        });
    }
    if is_enabled(config, must_call_conditional::NAME) {
        run_lint(must_call_conditional::NAME, diagnostics, |d| {
            must_call_conditional::check(db, scope, d)
        });
    }
    if is_enabled(config, positional_output::NAME) {
        run_lint(positional_output::NAME, diagnostics, |d| {
            positional_output::check(db, body, d)
        });
    }
    if is_enabled(config, unused_variable::NAME) {
        run_lint(unused_variable::NAME, diagnostics, |d| {
            unused_variable::check(db, scope, body, d)
        });
    }
    if is_enabled(config, shadowing_variable::NAME) {
        run_lint(shadowing_variable::NAME, diagnostics, |d| {
            shadowing_variable::check(db, body, d)
        });
    }
    if is_enabled(config, method_shadows_member::NAME) {
        run_lint(method_shadows_member::NAME, diagnostics, |d| {
            method_shadows_member::check(db, body, d)
        });
    }
    if is_enabled(config, global_without_external::NAME) {
        run_lint(global_without_external::NAME, diagnostics, |d| {
            global_without_external::check(db, body, d)
        });
    }
    if is_enabled(config, unused_return_type::NAME) {
        run_lint(unused_return_type::NAME, diagnostics, |d| {
            unused_return_type::check(db, body, d)
        });
    }
    if is_enabled(config, effectless_statement::NAME) {
        run_lint(effectless_statement::NAME, diagnostics, |d| {
            effectless_statement::check(db, body, d)
        });
    }
    if is_enabled(config, case_without_else::NAME) {
        run_lint(case_without_else::NAME, diagnostics, |d| {
            case_without_else::check(db, body, d)
        });
    }
    if is_enabled(config, division_by_zero::NAME) {
        run_lint(division_by_zero::NAME, diagnostics, |d| {
            division_by_zero::check(db, scope, d)
        });
    }
    if is_enabled(config, dead_code::NAME) {
        run_lint(dead_code::NAME, diagnostics, |d| {
            dead_code::check(db, body, d)
        });
    }
    if is_enabled(config, for_loop_step_sign::NAME) {
        run_lint(for_loop_step_sign::NAME, diagnostics, |d| {
            for_loop_step_sign::check(db, body, d)
        });
    }
    // Statement-walking lints: single pass over the statement tree
    stmt_visitor::check(db, config, scope, body, diagnostics);

    let statements = stmt_visitor::body_statements(db, scope).unwrap_or_default();
    if is_enabled(config, address_in_body::NAME) {
        run_lint(address_in_body::NAME, diagnostics, |d| {
            address_in_body::check(db, statements, d)
        });
    }
    if is_enabled(config, loop_var_after_loop::NAME) {
        run_lint(loop_var_after_loop::NAME, diagnostics, |d| {
            loop_var_after_loop::check(db, body, statements, d)
        });
    }

    if is_enabled(config, warn_pragma::NAME) {
        run_lint(warn_pragma::NAME, diagnostics, |d| {
            warn_pragma::check(db, body, d)
        });
    }
    if is_enabled(config, once_violation::NAME) {
        run_lint(once_violation::NAME, diagnostics, |d| {
            once_violation::check(db, body, d)
        });
    }
}

#[cfg(test)]
mod select_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn config(select: Option<Select>, rules: &[(&str, bool)]) -> LinterConfig {
        LinterConfig {
            select,
            rules: (!rules.is_empty()).then(|| {
                rules
                    .iter()
                    .map(|(n, v)| ((*n).to_string(), *v))
                    .collect::<BTreeMap<_, _>>()
            }),
        }
    }

    #[test]
    fn the_default_is_recommended_not_silence() {
        // The whole point of the change: a config that says nothing still lints.
        let c = LinterConfig::default();
        assert!(is_enabled(&c, self_assignment::NAME));
        assert!(!is_enabled(&c, yoda_condition::NAME));
    }

    #[test]
    fn select_picks_the_baseline() {
        let all = config(Some(Select::All), &[]);
        let none = config(Some(Select::None), &[]);
        assert!(is_enabled(&all, yoda_condition::NAME));
        assert!(!is_enabled(&none, self_assignment::NAME));
        for name in ALL_RULE_NAMES {
            assert!(is_enabled(&all, name), "{name} must run under `all`");
            assert!(!is_enabled(&none, name), "{name} must not run under `none`");
        }
    }

    #[test]
    fn an_explicit_rule_beats_the_baseline_both_ways() {
        let opt_in = config(Some(Select::None), &[(yoda_condition::NAME, true)]);
        assert!(is_enabled(&opt_in, yoda_condition::NAME));
        assert!(!is_enabled(&opt_in, self_assignment::NAME));

        let opt_out = config(None, &[(self_assignment::NAME, false)]);
        assert!(!is_enabled(&opt_out, self_assignment::NAME));
        assert!(is_enabled(&opt_out, dead_code::NAME));
    }

    #[test]
    fn every_style_rule_is_a_real_rule() {
        // A typo here would silently add a style rule to the default set.
        for name in STYLE_RULE_NAMES {
            assert!(
                ALL_RULE_NAMES.contains(name),
                "{name} is not a known rule name"
            );
        }
        let recommended = ALL_RULE_NAMES
            .iter()
            .filter(|name| is_recommended(name))
            .count();
        assert_eq!(recommended, 55);
    }
}
