// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use db::WorkspaceDataBase;
use ide_diagnostic::IdeDiagnostic;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::check::errors::e03_type::TypeError;
use crate::{
    CallSite, HasName, HirNodeInfo,
    check::errors::{ToIdeDiagnostic, e02_resolve::ResolveError, e11_oop::OopError},
    hir_def::{
        expressions::spec::{Spec, SpecKind},
        pous::{function::Function, interface::Interface, pou::Pou, variable::VariableKind},
        scope::{ScopeId, ScopeKind},
        semantic_index::get_scope,
        using::Using,
    },
    hir_ty::{
        index_graphs::{external_var_lookup, namespace_pou_candidates, pou_candidates},
        resolver::{
            name::{NameResolution, enclosing_namespace_path, resolve_name},
            visibility::{check_namespace_visibility, check_test_visibility},
        },
        ty::Type,
    },
};

#[tracing::instrument(skip(db))]
#[salsa::tracked(returns(ref))]
pub fn infer_signature<'db>(db: &'db dyn WorkspaceDataBase, scope: ScopeId<'db>) -> Signature<'db> {
    Signature::new(scope).infer_signature(db)
}

/// The signature of a FUNCTION — what identifies a declaration among
/// same-named ones. Equal signatures are a duplicate overload (E0117); a
/// difference anywhere, params, outputs or return, makes a legal overload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionSignature<'db> {
    /// The ordered types of the parameters a caller supplies positionally:
    /// `VAR_INPUT` and `VAR_IN_OUT`. What argument matching selects an
    /// overload by.
    pub params: Vec<Type<'db>>,
    /// The ordered types of the `VAR_OUTPUT`s: what the variables a call
    /// writes its outputs into pick by, among the overloads its arguments
    /// fit alike.
    pub outputs: Vec<Type<'db>>,
    /// The normalized return type, `None` for a void FUNCTION. What a
    /// RETURN-directed overload set (same params, same outputs) is picked by.
    pub ret: Option<Type<'db>>,
}

impl<'db> FunctionSignature<'db> {
    /// Each parameter the same type, as the coercion compares them: two
    /// `REF_TO INT` or `ARRAY [0..3] OF INT` written in two declarations are
    /// one type, though not one `Type`.
    pub fn same_params(&self, db: &'db dyn WorkspaceDataBase, other: &Self) -> bool {
        same_types(db, &self.params, &other.params)
    }

    /// Each output the same type, compared as the parameters are.
    pub fn same_outputs(&self, db: &'db dyn WorkspaceDataBase, other: &Self) -> bool {
        same_types(db, &self.outputs, &other.outputs)
    }

    /// The same signature: the same parameters, outputs and return.
    pub fn same_as(&self, db: &'db dyn WorkspaceDataBase, other: &Self) -> bool {
        self.same_params(db, other)
            && self.same_outputs(db, other)
            && match (self.ret, other.ret) {
                (Some(a), Some(b)) => crate::hir_ty::infer::coerce::same_type(db, a, b),
                (a, b) => a == b,
            }
    }
}

fn same_types<'db>(db: &'db dyn WorkspaceDataBase, a: &[Type<'db>], b: &[Type<'db>]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| crate::hir_ty::infer::coerce::same_type(db, *a, *b))
}

/// Every FUNCTION the call could name: the declarations `name` resolves to,
/// in the namespace the callee was found in. What overload resolution picks
/// from, and what signature help lists so an overloaded name shows every
/// candidate rather than whichever one resolution landed on.
pub fn overload_set<'db>(
    db: &'db dyn WorkspaceDataBase,
    first: Function<'db>,
) -> Vec<Function<'db>> {
    let name = first.name(db);
    let candidates = match enclosing_namespace_path(db, first.scope_id(db)) {
        Some(path) => namespace_pou_candidates(db, path, name),
        None => pou_candidates(db, name),
    };
    let mut functions: Vec<Function<'db>> = candidates
        .into_iter()
        .filter_map(|p| match p {
            Pou::Function(f) => Some(f),
            _ => None,
        })
        .collect();
    // A TRUE duplicate (same params, same return) is E0117 at the
    // declaration; the call resolves against the surviving first as if the
    // twin did not exist — one error, not ambiguity noise on every call.
    // Each signature is built once: this runs at every call of the name, and
    // a set over every elementary type compares scores of pairs.
    let mut seen: Vec<(Function<'db>, FunctionSignature<'db>)> = Vec::new();
    functions.retain(|f| {
        let key = function_signature(db, *f);
        if seen
            .iter()
            .any(|(s, signature)| signature.same_as(db, &key) && same_handles(db, *s, *f))
        {
            false
        } else {
            seen.push((*f, key));
            true
        }
    });
    functions
}

