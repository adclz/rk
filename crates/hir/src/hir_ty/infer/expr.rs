// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use db::WorkspaceDataBase;

use crate::check::errors::e08_call::CallError;
use crate::{
    CallSite, HirNodeInfo,
    check::errors::{ToIdeDiagnostic, e03_type::TypeError, e06_enum::EnumError},
    hir_def::{
        expressions::expression::{
            ComparisonOperatorKind, Expr, ExprKind, FoldOperatorKind, MultOperatorKind,
            PrimaryExpr, RefValue, UnaryOperatorKind, VariableAccess,
        },
        expressions::spec::ElementarySpec,
        interned::identifier::SpanIdent,
        pous::variable::VariableDecl,
    },
    hir_ty::{
        body::{Adjustment, BodyInferenceResult},
        infer::{Infer, coerce::CoerceResult, table::InferenceTable},
        resolver::{Resolver, func_call::resolve_func_call},
        ty::Type,
    },
};

pub struct InferExprCtx<'db> {
    pub resolver: Resolver<'db>,
    /// The operation of a place written with an operator, while it is
    /// inferred.
    pub compound: Option<CompoundOperation<'db>>,
}

/// `x + e` for `x += e`, and `a + b` for `a += b := e`.
pub struct CompoundOperation<'db> {
    pub operation: Expr<'db>,
    /// The places it reads: the one written, and in `a += b := e` also `b`,
    /// on the right. Written, each was resolved and checked already, and
    /// its read takes that type rather than being resolved and reported
    /// again.
    pub reads: Vec<VariableAccess<'db>>,
    /// The last place of a chain, whose value a place on its left takes:
    /// `ne := on /= off`.
    pub ends_a_chain: bool,
}

/// The POU's own variadic parameter, which is what `...` reads and nothing
/// else: another local, a member, a name that is nothing, or a POU without a
/// pack is E0814. Left as a silent `Never`, each reached MIR as an internal
/// compiler error.
fn own_pack<'db>(
    db: &'db dyn WorkspaceDataBase,
    expr: Expr<'db>,
    param_id: SpanIdent<'db>,
    inference_results: &mut BodyInferenceResult<'db>,
) -> Option<VariableDecl<'db>> {
    let def_map = expr.scope_id(db).def_map(db);
    let named = def_map.local_variables.get(&param_id.ident(db)).copied();
    // `...` is the ONLY way to consume a pack, so without this every variadic
    // parameter reads as unused (L0201).
    if let Some(var) = named {
        inference_results.variables_used.insert(var);
    }
    match named {
        Some(var) if var.variadic(db) => Some(var),
        _ => {
            let pack = def_map
                .local_variables
                .values()
                .find(|var| var.variadic(db))
                .copied();
            inference_results.errors.push(
                CallError::NotVariadicParameter {
                    call_site: expr.as_call_site(db),
                    name: param_id.with_case,
                    pack,
                }
                .to_diagnostic(db, inference_results.scope.file(db)),
            );
            None
        }
    }
}

impl<'db> InferExprCtx<'db> {
    pub fn new(resolver: Resolver<'db>) -> Self {
        Self {
            resolver,
            compound: None,
        }
    }

