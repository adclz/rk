// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use db::WorkspaceDataBase;

pub mod func_call;
pub mod invocation;
pub mod name;
pub mod visibility;
pub mod walk;

use crate::check::errors::e14_config::ConfigError;
use crate::{
    CallSite, HasName, HirNodeInfo,
    check::errors::{ToIdeDiagnostic, e02_resolve::ResolveError, e05_array::ArrayError},
    hir_def::{
        expressions::{
            expression::{
                BeginPathExpr, MultibitsPart, PathExpr, PathExprKind, VariableAccess,
                VariableAccessKind,
            },
            spec::ElementarySpec,
        },
        interned::namespace::NamespaceAccess,
        pous::pou::Pou,
        scope::{ScopeId, ScopeKind},
        semantic_index::get_scope,
        using::Using,
    },
    hir_ty::{
        body::{BodyInferenceResult, IndexedType},
        expr_store::PathExprWalkStep,
        infer::{expr::InferExprCtx, table::InferenceTable},
        resolver::{
            visibility::{check_namespace_visibility, check_test_visibility},
            walk::PathPlaceBuilder,
        },
        ty::{CallableType, Type},
    },
};

#[derive(Debug, Copy, Clone)]
pub struct Resolver<'db> {
    pub root: PathResolutionRoot<'db>,
}