/// Whether two FUNCTIONs of one name are one overload: the same signature
/// ([`FunctionSignature::same_as`]), and the same handles place by place.
/// A TYPE marked `{transient}` converts to no other type, so a call tells
/// `SOCKET` apart from the `UDINT` it is declared of, and an overload for
/// each is two; another name of one TYPE is that TYPE, and an array of
/// handles is its element's ([`Type::transient_identity`]).
pub fn same_overload<'db>(
    db: &'db dyn WorkspaceDataBase,
    a: Function<'db>,
    b: Function<'db>,
) -> bool {
    function_signature(db, a).same_as(db, &function_signature(db, b)) && same_handles(db, a, b)
}

/// Whether two FUNCTIONs of one signature take and give the same handles,
/// place by place: what [`same_overload`] asks beyond the signature.
fn same_handles<'db>(db: &'db dyn WorkspaceDataBase, a: Function<'db>, b: Function<'db>) -> bool {
    let (a, b) = (declared_types(db, a), declared_types(db, b));
    handles(db, &a.params) == handles(db, &b.params)
        && handles(db, &a.outputs) == handles(db, &b.outputs)
        && a.ret.and_then(|ty| ty.transient_identity(db))
            == b.ret.and_then(|ty| ty.transient_identity(db))
}

/// Whether two FUNCTIONs take the same parameters, a handle's TYPE told
/// apart from its base ([`same_overload`]).
pub fn same_parameters<'db>(
    db: &'db dyn WorkspaceDataBase,
    a: Function<'db>,
    b: Function<'db>,
) -> bool {
    function_signature(db, a).same_params(db, &function_signature(db, b))
        && handles(db, &declared_types(db, a).params) == handles(db, &declared_types(db, b).params)
}

/// The TYPE marked `{transient}` each of `types` is a handle of, if any.
fn handles<'db>(
    db: &'db dyn WorkspaceDataBase,
    types: &[Type<'db>],
) -> Vec<Option<crate::hir_def::pous::data_type::DataType<'db>>> {
    types.iter().map(|ty| ty.transient_identity(db)).collect()
}

/// The [`FunctionSignature`] of `f`. It reads the already-inferred head types
/// (`infer_signature`) rather than re-resolving, so it is a pure consumer of
/// head inference.
///
/// CYCLE HAZARD: never call this from within `infer_signature` (or anything it
/// transitively runs). Gathering another function's signature while a signature
/// is being built re-enters the head query and salsa-cycles. Only out-of-head
/// consumers — the duplicate check, overload resolution, MIR symbol mangling —
/// may call it.
pub fn function_signature<'db>(
    db: &'db dyn WorkspaceDataBase,
    f: Function<'db>,
) -> FunctionSignature<'db> {
    let declared = declared_types(db, f);
    FunctionSignature {
        params: declared.params.iter().map(|t| t.normalize(db)).collect(),
        outputs: declared.outputs.iter().map(|t| t.normalize(db)).collect(),
        ret: declared.ret.map(|t| t.normalize(db)),
    }
}

/// The types [`function_signature`] normalizes, as the declaration names
/// them: `IN : Int5` is the DataType `Int5`, not the array it stands for.
/// A function's symbol is spelled from these, since two aliases of
/// different arrays normalize to two unnamed ARRAYs.
pub(crate) struct DeclaredTypes<'db> {
    /// The `VAR_INPUT` and `VAR_IN_OUT` types, in order.
    pub params: Vec<Type<'db>>,
    /// The `VAR_OUTPUT` types, in order.
    pub outputs: Vec<Type<'db>>,
    pub ret: Option<Type<'db>>,
}

