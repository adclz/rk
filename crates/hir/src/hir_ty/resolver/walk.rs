// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use std::cmp::Ordering;

use db::WorkspaceDataBase;

use crate::check::errors::e04_init::InitError;
use crate::check::errors::e05_array::ArrayError;
use crate::check::errors::e09_reference::ReferenceError;
use crate::check::errors::e14_config::ConfigError;
use crate::{
    HasModifiers, HirNodeInfo,
    check::errors::{ToIdeDiagnostic, e02_resolve::ResolveError},
    hir_def::{
        expressions::{
            expression::{BeginPathExpr, InitExpr, MultibitsPart, PathExpr, PathExprKind},
            invocation::{Invocation, InvocationKind},
            spec::StructElement,
        },
        interned::identifier::{Ident, SpanIdent},
        pous::{pou::Pou, variable::VariableDecl},
        scope::{ScopeId, ScopeKind},
        semantic_index::get_scope,
    },
    hir_ty::{
        body::{Adjust, Adjustment, BodyInferenceResult, IndexedArray, IndexedType, NullState},
        expr_store::{InitExprWalkStep, PathExprWalkStep},
        head::init_inference::InitExprInferenceResult,
        infer::Infer,
        oop::{MethodRef, class_members, instance_members},
        resolver::{Resolver, invocation::resolve_invocation, visibility::check_visibility},
        ty::{Size, Type},
    },
};

/// When walking a path expression, we need to keep track of the parent type.
///
/// The parent type is either a variable or a data type.
/// This is only useful to create accurate diagnostics.
#[derive(Debug, Copy, Clone)]
pub struct PathPlaceBuilder<'db> {
    pub current_typ: Type<'db>,
    pub current_path: PathExpr<'db>,
}

/// When walking an init expression, we need to keep track of the parent type.
///
/// The parent type is either a variable or a data type.
/// This is only useful to create accurate diagnostics.
#[derive(Debug, Copy, Clone)]
pub struct InitPlaceBuilder<'db> {
    pub current_init_typ: Type<'db>,
}

/// Why `var`, found by name from `scope`, cannot be used there: its storage
/// is not where the name reaches. A VAR_TEMP lives while its own body runs,
/// a VAR_EXTERNAL names a global that no instance holds, and a METHOD's
/// variables live while it runs. `bare` is a name its body says by itself;
/// anything else is a step through an instance or `THIS^`.
fn out_of_reach<'db>(
    db: &'db dyn WorkspaceDataBase,
    var: VariableDecl<'db>,
    bare: bool,
    scope: ScopeId<'db>,
) -> Option<crate::check::errors::e02_resolve::Unreachable> {
    use crate::check::errors::e02_resolve::{TempRoute, Unreachable};
    use crate::hir_def::pous::variable::VariableKind;
    let owner = var.get_scope_id(db);
    let own_body = bare && owner == scope;
    if matches!(
        get_scope(db, owner).kind,
        ScopeKind::MethodDecl(_) | ScopeKind::MethodProt(_)
    ) {
        return (!own_body).then_some(Unreachable::CallVariable);
    }
    match var.kind(db) {
        VariableKind::Temp if !own_body => {
            let route = if !bare {
                TempRoute::Path
            } else if matches!(get_scope(db, scope).kind, ScopeKind::MethodDecl(_))
                && get_scope(db, scope).parent == Some(owner)
            {
                TempRoute::Method
            } else {
                TempRoute::OtherBody
            };
            Some(Unreachable::Temp { route })
        }
        VariableKind::External if !bare => Some(Unreachable::External),
        _ => None,
    }
}

/// A VAR_TEMP one of `pou`'s bases declares under `name`, nearest first.
fn inherited_temp<'db>(
    db: &'db dyn WorkspaceDataBase,
    pou: Pou<'db>,
    name: &Ident,
) -> Option<VariableDecl<'db>> {
    use crate::hir_def::pous::variable::VariableKind;
    crate::hir_ty::oop::ancestry(db, pou)
        .chain
        .iter()
        .skip(1)
        .find_map(|base| {
            Type::new_pou(db, *base)
                .as_walkable_scope(db)?
                .def_map(db)
                .global_variables
                .get(name)
                .copied()
                .filter(|var| var.kind(db) == VariableKind::Temp)
        })
}

