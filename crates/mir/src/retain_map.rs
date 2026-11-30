// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! The per-field RETAIN persistence map: which byte ranges of the retain
//! band survive a power cycle. Relocation is whole-instance, persistence is
//! per-field. Rules (matching `schedule::is_retain_field`): `RETAIN` retains
//! the subtree, an absent qualifier lets nested `RETAIN` through,
//! `NON_RETAIN` prunes the subtree, `CONSTANT`, `VAR_TEMP` and by-ref
//! pointer fields never persist, `PROGRAM RETAIN` retains every non-pruned
//! field.

use db::WorkspaceDataBase;
use debug_format::{RetainMap, RetainRange};
use hir::{
    Qualifier,
    hir_def::{
        expressions::spec::StructElement,
        interned::identifier::Ident,
        pous::variable::{VariableDecl, VariableKind},
    },
    hir_ty::{
        infer::Infer,
        transient::{is_transient, is_transient_type},
        ty::Type,
    },
};
use rustc_hash::FxHashMap;

use crate::{
    memory::RetainEntry,
    schedule::{MirSchedule, ProgramInfo},
    types::{MirStructField, MirType},
};

/// Every retained range, at final addresses; only instances relocated into
/// the band are walked.
pub fn build_retain_map<'db>(
    db: &'db dyn WorkspaceDataBase,
    schedule: Option<&MirSchedule>,
    program_infos: &FxHashMap<Ident, ProgramInfo<'db>>,
    retain_globals: &[RetainEntry],
    globals: &FxHashMap<Ident, (MirType, Option<VariableDecl<'db>>)>,
    retain_base: u32,
    retain_size: u32,
) -> Result<RetainMap, crate::lower::lower_type::LowerTypeError> {
    let mut ranges = Vec::new();

    // A retained VAR_GLOBAL is one range, unless its type carries retention
    // of its own (a struct with a qualified element, an FB with `VAR
    // RETAIN`): then its parts are walked as a program's members are, and
    // inherit the global's own `RETAIN` when it has one.
    for g in retain_globals {
        let (ty, decl) = match globals.get(&g.name) {
            Some((ty, decl)) => (Some(ty), *decl),
            None => (None, None),
        };
        if let (Some(ty), Some(decl)) = (ty, decl) {
            if is_transient(db, decl) {
                continue; // the instance of the component's own, never kept
            }
            let hir_ty = decl.spec(db).infer(db);
            if carries_retain(db, hir_ty) {
                let field = MirStructField {
                    name_with_case: g.name,
                    ty: ty.clone(),
                    offset: 0,
                    by_ref: false,
                    constant: false,
                    transient: false,
                    handle: None,
                    marked: false,
                };
                let root = g.name.text(db).to_string();
                walk_value(
                    db,
                    &root,
                    g.address,
                    &field,
                    hir_ty,
                    decl.qualifier(db).contains(Qualifier::RETAIN),
                    &mut ranges,
                );
                continue;
            }
        }
        ranges.push(RetainRange {
            path: g.name.text(db).to_string(),
            addr: g.address,
            size: g.size,
            type_key: ty.map(|ty| type_key(db, ty)).unwrap_or(0),
            offset: None,
        });
    }

    if let Some(sched) = schedule {
        let band = retain_base..retain_base.saturating_add(retain_size);
        for task in &sched.tasks {
            for inst in &task.programs {
                if retain_size == 0 || !band.contains(&inst.instance_addr) {
                    continue; // not banded — nothing persists
                }
                // `lower_schedule` refused the miss, so this firing means the invariant
                // broke.
                let Some(info) = program_infos.get(&inst.prog_name(db)) else {
                    return Err(crate::lower::lower_type::LowerTypeError::UnsupportedType(
                        format!(
                            "scheduled instance '{}' names program '{}' with no lowered info",
                            inst.inst_name_with_case.text(db),
                            inst.prog_name_with_case.text(db)
                        ),
                    ));
                };
                walk_members(
                    db,
                    inst.inst_name_with_case.text(db),
                    inst.instance_addr,
                    &info.struct_type.fields,
                    info.decl.variables(db),
                    inst.config_retain == Some(true),
                    &mut ranges,
                );
            }
        }
    }

    // Where each range is in the retain band: its place in the list
    // `save-retain` returns.
    for range in &mut ranges {
        range.offset = range.addr.checked_sub(retain_base);
    }
    Ok(RetainMap::new(ranges, Some(retain_size)))
}

