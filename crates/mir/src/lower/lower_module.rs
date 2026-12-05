// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use compact_str::CompactString;
use db::WorkspaceDataBase;
use hir::hir_def::{
    pous::{function::Function, pou::Pou, variable::VariableKind},
    semantic_index::SemanticIndex,
};
use hir::hir_ty::infer::Infer;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{
    MirInstanceField, MirInstanceType, MirModule,
    function::{MirExternFunction, MirParam, MirParamKind},
    lower::{
        lower_func::{lower_class, lower_function, lower_function_block, lower_program},
        lower_type::{LowerTypeError, lower_type},
    },
    memory::MirMemoryLayout,
    types::MirType,
};

/// Workspace-relative file and 1-based line of a test, a FUNCTION or a
/// FUNCTION_BLOCK, for the manifest; relative so the artifact is
/// reproducible across machines.
fn test_location<'db>(db: &'db dyn WorkspaceDataBase, test: Pou<'db>) -> (String, u32) {
    use db::workspace::Workspace;
    use hir::{HasName, HirNodeInfo};

    let file = test.get_scope_id(db).file(db);
    let line = test.get_name_span(db).start_point.row as u32 + 1;

    let Ok(path) = file.url(db).to_file_path() else {
        return (String::new(), line);
    };
    let workspace = Workspace::try_get(db);
    if let Some(root) = workspace.and_then(|w| w.workspace_folder(db))
        && let Ok(rel) = path.strip_prefix(root)
    {
        return (rel.to_string_lossy().into_owned(), line);
    }
    for library in workspace.map(|w| w.libraries(db)).into_iter().flatten() {
        if let Ok(rel) = path.strip_prefix(&library.dir) {
            return (
                format!("{}/{}", library_label(library), rel.to_string_lossy()),
                line,
            );
        }
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    (name, line)
}

/// How a file of `library` is named where a path would say the machine it
/// was built on: `<lib>` for the standard library, `<name>` for another.
pub fn library_label(library: &db::dependencies::Library) -> String {
    match library.standard {
        true => "<lib>".to_string(),
        false => format!("<{}>", library.name),
    }
}

/// Whether `node` was declared by the workspace rather than the library,
/// by the rule the LSP uses to scope its requests.
fn is_workspace<'db>(db: &'db dyn WorkspaceDataBase, node: impl hir::HirNodeInfo<'db>) -> bool {
    let file = node.get_scope_id(db).file(db);
    db.get_file(file.url(db)).is_some()
}

/// Only the workspace's tests are compiled: `rk test` runs those, and a
/// library's are its own business.
fn is_workspace_test<'db>(db: &'db dyn WorkspaceDataBase, func: Function<'db>) -> bool {
    is_workspace(db, func)
}

/// Pin a codegen error to a POU declaration; the innermost location
/// already attached wins.
fn at_pou<'db, T>(
    db: &'db dyn WorkspaceDataBase,
    node: impl hir::HirNodeInfo<'db>,
    result: Result<T, LowerTypeError>,
) -> Result<T, LowerTypeError> {
    result.map_err(|e| e.with_location(node.get_scope_id(db).file(db), node.get_span(db)))
}

/// Record `name` as the symbol of function `index`. Calls find their callee
/// by symbol, so a second function under one would silently take the first
/// one's calls: an internal error instead, since every spelling in `naming`
/// is meant to keep functions apart.
fn register_symbol(
    db: &dyn WorkspaceDataBase,
    function_indices: &mut FxHashMap<hir::hir_def::interned::identifier::Ident, u32>,
    name: hir::hir_def::interned::identifier::Ident,
    index: u32,
) -> Result<(), LowerTypeError> {
    match function_indices.insert(name, index) {
        None => Ok(()),
        Some(_) => Err(LowerTypeError::DuplicateSymbol(name.text(db).to_string())),
    }
}

/// Whether `layout` and `strings` more bytes fit in what a module addresses;
/// the error names the layout's largest allocations when they do not.
fn memory_fits(
    db: &dyn WorkspaceDataBase,
    layout: &crate::memory::MirMemoryLayout,
    strings: u64,
) -> Result<(), LowerTypeError> {
    let size = layout.end() + strings;
    if size <= u64::from(u32::MAX) {
        return Ok(());
    }
    let mut largest: Vec<_> = layout.allocations.iter().collect();
    largest.sort_by_key(|a| std::cmp::Reverse(a.size));
    let mut named: Vec<String> = largest
        .iter()
        .take(3)
        .map(|a| format!("'{}' ({} bytes)", a.name.text(db), a.size))
        .collect();
    if strings > 0 {
        named.push(format!("its strings ({strings} bytes)"));
    }
    let largest = match named.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => "its strings".to_string(),
    };
    Err(LowerTypeError::MemoryTooLarge { size, largest })
}

