// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! What a file's declarations take in memory: a type that contains itself
//! (E13xx), storage past what a module addresses (E0322), the frame of a
//! recursive call larger than the stack (E1430), and a call's own storage
//! lent to a parameter kept past the call (E0903). Each file checks the
//! declarations it makes and the calls it writes.

use ide_diagnostic::IdeDiagnostic;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{
    CallSite, HasName, HirNodeInfo,
    check::errors::{
        ToIdeDiagnostic, e03_type::TypeError, e09_reference::ReferenceError,
        e13_recursion::RecursionError, e14_config::ConfigError,
    },
    hir_def::{
        expressions::spec::{Spec, SpecKind},
        namespace::NamespaceDecl,
        pous::{
            pou::Pou,
            variable::{StorageClass, VariableDecl, VariableKind},
        },
        scope::{ScopeId, ScopeKind},
        semantic_index::{SemanticIndex, get_scope},
    },
    hir_ty::{
        body::{ResolvedCall, ScopeInference},
        calls::{CallGraph, CallNode, Owner, call_targets, loans, this_in},
        frame::{self, Shapes},
        infer::Infer,
        layout,
        ty::Type,
    },
};

use db::WorkspaceDataBase;

/// E0322 on the declarations of `scope` whose storage passes what a module
/// addresses: a TYPE, a variable, an instance whose members together do.
pub fn check_storage<'db>(
    db: &'db dyn WorkspaceDataBase,
    scope: ScopeId<'db>,
    errors: &mut Vec<IdeDiagnostic>,
) {
    let kind = get_scope(db, scope).kind;
    if let ScopeKind::Pou(pou @ Pou::DataType(dt)) = kind {
        storage(
            db,
            dt.spec(db),
            CallSite::new(scope, pou.get_name_id(db)),
            errors,
        );
    }
    // A result is stored like a variable.
    let result = match kind {
        ScopeKind::Pou(pou @ Pou::Function(f)) => {
            f.return_type(db).map(|spec| (*spec, pou.get_name_id(db)))
        }
        ScopeKind::MethodDecl(m) => m.return_type(db).map(|spec| (*spec, m.get_name_id(db))),
        _ => None,
    };
    if let Some((spec, name)) = result {
        storage(db, spec, CallSite::new(scope, name), errors);
    }
    // A VAR_EXTERNAL's storage is its global's, reported there.
    for var in scope.variables(db).into_iter().flatten() {
        if !var.is_external(db) {
            storage(
                db,
                var.spec(db),
                CallSite::new(scope, var.get_name_id(db)),
                errors,
            );
        }
    }
    let (instance, what, site) = match kind {
        ScopeKind::Pou(pou @ (Pou::FunctionBlock(_) | Pou::Class(_))) => (
            layout::instance_layout(db, pou).as_ref(),
            format!("an instance of '{}'", pou.get_name_with_case(db).text(db)),
            CallSite::new(scope, pou.get_name_id(db)),
        ),
        ScopeKind::Program(program) => (
            layout::program_layout(db, program).as_ref(),
            format!("the PROGRAM '{}'", program.get_name_with_case(db).text(db)),
            CallSite::new(scope, program.get_name_id(db)),
        ),
        _ => return,
    };
    // Each member that is too large is reported on its own.
    if let Some(instance) = instance
        && !instance.whole.fits()
        && instance.fields.iter().all(|field| field.layout.fits())
    {
        errors.push(
            TypeError::StorageTooLarge {
                site,
                what,
                size: instance.whole.size,
            }
            .to_diagnostic(db, scope.file(db)),
        );
    }
}

