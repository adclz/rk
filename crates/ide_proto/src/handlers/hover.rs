// SPDX-FileCopyrightText: 2026 Clauzel Adrien
// SPDX-License-Identifier: AGPL-3.0-only

#![allow(unused)]
use ast::generated::InitElem;
use auto_lsp::default::db::file::File;
use auto_lsp::lsp_types::{Hover, HoverContents, MarkedString, MarkupContent, MarkupKind};
use db::WorkspaceDataBase;
use hir::{
    HasName, HirNodeInfo,
    hir_def::{
        config::{ConfigDecl, ProgConfig, ResourceDecl, TaskConfig},
        expressions::{
            expression::{
                BeginPathExpr, Elementary, Expr, ExprKind, InitExpr, InitExprKind, ParamAssign,
                PathExpr, PrimaryExpr, VariableAccess,
            },
            spec::{Spec, SpecKind, StructElement},
        },
        hir_node::HirNode,
        namespace::NamespaceDecl,
        pous::{
            pou::Pou,
            variable::{DirectVariable, VariableDecl, VariableKind},
        },
        program::ProgramDecl,
        scope::ScopeKind,
        semantic_index::get_scope,
        using::Using,
    },
    hir_ty::{
        config::infer_config_result,
        head::signature::infer_signature,
        infer::Infer,
        layout,
        oop::MethodRef,
        ty::{CallableType, Type},
    },
};

use crate::{
    handlers::{
        HoverHandler,
        completions::{resolve_namespace_prefix, try_build_namespace_path},
    },
    hir_node::{HasComment, MaybeHirNode, function_comment, get_param_start_pos},
};

/// What a value takes in memory, the way rust-analyzer shows it: `size =
/// 40`, and `offset = 8` where it sits in a STRUCT or an instance. Empty for
/// what has no storage of its own, a FUNCTION or an `ARRAY[*]`.
fn layout_section(size: Option<u64>, offset: Option<u64>) -> String {
    section(None, size, offset)
}

/// [`layout_section`], led by what a constant's value comes to when it is
/// written as an expression or in another base: `value = 20`.
fn section(value: Option<i128>, size: Option<u64>, offset: Option<u64>) -> String {
    let parts: Vec<String> = [
        value.map(|value| format!("value = {value}")),
        size.map(|size| format!("size = {size}")),
        size.and(offset).map(|offset| format!("offset = {offset}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    match parts.is_empty() {
        true => String::new(),
        false => format!("\n---\n{}\n", parts.join(", ")),
    }
}

/// Where a member of an FB, a CLASS or a PROGRAM sits in its instance: its
/// value, or the address a VAR_IN_OUT holds.
fn member_part<'db>(
    db: &'db dyn WorkspaceDataBase,
    var: VariableDecl<'db>,
) -> Option<layout::Field<'db>> {
    let instance = match get_scope(db, var.get_scope_id(db)).kind {
        ScopeKind::Pou(pou @ (Pou::FunctionBlock(_) | Pou::Class(_))) => {
            layout::instance_layout(db, pou).as_ref()
        }
        ScopeKind::Program(program) => layout::program_layout(db, program).as_ref(),
        _ => None,
    }?;
    instance
        .fields
        .iter()
        .find(|field| {
            field.var == var && matches!(field.part, layout::Part::Value | layout::Part::Address)
        })
        .copied()
}

/// Where a STRUCT element sits in its STRUCT: the TYPE's, or one written in
/// a declaration of the scope, nested ones included.
fn element_offset<'db>(db: &'db dyn WorkspaceDataBase, element: StructElement<'db>) -> Option<u64> {
    fn find<'db>(
        db: &'db dyn WorkspaceDataBase,
        spec: Spec<'db>,
        element: StructElement<'db>,
    ) -> Option<u64> {
        match spec.kind(db) {
            SpecKind::Struct(strukt) => {
                if let Some(index) = strukt.elements(db).iter().position(|e| *e == element) {
                    return layout::struct_layout(db, *strukt)
                        .as_ref()?
                        .offsets
                        .get(index)
                        .copied();
                }
                strukt
                    .elements(db)
                    .iter()
                    .find_map(|e| find(db, e.spec(db), element))
            }
            SpecKind::Array(array) => find(db, array.of_type(db), element),
            _ => None,
        }
    }
    let scope = element.get_scope_id(db);
    let mut specs: Vec<Spec<'db>> = scope
        .variables(db)
        .into_iter()
        .flatten()
        .map(|var| var.spec(db))
        .collect();
    if let ScopeKind::Pou(Pou::DataType(dt)) = get_scope(db, scope).kind {
        specs.push(dt.spec(db));
    }
    specs.into_iter().find_map(|spec| find(db, spec, element))
}