/// The [`DeclaredTypes`] of `f`. The same cycle hazard as
/// [`function_signature`] applies.
pub(crate) fn declared_types<'db>(
    db: &'db dyn WorkspaceDataBase,
    f: Function<'db>,
) -> DeclaredTypes<'db> {
    use crate::hir_ty::infer::Infer;
    let sig = infer_signature(db, f.scope_id(db));
    let types_of = |keep: fn(&VariableKind) -> bool| -> Vec<Type<'db>> {
        f.variables(db)
            .iter()
            .filter(|v| keep(&v.kind(db)))
            .map(|v| {
                sig.type_of_specs
                    .get(&v.spec(db))
                    .copied()
                    .unwrap_or(Type::Never)
            })
            .collect()
    };
    DeclaredTypes {
        params: types_of(|kind| matches!(kind, VariableKind::Input | VariableKind::InOut)),
        outputs: types_of(|kind| matches!(kind, VariableKind::Output)),
        ret: f.return_type(db).map(|spec| spec.infer(db)),
    }
}

/// The minimum number of positional arguments a call to `f` must supply: the
/// count of VAR_INPUT/VAR_IN_OUT params that are *required* — VAR_IN_OUT, or
/// VAR_INPUT with no constant default. Trailing params with a constant default
/// may be omitted. A call is viable for this overload iff
/// `required <= arg_count <= params.len()`.
pub fn function_required_arity<'db>(db: &'db dyn WorkspaceDataBase, f: Function<'db>) -> usize {
    use crate::hir_def::expressions::expression::InitExprKind;
    f.variables(db)
        .iter()
        .filter(|v| match v.kind(db) {
            VariableKind::InOut => true,
            VariableKind::Input => match v.init(db) {
                Some(init) => !matches!(init.kind(db), InitExprKind::ConstantExpr(_)),
                None => true,
            },
            _ => false,
        })
        .count()
}

/// Find an interface reachable at the leaf of a spec — directly, or through an
/// array element / reference target (e.g. `ARRAY OF ITF1`, `REF_TO ITF1`). Used
/// to reject interface types outside VAR_INPUT / VAR_IN_OUT parameters.
fn spec_interface<'db>(db: &'db dyn WorkspaceDataBase, spec: Spec<'db>) -> Option<Interface<'db>> {
    match spec.kind(db) {
        SpecKind::Array(arr) => spec_interface(db, arr.of_type(db)),
        SpecKind::ArrayConformand(conformand) => conformand
            .of_type(db)
            .and_then(|of_type| spec_interface(db, of_type)),
        SpecKind::Ref(rf) => spec_interface(db, *rf),
        _ => match Type::resolve_spec(db, spec) {
            Type::Interface(i) => Some(i),
            _ => None,
        },
    }
}

/// The ABSTRACT FUNCTION_BLOCK or CLASS a slot of type `spec` holds an
/// instance of: the type itself, or an array's elements at any depth. A
/// REF_TO holds none, and a named type that holds one, a STRUCT included,
/// is refused where it is declared, which is where the fix goes.
fn abstract_instance<'db>(db: &'db dyn WorkspaceDataBase, spec: Spec<'db>) -> Option<Pou<'db>> {
    match spec.kind(db) {
        SpecKind::Array(arr) => abstract_instance(db, arr.of_type(db)),
        _ => match Type::resolve_spec(db, spec) {
            Type::FunctionBlock(fb) if fb.modifier(db).contains(crate::Modifier::ABSTRACT) => {
                Some(Pou::FunctionBlock(fb))
            }
            Type::Class(cl) if cl.modifier(db).contains(crate::Modifier::ABSTRACT) => {
                Some(Pou::Class(cl))
            }
            _ => None,
        },
    }
}

