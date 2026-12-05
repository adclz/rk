// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use db::WorkspaceDataBase;

use crate::{
    HasName, HirNodeInfo,
    hir_def::{
        expressions::spec::{ElementarySpec, Spec, SpecKind},
        interned::{
            identifier::Ident,
            namespace::{NamespaceAccess, NamespacePath},
        },
        pous::{class::MethodDecl, function::Function, pou::Pou},
        program::ProgramDecl,
        scope::{ScopeId, ScopeKind},
        semantic_index::{get_scope, semantic_index},
        using::Using,
    },
    hir_ty::{
        head::signature::function_signature,
        index_graphs::{namespace_pou_candidates, pou_candidates, pou_index, program_index},
        library::Seen,
        ty::{CallableType, Type},
    },
};

/// Result of POU name resolution, distinguishing unique matches from ambiguities.
#[derive(Debug, Clone)]
pub enum PouResolution<'db> {
    /// `Option<Using>` is `Some` when the POU was found via a USING directive.
    Found(Pou<'db>, Option<Using<'db>>),
    /// Two or more USING directives at the same scope level import different POUs
    /// with this name, or two libraries declare it at their top level.
    Ambiguous(Vec<(Pou<'db>, NamespacePath)>),
    /// The namespace before the name is one two libraries declare.
    AmbiguousNamespace {
        written: NamespacePath,
        candidates: Vec<NamespacePath>,
    },
    NotFound,
}

impl<'db> PouResolution<'db> {
    /// Extract the POU if uniquely resolved, discarding ambiguities.
    pub fn found(self) -> Option<Pou<'db>> {
        match self {
            Self::Found(pou, _) => Some(pou),
            _ => None,
        }
    }
}

/// Result of resolving a name in a scope.
#[derive(Debug, Clone)]
pub enum NameResolution<'db> {
    /// Resolved to a POU (function, function block, class, etc.)
    /// `Option<Using>` is `Some` when the POU was found via a USING directive.
    Pou(Pou<'db>, Option<Using<'db>>),
    /// Resolved to a PROGRAM declaration (only visible from config scopes)
    Program(ProgramDecl<'db>),
    /// Resolved to the method's own name (self-reference)
    MethodSelf(MethodDecl<'db>),
    /// Two or more USING directives import different POUs with the same name,
    /// or two libraries declare it at their top level.
    Ambiguous(Vec<(Pou<'db>, NamespacePath)>),
    /// The namespace before the name is one two libraries declare.
    AmbiguousNamespace {
        written: NamespacePath,
        candidates: Vec<NamespacePath>,
    },
    /// Not found
    NotFound,
}

/// Single entry point for resolving a name ([`NamespaceAccess`]) to its declaration.
///
/// Resolution order (first match wins):
/// 1. Self-reference (method or POU referencing its own name)
/// 2. In a configuration, a PROGRAM (programs are not visible to other POUs)
/// 3. POU via namespace access (local scope → parent/USING → global)
///
/// This function is used by both head-level (spec) and body-level (path expr) resolution.
///
/// Only what `scope`'s code sees answers: a library's code, its own
/// declarations and the standard library's ([`Seen`]).
pub fn resolve_name<'db>(
    db: &'db dyn WorkspaceDataBase,
    access: &NamespaceAccess<'db>,
    scope: ScopeId<'db>,
) -> NameResolution<'db> {
    resolve_name_seen(db, access, scope, Seen::From(scope.file(db)))
}

/// Whose the declaration is that `access` names, when `scope` is a
/// library's code that does not see it and that is all that stops it: what
/// E1008 reports in place of a name not found. `None` for the program's
/// code, which sees everything, and for a name no one declares.
pub fn reached_outside<'db>(
    db: &'db dyn WorkspaceDataBase,
    access: &NamespaceAccess<'db>,
    scope: ScopeId<'db>,
) -> Option<crate::check::errors::e10_visibility::Reached> {
    db.library_of(scope.file(db))?;
    let declared_in = match resolve_name_seen(db, access, scope, Seen::Everything) {
        NameResolution::Pou(pou, _) => pou.get_scope_id(db).file(db),
        NameResolution::Program(program) => program.scope_id(db).file(db),
        _ => return None,
    };
    reached_in(db, scope, declared_in)
}

/// [`reached_outside`] for a namespace written in `scope`, a USING's.
pub fn namespace_reached_outside<'db>(
    db: &'db dyn WorkspaceDataBase,
    scope: ScopeId<'db>,
    written: NamespacePath,
) -> Option<crate::check::errors::e10_visibility::Reached> {
    db.library_of(scope.file(db))?;
    let path = crate::hir_ty::index_graphs::absolute_namespace_path_seen(
        db,
        scope,
        written,
        Seen::Everything,
    );
    let declared_in = crate::hir_ty::index_graphs::namespace_scopes(db, path)
        .first()?
        .file(db);
    reached_in(db, scope, declared_in)
}