#[derive(Debug, Copy, Clone)]
pub enum PathResolutionRoot<'db> {
    /// Path starts from a known value/type (THIS, SUPER, implicit self)
    Value { base: Type<'db> },

    /// Path starts from a namespace / scope
    Namespace { scope: ScopeId<'db> },
}

impl<'db> Resolver<'db> {
    pub fn for_scope(db: &'db dyn WorkspaceDataBase, scope: ScopeId<'db>) -> Self {
        let root = match get_scope(db, scope).kind {
            ScopeKind::Pou(pou) => match pou {
                Pou::DataType(_) => PathResolutionRoot::Namespace { scope },
                _ => PathResolutionRoot::Value {
                    base: Type::new_pou(db, pou),
                },
            },
            ScopeKind::MethodDecl(m) => PathResolutionRoot::Value {
                base: Type::MethodDecl(m.into()),
            },
            ScopeKind::Program(program) => PathResolutionRoot::Value {
                base: Type::Program(program),
            },
            _ => PathResolutionRoot::Namespace { scope },
        };

        Self { root }
    }

    /// Try to resolve `path_expr` as a fully-qualified namespace access.
    ///
    /// Returns `true` if the path was successfully resolved, `false` otherwise
    /// (an error diagnostic is always pushed on failure).
    fn try_resolve_as_fq(
        &self,
        db: &'db dyn WorkspaceDataBase,
        path_expr: PathExpr<'db>,
        multibits: Option<MultibitsPart>,
        ctx: &mut BodyInferenceResult<'db>,
    ) -> bool {
        let Some((access, _)) = path_expr.to_namespace_access(db) else {
            ctx.errors.push(
                ResolveError::NoItemInScope {
                    expr: path_expr,
                    scope: path_expr.scope_id(db),
                }
                .to_diagnostic(db, ctx.scope.file(db)),
            );
            return false;
        };

        let resolved = match name::resolve_name(db, access, path_expr.get_scope_id(db)) {
            name::NameResolution::MethodSelf(method) => {
                ctx.type_of_path_expr
                    .insert(path_expr, Type::MethodDecl(method.into()));
                true
            }
            name::NameResolution::Pou(pou, using) => {
                let call_site = CallSite::new(path_expr.scope_id(db), path_expr.get_id(db));
                check_test_visibility(db, &call_site, pou.get_scope_id(db), &mut ctx.errors);
                // Reached through a USING: the import itself was refused.
                match using {
                    Some(using) => {
                        ctx.usings_used.insert(using);
                    }
                    None => check_namespace_visibility(
                        db,
                        &call_site,
                        pou.get_scope_id(db),
                        &mut ctx.errors,
                    ),
                }
                type_named_pou(db, path_expr, pou, multibits, ctx);
                true
            }
            name::NameResolution::Program(prog) => {
                let call_site = CallSite::new(path_expr.scope_id(db), path_expr.get_id(db));
                check_test_visibility(db, &call_site, prog.scope_id(db), &mut ctx.errors);
                check_namespace_visibility(db, &call_site, prog.scope_id(db), &mut ctx.errors);
                ctx.type_of_path_expr.insert(path_expr, Type::Program(prog));
                true
            }
            name::NameResolution::Ambiguous(candidates) => {
                ctx.errors.push(
                    ResolveError::MultipleItemsInScope {
                        name: path_expr.ident(db).ident(db),
                        span: path_expr.get_span(db),
                        candidates,
                    }
                    .to_diagnostic(db, ctx.scope.file(db)),
                );
                false
            }
            name::NameResolution::AmbiguousNamespace {
                written,
                candidates,
            } => {
                ctx.errors.push(
                    ResolveError::AmbiguousNamespace {
                        span: path_expr.get_span(db),
                        written,
                        candidates,
                    }
                    .to_diagnostic(db, ctx.scope.file(db)),
                );
                false
            }
            name::NameResolution::NotFound
                if let Some(reached) =
                    name::reached_outside(db, access, path_expr.get_scope_id(db)) =>
            {
                ctx.errors.push(
                    crate::check::errors::e10_visibility::VisibilityError::OutsideTheLibrary {
                        text: CallSite::from_scoped(db, &path_expr).to_string(db),
                        span: path_expr.get_span(db),
                        reached,
                    }
                    .to_diagnostic(db, ctx.scope.file(db)),
                );
                false
            }
            name::NameResolution::NotFound => {
                // When a namespaced path like `MY_TYPE.field` fails FQ resolution,
                // check whether the namespace prefix itself is invalid. If the prefix
                // is not a real namespace (e.g. it's a TYPE name), point the error at
                // the first step rather than the last — the root cause is the prefix.
                let error_expr = if let Some(ns_path) = &access.namespace
                    && !crate::hir_ty::index_graphs::namespace_exists_seen(
                        db,
                        crate::hir_ty::index_graphs::absolute_namespace_path(
                            db,
                            path_expr.scope_id(db),
                            ns_path.path(db),
                        ),
                        crate::hir_ty::library::Seen::From(path_expr.scope_id(db).file(db)),
                    ) {
                    path_expr
                        .flatten(db)
                        .first()
                        .map(|step| step.get_expr(db))
                        .unwrap_or(path_expr)
                } else {
                    path_expr
                };
                ctx.errors.push(
                    ResolveError::NoItemInScope {
                        expr: error_expr,
                        scope: path_expr.scope_id(db),
                    }
                    .to_diagnostic(db, ctx.scope.file(db)),
                );
                false
            }
        };

        // The name resolved THROUGH `access.namespace`, so every field step
        // but the last one named a namespace. Recorded because a namespace is
        // not a value: it has no type, and a consumer cannot otherwise tell
        // the `Std` of `Std.Convert.X` from a name that did not resolve.
        if resolved {
            let steps = path_expr.flatten(db);
            let last = steps
                .iter()
                .rposition(|step| matches!(step, PathExprWalkStep::Field { .. }));
            for (index, step) in steps.iter().enumerate() {
                if let PathExprWalkStep::Field { expr, .. } = step
                    && Some(index) != last
                {
                    ctx.namespace_of_path_expr.insert(*expr);
                }
            }
        }
        resolved
    }

    pub fn resolve_variable_access(
        &self,
        db: &'db dyn WorkspaceDataBase,
        var_access: VariableAccess<'db>,
        ctx: &mut BodyInferenceResult<'db>,
    ) {
        match var_access.kind(db) {
            VariableAccessKind::Direct(dv) => {
                // The width letter gives the address its type, so a
                // mismatched assignment is reported as a mismatch.
                ctx.type_of_direct_variable
                    .insert(dv, Type::DirectVariable((dv, var_access.multibits(db))));
                // An address written bare declares nothing, but it is still
                // storage: lowering gives each distinct one a cell in its
                // area's band. Only an address with no band to be given —
                // no area letter, no width letter, or the incomplete `%I*` —
                // is refused, and it is refused HERE because MIR's refusal
                // reaches the user as an internal compiler error, from code
                // `rk check` called clean.
                // A library names no address at all: it is code for any
                // machine, and its addresses were not the workspace's.
                use crate::check::errors::e14_config::UnlocatableAddress;
                let why = if !crate::hir_ty::infer::normalize::names_a_band(db, dv) {
                    Some(if dv.partly(db) {
                        UnlocatableAddress::Incomplete
                    } else {
                        UnlocatableAddress::Malformed
                    })
                } else if crate::hir_ty::library::is_library_code(db, ctx.scope.file(db)) {
                    Some(UnlocatableAddress::InLibrary)
                } else {
                    None
                };
                if let Some(why) = why {
                    ctx.errors.push(
                        ConfigError::DirectVariableUnsupported {
                            site: CallSite::from_scoped(db, &var_access),
                            address: CallSite::from_scoped(db, &var_access).to_string(db),
                            why,
                        }
                        .to_diagnostic(db, ctx.scope.file(db)),
                    );
                }
            }
            VariableAccessKind::Symbolic(s) => {
                self.resolve_begin_path_expr(db, s, var_access.multibits(db), ctx);
            }
        }
    }

    pub fn resolve_begin_path_expr(
        &self,
        db: &'db dyn WorkspaceDataBase,
        path_expr: BeginPathExpr<'db>,
        multibits: Option<MultibitsPart>,
        ctx: &mut BodyInferenceResult<'db>,
    ) {
        self.resolve_begin_path(db, path_expr, multibits, ctx, false);
    }

    /// The type a named value is qualified with, `Mode` in `Mode#Run`. A
    /// variable named like it does not hide it: names are caseless, and a
    /// `mode : Other` in scope made `Mode#Run` read `Other#Run`. A name that
    /// is no type resolves as any other path, which reports an unknown one.
    pub fn resolve_qualifier(
        &self,
        db: &'db dyn WorkspaceDataBase,
        path_expr: BeginPathExpr<'db>,
        ctx: &mut BodyInferenceResult<'db>,
    ) {
        match pou_named(db, path_expr) {
            Some((pou @ Pou::DataType(_), using)) => {
                record_pou(db, path_expr, pou, using, None, ctx)
            }
            _ => self.resolve_begin_path_expr(db, path_expr, None, ctx),
        }
    }

    /// A call's callee: inside a FUNCTION or METHOD, its own name called is
    /// the callable (`F(n - 1)`), where read or written it is the result.
    pub fn resolve_callee(
        &self,
        db: &'db dyn WorkspaceDataBase,
        path_expr: BeginPathExpr<'db>,
        ctx: &mut BodyInferenceResult<'db>,
    ) {
        self.resolve_begin_path(db, path_expr, None, ctx, true);
    }

    fn resolve_begin_path(
        &self,
        db: &'db dyn WorkspaceDataBase,
        path_expr: BeginPathExpr<'db>,
        multibits: Option<MultibitsPart>,
        ctx: &mut BodyInferenceResult<'db>,
        callee: bool,
    ) {
        match self.root {
            PathResolutionRoot::Value { base } => {
                base.walk_begin_path_expr(db, path_expr, multibits, ctx, callee);
                if let Some(path) = path_expr.expr(db) {
                    self.resolve_index_subscripts(db, path, ctx);
                }
            }
            PathResolutionRoot::Namespace { .. } => {
                // No value to walk from: a TYPE's or a CONFIGURATION's own
                // initial values, and a task's subscripts. A name is first
                // the value it names, as a body's own variables come before
                // what its namespace names: names are caseless, and a type
                // `Idx` hid the global `idx` of `P1.bits[idx]` (E0317). A
                // name no value has is a POU: a FUNCTION called, or a type,
                // which is no value. The type before a `#` is resolved
                // before this, by `resolve_qualifier`. A name that is
                // neither is unknown, ambiguous or out of reach, and says
                // so (E0201, E0205, E1008): left to the once-per-type rule,
                // an unknown name was only "not constant" (E0401).
                if path_expr.invocation(db).is_none()
                    && let Some(path) = path_expr.expr(db)
                    && let steps = path.flatten(db)
                    && let Some((first, rest)) = steps.split_first()
                    && let PathExprWalkStep::Field { ident, .. } = first
                    && let Some(root) = namespace_value(db, ident.ident(db), path.get_scope_id(db))
                {
                    // A value whose address a `REF()` in an initial value
                    // takes: a VAR_GLOBAL (`r : PInt := REF(g)`), or in a
                    // STRUCT field's default the field beside it (`p : PInt
                    // := REF(a)`). The steps after it walk as anywhere else.
                    let first = first.get_expr(db);
                    ctx.type_of_path_expr.insert(first, root);
                    if let Type::Variable((global, _)) = root {
                        ctx.variable_of_path_expr.insert(first, global);
                        ctx.variables_used.insert(global);
                    }
                    let mut current = ctx.type_of_path_expr_with_adjustments(first);
                    let mut place = PathPlaceBuilder {
                        current_typ: current,
                        current_path: first,
                    };
                    for step in rest {
                        current.walk_path_expr(db, true, false, step, None, &mut place, ctx);
                        if !ctx.type_of_path_expr.contains_key(&step.get_expr(db)) {
                            break;
                        }
                        current = ctx.type_of_path_expr_with_adjustments(step.get_expr(db));
                    }
                    self.resolve_index_subscripts(db, path, ctx);
                } else if let Some((pou, using)) = pou_named(db, path_expr) {
                    record_pou(db, path_expr, pou, using, multibits, ctx);
                } else if path_expr.invocation(db).is_none()
                    && let Some(path) = path_expr.expr(db)
                {
                    self.try_resolve_as_fq(db, path, multibits, ctx);
                }
            }
        };
    }

    pub fn resolve_path_expr(
        &self,
        db: &'db dyn WorkspaceDataBase,
        path_expr: PathExpr<'db>,
        multibits: Option<MultibitsPart>,
        ctx: &mut BodyInferenceResult<'db>,
    ) {
        match self.root {
            PathResolutionRoot::Value { base } => {
                self.resolve_path_steps(base, db, path_expr, multibits, ctx, false);
                self.resolve_index_subscripts(db, path_expr, ctx);
            }
            PathResolutionRoot::Namespace { .. } => {
                self.try_resolve_as_fq(db, path_expr, multibits, ctx);
            }
        }
    }

    /// Resolve the subscript expressions of every Index step in a path —
    /// AFTER the step walk, following the walk-then-resolve split: the walk
    /// (`walk.rs`) types the path's STEPS, and never descends into the
    /// expressions inside them.
    ///
    /// Subscripts are ordinary expressions in their own right (`a[n + 1]`,
    /// `a[idx()]`), and this is the only place body inference ever sees
    /// them. Left untyped, MIR has no width for the index computation and
    /// refuses to lower anything but a bare variable or literal. They
    /// resolve from the SCOPE, not from the walked path: the `n` of `a[n]`
    /// is a local lookup, not a field of `a`.
    fn resolve_index_subscripts(
        &self,
        db: &'db dyn WorkspaceDataBase,
        path_expr: PathExpr<'db>,
        ctx: &mut BodyInferenceResult<'db>,
    ) {
        let steps = path_expr.flatten(db);
        for (position, step) in steps.iter().enumerate() {
            let PathExprWalkStep::Index { expr } = step else {
                continue;
            };
            let PathExprKind::Index(index_expr) = expr.expr(db) else {
                continue;
            };
            // The array this bracket indexes and its first dimension, for
            // the compile-time bounds check below: the walk recorded them.
            let indexed = ctx.indexed_arrays.get(expr).copied();

            // A path that ends in a bracket leaving dimensions of a
            // multi-dimensional array names a part of it, which is no
            // value: `m[1]` of an `ARRAY[0..1, 0..2]` is not a row, the way
            // an element of an array of rows is. Only a further bracket
            // indexes it. Once, on the pass that types the subscripts.
            if position + 1 == steps.len()
                && let Some(indexed) = indexed
                && indexed.is_partial(db)
                && ctx.row_argument != Some(path_expr)
                && let Some(last) = index_expr.index.last()
                && !ctx.type_of_expr.contains_key(last)
            {
                ctx.errors.push(
                    ArrayError::IncompleteSubscript {
                        expr: *last,
                        rank: indexed.array.rank(db),
                        named: indexed.through,
                    }
                    .to_diagnostic(db, ctx.scope.file(db)),
                );
                // Reported: what uses it reports nothing more.
                if let Some(adjustment) = ctx
                    .path_expr_adjustments
                    .get_mut(expr)
                    .and_then(|adjustments| adjustments.last_mut())
                {
                    adjustment.target = Type::Never;
                }
            }

            for (i, sub) in index_expr.index.iter().enumerate() {
                // A path expression can be resolved through more than one
                // entry; the first pass already did the work.
                if ctx.type_of_expr.contains_key(sub) {
                    continue;
                }
                let mut infer = InferExprCtx::new(*self);
                infer.resolve_expr(db, *sub, ctx);
                infer.check_expr(db, *sub, ctx);

                // An untyped literal is pinned to DINT, the width the index
                // computation runs at.
                let raw = ctx.type_of_expr_with_adjustments(db, *sub);
                if raw.has_infer() {
                    let mut table = InferenceTable::new();
                    table.set_target_type(db, None, Type::Elementary(ElementarySpec::DInt));
                    table.add_type(db, *sub, raw, *self);
                    table.resolve_completly(db, *self, ctx);
                }

                // IEC subscripts are ANY_INT: signed or unsigned integers,
                // subranges included (they index like their base). `Never`
                // already carries its own diagnostic.
                let ty = ctx.type_of_expr_with_adjustments(db, *sub);
                if infer.refuse_ref_as_value(db, *sub, ctx) {
                    continue;
                }
                if !ty.indexes(db) {
                    ctx.errors.push(
                        ArrayError::NonIntegerIndex { expr: *sub, ty }
                            .to_diagnostic(db, ctx.scope.file(db)),
                    );
                }

                // A CONSTANT subscript outside its dimension's declared
                // bounds is provable right here — reject it instead of
                // deferring to the runtime guard. AFTER the subscript
                // resolved, so a named CONSTANT folds too; the walk-side
                // check ran first and could fold only literals.
                if let Some(indexed) = indexed
                    && let IndexedType::Array(array) = indexed.array
                    && let Some(val) = crate::hir_ty::infer::const_eval::const_int(db, *sub, ctx)
                    && let Some((lo, hi)) = {
                        let dims = crate::hir_ty::infer::const_eval::array_dimensions(db, array);
                        dims.get(indexed.first + i)
                            .and_then(|(l, u)| Some(((*l)?, (*u)?)))
                    }
                    && (val < i128::from(lo) || val > i128::from(hi))
                {
                    ctx.errors.push(
                        ArrayError::IndexOutOfBounds {
                            expr: *sub,
                            dimension: indexed.first + i,
                            index: val,
                            min: lo,
                            max: hi,
                        }
                        .to_diagnostic(db, ctx.scope.file(db)),
                    );
                }
            }
        }
    }

    /// Walk each step of a path expression against the current type.
    ///
    /// On the **first** step, errors are suppressed because a failed local
    /// lookup may still succeed as a fully-qualified namespace access.
    /// If step 0 fails and the root is a `Value`, we fall back to FQ resolution.
    pub(crate) fn resolve_path_steps(
        &self,
        mut current: Type<'db>,
        db: &'db dyn WorkspaceDataBase,
        path_expr: PathExpr<'db>,
        multibits: Option<MultibitsPart>,
        ctx: &mut BodyInferenceResult<'db>,
        callee: bool,
    ) {
        let steps = path_expr.flatten(db);
        let Some(first_step) = steps.first() else {
            return;
        };

        let mut place = PathPlaceBuilder {
            current_typ: current,
            current_path: first_step.get_expr(db),
        };

        // For single-step paths (e.g. By.7), pass multibit directly so it's
        // applied to the variable. For multi-step paths (e.g. SX[SN].0), defer
        // multibit to after the walk — otherwise it applies to the array variable
        // before indexing, changing its type prematurely.
        let single_step = steps.len() == 1;
        // The steps a namespace's constant took at the start of the path.
        let mut skip_to = 0;

        for (index, step) in steps.iter().enumerate() {
            if index < skip_to {
                continue;
            }
            let is_first_step = index == 0;

            // Inside a Function/Method, the callable's OWN name refers to the
            // return value. Detected BEFORE the walk, because the walk does
            // not fail uniformly: a function's name is not a member and falls
            // through to the fallback below, but a METHOD's name resolves via
            // the implicit THIS to the method itself — and then `.x` dies on
            // a MethodDecl ("'GetPt' has no field named 'x'"). Called, the
            // name alone is the callable again (`F(n - 1)`), which the walk
            // below resolves.
            if is_first_step
                && !(callee && single_step)
                && let PathExprWalkStep::Field { ident, .. } = step
                && let PathResolutionRoot::Value { base } = self.root
                && let Some(callable) = own_result(db, base)
                && callable.get_name_ident(db) == ident.ident(db)
                // The return value is one of the callable's own variables,
                // so it comes before the owner's members and methods: a
                // member `step` of the FB does not hide `STEP := ...` in
                // METHOD STEP (`THIS.step` reaches the member). Only a
                // variable the callable declares itself shadows it (E0107,
                // pinned by the missing-return lint's shadowing test).
                && !base.as_walkable_scope(db).is_some_and(|scope| {
                    scope
                        .def_map(db)
                        .global_variables
                        .contains_key(&ident.ident(db))
                })
            {
                // A partial access of it is a slice of the result, as of a
                // variable: `F.%B7` is a BYTE of an LWORD result.
                let partial = if single_step { multibits } else { None };
                if let Some(mb) = partial
                    && let Some(spec) = callable.return_type(db)
                {
                    crate::hir_ty::resolver::walk::check_multibits_bounds(
                        db,
                        step.get_expr(db),
                        crate::hir_ty::infer::Infer::infer(spec, db),
                        None,
                        mb,
                        ctx,
                    );
                }
                let result = Type::ReturnValue((callable, partial));
                ctx.type_of_path_expr.insert(step.get_expr(db), result);
                if single_step {
                    ctx.type_of_path_expr.insert(path_expr, result);
                    return;
                }
                // Multi-step: the next steps walk its fields.
                current = result.normalize(db);
                place.current_typ = current;
                place.current_path = step.get_expr(db);
                continue;
            }

            let step_multibits = if single_step { multibits } else { None };

            // Suppress errors on the first step: if it fails we may fall back to FQ resolution.
            current.walk_path_expr(
                db,
                !is_first_step,
                is_first_step,
                step,
                step_multibits,
                &mut place,
                ctx,
            );

            // Check whether walk_path_expr actually resolved this step.
            let resolved = ctx.type_of_path_expr.contains_key(&step.get_expr(db));

            if !resolved {
                if is_first_step && matches!(self.root, PathResolutionRoot::Value { .. }) {
                    // The leading steps name a namespace's constant, with more
                    // after them: the constant is the value they walk, its
                    // fields and elements (`ORIGIN.y`, `PRIMES[1]`,
                    // `Limits.ORIGIN.y`). A constant that is the whole path
                    // is that path's name, which the FQ resolution takes.
                    if let Some((count, constant, using)) =
                        leading_constant(db, steps, path_expr.get_scope_id(db))
                        && count < steps.len()
                    {
                        let call_site = CallSite::new(path_expr.scope_id(db), path_expr.get_id(db));
                        match using {
                            Some(using) => {
                                ctx.usings_used.insert(using);
                            }
                            None => check_namespace_visibility(
                                db,
                                &call_site,
                                constant.get_scope_id(db),
                                &mut ctx.errors,
                            ),
                        }
                        // The steps before the constant's named its namespace.
                        for step in &steps[..count - 1] {
                            ctx.namespace_of_path_expr.insert(step.get_expr(db));
                        }
                        let named = steps[count - 1].get_expr(db);
                        let ty = Type::new_var(db, constant);
                        ctx.type_of_path_expr.insert(named, ty);
                        ctx.variable_of_path_expr.insert(named, constant);
                        ctx.variables_used.insert(constant);
                        current = ty;
                        place.current_typ = ty;
                        place.current_path = named;
                        skip_to = count;
                        continue;
                    }

                    // Try full FQ resolution (for namespace-qualified paths).
                    if self.try_resolve_as_fq(db, path_expr, multibits, ctx) {
                        return;
                    }

                    // Direct access to a configuration VAR_GLOBAL.
                    // A declared VAR_EXTERNAL resolves above (it's a POU variable),
                    // so reaching here means the global was NOT imported via
                    // VAR_EXTERNAL. We resolve it anyway and record it so the linter
                    // can warn — strict IEC wants an explicit VAR_EXTERNAL.
                    if let PathExprWalkStep::Field { ident, .. } = step
                        && let Some(global) =
                            crate::hir_ty::index_graphs::external_var_lookup(db, ident.ident(db))
                    {
                        // try_resolve_as_fq pushed a "not found" error; this access is
                        // actually valid, so drop it.
                        ctx.errors.pop();
                        // Not from a library's code, which sees no global
                        // (E1008): the program's are the program's.
                        if crate::hir_ty::library::is_library_code(db, ctx.scope.file(db)) {
                            let expr = step.get_expr(db);
                            ctx.errors.push(
                                crate::check::errors::e10_visibility::VisibilityError::OutsideTheLibrary {
                                    text: CallSite::from_scoped(db, &expr).to_string(db),
                                    span: expr.get_span(db),
                                    reached: crate::check::errors::e10_visibility::Reached::Global,
                                }
                                .to_diagnostic(db, ctx.scope.file(db)),
                            );
                            ctx.type_of_path_expr.insert(expr, Type::Never);
                            ctx.type_of_path_expr.insert(path_expr, Type::Never);
                            return;
                        }
                        let ty = Type::new_var_with_multibits(db, global, step_multibits);
                        ctx.type_of_path_expr.insert(step.get_expr(db), ty);
                        ctx.variable_of_path_expr.insert(step.get_expr(db), global);
                        ctx.variables_used.insert(global);
                        ctx.globals_without_external
                            .push((step.get_expr(db), global));
                        if single_step {
                            ctx.type_of_path_expr.insert(path_expr, ty);
                            return;
                        } else {
                            current = ty;
                            place.current_typ = ty;
                            place.current_path = step.get_expr(db);
                            continue;
                        }
                    }

                    // FQ failed. For multi-step paths like TYPE_NAME.field, the first
                    // step may be a DataType used as a constant. Try resolving just the
                    // first step as a POU name and continue walking the remaining steps.
                    // Only DataTypes are allowed here — Functions/FBs are not valid
                    // constant-access targets.
                    if steps.len() > 1
                        && let PathExprWalkStep::Field { ident, .. } = step
                    {
                        let access = NamespaceAccess::new(db, None, *ident);
                        if let name::NameResolution::Pou(pou @ Pou::DataType(_), using) =
                            name::resolve_name(db, &access, path_expr.get_scope_id(db))
                        {
                            if let Some(using) = using {
                                ctx.usings_used.insert(using);
                            }
                            // Remove the FQ error — this path is valid so far.
                            ctx.errors.pop();
                            let ty = Type::new_pou(db, pou);
                            ctx.type_of_path_expr.insert(step.get_expr(db), ty);
                            current = ty;
                            place.current_typ = ty;
                            place.current_path = step.get_expr(db);
                            continue;
                        }
                    }
                }
                return;
            }

            // Shadowing detection: on the first step, if a variable was resolved,
            // check if a POU with the same name is also visible in this scope.
            if is_first_step
                && let Some(Type::Variable((var, _))) =
                    ctx.type_of_path_expr.get(&step.get_expr(db))
            {
                let var_name = var.get_name_ident(db);
                if let name::PouResolution::Found(pou, _) =
                    name::pou_names_res(db, var_name, path_expr.scope_id(db))
                {
                    ctx.variables_shadowing.insert(*var, pou);
                }
            }

            current = ctx.type_of_path_expr_with_adjustments(step.get_expr(db));
        }

        if !single_step {
            crate::hir_ty::resolver::walk::slice_the_end_of_a_path(
                db, steps, current, multibits, ctx,
            );
        }
    }
}

/// The configuration's global that `name`, written alone in the code of
/// `scope`, reads: what the first step of a path is when the walk and the
/// name's resolution find nothing before it, in the order of
/// `Resolver::resolve_path_steps`. The walk takes the scope's variables,
/// its members and its methods, a VAR_EXTERNAL standing for the global of
/// its name; then a POU, a namespace's constant or a PROGRAM of the name
/// comes before a global. A FUNCTION's or a METHOD's own name is never the
/// global: it resolves to the callable, whose result it is. `None` in a
/// library's code, which sees no global (E1008).
pub fn global_of_bare_name<'db>(
    db: &'db dyn WorkspaceDataBase,
    scope: ScopeId<'db>,
    name: crate::hir_def::interned::identifier::Ident,
) -> Option<crate::hir_def::pous::variable::VariableDecl<'db>> {
    match bare_name(db, scope, name, true) {
        BareName::Taken => None,
        BareName::Global => crate::hir_ty::index_graphs::external_var_lookup(db, name.folded(db)),
    }
}

