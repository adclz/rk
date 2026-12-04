// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

//! The symbols of POUs, spelled as declared: what a module exports, what
//! `rk test` prints and what a backtrace shows. MIR names the functions it
//! lowers with them (`mir::lower::naming` lists every spelling), and a test
//! is named by its qualified name (`hir::hir_ty::test_pous`), which the
//! language server lists so that an editor shows the name `rk test` takes.
//!
//! - a POU or a named type: its qualified name, the absolute path of its
//!   innermost namespace then its own name (`NsA.Scale`), at the top of a
//!   library's file its library's root then its name (`Std.Scale`), and
//!   otherwise its name alone;
//! - a FUNCTION: its qualified name; when the name is overloaded, one
//!   `$<type>` per `VAR_INPUT`/`VAR_IN_OUT`, then `$:<type>` for the return
//!   of a RETURN-directed set (`F$INT$:REAL`, which `F(INT, REAL)` cannot
//!   spell).
//!
//! A `<type>` fragment is the IEC name of an elementary type, the qualified
//! name of a named one (`Motion.Axis`, never folded to `Motion_Axis`, which
//! is another type's name), or for an unnamed one its structure in brackets
//! no identifier can contain (`ARRAY[0..4](INT)`, `REF_TO(Int5)`).

use compact_str::CompactString;
use db::WorkspaceDataBase;

use crate::HirNodeInfo;
use crate::hir_def::interned::identifier::Ident;
use crate::hir_def::pous::function::Function;
use crate::hir_ty::infer::Infer;
use crate::hir_ty::infer::const_eval::{array_dimensions, enum_ordinals, subrange_bounds};
use crate::hir_ty::ty::Type;

/// `base$Part1$Part2…` from sorted concrete part names, or `base` when
/// there are none.
pub fn mangle_generic_name(db: &dyn WorkspaceDataBase, base: Ident, parts: &[&str]) -> Ident {
    if parts.is_empty() {
        return base;
    }
    let mut s = base.text(db).to_string();
    for p in parts {
        s.push('$');
        s.push_str(p);
    }
    Ident::new(db, CompactString::from(s))
}

/// The symbol of a FUNCTION: its qualified name, with the signature
/// appended as discriminant when it is overloaded (`SHL$BYTE`, an output
/// `split$DINT$=>INT`, a return `f$INT$:REAL`). Definition and call compute
/// it the same way.
pub fn function_symbol<'db>(db: &'db dyn WorkspaceDataBase, f: Function<'db>) -> Ident {
    let base = qualified_pou_ident(db, Type::Function(f));
    // What discriminates the symbol is resolution's decision.
    match crate::hir_ty::resolver::name::overload_discriminant(db, f) {
        Some(discriminant) => {
            let mut parts: Vec<String> = discriminant
                .params
                .iter()
                .map(|t| type_fragment(db, *t))
                .collect();
            for output in discriminant.outputs.iter().flatten() {
                parts.push(format!("=>{}", type_fragment(db, *output)));
            }
            if let Some(ret) = discriminant.ret {
                parts.push(format!(":{}", type_fragment(db, ret)));
            }
            let refs: Vec<&str> = parts.iter().map(|s| s.as_str()).collect();
            mangle_generic_name(db, base, &refs)
        }
        None => base,
    }
}

/// A type as a symbol fragment. Distinct types give distinct fragments,
/// except two unnamed types of the same structure, which resolution cannot
/// tell apart either.
fn type_fragment<'db>(db: &'db dyn WorkspaceDataBase, ty: Type<'db>) -> String {
    match ty {
        Type::Elementary(e) => e.type_name().to_string(),
        Type::DataType(_) | Type::FunctionBlock(_) | Type::Class(_) | Type::Interface(_) => {
            qualified_pou_ident(db, ty).text(db).to_string()
        }
        Type::RefTo(target) => format!("REF_TO({})", type_fragment(db, target.infer(db))),
        Type::Array(array) => {
            let dims: Vec<String> = array_dimensions(db, array)
                .iter()
                .map(|(lo, hi)| format!("{}..{}", bound(*lo), bound(*hi)))
                .collect();
            let of = type_fragment(db, array.of_type(db).infer(db));
            format!("ARRAY[{}]({of})", dims.join(","))
        }
        Type::ArrayConformand(conformand) => match conformand.of_type(db) {
            Some(of_type) => {
                let stars = vec!["*"; conformand.rank(db)].join(",");
                format!("ARRAY[{stars}]({})", type_fragment(db, of_type.infer(db)))
            }
            None => "ARRAY[*]".to_string(),
        },
        Type::SubRange(subrange) => {
            let (lo, hi) = subrange_bounds(db, subrange);
            let base = type_fragment(db, subrange._type(db).infer(db));
            format!("{base}({}..{})", bound(lo), bound(hi))
        }
        Type::Enum(enm) => {
            let base = enm
                .typ(db)
                .map(|spec| type_fragment(db, spec.infer(db)))
                .unwrap_or_default();
            let variants: Vec<String> = enum_ordinals(db, enm)
                .iter()
                .map(|(variant, value)| {
                    format!("{}={}", variant.name.with_case.text(db), bound(*value))
                })
                .collect();
            format!("{base}({})", variants.join(","))
        }
        Type::Struct(s) => {
            let fields: Vec<String> = s
                .elements(db)
                .iter()
                .map(|e| {
                    format!(
                        "{}:{}",
                        e.name_with_case(db).text(db),
                        type_fragment(db, e.spec(db).infer(db))
                    )
                })
                .collect();
            format!("STRUCT({})", fields.join(","))
        }
        // Nothing else types a parameter of a function that passed rk check.
        other => other.kind().to_string(),
    }
}

fn bound(value: Option<i64>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

/// The namespace-qualified name of a POU (bare for a top-level one): the
/// canonical MIR identifier, so `NsA.foo` and `NsB.foo` stay distinct.
pub fn qualified_pou_ident<'db>(db: &'db dyn WorkspaceDataBase, ty: Type<'db>) -> Ident {
    // Spelled as declared: a symbol is what exports, test reports and
    // backtraces show, and definition and call both name the declaration.
    let (scope_id, bare) = match ty {
        Type::Function(f) => (f.get_scope_id(db), f.name_with_case(db)),
        Type::FunctionBlock(fb) => (fb.get_scope_id(db), fb.name_with_case(db)),
        Type::Class(c) => (c.get_scope_id(db), c.name_with_case(db)),
        Type::Interface(i) => (i.get_scope_id(db), i.name_with_case(db)),
        Type::DataType(dt) => (dt.get_scope_id(db), dt.name_with_case(db)),
        Type::Program(p) => (p.get_scope_id(db), p.name_with_case(db)),
        _ => return Ident::new(db, CompactString::from("")),
    };

    match crate::hir_ty::resolver::name::enclosing_namespace(db, scope_id) {
        Some(ns) => Ident::new(
            db,
            CompactString::from(format!(
                "{}.{}",
                ns.absolute_path_with_case(db).to_string(db),
                bare.text(db)
            )),
        ),
        // The top level of a library's file is its root.
        None => match crate::hir_ty::library::library_root(db, scope_id.file(db)) {
            Some(root) => Ident::new(
                db,
                CompactString::from(format!("{}.{}", root.spelling.text(db), bare.text(db))),
            ),
            None => bare,
        },
    }
}