/// Whose a declaration of `declared_in` is, when `scope`'s code does not
/// see it.
fn reached_in<'db>(
    db: &'db dyn WorkspaceDataBase,
    scope: ScopeId<'db>,
    declared_in: auto_lsp::default::db::file::File,
) -> Option<crate::check::errors::e10_visibility::Reached> {
    use crate::check::errors::e10_visibility::Reached;
    if Seen::From(scope.file(db)).sees(db, declared_in) {
        return None;
    }
    Some(match crate::hir_ty::library::owner_of(db, declared_in) {
        Some(name) => Reached::Library(name),
        None => Reached::Program,
    })
}

/// [`resolve_name`], answered by what `seen` takes.
pub fn resolve_name_seen<'db>(
    db: &'db dyn WorkspaceDataBase,
    access: &NamespaceAccess<'db>,
    scope: ScopeId<'db>,
    seen: Seen,
) -> NameResolution<'db> {
    // Namespace-qualified names skip directly to namespace lookup (no ambiguity possible)
    if access.namespace.is_some() {
        return match resolve_namespace_access_seen(db, access, seen) {
            PouResolution::Found(pou, using) => NameResolution::Pou(pou, using),
            // Qualified names can't be ambiguous — the user chose the namespace
            PouResolution::Ambiguous(_) => unreachable!(),
            PouResolution::AmbiguousNamespace {
                written,
                candidates,
            } => NameResolution::AmbiguousNamespace {
                written,
                candidates,
            },
            PouResolution::NotFound => NameResolution::NotFound,
        };
    }

    let name = access.target.ident(db);

    // 1. Self-reference: a POU or method referencing its own name takes priority
    //    over parent scope lookups (which may return a different duplicate).
    match get_scope(db, scope).kind {
        ScopeKind::MethodDecl(method) if name == method.name(db) => {
            return NameResolution::MethodSelf(method);
        }
        ScopeKind::Pou(pou) if name == pou.get_name_ident(db) => {
            if let Pou::Function(f) = pou {
                return NameResolution::Pou(pou, None);
            }
        }
        _ => {}
    }

    // 2. In a configuration, a PROGRAM before a POU of its name. The two
    //    are refused together (E0102), and a program instance still names
    //    the program.
    if let Some(prog) = program_index(db, name)
        && is_config_scope(db, scope)
    {
        return NameResolution::Program(prog);
    }

    // 3. POU resolution (local → parent/USING → global)
    match resolve_namespace_access_seen(db, access, seen) {
        PouResolution::Found(pou, using) => NameResolution::Pou(pou, using),
        PouResolution::Ambiguous(candidates) => NameResolution::Ambiguous(candidates),
        PouResolution::AmbiguousNamespace {
            written,
            candidates,
        } => NameResolution::AmbiguousNamespace {
            written,
            candidates,
        },
        PouResolution::NotFound => NameResolution::NotFound,
    }
}

/// Resolve a namespace access to a POU declaration.
#[tracing::instrument(level = "trace", skip_all)]
pub(crate) fn resolve_namespace_access<'db>(
    db: &'db dyn WorkspaceDataBase,
    access: &NamespaceAccess<'db>,
) -> PouResolution<'db> {
    resolve_namespace_access_seen(db, access, Seen::From(access.target.scope_id.file(db)))
}

/// [`resolve_namespace_access`], answered by what `seen` takes.
fn resolve_namespace_access_seen<'db>(
    db: &'db dyn WorkspaceDataBase,
    access: &NamespaceAccess<'db>,
    seen: Seen,
) -> PouResolution<'db> {
    let target = &access.target;

    match &access.namespace {
        // Namespace-qualified: what that namespace declares, in any of its
        // blocks, and nothing else. No ambiguity is possible here — the user
        // specified which namespace. Resolved from the namespace's scope, the
        // name fell back to the scopes around it: `NsA.F` reached a global
        // `F`, and `NsB.G` an import of `NsB`'s, as if a namespace re-exported.
        Some(path) => {
            // Relative to where it was written, then absolute, then under
            // the libraries' roots: two of those is no answer.
            let written = path.path(db);
            if let Some(candidates) = crate::hir_ty::index_graphs::namespace_path_ambiguity_seen(
                db,
                target.scope_id,
                written,
                seen,
            ) {
                return PouResolution::AmbiguousNamespace {
                    written: path.path_with_case,
                    candidates,
                };
            }
            let path = crate::hir_ty::index_graphs::absolute_namespace_path_seen(
                db,
                target.scope_id,
                written,
                seen,
            );
            for scope in crate::hir_ty::index_graphs::namespace_scopes_seen(db, path, seen) {
                if let Some(pou) = scope.def_map(db).local_pous.get(&target.ident(db)) {
                    return PouResolution::Found(*pou, None);
                }
            }
            PouResolution::NotFound
        }
        // Unqualified: resolve via scope chain, USING can be ambiguous
        None => pou_names_res_seen(db, target.ident(db), target.scope_id, seen),
    }
}