/// What a name written alone reads, as far as a global goes.
enum BareName {
    /// Something other than a global: a variable, a METHOD, a POU.
    Taken,
    /// The configuration's global of its name, through a VAR_EXTERNAL or
    /// with nothing before it.
    Global,
}

/// [`global_of_bare_name`] up to the global, `named` saying whether a POU,
/// a PROGRAM or a METHOD may have the name: the name's resolution, which
/// walks the files, answers with nothing else.
fn bare_name<'db>(
    db: &'db dyn WorkspaceDataBase,
    scope: ScopeId<'db>,
    name: crate::hir_def::interned::identifier::Ident,
    named: bool,
) -> BareName {
    use walk::FieldLookup;
    if crate::hir_ty::library::is_library_code(db, scope.file(db)) {
        return BareName::Taken;
    }
    if let PathResolutionRoot::Value { base } = Resolver::for_scope(db, scope).root {
        match base.resolve_field(db, &name.folded(db)) {
            FieldLookup::NotFound => {}
            FieldLookup::Variable(var) if var.is_external(db) => return BareName::Global,
            _ => return BareName::Taken,
        }
    }
    if !named {
        return BareName::Global;
    }
    let access = NamespaceAccess::new(
        db,
        None,
        crate::hir_def::interned::identifier::SpanIdent::unwritten(scope, name),
    );
    match name::resolve_name(db, &access, scope) {
        name::NameResolution::MethodSelf(_)
        | name::NameResolution::Pou(..)
        | name::NameResolution::Program(_) => BareName::Taken,
        // Unresolved, a name falls to the global, the error dropped.
        name::NameResolution::Ambiguous(_)
        | name::NameResolution::AmbiguousNamespace { .. }
        | name::NameResolution::NotFound => BareName::Global,
    }
}