/// The file holding this type's declaration, when it has a single named declaration
/// site. Used to keep hover ranges same-file (see [`guard_same_file`]).
fn type_def_file<'db>(db: &'db dyn WorkspaceDataBase, ty: Type<'db>) -> Option<File> {
    let node: &dyn HirNodeInfo<'db> = match &ty {
        Type::CallableType(c) | Type::ReturnValue((c, _)) => return callable_def_file(db, c),
        Type::Program(p) => p as _,
        Type::Function(f) => f as _,
        Type::FunctionBlock(f) => f as _,
        Type::Class(c) => c as _,
        Type::Interface(i) => i as _,
        Type::DataType(dt) => dt as _,
        Type::StructElement(st) => st as _,
        Type::MethodDecl(m) => m as _,
        Type::Variable((var, _multibits)) => var as _,
        _ => return None,
    };
    Some(node.get_scope_id(db).file(db))
}

fn callable_def_file<'db>(db: &'db dyn WorkspaceDataBase, ty: &CallableType<'db>) -> Option<File> {
    Some(match ty {
        CallableType::Function(f) => f.get_scope_id(db).file(db),
        CallableType::FunctionBlock(fb) => fb.get_scope_id(db).file(db),
        CallableType::MethodDecl(m) => m.get_scope_id(db).file(db),
    })
}

/// LSP `Hover.range` is always interpreted in the requested document, so a decl-site
/// range pointing into another file would land on unrelated text (and run out of
/// bounds → highlighting a whole block). When the resolved definition is not in
/// `req_file`, drop the range; the client then highlights the hovered word instead.
fn guard_same_file<'db>(
    db: &'db dyn WorkspaceDataBase,
    hover: &mut Hover,
    ty: Type<'db>,
    req_file: File,
) {
    if let Some(def_file) = type_def_file(db, ty)
        && def_file != req_file
    {
        hover.range = None;
    }
}

impl<'db> HoverHandler<'db> for HirNode<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        match self {
            HirNode::Program(p) => p.hover(db, offset),
            HirNode::Namespace(n) => n.hover(db, offset),
            HirNode::PouDecl(p) => p.hover(db, offset),
            HirNode::VariableDecl(v) => v.hover(db, offset),
            HirNode::InitExpr(i) => i.hover(db, offset),
            HirNode::Spec(s) => s.hover(db, offset),
            HirNode::MethodRef(m) => m.hover(db, offset),
            HirNode::StructElement(st) => st.hover(db, offset),
            HirNode::PathExpr(p) => p.hover(db, offset),
            HirNode::VariableAccess(v) => v.hover(db, offset),
            HirNode::Expr(e) => e.hover(db, offset),
            HirNode::Using(u) => u.hover(db, offset),
            HirNode::Param(p) => p.hover(db, offset),
            HirNode::Config(c) => c.hover(db, offset),
            HirNode::Resource(r) => r.hover(db, offset),
            HirNode::Task(t) => t.hover(db, offset),
            HirNode::ProgConfig(p) => p.hover(db, offset),
            HirNode::DirectVariable(d) => d.hover(db, offset),
            _ => None,
        }
    }
}

impl<'db> HoverHandler<'db> for NamespaceDecl<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let name_span = self.name_span(db);

        // Return None if the offset is outside the name span
        if offset < name_span.start_byte || offset >= name_span.end_byte {
            return None;
        }

        let ns = self.path_with_case(db).to_string(db);
        Some(Hover {
            contents: HoverContents::Scalar(MarkedString::from_markdown(
                format!(
                    r#"
```iecst
NAMESPACE {ns}
```
                    "#
                )
                .to_string(),
            )),
            range: None,
        })
    }
}