/// E0322 on a declaration whose storage passes what a module addresses, at
/// the innermost part that does: a STRUCT holding an array too large is
/// reported at the array, and a variable of a TYPE too large at the TYPE,
/// not again. A STRUCT too large as a whole is reported at `name`, the
/// declaration's, rather than across its lines.
fn storage<'db>(
    db: &'db dyn WorkspaceDataBase,
    spec: Spec<'db>,
    name: CallSite<'db>,
    errors: &mut Vec<IdeDiagnostic>,
) {
    let Some((part, size)) = oversized(db, spec) else {
        return;
    };
    let (what, site) = match part.kind(db) {
        SpecKind::Struct(_) if part == spec => ("this STRUCT", name),
        SpecKind::Struct(_) => ("this STRUCT", CallSite::from_scoped(db, &part)),
        SpecKind::SizedString(_) => ("this STRING", CallSite::from_scoped(db, &part)),
        _ => ("this array", CallSite::from_scoped(db, &part)),
    };
    errors.push(
        TypeError::StorageTooLarge {
            site,
            what: what.to_string(),
            size,
        }
        .to_diagnostic(db, name.scope.file(db)),
    );
}

/// The innermost part of `spec` whose storage passes what a module
/// addresses, and its size. A named type is reported where it is declared,
/// so neither it nor what holds it is reported here.
fn oversized<'db>(db: &'db dyn WorkspaceDataBase, spec: Spec<'db>) -> Option<(Spec<'db>, u64)> {
    let parts: Vec<Spec<'db>> = match spec.kind(db) {
        SpecKind::Struct(strukt) => strukt.elements(db).iter().map(|e| e.spec(db)).collect(),
        SpecKind::Array(array) => vec![array.of_type(db)],
        SpecKind::SizedString(_) => Vec::new(),
        _ => return None,
    };
    for part in &parts {
        if let Some(found) = oversized(db, *part) {
            return Some(found);
        }
    }
    let fits = |spec| layout::of_spec(db, spec).is_none_or(layout::Layout::fits);
    if !parts.iter().all(|part| fits(*part)) {
        return None;
    }
    let whole = layout::of_spec(db, spec)?;
    (!whole.fits()).then_some((spec, whole.size))
}

/// The frames of recursive calls `scope` decides: its own body's, when it
/// may call itself, and those of the copies its calls create of a body with
/// `ARRAY[*]` parameters. One larger than the stack `stack_size` sets is
/// E1430, and one past what a module addresses E0322. In the same walk of
/// its calls, its own per-call storage lent to a parameter a callee keeps
/// past its return is E0903. `graph` says which bodies may call themselves
/// and what each keeps: one the roots of `scope`'s file reach.
pub fn check_frames<'db>(
    db: &'db dyn WorkspaceDataBase,
    graph: &CallGraph<'db>,
    scope: ScopeId<'db>,
    errors: &mut Vec<IdeDiagnostic>,
) {
    let stack = db::config_file::get_config(db)
        .settings
        .as_ref()
        .and_then(|settings| settings.stack_size)
        .map(|size| size.bytes());
    let fits =
        |frame: u64| frame <= u64::from(u32::MAX) && stack.is_none_or(|stack| frame <= stack);
    let file = scope.file(db);
    let too_large = |site, what: String, frame: u64| match stack {
        _ if frame > u64::from(u32::MAX) => Some(
            TypeError::StorageTooLarge {
                site,
                what,
                size: frame,
            }
            .to_diagnostic(db, file),
        ),
        Some(stack) if frame > stack => Some(
            ConfigError::FrameLargerThanStack {
                site,
                what,
                frame,
                stack,
            }
            .to_diagnostic(db, file),
        ),
        _ => None,
    };

    let node = match get_scope(db, scope).kind {
        ScopeKind::Pou(Pou::Function(f)) => Some((CallNode::Function(f), f.get_name_id(db))),
        ScopeKind::Pou(Pou::FunctionBlock(fb)) => Some((CallNode::Body(fb), fb.get_name_id(db))),
        ScopeKind::MethodDecl(m) => Some((CallNode::Method(m), m.get_name_id(db))),
        _ => None,
    };
    // A part too large on its own is reported where it is declared.
    if let Some((node, name)) = node
        && graph.is_recursive(node)
        && frame::parts(db, node, &Shapes::default())
            .iter()
            .all(|part| part.fits())
    {
        let size = frame::frame(db, node, &Shapes::default());
        if !fits(size) {
            let what = format!("each call of '{}'", node.display_name(db));
            errors.extend(too_large(CallSite::new(scope, name), what, size));
        }
    }

    // A copy is reported where it is created, when the arrays it binds are
    // what make it too large.
    let inference = scope.inference(db);
    let mut calls: Vec<_> = inference.resolved_calls().collect();
    calls.sort_by_key(|(call, _)| call.path(db).get_span(db).start_byte);
    let this = this_in(db, scope);
    for (call, resolved) in calls {
        let copy = copies(db, graph, inference, resolved)
            .into_iter()
            .find(|(node, size)| !fits(*size) && fits(frame::frame(db, *node, &Shapes::default())));
        if let Some((node, size)) = copy {
            let what = format!(
                "each call of the copy of '{}' for these arrays",
                node.display_name(db)
            );
            errors.extend(too_large(
                CallSite::from_scoped(db, &call.path(db)),
                what,
                size,
            ));
        }
        // What the call lends of this call's own storage, to a parameter a
        // body it may run keeps past its return.
        let mut targets = None;
        for (param, value, owner) in loans(db, inference, scope, resolved) {
            let Owner::Call(var) = owner else {
                continue;
            };
            let targets =
                targets.get_or_insert_with(|| call_targets(db, inference, call, resolved, this));
            let kept = graph.kept();
            if let Some(keeping) = targets
                .iter()
                .find_map(|target| kept.keeping(*target, param.name(db)))
            {
                errors.push(
                    ReferenceError::LentToAKeeper {
                        var,
                        site: CallSite::from_scoped(db, &value),
                        keeping,
                        last: kept.last(keeping),
                    }
                    .to_diagnostic(db, file),
                );
            }
        }
    }
}