/// [`global_of_bare_name`] for many scopes and globals, with the names
/// something other than a global may take before it gathered once from the
/// workspace and its libraries: `global_of_bare_name` walks the files for
/// each name it is asked. A global whose name is none of them is what its
/// name alone reads in any code that sees globals.
pub struct NamesBeforeGlobals {
    /// The names of the POUs, the PROGRAMs and the METHODs: what the
    /// resolution of a name may answer with.
    named: rustc_hash::FxHashSet<crate::hir_def::interned::identifier::Ident>,
    /// The names of the variables they declare, but the VAR_EXTERNALs,
    /// which stand for the global of their name: what the walk may take.
    declared: rustc_hash::FxHashSet<crate::hir_def::interned::identifier::Ident>,
}

impl NamesBeforeGlobals {
    pub fn new(db: &dyn WorkspaceDataBase) -> Self {
        use crate::HasName;
        let mut names = Self {
            named: Default::default(),
            declared: Default::default(),
        };
        for file in crate::hir_ty::index_graphs::all_files(db) {
            let index = crate::hir_def::semantic_index::semantic_index(db, file);
            let pous = index
                .global_pous
                .iter()
                .chain(index.namespaces.iter().flat_map(|ns| ns.pous(db).iter()));
            for pou in pous {
                names.named.insert(pou.get_name_ident(db));
                names.declared_in(db, pou.get_scope_id(db));
            }
            for program in index.programs.iter() {
                names.named.insert(program.name(db));
                names.declared_in(db, program.scope_id(db));
            }
        }
        names
    }