impl<'db> HoverHandler<'db> for ProgramDecl<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let name_span = self.get_name_span(db);

        // Return None if the offset is outside the name span
        if offset < name_span.start_byte || offset >= name_span.end_byte {
            return None;
        }

        let comment = self.get_comment(db).unwrap_or_default();
        let name = self.get_name_with_case(db).text(db);

        let path = Type::Program(*self).path_name(db);
        let size = layout::program_layout(db, *self)
            .as_ref()
            .map(|instance| instance.whole.size);
        let layout = layout_section(size, None);

        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: format!("```iecst\n{path}PROGRAM {name}\n```\n{layout}{comment}"),
            }),
            range: Some(
                hir::denormalize(db, self.get_scope_id(db).file(db), &self.get_name_span(db))
                    .unwrap_or_default(),
            ),
        })
    }
}

impl<'db> HoverHandler<'db> for Pou<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let name_span = self.get_name_span(db);

        // Return None if the offset is outside the name span
        if offset < name_span.start_byte || offset >= name_span.end_byte {
            return None;
        }

        let comment = match self {
            // An overloaded name is documented once, above its first
            // declaration.
            Pou::Function(function) => function_comment(db, *function),
            _ => self.get_comment(db).unwrap_or_default(),
        };
        let kind = match self {
            Pou::Function(_) => "FUNCTION",
            Pou::FunctionBlock(_) => "FUNCTION_BLOCK",
            Pou::Class(_) => "CLASS",
            Pou::Interface(_) => "INTERFACE",
            Pou::DataType(dt) => "TYPE",
            Pou::Constant(_) => "VAR_CONSTANT",
        };

        let name = self.get_name_with_case(db).text(db);
        let return_type = match self {
            Pou::Function(f) => f
                .return_type(db)
                .map(|spec| format!(": {}", spec.infer(db).type_name(db)))
                .unwrap_or_default(),
            Pou::DataType(dt) => format!(": {}", dt.spec(db).infer(db).full_type_name(db)),
            Pou::Constant(constant) => format!(
                ": {}{}",
                constant.spec(db).infer(db).type_name(db),
                written_value(db, *constant)
                    .map(|value| format!(" := {value}"))
                    .unwrap_or_default()
            ),
            _ => "".to_string(),
        };

        let path = Type::new_pou(db, *self).path_name(db);
        let size = match self {
            Pou::DataType(dt) => layout::of_spec(db, dt.spec(db)).map(|l| l.size),
            Pou::Constant(constant) => layout::of_spec(db, constant.spec(db)).map(|l| l.size),
            Pou::FunctionBlock(_) | Pou::Class(_) => layout::instance_layout(db, *self)
                .as_ref()
                .map(|instance| instance.whole.size),
            Pou::Function(_) | Pou::Interface(_) => None,
        };
        // A constant written as an expression also shows what it comes to.
        let value = match self {
            Pou::Constant(constant) => folded_integer(db, *constant),
            _ => None,
        };
        let layout = section(value, size, None);

        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: format!(
                    "```iecst\n{path}{kind} {name}{return_type}\n```\n{layout}{comment}"
                ),
            }),
            range: Some(
                hir::denormalize(db, self.get_scope_id(db).file(db), &self.get_name_span(db))
                    .unwrap_or_default(),
            ),
        })
    }
}

/// A constant's value as it is written, its spaces run together: what the
/// hover shows after `:=`.
fn written_value<'db>(
    db: &'db dyn WorkspaceDataBase,
    constant: VariableDecl<'db>,
) -> Option<String> {
    let span = constant.init(db)?.get_span(db);
    let source = constant.get_scope_id(db).file(db).document(db).as_str();
    let text = source.get(span.start_byte..span.end_byte)?;
    let text = text.trim_start().strip_prefix(":=").unwrap_or(text);
    Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The integer a constant's value folds to, when it is written some other
/// way (`ROWS * 2`, `16#0008`): an integer's or a bit string's.
fn folded_integer<'db>(
    db: &'db dyn WorkspaceDataBase,
    constant: VariableDecl<'db>,
) -> Option<i128> {
    use hir::hir_def::expressions::spec::ElementarySpec as E;
    let ty = constant.spec(db).infer(db).calculates_as(db);
    let integer = ty.is_signed_integer()
        || ty.is_unsigned_integer()
        || matches!(
            ty,
            Type::Elementary(E::Byte | E::Word | E::DWord | E::LWord)
        );
    if !integer {
        return None;
    }
    let init = hir::hir_ty::infer::const_eval::constant_init(db, constant)?;
    let value = hir::hir_ty::infer::const_eval::spec_value(db, init)?;
    (Some(value.to_string()) != written_value(db, constant)).then_some(value)
}