pub fn pou_names_res<'db>(
    db: &'db dyn WorkspaceDataBase,
    name: Ident,
    scope: ScopeId<'db>,
) -> PouResolution<'db> {
    pou_names_res_seen(db, name, scope, Seen::From(scope.file(db)))
}

/// [`pou_names_res`], answered by what `seen` takes.
fn pou_names_res_seen<'db>(
    db: &'db dyn WorkspaceDataBase,
    name: Ident,
    scope: ScopeId<'db>,
    seen: Seen,
) -> PouResolution<'db> {
    // Checks for POUs declared in the current scope
    if let Some(pou) = scope.def_map(db).local_pous.get(&name) {
        return PouResolution::Found(*pou, None);
    }

    // Checks for parent POUs and those imported via USING directives
    match find_in_parent_pous_seen(db, name, scope, seen) {
        // The workspace's top level; a library's is its root, which the
        // walk above reached. A library's code sees the workspace's only
        // when everything is taken, to say whose a name is.
        PouResolution::NotFound
            if crate::hir_ty::library::library_root(db, scope.file(db)).is_none()
                || seen == Seen::Everything =>
        {
            match pou_index(db, name) {
                Some(pou) => PouResolution::Found(pou, None),
                None => PouResolution::NotFound,
            }
        }
        result => result,
    }
}

/// A name the scope itself does not declare, from the scopes around it: a
/// declaration first, the nearest first — a POU of an enclosing namespace,
/// in any of its blocks, then one at the top level — and only then an
/// import, the nearest level's USINGs first. Where a USING is written does
/// not rank it above a declaration: tried level by level, a POU's own USING
/// outranked its namespace and the top level, where the same USING written
/// one level out did not. The top level outranks an import as a namespace
/// does, so `USING Std.Timers` does not take the workspace's own TON.
///
/// An import the caller may call comes before one it may not: a PRIVATE
/// function of an imported namespace made a visible one ambiguous. Only
/// when nothing else answers is it the name, for E1005 to refuse.
#[tracing::instrument(level = "trace", skip_all)]
pub fn find_in_parent_pous<'db>(
    db: &'db dyn WorkspaceDataBase,
    name: Ident,
    scope: ScopeId<'db>,
) -> PouResolution<'db> {
    find_in_parent_pous_seen(db, name, scope, Seen::From(scope.file(db)))
}

/// [`find_in_parent_pous`], answered by what `seen` takes: a block another
/// library or the program opens in a namespace of a library's is none of
/// that library's code's.
fn find_in_parent_pous_seen<'db>(
    db: &'db dyn WorkspaceDataBase,
    name: Ident,
    scope: ScopeId<'db>,
    seen: Seen,
) -> PouResolution<'db> {
    let file = scope.file(db);
    let index = semantic_index(db, file);
    for around in index.scope_iterator(db, scope) {
        if let ScopeKind::Namespace(ns) = around.kind {
            for block in
                crate::hir_ty::index_graphs::namespace_scopes_seen(db, ns.absolute_path(db), seen)
            {
                if let Some(p) = block.def_map(db).local_pous.get(&name) {
                    return PouResolution::Found(*p, None);
                }
            }
        }
        if matches!(around.kind, ScopeKind::Global) {
            // The top level: the library's root, in every file of the
            // library, or the workspace's own.
            let found = match crate::hir_ty::library::library_root(db, file) {
                Some(root) => {
                    crate::hir_ty::index_graphs::namespace_pou_index_seen(db, root.path, name, seen)
                }
                None => pou_index(db, name),
            };
            if let Some(pou) = found {
                return PouResolution::Found(pou, None);
            }
        }
    }

    imported(db, name, scope, seen)
}