/// Lower multiple HIR semantic indices (from multiple files) into a single MirModule.
pub fn lower_modules<'db>(
    db: &'db dyn WorkspaceDataBase,
    indices: &[&'db SemanticIndex<'db>],
) -> Result<MirModule, LowerTypeError> {
    // Every POU and program, each with its optional namespace prefix.
    let mut all_pous: Vec<(&Pou<'db>, Option<String>)> = Vec::new();
    let mut all_programs: Vec<(&hir::hir_def::program::ProgramDecl<'db>, Option<String>)> =
        Vec::new();
    // A workspace declares one CONFIGURATION (E1402), so every block is a
    // fragment of it, lowered together in file order.
    let mut fragments: Vec<hir::hir_def::config::ConfigDecl<'db>> = Vec::new();
    for index in indices {
        // A library's top level is its root: its symbols are under it.
        let root = hir::hir_ty::library::library_root(db, index.file)
            .map(|root| root.spelling.text(db).to_string());
        all_pous.extend(index.global_pous.iter().map(|p| (p, root.clone())));
        all_programs.extend(index.programs.iter().map(|p| (p, None)));
        // The workspace's fragments only: a library's configuration is its
        // author's PLC.
        fragments.extend(
            index
                .configs
                .iter()
                .filter(|c| is_workspace(db, **c))
                .copied(),
        );
        // The index's namespace list is flat, so each namespace's POUs are
        // collected exactly once.
        for ns in index.namespaces.iter() {
            let ns_prefix = ns.absolute_path_with_case(db).to_string(db);
            for pou in ns.pous(db).iter() {
                all_pous.push((pou, Some(ns_prefix.clone())));
            }
        }
    }
    lower_module_from_pous(db, &all_pous, &all_programs, &fragments)
}

/// Lower a complete HIR semantic index into a MirModule.
pub fn lower_module<'db>(
    db: &'db dyn WorkspaceDataBase,
    index: &SemanticIndex<'db>,
) -> Result<MirModule, LowerTypeError> {
    // Namespaced POUs included, as the multi-index path collects them.
    let root = hir::hir_ty::library::library_root(db, index.file)
        .map(|root| root.spelling.text(db).to_string());
    let mut all_pous: Vec<(&Pou<'db>, Option<String>)> = index
        .global_pous
        .iter()
        .map(|p| (p, root.clone()))
        .collect();
    for ns in index.namespaces.iter() {
        let ns_prefix = ns.absolute_path_with_case(db).to_string(db);
        for pou in ns.pous(db).iter() {
            all_pous.push((pou, Some(ns_prefix.clone())));
        }
    }
    lower_module_from_pous(
        db,
        &all_pous,
        &index.programs.iter().map(|p| (p, None)).collect::<Vec<_>>(),
        &index.configs.iter().copied().collect::<Vec<_>>(),
    )
}

fn lower_module_from_pous<'db>(
    db: &'db dyn WorkspaceDataBase,
    all_pous: &[(&Pou<'db>, Option<String>)],
    all_programs: &[(&hir::hir_def::program::ProgramDecl<'db>, Option<String>)],
    // Every block of the workspace's one CONFIGURATION, in file order.
    config: &[hir::hir_def::config::ConfigDecl<'db>],
) -> Result<MirModule, LowerTypeError> {
    let mut functions = Vec::new();
    let mut extern_functions = Vec::new();
    let mut function_indices = FxHashMap::default();
    let type_indices = FxHashMap::default();
    let mut instance_types = Vec::new();
    let mut workspace_instances = FxHashMap::default();
    // What the code of the workspace's instances may read by a name alone,
    // and the names something else may take before a global.
    let globals: Vec<_> = config
        .iter()
        .flat_map(|fragment| fragment.variables(db).iter().copied())
        .collect();
    let names = (!globals.is_empty()).then(|| hir::hir_ty::resolver::NamesBeforeGlobals::new(db));
    let mut memory_layout = MirMemoryLayout::new();
    // The instances lowered here are kept for the pass, until it ends.
    let _pass = super::lower_type::LoweringPass::begin();
    // The bodies lowered here, and what they call: which may call itself
    // decides which have a frame.
    let graph = hir::hir_ty::calls::CallGraph::new(
        db,
        all_pous
            .iter()
            .flat_map(|(pou, _)| hir::hir_ty::calls::bodies(db, **pou)),
    );
    memory_layout.frame_bodies(
        graph
            .recursive()
            .map(|node| salsa::plumbing::AsId::as_id(&node)),
    );
    let string_pool = std::rc::Rc::new(std::cell::RefCell::new(
        super::lower_expr::StringPool::new(0), // base offset set later after memory layout is finalized
    ));
    let mut next_fn_idx: u32 = 0;

    // Phase B: interface-parameter monomorphization. Function specializations
    // emit at module level, method specializations with their declaring
    // owner's method set.
    let (iface_instances, iface_call_rewrites, owner_rewrites) =
        super::mono_iface::collect_iface_instantiations(db, all_pous, all_programs);
    let no_rewrites = super::mono_iface::IfaceCallRewrites::default();

    // Phase C: one specialization per (variadic function or method, argument
    // count) called; call sites re-read the resolution in `variadic_arity_of`.
    let (arity_instances, _arity_call_rewrites) =
        super::mono_arity::collect_arity_instantiations(db, all_pous, all_programs);
    let mut arity_by_func: FxHashMap<
        hir::hir_def::pous::function::Function<'db>,
        Vec<&super::mono_arity::ArityInstance<'db>>,
    > = FxHashMap::default();
    let mut arity_methods_by_owner: FxHashMap<
        Pou<'db>,
        Vec<&super::mono_arity::ArityInstance<'db>>,
    > = FxHashMap::default();
    for inst in &arity_instances {
        match inst.target {
            super::mono_arity::ArityTarget::Function(f) => {
                arity_by_func.entry(f).or_default().push(inst);
            }
            super::mono_arity::ArityTarget::Method { owner, .. } => {
                arity_methods_by_owner.entry(owner).or_default().push(inst);
            }
        }
    }
    let mut iface_by_func: FxHashMap<
        hir::hir_def::pous::function::Function<'db>,
        Vec<&super::mono_iface::IfaceInstance<'db>>,
    > = FxHashMap::default();
    let mut iface_methods_by_owner: FxHashMap<
        Pou<'db>,
        Vec<&super::mono_iface::IfaceInstance<'db>>,
    > = FxHashMap::default();
    for inst in &iface_instances {
        match inst.target {
            super::mono_iface::IfaceTarget::Function(f) => {
                iface_by_func.entry(f).or_default().push(inst);
            }
            // A body's copies are emitted with the block's methods.
            super::mono_iface::IfaceTarget::Method { owner, .. }
            | super::mono_iface::IfaceTarget::Body { owner, .. } => {
                iface_methods_by_owner.entry(owner).or_default().push(inst);
            }
        }
    }

    // Collect test entries for the manifest
    let mut test_entries: Vec<crate::test_manifest::TestEntry> = Vec::new();

    // The resource each handle TYPE is of, as WIT names it, from the drop
    // that lets go of its handles: what a move hands over
    // ([`debug_format::MoveMap::resources`]).
    let mut resource_names: FxHashMap<compact_str::CompactString, String> = FxHashMap::default();

    // Phase 1: Process imports first (extern functions get lower indices)
    for (pou, _ns_prefix) in all_pous.iter() {
        if let Pou::Function(func) = pou {
            use hir::HasPragmas;
            let Some((_, extern_decl)) = func.extern_pragma(db) else {
                continue;
            };
            if let Some(resource) =
                hir::hir_def::pous::pragma::resource_drop_name(&extern_decl.name)
                && let Some(handle) = func
                    .variables(db)
                    .iter()
                    .find(|v| v.kind(db) == VariableKind::Input)
                && let Some(ty) =
                    hir::hir_ty::transient::handle_type_name(db, handle.spec(db).infer(db))
            {
                resource_names.insert(ty.into(), format!("{}#{resource}", extern_decl.module));
            }

            let mir_ext = lower_extern_function(db, *func, extern_decl, next_fn_idx)?;
            at_pou(
                db,
                *func,
                register_symbol(db, &mut function_indices, mir_ext.name, next_fn_idx),
            )?;
            next_fn_idx += 1;
            extern_functions.push(mir_ext);
        }
    }
    // An `{extern}` FUNCTION_BLOCK imports its function lowered async, and
    // its body, which codegen emits, makes the call and checks it.
    let mut async_calls = FxHashMap::default();
    for (pou, _ns_prefix) in all_pous.iter() {
        use hir::HasPragmas;
        let Pou::FunctionBlock(fb) = pou else {
            continue;
        };
        let (Some((_, pragma)), Some(import)) = (
            fb.extern_pragma(db),
            hir::hir_ty::async_import::async_import(db, *fb),
        ) else {
            continue;
        };
        let MirType::Struct(instance) = at_pou(db, *fb, super::lower_type::lower_fb_type(db, *fb))?
        else {
            continue;
        };
        let call = at_pou(
            db,
            *fb,
            crate::async_call::call(db, *fb, &import, &instance),
        )?;
        let mir_ext = crate::async_call::import(db, *fb, &import, &call, pragma, next_fn_idx);
        at_pou(
            db,
            *fb,
            register_symbol(db, &mut function_indices, mir_ext.name, next_fn_idx),
        )?;
        next_fn_idx += 1;
        extern_functions.push(mir_ext);
        async_calls.insert(
            super::naming::body_symbol(db, Pou::FunctionBlock(*fb), Pou::FunctionBlock(*fb)),
            call,
        );
    }

    // Phase 2: Process local functions
    for (pou, _ns_prefix) in all_pous.iter() {
        match pou {
            Pou::Function(func) => {
                // Externs were handled in phase 1.
                {
                    use hir::HasPragmas;
                    if func.extern_pragma(db).is_some() {
                        continue;
                    }
                }

                // A library's tests are left out. Nothing calls a test but
                // the runner (E1007 refuses the reference), so nothing
                // misses them.
                let is_test = hir::hir_def::pous::pragma::is_test(db, func.pragmas(db));
                if is_test && !is_workspace_test(db, *func) {
                    continue;
                }

                // Phase B: a function with an interface or `ARRAY[*]` param has no
                // generic form; one copy per concrete instantiation
                // (`drive$@Worker`, `Sum$[0..9]`).
                let has_iface_param = func
                    .variables(db)
                    .iter()
                    .any(|v| super::mono_iface::is_specialized_param(db, v));
                if has_iface_param {
                    // Variadic as well: one copy per instance and argument
                    // count, `f$@Pump$2`, the instance's symbol with the
                    // count the call site appends.
                    let arities: Vec<Option<usize>> =
                        match super::mono_arity::variadic_param(db, *func) {
                            Some(_) => arity_by_func
                                .get(func)
                                .into_iter()
                                .flatten()
                                .map(|a| Some(a.arity))
                                .collect(),
                            None => vec![None],
                        };
                    for inst in iface_by_func.get(func).into_iter().flatten() {
                        for &arity in &arities {
                            let mut mir_func = lower_function(
                                db,
                                *func,
                                next_fn_idx,
                                &mut memory_layout,
                                string_pool.clone(),
                                Some(&inst.param_subs),
                                // A specialization's body uses its own rewrites.
                                &inst.call_rewrites,
                                arity,
                            )?;
                            mir_func.name = match arity {
                                Some(arity) => super::naming::mangle_generic_name(
                                    db,
                                    inst.mangled_name,
                                    &[&arity.to_string()],
                                ),
                                None => inst.mangled_name,
                            };
                            at_pou(
                                db,
                                *func,
                                register_symbol(
                                    db,
                                    &mut function_indices,
                                    mir_func.name,
                                    next_fn_idx,
                                ),
                            )?;
                            next_fn_idx += 1;
                            functions.push(mir_func);
                        }
                    }
                    continue;
                }

                // Phase C: a variadic function is emitted once per arity called
                // (`sum_all$3`); an uncalled one emits nothing.
                if super::mono_arity::variadic_param(db, *func).is_some() {
                    for inst in arity_by_func.get(func).into_iter().flatten() {
                        let mut mir_func = lower_function(
                            db,
                            *func,
                            next_fn_idx,
                            &mut memory_layout,
                            string_pool.clone(),
                            None,
                            &iface_call_rewrites,
                            Some(inst.arity),
                        )?;
                        mir_func.name = inst.mangled_name;
                        at_pou(
                            db,
                            *func,
                            register_symbol(db, &mut function_indices, mir_func.name, next_fn_idx),
                        )?;
                        next_fn_idx += 1;
                        functions.push(mir_func);
                    }
                    continue;
                }

                // An empty body is a valid no-op stub and still lowers, so call sites
                // resolve.
                let mut mir_func = lower_function(
                    db,
                    *func,
                    next_fn_idx,
                    &mut memory_layout,
                    string_pool.clone(),
                    None,
                    &iface_call_rewrites,
                    None,
                )?;
                // Export under the qualified MIR symbol, so overloads do not collide.
                mir_func.export_name = Some(mir_func.name.text(db).to_string().into());
                at_pou(
                    db,
                    *func,
                    register_symbol(db, &mut function_indices, mir_func.name, next_fn_idx),
                )?;
                next_fn_idx += 1;

                // Collect test entry if marked with {test}
                if is_test {
                    let export_name = mir_func
                        .export_name
                        .as_ref()
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| mir_func.name.text(db).to_string());
                    let (file, line) = test_location(db, Pou::Function(*func));
                    // The name the language server lists the test under.
                    let path = hir::hir_ty::test_pous::test_name(db, Pou::Function(*func));
                    test_entries.push(crate::test_manifest::TestEntry {
                        path: path.text(db).to_string(),
                        export: export_name,
                        file,
                        line,
                    });
                }

                functions.push(mir_func);
            }

            Pou::FunctionBlock(fb) => {
                // A library's test blocks are left out, as its test
                // FUNCTIONs are: nothing names a test (E1007).
                let is_test = hir::hir_def::pous::pragma::is_test(db, fb.pragmas(db));
                if is_test && !is_workspace(db, *fb) {
                    continue;
                }

                // Emit one set of (instance type + body + methods) per FB, keyed
                // by its namespace-qualified name.
                let fb_qualified = super::naming::qualified_pou_ident(
                    db,
                    hir::hir_ty::ty::Type::FunctionBlock(*fb),
                );

                // Instance type.
                let fb_mir_type = at_pou(db, *fb, super::lower_type::lower_fb_type(db, *fb))?;
                if let MirType::Struct(ref struct_type) = fb_mir_type {
                    let inst_fields: Vec<MirInstanceField> = struct_type
                        .fields
                        .iter()
                        .map(|f| {
                            let nested = match &f.ty {
                                MirType::Struct(inner) => Some(inner.name),
                                _ => None,
                            };
                            MirInstanceField {
                                name: f.name_with_case,
                                ty: f.ty.clone(),
                                offset: f.offset,
                                nested_instance: nested,
                                init: None, // TODO: compute initializers
                            }
                        })
                        .collect();

                    instance_types.push(MirInstanceType {
                        name: fb_qualified,
                        fields: inst_fields,
                        size: struct_type.size,
                        align: struct_type.align,
                    });
                    if is_workspace(db, *fb) {
                        workspace_instances.insert(
                            struct_type.name,
                            super::lower_type::shadowed_globals(
                                db,
                                fb.scope_id(db),
                                struct_type,
                                &globals,
                                names.as_ref(),
                            ),
                        );
                    }
                }

                // Lower methods + __body__.
                let method_funcs = lower_function_block(
                    db,
                    *fb,
                    next_fn_idx,
                    &mut memory_layout,
                    string_pool.clone(),
                    owner_rewrites
                        .get(&Pou::FunctionBlock(*fb))
                        .unwrap_or(&no_rewrites),
                    iface_methods_by_owner
                        .get(&Pou::FunctionBlock(*fb))
                        .map(Vec::as_slice)
                        .unwrap_or(&[]),
                    arity_methods_by_owner
                        .get(&Pou::FunctionBlock(*fb))
                        .map(Vec::as_slice)
                        .unwrap_or(&[]),
                )?;
                for mf in method_funcs {
                    at_pou(
                        db,
                        *fb,
                        register_symbol(db, &mut function_indices, mf.name, mf.index),
                    )?;
                    next_fn_idx += 1;
                    functions.push(mf);
                }

                // A test block's test: a cycle of the block per call.
                if is_test {
                    let test = at_pou(
                        db,
                        *fb,
                        super::test_block::lower_test_block(
                            db,
                            *fb,
                            &fb_mir_type,
                            next_fn_idx,
                            &mut memory_layout,
                            &string_pool,
                        ),
                    )?;
                    at_pou(
                        db,
                        *fb,
                        register_symbol(db, &mut function_indices, test.name, next_fn_idx),
                    )?;
                    next_fn_idx += 1;
                    let (file, line) = test_location(db, Pou::FunctionBlock(*fb));
                    let path = hir::hir_ty::test_pous::test_name(db, Pou::FunctionBlock(*fb));
                    test_entries.push(crate::test_manifest::TestEntry {
                        path: path.text(db).to_string(),
                        export: test.name.text(db).to_string(),
                        file,
                        line,
                    });
                    functions.push(test);
                }
            }

            Pou::Class(class) => {
                // Build instance type
                let class_type = at_pou(
                    db,
                    *class,
                    lower_type(db, hir::hir_ty::ty::Type::Class(*class)),
                )?;
                if let MirType::Struct(ref struct_type) = class_type {
                    let inst_fields: Vec<MirInstanceField> = struct_type
                        .fields
                        .iter()
                        .map(|f| {
                            let nested = match &f.ty {
                                MirType::Struct(inner) => Some(inner.name),
                                _ => None,
                            };
                            MirInstanceField {
                                name: f.name_with_case,
                                ty: f.ty.clone(),
                                offset: f.offset,
                                nested_instance: nested,
                                init: None,
                            }
                        })
                        .collect();

                    instance_types.push(MirInstanceType {
                        name: super::naming::qualified_pou_ident(
                            db,
                            hir::hir_ty::ty::Type::Class(*class),
                        ),
                        fields: inst_fields,
                        size: struct_type.size,
                        align: struct_type.align,
                    });
                    if is_workspace(db, *class) {
                        workspace_instances.insert(
                            struct_type.name,
                            super::lower_type::shadowed_globals(
                                db,
                                class.scope_id(db),
                                struct_type,
                                &globals,
                                names.as_ref(),
                            ),
                        );
                    }
                }

                // Lower methods
                let method_funcs = lower_class(
                    db,
                    *class,
                    next_fn_idx,
                    &mut memory_layout,
                    string_pool.clone(),
                    owner_rewrites
                        .get(&Pou::Class(*class))
                        .unwrap_or(&no_rewrites),
                    iface_methods_by_owner
                        .get(&Pou::Class(*class))
                        .map(Vec::as_slice)
                        .unwrap_or(&[]),
                    arity_methods_by_owner
                        .get(&Pou::Class(*class))
                        .map(Vec::as_slice)
                        .unwrap_or(&[]),
                )?;
                for mf in method_funcs {
                    at_pou(
                        db,
                        *class,
                        register_symbol(db, &mut function_indices, mf.name, mf.index),
                    )?;
                    next_fn_idx += 1;
                    functions.push(mf);
                }
            }

            _ => {}
        }
    }

    // Phase 3: programs. A PROGRAM lowers like an FB; instances are allocated
    // per program configuration when the schedule is built.
    let mut program_infos: FxHashMap<
        hir::hir_def::interned::identifier::Ident,
        crate::schedule::ProgramInfo<'db>,
    > = FxHashMap::default();
    for (program, _ns_prefix) in all_programs.iter() {
        let (mir_func, prog_type) = lower_program(
            db,
            **program,
            next_fn_idx,
            &mut memory_layout,
            string_pool.clone(),
            &iface_call_rewrites,
        )?;
        let body_fn = mir_func.name;
        let crate::types::MirType::Struct(struct_type) = &prog_type else {
            // A program that lowered but never registered would be absent from
            // every schedule.
            return Err(LowerTypeError::UnsupportedType(format!(
                "PROGRAM '{}' lowered to a non-struct instance type",
                program.name_with_case(db).text(db)
            )));
        };
        if is_workspace(db, **program) {
            workspace_instances.insert(
                struct_type.name,
                super::lower_type::shadowed_globals(
                    db,
                    program.scope_id(db),
                    struct_type,
                    &globals,
                    names.as_ref(),
                ),
            );
        }
        // E0102 refuses duplicate PROGRAMs at check; lowering refuses them too.
        if program_infos
            .insert(
                program.name(db),
                crate::schedule::ProgramInfo {
                    body_fn,
                    struct_type: struct_type.clone(),
                    decl: **program,
                },
            )
            .is_some()
        {
            return Err(LowerTypeError::UnsupportedType(format!(
                "two PROGRAMs named '{}' reached lowering",
                program.name_with_case(db).text(db)
            )));
        }
        at_pou(
            db,
            **program,
            register_symbol(db, &mut function_indices, body_fn, next_fn_idx),
        )?;
        next_fn_idx += 1;
        functions.push(mir_func);
    }

    // A program instance with connections runs through a function of its
    // own, which feeds its inputs and copies its outputs out around the body.
    for c in config {
        let schedule = &hir::hir_ty::config::infer_config_result(db, *c).schedule;
        for p in schedule
            .resources
            .iter()
            .flat_map(|r| r.tasks.iter())
            .flat_map(|t| t.programs.iter())
            .filter(|p| !p.connections.inputs.is_empty() || !p.connections.outputs.is_empty())
        {
            // `lower_schedule` refuses an instance with no lowered program.
            let Some(info) = program_infos.get(&p.program.name(db)) else {
                continue;
            };
            let func =
                super::connections::lower_connections(db, p, info, next_fn_idx, &string_pool)?;
            register_symbol(db, &mut function_indices, func.name, next_fn_idx)?;
            next_fn_idx += 1;
            functions.push(func);
        }
    }

    // Sort test entries by path for deterministic output
    test_entries.sort_by(|a, b| a.path.cmp(&b.path));

    // Allocate storage for every configuration VAR_GLOBAL. Bodies referenced
    // these as `Local(name)`; a post-pass below rewrites them to `Global`.
    let (mut global_table, sharing) =
        build_global_table(db, config, all_programs, &mut memory_layout)?;

    // Bare addresses the bodies named get their cells before the bands are
    // carved, so they are laid out with the declared ones, and so do the ones
    // only VAR_CONFIG names: what a located instance variable points at.
    let config_locations: Vec<&hir::hir_ty::config::ConfigLocation<'db>> = config
        .iter()
        .flat_map(|c| {
            hir::hir_ty::config::infer_config_result(db, *c)
                .locations
                .iter()
        })
        .collect();
    // An address a task's SINGLE reads needs its cell too: the host looks there
    // whether a body names it or not.
    let single_addresses = config
        .iter()
        .flat_map(|c| {
            hir::hir_ty::config::infer_config_result(db, *c)
                .schedule
                .resources
                .iter()
        })
        .flat_map(|r| r.tasks.iter())
        .filter_map(|t| match &t.trigger.single.as_ref()?.source {
            hir::hir_ty::config::SingleSource::Address(address) => Some(address),
            _ => None,
        });
    let config_cells: Vec<hir::hir_def::pous::variable::LocatedAddress> = config_locations
        .iter()
        .map(|loc| &loc.address)
        .chain(single_addresses)
        .map(|address| config_cell(db, address).0)
        .collect();
    let aliases = synthesize_bare_addresses(
        db,
        &mut functions,
        &config_cells,
        sharing,
        &mut memory_layout,
        &mut global_table,
    )?;

    // Build the CONFIGURATION's schedule: allocate one instance per program
    // configuration (recording its RETAIN fields) and resolve task periods.
    let schedule = crate::schedule::lower_schedule(
        db,
        config,
        &mut memory_layout,
        &program_infos,
        &global_table,
    )?;
    // The host calls the body of a function block a task runs.
    if let Some(sched) = &schedule {
        let run: FxHashSet<_> = sched
            .tasks
            .iter()
            .flat_map(|t| t.function_blocks.iter().map(|f| f.body_fn))
            .collect();
        for func in functions.iter_mut().filter(|f| run.contains(&f.name)) {
            func.linkage = crate::function::MirLinkage::Export;
        }
    }

    // A block's async call is checked with the component model's built-ins:
    // the last imports, numbered from `next_fn_idx`.
    if !async_calls.is_empty() {
        for builtin in crate::async_call::builtins(db, next_fn_idx) {
            function_indices.insert(builtin.name, builtin.index);
            extern_functions.push(builtin);
        }
    }

    let mut module = MirModule {
        functions,
        extern_functions,
        async_calls,
        instance_types,
        workspace_instances,
        function_indices,
        type_indices,
        memory_layout,
        string_data: Vec::new(),
        test_manifest: crate::test_manifest::TestManifest {
            tests: test_entries,
        },
        retain_base: 0,
        retain_size: 0,
        globals_base: 0,
        globals_size: 0,
        input_base: 0,
        input_size: 0,
        output_base: 0,
        output_size: 0,
        marker_base: 0,
        marker_size: 0,
        constants_base: 0,
        constant_ranges: Vec::new(),
        constant_ranges_at: 0,
        retain_runs: Vec::new(),
        retain_runs_at: 0,
        schedule,
        schedule_manifest: None,
        debug_symbols: crate::debug_symbols::DebugSymbols::new(),
        retain_map: debug_format::RetainMap::new(Vec::new(), None),
        move_map: debug_format::MoveMap::default(),
        handle_cells: Vec::new(),
        located_map: debug_format::LocatedMap::new(Vec::new(), Vec::new()),
        source_files: Vec::new(),
        stack_size: None,
        longest_lists: Vec::new(),
        largest_string: 0,
    };

    // Phase 4.5: relocate RETAIN variables into one contiguous band above
    // every other allocation, then patch the moved addresses into each
    // function's locals.
    let bands = module.memory_layout.finalize_bands();
    // Laid out but for the strings: past the last address, nothing reads the
    // addresses handed out.
    memory_fits(db, &module.memory_layout, 0)?;
    if !bands.remap.is_empty() {
        for func in &mut module.functions {
            for local in &mut func.locals {
                if let crate::function::MirStorage::Memory { address, .. } = &mut local.storage
                    && let Some(&new_addr) = bands.remap.get(address)
                {
                    *address = new_addr;
                }
            }
        }
        // A retain-holding program instance is relocated whole; patch its base
        // so the tasks pass the band address as `this`.
        if let Some(sched) = &mut module.schedule {
            for task in &mut sched.tasks {
                for inst in &mut task.programs {
                    if let Some(&new_addr) = bands.remap.get(&inst.instance_addr) {
                        inst.instance_addr = new_addr;
                    }
                }
                for fb in &mut task.function_blocks {
                    if let Some(&new_addr) = bands.remap.get(&fb.program_addr) {
                        fb.program_addr = new_addr;
                    }
                }
                if let Some(single) = &mut task.single
                    && let Some(&new_addr) = bands.remap.get(&single.base)
                {
                    single.base = new_addr;
                }
            }
        }
        // Every global is relocated into the globals band; patch its address so
        // body references (resolved via the global table) hit the band.
        for (addr, _) in global_table.values_mut() {
            if let Some(&new_addr) = bands.remap.get(&*addr) {
                *addr = new_addr;
            }
        }
    }
    // An address that shares its leader's cell is where that cell went, at
    // its own offset: no allocation of its own was moved.
    for alias in &aliases {
        if let Some(&(cell, _)) = global_table.get(&alias.cell)
            && let Some((addr, _)) = global_table.get_mut(&alias.name)
        {
            *addr = cell + alias.offset;
        }
    }
    module.retain_base = bands.retain_base;
    module.retain_size = bands.retain_size;
    module.globals_base = bands.globals_base;
    module.globals_size = bands.globals_size;
    module.input_base = bands.input_base;
    module.input_size = bands.input_size;
    module.output_base = bands.output_base;
    module.output_size = bands.output_size;
    module.marker_base = bands.marker_base;
    module.marker_size = bands.marker_size;
    module.located_map = build_located_map(db, &bands, &global_table, &aliases, &config_locations);

    // The debug-symbol table, now that every address is final; sorted by
    // path.
    let mut symbols = Vec::new();
    let mut array_syms = Vec::new();
    let mut pointers = Vec::new();
    let mut containers = Vec::new();
    let mut type_table = crate::debug_symbols::TypeTable::naming(&module.workspace_instances);
    let mut tables = crate::debug_symbols::Tables {
        symbols: &mut symbols,
        arrays: &mut array_syms,
        pointers: &mut pointers,
        types: &mut type_table,
    };
    if let Some(sched) = &module.schedule {
        for task in &sched.tasks {
            for inst in &task.programs {
                // `lower_schedule` refused any instance without a lowered program.
                let Some(info) = program_infos.get(&inst.prog_name(db)) else {
                    return Err(LowerTypeError::UnsupportedType(format!(
                        "scheduled instance '{}' names program '{}' with no lowered info",
                        inst.inst_name_with_case.text(db),
                        inst.prog_name_with_case.text(db)
                    )));
                };
                // The instance itself: whose state a stopped frame is running on.
                containers.push(debug_format::ContainerSym {
                    path: inst.inst_name_with_case.text(db).to_string(),
                    address: inst.instance_addr,
                    global: false,
                    type_name: inst.prog_name_with_case.text(db).to_string(),
                    ty: Some(
                        tables
                            .types
                            .intern(db, &MirType::Struct(info.struct_type.clone())),
                    ),
                });
                for f in &info.struct_type.fields {
                    let path = crate::debug_symbols::join_path(
                        db,
                        inst.inst_name_with_case.text(db),
                        f.name_with_case,
                    );
                    // Per-field leaf budget, matching `collect_root`'s per-root budget.
                    crate::debug_symbols::collect_root(
                        db,
                        &path,
                        inst.instance_addr + f.offset,
                        &f.ty,
                        false, // program-instance field
                        f.by_ref,
                        &mut tables,
                    );
                    crate::debug_symbols::collect_containers(
                        db,
                        &path,
                        inst.instance_addr + f.offset,
                        &f.ty,
                        false,
                        tables.types,
                        &mut containers,
                    );
                }
                // A PROGRAM's located VAR is one cell every instance shares,
                // listed under the program's name (`P.count`). A debugger
                // browsing an instance finds it under the instance's path
                // too, at that same cell.
                for var in info
                    .decl
                    .variables(db)
                    .iter()
                    .filter(|v| v.is_program_located(db))
                {
                    let path = crate::debug_symbols::join_path(
                        db,
                        inst.inst_name_with_case.text(db),
                        var.name_with_case(db),
                    );
                    let key = global_key(db, *var);
                    if let Some((addr, ty)) = global_table.get(&key) {
                        crate::debug_symbols::collect_root(
                            db,
                            &path,
                            *addr,
                            ty,
                            false,
                            false,
                            &mut tables,
                        );
                    } else if let Some(address) = var
                        .location(db)
                        .and_then(|dv| hir::hir_def::pous::variable::LocatedAddress::of(db, dv))
                        && let Some(part) = module
                            .located_map
                            .entries
                            .iter()
                            .find(|e| e.address == address.text.as_str())
                        && let (Some(of), Some(ty)) = (&part.part_of, part.ty)
                    {
                        // A part of a wider address has no cell of its own:
                        // it is the bits of its owner's.
                        tables.symbols.push(debug_format::Symbol {
                            path,
                            address: part.addr,
                            size: part.size,
                            ty,
                            global: false,
                            named_type: None,
                            bits: Some(debug_format::SymBits {
                                shift: of.shift,
                                width: part.width,
                            }),
                        });
                    }
                }
            }
        }
    }
    // A variable VAR_CONFIG locates is a pointer in its instance, which the
    // walk above does not follow. Its symbol is the channel it points at,
    // under the instance's path and typed as declared.
    if let Some(sched) = &module.schedule {
        for loc in &config_locations {
            let Some(inst) = sched
                .tasks
                .iter()
                .flat_map(|t| t.programs.iter())
                .find(|p| p.inst_name(db) == loc.instance)
            else {
                continue;
            };
            let Some(var) = loc.members.last() else {
                continue;
            };
            let (owner, offset) = config_cell(db, &loc.address);
            let key = hir::hir_def::interned::identifier::Ident::new(db, owner.text.clone());
            let Some((cell, _)) = global_table.get(&key) else {
                continue;
            };
            let mut path = inst.inst_name_with_case.text(db).to_string();
            for member in &loc.members {
                path.push('.');
                path.push_str(member.name_with_case(db).text(db));
            }
            crate::debug_symbols::collect_root(
                db,
                &path,
                cell + offset,
                &super::lower_type::lower_spec(db, var.spec(db))?,
                false,
                false,
                &mut tables,
            );
        }
    }
    for (name, (addr, ty)) in &global_table {
        crate::debug_symbols::collect_root(db, name.text(db), *addr, ty, true, false, &mut tables);
        crate::debug_symbols::collect_containers(
            db,
            name.text(db),
            *addr,
            ty,
            true,
            tables.types,
            &mut containers,
        );
    }
    // A part of a wider address has no cell to walk: it is the bits of its
    // owner's, as the located map lists it.
    for part in &module.located_map.entries {
        let (Some(of), Some(ty)) = (&part.part_of, part.ty) else {
            continue;
        };
        tables.symbols.push(debug_format::Symbol {
            path: part.name.clone(),
            address: part.addr,
            size: part.size,
            ty,
            global: true,
            named_type: None,
            bits: Some(debug_format::SymBits {
                shift: of.shift,
                width: part.width,
            }),
        });
    }
    symbols.sort_by(|a, b| a.path.cmp(&b.path));
    containers.sort_by(|a, b| a.path.cmp(&b.path));
    array_syms.sort_by(|a, b| a.path.cmp(&b.path));
    pointers.sort_by(|a, b| a.path.cmp(&b.path));
    module.debug_symbols = crate::debug_symbols::DebugSymbols {
        version: crate::debug_symbols::DEBUG_SYMBOLS_VERSION,
        symbols,
        arrays: array_syms,
        types: type_table.into_entries(),
        containers,
        pointers,
        // The region is the build's: codegen places the stack.
        stack: None,
    };

    // The per-field retain map from the same final addresses. A global's
    // declaration says what its parts inherit.
    let global_decls: FxHashMap<_, _> = config
        .iter()
        .flat_map(|c| c.variables(db).iter().map(|v| (v.name(db), *v)))
        .chain(program_located(db, all_programs).map(|v| (global_key(db, v), v)))
        .collect();
    module.retain_map = crate::retain_map::build_retain_map(
        db,
        module.schedule.as_ref(),
        &program_infos,
        &bands.retain_globals,
        &global_table
            .iter()
            .map(|(name, (_, ty))| (*name, (ty.clone(), global_decls.get(name).copied())))
            .collect(),
        bands.retain_base,
        bands.retain_size,
    )?;

    // Phase 4.6: the schedule travels as data in the `rk.schedule` section,
    // so a task keeps its name, priority and RESOURCE. Built after the
    // retain relocation.
    module.schedule_manifest = module.schedule.as_ref().map(|s| s.to_manifest(db));

    // Phase 4.7: the namespaces' constants whose value is no one expression,
    // a STRUCT's or an ARRAY's, or none given: each is held once, past the
    // variables and their bands, where `write-memory` does not reach. They
    // are the module's own data, as its string literals are, so neither
    // the debug symbols nor the retain map, both built above, list them;
    // `__init` fills them. Any other constant is its value wherever it is
    // read, and holds no cell.
    let constants: Vec<hir::hir_def::pous::variable::VariableDecl<'db>> = all_pous
        .iter()
        .filter_map(|(pou, _)| match pou {
            Pou::Constant(constant)
                if hir::hir_ty::infer::const_eval::constant_init(db, *constant).is_none() =>
            {
                Some(*constant)
            }
            _ => None,
        })
        .collect();
    module.constants_base = module.memory_layout.total_size();
    for v in &constants {
        let key = global_key(db, *v);
        let ty = super::lower_type::lower_spec(db, v.spec(db))?;
        let addr = module.memory_layout.allocate(
            key,
            ty.size_bytes(),
            ty.alignment(),
            crate::memory::MirAllocKind::Constant,
        );
        global_table.insert(key, (addr, ty));
    }
    // The bytes of the other CONSTANTs, which lie among the variables: a
    // host may not write them either. Their table is the module's own data,
    // past the variables too.
    module.constant_ranges = constant_ranges(db, config, &global_table, &module, &program_infos);
    if !module.constant_ranges.is_empty() {
        module.constant_ranges_at = module.memory_layout.allocate(
            hir::hir_def::interned::identifier::Ident::new(
                db,
                compact_str::CompactString::from("$constant_ranges"),
            ),
            8 * module.constant_ranges.len() as u32,
            4,
            crate::memory::MirAllocKind::Constant,
        );
    }
    // What `restore-retain` writes back, the retain map's ranges, in a
    // table past the variables as well.
    module.retain_runs = joined(
        module
            .retain_map
            .ranges
            .iter()
            .map(|r| {
                let from = r.addr - module.retain_base;
                (from, from + r.size)
            })
            .collect(),
    );
    if !module.retain_runs.is_empty() {
        module.retain_runs_at = module.memory_layout.allocate(
            hir::hir_def::interned::identifier::Ident::new(
                db,
                compact_str::CompactString::from("$retain_runs"),
            ),
            8 * module.retain_runs.len() as u32,
            4,
            crate::memory::MirAllocKind::Constant,
        );
    }

    // The cells of each resource a move hands over: the sweep's, from the
    // move map's roots, none in a variable declared `{transient}`.
    let resources = handle_cells(
        db,
        config,
        all_programs,
        &global_table,
        &module,
        &program_infos,
        true,
    )
    .into_iter()
    .filter_map(|cells| {
        Some(debug_format::HandedOver {
            resource: resource_names.get(&cells.ty)?.clone(),
            ty: cells.ty.to_string(),
            runs: cells
                .runs
                .iter()
                .map(|run| debug_format::CellRun {
                    addr: run.addr,
                    count: run.count,
                    stride: run.stride,
                })
                .collect(),
            interface: String::new(),
            hand_over: String::new(),
            take_back: String::new(),
        })
    })
    .collect::<Vec<_>>();
    let resources = hand_over_functions(db, resources);
    // What a new instance of the component takes over from the one it
    // replaces, the calls a move would cut, and the handles it may hand
    // over.
    module.move_map = move_map(
        db,
        config,
        all_programs,
        &global_table,
        &module,
        &program_infos,
        resources,
    );
    // Where `rk.forget` looks for a handle the program gave up.
    module.handle_cells = handle_cells(
        db,
        config,
        all_programs,
        &global_table,
        &module,
        &program_infos,
        false,
    );

    // Rewrite `Local(name)` -> `Global` for every global a body referenced,
    // now that addresses are final.
    for func in &mut module.functions {
        resolve_global_places(db, func, &global_table)?;
    }

    // `__init`: every scalar constant initializer at its final address. The
    // runtime calls it before restoring retain, so a RETAIN var's
    // initializer is its cold-start value. Its static cells: every
    // fragment's VAR_GLOBALs, then every PROGRAM's located VARs, then the
    // namespaces' constants that are held.
    let statics: Vec<_> = config
        .iter()
        .flat_map(|c| c.variables(db).iter().map(|v| (*v, v.name(db))))
        .chain(program_located(db, all_programs).map(|v| (v, global_key(db, v))))
        .chain(constants.iter().map(|v| (*v, global_key(db, *v))))
        .collect();
    let init_stmts = collect_const_inits(
        db,
        config,
        &statics,
        &global_table,
        &module.schedule,
        &program_infos,
        &string_pool,
    )?;
    if !init_stmts.is_empty() {
        let idx = module.functions.len() as u32 + module.extern_functions.len() as u32;
        // Hosts find it by its export name; the symbol is one no POU can
        // have, so a FUNCTION the user calls `__init` stays their own.
        let name = hir::hir_def::interned::identifier::Ident::new(
            db,
            compact_str::CompactString::from("$__init"),
        );
        let origin_name = hir::hir_def::interned::identifier::Ident::new(
            db,
            compact_str::CompactString::from("__init"),
        );
        let mut init = crate::function::MirFunction {
            name,
            origin_name,
            index: idx,
            params: Vec::new(),
            return_type: None,
            locals: Vec::new(),
            body: init_stmts,
            linkage: crate::function::MirLinkage::Export,
            is_test: false,
            test_done: None,
            export_name: Some(compact_str::CompactString::from("__init")),
            wit_export: None,
            frame: None,
            host_entry: true,
        };
        // A REF() initializer names a global by name, like a body does.
        resolve_global_places(db, &mut init, &global_table)?;
        module.functions.push(init);
        register_symbol(db, &mut module.function_indices, name, idx)?;
    }

    // End of all static memory, captured after phases 4/4.5 so the string
    // pool is placed past everything.
    let static_mem_end = module.memory_layout.total_size();

    // Phase 5: Rebase string pool to start AFTER all static memory allocations,
    // then extract interned string data into the module. A literal names its
    // entry, whose address codegen reads there: no body holds an offset.
    {
        let mut pool = string_pool.borrow_mut();
        // Shift all string entry offsets by the static memory size
        for (offset, _) in pool.entries.iter_mut() {
            *offset += static_mem_end;
        }
    }
    let strings: u64 = string_pool
        .borrow()
        .entries
        .iter()
        .map(|(_, bytes)| bytes.len() as u64)
        .sum();
    memory_fits(db, &module.memory_layout, strings)?;
    module.string_data = std::mem::take(&mut string_pool.borrow_mut().entries)
        .into_iter()
        .collect();

    // The distinct source files, in body order, as `DebugLines::files`;
    // codegen resolves each statement's `file_url` against it.
    {
        let mut seen: FxHashSet<CompactString> = FxHashSet::default();
        let mut source_files: Vec<String> = Vec::new();
        for func in &module.functions {
            collect_source_files(&func.body, &mut seen, &mut source_files);
        }
        module.source_files = source_files;
    }

    // HIR's call graph decided which functions have a frame. One the calls
    // emitted here reach again without one would share its storage between
    // its calls.
    if let Some(func) = module.unframed_recursion() {
        return Err(LowerTypeError::UnframedRecursion(
            func.name.text(db).to_string(),
        ));
    }

    // The buffers a host writes into, which the scratch is sized by.
    module.longest_lists = longest_lists(&module);
    module.largest_string = largest_string(&module, global_table.values().map(|(_, ty)| ty));

    Ok(module)
}

/// For each import of `module`, the most elements any call of it passes an
/// `ARRAY[*]` of. A call passes each of an import's parameters as one
/// argument, in order, but an `ARRAY[*]`: its address, then its length, its
/// stride and a STRING element's capacity, as constants (`build_call_args`).
fn longest_lists(module: &MirModule) -> Vec<u32> {
    use crate::expr::{MirConstant, MirExpr};
    let is_list = |param: &MirParam| {
        param.kind == MirParamKind::InOut
            && matches!(&param.ty, MirType::Pointer(inner) if matches!(inner.as_ref(), MirType::Array(_)))
    };
    let mut longest = vec![0; module.extern_functions.len()];
    // By name, as codegen resolves a call: its index is not set yet.
    let giving: FxHashMap<hir::hir_def::interned::identifier::Ident, usize> = module
        .extern_functions
        .iter()
        .enumerate()
        .filter(|(_, ext)| ext.params.iter().any(is_list))
        .map(|(at, ext)| (ext.name, at))
        .collect();
    if giving.is_empty() {
        return longest;
    }
    for func in &module.functions {
        crate::stmt::for_each_call(&func.body, &mut |call| {
            let Some(&at) = giving.get(&call.callee) else {
                return;
            };
            let mut arg = 0;
            for param in &module.extern_functions[at].params {
                if !is_list(param) {
                    arg += 1;
                    continue;
                }
                match call.args.get(arg + 1).map(|length| &length.value) {
                    Some(MirExpr::Constant(MirConstant::I32(length))) => {
                        longest[at] = longest[at].max(*length as u32);
                    }
                    other => unreachable!(
                        "internal compiler error: an import's ARRAY[*] is passed with its \
                         length, as a constant: {other:?}"
                    ),
                }
                arg += 4;
            }
        });
    }
    longest
}

/// The capacity of the largest STRING `module` declares: in a parameter, a
/// local or a result of a function, or one of `globals`, and in a STRUCT or
/// an array any of them holds. An instance's variables come with the
/// functions of its type, as their locals or as fields of the instance a
/// body takes.
fn largest_string<'a>(module: &'a MirModule, globals: impl Iterator<Item = &'a MirType>) -> u32 {
    fn walk(ty: &MirType, largest: &mut u32) {
        match ty {
            MirType::String { capacity } => *largest = (*largest).max(*capacity),
            MirType::Struct(strukt) => {
                for field in &strukt.fields {
                    walk(&field.ty, largest);
                }
            }
            MirType::Array(array) => walk(&array.element_type, largest),
            MirType::Pointer(inner) => walk(inner, largest),
            MirType::RefTarget(crate::types::MirRefTarget::Type(target)) => walk(target, largest),
            MirType::RefTarget(crate::types::MirRefTarget::Conformand { element, .. }) => {
                walk(element, largest)
            }
            _ => {}
        }
    }
    let mut largest = 0;
    for func in &module.functions {
        for param in &func.params {
            walk(&param.ty, &mut largest);
        }
        for local in &func.locals {
            walk(&local.ty, &mut largest);
        }
        if let Some(ty) = &func.return_type {
            walk(ty, &mut largest);
        }
    }
    for ty in globals {
        walk(ty, &mut largest);
    }
    largest
}

/// Lower an `{extern}` FUNCTION: `VAR_INPUT` are the params, scalar
/// `VAR_OUTPUT` the results in declaration order, the return type last,
/// and a STRING `VAR_IN_OUT` where the host writes the string it gives, the
/// `ARRAY[*]` ones where it writes a list, or a STRING `VAR_OUTPUT` where it
/// writes a text (E1502 refused the rest).
fn lower_extern_function<'db>(
    db: &'db dyn WorkspaceDataBase,
    func: Function<'db>,
    extern_decl: &hir::hir_def::pous::pragma::ExternPragma,
    index: u32,
) -> Result<MirExternFunction, LowerTypeError> {
    let mut params = Vec::new();
    let mut out_results = Vec::new();
    for var in func.variables(db) {
        match var.kind(db) {
            VariableKind::Input => {
                let ty = lower_type(db, var.spec(db).infer(db))?;
                params.push(MirParam {
                    name: var.name(db),
                    ty,
                    kind: MirParamKind::Input,
                });
            }
            VariableKind::Output => {
                let ty = lower_type(db, var.spec(db).infer(db))?;
                match ty {
                    // No field of the result: a call passes the STRING it is
                    // bound to, which the wrapper cuts the text to.
                    MirType::String { .. } => params.push(MirParam {
                        name: var.name(db),
                        ty: MirType::Pointer(Box::new(ty)),
                        kind: MirParamKind::Output,
                    }),
                    ty => out_results.push((var.name(db), ty)),
                }
            }
            // No parameter of the import: a call passes it to the wrapper
            // that tells the host's next block where to go. An `ARRAY[*]`
            // is its elements' type alone: each call says its bounds.
            VariableKind::InOut => {
                let ty = match var
                    .conformand(db)
                    .and_then(|conformand| conformand.of_type(db))
                {
                    Some(of) => {
                        let element = super::lower_type::lower_spec(db, of)?;
                        MirType::Array(crate::types::MirArrayType {
                            element_size: element.size_bytes(),
                            align: element.alignment(),
                            element_type: Box::new(element),
                            dimensions: Vec::new(),
                            total_elements: 0,
                            size: 0,
                        })
                    }
                    None => lower_type(db, var.spec(db).infer(db))?,
                };
                params.push(MirParam {
                    name: var.name(db),
                    ty: MirType::Pointer(Box::new(ty)),
                    kind: MirParamKind::InOut,
                });
            }
            _ => {}
        }
    }

    let return_type = func
        .return_type(db)
        .map(|spec| super::lower_type::lower_spec(db, *spec))
        .transpose()?;

    Ok(MirExternFunction {
        name: super::naming::function_symbol(db, func),
        index,
        module: extern_decl.module.clone(),
        import_name: extern_decl.name.clone(),
        params,
        out_results,
        return_type,
        linkage: crate::function::MirLinkage::Internal,
        asynchronous: false,
        ends: extern_decl.names_a_package()
            && hir::hir_def::pous::pragma::builtin_name(&extern_decl.name).is_some_and(
                |(builtin, _)| hir::hir_def::pous::pragma::builtin_makes_ends(builtin),
            ),
    })
}

/// Collect the distinct source-file URLs referenced by `DebugTrap`
/// locations, in first-encounter order.
fn collect_source_files(
    stmts: &[crate::stmt::MirStmt],
    seen: &mut FxHashSet<CompactString>,
    source_files: &mut Vec<String>,
) {
    use crate::stmt::MirStmt;
    for stmt in stmts {
        match stmt {
            MirStmt::DebugTrap { location, .. } => {
                if seen.insert(location.file_url.clone()) {
                    source_files.push(location.file_url.to_string());
                }
            }
            MirStmt::If {
                then_body,
                else_ifs,
                else_body,
                ..
            } => {
                collect_source_files(then_body, seen, source_files);
                for (_, body) in else_ifs {
                    collect_source_files(body, seen, source_files);
                }
                if let Some(else_body) = else_body {
                    collect_source_files(else_body, seen, source_files);
                }
            }
            MirStmt::While { body, .. } | MirStmt::Repeat { body, .. } => {
                collect_source_files(body, seen, source_files);
            }
            MirStmt::For { body, .. } => collect_source_files(body, seen, source_files),
            MirStmt::Try {
                body,
                catch,
                finally,
            } => {
                collect_source_files(body, seen, source_files);
                if let Some(catch) = catch {
                    collect_source_files(&catch.body, seen, source_files);
                }
                if let Some(finally) = finally {
                    collect_source_files(finally, seen, source_files);
                }
            }
            MirStmt::Case {
                arms, else_body, ..
            } => {
                for arm in arms {
                    collect_source_files(&arm.body, seen, source_files);
                }
                if let Some(else_body) = else_body {
                    collect_source_files(else_body, seen, source_files);
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// VAR_GLOBAL lowering
// ---------------------------------------------------------------------------

pub(crate) type GlobalTable<'db> =
    FxHashMap<hir::hir_def::interned::identifier::Ident, (u32, crate::types::MirType)>;

/// The address whose cell holds `address`, and where in it: the cell of
/// the wider address it is part of or of the group it shares bytes with,
/// and its byte offset there, or itself at 0. Only an address of a byte or
/// more is given to a variable located by VAR_CONFIG (E1424), so the offset
/// is whole bytes.
fn config_cell(
    db: &dyn WorkspaceDataBase,
    address: &hir::hir_def::pous::variable::LocatedAddress,
) -> (hir::hir_def::pous::variable::LocatedAddress, u32) {
    let (cell, bit) = hir::hir_ty::index_graphs::located_place(db, address);
    (cell, (bit / 8) as u32)
}

/// Where a variable a VAR_CONFIG path names sits in memory: its PROGRAM
/// instance's address plus each member's offset along the path. For a
/// variable VAR_CONFIG locates, that is its pointer slot. `None` for an
/// instance nothing schedules (E1412 has it).
fn config_member<'db>(
    db: &'db dyn WorkspaceDataBase,
    instance: hir::hir_def::interned::identifier::Ident,
    members: &[hir::hir_def::pous::variable::VariableDecl<'db>],
    elements: &[hir::hir_def::expressions::spec::StructElement<'db>],
    schedule: &Option<crate::schedule::MirSchedule>,
    program_infos: &FxHashMap<
        hir::hir_def::interned::identifier::Ident,
        crate::schedule::ProgramInfo<'db>,
    >,
) -> Option<u32> {
    let inst = schedule
        .as_ref()?
        .tasks
        .iter()
        .flat_map(|t| t.programs.iter())
        .find(|p| p.inst_name(db) == instance)?;
    let mut fields = &program_infos.get(&inst.prog_name(db))?.struct_type.fields;
    let mut address = inst.instance_addr;
    let (last, walked) = members.split_last()?;
    for member in walked {
        let field = fields.iter().find(|f| f.name(db) == member.name(db))?;
        address += field.offset;
        let MirType::Struct(inner) = &field.ty else {
            return None;
        };
        fields = &inner.fields;
    }
    let mut field = fields.iter().find(|f| f.name(db) == last.name(db))?;
    address += field.offset;
    for element in elements {
        let MirType::Struct(inner) = &field.ty else {
            return None;
        };
        field = inner
            .fields
            .iter()
            .find(|f| f.name(db) == element.name(db))?;
        address += field.offset;
    }
    Some(address)
}

/// The bytes of every CONSTANT among the variables, sorted and joined: each
/// configuration `VAR_GLOBAL CONSTANT`, and each CONSTANT member of the
/// instances in the globals and in the program instances, in every element
/// of an array of them.
fn constant_ranges<'db>(
    db: &'db dyn WorkspaceDataBase,
    config: &[hir::hir_def::config::ConfigDecl<'db>],
    global_table: &GlobalTable<'db>,
    module: &MirModule,
    program_infos: &FxHashMap<
        hir::hir_def::interned::identifier::Ident,
        crate::schedule::ProgramInfo<'db>,
    >,
) -> Vec<(u32, u32)> {
    let mut ranges = Vec::new();
    for v in config.iter().flat_map(|c| c.variables(db)) {
        let Some((addr, ty)) = global_table.get(&v.name(db)) else {
            continue;
        };
        match v.qualifier(db).contains(hir::Qualifier::CONSTANT) {
            true => ranges.push((*addr, addr + ty.size_bytes())),
            false => constant_members(ty, *addr, &mut ranges),
        }
    }
    for inst in module
        .schedule
        .iter()
        .flat_map(|s| s.tasks.iter())
        .flat_map(|t| t.programs.iter())
    {
        if let Some(info) = program_infos.get(&inst.prog_name(db)) {
            let ty = MirType::Struct(info.struct_type.clone());
            constant_members(&ty, inst.instance_addr, &mut ranges);
        }
    }
    joined(ranges)
}

/// `ranges`, `[start, end)` each, sorted, with those that overlap or touch
/// joined and the empty ones left out.
fn joined(mut ranges: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    ranges.sort_unstable();
    let mut joined: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match joined.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ if start < end => joined.push((start, end)),
            _ => {}
        }
    }
    joined
}

/// The bytes of each CONSTANT member under `ty` at `base`, an instance's or
/// an instance's inside it, in each element of an array of them.
fn constant_members(ty: &MirType, base: u32, out: &mut Vec<(u32, u32)>) {
    match ty {
        MirType::Struct(s) => {
            for f in &s.fields {
                let at = base + f.offset;
                if f.constant {
                    out.push((at, at + f.ty.size_bytes()));
                } else if !f.by_ref {
                    constant_members(&f.ty, at, out);
                }
            }
        }
        MirType::Array(a) => {
            let mut first = Vec::new();
            constant_members(&a.element_type, base, &mut first);
            for k in 0..a.total_elements {
                let shift = k * a.element_size;
                out.extend(first.iter().map(|(s, e)| (s + shift, e + shift)));
            }
        }
        _ => {}
    }
}

/// What a new instance of the component takes over ([`MirModule::move_map`]):
/// each VAR_GLOBAL, each PROGRAM's located VAR and each program instance, but
/// what is `{transient}` and the constants, walked down to what each
/// instance keeps of its own; and the word of each call a move would cut.
fn move_map<'db>(
    db: &'db dyn WorkspaceDataBase,
    config: &[hir::hir_def::config::ConfigDecl<'db>],
    all_programs: &[(&hir::hir_def::program::ProgramDecl<'db>, Option<String>)],
    global_table: &GlobalTable<'db>,
    module: &MirModule,
    program_infos: &FxHashMap<
        hir::hir_def::interned::identifier::Ident,
        crate::schedule::ProgramInfo<'db>,
    >,
    resources: Vec<debug_format::HandedOver>,
) -> debug_format::MoveMap {
    let mut walk = MoveWalk {
        db,
        kept: Vec::new(),
        in_flight: Vec::new(),
    };
    let statics = config
        .iter()
        .flat_map(|c| c.variables(db).iter().copied())
        .chain(program_located(db, all_programs));
    for v in statics {
        if v.qualifier(db).contains(hir::Qualifier::CONSTANT)
            || hir::hir_ty::transient::is_transient(db, v)
        {
            continue;
        }
        let key = global_key(db, v);
        let Some((addr, ty)) = global_table.get(&key) else {
            continue;
        };
        let path = match v.is_program_located(db) {
            true => key.text(db).to_string(),
            false => v.name_with_case(db).text(db).to_string(),
        };
        walk.value(ty, *addr, addr + ty.size_bytes(), &path);
    }
    for inst in module
        .schedule
        .iter()
        .flat_map(|s| s.tasks.iter())
        .flat_map(|t| t.programs.iter())
    {
        if let Some(info) = program_infos.get(&inst.prog_name(db)) {
            let ty = MirType::Struct(info.struct_type.clone());
            let at = inst.instance_addr;
            walk.value(
                &ty,
                at,
                at + ty.size_bytes(),
                inst.inst_name_with_case.text(db),
            );
        }
    }
    let kept = joined(walk.kept)
        .into_iter()
        .map(|(start, end)| debug_format::KeptRange {
            addr: start,
            size: end - start,
        })
        .collect();
    debug_format::MoveMap::new(kept, walk.in_flight, resources)
}

/// The walk [`move_map`] makes: the ranges, `[start, end)` each, and the
/// words.
struct MoveWalk<'db> {
    db: &'db dyn WorkspaceDataBase,
    kept: Vec<(u32, u32)>,
    in_flight: Vec<debug_format::InFlight>,
}

impl MoveWalk<'_> {
    /// A value a new instance takes over, `ty` at `at`, whose place reaches
    /// `end`, padding included: whole when nothing in it starts over, part by
    /// part otherwise.
    fn value(&mut self, ty: &MirType, at: u32, end: u32, path: &str) {
        if self.whole(ty) {
            self.kept.push((at, end));
            return;
        }
        match ty {
            MirType::Struct(s) => self.parts(s, at, path),
            MirType::Array(a) => {
                for k in 0..a.total_elements {
                    let from = at + k * a.element_size;
                    let element = element_path(path, a, k);
                    self.value(&a.element_type, from, from + a.element_size, &element);
                }
            }
            _ => {}
        }
        // What follows the value up to `end` is its padding.
        self.kept.push((at + ty.size_bytes(), end));
    }

    /// The parts of an instance or a STRUCT at `at`: a variable but what
    /// starts over, an edge input's memory, and the word of an async
    /// import's call. Whatever else the compiler keeps in an instance starts
    /// over, as does a part bound at each call or placed by VAR_CONFIG.
    fn parts(&mut self, s: &crate::types::MirStructType, at: u32, path: &str) {
        let mut fields: Vec<&crate::types::MirStructField> = s.fields.iter().collect();
        fields.sort_by_key(|f| f.offset);
        for (i, f) in fields.iter().enumerate() {
            let from = at + f.offset;
            // What lies up to the next part is this one's padding.
            let end = at + fields.get(i + 1).map_or(s.size, |next| next.offset);
            if super::lower_type::is_async_state(self.db, f) {
                self.in_flight.push(debug_format::InFlight {
                    path: path.to_string(),
                    addr: from + crate::async_call::STATE_HANDLE,
                    size: 4,
                });
            } else if super::lower_type::is_edge_memory(self.db, f) {
                self.kept.push((from, end));
            } else if self.taken_over(f) {
                let path = crate::debug_symbols::join_path(self.db, path, f.name_with_case);
                self.value(&f.ty, from, end, &path);
            }
        }
    }

    /// Is `f` a variable a new instance takes over, in part at least?
    fn taken_over(&self, f: &crate::types::MirStructField) -> bool {
        !(f.is_hidden(self.db) || f.by_ref || f.constant || f.transient)
    }

    /// Does a new instance take all of `ty` over?
    fn whole(&self, ty: &MirType) -> bool {
        match ty {
            MirType::Struct(s) => s.fields.iter().all(|f| {
                (super::lower_type::is_edge_memory(self.db, f) || self.taken_over(f))
                    && self.whole(&f.ty)
            }),
            MirType::Array(a) => self.whole(&a.element_type),
            _ => true,
        }
    }
}

/// The cells of each TYPE marked `{transient}` among the variables kept
/// between scans ([`MirModule::handle_cells`]): each VAR_GLOBAL, each
/// PROGRAM's located VAR, each program instance and each test block's,
/// walked down to every member that holds a handle, what a move starts over
/// included: a handle given up is stale wherever it is kept. `moving` keeps
/// to the cells a move hands over: the move map's roots, and nothing in a
/// variable declared `{transient}`, which starts over.
fn handle_cells<'db>(
    db: &'db dyn WorkspaceDataBase,
    config: &[hir::hir_def::config::ConfigDecl<'db>],
    all_programs: &[(&hir::hir_def::program::ProgramDecl<'db>, Option<String>)],
    global_table: &GlobalTable<'db>,
    module: &MirModule,
    program_infos: &FxHashMap<
        hir::hir_def::interned::identifier::Ident,
        crate::schedule::ProgramInfo<'db>,
    >,
    moving: bool,
) -> Vec<crate::HandleCells> {
    let mut found = Cells::new();
    let statics = config
        .iter()
        .flat_map(|c| c.variables(db).iter().copied())
        .chain(program_located(db, all_programs));
    for v in statics {
        if v.qualifier(db).contains(hir::Qualifier::CONSTANT)
            || (moving && v.qualifier(db).contains(hir::Qualifier::TRANSIENT))
        {
            continue;
        }
        let Some((addr, ty)) = global_table.get(&global_key(db, v)) else {
            continue;
        };
        let handle = hir::hir_ty::transient::handle_type_name(db, v.spec(db).infer(db))
            .map(compact_str::CompactString::from);
        cells_in(db, ty, *addr, handle.as_ref(), moving, &mut found);
    }
    for inst in module
        .schedule
        .iter()
        .flat_map(|s| s.tasks.iter())
        .flat_map(|t| t.programs.iter())
    {
        if let Some(info) = program_infos.get(&inst.prog_name(db)) {
            let ty = MirType::Struct(info.struct_type.clone());
            cells_in(db, &ty, inst.instance_addr, None, moving, &mut found);
        }
    }
    // A test block's instance, which its test keeps from one call to the
    // next, and no move takes over.
    for local in module.functions.iter().flat_map(|f| f.locals.iter()) {
        if !moving
            && local.var_storage == crate::function::MirVariableStorage::Static
            && let crate::function::MirStorage::Memory { address, .. } = local.storage
        {
            cells_in(db, &local.ty, address, None, moving, &mut found);
        }
    }
    found
        .into_iter()
        .map(|(ty, (elementary, mut runs))| {
            runs.sort_by_key(|run| run.addr);
            crate::HandleCells {
                ty,
                elementary,
                runs,
            }
        })
        .collect()
}

/// The cells [`handle_cells`] gathers, by TYPE.
type Cells = std::collections::BTreeMap<
    compact_str::CompactString,
    (crate::types::MirElementary, Vec<crate::CellRun>),
>;

/// The handles a value of `ty` at `at` holds: all of it, of `handle`'s TYPE,
/// when it names one, an array's elements, an array of rows of them
/// included; otherwise its parts', an instance's or a STRUCT's, in each
/// element of an array of them. A part bound at each call, the compiler's
/// own and a constant hold none the program gave up; `moving` leaves out a
/// part declared `{transient}` as well ([`handle_cells`]).
fn cells_in(
    db: &dyn WorkspaceDataBase,
    ty: &MirType,
    at: u32,
    handle: Option<&compact_str::CompactString>,
    moving: bool,
    found: &mut Cells,
) {
    match ty {
        MirType::Array(a) => {
            // The element's cells, from its start, then one run across the
            // elements for each cell alone, or one run each for a run.
            let mut inner = Cells::new();
            cells_in(db, &a.element_type, 0, handle, moving, &mut inner);
            for (name, (elementary, runs)) in inner {
                let entry = found.entry(name).or_insert((elementary, Vec::new()));
                for run in runs {
                    if run.count == 1 {
                        entry.1.push(crate::CellRun {
                            addr: at + run.addr,
                            count: a.total_elements,
                            stride: a.element_size,
                        });
                    } else {
                        entry
                            .1
                            .extend((0..a.total_elements).map(|k| crate::CellRun {
                                addr: at + k * a.element_size + run.addr,
                                ..run
                            }));
                    }
                }
            }
        }
        MirType::Struct(s) if handle.is_none() => {
            for f in &s.fields {
                if f.is_hidden(db) || f.by_ref || f.constant || (moving && f.marked) {
                    continue;
                }
                cells_in(db, &f.ty, at + f.offset, f.handle.as_ref(), moving, found);
            }
        }
        _ => {
            if let (Some(name), Some(elementary)) = (handle, scalar_base(ty)) {
                found
                    .entry(name.clone())
                    .or_insert((elementary, Vec::new()))
                    .1
                    .push(crate::CellRun {
                        addr: at,
                        count: 1,
                        stride: ty.size_bytes(),
                    });
            }
        }
    }
}

/// The elementary type a scalar is stored as: its own, a subrange's base,
/// an enum's storage.
pub(crate) fn scalar_base(ty: &MirType) -> Option<crate::types::MirElementary> {
    match ty {
        MirType::Elementary(e) => Some(*e),
        MirType::Subrange(s) => Some(s.base),
        MirType::Enum(e) => Some(e.storage),
        _ => None,
    }
}

/// The functions the component hands each resource's handles over with
/// ([`debug_format::HandedOver`]), in `<project>-hand-over`, an interface
/// the project's own `{export}` FUNCTIONs are never in: `hand-over-` and
/// `take-back-`, then its interface's name and its own as WIT names them,
/// `hand-over-types-tcp-socket`. Of two that would be one to a host, the
/// later takes a number on its last word, `types-socket2`.
fn hand_over_functions(
    db: &dyn WorkspaceDataBase,
    mut resources: Vec<debug_format::HandedOver>,
) -> Vec<debug_format::HandedOver> {
    let interface = format!("{}-hand-over", hir::hir_ty::exports::export_interface(db));
    let mut keys = rustc_hash::FxHashSet::default();
    for handed in &mut resources {
        let (path, resource) = handed
            .resource
            .split_once('#')
            .unwrap_or((handed.resource.as_str(), ""));
        let of = path.rsplit('/').next().unwrap_or(path);
        let of = of.split('@').next().unwrap_or(of);
        let stem = format!("{of}-{resource}");
        let mut name = stem.clone();
        let mut number = 1;
        while !keys.insert(hir::hir_ty::exports::wit_key(&name)) {
            number += 1;
            name = format!("{stem}{number}");
        }
        handed.interface = interface.clone();
        handed.hand_over = format!("hand-over-{name}");
        handed.take_back = format!("take-back-{name}");
    }
    resources
}

/// The path of the `k`-th element of the array `a` at `path`, by the indices
/// it is declared with: `log[1, 0]`, the last index the fastest.
fn element_path(path: &str, a: &crate::types::MirArrayType, k: u32) -> String {
    let mut rest = i64::from(k);
    let mut indices = Vec::with_capacity(a.dimensions.len());
    for (low, high) in a.dimensions.iter().rev() {
        let size = high - low + 1;
        indices.push(low + rest % size);
        rest /= size;
    }
    let indices: Vec<String> = indices.iter().rev().map(i64::to_string).collect();
    format!("{path}[{}]", indices.join(", "))
}

/// The name a static cell is known by in the global table, the located map
/// and the debug symbols: a VAR_GLOBAL's own name, `P.x` for a PROGRAM
/// `P`'s located VAR `x`, which two programs or a VAR_GLOBAL may otherwise
/// share, and `.Ns.C` for a namespace's constant `C`. A VAR_EXTERNAL is the
/// VAR_GLOBAL it names, however it spells it.
pub(crate) fn global_key<'db>(
    db: &'db dyn WorkspaceDataBase,
    var: hir::hir_def::pous::variable::VariableDecl<'db>,
) -> hir::hir_def::interned::identifier::Ident {
    use hir::HirNodeInfo;
    use hir::hir_def::scope::ScopeKind;
    if var.is_external(db)
        && let Some(global) = hir::hir_ty::index_graphs::external_var_lookup(db, var.name(db))
    {
        return global_key(db, global);
    }
    // A namespace's constant: its absolute path after a dot, which no
    // configuration global's name and no PROGRAM's located VAR (`P.x`) is.
    if var.is_namespace_constant(db) {
        let scope = var.get_scope_id(db);
        let path = match hir::hir_ty::resolver::name::enclosing_namespace(db, scope) {
            Some(namespace) => namespace.absolute_path_with_case(db).to_string(db),
            None => hir::hir_ty::library::library_root(db, scope.file(db))
                .map(|root| root.spelling.text(db).to_string())
                .unwrap_or_default(),
        };
        let name = var.name_with_case(db).text(db);
        return hir::hir_def::interned::identifier::Ident::new(
            db,
            compact_str::CompactString::from(match path.is_empty() {
                true => format!(".{name}"),
                false => format!(".{path}.{name}"),
            }),
        );
    }
    if var.is_program_located(db)
        && let ScopeKind::Program(program) =
            hir::hir_def::semantic_index::get_scope(db, var.get_scope_id(db)).kind
    {
        return hir::hir_def::interned::identifier::Ident::new(
            db,
            compact_str::CompactString::from(format!(
                "{}.{}",
                program.name_with_case(db).text(db),
                var.name_with_case(db).text(db)
            )),
        );
    }
    var.name(db)
}

/// The located VARs of the programs being lowered: static cells like the
/// located VAR_GLOBALs, whatever instances of the programs exist.
fn program_located<'a, 'db>(
    db: &'db dyn WorkspaceDataBase,
    programs: &'a [(&'a hir::hir_def::program::ProgramDecl<'db>, Option<String>)],
) -> impl Iterator<Item = hir::hir_def::pous::variable::VariableDecl<'db>> + 'a
where
    'db: 'a,
{
    programs.iter().flat_map(move |(program, _)| {
        program
            .variables(db)
            .iter()
            .copied()
            .filter(move |v| v.is_program_located(db))
    })
}

/// Allocate a slot for every configuration VAR_GLOBAL and build the
/// symbol table; RETAIN globals go in the band, located (`AT %…`) ones in
/// the I/O band their area names.
fn build_global_table<'db>(
    db: &'db dyn WorkspaceDataBase,
    config: &[hir::hir_def::config::ConfigDecl<'db>],
    programs: &[(&hir::hir_def::program::ProgramDecl<'db>, Option<String>)],
    memory_layout: &mut MirMemoryLayout,
) -> Result<(GlobalTable<'db>, Vec<Sharing>), LowerTypeError> {
    let mut table = GlobalTable::default();
    let mut sharing = Vec::new();
    // One table across every fragment; a name declared twice is E0101.
    for config in config {
        // Application scope: a RESOURCE declares no variables of its own.
        for v in config.variables(db) {
            add_global(db, v, v.name(db), memory_layout, &mut table, &mut sharing)?;
        }
    }
    for v in program_located(db, programs) {
        add_global(
            db,
            &v,
            global_key(db, v),
            memory_layout,
            &mut table,
            &mut sharing,
        )?;
    }
    Ok((table, sharing))
}

/// A located address that shares bytes with others of its area none of
/// which holds them all, and does not lead them: it has no cell of its own,
/// but is bytes of its leader's, under its own name and type.
pub(crate) struct Sharing {
    name: hir::hir_def::interned::identifier::Ident,
    ty: MirType,
    located: hir::hir_def::pous::variable::LocatedAddress,
}

/// A [`Sharing`] address given its place: `offset` bytes into the cell the
/// global `cell` names.
pub(crate) struct Alias {
    name: hir::hir_def::interned::identifier::Ident,
    located: hir::hir_def::pous::variable::LocatedAddress,
    cell: hir::hir_def::interned::identifier::Ident,
    offset: u32,
}

fn add_global<'db>(
    db: &'db dyn WorkspaceDataBase,
    v: &hir::hir_def::pous::variable::VariableDecl<'db>,
    key: hir::hir_def::interned::identifier::Ident,
    memory_layout: &mut MirMemoryLayout,
    table: &mut GlobalTable<'db>,
    sharing: &mut Vec<Sharing>,
) -> Result<(), LowerTypeError> {
    // Located inside a wider address the workspace mentions, a global is no
    // cell of its own: it is that address's bits, and every access to it is
    // lowered as bits of the owner (`ExprLowerCtx::view`).
    let address = v
        .location(db)
        .and_then(|dv| hir::hir_def::pous::variable::LocatedAddress::of(db, dv));
    if let Some(address) = &address
        && hir::hir_ty::index_graphs::located_view(db, address).is_some()
    {
        return Ok(());
    }
    let ty = super::lower_type::lower_spec(db, v.spec(db))?;
    // Nor is one that shares bytes with addresses none of which holds them
    // all, unless it leads them: it is bytes of the leader's cell, which
    // holds them all, and is placed there once that cell is
    // (`synthesize_bare_addresses`).
    let cell = address
        .as_ref()
        .and_then(|address| hir::hir_ty::index_graphs::located_cell(db, address));
    if let (Some(address), Some(cell)) = (&address, cell)
        && cell.leader != *address
    {
        sharing.push(Sharing {
            name: key,
            ty,
            located: address.clone(),
        });
        return Ok(());
    }
    let size = ty.size_bytes().max(cell.map_or(0, |cell| cell.bytes));
    let align = ty.alignment();
    let addr = memory_layout.allocate(key, size, align, crate::memory::MirAllocKind::Variable);
    // A located global lives in its area's band instead of the globals band:
    // the host copies a whole direction at once, and a variable that is not
    // in that range would not travel with it. A leader's cell persists as
    // the declarations of its group say.
    match located_entry(db, v, key, addr, size, align) {
        Some(mut entry) => {
            entry.retain |= cell.is_some_and(|cell| cell.retain);
            memory_layout.record_located(entry)
        }
        None => {
            // RETAIN globals are flagged so the globals band overlaps the
            // retain band on them, and so is one whose type keeps something
            // of its own: the retain map says which part. A constant is
            // never flagged: it takes the value of the build.
            let q = v.qualifier(db);
            let retain = !q.contains(hir::Qualifier::CONSTANT)
                && (q.contains(hir::Qualifier::RETAIN)
                    || crate::schedule::type_has_retain(
                        db,
                        v.spec(db).infer(db),
                        &mut rustc_hash::FxHashSet::default(),
                    ));
            memory_layout.record_global(key, addr, size, align, retain);
        }
    }
    table.insert(key, (addr, ty));
    Ok(())
}

/// The band entry for a located VAR_GLOBAL, or `None` when the address names
/// no band — an unknown area letter, a missing or unknown width letter, or
/// the incomplete `%I*`, each of which `rk check` refuses (E1417) before
/// lowering ever runs. MIR only has to not invent a band for them.
fn located_entry<'db>(
    db: &'db dyn WorkspaceDataBase,
    v: &hir::hir_def::pous::variable::VariableDecl<'db>,
    name: hir::hir_def::interned::identifier::Ident,
    address: u32,
    size: u32,
    align: u32,
) -> Option<crate::memory::LocatedEntry> {
    let located = hir::hir_def::pous::variable::LocatedAddress::of(db, v.location(db)?)?;
    Some(crate::memory::LocatedEntry {
        name,
        // Upper-cased, as the address is known by everywhere else: `%qw4` is
        // the cell a bare `%QW4` names, and a host binds it as that.
        address_text: located.text.to_string(),
        located,
        // Only `%M` reaches here with it set: E1420 refuses RETAIN on an
        // input or output image.
        retain: v.qualifier(db).contains(hir::Qualifier::RETAIN),
        address,
        size,
        align,
    })
}

/// The located map the module carries: every located variable at its FINAL
/// address, paired with the address a host binds a channel to, with where
/// it sits in its area and how large each area is. A component's host has
/// no band export to read: the offsets are how it finds a cell in the lists
/// `run-task` takes and returns.
fn build_located_map<'db>(
    db: &'db dyn WorkspaceDataBase,
    bands: &crate::memory::MemoryBands,
    globals: &GlobalTable<'db>,
    aliases: &[Alias],
    config_locations: &[&hir::hir_ty::config::ConfigLocation<'db>],
) -> debug_format::LocatedMap {
    use debug_format::LocatedArea;
    use hir::hir_def::pous::variable::LocationArea;
    let located = &bands.located;
    let area = |a: LocationArea| match a {
        LocationArea::Input => LocatedArea::Input,
        LocationArea::Output => LocatedArea::Output,
        LocationArea::Marker => LocatedArea::Marker,
    };
    // Each area's band: its start, and how large it is.
    let band = |a: LocatedArea| match a {
        LocatedArea::Input => (bands.input_base, bands.input_size),
        LocatedArea::Output => (bands.output_base, bands.output_size),
        LocatedArea::Marker => (bands.marker_base, bands.marker_size),
    };
    // Where a cell is in its area: its place in the list a component's host
    // exchanges with `run-task`.
    let offset = |a: LocatedArea, addr: u32| addr.checked_sub(band(a).0);
    // An address no declaration names but VAR_CONFIG gives a variable is
    // typed as that variable is declared, not by its width.
    let configured_type = |address: &hir::hir_def::pous::variable::LocatedAddress| {
        config_locations
            .iter()
            .find(|loc| loc.address == *address)
            .and_then(|loc| loc.members.last())
            .and_then(|var| super::lower_type::lower_spec(db, var.spec(db)).ok())
            .and_then(|ty| crate::debug_symbols::scalar_sym_ty(&ty))
    };
    // What a cell's entry says of it, whose own bytes are `size` from `addr`.
    let entry = |name: hir::hir_def::interned::identifier::Ident,
                 located: &hir::hir_def::pous::variable::LocatedAddress,
                 addr: u32,
                 size: u32| debug_format::LocatedVar {
        address: located.text.to_string(),
        name: name.text(db).to_string(),
        area: area(located.area),
        path: located.levels.clone(),
        width: u16::from(located.width),
        addr,
        size,
        ty: hir::hir_ty::index_graphs::located_declaration(db, located)
            .is_none()
            .then(|| configured_type(located))
            .flatten()
            .or_else(|| {
                globals
                    .get(&name)
                    .and_then(|(_, ty)| crate::debug_symbols::scalar_sym_ty(ty))
            }),
        part_of: None,
        offset: offset(area(located.area), addr),
    };
    let mut entries: Vec<debug_format::LocatedVar> = located
        .iter()
        .map(|e| {
            // The cell of a group that shares bytes holds them all; its
            // leader's entry is its own value, as each other address of the
            // group has an entry of its own.
            let size = match hir::hir_ty::index_graphs::located_cell(db, &e.located) {
                Some(_) => globals
                    .get(&e.name)
                    .map_or(e.size, |(_, ty)| ty.size_bytes()),
                None => e.size,
            };
            entry(e.name, &e.located, e.address, size)
        })
        .collect();
    // An address that shares its leader's cell is its own bytes there, under
    // the name it was declared with or else as its address: one entry each,
    // the declared name first.
    for alias in aliases {
        if entries
            .iter()
            .any(|e| e.address == alias.located.text.as_str())
        {
            continue;
        }
        let Some((addr, ty)) = globals.get(&alias.name) else {
            continue;
        };
        entries.push(entry(alias.name, &alias.located, *addr, ty.size_bytes()));
    }

    // The parts: addresses stored inside a wider one, with no cell of their
    // own. Each is listed at its owner's cell with the bits it is, so a host
    // finds every address the program names, part or not, the same way; an
    // address VAR_CONFIG gives an instance variable included.
    let mut parts: Vec<debug_format::LocatedVar> = Vec::new();
    {
        let mentioned = hir::hir_ty::index_graphs::located_by_file(db).flat_map(|m| m.keys());
        for address in mentioned.chain(config_locations.iter().map(|loc| &loc.address)) {
            if parts.iter().any(|p| p.address == address.text.as_str()) {
                continue;
            }
            let Some(view) = hir::hir_ty::index_graphs::located_view(db, address) else {
                continue;
            };
            let Some(owner) = entries
                .iter()
                .find(|cell| cell.address == view.owner.text.as_str())
            else {
                continue;
            };
            // Under the name it was declared with, if it was; the address
            // stands in for a bare one, as it does for a bare cell.
            let declared = hir::hir_ty::index_graphs::located_declaration(db, address);
            let (name, ty) = match declared {
                Some(v) => (
                    global_key(db, v).text(db).to_string(),
                    super::lower_type::lower_spec(db, v.spec(db))
                        .ok()
                        .and_then(|ty| crate::debug_symbols::scalar_sym_ty(&ty)),
                ),
                None => (
                    address.text.to_string(),
                    configured_type(address).or(Some(crate::debug_symbols::sym_type_of(
                        crate::located::width_elementary(address.width),
                    ))),
                ),
            };
            parts.push(debug_format::LocatedVar {
                address: address.text.to_string(),
                name,
                area: area(address.area),
                path: address.levels.clone(),
                width: u16::from(address.width),
                addr: owner.addr,
                size: owner.size,
                ty,
                part_of: Some(debug_format::LocatedPart {
                    owner: owner.address.clone(),
                    shift: view.shift as u16,
                }),
                offset: owner.offset,
            });
        }
    }
    entries.append(&mut parts);
    let areas = [LocatedArea::Input, LocatedArea::Output, LocatedArea::Marker]
        .into_iter()
        .filter(|a| entries.iter().any(|e| e.area == *a))
        .map(|a| debug_format::AreaSize {
            area: a,
            size: band(a).1,
        })
        .collect();
    debug_format::LocatedMap::new(entries, areas)
}

/// Fill in the address and type of each global a body referenced by
/// name, now that the layout is final.
fn resolve_global_places<'db>(
    db: &'db dyn WorkspaceDataBase,
    func: &mut crate::function::MirFunction,
    globals: &GlobalTable<'db>,
) -> Result<(), LowerTypeError> {
    let mut missing = Vec::new();
    for stmt in &mut func.body {
        rewrite_globals_stmt(stmt, globals, &mut missing);
    }
    match missing.first() {
        Some((name, _)) => Err(LowerTypeError::UnsupportedType(format!(
            "no storage was allocated for global '{}'",
            name.text(db)
        ))),
        None => Ok(()),
    }
}

/// Give every address a body wrote BARE (`%IW4`) a cell of its own.
///
/// Such an address declares nothing, so there is no VariableDecl to allocate
/// against — lowering emits it as a global named by the address itself, and
/// this is where that name gets storage. Two mentions of the same address, in
/// any two bodies, are one cell; a VAR_GLOBAL declared `AT` the same address
/// is that same cell too, rather than a second one the host would have to
/// bind twice.
///
/// It runs before the bands are carved, and it reuses the global rewriter to
/// find the names rather than walking the bodies a second way: a name the
/// table does not hold comes back as missing, and one of the addresses the
/// workspace's files mention is the only kind of missing name that is not an
/// error. Each is taken as HIR decoded it, never read again from its text.
///
/// An address that shares bytes with others of its area, and does not lead
/// them, bare or declared (`sharing`), is no cell either: it is bytes of its
/// leader's, which gets a cell here when nothing else gave it one. Each is
/// returned with its place, which the relocation of the bands moves with
/// the leader's cell.
fn synthesize_bare_addresses<'db>(
    db: &'db dyn WorkspaceDataBase,
    functions: &mut [crate::function::MirFunction],
    config_cells: &[hir::hir_def::pous::variable::LocatedAddress],
    mut sharing: Vec<Sharing>,
    memory_layout: &mut MirMemoryLayout,
    table: &mut GlobalTable<'db>,
) -> Result<Vec<Alias>, LowerTypeError> {
    use hir::hir_def::pous::variable::LocatedAddress;
    // Every address the workspace's files mention, by the text a bare one is
    // lowered under.
    let mentioned: FxHashMap<&str, &LocatedAddress> =
        hir::hir_ty::index_graphs::located_by_file(db)
            .flat_map(|m| m.keys())
            .map(|a| (a.text.as_str(), a))
            .collect();
    // Keyed by the address text so the allocation order is the addresses'
    // own and not the order the bodies happen to mention them in.
    let mut wanted: std::collections::BTreeMap<
        String,
        (
            hir::hir_def::interned::identifier::Ident,
            crate::types::MirType,
            LocatedAddress,
        ),
    > = std::collections::BTreeMap::new();
    for func in functions.iter_mut() {
        let mut missing = Vec::new();
        for stmt in &mut func.body {
            rewrite_globals_stmt(stmt, table, &mut missing);
        }
        for (name, ty) in missing {
            if let Some(address) = mentioned.get(name.text(db).as_str()) {
                wanted
                    .entry(address.text.to_string())
                    .or_insert((name, ty, (*address).clone()));
            }
            // Anything else is a global that really is missing; the pass that
            // runs once the layout is final reports it.
        }
    }
    for address in config_cells {
        let name = hir::hir_def::interned::identifier::Ident::new(db, address.text.clone());
        if table.contains_key(&name) {
            continue;
        }
        wanted.entry(address.text.to_string()).or_insert((
            name,
            MirType::Elementary(crate::located::width_elementary(address.width)),
            address.clone(),
        ));
    }
    // A bare address that shares its leader's cell is placed with the
    // declared ones, and every leader of one has a cell, declared or bare.
    wanted.retain(|_, (name, ty, located)| {
        let leads = hir::hir_ty::index_graphs::located_cell(db, located)
            .is_none_or(|cell| cell.leader == *located);
        if !leads {
            sharing.push(Sharing {
                name: *name,
                ty: ty.clone(),
                located: located.clone(),
            });
        }
        leads
    });
    for shared in &sharing {
        let Some(cell) = hir::hir_ty::index_graphs::located_cell(db, &shared.located) else {
            continue;
        };
        let leader = &cell.leader;
        if memory_layout
            .located_allocations
            .iter()
            .any(|e| e.located == *leader)
        {
            continue;
        }
        wanted.entry(leader.text.to_string()).or_insert((
            hir::hir_def::interned::identifier::Ident::new(db, leader.text.clone()),
            MirType::Elementary(crate::located::width_elementary(leader.width)),
            leader.clone(),
        ));
    }

    for (text, (name, ty, located)) in wanted {
        // A declaration already bound this address, so the bare mention is
        // the same storage under a second name.
        if let Some(declared) = memory_layout
            .located_allocations
            .iter()
            .find(|e| e.located == located)
            && let Some((address, declared_ty)) = table.get(&declared.name).cloned()
        {
            table.insert(name, (address, declared_ty));
            continue;
        }
        // The leader of a group that shares bytes holds them all, and
        // persists as the group's declarations say.
        let cell = hir::hir_ty::index_graphs::located_cell(db, &located);
        let size = ty.size_bytes().max(cell.map_or(0, |cell| cell.bytes));
        let align = ty.alignment();
        let address =
            memory_layout.allocate(name, size, align, crate::memory::MirAllocKind::Variable);
        memory_layout.record_located(crate::memory::LocatedEntry {
            name,
            address_text: text,
            located,
            // A bare address has no declaration, so nothing can have asked
            // for it to persist, unless it leads a group a declaration did.
            retain: cell.is_some_and(|cell| cell.retain),
            address,
            size,
            align,
        });
        table.insert(name, (address, ty));
    }

    let mut aliases = Vec::new();
    for Sharing { name, ty, located } in sharing {
        let Some(cell) = hir::hir_ty::index_graphs::located_cell(db, &located) else {
            continue;
        };
        let Some(leader) = memory_layout
            .located_allocations
            .iter()
            .find(|e| e.located == cell.leader)
        else {
            continue;
        };
        table.insert(name, (leader.address + cell.offset, ty));
        aliases.push(Alias {
            name,
            located,
            cell: leader.name,
            offset: cell.offset,
        });
    }
    Ok(aliases)
}

fn rewrite_globals_place(
    place: &mut crate::expr::MirPlace,
    globals: &GlobalTable<'_>,
    missing: &mut Vec<(
        hir::hir_def::interned::identifier::Ident,
        crate::types::MirType,
    )>,
) {
    use crate::expr::MirPlace;
    match place {
        MirPlace::Global {
            name: Some(name),
            address,
            ty,
        } => match globals.get(name) {
            Some((addr, global_ty)) => {
                *address = *addr;
                *ty = global_ty.clone();
            }
            None => missing.push((*name, ty.clone())),
        },
        MirPlace::Local(_) => {}
        MirPlace::Field { base, .. } => {
            rewrite_globals_place(base, globals, missing);
        }
        MirPlace::Deref { base, capacity, .. } => {
            rewrite_globals_place(base, globals, missing);
            if let Some(capacity) = capacity {
                rewrite_globals_place(capacity, globals, missing);
            }
        }
        MirPlace::Index { base, index, .. } => {
            rewrite_globals_place(base, globals, missing);
            rewrite_globals_expr(index, globals, missing);
        }
        MirPlace::ThisField { .. } | MirPlace::Global { name: None, .. } => {}
    }
}

fn rewrite_globals_expr(
    expr: &mut crate::expr::MirExpr,
    globals: &GlobalTable<'_>,
    missing: &mut Vec<(
        hir::hir_def::interned::identifier::Ident,
        crate::types::MirType,
    )>,
) {
    use crate::expr::MirExpr;
    match expr {
        MirExpr::Load(place, _) | MirExpr::AddrOf(place) | MirExpr::StringCapacity(place) => {
            rewrite_globals_place(place, globals, missing);
        }
        MirExpr::CopyIntoScratch { src, .. } | MirExpr::StringSnapshot { src, .. } => {
            // The scratch is always a true local; only the source expression may
            // name a global.
            rewrite_globals_expr(src, globals, missing);
        }
        MirExpr::BinOp { lhs, rhs, .. } => {
            rewrite_globals_expr(lhs, globals, missing);
            rewrite_globals_expr(rhs, globals, missing);
        }
        MirExpr::UnaryOp { expr, .. }
        | MirExpr::Cast { expr, .. }
        | MirExpr::PackElement { index: expr, .. } => {
            rewrite_globals_expr(expr, globals, missing);
        }
        MirExpr::Call(call) => {
            for arg in &mut call.args {
                rewrite_globals_expr(&mut arg.value, globals, missing);
            }
            for bind in &mut call.output_bindings {
                rewrite_globals_place(&mut bind.target, globals, missing);
                rewrite_globals_expr(&mut bind.value, globals, missing);
            }
            for bind in &mut call.extern_results {
                if let Some(dest) = &mut bind.dest {
                    rewrite_globals_place(dest, globals, missing);
                }
            }
        }
        // A shared value is a constant: no place in it.
        MirExpr::Constant(_) | MirExpr::StringLiteral { .. } | MirExpr::Shared(_) => {}
    }
}

fn rewrite_globals_stmt(
    stmt: &mut crate::stmt::MirStmt,
    globals: &GlobalTable<'_>,
    missing: &mut Vec<(
        hir::hir_def::interned::identifier::Ident,
        crate::types::MirType,
    )>,
) {
    use crate::stmt::MirStmt;
    match stmt {
        MirStmt::Assign { target, value } => {
            rewrite_globals_place(target, globals, missing);
            rewrite_globals_expr(value, globals, missing);
        }
        MirStmt::Call(call) => {
            for arg in &mut call.args {
                rewrite_globals_expr(&mut arg.value, globals, missing);
            }
            for binding in &mut call.output_bindings {
                rewrite_globals_place(&mut binding.target, globals, missing);
                rewrite_globals_expr(&mut binding.value, globals, missing);
            }
        }
        MirStmt::FbCall {
            instance,
            input_writes,
            output_reads,
            ..
        } => {
            rewrite_globals_place(instance, globals, missing);
            for (_, value, _) in input_writes {
                rewrite_globals_expr(value, globals, missing);
            }
            for (_, target, _, _) in output_reads {
                rewrite_globals_place(target, globals, missing);
            }
        }
        MirStmt::If {
            condition,
            then_body,
            else_ifs,
            else_body,
        } => {
            rewrite_globals_expr(condition, globals, missing);
            rewrite_globals_body(then_body, globals, missing);
            for (cond, body) in else_ifs {
                rewrite_globals_expr(cond, globals, missing);
                rewrite_globals_body(body, globals, missing);
            }
            if let Some(body) = else_body {
                rewrite_globals_body(body, globals, missing);
            }
        }
        MirStmt::Case {
            selector,
            arms,
            else_body,
        } => {
            rewrite_globals_expr(selector, globals, missing);
            for arm in arms {
                rewrite_globals_body(&mut arm.body, globals, missing);
            }
            if let Some(body) = else_body {
                rewrite_globals_body(body, globals, missing);
            }
        }
        MirStmt::For {
            control,
            start,
            end,
            step,
            body,
            ..
        } => {
            // The counter may be a global too, or bytes of a located cell.
            rewrite_globals_place(control, globals, missing);
            rewrite_globals_expr(start, globals, missing);
            rewrite_globals_expr(end, globals, missing);
            rewrite_globals_expr(step, globals, missing);
            rewrite_globals_body(body, globals, missing);
        }
        MirStmt::While { condition, body } | MirStmt::Repeat { condition, body } => {
            rewrite_globals_expr(condition, globals, missing);
            rewrite_globals_body(body, globals, missing);
        }
        MirStmt::Raise { message } => rewrite_globals_expr(message, globals, missing),
        MirStmt::Try {
            body,
            catch,
            finally,
        } => {
            rewrite_globals_body(body, globals, missing);
            if let Some(catch) = catch {
                if let Some(message) = &mut catch.message {
                    rewrite_globals_place(message, globals, missing);
                }
                rewrite_globals_body(&mut catch.body, globals, missing);
            }
            if let Some(finally) = finally {
                rewrite_globals_body(finally, globals, missing);
            }
        }
        MirStmt::Return
        | MirStmt::Exit
        | MirStmt::Continue
        | MirStmt::MemStore { .. }
        | MirStmt::WasmIntrinsic { .. }
        | MirStmt::DebugTrap { .. } => {}
        MirStmt::Forget { handle, .. } => rewrite_globals_expr(handle, globals, missing),
    }
}

fn rewrite_globals_body(
    body: &mut [crate::stmt::MirStmt],
    globals: &GlobalTable<'_>,
    missing: &mut Vec<(
        hir::hir_def::interned::identifier::Ident,
        crate::types::MirType,
    )>,
) {
    for stmt in body {
        rewrite_globals_stmt(stmt, globals, missing);
    }
}

/// The `Assign { Global{addr}, <const> }` statements that run once at
/// startup: the static cells `statics` names, each by the name the global
/// table holds it under, then program-instance fields.
fn collect_const_inits<'db>(
    db: &'db dyn WorkspaceDataBase,
    config: &[hir::hir_def::config::ConfigDecl<'db>],
    statics: &[(
        hir::hir_def::pous::variable::VariableDecl<'db>,
        hir::hir_def::interned::identifier::Ident,
    )],
    global_table: &GlobalTable<'db>,
    schedule: &Option<crate::schedule::MirSchedule>,
    program_infos: &FxHashMap<
        hir::hir_def::interned::identifier::Ident,
        crate::schedule::ProgramInfo<'db>,
    >,
    string_pool: &std::rc::Rc<std::cell::RefCell<crate::lower::lower_expr::StringPool>>,
) -> Result<Vec<crate::stmt::MirStmt>, LowerTypeError> {
    let mut stmts = Vec::new();

    // Static cells, initialized once whatever instances exist.
    for &(v, key) in statics {
        let Some((addr, ty)) = global_table.get(&key) else {
            continue;
        };
        // TYPE defaults first (an instance's member defaults included, once
        // per element of an array of them); a declaration init overlays by
        // store order.
        super::lower_func::lower_type_default_inits(
            db,
            super::lower_func::InitTarget::Static { base: *addr },
            ty,
            v.spec(db).infer(db),
            string_pool,
            &mut stmts,
        )?;
        if let Some(init) = v.init(db) {
            super::lower_func::lower_resolved_init_into(
                db,
                *addr,
                ty,
                init,
                None,
                &mut stmts,
                string_pool,
            )?;
        }
    }

    // Program instance fields.
    if let Some(sched) = schedule {
        for task in &sched.tasks {
            for inst in &task.programs {
                // Same invariant as the schedule and debug-symbol walks.
                let Some(info) = program_infos.get(&inst.prog_name(db)) else {
                    return Err(LowerTypeError::UnsupportedType(format!(
                        "scheduled instance '{}' names program '{}' with no lowered info",
                        inst.inst_name_with_case.text(db),
                        inst.prog_name_with_case.text(db)
                    )));
                };
                for field in &info.struct_type.fields {
                    // A pointer VAR_CONFIG binds, below; its value goes to
                    // the channel.
                    if field.by_ref {
                        continue;
                    }
                    let Some(var) = info
                        .decl
                        .variables(db)
                        .iter()
                        .find(|v| v.name(db) == field.name(db))
                    else {
                        continue;
                    };
                    let addr = inst.instance_addr + field.offset;
                    // TYPE defaults first, same overlay rule as everywhere.
                    super::lower_func::lower_type_default_inits(
                        db,
                        super::lower_func::InitTarget::Static { base: addr },
                        &field.ty,
                        var.spec(db).infer(db),
                        string_pool,
                        &mut stmts,
                    )?;
                    if let Some(init) = var.init(db) {
                        // A REF() in it names a member of this instance.
                        let owner = super::lower_func::InitOwner {
                            target: super::lower_func::InitTarget::Static {
                                base: inst.instance_addr,
                            },
                            layout: info.struct_type.clone(),
                        };
                        super::lower_func::lower_resolved_init_into(
                            db,
                            addr,
                            &field.ty,
                            init,
                            Some(&owner),
                            &mut stmts,
                            string_pool,
                        )?;
                    }
                }
            }
        }
    }

    // Each variable VAR_CONFIG locates: its instance's pointer slot is given
    // the address of its channel, and its type's default, if it has one
    // (`TYPE Speed : INT := 5`), goes to the channel. The grammar gives the
    // variable no initial value of its own. A declaration at the channel, or
    // at the cell the channel is part of, already gave the cell its initial
    // value, and that one stands.
    for c in config {
        for loc in &hir::hir_ty::config::infer_config_result(db, *c).locations {
            let Some(slot) =
                config_member(db, loc.instance, &loc.members, &[], schedule, program_infos)
            else {
                continue;
            };
            let (owner, offset) = config_cell(db, &loc.address);
            let key = hir::hir_def::interned::identifier::Ident::new(db, owner.text.clone());
            let Some((cell, _)) = global_table.get(&key) else {
                return Err(LowerTypeError::UnsupportedType(format!(
                    "'{}' was given no cell for VAR_CONFIG to point at",
                    owner.text
                )));
            };
            let channel = cell + offset;
            stmts.push(crate::stmt::MirStmt::MemStore {
                offset: slot,
                value: crate::expr::MirConstant::I32(channel as i32),
            });
            let declared = hir::hir_ty::index_graphs::located_declaration(db, &loc.address)
                .or_else(|| hir::hir_ty::index_graphs::located_declaration(db, &owner));
            if let Some(var) = loc.members.last()
                && declared.is_none()
            {
                let ty = super::lower_type::lower_spec(db, var.spec(db))?;
                super::lower_func::lower_type_default_inits(
                    db,
                    super::lower_func::InitTarget::Static { base: channel },
                    &ty,
                    var.spec(db).infer(db),
                    string_pool,
                    &mut stmts,
                )?;
            }
        }
    }

    // Each VAR_CONFIG value: a variable's starting value in one instance,
    // written after the instance's own initializers, which it overrides. A
    // value for a variable VAR_CONFIG locates goes to its channel, over the
    // type default the binding above wrote there.
    for c in config {
        for value in &hir::hir_ty::config::infer_config_result(db, *c).values {
            let Some(var) = value.members.last() else {
                continue;
            };
            let base = match &value.channel {
                Some(address) => {
                    let (owner, offset) = config_cell(db, address);
                    let key =
                        hir::hir_def::interned::identifier::Ident::new(db, owner.text.clone());
                    let Some((cell, _)) = global_table.get(&key) else {
                        return Err(LowerTypeError::UnsupportedType(format!(
                            "'{}' was given no cell for a VAR_CONFIG value",
                            owner.text
                        )));
                    };
                    cell + offset
                }
                None => {
                    let Some(address) = config_member(
                        db,
                        value.instance,
                        &value.members,
                        &value.elements,
                        schedule,
                        program_infos,
                    ) else {
                        continue;
                    };
                    address
                }
            };
            let spec = hir::hir_ty::config::spec_of_place(db, *var, &value.elements);
            let ty = super::lower_type::lower_spec(db, spec)?;
            super::lower_func::lower_resolved_init_into(
                db,
                base,
                &ty,
                value.init,
                None,
                &mut stmts,
                string_pool,
            )?;
        }
    }
    Ok(stmts)
}