impl<'db> HoverHandler<'db> for VariableDecl<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        // A namespace's constant is an item of its namespace: shown as one,
        // with its value, where it is declared and wherever it is named.
        if self.is_namespace_constant(db) {
            let at = self.get_name_span(db).start_byte;
            return Pou::Constant(*self).hover(db, at);
        }
        let comment = self.get_comment(db).unwrap_or_default();
        let kind = match self.kind(db) {
            VariableKind::Input => "INPUT",
            VariableKind::Output => "OUTPUT",
            VariableKind::InOut => "IN_OUT",
            VariableKind::Var => "VAR",
            VariableKind::External => "EXTERNAL",
            VariableKind::Global => "GLOBAL",
            VariableKind::Access => "ACCESS",
            VariableKind::Config => "CONFIG",
            VariableKind::Temp => "TEMP",
        };

        let infer = self.spec(db).infer(db);
        let name = self.name_with_case(db).text(db);
        let type_name = infer.type_name(db);
        // A CONSTANT shows its value, a VAR_EXTERNAL's being its global's.
        let (kind, written, value) = match self.qualifier(db).contains(hir::Qualifier::CONSTANT) {
            true => {
                let holder = match self.is_external(db) {
                    true => hir::hir_ty::index_graphs::external_var_lookup(db, self.name(db))
                        .unwrap_or(*self),
                    false => *self,
                };
                let written = written_value(db, holder)
                    .map(|value| format!(" := {value}"))
                    .unwrap_or_default();
                (
                    format!("{kind} CONSTANT"),
                    written,
                    folded_integer(db, holder),
                )
            }
            false => (kind.to_string(), String::new(), None),
        };
        let layout = match member_part(db, *self) {
            Some(field) => section(value, Some(field.layout.size), Some(field.offset)),
            None => section(
                value,
                layout::of_spec(db, self.spec(db)).map(|l| l.size),
                None,
            ),
        };

        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: format!(
                    "```iecst\n({kind}) {name}: {type_name}{written}\n```\n{layout}{comment}"
                ),
            }),
            range: Some(
                hir::denormalize(db, self.get_scope_id(db).file(db), &self.get_name_span(db))
                    .unwrap_or_default(),
            ),
        })
    }
}

impl<'db> HoverHandler<'db> for MethodRef<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let kind = match self {
            MethodRef::Declared(_) => "METHOD",
            MethodRef::Prototype(_) => "METHOD PROTOTYPE",
        };

        let name = self.get_name_with_case(db).text(db);
        let return_type = match self {
            MethodRef::Declared(decl) => match decl.return_type(db) {
                Some(ret_ty) => format!(": {}", ret_ty.infer(db).type_name(db)),
                None => "".to_string(),
            },
            MethodRef::Prototype(proto) => match proto.return_type(db) {
                Some(ret_ty) => format!(": {}", ret_ty.infer(db).type_name(db)),
                None => "".to_string(),
            },
        };
        let comment = self.get_comment(db).unwrap_or_default();
        let path = Type::MethodDecl(*self).path_name(db);

        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: format!("```iecst\n{path}{kind} {name}{return_type}\n```\n{comment}"),
            }),
            range: Some(
                hir::denormalize(db, self.get_scope_id(db).file(db), &self.get_name_span(db))
                    .unwrap_or_default(),
            ),
        })
    }
}

impl<'db> HoverHandler<'db> for StructElement<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let comment = self.get_comment(db).unwrap_or_default();
        let name = self.name_with_case(db).text(db);
        let type_name = self.spec(db).infer(db).type_name(db);
        let path = Type::StructElement(*self).path_name(db);
        let layout = layout_section(
            layout::of_spec(db, self.spec(db)).map(|l| l.size),
            element_offset(db, *self),
        );

        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: format!("```iecst\n{path}{name}: {type_name}\n```\n{layout}{comment}"),
            }),
            range: Some(
                hir::denormalize(db, self.get_scope_id(db).file(db), &self.get_name_span(db))
                    .unwrap_or_default(),
            ),
        })
    }
}

impl<'db> HoverHandler<'db> for InitExpr<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        if let InitExprKind::ConstantExpr(expr) = self.kind(db)
            && let ExprKind::PrimaryExpr(prim) = expr.expr(db)
        {
            return Some(Hover {
                contents: HoverContents::Scalar(MarkedString::from_markdown(format!(
                    "```iecst\n{}\n```",
                    prim.to_string(db)
                ))),
                range: None,
            });
        }
        let ty = self.infer(db);
        let mut hover = ty.hover(db, offset)?;
        guard_same_file(db, &mut hover, ty, self.get_scope_id(db).file(db));
        Some(hover)
    }
}