    /// What `scope` declares: its variables and its METHODs, with theirs.
    fn declared_in(&mut self, db: &dyn WorkspaceDataBase, scope: ScopeId<'_>) {
        let def_map = scope.def_map(db);
        self.declared.extend(
            def_map
                .global_variables
                .iter()
                .filter(|(_, var)| !var.is_external(db))
                .map(|(name, _)| *name),
        );
        self.named.extend(def_map.declared_methods.keys().copied());
        for method in scope.method_declarations(db).into_iter().flatten() {
            self.named.insert(method.name(db));
            self.declared_in(db, method.get_scope_id(db));
        }
    }

    /// Whether the configuration's `global`, its name written alone in the
    /// code of `scope`, is what the code reads.
    pub fn read_by_name<'db>(
        &self,
        db: &'db dyn WorkspaceDataBase,
        scope: ScopeId<'db>,
        global: crate::hir_def::pous::variable::VariableDecl<'db>,
    ) -> bool {
        let folded = global.name(db);
        let named = self.named.contains(&folded);
        if !named && !self.declared.contains(&folded) {
            return !crate::hir_ty::library::is_library_code(db, scope.file(db));
        }
        matches!(
            bare_name(db, scope, global.name_with_case(db), named),
            BareName::Global
        )
    }
}