/// Result of looking up a field by name on a type.
pub(crate) enum FieldLookup<'db> {
    StructElement(StructElement<'db>),
    Variable(VariableDecl<'db>),
    Method(MethodRef<'db>),
    NotFound,
}

/// Check that a multibit access offset is within the bounds of the base it
/// slices.
///
/// `base_type` is the type the slice actually applies to, which is NOT always
/// a declaration's: `arr[k].7` slices the ELEMENT and `s.fld.15` the FIELD.
/// Measuring those against the array or the struct let every out-of-range
/// offset through, and lowering — which does read the element's width — then
/// failed with an internal compiler error on a body `check` had passed.
pub(crate) fn check_multibits_bounds<'db>(
    db: &'db dyn WorkspaceDataBase,
    expr: PathExpr<'db>,
    base_type: Type<'db>,
    var: Option<VariableDecl<'db>>,
    multibits: MultibitsPart,
    ctx: &mut BodyInferenceResult<'db>,
) {
    if let Some(fault) = multibits_fault(db, expr, base_type, var, multibits) {
        ctx.errors.push(fault.to_diagnostic(db, ctx.scope.file(db)));
    }
}

/// A partial access at the end of a path of several steps (`SX[SN].0`, `s.fld.0`,
/// `THIS.s.fld.0`), applied once its indexing and dereferencing are done. `current`
/// is what the walk landed on, the element of `arr[k]` or the field of `s.fld`,
/// which is what the slice applies to and what its offset has to fit inside.
pub(crate) fn slice_the_end_of_a_path<'db>(
    db: &'db dyn WorkspaceDataBase,
    steps: &[PathExprWalkStep<'db>],
    current: Type<'db>,
    multibits: Option<MultibitsPart>,
    ctx: &mut BodyInferenceResult<'db>,
) {
    let (Some(multibits), Some(last_step)) = (multibits, steps.last()) else {
        return;
    };
    let last_expr = last_step.get_expr(db);
    check_multibits_bounds(db, last_expr, current, None, multibits, ctx);
    let slice = crate::hir_ty::infer::normalize::multibits_to_type(db, multibits);
    // The step's type, and the last adjustment's target (an index's), are the slice.
    ctx.type_of_path_expr.insert(last_expr, slice);
    if let Some(adjustments) = ctx.path_expr_adjustments.get_mut(&last_expr)
        && let Some(last_adj) = adjustments.last_mut()
    {
        last_adj.target = slice;
    }
}

/// What is wrong with a partial access of a `base_type`, if anything: what
/// [`check_multibits_bounds`] reports, for a task parameter too, which no
/// body reads.
pub(crate) fn multibits_fault<'db>(
    db: &'db dyn WorkspaceDataBase,
    expr: PathExpr<'db>,
    base_type: Type<'db>,
    var: Option<VariableDecl<'db>>,
    multibits: MultibitsPart,
) -> Option<ConfigError<'db>> {
    // As declared, to be shown: normalized, a STRUCT's name reads 'STRUCT'.
    let declared = base_type;
    let base_type = base_type.calculates_as(db);
    if base_type.is_never() {
        return None;
    }
    let (MultibitsPart::Offset(offset) | MultibitsPart::AccessOffset { offset, .. }) = multibits;
    if offset.ident(db).text(db).is_empty() {
        // `b.%Xi`: the position is missing, and the syntax error says so.
        return None;
    }

    let Some(slice) = crate::hir_ty::infer::normalize::multibits_slice(db, multibits) else {
        // A size naming no slice reaches lowering as a BOOL that lowering
        // cannot emit, so it is refused here instead. `%BX1` is one too: the
        // size is one letter, and reading only the first took it for `%B1`.
        let MultibitsPart::AccessOffset { access, .. } = multibits else {
            return None;
        };
        return Some(ConfigError::UnknownMultibitsAccess {
            expr,
            access: access.text(db).clone(),
        });
    };

    // Only a bit string, an integer or a BOOL has parts. The others passed
    // here unchecked: a REAL's or an ARRAY's reached lowering, which emitted
    // an invalid module or stopped with an internal compiler error. A value
    // of a TYPE marked `{transient}` has none either: its bits are a handle,
    // which a part read into another type, or written from one, would carry
    // past the rule that it converts to no other type.
    if !base_type.takes_partial_access() || declared.transient_identity(db).is_some() {
        return Some(ConfigError::PartialAccessWithoutParts {
            expr,
            var,
            base_type: declared,
        });
    }
    let Size::Size(base_bits) = base_type.get_size() else {
        return None;
    };
    let (access_bits, offset_val) = (slice.width, slice.index);

    // The access occupies `access_bits` starting at position `offset_val * access_bits`.
    // Valid when: (offset_val + 1) * access_bits <= base_bits
    if (offset_val + 1) * access_bits > base_bits {
        let max_offset = (access_bits <= base_bits).then(|| base_bits / access_bits - 1);
        return Some(ConfigError::MultibitsOutOfRange {
            expr,
            var,
            offset: offset_val,
            access_bits,
            max_offset,
            base_type,
        });
    }
    None
}

