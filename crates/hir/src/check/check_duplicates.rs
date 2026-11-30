// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

use db::WorkspaceDataBase;
use ide_diagnostic::IdeDiagnostic;

use crate::check::errors::e14_config::ConfigError;
use crate::{
    HasName, HirNodeInfo,
    check::errors::{ToIdeDiagnostic, e01_duplicates::DuplicateError},
    hir_def::{config::ConfigDecl, namespace::NamespaceDecl, pous::pou::Pou, program::ProgramDecl},
    hir_ty::index_graphs::{namespace_pou_candidates, pou_candidates, program_index},
};

/// Whether two same-named POUs collide (a real duplicate) rather than form a
/// legal FUNCTION overload set.
///
/// FUNCTIONs may share a name as long as they differ by signature — params,
/// outputs or return (see [`crate::hir_ty::head::signature::same_overload`]),
/// a handle's TYPE told apart from its base. Equal signatures are a
/// duplicate; any difference is a legal overload (a set differing in outputs
/// is picked by the variables a call writes them into, a same-params/
/// different-return set is RETURN-directed: the consuming site's expected
/// type picks, and a site with no expected type is E0809, not a pick). Every
/// other combination — two same-named FBs/classes/interfaces/data-types, or
/// a FUNCTION colliding with a non-FUNCTION — is always a duplicate, since
/// only FUNCTIONs participate in overloading.
fn pous_collide<'db>(db: &'db dyn WorkspaceDataBase, a: Pou<'db>, b: Pou<'db>) -> bool {
    match (a, b) {
        (Pou::Function(fa), Pou::Function(fb)) => {
            crate::hir_ty::head::signature::same_overload(db, fa, fb)
        }
        _ => true,
    }
}

/// Where a name is declared, as the duplicate checks order two declarations:
/// by file, then by place in it.
fn declared_at(
    db: &dyn WorkspaceDataBase,
    span: auto_lsp::tree_sitter::Range,
    file: auto_lsp::default::db::file::File,
) -> (String, usize) {
    (file.url(db).to_string(), span.start_byte)
}

/// Whether `file` was loaded as a library rather than workspace source.
pub(crate) fn is_library_file(
    db: &dyn WorkspaceDataBase,
    file: auto_lsp::default::db::file::File,
) -> bool {
    db.library_of(file).is_some()
}

/// Check for duplicate global POU names.
///
/// `pou` is a duplicate when an EARLIER same-name candidate collides with it
/// (see [`pous_collide`]) — the first occurrence in discovery order is the
/// canonical one — OR when any LIBRARY declaration collides. Candidates walk
/// workspace files first, so without the second half a workspace declaration
/// shadowing a library POU was "canonical" and the collision landed on the
/// library file, where diagnostics are never reported: the duplicate checked
/// CLEAN. Origins never flag the other way — a workspace typo must not
/// manufacture errors inside the library.
pub fn check_duplicate_pous<'db>(
    db: &'db dyn WorkspaceDataBase,
    pou: Pou<'db>,
    errors: &mut Vec<IdeDiagnostic>,
) {
    let own_file = pou.get_scope_id(db).file(db);
    let own_is_library = is_library_file(db, own_file);
    // A PROGRAM is a POU too; its side reports in `check_duplicate_programs`.
    // A constant is nothing a configuration could name instead of it, so
    // the two report once, at the later.
    if !own_is_library
        && let Some(program) = program_index(db, pou.get_name_ident(db))
        && (!matches!(pou, Pou::Constant(_))
            || declared_at(db, pou.get_name_span(db), own_file)
                > declared_at(
                    db,
                    program.get_name_span(db),
                    program.get_scope_id(db).file(db),
                ))
    {
        errors.push(
            DuplicateError::ProgramPou {
                program,
                pou,
                at_program: false,
            }
            .to_diagnostic(db, own_file),
        );
    }
    // The candidates of the same top level: the workspace's, or the
    // library's root in every file of the library.
    let candidates = match crate::hir_ty::library::library_root(db, own_file) {
        Some(root) => crate::hir_ty::index_graphs::namespace_pou_candidates(
            db,
            root.path,
            pou.get_name_ident(db),
        ),
        None => pou_candidates(db, pou.get_name_ident(db)),
    };
    let mut canonical = false;
    for other in candidates {
        if other == pou {
            canonical = true;
            continue;
        }
        let other_is_library = is_library_file(db, other.get_scope_id(db).file(db));
        if own_is_library != other_is_library {
            // Cross-origin: only the WORKSPACE side reports, and it reports
            // whether the library declaration came before or after it.
            if !own_is_library && pous_collide(db, pou, other) {
                errors.push(
                    DuplicateError::Pou {
                        pou1: pou,
                        pou2: other,
                    }
                    .to_diagnostic(db, own_file),
                );
                return;
            }
            continue;
        }
        if !canonical && pous_collide(db, pou, other) {
            errors.push(
                DuplicateError::Pou {
                    pou1: pou,
                    pou2: other,
                }
                .to_diagnostic(db, own_file),
            );
            return;
        }
    }
}