/// The POU a path names when it is a name alone, not called, with the USING
/// it was imported through.
fn pou_named<'db>(
    db: &'db dyn WorkspaceDataBase,
    path_expr: BeginPathExpr<'db>,
) -> Option<(Pou<'db>, Option<Using<'db>>)> {
    if path_expr.invocation(db).is_some() {
        return None;
    }
    let path = path_expr.expr(db)?;
    let (access, _) = path.to_namespace_access(db).as_ref()?;
    match name::resolve_name(db, access, path.get_scope_id(db)) {
        name::NameResolution::Pou(pou, using) => Some((pou, using)),
        _ => None,
    }
}

/// Types a name as the POU it names, with the checks a reference to it takes:
/// whether a `{test}` POU may be named here, and the namespace's visibility
/// unless a USING brought it in, which is then marked used.
fn record_pou<'db>(
    db: &'db dyn WorkspaceDataBase,
    path_expr: BeginPathExpr<'db>,
    pou: Pou<'db>,
    using: Option<Using<'db>>,
    multibits: Option<MultibitsPart>,
    ctx: &mut BodyInferenceResult<'db>,
) {
    let Some(path) = path_expr.expr(db) else {
        return;
    };
    let call_site = CallSite::new(path.scope_id(db), path.get_id(db));
    check_test_visibility(db, &call_site, pou.get_scope_id(db), &mut ctx.errors);
    match using {
        Some(using) => {
            ctx.usings_used.insert(using);
        }
        None => check_namespace_visibility(db, &call_site, pou.get_scope_id(db), &mut ctx.errors),
    }
    type_named_pou(db, path, pou, multibits, ctx);
}