/// The FB/Class that declares a method — its enclosing POU, reached via the
/// method scope's parent. Used to resolve bare member access inside a method as
/// an implicit `THIS`.
fn method_owner_pou<'db>(db: &'db dyn WorkspaceDataBase, m: MethodRef<'db>) -> Option<Pou<'db>> {
    let parent = get_scope(db, m.get_scope_id(db)).parent?;
    match get_scope(db, parent).kind {
        ScopeKind::Pou(pou) => Some(pou),
        _ => None,
    }
}

impl<'db> Type<'db> {
    /// Peel through `Variable`, `DataType` and `StructElement` wrappers,
    /// returning the inner spec type and any multibits qualifier.
    fn peel_to_spec(
        &self,
        db: &'db dyn WorkspaceDataBase,
    ) -> Option<(Type<'db>, Option<MultibitsPart>)> {
        match self {
            Type::Variable((v, multibits)) => Some((v.spec(db).infer(db), *multibits)),
            // A name that is its own alias, `TYPE A : B; B : A;`, peels to
            // itself for ever: the walks below recurse on what this
            // answers. It has no identity (`normalize` says `Never`), so
            // the step is taken on `Never`, which reports nothing more
            // than the cycle already did.
            Type::DataType(_) if self.normalize(db).is_never() => Some((Type::Never, None)),
            Type::DataType(dt) => Some((dt.spec(db).infer(db), None)),
            Type::StructElement(st) => Some((st.spec(db).infer(db), None)),
            _ => None,
        }
    }

    /// If this type can have variables/methods (Function / FunctionBlock / Class / Program / Method),
    /// return its scope id.
    pub(crate) fn as_walkable_scope(&self, db: &'db dyn WorkspaceDataBase) -> Option<ScopeId<'db>> {
        match self {
            Type::Function(f) => Some(f.scope_id(db)),
            Type::FunctionBlock(fb) => Some(fb.scope_id(db)),
            Type::Class(c) => Some(c.scope_id(db)),
            Type::Interface(i) => Some(i.scope_id(db)),
            Type::Program(p) => Some(p.scope_id(db)),
            Type::MethodDecl(m) => Some(m.get_scope_id(db)),
            _ => None,
        }
    }

    /// Resolve a named field on this (concrete) type, as the POU's own code
    /// sees it: its variables, its own then the inherited ones, before its
    /// methods, its own then the inherited ones. A variable and a method may
    /// share a name, and inside the POU the variable is the one found (`THIS`
    /// included); L0120 warns.
    pub(crate) fn resolve_field(
        &self,
        db: &'db dyn WorkspaceDataBase,
        name: &Ident,
    ) -> FieldLookup<'db> {
        match self {
            Type::Struct(st) => match st.struct_elements(db).get(name) {
                Some(field) => FieldLookup::StructElement(*field),
                None => FieldLookup::NotFound,
            },
            _ => {
                if let Some(scope) = self.as_walkable_scope(db) {
                    let def_map = scope.def_map(db);
                    // Inherited state and behaviour both come from the
                    // EXTENDS chain. `instance_members` is HIR's own resolved
                    // member list — the same one the MIR layout is built
                    // from — so an inherited field is reachable through an
                    // instance (`derived.base_field`) exactly where the layout
                    // says it lives.
                    let inherited_var = || {
                        self.as_pou(db).and_then(|pou| {
                            instance_members(db, pou)
                                .iter()
                                .find(|m| m.var.name(db) == *name)
                                .map(|m| m.var)
                        })
                    };
                    if let Some(var) = def_map.global_variables.get(name) {
                        FieldLookup::Variable(*var)
                    } else if let Some(var) = inherited_var() {
                        FieldLookup::Variable(var)
                    } else if let Some(m) = def_map.declared_methods.get(name) {
                        FieldLookup::Method(*m)
                    } else if let Some(pou) = self.as_pou(db) {
                        match class_members(db, pou).methods.get(name) {
                            Some(member) => FieldLookup::Method(member.method),
                            // A base's VAR_TEMP belongs to the base's own
                            // body: found, for the reach check to say so
                            // (E0209) rather than call the name unknown.
                            None => inherited_temp(db, pou, name)
                                .map_or(FieldLookup::NotFound, FieldLookup::Variable),
                        }
                    } else if let Type::MethodDecl(m) = self {
                        // Inside a method body, a bare name that isn't one of the
                        // method's own locals/params/return resolves to a MEMBER of
                        // the enclosing FB/Class — an implicit THIS. Method-locals
                        // (checked above) shadow members, as in IEC.
                        // Recurse on the owner so its own members AND inherited ones
                        // are covered.
                        match method_owner_pou(db, *m) {
                            Some(owner) => Type::new_pou(db, owner).resolve_field(db, name),
                            None => FieldLookup::NotFound,
                        }
                    } else {
                        FieldLookup::NotFound
                    }
                } else {
                    FieldLookup::NotFound
                }
            }
        }
    }