/// Walk one FB/class/program struct level: pair each MIR field with its HIR
/// declaration (by name) and apply the retention rules.
fn walk_members<'db>(
    db: &'db dyn WorkspaceDataBase,
    root: &str,
    base: u32,
    fields: &[MirStructField],
    vars: &[VariableDecl<'db>],
    inherited_retain: bool,
    out: &mut Vec<RetainRange>,
) {
    let var_by_name: FxHashMap<Ident, VariableDecl<'db>> =
        vars.iter().map(|v| (v.name(db), *v)).collect();
    for f in fields {
        let Some(v) = var_by_name.get(&f.name(db)) else {
            continue;
        };
        let q = v.qualifier(db);
        if q.contains(Qualifier::NON_RETAIN) {
            continue; // explicit NON_RETAIN prunes the subtree
        }
        if is_transient(db, *v) {
            continue; // the instance of the component's own, never kept
        }
        if q.contains(Qualifier::CONSTANT) {
            continue; // a constant takes the value of the build, never a restored one
        }
        if v.kind(db) == VariableKind::Temp {
            continue; // temps are per-scan state, never persisted
        }
        if f.by_ref {
            continue; // by-ref VAR_IN_OUT pointer — transient, re-bound per call
        }
        let retained = inherited_retain || q.contains(Qualifier::RETAIN);
        let path = crate::debug_symbols::join_path(db, root, f.name_with_case);
        walk_value(
            db,
            &path,
            base + f.offset,
            f,
            v.spec(db).infer(db),
            retained,
            out,
        );
        // An edge input's memory is kept with the input: restored without
        // it, an input still TRUE after a warm start rose again on the first
        // scan. Its edge is computed anew at every call.
        let memory = crate::lower::lower_type::edge_memory_field(db, v.name(db));
        if retained
            && v.is_edge_input(db)
            && let Some(m) = fields.iter().find(|m| m.name(db) == memory)
        {
            out.push(RetainRange {
                path: crate::debug_symbols::join_path(db, root, m.name_with_case),
                addr: base + m.offset,
                size: m.ty.size_bytes(),
                type_key: type_key(db, &m.ty),
                offset: None,
            });
        }
    }
}

/// The instance members of a POU, bases first: the POU's own `variables`
/// miss what `EXTENDS` brings in, and the instance holds those too.
fn pou_members<'db>(
    db: &'db dyn WorkspaceDataBase,
    pou: hir::hir_def::pous::pou::Pou<'db>,
) -> Vec<VariableDecl<'db>> {
    hir::hir_ty::oop::instance_members(db, pou)
        .iter()
        .map(|m| m.var)
        .collect()
}

/// Does this type carry retention of its own: a POU's members, a struct
/// element written `RETAIN` or `NON_RETAIN`, or of a transient type, or an
/// array or struct holding one? A value of such a type is walked; any other
/// follows its declaration whole.
fn carries_retain<'db>(db: &'db dyn WorkspaceDataBase, ty: Type<'db>) -> bool {
    match ty.normalize(db) {
        Type::FunctionBlock(_) | Type::Class(_) => true,
        Type::Array(arr) => carries_retain(db, arr.of_type(db).infer(db)),
        Type::Struct(st) => st.elements(db).iter().any(|e| {
            e.qualifier(db)
                .intersects(Qualifier::RETAIN | Qualifier::NON_RETAIN)
                || is_transient_type(db, e.spec(db).infer(db))
                || carries_retain(db, e.spec(db).infer(db))
        }),
        _ => false,
    }
}