    pub fn resolve_expr(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        curr_expr: Expr<'db>,
        inference_results: &mut BodyInferenceResult<'db>,
    ) -> Type<'db> {
        self.resolve_expr_expecting(db, curr_expr, inference_results, None)
    }

    /// [`Self::resolve_expr`] with the type the site EXPECTS the value to
    /// have, when the site knows it before the walk — an assignment resolves
    /// its target first, so the target's type can direct a RETURN-overloaded
    /// call on the right-hand side. The expectation reaches only a call the
    /// site directly consumes (through parentheses); an operand of an
    /// operator is consumed by the OPERATOR, whose result type is not the
    /// site's to promise.
    pub fn resolve_expr_expecting(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        curr_expr: Expr<'db>,
        inference_results: &mut BodyInferenceResult<'db>,
        expected: Option<Type<'db>>,
    ) -> Type<'db> {
        match curr_expr.expr(db) {
            ExprKind::AddOperator { left, right, .. }
            | ExprKind::MultOperator { left, right, .. }
            | ExprKind::BooleanOperator { left, right, .. } => {
                self.resolve_expr(db, *left, inference_results);
                self.resolve_expr(db, *right, inference_results);

                // Use adjusted types to account for array indexing, deref, etc.
                // Kept UNPEELED so a diagnostic can still point at the operand's
                // declaration; subranges are peeled only where the decision
                // needs the base type. A type with named values calculates as
                // its base: `Light#Red + 1` is an INT.
                let operand = |ty: Type<'db>| ty.named_values_base(db).unwrap_or(ty);
                let lhs = operand(inference_results.type_of_expr_with_adjustments(db, *left));
                let rhs = operand(inference_results.type_of_expr_with_adjustments(db, *right));

                let mut ty = match (lhs.has_infer(), rhs.has_infer()) {
                    (true, false) => rhs,
                    (false, true) => lhs,
                    (true, true) => {
                        // since both expression are infer types, we need to unify early
                        let mut table = InferenceTable::new();
                        table.add_type(db, *left, lhs, self.resolver);
                        table.add_type(db, *right, rhs, self.resolver);
                        table.resolve_completly(db, self.resolver, inference_results);
                        table.get_final_type()
                    }
                    // Both concrete: the result is the two operands' join in the
                    // implicit-widening lattice (`ElementarySpec::wider`, the
                    // same join the inference table promotes with). Taking
                    // `lhs` unconditionally made arithmetic order-dependent —
                    // `REAL * INT` yielded REAL but `INT * REAL` yielded INT,
                    // and the coercion check then rejected the latter. Pairs
                    // with no common widening (e.g. `BOOL + REAL`) keep `lhs`
                    // so the coercion check below reports them.
                    // Subranges join through their base type (`INT (0..100)`
                    // adds like an `INT`).
                    _ => match (lhs.normalize(db), rhs.normalize(db)) {
                        (Type::Elementary(l), Type::Elementary(r)) => {
                            l.wider(r).map(Type::Elementary).unwrap_or(lhs)
                        }
                        _ => lhs,
                    },
                };

                // Operator support is decided on the base type: a subrange
                // supports whatever its base supports.
                let normalized_ty = ty.normalize(db);
                let (supported, operator) = match curr_expr.expr(db) {
                    ExprKind::AddOperator { operator, .. } => {
                        (normalized_ty.supports_add(db), operator.as_str())
                    }
                    ExprKind::MultOperator { operator, .. } => (
                        match operator {
                            // RHS part of a Modulo operation has to be an integer.
                            MultOperatorKind::Mod => normalized_ty.supports_mod(db),
                            _ => normalized_ty.supports_mul(db),
                        },
                        operator.as_str(),
                    ),
                    ExprKind::BooleanOperator { operator, .. } => {
                        (normalized_ty.supports_bool_op(db), operator.as_str())
                    }
                    _ => unreachable!(),
                };
                // A handle has no arithmetic and no bits to combine: what two
                // of them made would be a number, which converts to any type
                // (`Type::transient_identity`).
                let handle = [lhs, rhs]
                    .into_iter()
                    .find(|operand| operand.transient_identity(db).is_some());
                let supported = supported && handle.is_none();

                if !supported && !ty.is_never() {
                    // Two operands of one type join into that type, which no
                    // longer names a declaration: `on + TRUE` is reported on
                    // `on`'s, as `s + 'x'` is on `s`'s.
                    let typ = match ty {
                        _ if let Some(handle) = handle => handle,
                        Type::Elementary(_) if lhs.normalize(db) == ty => lhs,
                        _ => ty,
                    };
                    let error = match &self.compound {
                        // `on /= off` names the operator written.
                        Some(compound) if compound.operation == curr_expr => {
                            TypeError::UnsupportedCompoundOperator {
                                typ,
                                operation: curr_expr,
                                ends_a_chain: compound.ends_a_chain,
                            }
                        }
                        _ => TypeError::UnsupportedOperator {
                            call_site: curr_expr.as_call_site(db),
                            typ,
                            operator,
                        },
                    };
                    inference_results
                        .errors
                        .push(error.to_diagnostic(db, inference_results.scope.file(db)));
                    ty = Type::Never;
                }

                inference_results.type_of_expr.insert(curr_expr, ty);
                ty
            }
            // `**` does not join its operands. IEC types it `IN1 : ANY_REAL`,
            // `IN2 : ANY_NUM`, result = IN1's type — the exponent is
            // independent, so the 2 in `x ** 2` is an integer and stays one
            // (MIR casts it to the base at the call). Sharing the arithmetic
            // arm unified them, which took the result from the join
            // (`REAL ** LREAL` yielded LREAL) and asked the exponent to BE the
            // base: `i ** 3.0` with `i : INT` reported "cannot infer <float>
            // to INT" about a literal that never had to be an INT.
            ExprKind::PowerOperator { left, right } => {
                self.resolve_expr(db, *left, inference_results);
                self.resolve_expr(db, *right, inference_results);

                // Each operand resolves in ITS OWN context: a literal takes
                // its default (`2.0` -> REAL, `2` -> INT) — nothing about one
                // operand decides the other. So `2 ** 3.0` rejects the base
                // as an INT, with no complaint about the exponent.
                for operand in [left, right] {
                    let ty = inference_results.type_of_expr_with_adjustments(db, *operand);
                    if ty.has_infer() {
                        let mut table = InferenceTable::new();
                        table.add_type(db, *operand, ty, self.resolver);
                        table.resolve_completly(db, self.resolver, inference_results);
                    }
                }
                let lhs = inference_results.type_of_expr_with_adjustments(db, *left);

                // The result is IN1's type.
                let base = lhs.normalize(db);
                let mut ty = lhs;
                if !base.is_never() && !base.supports_power(db) {
                    inference_results.errors.push(
                        TypeError::UnsupportedOperator {
                            call_site: curr_expr.as_call_site(db),
                            typ: lhs,
                            operator: "**",
                        }
                        .to_diagnostic(db, inference_results.scope.file(db)),
                    );
                    ty = Type::Never;
                }

                inference_results.type_of_expr.insert(curr_expr, ty);
                ty
            }
            ExprKind::ComparisonOperator { left, right, .. } => {
                // resolve operands for their side effects (populating type_of_expr)
                self.resolve_expr(db, *left, inference_results);
                self.resolve_expr(db, *right, inference_results);

                // Record the type the OPERANDS are compared at — their join in
                // the widening lattice, the same `ElementarySpec::wider` used
                // for arithmetic result typing. The comparison itself is BOOL,
                // so without this the operand type is lost and consumers
                // (codegen picking the machine comparison and inserting operand
                // casts) would have to re-derive it.
                let lhs = inference_results
                    .type_of_expr_with_adjustments(db, *left)
                    .normalize(db);
                let rhs = inference_results
                    .type_of_expr_with_adjustments(db, *right)
                    .normalize(db);
                if let (Type::Elementary(l), Type::Elementary(r)) =
                    (lhs.normalize(db), rhs.normalize(db))
                    && let Some(common) = l.wider(r)
                {
                    inference_results
                        .comparison_operand_type
                        .insert(curr_expr, Type::Elementary(common));
                }

                // comparison operators always return BOOL
                let ty = Type::new_bool();
                inference_results.type_of_expr.insert(curr_expr, ty);
                ty
            }
            ExprKind::UnaryOperator { expr, .. } => {
                self.resolve_expr(db, *expr, inference_results);
                // The operand's type after its subscript or dereference:
                // `-a[1]` is a DINT, not the array. Recorded bare, the
                // unary read as its operand's base and `x := -a[1]` was a
                // mismatch with 'ARRAY [0..2] OF DINT'. A type with named values
                // calculates as its base.
                let ty = inference_results.type_of_expr_with_adjustments(db, *expr);
                let ty = ty.named_values_base(db).unwrap_or(ty);
                inference_results.type_of_expr.insert(curr_expr, ty);
                ty
            }
            ExprKind::PrimaryExpr(primary) => {
                if let PrimaryExpr::Literal(elem) = primary
                    && let Err(err) = elem.check(db)
                {
                    let ty: Type = (*elem).into();
                    inference_results.errors.push(
                        TypeError::InferLiteralError {
                            expr: curr_expr,
                            source: None,
                            target: ty,
                            err,
                        }
                        .to_diagnostic(db, inference_results.scope.file(db)),
                    );
                }
                let primary = self.infer_primary(db, primary, inference_results, expected);
                inference_results.type_of_expr.insert(curr_expr, primary);
                inference_results.type_of_expr[&curr_expr]
            }
            ExprKind::FoldExpr { param_id, operator } => {
                let ty = match own_pack(db, curr_expr, *param_id, inference_results) {
                    Some(var) => {
                        let declared = var.spec(db).infer(db);
                        let var_ty = declared.normalize(db);

                        // Check operator-type compatibility
                        let supported = match operator {
                            FoldOperatorKind::Plus | FoldOperatorKind::Minus => {
                                var_ty.supports_add(db)
                            }
                            FoldOperatorKind::Mul => var_ty.supports_mul(db),
                            FoldOperatorKind::Div => var_ty.supports_div(db),
                            FoldOperatorKind::Mod => var_ty.supports_mod(db),
                            FoldOperatorKind::Power => var_ty.supports_power(db),
                            FoldOperatorKind::And
                            | FoldOperatorKind::Or
                            | FoldOperatorKind::Xor => var_ty.supports_bool_op(db),
                            FoldOperatorKind::Eq
                            | FoldOperatorKind::Ne
                            | FoldOperatorKind::Lt
                            | FoldOperatorKind::Gt
                            | FoldOperatorKind::Le
                            | FoldOperatorKind::Ge
                            | FoldOperatorKind::Min
                            | FoldOperatorKind::Max => var_ty.supports_comparison(db),
                        };

                        // A pack its type cannot be was refused where it is
                        // declared (E0811), and a type that failed to resolve
                        // where it is written.
                        if !supported && declared.can_be_variadic(db) {
                            inference_results.errors.push(
                                TypeError::UnsupportedOperator {
                                    call_site: curr_expr.as_call_site(db),
                                    typ: Type::new_var(db, var),
                                    operator: operator.as_str(),
                                }
                                .to_diagnostic(db, inference_results.scope.file(db)),
                            );
                        }

                        if operator.is_comparison() {
                            Type::new_bool()
                        } else {
                            Type::new_var(db, var)
                        }
                    }
                    None => Type::Never,
                };
                inference_results.type_of_expr.insert(curr_expr, ty);
                ty
            }
            ExprKind::PackElement { param_id, index } => {
                self.resolve_expr(db, *index, inference_results);
                self.check_expr(db, *index, inference_results);

                // An untyped literal is pinned to DINT, as a subscript's is.
                let raw = inference_results.type_of_expr_with_adjustments(db, *index);
                if raw.has_infer() {
                    let mut table = InferenceTable::new();
                    table.set_target_type(db, None, Type::Elementary(ElementarySpec::DInt));
                    table.add_type(db, *index, raw, self.resolver);
                    table.resolve_completly(db, self.resolver, inference_results);
                }

                self.refuse_ref_as_value(db, *index, inference_results);

                // Any integer type, as a subscript. `Never` already carries
                // its own diagnostic.
                let index_ty = inference_results.type_of_expr_with_adjustments(db, *index);
                if !index_ty.indexes(db) {
                    inference_results.errors.push(
                        CallError::NonIntegerPackIndex {
                            expr: *index,
                            ty: index_ty,
                        }
                        .to_diagnostic(db, inference_results.scope.file(db)),
                    );
                }

                let ty = match own_pack(db, curr_expr, *param_id, inference_results) {
                    Some(var) => Type::new_var(db, var),
                    None => Type::Never,
                };
                inference_results.type_of_expr.insert(curr_expr, ty);
                ty
            }
        }
    }

    fn infer_primary(
        &mut self,
        db: &'db dyn WorkspaceDataBase,
        to: &PrimaryExpr<'db>,
        inference_result: &mut BodyInferenceResult<'db>,
        expected: Option<Type<'db>>,
    ) -> Type<'db> {
        match to {
            PrimaryExpr::Literal(prim) => (*prim).into(),
            PrimaryExpr::VariableAccess(v)
                if self
                    .compound
                    .as_ref()
                    .is_some_and(|compound| compound.reads.contains(v)) =>
            {
                inference_result.get_type_of_variable_access(db, *v)
            }
            PrimaryExpr::VariableAccess(v) => {
                self.resolver
                    .resolve_variable_access(db, *v, inference_result);

                let ty = inference_result.get_type_of_variable_access(db, *v);
                // `THIS` types as the FB/Class itself, which is also what a
                // bare type NAME types as — so the guard below cannot tell a
                // self-reference from `Worker` written where a value belongs.
                // A self-reference IS a value; whether it fits wherever it was
                // written is for the coercion at that site to say, which is
                // what accepts `f(dev := THIS)` for an interface parameter and
                // still refuses it everywhere no arm accepts an FB.
                // A name that is no value (E0317) types as Never, so the
                // operator or assignment around it does not report it again.
                if !v.is_bare_this(db)
                    && !ty.check_not_direct_type(db, CallSite::from_scoped(db, v), inference_result)
                {
                    return Type::Never;
                }
                ty
            }
            PrimaryExpr::FuncCall(call) => {
                resolve_func_call(db, self.resolver, *call, inference_result, expected);
                // No overload binds the call, which was reported: it has no
                // value, and the result of the one standing in is nobody's.
                if inference_result
                    .resolved_calls
                    .get(call)
                    .is_some_and(|c| c.stand_in)
                {
                    return Type::Never;
                }
                let ty = inference_result.get_type_of_begin_path_expr(db, call.path(db));
                // What a FUNCTION returns of a TYPE marked `{transient}`
                // keeps that TYPE, which normalizing would lose: it is a
                // handle, which converts to no other type.
                match ty.transient_identity(db) {
                    Some(_) => ty.returned(db),
                    None => ty.normalize(db),
                }
            }
            PrimaryExpr::EnumValue { name, variant } => {
                self.resolver.resolve_qualifier(db, *name, inference_result);

                let find_enm = inference_result.type_of_begin_expr_with_adjustments(db, *name);

                // The path names a TYPE; the variant type keeps THAT (name
                // and all), while normalize digs out the enum spec to check
                // the variant against. A path that reaches an enum any other
                // way than through a DataType has no name to carry and falls
                // back to the enum type itself, which coerces identically.
                match find_enm.normalize(db) {
                    Type::Enum(enm) => enm
                        .enum_variants(db)
                        .get(&variant.ident(db))
                        .map(|v| match find_enm {
                            Type::DataType(dt) => Type::EnumVariant(dt, v.name.ident(db)),
                            _ => find_enm,
                        })
                        .unwrap_or_else(|| {
                            // variant not found
                            inference_result.errors.push(
                                EnumError::EnumVariantNotFound {
                                    enum_: enm,
                                    variant_name: *variant,
                                }
                                .to_diagnostic(db, inference_result.scope.file(db)),
                            );
                            find_enm
                        }),
                    _ => {
                        // not an enum
                        inference_result.errors.push(
                            EnumError::NotAnEnum {
                                expr: *name,
                                item: find_enm,
                            }
                            .to_diagnostic(db, inference_result.scope.file(db)),
                        );
                        Type::Never
                    }
                }
            }
            PrimaryExpr::RefValue { value } => match value {
                // Typed for the editor: there is no storage to point at.
                RefValue::Value(value) => {
                    let ty = self.resolve_expr(db, *value, inference_result);
                    if !ty.is_never() {
                        // A bare address that is part of a wider one is the
                        // part's fault, E1423: E0905's help, declare a variable
                        // AT the address, would lead straight back here.
                        let file = inference_result.scope.file(db);
                        let err = match crate::hir_ty::index_graphs::refuse_part_of_wider(
                            db,
                            CallSite::from_scoped(db, value),
                            ty,
                            crate::check::errors::e14_config::WiderAddressUse::Reference,
                        ) {
                            Some(err) => err.to_diagnostic(db, file),
                            None => crate::check::errors::e09_reference::ReferenceError::RefArgumentNotAVariable {
                                expr: *value,
                            }
                            .to_diagnostic(db, file),
                        };
                        inference_result.errors.push(err);
                    }
                    Type::Never
                }
                RefValue::Address(adress) => {
                    // An unknown name, in a TYPE's or a CONFIGURATION's
                    // initial value too, is reported where it is resolved.
                    self.resolver
                        .resolve_begin_path_expr(db, *adress, None, inference_result);

                    let typ = inference_result.type_of_begin_expr_with_adjustments(db, *adress);

                    if let Some(var) =
                        crate::hir_ty::body::statements::edge_input_named(db, *adress, typ)
                    {
                        inference_result.errors.push(
                            crate::check::errors::e02_resolve::ResolveError::EdgeInputAsStorage {
                                access: CallSite::from_scoped(db, adress),
                                var,
                                usage: crate::check::errors::e02_resolve::EdgeUse::Referenced,
                            }
                            .to_diagnostic(db, inference_result.scope.file(db)),
                        );
                    }

                    // A REF_TO is a writable pointer, so one to a constant
                    // would change it.
                    if adress
                        .expr(db)
                        .is_some_and(|path| inference_result.is_constant_place_path(db, path))
                    {
                        inference_result.errors.push(
                            crate::check::errors::e04_init::InitError::ConstantHandedOut {
                                access: CallSite::from_scoped(db, adress),
                                route: crate::check::errors::e04_init::ConstantRoute::Reference,
                                constant: adress
                                    .expr(db)
                                    .and_then(|path| inference_result.constant_root_path(db, path)),
                            }
                            .to_diagnostic(db, inference_result.scope.file(db)),
                        );
                    }

                    // A REF_TO is a writable pointer and nothing tracks what
                    // is stored through it, so an input is refused where the
                    // reference is taken rather than where it is used
                    // (E1419).
                    if let Type::Variable((var, _)) = typ
                        && let Some(dv) = crate::hir_ty::index_graphs::effective_location(db, var)
                        && dv.area(db) == Some(crate::hir_def::pous::variable::LocationArea::Input)
                    {
                        inference_result.errors.push(
                            crate::check::errors::e14_config::ConfigError::WriteToInputLocation {
                                site: CallSite::from_scoped(db, adress),
                                address: compact_str::CompactString::from(dv.to_address(db)),
                                via: crate::check::errors::e14_config::InputWriteRoute::Reference,
                            }
                            .to_diagnostic(db, inference_result.scope.file(db)),
                        );
                    }
                    if let Some(err) = crate::hir_ty::index_graphs::refuse_part_of_wider(
                        db,
                        CallSite::from_scoped(db, adress),
                        typ,
                        crate::check::errors::e14_config::WiderAddressUse::Reference,
                    ) {
                        inference_result
                            .errors
                            .push(err.to_diagnostic(db, inference_result.scope.file(db)));
                    }

                    if let Some(path) = adress.expr(db) {
                        inference_result
                            .path_expr_adjustments
                            .entry(path)
                            .or_default()
                            .push(Adjustment::new_ref(db, typ));
                    };
                    typ
                }
                RefValue::Null => Type::Null,
            },
            // The parentheses take the inner expression's type after its
            // adjustments: `(a[1])` is an element, `(r^)` a value.
            PrimaryExpr::ParenthesizedExpr { expr } => {
                self.resolve_expr_expecting(db, *expr, inference_result, expected);
                inference_result.type_of_expr_with_adjustments(db, *expr)
            }
        }
    }

    pub fn check_expr(
        &self,
        db: &'db dyn WorkspaceDataBase,
        expr: Expr<'db>,
        inference_results: &mut BodyInferenceResult<'db>,
    ) {
        match expr.expr(db) {
            ExprKind::AddOperator { left, right, .. }
            | ExprKind::MultOperator { left, right, .. }
            | ExprKind::PowerOperator { left, right }
            | ExprKind::BooleanOperator { left, right, .. }
            | ExprKind::ComparisonOperator { left, right, .. } => {
                self.check_expr(db, *left, inference_results);
                self.check_expr(db, *right, inference_results);
            }
            ExprKind::UnaryOperator {
                expr: inner_expr, ..
            } => {
                self.check_expr(db, *inner_expr, inference_results);
            }
            ExprKind::PrimaryExpr(PrimaryExpr::ParenthesizedExpr { expr: inner_expr }) => {
                self.check_expr(db, *inner_expr, inference_results);
                // The check may have changed the inner type (an operator
                // its type does not support reads as Never): follow it,
                // with the inner expression's adjustments applied.
                let inner_ty = inference_results.type_of_expr_with_adjustments(db, *inner_expr);
                inference_results.type_of_expr.insert(expr, inner_ty);
            }
            ExprKind::PrimaryExpr(_) | ExprKind::FoldExpr { .. } | ExprKind::PackElement { .. } => {
            }
        }

        // The node itself: an arm below binds its operand as `expr`.
        let node = expr;

        // A `REF()` is no operand. Reported already (`**` on what it points at),
        // the operator says no more.
        let operands = match expr.expr(db) {
            ExprKind::AddOperator { left, right, .. }
            | ExprKind::MultOperator { left, right, .. }
            | ExprKind::PowerOperator { left, right }
            | ExprKind::BooleanOperator { left, right, .. } => [Some(*left), Some(*right)],
            ExprKind::UnaryOperator { expr, .. } => [Some(*expr), None],
            _ => [None, None],
        };
        let reported = inference_results
            .type_of_expr
            .get(&node)
            .is_some_and(Type::is_never);
        // An operator refused for a handle it was given (E0305) says no
        // more: comparing its operands would report the same mistake again.
        if reported
            && operands.into_iter().flatten().any(|operand| {
                inference_results
                    .type_of_expr_with_adjustments(db, operand)
                    .transient_identity(db)
                    .is_some()
            })
        {
            return;
        }
        let refused = !reported
            && operands
                .into_iter()
                .flatten()
                .fold(false, |refused, operand| {
                    self.refuse_ref_as_value(db, operand, inference_results) | refused
                });
        if refused {
            inference_results.type_of_expr.insert(node, Type::Never);
            return;
        }

        match expr.expr(db) {
            ExprKind::AddOperator {
                left,
                operator,
                right,
            } => {
                if let Err(err) = self.coerce_numbers(db, *left, *right, inference_results) {
                    inference_results.errors.push(err.into_non_addable(
                        db,
                        inference_results.type_of_expr[left],
                        CallSite::from_scoped(db, right),
                        *operator,
                    ));
                }
            }
            ExprKind::MultOperator {
                left,
                operator,
                right,
            } => {
                if let Err(err) = self.coerce_numbers(db, *left, *right, inference_results) {
                    inference_results.errors.push(err.into_non_multiplicable(
                        db,
                        inference_results.type_of_expr[left],
                        CallSite::from_scoped(db, right),
                        *operator,
                    ));
                }
            }
            ExprKind::PowerOperator { left: _, right } => {
                // The exponent is not coerced to the base — IEC types it
                // ANY_NUM, so it only has to be numeric. `x ** 'a'` is what
                // this rejects.
                let rhs = inference_results
                    .type_of_expr_with_adjustments(db, *right)
                    .calculates_as(db);
                if !rhs.has_infer() && !rhs.is_never() && !rhs.is_numeric() {
                    inference_results.errors.push(
                        TypeError::UnsupportedOperator {
                            call_site: CallSite::from_scoped(db, right),
                            typ: rhs,
                            operator: "**",
                        }
                        .to_diagnostic(db, inference_results.scope.file(db)),
                    );
                }
            }
            ExprKind::BooleanOperator {
                left,
                operator,
                right,
            } => {
                if let Err(err) = self.coerce_numbers(db, *left, *right, inference_results) {
                    inference_results.errors.push(err.into_non_comparable(
                        db,
                        inference_results.type_of_expr[left],
                        CallSite::from_scoped(db, right),
                    ));
                }
            }
            ExprKind::ComparisonOperator {
                left,
                right,
                operator,
            } if matches!(
                operator,
                ComparisonOperatorKind::Eq | ComparisonOperatorKind::Ne
            ) && self.compares_references(db, *left, *right, inference_results) =>
            {
                inference_results
                    .type_of_expr
                    .insert(expr, Type::new_bool());
            }
            ExprKind::ComparisonOperator {
                left,
                right,
                operator,
            } => {
                if let (Some(a), Some(b)) = (written_ref(db, *left), written_ref(db, *right)) {
                    self.refuse_two_refs(
                        db,
                        expr,
                        (*left, a),
                        (*right, b),
                        operator,
                        inference_results,
                    );
                } else if let Err(err) =
                    self.coerce_expressions(db, *left, *right, inference_results)
                {
                    inference_results.errors.push(err.into_non_comparable(
                        db,
                        inference_results.type_of_expr[left],
                        CallSite::from_scoped(db, right),
                    ));
                } else {
                    // A comparison reads one value on each side: an elementary
                    // value, an enum, a reference. A STRUCT, an ARRAY, an
                    // instance or an interface has no single value to compare.
                    // Named as declared: `Pt`, not the STRUCT behind it.
                    let declared = inference_results.type_of_expr_with_adjustments(db, *left);
                    let operand = declared.normalize(db);
                    let comparable = operand.is_never()
                        || operand.has_infer()
                        || matches!(
                            operand,
                            Type::Elementary(_)
                                | Type::Enum(_)
                                | Type::EnumVariant(..)
                                | Type::RefTo(_)
                                | Type::Null
                        );
                    // A reference compares for equality only: where two
                    // variables sit in memory is no order to rely on. The
                    // type named is the reference's, `NULL < r` included.
                    // A side already reported (`Never`) is not again.
                    let reference = || {
                        let sides = [
                            declared,
                            inference_results.type_of_expr_with_adjustments(db, *right),
                        ];
                        if sides.iter().any(|ty| ty.normalize(db).is_never()) {
                            return None;
                        }
                        let named = |wanted: fn(&Type<'db>) -> bool| {
                            sides.into_iter().find(|ty| wanted(&ty.normalize(db)))
                        };
                        named(|ty| matches!(ty, Type::RefTo(_)))
                            .or_else(|| named(|ty| matches!(ty, Type::Null)))
                    };
                    let ordered = !matches!(
                        operator,
                        ComparisonOperatorKind::Eq | ComparisonOperatorKind::Ne
                    );
                    let unsupported = match comparable {
                        false => Some(declared),
                        true if ordered => reference(),
                        true => None,
                    };
                    if let Some(typ) = unsupported {
                        inference_results.errors.push(
                            TypeError::UnsupportedOperator {
                                call_site: expr.as_call_site(db),
                                typ,
                                operator: operator.as_str(),
                            }
                            .to_diagnostic(db, inference_results.scope.file(db)),
                        );
                    }
                }
                // the return type of a comparison expression is bool
                inference_results
                    .type_of_expr
                    .insert(expr, Type::new_bool());
            }
            ExprKind::UnaryOperator { expr, operator } => {
                match operator {
                    UnaryOperatorKind::Not => {
                        // IEC 61131-3: NOT is defined on ANY_BIT — logical
                        // negation for BOOL, bitwise complement for
                        // BYTE/WORD/DWORD/LWORD. A bit-string operand passes
                        // as-is; everything else must coerce to BOOL.
                        use crate::hir_def::expressions::spec::ElementarySpec;
                        // After its adjustments: `NOT words[1]` on an
                        // ARRAY OF WORD is a bitwise NOT on a WORD.
                        let declared = inference_results
                            .type_of_expr
                            .contains_key(expr)
                            .then(|| inference_results.type_of_expr_with_adjustments(db, *expr));
                        // A handle has no bits to complement, as it has no
                        // arithmetic, and is no BOOL: refused as `-` is.
                        if let Some(declared) = declared
                            && declared.transient_identity(db).is_some()
                        {
                            inference_results.errors.push(
                                TypeError::UnsupportedOperator {
                                    call_site: node.as_call_site(db),
                                    typ: declared,
                                    operator: "NOT",
                                }
                                .to_diagnostic(db, inference_results.scope.file(db)),
                            );
                            inference_results.type_of_expr.insert(node, Type::Never);
                            return;
                        }
                        let operand_ty = declared.map(|declared| declared.calculates_as(db));
                        let is_bit_string = matches!(
                            operand_ty,
                            Some(Type::Elementary(
                                ElementarySpec::Bool
                                    | ElementarySpec::Byte
                                    | ElementarySpec::Word
                                    | ElementarySpec::DWord
                                    | ElementarySpec::LWord
                            ))
                        );
                        // An untyped literal takes the type its context gives
                        // the whole NOT: `w AND NOT 16#0F0F` is a WORD mask.
                        let untyped = operand_ty.is_some_and(|t| t.has_infer());
                        if !is_bit_string
                            && !untyped
                            && let Err(err) = self.coerce_type_with_expr(
                                db,
                                Type::new_bool(),
                                *expr,
                                inference_results,
                            )
                        {
                            inference_results.errors.push(err.into_non_assignable(
                                db,
                                inference_results.type_of_expr[expr],
                                CallSite::from_scoped(db, expr),
                            ));
                        }
                    }
                    UnaryOperatorKind::Minus | UnaryOperatorKind::Plus => {
                        // A sign takes what binary `-` takes: numbers, bit
                        // strings and durations. An untyped literal is
                        // checked once its context types it.
                        let declared = inference_results.type_of_expr_with_adjustments(db, *expr);
                        let operand = declared.calculates_as(db);
                        if !operand.has_infer()
                            && !operand.is_never()
                            && (!operand.supports_add(db)
                                || declared.transient_identity(db).is_some())
                        {
                            inference_results.errors.push(
                                TypeError::UnsupportedOperator {
                                    call_site: node.as_call_site(db),
                                    typ: declared,
                                    operator: match operator {
                                        UnaryOperatorKind::Minus => "-",
                                        _ => "+",
                                    },
                                }
                                .to_diagnostic(db, inference_results.scope.file(db)),
                            );
                            inference_results.type_of_expr.insert(node, Type::Never);
                        }
                    }
                }
            }
            ExprKind::PrimaryExpr(_) | ExprKind::FoldExpr { .. } | ExprKind::PackElement { .. } => { /* already checked in infer_expr */
            }
        }
    }

    pub fn coerce_var_decl_with_expr(
        &self,
        db: &'db dyn WorkspaceDataBase,
        var: VariableDecl<'db>,
        rhs: Expr<'db>,
        inference_results: &mut BodyInferenceResult<'db>,
    ) -> CoerceResult<'db> {
        let lhs = Type::new_var(db, var);
        let to = inference_results.type_of_expr[&rhs];
        let errors_before = inference_results.errors.len();

        let mut table = InferenceTable::new();
        table.set_target_type(db, Some(lhs.into()), lhs);
        table.add_type(db, rhs, to, self.resolver);
        table.resolve_completly(db, self.resolver, inference_results);

        let result = lhs.coerce_with_type(
            db,
            inference_results.type_of_expr_with_adjustments(db, rhs),
            inference_results.adjustments_of_expr(db, rhs),
            self.resolver,
        );
        // Only when this assignment is otherwise clean. A value that already
        // failed against the BASE type (`-1` for a UINT subrange) is reported
        // there; adding "outside subrange" would be two errors for one mistake.
        if result.is_ok()
            && inference_results.errors.len() == errors_before
            && let Some(err) = lhs.subrange_violation(db, rhs)
        {
            inference_results
                .errors
                .push(err.to_diagnostic(db, inference_results.scope.file(db)));
        }
        if result.is_ok() {
            record_coercion_target(db, lhs, rhs, inference_results);
        }
        result
    }

    pub fn coerce_var_access_with_expr(
        &self,
        db: &'db dyn WorkspaceDataBase,
        var: VariableAccess<'db>,
        rhs: Expr<'db>,
        inference_results: &mut BodyInferenceResult<'db>,
    ) -> CoerceResult<'db> {
        self.coerce_var_access_impl(db, var, rhs, inference_results, true)
    }

    /// A link of a chain `a := b := e`: `var` is written the value of the
    /// place `source`, as `a := b` would write it. A place has its own type,
    /// so nothing is left to infer, and its bounds are checked as it is
    /// stored.
    pub fn coerce_var_access_with_place(
        &self,
        db: &'db dyn WorkspaceDataBase,
        var: VariableAccess<'db>,
        source: VariableAccess<'db>,
        inference_results: &BodyInferenceResult<'db>,
    ) -> CoerceResult<'db> {
        let lhs = inference_results.type_of_variable_access_with_adjustments(db, var);
        lhs.coerce_with_type(
            db,
            inference_results.type_of_variable_access_with_adjustments(db, source),
            inference_results.adjustments_of_var_access(db, source),
            self.resolver,
        )
    }

    /// As [`Self::coerce_var_access_with_expr`], without the subrange bounds
    /// check: for an expression COMPARED with the variable rather than stored
    /// into it.
    ///
    /// A FOR limit and step bound the iteration; they are not values the
    /// counter takes. `FOR i := 0 TO 12 BY 7` over `INT (0..10)` observes 0 and
    /// 7 and never 14, which is the rule the runtime check implements — so
    /// refusing it here would reject a correct program on a number it does not
    /// reach. The initial value is stored, and keeps its check.
    pub fn coerce_var_access_compared_with_expr(
        &self,
        db: &'db dyn WorkspaceDataBase,
        var: VariableAccess<'db>,
        rhs: Expr<'db>,
        inference_results: &mut BodyInferenceResult<'db>,
    ) -> CoerceResult<'db> {
        self.coerce_var_access_impl(db, var, rhs, inference_results, false)
    }

    fn coerce_var_access_impl(
        &self,
        db: &'db dyn WorkspaceDataBase,
        var: VariableAccess<'db>,
        rhs: Expr<'db>,
        inference_results: &mut BodyInferenceResult<'db>,
        check_bounds: bool,
    ) -> CoerceResult<'db> {
        let lhs = inference_results.type_of_variable_access_with_adjustments(db, var);
        let to = inference_results.type_of_expr[&rhs];
        let errors_before = inference_results.errors.len();

        let mut table = InferenceTable::new();
        table.set_target_type(
            db,
            Some(
                inference_results
                    .get_type_of_variable_access(db, var)
                    .into(),
            ),
            lhs,
        );
        table.add_type(db, rhs, to, self.resolver);
        table.resolve_completly(db, self.resolver, inference_results);

        let rhs_ = rhs.expr(db);

        let result = lhs.coerce_with_type(
            db,
            inference_results.type_of_expr_with_adjustments(db, rhs),
            inference_results.adjustments_of_expr(db, rhs),
            self.resolver,
        );
        // See `coerce_var_decl_with_expr`: bounds are only meaningful for an
        // assignment that is otherwise clean.
        if check_bounds
            && result.is_ok()
            && inference_results.errors.len() == errors_before
            && let Some(err) = lhs.subrange_violation(db, rhs)
        {
            inference_results
                .errors
                .push(err.to_diagnostic(db, inference_results.scope.file(db)));
        }
        if result.is_ok() {
            record_coercion_target(db, lhs, rhs, inference_results);
        }
        result
    }

    pub fn coerce_type_with_expr(
        &self,
        db: &'db dyn WorkspaceDataBase,
        lhs: Type<'db>,
        rhs: Expr<'db>,
        inference_results: &mut BodyInferenceResult<'db>,
    ) -> CoerceResult<'db> {
        let to = inference_results.type_of_expr[&rhs];

        let mut table = InferenceTable::new();
        table.set_target_type(db, None, lhs);
        table.add_type(db, rhs, to, self.resolver);

        table.resolve_completly(db, self.resolver, inference_results);

        lhs.coerce_with_type(
            db,
            inference_results.type_of_expr_with_adjustments(db, rhs),
            inference_results.adjustments_of_expr(db, rhs),
            self.resolver,
        )
    }

    /// `REF(x)` where a value belongs. It is typed as what it points at, with the
    /// reference in its adjustment, and it is no value of that type: `REF(i) + 1`
    /// was address arithmetic. Reports it, and says whether it did.
    pub(crate) fn refuse_ref_as_value(
        &self,
        db: &'db dyn WorkspaceDataBase,
        expr: Expr<'db>,
        inference_results: &mut BodyInferenceResult<'db>,
    ) -> bool {
        let Some(reference) = written_ref(db, expr) else {
            return false;
        };
        let target = inference_results.type_of_expr_with_adjustments(db, reference);
        if !target.is_never() {
            inference_results.errors.push(
                TypeError::RefAsValue { expr, target }
                    .to_diagnostic(db, inference_results.scope.file(db)),
            );
        }
        true
    }

    /// Whether `=` or `<>` compares a `REF()` with a reference to the same type,
    /// `NULL` or another `REF()`. A `REF()` is typed as what it points at, with
    /// the reference in its adjustment, so the rules for two values do not read
    /// it: `REF(x) = r` was refused on an array, and `REF(x) = REF(y)` on anything.
    fn compares_references(
        &self,
        db: &'db dyn WorkspaceDataBase,
        left: Expr<'db>,
        right: Expr<'db>,
        inference_results: &BodyInferenceResult<'db>,
    ) -> bool {
        let (reference, other) = match (written_ref(db, left), written_ref(db, right)) {
            (Some(a), Some(b)) => return same_target(db, a, b, inference_results),
            (Some(reference), None) => (reference, right),
            (None, Some(reference)) => (reference, left),
            (None, None) => return false,
        };
        let held = inference_results.type_of_expr_with_adjustments(db, other);
        match held.normalize(db) {
            Type::Null => true,
            Type::RefTo(_) => held
                .coerce_with_type(
                    db,
                    inference_results.type_of_expr_with_adjustments(db, reference),
                    inference_results.adjustments_of_expr(db, reference),
                    self.resolver,
                )
                .is_ok(),
            _ => false,
        }
    }

    /// `REF(a)` against `REF(b)` where [`Self::compares_references`] did not take
    /// them: they point at two types, or the operator is an order, which no
    /// reference has. Each is typed as what it points at, so the report says
    /// what it is.
    fn refuse_two_refs(
        &self,
        db: &'db dyn WorkspaceDataBase,
        comparison: Expr<'db>,
        (left, a): (Expr<'db>, Expr<'db>),
        (right, b): (Expr<'db>, Expr<'db>),
        operator: &ComparisonOperatorKind,
        inference_results: &mut BodyInferenceResult<'db>,
    ) {
        let written = |expr| inference_results.type_of_expr_with_adjustments(db, expr);
        let (lhs, rhs) = (written(a), written(b));
        if lhs.is_never() || rhs.is_never() {
            return;
        }
        let error = if same_target(db, a, b, inference_results) {
            TypeError::RefUnordered {
                target: lhs,
                operator: operator.as_str(),
                call_site: comparison.as_call_site(db),
            }
        } else {
            let last = |expr| {
                inference_results
                    .adjustments_of_expr(db, expr)
                    .and_then(|adjustments| adjustments.last().cloned())
            };
            TypeError::NotComparable {
                base_target: inference_results.type_of_expr[&left],
                lhs,
                lhs_adjustment: last(a),
                rhs,
                adjustment: last(b),
                expr: CallSite::from_scoped(db, &right),
            }
        };
        inference_results
            .errors
            .push(error.to_diagnostic(db, inference_results.scope.file(db)));
    }

    /// The operands of a calculation, where two types with named values are two
    /// numbers: `Light#Red + Colour#Blue` adds two INTs.
    fn coerce_numbers(
        &self,
        db: &'db dyn WorkspaceDataBase,
        left: Expr<'db>,
        right: Expr<'db>,
        inference_results: &mut BodyInferenceResult<'db>,
    ) -> CoerceResult<'db> {
        let types = [left, right]
            .map(|operand| inference_results.type_of_expr_with_adjustments(db, operand));
        if types.iter().all(|ty| ty.named_values_base(db).is_some()) {
            return Ok(());
        }
        self.coerce_expressions(db, left, right, inference_results)
    }

    fn coerce_expressions(
        &self,
        db: &'db dyn WorkspaceDataBase,
        left: Expr<'db>,
        right: Expr<'db>,
        inference_results: &mut BodyInferenceResult<'db>,
    ) -> CoerceResult<'db> {
        let lhs_ty = inference_results.type_of_expr_with_adjustments(db, left);
        let rhs_ty = inference_results.type_of_expr_with_adjustments(db, right);

        let mut table = InferenceTable::new();
        table.add_type(db, left, lhs_ty, self.resolver);
        table.add_type(db, right, rhs_ty, self.resolver);

        table.resolve_completly(db, self.resolver, inference_results);

        let l = inference_results.type_of_expr_with_adjustments(db, left);
        let r = inference_results.type_of_expr_with_adjustments(db, right);

        // A `REF()` is a reference, one way: read back as a value of what it
        // points at, the other way round, `i = REF(i)` compared the two.
        match (written_ref(db, left), written_ref(db, right)) {
            (None, Some(reference)) => {
                return l.coerce_with_type(
                    db,
                    r,
                    inference_results.adjustments_of_expr(db, reference),
                    self.resolver,
                );
            }
            (Some(reference), None) => {
                return r.coerce_with_type(
                    db,
                    l,
                    inference_results.adjustments_of_expr(db, reference),
                    self.resolver,
                );
            }
            _ => {}
        }

        // The two operands of a binary operator are commutative for coercion:
        // they are compatible iff EITHER widens to the other (they share a
        // common type in the widening lattice). Coercing only `right -> left`
        // made `INT * REAL` an error while `REAL * INT` compiled. Try both
        // directions; report the original (left-anchored) error if neither
        // works, so genuine mismatches (e.g. BOOL * REAL) still fail.
        match l.coerce_with_type(
            db,
            r,
            inference_results.adjustments_of_expr(db, right),
            self.resolver,
        ) {
            Ok(()) => Ok(()),
            Err(err) => match r.coerce_with_type(
                db,
                l,
                inference_results.adjustments_of_expr(db, left),
                self.resolver,
            ) {
                Ok(()) => Ok(()),
                Err(_) => Err(err),
            },
        }
    }
}