/// `name` through the USINGs around `scope`, the nearest level first, in one
/// walk: the nearest level with a POU `scope` may call answers, and failing
/// any, the nearest level with one it may not.
fn imported<'db>(
    db: &'db dyn WorkspaceDataBase,
    name: Ident,
    scope: ScopeId<'db>,
    seen: Seen,
) -> PouResolution<'db> {
    let index = semantic_index(db, scope.file(db));
    let mut uncallable: Option<Vec<Import<'db>>> = None;
    for around in index.scope_iterator(db, scope) {
        // Collect ALL USING matches at this scope level
        let mut matches: Vec<Import<'db>> = vec![];
        let mut others: Vec<Import<'db>> = vec![];
        for using in &around.usings {
            let ns_path: NamespacePath = crate::hir_ty::index_graphs::absolute_namespace_path_seen(
                db,
                around.id,
                using.path(db).path(db),
                seen,
            );
            for block in crate::hir_ty::index_graphs::namespace_scopes_seen(db, ns_path, seen) {
                if let Some(pou) = block.def_map(db).local_pous.get(&name) {
                    let list = if matches!(pou, Pou::Function(f)
                        if !crate::hir_ty::resolver::visibility::function_visible_from(db, scope, *f))
                    {
                        &mut others
                    } else {
                        &mut matches
                    };
                    // Deduplicate by POU identity (shared namespaces across files)
                    if !list.iter().any(|(p, _, _)| p == pou) {
                        list.push((*pou, ns_path, Some(*using)));
                    }
                }
            }
        }

        if matches.is_empty() {
            if uncallable.is_none() && !others.is_empty() {
                uncallable = Some(others);
            }
            continue;
        }
        return pick(matches);
    }

    // Every library is imported by default: its root, after the USINGs. The
    // scope's own library was its top level, reached before any import. A
    // name two libraries declare is ambiguous until qualified. A library's
    // code finds nothing under another library's root: it does not see it.
    let own = crate::hir_ty::library::library_root(db, scope.file(db));
    let mut matches: Vec<Import<'db>> = vec![];
    let mut others: Vec<Import<'db>> = vec![];
    for root in crate::hir_ty::library::library_roots(db) {
        if Some(*root) == own {
            continue;
        }
        let path = root.path;
        for block in crate::hir_ty::index_graphs::namespace_scopes_seen(db, path, seen) {
            if let Some(pou) = block.def_map(db).local_pous.get(&name) {
                let list = if matches!(pou, Pou::Function(f)
                    if !crate::hir_ty::resolver::visibility::function_visible_from(db, scope, *f))
                {
                    &mut others
                } else {
                    &mut matches
                };
                if !list.iter().any(|(p, _, _)| p == pou) {
                    list.push((*pou, path, None));
                }
            }
        }
    }
    if !matches.is_empty() {
        return pick(matches);
    }
    if uncallable.is_none() && !others.is_empty() {
        uncallable = Some(others);
    }
    uncallable.map_or(PouResolution::NotFound, pick)
}

/// A POU an import reaches: through the USING that names its namespace, or
/// through a library's root, imported by default.
type Import<'db> = (Pou<'db>, NamespacePath, Option<Using<'db>>);

/// One level's imports: one, an overload set, or an ambiguity.
fn pick<'db>(matches: Vec<Import<'db>>) -> PouResolution<'db> {
    // Same-name FUNCTIONs reachable through ONE namespace path are an
    // overload set, not an ambiguity — files reopening a namespace (a
    // library's included) overload each other, and the call site picks by
    // signature (`select_overload`). Identical signatures are E0117
    // duplicates, equally-viable calls E0809. Matches from DIFFERENT paths,
    // or involving non-overloadable POUs, stay genuinely ambiguous.
    let first_path = matches[0].1;
    if matches.len() == 1
        || matches
            .iter()
            .all(|(p, path, _)| *path == first_path && matches!(p, Pou::Function(_)))
    {
        return PouResolution::Found(matches[0].0, matches[0].2);
    }
    PouResolution::Ambiguous(matches.into_iter().map(|(p, ns, _)| (p, ns)).collect())
}

/// Outcome of overload selection.
pub enum OverloadPick<'db> {
    /// A unique callable to use — either the resolved overload, or the input
    /// unchanged when the name isn't an overload set.
    One(CallableType<'db>),
    /// Several overloads fit the arguments alike (E0809); the call site says
    /// why, since what would pick one depends on it.
    Ambiguous(Vec<Function<'db>>),
    /// An overload set in which no overload accepts the argument types, though
    /// at least one binds the arguments: the whole set, for the error.
    None(Vec<Function<'db>>),
    /// An argument failed to resolve, which was reported where it failed: an
    /// overload set picks nothing on it, and reports nothing more.
    Unresolved,
    /// An overload set in which no overload binds the arguments: the first
    /// one, which stands in so that the binding error surfaces. It is not the
    /// overload the call picked, so nothing else is read from it.
    Unbound(CallableType<'db>),
}

/// How a call's arguments fit one overload, as the call site binds them.
pub enum CandidateFit {
    /// The arguments do not bind: a name it does not declare, too many or too
    /// few of them.
    Unbound,
    /// They bind, and an argument's type does not fit its parameter, or an
    /// output does not convert into the variable it is written into.
    Mismatch,
    /// Each argument's match and each output's, in call order, and whether
    /// an omitted input was filled with its default.
    Fits {
        args: Vec<ArgMatch>,
        outputs: Vec<ArgMatch>,
        padded: bool,
    },
}

/// A candidate the call fits, as [`CandidateFit::Fits`] says it does.
struct Viable<'db> {
    f: Function<'db>,
    args: Vec<ArgMatch>,
    outputs: Vec<ArgMatch>,
    padded: bool,
}

/// `b` DOMINATES `a`: at least as good a match at every position, strictly
/// better at one.
fn dominates(b: &[ArgMatch], a: &[ArgMatch]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| y.at_least(x))
        && a.iter().zip(b).any(|(x, y)| y.better(x))
}

/// What tells an overloaded FUNCTION's symbol apart from its siblings'.
/// The types are as DECLARED, so an alias keeps the name that distinguishes
/// it; the tie that decides `ret` is judged on normalized ones, as
/// resolution judges it.
pub struct OverloadDiscriminant<'db> {
    /// The `VAR_INPUT` and `VAR_IN_OUT` types, in order.
    pub params: Vec<Type<'db>>,
    /// The `VAR_OUTPUT` types, only when a sibling ties on parameters and
    /// differs in its outputs: kept apart from `params` as the return is.
    pub outputs: Option<Vec<Type<'db>>>,
    /// The return type, only when a sibling ties on parameters and outputs
    /// (a RETURN-directed set): kept apart from `params`, since
    /// `f(INT) : INT` and `f(INT, INT)` would otherwise read the same.
    pub ret: Option<Type<'db>>,
}