/// Check for duplicate global POU names.
/// A POU is a duplicate if it differs from the one in the index.
pub fn check_duplicate_programs<'db>(
    db: &'db dyn WorkspaceDataBase,
    program: ProgramDecl<'db>,
    errors: &mut Vec<IdeDiagnostic>,
) {
    let indexed = match program_index(db, program.get_name_ident(db)) {
        Some(indexed) => indexed,
        // If a POU is not in the index, we can't say it's a duplicate
        None => return,
    };

    // If this POU is not the indexed one, it's a duplicate
    if program != indexed {
        errors.push(
            DuplicateError::Program {
                prog1: program,
                prog2: indexed,
            }
            .to_diagnostic(db, program.get_scope_id(db).file(db)),
        )
    };

    // Another POU of its name: a FUNCTION the configuration would resolve
    // instead, or an FB whose body shares the program body's symbol. Both
    // sides report; this one points at the smallest other by (file URL,
    // span), so the message reads the same on every run.
    let mut pous = pou_candidates(db, program.get_name_ident(db));
    // A constant after the PROGRAM reports at itself (`check_duplicate_pous`).
    let own = declared_at(
        db,
        program.get_name_span(db),
        program.get_scope_id(db).file(db),
    );
    pous.retain(|p| {
        !matches!(p, Pou::Constant(_))
            || declared_at(db, p.get_name_span(db), p.get_scope_id(db).file(db)) < own
    });
    pous.sort_by_key(|p| declared_at(db, p.get_name_span(db), p.get_scope_id(db).file(db)));
    if let Some(pou) = pous.first() {
        errors.push(
            DuplicateError::ProgramPou {
                program,
                pou: *pou,
                at_program: true,
            }
            .to_diagnostic(db, program.get_scope_id(db).file(db)),
        );
    }
}