/// The copies of recursive bodies a call creates, and the frame of each: the
/// callee's, and those its copy creates by passing its arrays on. A copy a
/// body's own arrays decide is checked where that body is written.
fn copies<'db>(
    db: &'db dyn WorkspaceDataBase,
    graph: &CallGraph<'db>,
    inference: ScopeInference<'db>,
    call: &ResolvedCall<'db>,
) -> Vec<(CallNode<'db>, u64)> {
    let mut work: Vec<_> = frame::copy_of(db, inference, call, &Shapes::default())
        .into_iter()
        .collect();
    let mut seen: Vec<(CallNode<'db>, Shapes<'db>)> = Vec::new();
    let mut found = Vec::new();
    while let Some((node, shapes)) = work.pop() {
        if seen.iter().any(|(n, s)| *n == node && *s == shapes) {
            continue;
        }
        if graph.is_recursive(node) {
            found.push((node, frame::frame(db, node, &shapes)));
        }
        let inner = node.scope(db).inference(db);
        for inner_call in frame::body_calls(db, node) {
            if frame::copy_of(db, inner, inner_call, &Shapes::default()).is_none() {
                work.extend(frame::copy_of(db, inner, inner_call, &shapes));
            }
        }
        seen.push((node, shapes));
    }
    found
}

/// DFS-based cycle detection on type dependency graph
///
/// Time complexity: O(V + E)
pub struct TypeDependencyGraph<'db> {
    db: &'db dyn WorkspaceDataBase,

    /// POU -> directly referenced POUs, in the order they are written.
    edges: FxHashMap<Pou<'db>, Vec<Pou<'db>>>,

    /// (from, to) -> the specs that name `to` in `from`. The spec, not where
    /// it is: its position is a `no_eq` field, which a check reading it for
    /// a POU of another file ran again for every edit of that file. Only a
    /// cycle's specs are placed, when it is reported.
    callsites: FxHashMap<(Pou<'db>, Pou<'db>), Vec<Spec<'db>>>,
}

impl<'db> TypeDependencyGraph<'db> {
    pub fn new(db: &'db dyn WorkspaceDataBase, semantic_index: &SemanticIndex<'db>) -> Self {
        let mut edges: FxHashMap<Pou<'db>, Vec<Pou<'db>>> = FxHashMap::default();
        let callsites = FxHashMap::default();

        // Seed graph with file-local POUs only
        for &pou in semantic_index.global_pous.iter() {
            edges.entry(pou).or_default();
        }

        // The namespace list is FLAT (nested included), so each namespace
        // seeds its own POUs exactly once — no recursion into children.
        for ns in semantic_index.namespaces.iter() {
            for &pou in ns.pous(db).iter() {
                edges.entry(pou).or_default();
            }
        }

        Self {
            db,
            edges,
            callsites,
        }
    }