/// The FUNCTIONs named as `f` where it is declared, `f` among them: the
/// set a call of that name picks an overload from.
///
/// A plain function, not a salsa query, as [`overload_discriminant`] is.
pub fn overload_set<'db>(db: &'db dyn WorkspaceDataBase, f: Function<'db>) -> Vec<Function<'db>> {
    let name = f.name(db);
    let candidates = match function_namespace_path(db, f) {
        Some(path) => namespace_pou_candidates(db, path, name),
        None => pou_candidates(db, name),
    };
    candidates
        .into_iter()
        .filter_map(|p| match p {
            Pou::Function(other) => Some(other),
            _ => None,
        })
        .collect()
}

/// The types that DISCRIMINATE this function's symbol among its overloads:
/// its parameter signature, plus its outputs when a same-name sibling ties
/// on parameters and not on outputs, plus its return type when one ties on
/// both (a RETURN-directed set — params alone would give two functions one
/// symbol). `None` when the name is not overloaded at all.
///
/// This is resolution's knowledge — which declarations share a name and how
/// they differ — exposed so the code generator renders symbols without
/// re-deriving candidate sets itself.
///
/// A plain function, not a salsa query: cross-file lookups stay unmemoized so
/// their dependencies flow to the per-file extraction queries (see the header
/// of `index_graphs.rs`).
pub fn overload_discriminant<'db>(
    db: &'db dyn WorkspaceDataBase,
    f: Function<'db>,
) -> Option<OverloadDiscriminant<'db>> {
    let siblings = overload_set(db, f);
    if siblings.len() <= 1 {
        return None;
    }
    let sig = function_signature(db, f);
    let params_tied: Vec<_> = siblings
        .iter()
        .filter(|other| **other != f)
        .map(|other| function_signature(db, *other))
        .filter(|other| other.same_params(db, &sig))
        .collect();
    let outputs_differ = params_tied.iter().any(|o| !o.same_outputs(db, &sig));
    let outputs_tied = params_tied.iter().any(|o| o.same_outputs(db, &sig));
    let declared = crate::hir_ty::head::signature::declared_types(db, f);
    Some(OverloadDiscriminant {
        params: declared.params,
        outputs: outputs_differ.then_some(declared.outputs),
        ret: declared.ret.filter(|_| outputs_tied),
    })
}