    /// [`Self::resolve_field`] for a member named through an instance from
    /// outside its POU (`o.STEP()`). A variable the POU keeps to itself
    /// (VAR, VAR_TEMP, VAR_EXTERNAL) gives way to a method of the same name:
    /// outside the POU the name is the method. Such a variable is still shown
    /// (an unspecified member is PUBLIC), and stays reachable where no method
    /// takes its name.
    pub(crate) fn resolve_member_from_outside(
        &self,
        db: &'db dyn WorkspaceDataBase,
        name: &Ident,
    ) -> FieldLookup<'db> {
        use crate::hir_def::pous::variable::VariableKind;
        let found = self.resolve_field(db, name);
        let FieldLookup::Variable(var) = found else {
            return found;
        };
        if !matches!(
            var.kind(db),
            VariableKind::Var | VariableKind::Temp | VariableKind::External
        ) {
            return found;
        }
        let Some(scope) = self.as_walkable_scope(db) else {
            return found;
        };
        let key = name;
        if let Some(m) = scope.def_map(db).declared_methods.get(key) {
            return FieldLookup::Method(*m);
        }
        match self
            .as_pou(db)
            .and_then(|pou| class_members(db, pou).methods.get(key).copied())
        {
            Some(member) => FieldLookup::Method(member.method),
            None => found,
        }
    }

    /// Whether code in `scope` sees this type from inside: it is the POU the
    /// code belongs to (a method's owner included) or the method itself.
    fn seen_from_inside(&self, db: &'db dyn WorkspaceDataBase, scope: ScopeId<'db>) -> bool {
        if matches!(self, Type::MethodDecl(_)) {
            return true;
        }
        let owner = match get_scope(db, scope).kind {
            ScopeKind::MethodDecl(_) => get_scope(db, scope)
                .parent
                .map(|parent| get_scope(db, parent).kind),
            kind => Some(kind),
        };
        match (owner, self.as_pou(db)) {
            (Some(ScopeKind::Pou(owner)), Some(pou)) => owner == pou,
            _ => true,
        }
    }
}

impl<'db> Type<'db> {
    pub fn walk_begin_path_expr(
        &self,
        db: &'db dyn WorkspaceDataBase,
        expr: BeginPathExpr<'db>,
        multibits: Option<MultibitsPart>,
        ctx: &mut BodyInferenceResult<'db>,
        callee: bool,
    ) {
        // A begin path expr can either have:
        // - an invocation
        // - a path expression
        // - an invocation and a path expression

        if let Some(invocation) = expr.invocation(db) {
            let Some(pou) = resolve_invocation(db, ctx.scope, invocation, ctx) else {
                return;
            };

            if let Some(path_expr) = expr.expr(db) {
                self.walk_invocation_path(db, invocation, pou, path_expr, multibits, ctx);
            }
            return;
        }

        if let Some(path) = expr.expr(db) {
            Resolver::for_scope(db, path.scope_id(db))
                .resolve_path_steps(*self, db, path, multibits, ctx, callee)
        }
    }

    /// Walk a path that follows an invocation keyword (`THIS`, `SUPER`, `SUPER()`).
    ///
    /// ```text
    /// CLASS:
    ///   9a THIS:    Reference to own methods
    ///   9b SUPER:   Access reference to method in base class
    /// FUNCTION BLOCKS:
    ///  10a THIS:    Reference to own methods
    ///  10b SUPER:   Access reference to method in base function block
    ///  10c SUPER(): Access reference to body in base function block
    /// ```
    fn walk_invocation_path(
        &self,
        db: &'db dyn WorkspaceDataBase,
        invocation: Invocation<'db>,
        pou: Pou<'db>,
        path_expr: PathExpr<'db>,
        multibits: Option<MultibitsPart>,
        ctx: &mut BodyInferenceResult<'db>,
    ) {
        match invocation.kind(db) {
            InvocationKind::This => {
                self.walk_this_path(db, invocation, pou, path_expr, multibits, ctx);
            }
            InvocationKind::Super => {
                self.walk_super_path(db, pou, path_expr, ctx);
            }
            InvocationKind::SuperBody => {}
        }
    }