/// Types a path as the POU it names. A namespace's constant is a value: the
/// path names its variable, as a VAR_GLOBAL's does, and a partial access of
/// it (`FLAGS.%X3`) is a slice of that value.
fn type_named_pou<'db>(
    db: &'db dyn WorkspaceDataBase,
    path: PathExpr<'db>,
    pou: Pou<'db>,
    multibits: Option<MultibitsPart>,
    ctx: &mut BodyInferenceResult<'db>,
) {
    let Pou::Constant(constant) = pou else {
        ctx.type_of_path_expr.insert(path, Type::new_pou(db, pou));
        return;
    };
    if let Some(mb) = multibits {
        let base = crate::hir_ty::infer::Infer::infer(&constant.spec(db), db);
        crate::hir_ty::resolver::walk::check_multibits_bounds(
            db,
            path,
            base,
            Some(constant),
            mb,
            ctx,
        );
    }
    ctx.type_of_path_expr
        .insert(path, Type::new_var_with_multibits(db, constant, multibits));
    ctx.variable_of_path_expr.insert(path, constant);
    ctx.variables_used.insert(constant);
}

/// What a name means as a value where no POU is walked, in a TYPE's or a
/// CONFIGURATION's initial values: in a STRUCT field's default, the field
/// beside it, which shadows anything else; otherwise a VAR_GLOBAL.
fn namespace_value<'db>(
    db: &'db dyn WorkspaceDataBase,
    ident: crate::hir_def::interned::identifier::Ident,
    scope: ScopeId<'db>,
) -> Option<Type<'db>> {
    if let ScopeKind::Pou(pou @ Pou::DataType(_)) = get_scope(db, scope).kind
        && let Type::Struct(strukt) = Type::new_pou(db, pou).normalize(db)
        && let Some(element) = strukt
            .elements(db)
            .into_iter()
            .find(|element| element.name(db) == ident)
    {
        return Some(Type::StructElement(element));
    }
    crate::hir_ty::index_graphs::external_var_lookup(db, ident)
        .map(|global| Type::Variable((global, None)))
}