/// Select the FUNCTION overload a call's arguments fit.
///
/// Ordinary name resolution binds a bare function name to the *first* same-name
/// FUNCTION in scope. When that name is an overload set, this re-selects among
/// its members. How the arguments fit each one is the call site's to say
/// (`fit`): it binds them as it would bind a plain call, by name, with
/// defaults and variadics, and matches each against the parameter it lands
/// on. The ranking lives here — in the POU-finding module — so call
/// resolution stays unaware of how overloads compete.
///
/// Ranking (never guesses): an argument matches its parameter *exactly* (same
/// type / literal-of-default-type) or by *widening* (implicit cast). An
/// overload that's exact on every argument wins outright. Among the rest, a
/// candidate that is at least as good on EVERY argument and strictly better on
/// one DOMINATES — `(REAL, REAL)` beats `(LREAL, LREAL)` for `(REAL, INT)`
/// arguments, since exact beats widened on the first and they tie on the
/// second. Incomparable candidates — each better somewhere, as with
/// `f(INT, REAL)` vs `f(REAL, INT)` on two widening arguments — stay
/// [`OverloadPick::Ambiguous`]: dominance never picks by majority. The
/// variables the call writes the outputs into rank the same way, but only
/// among candidates the arguments leave tied: a call the arguments decide is
/// decided as if the outputs were not there, and an output that does not
/// convert into its variable only rules its candidate out. None
/// viable ⇒ [`OverloadPick::None`] when some candidate binds the arguments,
/// since the TYPES are what failed; the first-match used to stand in and
/// report its own parameter mismatch, naming a type nobody wrote. When no
/// candidate binds them either, the first-match stays so the binding error
/// surfaces.
pub fn select_overload<'db>(
    db: &'db dyn WorkspaceDataBase,
    // What the calling code sees: a library's call picks among its own
    // overloads, not one the program adds to its namespace.
    seen: Seen,
    callable: CallableType<'db>,
    // The type the call's VALUE lands in, when the consuming site knows it —
    // an assignment's target, an initializer's declared type. What a
    // RETURN-directed overload set (same params, different returns) is
    // picked by; `None` leaves such a set ambiguous (E0809).
    expected: Option<Type<'db>>,
    // An argument that already failed to type (`Type::Never`).
    unresolved_argument: bool,
    mut fit: impl FnMut(Function<'db>) -> CandidateFit,
) -> OverloadPick<'db> {
    let CallableType::Function(first) = callable else {
        return OverloadPick::One(callable);
    };

    let functions: Vec<Function<'db>> = crate::hir_ty::head::signature::overload_set(db, first)
        .into_iter()
        .filter(|f| seen.sees(db, f.scope_id(db).file(db)))
        .collect();
    if functions.len() <= 1 {
        // Not an overload set — nothing to pick.
        return OverloadPick::One(callable);
    }
    // It matches every parameter, so it would pick whichever one the other
    // arguments leave; it was reported where it failed.
    if unresolved_argument {
        return OverloadPick::Unresolved;
    }

    let mut viable: Vec<Viable<'db>> = Vec::new();
    let mut binds = false;
    for f in functions.iter().copied() {
        match fit(f) {
            CandidateFit::Unbound => {}
            CandidateFit::Mismatch => binds = true,
            CandidateFit::Fits {
                args,
                outputs,
                padded,
            } => {
                binds = true;
                viable.push(Viable {
                    f,
                    args,
                    outputs,
                    padded,
                });
            }
        }
    }
    let exact: Vec<&Viable<'db>> = viable
        .iter()
        .filter(|v| v.args.iter().all(|m| matches!(m, ArgMatch::Exact)))
        .collect();

    // An all-exact match wins when it is UNIQUE. Two distinct signatures
    // cannot both exactly equal a non-empty argument tuple, but the EMPTY
    // tuple is all-exact against every fully-defaulted candidate — this used
    // to be a single `Option` slot each candidate overwrote, so the last one
    // in discovery order silently won a zero-arg call.
    match exact.len() {
        1 => return OverloadPick::One(CallableType::Function(exact[0].f)),
        0 => {}
        _ => return pick_by_outputs(db, &exact, expected),
    }

    // Dominance: drop every candidate that another candidate beats — at least
    // as good on every argument, strictly better on one. What survives is the
    // set of candidates no one is uniformly better than; only a singleton is
    // an answer, anything else is genuinely incomparable. The arguments are
    // the call's own, in its order, so each position compares one argument.
    let undominated: Vec<&Viable<'db>> = viable
        .iter()
        .filter(|v| !viable.iter().any(|other| dominates(&other.args, &v.args)))
        .collect();

    match undominated.len() {
        0 if binds => OverloadPick::None(functions),
        0 => OverloadPick::Unbound(callable),
        1 => OverloadPick::One(CallableType::Function(undominated[0].f)),
        _ => pick_by_outputs(db, &undominated, expected),
    }
}

/// Break a tie the arguments leave by OUTPUTS: the variables the call writes
/// them into rank the tied candidates as the arguments ranked them all.
/// What they leave tied goes to the defaults, then the return.
fn pick_by_outputs<'db>(
    db: &'db dyn WorkspaceDataBase,
    tie: &[&Viable<'db>],
    expected: Option<Type<'db>>,
) -> OverloadPick<'db> {
    let undominated: Vec<(Function<'db>, bool)> = tie
        .iter()
        .filter(|v| {
            !tie.iter()
                .any(|other| dominates(&other.outputs, &v.outputs))
        })
        .map(|v| (v.f, v.padded))
        .collect();
    match undominated.len() {
        1 => OverloadPick::One(CallableType::Function(undominated[0].0)),
        _ => pick_by_defaults_then_return(db, undominated, expected),
    }
}

/// Break a tie by DEFAULTS, then by RETURN. The whole preference rule, in one
/// place:
///
/// a candidate the call fills without defaults dominates one that pads with
/// them — `add(10)` picks `add(a)` over `add(a, b := 5)`; among candidates
/// that all pad, nothing breaks the tie (two one-default candidates stay
/// ambiguous, like the zero-argument set). What defaults cannot settle, the
/// RETURN type does, when the consuming site expects exactly one candidate's
/// return. What neither settles is E0809, never a silent pick.
fn pick_by_defaults_then_return<'db>(
    db: &'db dyn WorkspaceDataBase,
    tie: Vec<(Function<'db>, bool)>,
    expected: Option<Type<'db>>,
) -> OverloadPick<'db> {
    let unpadded: Vec<Function<'db>> = tie
        .iter()
        .filter(|(_, padded)| !padded)
        .map(|(f, _)| *f)
        .collect();
    match unpadded.len() {
        1 => OverloadPick::One(CallableType::Function(unpadded[0])),
        0 => pick_by_return(db, tie.into_iter().map(|(f, _)| f).collect(), expected),
        _ => pick_by_return(db, unpadded, expected),
    }
}