/// A workspace declares one CONFIGURATION (E1402 otherwise).
///
/// Not an arbitrary limit: a POU is a type, usable by any configuration, so
/// with two of them "which globals are in scope in this POU" has no answer —
/// the same reason a RESOURCE holds no variables. One workspace describes one
/// PLC; a second PLC is a second workspace.
///
/// Counts DISTINCT names: same-named blocks are FRAGMENTS of the one
/// configuration and merge ([`check_config_fragment_collisions`] polices what
/// may not collide across them).
///
/// Reported at every configuration rather than at "the extras": the file maps
/// have no order, so there is no first, and picking one would make the message
/// depend on which file happened to be walked first.
pub fn check_single_configuration<'db>(
    db: &'db dyn WorkspaceDataBase,
    config: ConfigDecl<'db>,
    errors: &mut Vec<IdeDiagnostic>,
) {
    let all = crate::hir_ty::index_graphs::declared_configs(db);
    let names: rustc_hash::FxHashSet<_> = all.iter().map(|c| c.get_name_ident(db)).collect();
    if names.len() > 1 {
        // One report per file, from its first configuration: a second one
        // in the same file is labelled, as every other file's is.
        let file = config.get_scope_id(db).file(db);
        let first_in_file = all
            .iter()
            .filter(|c| c.get_scope_id(db).file(db) == file)
            .any(|c| c.get_name_span(db).start_byte < config.get_name_span(db).start_byte);
        if first_in_file {
            return;
        }
        // Carry the others so they can be reached from here: deciding which to
        // keep means looking at all of them.
        let mut others: Vec<_> = all.iter().filter(|c| **c != config).copied().collect();
        // The file maps have no order, so sort for a stable list.
        others.sort_by_key(|c| {
            (
                c.get_scope_id(db).file(db).url(db).to_string(),
                c.get_name_span(db).start_byte,
            )
        });
        errors.push(
            ConfigError::MultipleConfigurations { config, others }
                .to_diagnostic(db, config.get_scope_id(db).file(db)),
        );
    }
}

/// A deployment drives one RESOURCE (each is its own execution unit, and the
/// runtime scans on one thread), so a second resource compiled into the
/// module was refused at DEPLOY, from a compile that exited 0. Refused here
/// instead, where it can be fixed.
///
/// TEMPORARY, by design: this mirrors the runtime's single-resource rule
/// (`runtime/src/lib.rs`, `read_schedule_manifest`) and goes away with it.
/// The planned shape is one runtime instance per RESOURCE, so the successor
/// of this check is per-resource slicing at deploy, not an error.
///
/// Counts DISTINCT resource names across the configuration's FRAGMENTS —
/// same-named blocks merge, so the resources may be split across files.
/// Reported once per file, at its first RESOURCE, with every other RESOURCE
/// of every fragment labelled, like E1402: the file maps have no order, so
/// there is no first file to privilege.
pub fn check_single_resource<'db>(
    db: &'db dyn WorkspaceDataBase,
    config: ConfigDecl<'db>,
    errors: &mut Vec<IdeDiagnostic>,
) {
    let fragments = crate::hir_ty::index_graphs::config_fragments(db, config.get_name_ident(db));
    // Deduplicated on the FOLDED name, since `Core0` and `core0` are one
    // resource — but listed as WRITTEN, which is what the reader has to go
    // and find.
    let mut seen_folded = rustc_hash::FxHashSet::default();
    let mut names: Vec<compact_str::CompactString> = fragments
        .iter()
        .flat_map(|c| c.resources(db).iter())
        .filter(|r| seen_folded.insert(r.name(db).ident(db)))
        .map(|r| r.name(db).with_case.text(db).clone())
        .collect();
    names.sort();
    if names.len() <= 1 {
        return;
    }
    // The caret goes on THIS fragment's first resource, when it is the
    // file's first; a fragment declaring none (a globals-only file) has
    // nothing to point at and stays silent.
    let Some(first) = config.resources(db).iter().next() else {
        return;
    };
    let file = config.get_scope_id(db).file(db);
    let position = |r: &crate::hir_def::config::ResourceDecl<'db>| {
        (
            r.name(db).get_scope_id(db).file(db).url(db).to_string(),
            r.name(db).get_span(db).start_byte,
        )
    };
    let mut all: Vec<_> = fragments
        .iter()
        .flat_map(|c| c.resources(db).iter())
        .collect();
    all.sort_by_key(|r| position(r));
    if all
        .iter()
        .any(|r| r.name(db).get_scope_id(db).file(db) == file && position(r) < position(first))
    {
        return;
    }
    let others = all
        .iter()
        .filter(|r| position(r) != position(first))
        .map(|r| r.name(db))
        .collect();
    let span = first.name(db).get_span(db);
    errors.push(
        ConfigError::MultipleResources {
            config,
            names,
            span,
            others,
        }
        .to_diagnostic(db, file),
    );
}