    /// Lazily ensure that `pou` has its dependencies extracted
    fn ensure_edges(&mut self, pou: Pou<'db>) {
        // Already expanded
        if !self.edges.get(&pou).is_none_or(Vec::is_empty) {
            return;
        }

        let mut deps = Vec::new();
        Self::extract_type_dependencies(self.db, pou, &mut deps, &mut self.callsites);

        // Insert outgoing edges
        self.edges.insert(pou, deps.clone());

        // Ensure referenced POUs exist as nodes
        for dep in deps {
            self.edges.entry(dep).or_default();
        }
    }

    fn extract_type_dependencies(
        db: &'db dyn WorkspaceDataBase,
        pou: Pou<'db>,
        deps: &mut Vec<Pou<'db>>,
        callsites: &mut FxHashMap<(Pou<'db>, Pou<'db>), Vec<Spec<'db>>>,
    ) {
        // The members an instance holds by value, in the order they are
        // written, so that the reference a cycle cites is the first one. A
        // VAR_IN_OUT member is the address of the caller's instance, like a
        // REF_TO, and VAR_TEMP and VAR_EXTERNAL are no part of the instance
        // at all.
        let variables: &[VariableDecl<'db>] = match pou {
            Pou::Function(f) => f.variables(db),
            Pou::FunctionBlock(fb) => fb.variables(db),
            Pou::Class(class) => class.variables(db),
            _ => &[],
        };
        let contained = variables.iter().filter(|var| {
            var.storage_class(db) == StorageClass::InstanceMember
                && var.kind(db) != VariableKind::InOut
        });
        for var in contained {
            let typ = var.spec(db).infer(db);
            Self::extract_pou_from_type(db, pou, typ, deps, callsites, var.spec(db));
        }

        // check inheritance
        for base in crate::hir_ty::oop::written_bases(db, pou) {
            if let Some(target) = base.target {
                let typ = Type::new_pou(db, target);
                Self::extract_pou_from_type(db, pou, typ, deps, callsites, base.spec);
            }
        }

        if let Pou::DataType(dt) = pou {
            let typ = dt.spec(db).infer(db);
            Self::extract_pou_from_type(db, pou, typ, deps, callsites, dt.spec(db));
        }
    }

    fn extract_pou_from_type(
        db: &'db dyn WorkspaceDataBase,
        from: Pou<'db>,
        typ: Type<'db>,
        deps: &mut Vec<Pou<'db>>,
        callsites: &mut FxHashMap<(Pou<'db>, Pou<'db>), Vec<Spec<'db>>>,
        callsite: Spec<'db>,
    ) {
        match typ {
            Type::Struct(s) => {
                for field in s.elements(db) {
                    let field_ty = field.spec(db).infer(db);
                    Self::extract_pou_from_type(
                        db,
                        from,
                        field_ty,
                        deps,
                        callsites,
                        field.spec(db),
                    );
                }
            }
            Type::Array(a) => {
                let elem = a.of_type(db).infer(db);
                Self::extract_pou_from_type(db, from, elem, deps, callsites, a.of_type(db));
            }
            Type::DataType(dt) => {
                let to = Pou::DataType(dt);
                if !deps.contains(&to) {
                    deps.push(to);
                }
                callsites.entry((from, to)).or_default().push(callsite);
            }
            Type::Function(func) => {
                let to = Pou::Function(func);
                if !deps.contains(&to) {
                    deps.push(to);
                }
                callsites.entry((from, to)).or_default().push(callsite);
            }
            Type::FunctionBlock(fb) => {
                let to = Pou::FunctionBlock(fb);
                if !deps.contains(&to) {
                    deps.push(to);
                }
                callsites.entry((from, to)).or_default().push(callsite);
            }
            Type::Class(class) => {
                let to = Pou::Class(class);
                if !deps.contains(&to) {
                    deps.push(to);
                }
                callsites.entry((from, to)).or_default().push(callsite);
            }
            Type::Interface(interface) => {
                let to = Pou::Interface(interface);
                if !deps.contains(&to) {
                    deps.push(to);
                }
                callsites.entry((from, to)).or_default().push(callsite);
            }
            _ => {}
        }
    }