/// Break a tie among argument-equivalent candidates by RETURN type: the one
/// whose return equals what the site expects, when exactly one does.
fn pick_by_return<'db>(
    db: &'db dyn WorkspaceDataBase,
    tie: Vec<Function<'db>>,
    expected: Option<Type<'db>>,
) -> OverloadPick<'db> {
    if let Some(expected) = expected {
        let expected = expected.normalize(db);
        let by_return: Vec<Function<'db>> = tie
            .iter()
            .filter(|f| {
                function_signature(db, **f)
                    .ret
                    .is_some_and(|r| r == expected)
            })
            .copied()
            .collect();
        if by_return.len() == 1 {
            return OverloadPick::One(CallableType::Function(by_return[0]));
        }
    }
    OverloadPick::Ambiguous(tie)
}

/// How one argument matches the parameter it is bound to, best first.
pub enum ArgMatch {
    Exact,
    /// An array bound to an `ARRAY[*]` of its element type: exact but for
    /// the bounds, which a parameter declaring them matches better.
    Bounds,
    /// A value of a type with named values bound to a parameter of its base:
    /// exact but for the names, which a parameter of its own type matches
    /// better, and before anything the base widens to.
    Base,
    Widen,
    No,
}

impl ArgMatch {
    fn rank(&self) -> u8 {
        match self {
            ArgMatch::Exact => 3,
            ArgMatch::Bounds | ArgMatch::Base => 2,
            ArgMatch::Widen => 1,
            ArgMatch::No => 0,
        }
    }

    /// `self` is at least as good a match as `other`.
    fn at_least(&self, other: &ArgMatch) -> bool {
        self.rank() >= other.rank()
    }

    /// `self` is strictly better than `other`.
    fn better(&self, other: &ArgMatch) -> bool {
        self.rank() > other.rank()
    }
}

/// How a value of type `arg` matches an input parameter of type `param`, by
/// the rule a plain call checks it with: the coercion, with the argument's
/// adjustments (`REF(x)` is a reference to `x`), so what selection accepts
/// is what the call then accepts. The same type, compared structurally (two
/// `REF_TO INT` written apart are one type), is exact; anything else the
/// coercion takes is a widening. An output of type `arg` matches the
/// variable of type `param` it is written into by the same rule.
pub fn classify_arg<'db>(
    db: &'db dyn WorkspaceDataBase,
    resolver: crate::hir_ty::resolver::Resolver<'db>,
    arg: Type<'db>,
    adjustments: Option<&[crate::hir_ty::body::Adjustment<'db>]>,
    param: Type<'db>,
) -> ArgMatch {
    use crate::hir_ty::body::AdjustmentInfo;
    let arg_n = arg.normalize(db);
    let param_n = param.normalize(db);
    // An untyped literal matches its default type (INT / REAL / STRING)
    // exactly when its value fits it, and ADOPTS any other type its value
    // fits. That is `check_as`, the one the inference table asks once the
    // slot is known, so the overload picked and the coercion that follows
    // cannot disagree. The cast table has no say: it grades conversions
    // between types, and a literal has none yet - `5` is a valid BYTE and
    // `'a'` a valid CHAR, which no INT->BYTE or STRING->CHAR entry says (nor
    // should). `70000` is no INT, so the INT overload is not its exact match.
    if let Type::Infer(it) = arg_n {
        // A number reaches a type with named values through its base, behind
        // an overload of that base.
        if let Type::Enum(_) = param_n {
            return match param.calculates_as(db) {
                Type::Elementary(p) if it.check_as(db, p).is_ok() => ArgMatch::Widen,
                _ => ArgMatch::No,
            };
        }
        return match param_n {
            Type::Elementary(p) if it.check_as(db, p).is_ok() => match it.to_spec(db) == p {
                true => ArgMatch::Exact,
                false => ArgMatch::Widen,
            },
            _ => ArgMatch::No,
        };
    }
    // A value of a type with named values is a number to a parameter that is
    // one. To a parameter of such a type it is what it is, below.
    if !matches!(param_n, Type::Enum(_))
        && adjustments.and_then(|a| a.as_reference()).is_none()
        && let Some(base) = arg.named_values_base(db)
    {
        return match classify_arg(db, resolver, base, adjustments, param) {
            ArgMatch::Exact => ArgMatch::Base,
            other => other,
        };
    }
    // The coercion takes resolved types only; a value still partly untyped
    // has no type to compare yet.
    if arg_n.has_infer()
        || param
            .coerce_with_type(db, arg, adjustments, resolver)
            .is_err()
    {
        return ArgMatch::No;
    }
    // A name of an enum is of that enum.
    let own = match arg_n {
        Type::EnumVariant(ty, _) => Type::DataType(ty).normalize(db),
        other => other,
    };
    // A reference binds invariantly: the coercion took it only if the
    // pointee is the parameter's own.
    if adjustments.and_then(|a| a.as_reference()).is_some()
        || crate::hir_ty::infer::coerce::same_type(db, param_n, own)
    {
        return ArgMatch::Exact;
    }
    ArgMatch::Widen
}