/// Police what may not collide across the FRAGMENTS of one CONFIGURATION.
///
/// Same-named blocks merge (the GVL model: VAR_GLOBALs split across files),
/// so a name declared by two fragments is one PLC declaring it twice:
///
/// * a VAR_GLOBAL in two fragments — two memory slots for one name, and
///   resolution would pick one nondeterministically (E0101, as within a block);
/// * a RESOURCE in two fragments — the name a deployment binds to, claimed
///   twice (E0115, as within a block).
///
/// Reported at THIS fragment's declaration with the sibling's as related —
/// symmetric, like E1402: every declaring fragment gets the error, because the
/// file maps have no order and there is no "first" to privilege. The sibling
/// shown is the deterministically smallest (file URL, then span), so the
/// message reads the same on every run.
pub fn check_config_fragment_collisions<'db>(
    db: &'db dyn WorkspaceDataBase,
    config: ConfigDecl<'db>,
    errors: &mut Vec<IdeDiagnostic>,
) {
    let mut siblings: Vec<_> =
        crate::hir_ty::index_graphs::config_fragments(db, config.get_name_ident(db))
            .into_iter()
            .filter(|c| *c != config)
            .collect();
    if siblings.is_empty() {
        return;
    }
    siblings.sort_by_key(|c| {
        (
            c.get_scope_id(db).file(db).url(db).to_string(),
            c.get_name_span(db).start_byte,
        )
    });

    let file = config.get_scope_id(db).file(db);
    for var in config.variables(db) {
        if let Some(other) = siblings.iter().find_map(|sib| {
            sib.variables(db)
                .iter()
                .find(|v| v.get_name_ident(db) == var.get_name_ident(db))
        }) {
            errors.push(
                DuplicateError::Variable {
                    var1: *var,
                    var2: *other,
                }
                .to_diagnostic(db, file),
            );
        }
    }
    for res in config.resources(db) {
        if let Some(other) = siblings.iter().find_map(|sib| {
            sib.resources(db)
                .iter()
                .find(|r| r.name(db).ident(db) == res.name(db).ident(db))
        }) {
            errors.push(
                DuplicateError::Resource {
                    res1: res.name(db),
                    res2: other.name(db),
                }
                .to_diagnostic(db, file),
            );
        }
    }
}

/// Check for duplicate POU names within a namespace. Same overload-aware rule as
/// [`check_duplicate_pous`], scoped to the namespace's candidate set.
pub fn check_duplicate_namespaces<'db>(
    db: &'db dyn WorkspaceDataBase,
    namespace: NamespaceDecl<'db>,
    errors: &mut Vec<IdeDiagnostic>,
) {
    for pou in namespace.pous(db).iter() {
        let own_file = pou.get_scope_id(db).file(db);
        let own_is_library = is_library_file(db, own_file);
        let mut canonical = false;
        for other in
            namespace_pou_candidates(db, namespace.absolute_path(db), pou.get_name_ident(db))
        {
            if other == *pou {
                canonical = true;
                continue;
            }
            let other_is_library = is_library_file(db, other.get_scope_id(db).file(db));
            if own_is_library != other_is_library {
                // Same cross-origin rule as the global check: the workspace
                // side reports, position in discovery order notwithstanding.
                if !own_is_library && pous_collide(db, *pou, other) {
                    errors.push(
                        DuplicateError::Pou {
                            pou1: *pou,
                            pou2: other,
                        }
                        .to_diagnostic(db, own_file),
                    );
                    break;
                }
                continue;
            }
            if !canonical && pous_collide(db, *pou, other) {
                errors.push(
                    DuplicateError::Pou {
                        pou1: *pou,
                        pou2: other,
                    }
                    .to_diagnostic(db, own_file),
                );
                break;
            }
        }
    }
}