/// Walk one struct level: pair each MIR field with its element (by name)
/// and apply the member rules, which an element's qualifier follows.
fn walk_struct<'db>(
    db: &'db dyn WorkspaceDataBase,
    root: &str,
    base: u32,
    fields: &[MirStructField],
    elements: &[StructElement<'db>],
    inherited_retain: bool,
    out: &mut Vec<RetainRange>,
) {
    let by_name: FxHashMap<Ident, StructElement<'db>> =
        elements.iter().map(|e| (e.name(db), *e)).collect();
    for f in fields {
        let Some(e) = by_name.get(&f.name(db)) else {
            continue;
        };
        let q = e.qualifier(db);
        if q.contains(Qualifier::NON_RETAIN) {
            continue; // explicit NON_RETAIN prunes the subtree
        }
        if is_transient_type(db, e.spec(db).infer(db)) {
            continue; // the instance of the component's own, never kept
        }
        let retained = inherited_retain || q.contains(Qualifier::RETAIN);
        let path = crate::debug_symbols::join_path(db, root, f.name_with_case);
        walk_value(
            db,
            &path,
            base + f.offset,
            f,
            e.spec(db).infer(db),
            retained,
            out,
        );
    }
}

/// One value at `addr`: FB/class instances and structs with qualified
/// elements recurse, plain data is a single range when retained.
fn walk_value<'db>(
    db: &'db dyn WorkspaceDataBase,
    path: &str,
    addr: u32,
    field: &MirStructField,
    hir_ty: Type<'db>,
    retained: bool,
    out: &mut Vec<RetainRange>,
) {
    match (&field.ty, hir_ty.normalize(db)) {
        // FB/class instance: members carry their own qualifiers — recurse
        // over the flattened `EXTENDS` view the instance is laid out from,
        // so a member a base declares `RETAIN` is found.
        (MirType::Struct(s), Type::FunctionBlock(fb)) => {
            let vars = pou_members(db, hir::hir_def::pous::pou::Pou::FunctionBlock(fb));
            walk_members(db, path, addr, &s.fields, &vars, retained, out);
        }
        (MirType::Struct(s), Type::Class(class)) => {
            let vars = pou_members(db, hir::hir_def::pous::pou::Pou::Class(class));
            walk_members(db, path, addr, &s.fields, &vars, retained, out);
        }
        // A struct with a qualified element somewhere in it: its elements
        // carry the qualifiers a member does. One without stays one value.
        (MirType::Struct(s), Type::Struct(st)) if carries_retain(db, Type::Struct(st)) => {
            walk_struct(db, path, addr, &s.fields, &st.elements(db), retained, out);
        }
        // Arrays: one range when possible; per-element when the element type
        // needs recursion.
        (MirType::Array(a), hir_norm) => {
            let elem_hir = match hir_norm {
                Type::Array(arr) => arr.of_type(db).infer(db),
                _ => hir_ty,
            };
            let elem_walks = carries_retain(db, elem_hir);
            if retained && !elem_walks && !type_has_pointer_holes(&a.element_type) {
                out.push(RetainRange {
                    path: path.to_string(),
                    addr,
                    size: field.ty.size_bytes(),
                    type_key: type_key(db, &field.ty),
                    offset: None,
                });
                return;
            }
            if !elem_walks {
                // Plain data, not retained: nothing can shine through.
                if retained {
                    // Pointer holes outside a POU context are not expressible: a whole
                    // range.
                    out.push(RetainRange {
                        path: path.to_string(),
                        addr,
                        size: field.ty.size_bytes(),
                        type_key: type_key(db, &field.ty),
                        offset: None,
                    });
                }
                return;
            }
            // Elements with qualifiers of their own: recurse each so they
            // and the pointer holes apply per element.
            let elem_field = MirStructField {
                name_with_case: field.name_with_case,
                ty: (*a.element_type).clone(),
                offset: 0,
                by_ref: false,
                constant: false,
                transient: false,
                handle: None,
                marked: false,
            };
            for i in 0..a.total_elements {
                let p = format!("{path}[{i}]");
                walk_value(
                    db,
                    &p,
                    addr + i * a.element_size,
                    &elem_field,
                    elem_hir,
                    retained,
                    out,
                );
            }
        }
        // Leaf data: one range iff retained.
        _ => {
            if retained {
                out.push(RetainRange {
                    path: path.to_string(),
                    addr,
                    size: field.ty.size_bytes(),
                    type_key: type_key(db, &field.ty),
                    offset: None,
                });
            }
        }
    }
}