/// The namespace path enclosing `scope_id`, or `None` at top level. The one
/// climb: overload gathering, symbol naming and display all ask this, and
/// each had its own copy of the walk.
pub fn enclosing_namespace_path<'db>(
    db: &'db dyn WorkspaceDataBase,
    scope_id: crate::hir_def::scope::ScopeId<'db>,
) -> Option<NamespacePath> {
    // Absolute: a library's namespaces are under its root, and its top
    // level IS the root. The workspace's top level is no namespace.
    match enclosing_namespace(db, scope_id) {
        Some(ns) => Some(ns.absolute_path(db)),
        None => crate::hir_ty::library::library_root(db, scope_id.file(db)).map(|root| root.path),
    }
}

/// The namespace enclosing `scope_id`, or `None` at top level: its path as
/// written is what a symbol shows.
pub fn enclosing_namespace<'db>(
    db: &'db dyn WorkspaceDataBase,
    scope_id: crate::hir_def::scope::ScopeId<'db>,
) -> Option<crate::hir_def::namespace::NamespaceDecl<'db>> {
    enclosing_namespaces(db, scope_id).first().copied()
}

/// The namespaces enclosing `scope_id`, the innermost first. A query of the
/// scope's own: a query of another file that climbs the scope's namespaces
/// reads this list, and runs again when the list changed, not each time the
/// scope's file is indexed again.
#[salsa::tracked(returns(ref))]
pub fn enclosing_namespaces<'db>(
    db: &'db dyn WorkspaceDataBase,
    scope_id: crate::hir_def::scope::ScopeId<'db>,
) -> Vec<crate::hir_def::namespace::NamespaceDecl<'db>> {
    if scope_id.is_global(db) {
        return Vec::new();
    }
    semantic_index(db, scope_id.file(db))
        .scope_iterator(db, scope_id)
        .filter_map(|scope| match scope.kind {
            ScopeKind::Namespace(ns) => Some(ns),
            _ => None,
        })
        .collect()
}

fn function_namespace_path<'db>(
    db: &'db dyn WorkspaceDataBase,
    f: Function<'db>,
) -> Option<NamespacePath> {
    enclosing_namespace_path(db, f.scope_id(db))
}

/// Returns true if the given scope (or any of its ancestors) is a config scope.
fn is_config_scope<'db>(db: &'db dyn WorkspaceDataBase, scope: ScopeId<'db>) -> bool {
    if get_scope(db, scope).is_config() {
        return true;
    }
    for ancestor in semantic_index(db, scope.file(db)).scope_iterator(db, scope) {
        if ancestor.is_config() {
            return true;
        }
    }
    false
}

impl<'db> Type<'db> {
    /// Resolve a type specification to a [`Type`].
    ///
    /// For simple/elementary specs, this is a direct mapping.
    /// For target specs (referencing POUs or generics), this uses [`resolve_name`]
    /// to look up the declaration.
    pub(crate) fn resolve_spec(db: &'db dyn WorkspaceDataBase, spec: Spec<'db>) -> Self {
        match spec.kind(db) {
            SpecKind::Simple(elem) => Type::Elementary(*elem),
            SpecKind::SizedString(_) => Type::Elementary(ElementarySpec::String),
            SpecKind::Ref(ref_to) => Type::RefTo(*ref_to),
            SpecKind::Struct(strukt) => Type::Struct(*strukt),
            SpecKind::Array(arr) => Type::Array(*arr),
            SpecKind::ArrayConformand(a) => Type::ArrayConformand(*a),
            SpecKind::Enum(enm) => Type::Enum(*enm),
            SpecKind::Subrange(sub) => Type::SubRange(*sub),
            SpecKind::Target(t) => match resolve_name(db, &t.path, spec.scope_id(db)) {
                NameResolution::Pou(pou, _) => Type::new_pou(db, pou),
                NameResolution::Program(p) => Type::Program(p),
                NameResolution::MethodSelf(m) => Type::MethodDecl(m.into()),
                NameResolution::Ambiguous(_)
                | NameResolution::AmbiguousNamespace { .. }
                | NameResolution::NotFound => Type::Never,
            },
        }
    }
}