impl<'db> HoverHandler<'db> for BeginPathExpr<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let ty = self.infer(db);
        let mut hover = ty.hover(db, offset)?;
        guard_same_file(db, &mut hover, ty, self.get_scope_id(db).file(db));
        Some(hover)
    }
}

impl<'db> HoverHandler<'db> for PathExpr<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let ty = crate::hir_node::named_by_step(db, *self);
        // The resource or the instance a VAR_CONFIG path starts with.
        if ty.is_never() {
            use hir::hir_ty::config::ConfigPathStep;
            match crate::hir_node::config_path_step(db, *self) {
                Some(ConfigPathStep::Resource(r)) => {
                    return r.hover(db, r.name(db).get_span(db).start_byte);
                }
                Some(ConfigPathStep::Instance(p)) => {
                    return p.hover(db, p.name(db).get_span(db).start_byte);
                }
                None => {}
            }
        }
        if ty.is_never() {
            // Check if this PathExpr is part of a namespace path (e.g. "System" in System.Math.Sin)
            if let Some(written) = try_build_namespace_path(db, self)
                && let Some(ns_path) = resolve_namespace_prefix(db, self.get_scope_id(db), written)
            {
                return Some(Hover {
                    contents: HoverContents::Scalar(MarkedString::from_markdown(format!(
                        "\n```iecst\nNAMESPACE {}\n```\n",
                        hir::hir_ty::display::namespace_spelling(db, ns_path)
                    ))),
                    range: None,
                });
            }
        }
        let mut hover = ty.hover(db, offset)?;
        guard_same_file(db, &mut hover, ty, self.get_scope_id(db).file(db));
        Some(hover)
    }
}

impl<'db> HoverHandler<'db> for Expr<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let ty = self.infer(db);
        let mut hover = ty.hover(db, offset)?;
        guard_same_file(db, &mut hover, ty, self.get_scope_id(db).file(db));
        Some(hover)
    }
}

impl<'db> HoverHandler<'db> for VariableAccess<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let ty = self.infer(db);
        let mut hover = ty.hover(db, offset)?;
        guard_same_file(db, &mut hover, ty, self.get_scope_id(db).file(db));
        Some(hover)
    }
}

impl<'db> HoverHandler<'db> for ParamAssign<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let ty = self.infer(db);
        let mut hover = ty.hover(db, offset)?;
        guard_same_file(db, &mut hover, ty, self.get_scope_id(db).file(db));
        Some(hover)
    }
}

impl<'db> HoverHandler<'db> for Using<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let mut accumulated_path = vec![];

        for (index, fragment) in self
            .path(db)
            .path_with_case
            .fragments(db)
            .iter()
            .enumerate()
        {
            let span = self
                .path(db)
                .get_fragment_ast_node(db, index)
                .get_range()
                .to_owned();
            accumulated_path.push(fragment.text(db).to_string());

            if offset >= span.start_byte && offset <= span.end_byte {
                let full_path = accumulated_path.join(".");
                return Some(Hover {
                    contents: HoverContents::Scalar(MarkedString::from_markdown(format!(
                        r#"
```iecst
(USING) NAMESPACE {}
```
"#,
                        full_path
                    ))),
                    range: None,
                });
            }
        }

        None
    }
}

impl<'db> HoverHandler<'db> for Spec<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        if let SpecKind::Target(target) = self.kind(db)
            && let Some(path) = &target.path.namespace
        {
            let mut accumulated_path = vec![];

            for (index, fragment) in path.path_with_case.fragments(db).iter().enumerate() {
                let span = path.get_fragment_ast_node(db, index).get_range().to_owned();
                accumulated_path.push(fragment.text(db).to_string());

                if offset >= span.start_byte && offset <= span.end_byte {
                    let full_path = accumulated_path.join(".");
                    return Some(Hover {
                        contents: HoverContents::Scalar(MarkedString::from_markdown(format!(
                            r#"
```iecst
NAMESPACE {}
```
"#,
                            full_path
                        ))),
                        range: None,
                    });
                }
            }
        }

        let ty = self.infer(db);
        let mut hover = ty.hover(db, offset)?;
        guard_same_file(db, &mut hover, ty, self.get_scope_id(db).file(db));
        Some(hover)
    }
}