    fn walk_this_path(
        &self,
        db: &'db dyn WorkspaceDataBase,
        invocation: Invocation<'db>,
        pou: Pou<'db>,
        path_expr: PathExpr<'db>,
        multibits: Option<MultibitsPart>,
        ctx: &mut BodyInferenceResult<'db>,
    ) {
        let mut current = Type::new_pou(db, pou);
        let steps = path_expr.flatten(db);
        let mut place = PathPlaceBuilder {
            current_typ: current,
            current_path: path_expr,
        };

        // A partial access is of the end of the path: `THIS.s.w.2` is a bit of `w`,
        // and `s` has none. Past one step it is applied once the walk is done.
        let single_step = steps.len() == 1;
        for step in steps {
            let step_multibits = if single_step { multibits } else { None };
            current.walk_path_expr(db, true, false, step, step_multibits, &mut place, ctx);
            // it is necessary to apply adjustments at each step
            current = ctx.type_of_path_expr_with_adjustments(step.get_expr(db));
        }

        if current.is_never() {
            return;
        }

        match current {
            Type::MethodDecl(m) => {
                check_visibility(db, &invocation.as_call_site(db), m, &mut ctx.errors);
                ctx.type_of_path_expr.insert(path_expr, Type::MethodDecl(m));
            }
            Type::Variable((var, multibits)) => {
                ctx.type_of_path_expr
                    .insert(path_expr, Type::new_var_with_multibits(db, var, multibits));
            }
            // Anything else that survived the walk is a RESOLVED end that is
            // not a bare FB variable: an indexed element (`THIS.a[n]`), a
            // struct member (`THIS.p.x`). A failed step records nothing, so
            // `current` defaults to `Never` and returns above — this arm is
            // only reachable when every step resolved. Each step already
            // recorded its type and adjustments, and the outermost step IS
            // this path expr, so there is nothing left to record. (This arm
            // used to be an error, which rejected every valid THIS path that
            // did not end directly at an FB variable or method.)
            _ => {}
        }

        if !single_step {
            slice_the_end_of_a_path(db, steps, current, multibits, ctx);
        }
    }

    fn walk_super_path(
        &self,
        db: &'db dyn WorkspaceDataBase,
        pou: Pou<'db>,
        path_expr: PathExpr<'db>,
        ctx: &mut BodyInferenceResult<'db>,
    ) {
        // SUPER is the base: `SUPER.m` is the method `m` the base answers to.
        let base = crate::hir_ty::oop::ancestry(db, pou).base();
        let current = Type::new_pou(db, pou);
        let steps = path_expr.flatten(db);

        if let Some(PathExprWalkStep::Field { ident, expr }) = steps.first() {
            if let Some(method) =
                base.and_then(|base| class_members(db, base).methods.get(&ident.ident(db)))
            {
                check_visibility(db, &ident.as_call_site(db), method.method, &mut ctx.errors);
                // SUPER.m() runs the base's own `m`: an ABSTRACT one, or a
                // prototype the base never implemented, has no body to run.
                if method.method.is_prototype()
                    || method
                        .method
                        .get_modifiers(db)
                        .contains(crate::Modifier::ABSTRACT)
                {
                    ctx.errors.push(
                        crate::check::errors::e11_oop::OopError::SuperCallsAbstract {
                            method: method.method,
                            call_site: ident.as_call_site(db),
                        }
                        .to_diagnostic(db, ctx.scope.file(db)),
                    );
                }
                ctx.type_of_path_expr
                    .insert(*expr, Type::MethodDecl(method.method));
            }
            //fixme: Should SUPER allow access to variables in the base POU?
            else {
                ctx.errors.push(
                    ResolveError::NoSuchFieldPathExpr {
                        expr: path_expr,
                        ident: ident.with_case,
                        ty: current,
                    }
                    .to_diagnostic(db, ctx.scope.file(db)),
                );
            }
        }
    }
}