#[derive(Debug, PartialEq, Eq, salsa::Update)]
pub struct Signature<'db> {
    // Scope where this InferenceResult was emitted
    pub scope: ScopeId<'db>,

    /// Mapping of specs to their inferred types
    pub type_of_specs: FxHashMap<Spec<'db>, Type<'db>>,

    /// USING directives that were used during signature inference (for unused-import linter)
    pub usings_used: FxHashSet<Using<'db>>,

    /// Errors encountered during inference
    pub errors: Vec<IdeDiagnostic>,
}

impl<'db> Signature<'db> {
    pub fn new(scope: ScopeId<'db>) -> Self {
        Self {
            scope,
            type_of_specs: FxHashMap::default(),
            usings_used: FxHashSet::default(),
            errors: Vec::new(),
        }
    }

    fn infer_signature(mut self, db: &'db dyn WorkspaceDataBase) -> Self {
        if let ScopeKind::Pou(pou) = get_scope(db, self.scope).kind
            && let Pou::DataType(dt) = pou
        {
            self.infer_spec(db, dt.spec(db));
            self.refuse_abstract_instance(db, dt.spec(db));
        }

        self.infer_extends_implements(db);
        self.infer_variables(db);
        self.infer_return_type(db);
        self.infer_config_resources(db);

        self
    }

    fn infer_return_type(&mut self, db: &'db dyn WorkspaceDataBase) {
        let return_typ = self.scope.return_type(db);

        if let Some(ret_type) = return_typ {
            let _ = self.infer_spec(db, *ret_type);
            // A result is an instance, made by each call.
            self.refuse_abstract_instance(db, *ret_type);

            // Design 1: an interface may not be a return type — that would flow
            // the concrete type callee→caller, which can't be monomorphized.
            if let Some(interface) = spec_interface(db, *ret_type) {
                self.errors.push(
                    OopError::InterfaceNotAllowedInReturn {
                        interface,
                        spec: *ret_type,
                    }
                    .to_diagnostic(db, self.scope.file(db)),
                );
            }
        }
    }

    fn infer_extends_implements(&mut self, db: &'db dyn WorkspaceDataBase) {
        let pou = match get_scope(db, self.scope).kind {
            ScopeKind::Pou(pou) => pou,
            _ => return,
        };

        match pou {
            Pou::Class(class) => {
                if let Some(extends) = class.extends(db) {
                    self.infer_spec(db, *extends);
                }
                for iface in class.implements(db) {
                    self.infer_spec(db, *iface);
                }
            }
            Pou::FunctionBlock(fb) => {
                if let Some(extends) = fb.extends(db) {
                    self.infer_spec(db, *extends);
                }
                for iface in fb.implements(db) {
                    self.infer_spec(db, *iface);
                }
            }
            Pou::Interface(iface) => {
                if let Some(extends) = iface.extends(db) {
                    for spec in extends {
                        self.infer_spec(db, *spec);
                    }
                }
            }
            _ => {}
        }
    }

    /// E1118 when a slot of type `spec` holds an instance of an ABSTRACT
    /// type ([`abstract_instance`]).
    fn refuse_abstract_instance(&mut self, db: &'db dyn WorkspaceDataBase, spec: Spec<'db>) {
        if let Some(pou) = abstract_instance(db, spec) {
            self.errors.push(
                OopError::InstantiatedAbstractPou { spec, pou }
                    .to_diagnostic(db, self.scope.file(db)),
            );
        }
    }