impl<'db> HoverHandler<'db> for Type<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        match self {
            Type::CallableType(cl) | Type::ReturnValue((cl, _)) => {
                cl.hover(db, cl.get_name_span(db).start_byte)
            }
            Type::Program(p) => p.hover(db, p.get_name_span(db).start_byte),
            Type::Function(f) => Pou::Function(*f).hover(db, f.get_name_span(db).start_byte),
            Type::FunctionBlock(f) => {
                Pou::FunctionBlock(*f).hover(db, f.get_name_span(db).start_byte)
            }
            Type::Class(f) => Pou::Class(*f).hover(db, f.get_name_span(db).start_byte),
            Type::Interface(f) => Pou::Interface(*f).hover(db, f.get_name_span(db).start_byte),
            Type::DataType(f) => Pou::DataType(*f).hover(db, f.get_name_span(db).start_byte),
            Type::StructElement(st) => st.hover(db, offset),
            Type::MethodDecl(m) => m.hover(db, offset),
            Type::Variable((var, _multibits)) => var.hover(db, offset),
            Type::DirectVariable((dv, _multibits)) => dv.hover(db, offset),
            _ => Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: {
                        format!(
                            r#"
```iecst
{}
```"#,
                            self.full_type_name(db)
                        )
                    },
                }),
                range: None,
            }),
        }
    }
}

impl<'db> HoverHandler<'db> for DirectVariable<'db> {
    /// What an address is: its area and width, the wider address it is part
    /// of or the addresses it shares bytes with, and the declarations located
    /// at it.
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, _offset: usize) -> Option<Hover> {
        use hir::hir_def::pous::variable::{LocatedAddress, LocationArea};
        use hir::hir_ty::index_graphs::{located_declarations_at, located_neighbors, located_view};

        let written = self.to_address(db);
        let area = match self.area(db) {
            Some(LocationArea::Input) => "Input",
            Some(LocationArea::Output) => "Output",
            Some(LocationArea::Marker) => "Memory",
            None => return None,
        };
        let declared = |var: &VariableDecl<'db>| {
            format!(
                "`{} : {}`",
                var.name_with_case(db).text(db),
                var.spec(db).infer(db).type_name(db)
            )
        };

        let mut code = written.clone();
        let mut lines = vec![];
        match LocatedAddress::of(db, *self) {
            Some(address) => {
                let bits = address.width as u32;
                code = format!(
                    "{written} : {}",
                    match bits {
                        1 => "BOOL",
                        8 => "BYTE",
                        16 => "WORD",
                        32 => "DWORD",
                        _ => "LWORD",
                    }
                );
                lines.push(format!(
                    "{area}, {bits} bit{}.",
                    if bits == 1 { "" } else { "s" }
                ));
                if let Some(view) = located_view(db, &address) {
                    let part = match bits {
                        1 => format!("Bit {}", view.shift),
                        _ => format!("Bits {} to {}", view.shift, view.shift + bits - 1),
                    };
                    let owner: Vec<String> = located_declarations_at(db, &view.owner)
                        .iter()
                        .map(declared)
                        .collect();
                    lines.push(match owner.is_empty() {
                        true => format!("{part} of `{}`.", view.owner.text),
                        false => format!("{part} of `{}` ({}).", view.owner.text, owner.join(", ")),
                    });
                }
                let shared: Vec<String> = located_neighbors(db, &address)
                    .map(|other| {
                        let at: Vec<String> = located_declarations_at(db, other)
                            .iter()
                            .map(declared)
                            .collect();
                        match at.is_empty() {
                            true => format!("`{}`", other.text),
                            false => format!("`{}` ({})", other.text, at.join(", ")),
                        }
                    })
                    .collect();
                if !shared.is_empty() {
                    lines.push(format!("Shares bytes with {}.", shared.join(" and ")));
                }
                let here: Vec<String> = located_declarations_at(db, &address)
                    .iter()
                    .map(declared)
                    .collect();
                if !here.is_empty() {
                    lines.push(format!("Declared here: {}.", here.join(", ")));
                }
            }
            None if self.is_area_only(db) => {
                lines.push(format!("{area}, placed by VAR_CONFIG for each instance."));
            }
            None => {}
        }

        let mut value = format!("\n```iecst\n{code}\n```");
        if !lines.is_empty() {
            value.push_str("\n---\n");
            value.push_str(&lines.join("\n\n"));
        }
        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value,
            }),
            range: hir::denormalize(db, self.get_scope_id(db).file(db), &self.get_span(db)),
        })
    }
}