/// The callable whose body `base` is, when it has a return value, which that
/// body names by the callable's name: a FUNCTION or a METHOD with a return
/// type. Without one the name is the callable's (E0319 when assigned), and a
/// member of that name stays reachable.
fn own_result<'db>(db: &'db dyn WorkspaceDataBase, base: Type<'db>) -> Option<CallableType<'db>> {
    let callable = match base {
        Type::Function(f) => CallableType::Function(f),
        Type::MethodDecl(m) => CallableType::MethodDecl(m),
        _ => return None,
    };
    callable.return_type(db).map(|_| callable)
}

/// The leading steps of a path that name a namespace's constant: how many,
/// the constant, and the USING it came through. `ORIGIN.y` and `PRIMES[1]`
/// start with one, `Limits.ORIGIN.y` with two, and `Limits.HIGH` is one whole.
pub(crate) fn leading_constant<'db>(
    db: &'db dyn WorkspaceDataBase,
    steps: &[PathExprWalkStep<'db>],
    scope: ScopeId<'db>,
) -> Option<(
    usize,
    crate::hir_def::pous::variable::VariableDecl<'db>,
    Option<Using<'db>>,
)> {
    let mut namespace = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let PathExprWalkStep::Field { ident, .. } = step else {
            return None;
        };
        let access = NamespaceAccess::new(
            db,
            (!namespace.is_empty()).then(|| {
                crate::hir_def::interned::namespace::SpanNamespacePath::from((
                    db, &namespace, scope,
                ))
            }),
            *ident,
        );
        if let name::NameResolution::Pou(Pou::Constant(constant), using) =
            name::resolve_name(db, &access, scope)
        {
            return Some((index + 1, constant, using));
        }
        namespace.push(*ident);
    }
    None
}