    fn infer_variables(&mut self, db: &'db dyn WorkspaceDataBase) {
        let variables = match self.scope.variables(db) {
            Some(vars) => vars,
            None => return,
        };

        let since = self.errors.len();
        for var in variables {
            let reported = self.errors.len();
            let _ = self.infer_spec(db, var.spec(db));

            // An ABSTRACT type has no implementation of its own, so a
            // variable of it is an instance that cannot answer its own
            // methods, and so is each element of an array of it. A REF_TO
            // one is fine — that is a reference to some derived instance,
            // not an instance.
            self.refuse_abstract_instance(db, var.spec(db));

            // Design 1 (params-only): a DIRECT interface is allowed only as a
            // VAR_INPUT / VAR_IN_OUT parameter (it monomorphizes to a concrete
            // type); elsewhere it is E1121. A NESTED interface (array element,
            // ref target — e.g. `ARRAY OF ITF1`, `REF_TO ITF1`) has no valid
            // placement at all, not even as a param, so it is E1123.
            if let Some(interface) = spec_interface(db, var.spec(db)) {
                if matches!(Type::resolve_spec(db, var.spec(db)), Type::Interface(_)) {
                    if !matches!(var.kind(db), VariableKind::Input | VariableKind::InOut) {
                        self.errors.push(
                            OopError::InterfaceOnlyAllowedAsParam {
                                var: *var,
                                interface,
                            }
                            .to_diagnostic(db, self.scope.file(db)),
                        );
                    } else if let Some(pou_kind) = match get_scope(db, self.scope).kind {
                        // An input on a POU with instance state is STORED
                        // across calls, so it is not a parameter in the
                        // params-only design; this shape used to pass
                        // `rk check` and ICE in `rk compile`.
                        ScopeKind::Pou(Pou::FunctionBlock(_)) => Some("FUNCTION_BLOCK"),
                        ScopeKind::Pou(Pou::Class(_)) => Some("CLASS"),
                        ScopeKind::Program(_) => Some("PROGRAM"),
                        _ => None,
                    } {
                        self.errors.push(
                            OopError::InterfaceParamOnStatefulPou {
                                var: *var,
                                interface,
                                pou_kind,
                            }
                            .to_diagnostic(db, self.scope.file(db)),
                        );
                    }
                } else {
                    self.errors.push(
                        OopError::InterfaceNotAllowedNested {
                            interface,
                            spec: var.spec(db),
                        }
                        .to_diagnostic(db, self.scope.file(db)),
                    );
                }
            }
            // A name list's type is reported for its first name.
            super::drop_repeated(&mut self.errors, since, reported);

            if var.kind(db) == VariableKind::External {
                let var_name = var.get_name_ident(db);
                if crate::hir_ty::library::is_library_code(db, self.scope.file(db)) {
                    // A library has no global and sees none: what a
                    // VAR_EXTERNAL would name is the program's (E1008).
                    self.errors.push(
                        crate::check::errors::e10_visibility::VisibilityError::OutsideTheLibrary {
                            text: var.get_name_with_case(db).text(db).clone(),
                            span: var.get_name_span(db),
                            reached: crate::check::errors::e10_visibility::Reached::Global,
                        }
                        .to_diagnostic(db, self.scope.file(db)),
                    );
                } else if external_var_lookup(db, var_name).is_none() {
                    self.errors.push(
                        ResolveError::ExternalVarNotFound { var: *var }
                            .to_diagnostic(db, self.scope.file(db)),
                    );
                }
                // The TYPE comparison against the found global lives in the
                // check layer (`check_externals`): resolving the global's
                // spec can re-enter signature inference, which cycles here.
            }
        }
    }

    fn infer_config_resources(&mut self, db: &'db dyn WorkspaceDataBase) {
        let config = match get_scope(db, self.scope).kind {
            ScopeKind::Config(c) => c,
            _ => return,
        };

        for r in config.resources(db).iter() {
            for p in r.programs(db).iter() {
                self.infer_spec(db, p.prog_type(db));
            }
        }
        // A VAR_CONFIG entry repeats its variable's type.
        for decl in config.config_init(db) {
            if let Some(spec) = decl.spec {
                self.infer_spec(db, spec);
            }
        }
    }

    fn infer_spec(&mut self, db: &'db dyn WorkspaceDataBase, spec: Spec<'db>) -> Type<'db> {
        let typ = Type::resolve_spec(db, spec);