impl<'db> HoverHandler<'db> for CallableType<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        match self {
            CallableType::Function(f) => Pou::Function(*f).hover(db, offset),
            CallableType::FunctionBlock(fb) => Pou::FunctionBlock(*fb).hover(db, offset),
            CallableType::MethodDecl(m) => m.hover(db, offset),
        }
    }
}

impl<'db> HoverHandler<'db> for ConfigDecl<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let name_span = self.get_name_span(db);
        if offset < name_span.start_byte || offset >= name_span.end_byte {
            return None;
        }

        let name = self.name_with_case(db).text(db);
        Some(Hover {
            contents: HoverContents::Scalar(MarkedString::from_markdown(format!(
                "\n```iecst\nCONFIGURATION {name}\n```\n"
            ))),
            range: Some(
                hir::denormalize(db, self.get_scope_id(db).file(db), &name_span)
                    .unwrap_or_default(),
            ),
        })
    }
}

impl<'db> HoverHandler<'db> for ResourceDecl<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let name_span = self.name(db).get_span(db);
        if offset < name_span.start_byte || offset >= name_span.end_byte {
            return None;
        }

        let name = self.name(db).with_case.text(db);
        let resource_type = self.resource_type_name(db).text(db);
        Some(Hover {
            contents: HoverContents::Scalar(MarkedString::from_markdown(format!(
                "\n```iecst\nRESOURCE {name} ON {resource_type}\n```\n"
            ))),
            range: Some(
                hir::denormalize(db, self.get_scope_id(db).file(db), &name_span)
                    .unwrap_or_default(),
            ),
        })
    }
}

impl<'db> HoverHandler<'db> for TaskConfig<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        let name_span = self.name(db).get_span(db);
        if offset < name_span.start_byte || offset >= name_span.end_byte {
            return None;
        }

        let name = self.name(db).with_case.text(db);
        let priority = self
            .priority(db)
            .map(|p| p.text(db).to_string())
            .unwrap_or_else(|| "?".to_string());
        Some(Hover {
            contents: HoverContents::Scalar(MarkedString::from_markdown(format!(
                "\n```iecst\nTASK {name} (PRIORITY := {priority})\n```\n"
            ))),
            range: Some(
                hir::denormalize(db, self.get_scope_id(db).file(db), &name_span)
                    .unwrap_or_default(),
            ),
        })
    }
}

impl<'db> HoverHandler<'db> for ProgConfig<'db> {
    fn hover(&'db self, db: &'db dyn WorkspaceDataBase, offset: usize) -> Option<Hover> {
        // Check if cursor is on the WITH <task> reference
        if let Some(task_ref) = self.task(db) {
            let span = task_ref.get_span(db);
            if offset >= span.start_byte && offset < span.end_byte {
                if let ScopeKind::Config(config) = get_scope(db, self.scope_id(db)).kind
                    && let Some(task) = infer_config_result(db, config).task_of_prog.get(self)
                {
                    return task.hover(db, task.name(db).get_span(db).start_byte);
                }
                return None;
            }
        }
        // On the task a function block runs under: `fb1 WITH FAST`.
        if let Some(task) = crate::hir_node::element_task_at(db, *self, offset) {
            return task.hover(db, task.name(db).get_span(db).start_byte);
        }

        let name_span = self.name(db).get_span(db);
        if offset < name_span.start_byte || offset >= name_span.end_byte {
            return None;
        }

        let name = self.name(db).with_case.text(db);
        let prog_type = match self.prog_type(db).kind(db) {
            SpecKind::Target(t) => t.path.target.with_case.text(db).to_string(),
            _ => "?".to_string(),
        };
        let task_part = match self.task(db) {
            Some(task) => format!(" WITH {}", task.with_case.text(db)),
            None => String::new(),
        };
        Some(Hover {
            contents: HoverContents::Scalar(MarkedString::from_markdown(format!(
                "\n```iecst\nPROGRAM {name}{task_part} : {prog_type}\n```\n"
            ))),
            range: Some(
                hir::denormalize(db, self.get_scope_id(db).file(db), &name_span)
                    .unwrap_or_default(),
            ),
        })
    }
}