/// Whether two `REF()`s point at one type, a STRING's capacity included, as a
/// reference bound to a `REF()` must.
fn same_target<'db>(
    db: &'db dyn WorkspaceDataBase,
    a: Expr<'db>,
    b: Expr<'db>,
    inference_results: &BodyInferenceResult<'db>,
) -> bool {
    use crate::hir_ty::infer::{coerce::same_type, normalize::declared_capacity_of};
    let written = |expr| inference_results.type_of_expr_with_adjustments(db, expr);
    let (a, b) = (written(a), written(b));
    same_type(db, a.normalize(db), b.normalize(db))
        && declared_capacity_of(db, a) == declared_capacity_of(db, b)
}

/// The `REF()` written at `expr`, through its parentheses.
fn written_ref<'db>(db: &'db dyn WorkspaceDataBase, mut expr: Expr<'db>) -> Option<Expr<'db>> {
    loop {
        match expr.expr(db) {
            ExprKind::PrimaryExpr(PrimaryExpr::ParenthesizedExpr { expr: inner }) => expr = *inner,
            ExprKind::PrimaryExpr(PrimaryExpr::RefValue {
                value: RefValue::Address(_),
            }) => return Some(expr),
            _ => return None,
        }
    }
}

/// Record the type `rhs` is converted to, for a coercion that was accepted.
///
/// Only elementary lanes: a conversion between machine widths is the one a
/// consumer has to emit, and it is the one that was being decided twice.
fn record_coercion_target<'db>(
    db: &'db dyn WorkspaceDataBase,
    target: Type<'db>,
    rhs: Expr<'db>,
    inference_results: &mut BodyInferenceResult<'db>,
) {
    let target = target.normalize(db);
    if let Type::Elementary(_) = target {
        inference_results.coercion_target.insert(rhs, target);
    }
}