impl<'db> Type<'db> {
    /// `bare` is a name a body says by itself, the first step of its path,
    /// rather than a step through an instance or `THIS^`.
    #[allow(clippy::too_many_arguments)]
    pub fn walk_path_expr(
        &self,
        db: &'db dyn WorkspaceDataBase,
        report_errors: bool,
        bare: bool,
        step: &'db PathExprWalkStep<'db>,
        multibits: Option<MultibitsPart>,
        place: &mut PathPlaceBuilder<'db>,
        ctx: &mut BodyInferenceResult<'db>,
    ) {
        // Peel through Variable / DataType / StructElement wrappers first.
        if let Some((inner, mb)) = self.peel_to_spec(db) {
            return inner.walk_path_expr(
                db,
                report_errors,
                bare,
                step,
                mb.or(multibits),
                place,
                ctx,
            );
        }

        match step {
            PathExprWalkStep::Field { ident, .. } => {
                self.walk_field(
                    db,
                    report_errors,
                    bare,
                    step.get_expr(db),
                    ident,
                    multibits,
                    place,
                    ctx,
                );
            }
            PathExprWalkStep::Deref { count, .. } => {
                self.walk_deref(db, report_errors, step.get_expr(db), *count, place, ctx);
            }
            PathExprWalkStep::Index { .. } => {
                self.walk_index(db, report_errors, step.get_expr(db), place, ctx);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_field(
        &self,
        db: &'db dyn WorkspaceDataBase,
        report_errors: bool,
        bare: bool,
        expr: PathExpr<'db>,
        ident: &SpanIdent<'db>,
        multibits: Option<MultibitsPart>,
        place: &mut PathPlaceBuilder<'db>,
        ctx: &mut BodyInferenceResult<'db>,
    ) {
        let lookup = match self.seen_from_inside(db, ctx.scope) {
            true => self.resolve_field(db, &ident.ident(db)),
            false => self.resolve_member_from_outside(db, &ident.ident(db)),
        };
        match lookup {
            FieldLookup::StructElement(field) => {
                let ty = Type::StructElement(field);
                ctx.type_of_path_expr.insert(expr, ty);
                ctx.struct_element_of_path_expr.insert(expr, field);
                place.current_typ = ty;
                place.current_path = expr;
            }
            FieldLookup::Variable(var) => {
                if let Some(why) = out_of_reach(db, var, bare, ctx.scope) {
                    ctx.errors.push(
                        ResolveError::OutOfReach { expr, var, why }
                            .to_diagnostic(db, ctx.scope.file(db)),
                    );
                    ctx.type_of_path_expr.insert(expr, Type::Never);
                    place.current_typ = Type::Never;
                    place.current_path = expr;
                    return;
                }
                // A pack is read by `...` and by nothing else: it is as many
                // parameters as the call passed, which no single read, write
                // or argument can be, and lowering has no cell for it.
                if var.variadic(db) {
                    ctx.errors.push(
                        crate::check::errors::e08_call::CallError::VariadicAsVariable { expr, var }
                            .to_diagnostic(db, ctx.scope.file(db)),
                    );
                    ctx.variables_used.insert(var);
                    ctx.type_of_path_expr.insert(expr, Type::Never);
                    // The steps after it start from `Never` and say nothing:
                    // `values[1]` indexed the FUNCTION, `values^` dereferenced it.
                    place.current_typ = Type::Never;
                    place.current_path = expr;
                    return;
                }
                if let Some(mb) = multibits {
                    let base = var.spec(db).infer(db);
                    check_multibits_bounds(db, expr, base, Some(var), mb, ctx);
                }
                let ty = Type::new_var_with_multibits(db, var, multibits);
                ctx.type_of_path_expr.insert(expr, ty);
                ctx.variable_of_path_expr.insert(expr, var);
                ctx.variables_used.insert(var);
                place.current_typ = ty;
                place.current_path = expr;
            }
            FieldLookup::Method(m) => {
                ctx.type_of_path_expr.insert(expr, Type::MethodDecl(m));
                place.current_typ = Type::MethodDecl(m);
                place.current_path = expr;
                check_visibility(db, &ident.as_call_site(db), m, &mut ctx.errors);
            }
            FieldLookup::NotFound => {
                if report_errors && !self.is_never() {
                    ctx.errors.push(
                        ResolveError::NoSuchFieldPathExpr {
                            expr,
                            ident: ident.with_case,
                            ty: place.current_typ,
                        }
                        .to_diagnostic(db, ctx.scope.file(db)),
                    );
                }
            }
        }
    }

    fn walk_deref(
        &self,
        db: &'db dyn WorkspaceDataBase,
        report_errors: bool,
        expr: PathExpr<'db>,
        count: u16,
        place: &mut PathPlaceBuilder<'db>,
        ctx: &mut BodyInferenceResult<'db>,
    ) {
        // Check nullability: extract the variable from the previous path step
        if report_errors {
            let maybe_var = ctx
                .type_of_path_expr
                .get(&place.current_path)
                .and_then(|t| {
                    if let Type::Variable((var, _)) = t {
                        Some(*var)
                    } else {
                        None
                    }
                });
            // Only the FIRST deref of a chain is reachable: `ptr^^` cannot
            // reach its outer deref if the inner one is null. The walk keeps
            // `current_path` on the variable through the whole chain, so
            // without this every `^` re-found the variable and repeated the
            // identical diagnostic.
            let chain_continues = ctx
                .path_expr_adjustments
                .get(&place.current_path)
                .is_some_and(|adjs| adjs.iter().any(|a| matches!(a.kind, Adjust::Deref)));
            if let Some(var) = maybe_var.filter(|_| !chain_continues) {
                let state = ctx.ref_null_state.get(&var).copied();
                if let Some(state @ (NullState::Null(..) | NullState::Uninitialized(..))) = state {
                    ctx.errors.push(
                        ReferenceError::DerefPossiblyNull { var, expr, state }
                            .to_diagnostic(db, ctx.scope.file(db)),
                    );
                }
            }
        }

        for result in iter_deref_types(db, *self).take(count as usize) {
            match result {
                Ok(ty) => {
                    ctx.path_expr_adjustments
                        .entry(place.current_path)
                        .or_default()
                        .push(Adjustment::new_deref(db, ty));

                    ctx.type_of_path_expr.insert(expr, place.current_typ);
                    ctx.path_expr_adjustments
                        .entry(expr)
                        .or_default()
                        .push(Adjustment::new_deref(db, ty));
                }
                Err(non_ref) => {
                    if report_errors && !non_ref.is_never() {
                        ctx.errors.push(
                            ReferenceError::DerefNonRefType { expr, ty: non_ref }
                                .to_diagnostic(db, ctx.scope.file(db)),
                        );
                    }
                    break;
                }
            }
        }
    }

    fn walk_index(
        &self,
        db: &'db dyn WorkspaceDataBase,
        report_errors: bool,
        expr: PathExpr<'db>,
        place: &mut PathPlaceBuilder<'db>,
        ctx: &mut BodyInferenceResult<'db>,
    ) {
        let array = match self {
            Type::Array(array) => IndexedType::Array(*array),
            Type::ArrayConformand(conformand) if conformand.of_type(db).is_some() => {
                IndexedType::Conformand(*conformand)
            }
            // An array of any type has elements of no type to read or write.
            Type::ArrayConformand(_) => {
                if report_errors {
                    let var = match place.current_typ {
                        Type::Variable((var, _)) => Some(var),
                        _ => None,
                    };
                    ctx.errors.push(
                        ArrayError::ElementOfAnyType { expr, var }
                            .to_diagnostic(db, ctx.scope.file(db)),
                    );
                }
                return;
            }
            _ => {
                if report_errors && !self.is_never() {
                    // After a bracket, what this one indexes is the element
                    // the other read, `x[1]` of `x[1][2]`, not the variable
                    // the path started from: the error named the array.
                    // Named as declared: the type the other bracket read.
                    let ty = match expr.expr(db) {
                        PathExprKind::Index(index)
                            if matches!(index.path.expr(db), PathExprKind::Index(_)) =>
                        {
                            ctx.type_of_path_expr_with_adjustments(index.path)
                        }
                        _ => place.current_typ,
                    };
                    ctx.errors.push(
                        ArrayError::IndexNonArrayTypePathExpr { expr, ty }
                            .to_diagnostic(db, ctx.scope.file(db)),
                    );
                }
                return;
            }
        };

        // Multi-dimensional arrays use comma-separated indices (e.g., arr[i, j]).
        // Each index corresponds to one dimension of the array.
        let index_count = match expr.expr(db) {
            PathExprKind::Index(index_expr) => index_expr.index.len(),
            _ => 1,
        };

        // Where this bracket starts: where the bracket before it left this
        // array, `m[i][j]`, or at the first dimension of the array it
        // reached, `r[i][j]` of an array of rows. Counting the brackets
        // from the root indexed a row by its container's dimensions.
        let first = match expr.expr(db) {
            PathExprKind::Index(index_expr) => ctx
                .indexed_arrays
                .get(&index_expr.path)
                .filter(|inner| inner.is_partial(db))
                .map_or(0, |inner| inner.through),
            _ => 0,
        };

        let rank = array.rank(db);
        for i in 0..index_count {
            let array_type = match (first + i + 1).cmp(&rank) {
                Ordering::Less => *self,
                Ordering::Equal => array
                    .of_type(db)
                    .map_or(Type::Never, |of_type| of_type.infer(db)),
                Ordering::Greater => {
                    // Past the array's dimensions, an index reads into its
                    // element, `m[1, 2, 3]` of a 2-D `m` into a DINT.
                    if report_errors {
                        let ty = array
                            .of_type(db)
                            .map_or(Type::Never, |of_type| of_type.infer(db));
                        ctx.errors.push(
                            ArrayError::IndexNonArrayTypePathExpr { expr, ty }
                                .to_diagnostic(db, ctx.scope.file(db)),
                        );
                    }
                    return;
                }
            };

            ctx.path_expr_adjustments
                .entry(place.current_path)
                .or_default()
                .push(Adjustment::new_index(db, array_type));
        }
        ctx.indexed_arrays.insert(
            expr,
            IndexedArray {
                array,
                first,
                through: first + index_count,
            },
        );

        // Use the final adjustment target for the index expression.
        let final_type = ctx
            .adjustments_of_path_expr(place.current_path)
            .and_then(|adjs| adjs.last().map(|a| a.target))
            .unwrap_or(*self);

        ctx.type_of_path_expr.insert(expr, place.current_typ);
        ctx.path_expr_adjustments
            .entry(expr)
            .or_default()
            .push(Adjustment::new_index(db, final_type));
    }
}

impl<'db> Type<'db> {
    pub fn walk_init_expr(
        &self,
        db: &'db dyn WorkspaceDataBase,
        step: &'db InitExprWalkStep<'db>,
        place: &mut InitPlaceBuilder<'db>,
        ctx: &mut InitExprInferenceResult<'db>,
    ) {
        // Peel through Variable / DataType / StructElement wrappers first.
        if let Some((inner, _)) = self.peel_to_spec(db) {
            return inner.walk_init_expr(db, step, place, ctx);
        }
        // What is already reported has no initializer to check: a step
        // through `Never` says nothing, here as in a path.
        if self.is_never() {
            return;
        }

        let expr = step.get_expr();
        match step {
            InitExprWalkStep::ArrayInit { .. } => {
                if matches!(self, Type::Array(_)) {
                    ctx.type_of_init_expr.insert(*expr, place.current_init_typ);
                } else {
                    ctx.errors.push(
                        ArrayError::IndexNonArrayTypeInitExpr {
                            expr: *expr,
                            ty: place.current_init_typ,
                        }
                        .to_diagnostic(db, ctx.scope.file(db)),
                    );
                }
            }

            InitExprWalkStep::FieldInit { .. } => match self {
                Type::Class(_) | Type::FunctionBlock(_) | Type::Interface(_) => {
                    place.current_init_typ = *self;
                    ctx.type_of_init_expr.insert(*expr, place.current_init_typ);
                }
                Type::Struct(_) => {
                    ctx.type_of_init_expr.insert(*expr, place.current_init_typ);
                }
                _ => {
                    ctx.errors.push(
                        InitError::NoFieldOnElementaryType {
                            expr: *expr,
                            ty: *self,
                        }
                        .to_diagnostic(db, ctx.scope.file(db)),
                    );
                }
            },

            InitExprWalkStep::Field { name, .. } => {
                self.walk_init_field(db, *expr, name, place, ctx);
            }

            InitExprWalkStep::ConstantExpr { .. }
            | InitExprWalkStep::SizedIndex { .. }
            | InitExprWalkStep::ElementAt { .. } => { /* handled by the inference layer */ }
        }
    }

    fn walk_init_field(
        &self,
        db: &'db dyn WorkspaceDataBase,
        expr: InitExpr<'db>,
        name: &SpanIdent<'db>,
        place: &mut InitPlaceBuilder<'db>,
        ctx: &mut InitExprInferenceResult<'db>,
    ) {
        match self.resolve_field(db, &name.ident(db)) {
            FieldLookup::StructElement(field) => {
                place.current_init_typ = Type::StructElement(field);
                ctx.type_of_init_expr.insert(expr, place.current_init_typ);
            }
            FieldLookup::Variable(var) => {
                place.current_init_typ = Type::new_var(db, var);
                ctx.type_of_init_expr.insert(expr, place.current_init_typ);
                // A member with no value of its own for an instance to give
                // it (E0405): a VAR_IN_OUT would have the value written over
                // its pointer, a VAR_TEMP or a VAR_EXTERNAL would drop it, and
                // a CONSTANT's reads would not see it.
                use crate::check::errors::e04_init::UninitializableMember;
                let uninitializable =
                    if var.is_in_out(db) && !crate::hir_ty::layout::in_out_is_member(db, var) {
                        Some(UninitializableMember::InOut)
                    } else if var.is_temp(db) {
                        Some(UninitializableMember::Temp)
                    } else if var.is_external(db) {
                        Some(UninitializableMember::External)
                    } else if var.qualifier(db).contains(crate::Qualifier::CONSTANT) {
                        Some(UninitializableMember::Constant)
                    } else {
                        None
                    };
                if let Some(kind) = uninitializable {
                    ctx.errors.push(
                        InitError::UninitializableMember { expr, var, kind }
                            .to_diagnostic(db, ctx.scope.file(db)),
                    );
                }
                // It points at the channel VAR_CONFIG gives its instance; a
                // value here would be written over the pointer (E1427).
                if var.is_partly_located(db) {
                    ctx.errors.push(
                        ConfigError::PartlyLocatedOverwritten {
                            site: crate::CallSite::from_scoped(db, &expr),
                            member: vec![var.name_with_case(db)],
                            address: var
                                .location(db)
                                .map(|dv| compact_str::CompactString::from(dv.to_address(db)))
                                .unwrap_or_default(),
                        }
                        .to_diagnostic(db, ctx.scope.file(db)),
                    );
                }
            }
            FieldLookup::Method(_) | FieldLookup::NotFound => {
                ctx.errors.push(
                    ResolveError::NoSuchFieldInitExpr {
                        expr,
                        ident: name.with_case,
                        ty: place.current_init_typ,
                    }
                    .to_diagnostic(db, ctx.scope.file(db)),
                );
            }
        }
    }
}

fn iter_deref_types<'db>(
    db: &'db dyn WorkspaceDataBase,
    mut ty: Type<'db>,
) -> impl Iterator<Item = Result<Type<'db>, Type<'db>>> {
    std::iter::from_fn(move || match ty {
        Type::RefTo(inner) => {
            let next = inner.infer(db);
            ty = next;
            Some(Ok(next))
        }
        non_ref => {
            ty = non_ref;
            Some(Err(non_ref))
        }
    })
}