        // Track USING directives and check test visibility for Target specs
        if let SpecKind::Target(target) = spec.kind(db) {
            let call_site = CallSite::new(spec.scope_id(db), spec.id(db));
            match resolve_name(db, &target.path, spec.scope_id(db)) {
                NameResolution::Pou(pou, using) => {
                    check_test_visibility(db, &call_site, pou.get_scope_id(db), &mut self.errors);
                    // Reached through a USING: the import itself was refused.
                    match using {
                        Some(using) => {
                            self.usings_used.insert(using);
                        }
                        None => check_namespace_visibility(
                            db,
                            &call_site,
                            pou.get_scope_id(db),
                            &mut self.errors,
                        ),
                    }
                }
                NameResolution::Program(prog) => {
                    check_test_visibility(db, &call_site, prog.scope_id(db), &mut self.errors);
                    check_namespace_visibility(db, &call_site, prog.scope_id(db), &mut self.errors);
                }
                _ => {}
            }
        }

        match spec.kind(db) {
            SpecKind::Array(arr) => {
                self.infer_spec(db, arr.of_type(db));
            }
            SpecKind::ArrayConformand(conformand) => {
                if let Some(of_type) = conformand.of_type(db) {
                    self.infer_spec(db, of_type);
                }
            }
            SpecKind::Enum(enm) => {
                if let Some(spec) = enm.typ(db) {
                    self.infer_spec(db, spec);
                }
            }
            SpecKind::Subrange(subrange) => {
                self.infer_spec(db, subrange._type(db));
            }
            SpecKind::Struct(strukt) => {
                for field in &strukt.elements(db) {
                    self.infer_spec(db, field.spec(db));

                    // A field of an ABSTRACT type is an instance, as a
                    // variable of one is.
                    self.refuse_abstract_instance(db, field.spec(db));

                    // Design 1: an interface as a struct field is stored state —
                    // reject it (incl. nested, e.g. a field of `ARRAY OF ITF1`).
                    if let Some(interface) = spec_interface(db, field.spec(db)) {
                        self.errors.push(
                            OopError::InterfaceNotAllowedNested {
                                interface,
                                spec: field.spec(db),
                            }
                            .to_diagnostic(db, self.scope.file(db)),
                        );
                    }
                }
            }
            SpecKind::Ref(rf) => {
                self.infer_spec(db, *rf);
            }
            _ => {}
        }

        match typ {
            Type::Never => {
                if let SpecKind::Target(target) = spec.kind(db) {
                    // Re-resolve to distinguish ambiguous from not-found
                    match resolve_name(db, &target.path, spec.scope_id(db)) {
                        NameResolution::Ambiguous(candidates) => {
                            self.errors.push(
                                ResolveError::MultipleItemsInScope {
                                    name: target.path.target.ident(db),
                                    span: spec.get_span(db),
                                    candidates,
                                }
                                .to_diagnostic(db, self.scope.file(db)),
                            );
                        }
                        NameResolution::NotFound
                            if let Some(reached) =
                                crate::hir_ty::resolver::name::reached_outside(
                                    db,
                                    &target.path,
                                    spec.scope_id(db),
                                ) =>
                        {
                            self.errors.push(
                                crate::check::errors::e10_visibility::VisibilityError::OutsideTheLibrary {
                                    text: CallSite::new(spec.scope_id(db), spec.id(db)).to_string(db),
                                    span: spec.get_span(db),
                                    reached,
                                }
                                .to_diagnostic(db, self.scope.file(db)),
                            );
                        }
                        _ => {
                            self.errors.push(
                                ResolveError::NoNamespaceItemFound {
                                    path: target.clone(),
                                }
                                .to_diagnostic(db, self.scope.file(db)),
                            );
                        }
                    }
                }
            }
            Type::Function(_) => {
                self.errors.push(
                    TypeError::FunctionAsType {
                        expr: spec,
                        ty: typ,
                    }
                    .to_diagnostic(db, self.scope.file(db)),
                );
            }
            // A name that finds a constant is a value, not a type.
            Type::Variable((constant, _)) => {
                self.errors.push(
                    TypeError::ConstantAsType {
                        expr: spec,
                        constant,
                    }
                    .to_diagnostic(db, self.scope.file(db)),
                );
            }
            _ => (),
        };
        self.type_of_specs.insert(spec, typ);
        typ
    }
}