    pub fn check_recursions(
        &mut self,
        semantic_index: &SemanticIndex<'db>,
        errors: &mut Vec<IdeDiagnostic>,
    ) {
        let mut visited = FxHashSet::default();
        let mut stack = Vec::new();
        let mut stack_set = FxHashSet::default();

        for &root in semantic_index.global_pous.iter() {
            if !visited.contains(&root) {
                self.dfs(root, root, &mut visited, &mut stack, &mut stack_set, errors);
            }
        }

        self.namespace_recursion(
            &semantic_index.namespaces,
            &mut visited,
            &mut stack,
            &mut stack_set,
            errors,
        );
    }

    fn namespace_recursion(
        &mut self,
        namespaces: &[NamespaceDecl<'db>],
        visited: &mut FxHashSet<Pou<'db>>,
        stack: &mut Vec<Pou<'db>>,
        stack_set: &mut FxHashSet<Pou<'db>>,
        errors: &mut Vec<IdeDiagnostic>,
    ) {
        for &ns in namespaces {
            self.namespace_recursion(ns.namespaces(self.db), visited, stack, stack_set, errors);

            for &pou in ns.pous(self.db) {
                if !visited.contains(&pou) {
                    self.dfs(pou, pou, visited, stack, stack_set, errors);
                }
            }
        }
    }

    fn dfs(
        &mut self,
        root: Pou<'db>, // root POU of current file
        node: Pou<'db>,
        visited: &mut FxHashSet<Pou<'db>>,
        stack: &mut Vec<Pou<'db>>,
        stack_set: &mut FxHashSet<Pou<'db>>,
        errors: &mut Vec<IdeDiagnostic>,
    ) {
        self.ensure_edges(node);

        visited.insert(node);
        stack.push(node);
        stack_set.insert(node);

        // What `node` references, in the order it writes each: the cycle
        // found first, the one reported, follows it.
        let deps: Vec<Pou<'db>> = self.edges.get(&node).cloned().unwrap_or_default();
        for dep in deps {
            if dep == node {
                // Reported in the file that declares it, whose own check
                // finds it: a block of another workspace file holding it
                // would report it again, at that file's lines. A library's
                // own report is never shown, so a library's type is still
                // reported where it is held.
                let file = node.get_scope_id(self.db).file(self.db);
                if file == root.get_scope_id(self.db).file(self.db)
                    || self.db.library_of(file).is_some()
                {
                    errors.push(
                        RecursionError::DirectRecursion {
                            pou: node,
                            callsite: self
                                .callsites
                                .get(&(node, node))
                                .and_then(|v| v.first())
                                .map(|spec| CallSite::from_scoped(self.db, spec)),
                        }
                        .to_diagnostic(self.db, file),
                    );
                }
                continue;
            }

            if stack_set.contains(&dep) {
                let start = stack.iter().position(|p| *p == dep).unwrap();
                let cycle = &stack[start..];

                errors.push(
                    RecursionError::MutualRecursion {
                        pou: root, // always the file-local root
                        pous: cycle.to_vec(),
                        callsite: self
                            .callsites
                            .get(&(node, dep))
                            .map(|specs| {
                                specs
                                    .iter()
                                    .map(|spec| CallSite::from_scoped(self.db, spec))
                                    .collect()
                            })
                            .unwrap_or_default(),
                    }
                    .to_diagnostic(self.db, root.get_scope_id(self.db).file(self.db)),
                );
                continue;
            }

            if !visited.contains(&dep) {
                self.dfs(root, dep, visited, stack, stack_set, errors);
            }
        }

        stack.pop();
        stack_set.remove(&node);
    }
}