/// Does this type contain by-ref pointer fields anywhere — holes that must be
/// excluded from persistence?
fn type_has_pointer_holes(ty: &MirType) -> bool {
    match ty {
        MirType::Struct(s) => s
            .fields
            .iter()
            .any(|f| f.by_ref || type_has_pointer_holes(&f.ty)),
        MirType::Array(a) => type_has_pointer_holes(&a.element_type),
        _ => false,
    }
}

/// A structural fingerprint of a type for the retain map's layout hash:
/// `x : REAL` becoming `x : DINT` keeps the size but changes the key.
/// Renaming a STRUCT does not invalidate a snapshot; reordering or
/// retyping its fields does.
pub(crate) fn type_key(db: &dyn WorkspaceDataBase, ty: &MirType) -> u32 {
    const FNV_OFFSET: u32 = 0x811c9dc5;
    const FNV_PRIME: u32 = 0x01000193;

    fn eat(h: &mut u32, bytes: &[u8]) {
        for &b in bytes {
            *h ^= b as u32;
            *h = h.wrapping_mul(FNV_PRIME);
        }
    }

    fn walk(db: &dyn WorkspaceDataBase, h: &mut u32, ty: &MirType, depth: u32) {
        // HIR rejects self-referential types; stop regardless.
        if depth > 32 {
            return;
        }
        match ty {
            MirType::Elementary(e) => {
                eat(h, b"E");
                eat(h, &[*e as u8]);
            }
            MirType::String { capacity } => {
                eat(h, b"S");
                eat(h, &capacity.to_le_bytes());
            }
            MirType::Array(a) => {
                eat(h, b"A");
                eat(h, &a.total_elements.to_le_bytes());
                for (lo, hi) in &a.dimensions {
                    eat(h, &lo.to_le_bytes());
                    eat(h, &hi.to_le_bytes());
                }
                walk(db, h, &a.element_type, depth + 1);
            }
            MirType::Struct(s) => {
                eat(h, b"T");
                for f in &s.fields {
                    // Field names are part of the shape: the file is scattered back by
                    // path, which folds case.
                    eat(h, f.name(db).text(db).as_bytes());
                    eat(h, &f.offset.to_le_bytes());
                    walk(db, h, &f.ty, depth + 1);
                }
            }
            MirType::Enum(e) => {
                eat(h, b"N");
                eat(h, &[e.storage as u8]);
                // Variant VALUES, not names: renaming a variant does not change
                // the bytes, but renumbering one does.
                for (_, value) in &e.variants {
                    eat(h, &value.to_le_bytes());
                }
            }
            MirType::Subrange(sr) => {
                eat(h, b"R");
                eat(h, &[sr.base as u8]);
                eat(h, &sr.lower.to_le_bytes());
                eat(h, &sr.upper.to_le_bytes());
            }
            MirType::Pointer(inner) => {
                eat(h, b"P");
                walk(db, h, inner, depth + 1);
            }
            // A `REF_TO`'s target is the debug tables' business: the bytes
            // retained are an address either way, as before it was recorded.
            MirType::Void | MirType::RefTarget(_) => eat(h, b"V"),
        }
    }

    let mut h = FNV_OFFSET;
    walk(db, &mut h, ty, 0);
    h
}
