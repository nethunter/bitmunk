use std::collections::{HashMap, HashSet, VecDeque};

use bitmunk_ast::{
    AttrArg, Attribute, BinOp, Block, EnumDecl, Expr, FnDecl, FnSig, Item, Literal, MatchArm,
    Pattern, PatternFields, Stmt, StructDecl, TaggedInterpPart, TraitDecl, TypeAliasDecl,
    TypeExpr, UnaryOp, VariantFields,
};
use indexmap::IndexMap;

use crate::diagnostics::Diagnostics;
use crate::{
    sanitize_ident, CheckedEnum, CheckedField, CheckedFunction, CheckedModule, CheckedParam,
    CheckedStruct, CheckedTest, CheckedType, CheckedTypeAlias, CheckedVariant, CovSiteInfo,
};

#[derive(Debug, Clone)]
struct LocalBinding {
    ty: CheckedType,
    is_tainted: bool,
    is_secret: bool,
}

#[derive(Debug, Clone)]
struct ExprInfo {
    ty: CheckedType,
    is_tainted: bool,
    is_secret: bool,
}

impl ExprInfo {
    fn pure(ty: CheckedType) -> Self {
        let is_tainted = ty.is_untrusted();
        let is_secret = ty.is_secret();
        Self {
            ty,
            is_tainted,
            is_secret,
        }
    }

    fn unknown() -> Self {
        Self::pure(CheckedType::Unknown)
    }
}

#[derive(Debug, Clone)]
struct PendingFnBody {
    fn_key: String,
    file: String,
    uses_caps: Vec<String>,
    params: Vec<(String, CheckedType)>,
    ret_type: CheckedType,
    requires: Vec<Expr>,
    ensures: Vec<Expr>,
    body: Block,
}

#[derive(Debug, Clone)]
struct MonoRequest {
    kind: MonoKind,
    base_name: String,
    type_args: Vec<CheckedType>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MonoKind {
    Struct,
    Enum,
    Fn,
}

pub struct TypeCheckOutput {
    pub structs: IndexMap<String, CheckedStruct>,
    pub enums: IndexMap<String, CheckedEnum>,
    pub type_aliases: IndexMap<String, CheckedTypeAlias>,
    pub traits: IndexMap<String, TraitDecl>,
    pub functions: IndexMap<String, CheckedFunction>,
    pub tests: Vec<CheckedTest>,
    pub uses_ai: bool,
    pub cov_sites: Vec<CovSiteInfo>,
}

pub fn check_modules(modules: &[CheckedModule], diags: &mut Diagnostics) -> TypeCheckOutput {
    let mut checker = TypeChecker::new();
    checker.collect_declarations(modules, diags);
    checker.detect_recursive_enums();
    checker.check_all_where_clauses(diags);
    checker.check_trait_impls(diags);
    checker.check_all_bodies(diags);
    checker.process_monomorph_queue(diags);
    checker.build_cov_sites();

    TypeCheckOutput {
        structs: checker.structs,
        enums: checker.enums,
        type_aliases: checker.type_aliases,
        traits: checker.traits,
        functions: checker.functions,
        tests: checker.tests,
        uses_ai: checker.uses_ai,
        cov_sites: checker.cov_sites,
    }
}

struct TypeChecker {
    structs: IndexMap<String, CheckedStruct>,
    struct_decls: IndexMap<String, (String, String, StructDecl)>,
    enums: IndexMap<String, CheckedEnum>,
    enum_decls: IndexMap<String, (String, String, EnumDecl)>,
    type_aliases: IndexMap<String, CheckedTypeAlias>,
    type_alias_decls: IndexMap<String, (String, String, TypeAliasDecl)>,
    traits: IndexMap<String, TraitDecl>,
    functions: IndexMap<String, CheckedFunction>,
    fn_decls: IndexMap<String, (String, String, Vec<String>, FnDecl)>,
    impl_blocks: Vec<(String, String, Vec<String>, bitmunk_ast::ImplDecl)>,
    tests: Vec<CheckedTest>,
    pending_bodies: Vec<PendingFnBody>,
    mono_queue: VecDeque<MonoRequest>,
    mono_seen: HashSet<String>,
    uses_ai: bool,
    cov_sites: Vec<CovSiteInfo>,
    /// Map from function key -> raw callee names encountered during checking.
    fn_calls: HashMap<String, Vec<String>>,
    /// Map from module name -> module uses_caps.
    module_caps: HashMap<String, Vec<String>>,
    /// Currently type-checked function key (for recording calls).
    current_fn_key: Option<String>,
}

impl TypeChecker {
    fn new() -> Self {
        Self {
            structs: IndexMap::new(),
            struct_decls: IndexMap::new(),
            enums: IndexMap::new(),
            enum_decls: IndexMap::new(),
            type_aliases: IndexMap::new(),
            type_alias_decls: IndexMap::new(),
            traits: IndexMap::new(),
            functions: IndexMap::new(),
            fn_decls: IndexMap::new(),
            impl_blocks: Vec::new(),
            tests: Vec::new(),
            pending_bodies: Vec::new(),
            mono_queue: VecDeque::new(),
            mono_seen: HashSet::new(),
            uses_ai: false,
            cov_sites: Vec::new(),
            fn_calls: HashMap::new(),
            module_caps: HashMap::new(),
            current_fn_key: None,
        }
    }

    fn collect_declarations(&mut self, modules: &[CheckedModule], diags: &mut Diagnostics) {
        // Pass 1: register raw declarations so forward references resolve cleanly.
        for m in modules {
            self.module_caps.insert(m.name.clone(), m.uses_caps.clone());
            for item in &m.ast.items {
                match item {
                    Item::Struct(s) => {
                        self.struct_decls
                            .insert(s.name.clone(), (m.name.clone(), m.file.clone(), s.clone()));
                    }
                    Item::Enum(e) => {
                        self.enum_decls
                            .insert(e.name.clone(), (m.name.clone(), m.file.clone(), e.clone()));
                    }
                    Item::TypeAlias(ta) => {
                        self.type_alias_decls
                            .insert(ta.name.clone(), (m.name.clone(), m.file.clone(), ta.clone()));
                    }
                    Item::Trait(tr) => {
                        self.traits.insert(tr.name.clone(), tr.clone());
                    }
                    Item::Impl(im) => {
                        self.impl_blocks.push((
                            m.name.clone(),
                            m.file.clone(),
                            m.uses_caps.clone(),
                            im.clone(),
                        ));
                    }
                    Item::Fn(f) => {
                        self.fn_decls.insert(
                            f.sig.name.clone(),
                            (m.name.clone(), m.file.clone(), m.uses_caps.clone(), f.clone()),
                        );
                    }
                    Item::ExternBlock(_) | Item::Test(_) | Item::Import(_) => {}
                }
            }
        }

        // Pass 2: resolve type aliases, structs, enums.
        let alias_keys: Vec<String> = self.type_alias_decls.keys().cloned().collect();
        for name in alias_keys {
            let (mod_name, file, ta) = self.type_alias_decls[&name].clone();
            let tp_names: Vec<String> = ta.type_params.iter().map(|t| t.name.clone()).collect();
            let target = self.resolve_type_expr(&ta.target, &tp_names, &file, diags);
            self.type_aliases.insert(
                name.clone(),
                CheckedTypeAlias {
                    name,
                    module: mod_name,
                    file,
                    is_pub: ta.is_pub,
                    type_params: tp_names,
                    target,
                    raw_target: ta.target,
                    where_clause: ta.where_clause,
                    attrs: ta.attrs,
                    span: ta.span,
                },
            );
        }

        let struct_keys: Vec<String> = self.struct_decls.keys().cloned().collect();
        for name in struct_keys {
            let (mod_name, file, s) = self.struct_decls[&name].clone();
            let tp_names: Vec<String> = s.type_params.iter().map(|t| t.name.clone()).collect();
            let mut fields = Vec::with_capacity(s.fields.len());
            for f in &s.fields {
                let ty = self.resolve_type_expr(&f.ty, &tp_names, &file, diags);
                fields.push(CheckedField {
                    name: f.name.clone(),
                    ty,
                    raw_ty: f.ty.clone(),
                    is_pub: f.is_pub,
                    is_boxed: false,
                    desc: extract_desc(&f.attrs),
                    span: f.span,
                });
            }
            self.structs.insert(
                name.clone(),
                CheckedStruct {
                    name: name.clone(),
                    base_name: name,
                    module: mod_name,
                    file,
                    is_pub: s.is_pub,
                    type_params: tp_names,
                    type_args: Vec::new(),
                    fields,
                    where_clause: s.where_clause,
                    desc: extract_desc(&s.attrs),
                    attrs: s.attrs,
                    span: s.span,
                },
            );
        }

        let enum_keys: Vec<String> = self.enum_decls.keys().cloned().collect();
        for name in enum_keys {
            let (mod_name, file, e) = self.enum_decls[&name].clone();
            let tp_names: Vec<String> = e.type_params.iter().map(|t| t.name.clone()).collect();
            let mut variants = Vec::with_capacity(e.variants.len());
            let mut all_unit = true;
            for v in &e.variants {
                let (fields, is_tuple, is_struct) = match &v.fields {
                    VariantFields::Unit => (Vec::new(), false, false),
                    VariantFields::Tuple(tys) => {
                        all_unit = false;
                        let fs = tys
                            .iter()
                            .enumerate()
                            .map(|(idx, te)| CheckedField {
                                name: idx.to_string(),
                                ty: self.resolve_type_expr(te, &tp_names, &file, diags),
                                raw_ty: te.clone(),
                                is_pub: true,
                                is_boxed: false,
                                desc: None,
                                span: te.span(),
                            })
                            .collect();
                        (fs, true, false)
                    }
                    VariantFields::Struct(decls) => {
                        all_unit = false;
                        let fs = decls
                            .iter()
                            .map(|d| CheckedField {
                                name: d.name.clone(),
                                ty: self.resolve_type_expr(&d.ty, &tp_names, &file, diags),
                                raw_ty: d.ty.clone(),
                                is_pub: d.is_pub,
                                is_boxed: false,
                                desc: extract_desc(&d.attrs),
                                span: d.span,
                            })
                            .collect();
                        (fs, false, true)
                    }
                };
                variants.push(CheckedVariant {
                    name: v.name.clone(),
                    desc: extract_desc(&v.attrs),
                    fields,
                    is_tuple,
                    is_struct,
                    has_boxed_field: false,
                    span: v.span,
                });
            }
            let is_finite = all_unit && (2..=255).contains(&variants.len());
            self.enums.insert(
                name.clone(),
                CheckedEnum {
                    name: name.clone(),
                    base_name: name,
                    module: mod_name,
                    file,
                    is_pub: e.is_pub,
                    is_recursive: false,
                    is_finite_decide_type: is_finite,
                    type_params: tp_names,
                    type_args: Vec::new(),
                    variants,
                    where_clause: e.where_clause,
                    desc: extract_desc(&e.attrs),
                    attrs: e.attrs,
                    span: e.span,
                },
            );
        }

        // Pass 3: register extern blocks, free functions, impl methods, and tests.
        for m in modules {
            for item in &m.ast.items {
                match item {
                    Item::ExternBlock(ext) => {
                        for sig in &ext.fns {
                            self.register_extern_fn(sig, &ext.abi, &m.name, &m.file, diags);
                        }
                    }
                    Item::Fn(f) => {
                        self.register_fn(f, &m.name, &m.file, &m.uses_caps, None, None, diags);
                    }
                    Item::Impl(im) => {
                        let owner = type_expr_head_name(&im.target);
                        let trait_name = im.trait_name.as_ref().map(type_expr_head_name);
                        for method in &im.methods {
                            self.register_fn(
                                method,
                                &m.name,
                                &m.file,
                                &m.uses_caps,
                                Some(owner.clone()),
                                trait_name.clone(),
                                diags,
                            );
                        }
                    }
                    Item::Test(t) => {
                        let is_live_ai = t.attrs.iter().any(|a| a.name == "live_ai");
                        self.tests.push(CheckedTest {
                            name: t.name.clone(),
                            module: m.name.clone(),
                            file: m.file.clone(),
                            is_live_ai,
                            attrs: t.attrs.clone(),
                            mocks: t.mocks.clone(),
                            body: t.body.clone(),
                            ast: t.clone(),
                            span: t.span,
                            uses_caps: m.uses_caps.clone(),
                        });
                    }
                    _ => {}
                }
            }
        }
    }

    fn register_extern_fn(
        &mut self,
        sig: &FnSig,
        abi: &str,
        module: &str,
        file: &str,
        diags: &mut Diagnostics,
    ) {
        let tp_names: Vec<String> = sig.type_params.iter().map(|t| t.name.clone()).collect();
        let params = sig
            .params
            .iter()
            .map(|p| CheckedParam {
                name: p.name.clone(),
                ty: self.resolve_type_expr(&p.ty, &tp_names, file, diags),
                raw_ty: p.ty.clone(),
                is_self: p.is_self,
                span: p.span,
            })
            .collect();
        let ret_type = sig
            .ret_type
            .as_ref()
            .map(|t| self.resolve_type_expr(t, &tp_names, file, diags))
            .unwrap_or(CheckedType::Unit);
        let name = sig.name.clone();
        self.functions.insert(
            name.clone(),
            CheckedFunction {
                name: name.clone(),
                base_name: name.clone(),
                qualified_name: format!("{module}::{name}"),
                module: module.to_string(),
                file: file.to_string(),
                is_pub: sig.is_pub,
                is_extern: true,
                extern_abi: Some(abi.to_string()),
                is_method: false,
                owner_type: None,
                trait_name: None,
                type_params: tp_names,
                type_args: Vec::new(),
                params,
                ret_type,
                raw_ret_type: sig.ret_type.clone(),
                requires: sig.requires.clone(),
                ensures: sig.ensures.clone(),
                uses_caps: vec!["ffi".to_string()],
                attrs: sig.attrs.clone(),
                structural_hash: 0,
                ast: None,
                extern_sig: Some(sig.clone()),
                span: sig.span,
                end_line: sig.span.line,
                line_count: 1,
                calls: Vec::new(),
                called_by_tests: false,
                reachable_from_main: false,
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn register_fn(
        &mut self,
        f: &FnDecl,
        module: &str,
        file: &str,
        uses_caps: &[String],
        owner_type: Option<String>,
        trait_name: Option<String>,
        diags: &mut Diagnostics,
    ) {
        let is_method = owner_type.is_some();
        let fn_key = if let Some(ref owner) = owner_type {
            format!("{}__{}", sanitize_ident(owner), f.sig.name)
        } else {
            f.sig.name.clone()
        };

        let tp_names: Vec<String> = f.sig.type_params.iter().map(|t| t.name.clone()).collect();
        let owner_ty = owner_type.as_ref().map(|o| self.resolve_named_type(o, &[]));
        let mut params = Vec::with_capacity(f.sig.params.len());
        let mut body_params = Vec::with_capacity(f.sig.params.len());

        for p in &f.sig.params {
            let ty = if p.is_self {
                owner_ty.clone().unwrap_or(CheckedType::Unknown)
            } else {
                self.resolve_type_expr(&p.ty, &tp_names, file, diags)
            };
            params.push(CheckedParam {
                name: p.name.clone(),
                ty: ty.clone(),
                raw_ty: p.ty.clone(),
                is_self: p.is_self,
                span: p.span,
            });
            body_params.push((p.name.clone(), ty));
        }

        let ret_type = f
            .sig
            .ret_type
            .as_ref()
            .map(|t| self.resolve_type_expr(t, &tp_names, file, diags))
            .unwrap_or(CheckedType::Unit);

        let end_line = estimate_block_end_line(&f.body, f.span.line);
        let line_count = (end_line.saturating_sub(f.span.line) + 1) as usize;
        let hash = bitmunk_ast::structural_hash(f);

        self.functions.insert(
            fn_key.clone(),
            CheckedFunction {
                name: fn_key.clone(),
                base_name: f.sig.name.clone(),
                qualified_name: format!("{module}::{fn_key}"),
                module: module.to_string(),
                file: file.to_string(),
                is_pub: f.sig.is_pub,
                is_extern: false,
                extern_abi: None,
                is_method,
                owner_type,
                trait_name,
                type_params: tp_names.clone(),
                type_args: Vec::new(),
                params,
                ret_type: ret_type.clone(),
                raw_ret_type: f.sig.ret_type.clone(),
                requires: f.sig.requires.clone(),
                ensures: f.sig.ensures.clone(),
                uses_caps: uses_caps.to_vec(),
                attrs: f.sig.attrs.clone(),
                structural_hash: hash,
                ast: Some(f.clone()),
                extern_sig: None,
                span: f.span,
                end_line,
                line_count,
                calls: Vec::new(),
                called_by_tests: false,
                reachable_from_main: false,
            },
        );

        // Only typecheck concrete bodies immediately; generic bodies are checked when monomorphized
        // (and also checked in generic context so obvious capability/taint bugs are still caught).
        self.pending_bodies.push(PendingFnBody {
            fn_key,
            file: file.to_string(),
            uses_caps: uses_caps.to_vec(),
            params: body_params,
            ret_type,
            requires: f.sig.requires.clone(),
            ensures: f.sig.ensures.clone(),
            body: f.body.clone(),
        });
    }

    fn resolve_type_expr(
        &mut self,
        te: &TypeExpr,
        type_params: &[String],
        file: &str,
        diags: &mut Diagnostics,
    ) -> CheckedType {
        match te {
            TypeExpr::Unit(_) => CheckedType::Unit,
            TypeExpr::List { elem, .. } => {
                let inner = self.resolve_type_expr(elem, type_params, file, diags);
                CheckedType::List(Box::new(inner))
            }
            TypeExpr::Tuple { elems, .. } => {
                let resolved = elems
                    .iter()
                    .map(|e| self.resolve_type_expr(e, type_params, file, diags))
                    .collect();
                CheckedType::Tuple(resolved)
            }
            TypeExpr::Fn { params, ret, .. } => {
                let ps = params
                    .iter()
                    .map(|p| self.resolve_type_expr(p, type_params, file, diags))
                    .collect();
                let r = self.resolve_type_expr(ret, type_params, file, diags);
                CheckedType::Fn {
                    params: ps,
                    ret: Box::new(r),
                }
            }
            TypeExpr::ConstInt { value, .. } => CheckedType::Score {
                min: *value as i64,
                max: *value as i64,
            },
            TypeExpr::Range { start, end, .. } => CheckedType::Score {
                min: *start as i64,
                max: *end as i64,
            },
            TypeExpr::Named { path, args, span } => {
                let last = path.last().map(|s| s.as_str()).unwrap_or("");
                if path.len() == 1 && args.is_empty() && type_params.iter().any(|tp| tp == last) {
                    return CheckedType::TypeParam(last.to_string());
                }
                match last {
                    "Int" | "i64" => CheckedType::Int,
                    "Float" | "f64" => CheckedType::Float,
                    "Decimal" => CheckedType::Decimal,
                    "Bool" => CheckedType::Bool,
                    "Byte" | "u8" => CheckedType::Byte,
                    "Char" => CheckedType::Char,
                    "Unit" => CheckedType::Unit,
                    "Duration" => CheckedType::Duration,
                    "Instant" => CheckedType::Instant,
                    "Uuid" => CheckedType::Uuid,
                    "Str" => CheckedType::Str,
                    "Bytes" => CheckedType::Bytes,
                    "StrBuf" => CheckedType::StrBuf,
                    "ByteBuf" => CheckedType::ByteBuf,
                    "Json" => CheckedType::Json,
                    "Interp" => CheckedType::Interp,
                    "List" => {
                        let inner = args
                            .first()
                            .map(|a| self.resolve_type_expr(a, type_params, file, diags))
                            .unwrap_or(CheckedType::Unknown);
                        CheckedType::List(Box::new(inner))
                    }
                    "Set" => {
                        let inner = args
                            .first()
                            .map(|a| self.resolve_type_expr(a, type_params, file, diags))
                            .unwrap_or(CheckedType::Unknown);
                        CheckedType::Set(Box::new(inner))
                    }
                    "Map" => {
                        let k = args
                            .first()
                            .map(|a| self.resolve_type_expr(a, type_params, file, diags))
                            .unwrap_or(CheckedType::Str);
                        let v = args
                            .get(1)
                            .map(|a| self.resolve_type_expr(a, type_params, file, diags))
                            .unwrap_or(CheckedType::Unknown);
                        CheckedType::Map(Box::new(k), Box::new(v))
                    }
                    "Option" => {
                        let inner = args
                            .first()
                            .map(|a| self.resolve_type_expr(a, type_params, file, diags))
                            .unwrap_or(CheckedType::Unknown);
                        CheckedType::Option(Box::new(inner))
                    }
                    "Result" => {
                        let ok = args
                            .first()
                            .map(|a| self.resolve_type_expr(a, type_params, file, diags))
                            .unwrap_or(CheckedType::Unit);
                        let err = args
                            .get(1)
                            .map(|a| self.resolve_type_expr(a, type_params, file, diags))
                            .unwrap_or(CheckedType::Str);
                        CheckedType::Result(Box::new(ok), Box::new(err))
                    }
                    "Untrusted" => {
                        let inner = args
                            .first()
                            .map(|a| self.resolve_type_expr(a, type_params, file, diags))
                            .unwrap_or(CheckedType::Str);
                        CheckedType::Untrusted(Box::new(inner))
                    }
                    "Secret" => {
                        let inner = args
                            .first()
                            .map(|a| self.resolve_type_expr(a, type_params, file, diags))
                            .unwrap_or(CheckedType::Str);
                        CheckedType::Secret(Box::new(inner))
                    }
                    "Decision" => {
                        let inner = args
                            .first()
                            .map(|a| self.resolve_type_expr(a, type_params, file, diags))
                            .unwrap_or(CheckedType::Bool);
                        CheckedType::Decision(Box::new(inner))
                    }
                    "Score" => {
                        if args.len() == 2 {
                            let min = extract_const_int(&args[0]);
                            let max = extract_const_int(&args[1]);
                            if let (Some(mn), Some(mx)) = (min, max) {
                                CheckedType::Score { min: mn, max: mx }
                            } else {
                                diags.error(
                                    "E_INVALID_DECIDE_TYPE",
                                    "Score<MIN, MAX> requires integer literal bounds",
                                    file,
                                    span.line,
                                    span.col,
                                );
                                CheckedType::Unknown
                            }
                        } else if args.len() == 1 {
                            if let TypeExpr::Range { start, end, .. } = &args[0] {
                                CheckedType::Score {
                                    min: *start as i64,
                                    max: *end as i64,
                                }
                            } else {
                                diags.error(
                                    "E_INVALID_DECIDE_TYPE",
                                    "Score expects two bounds: Score<MIN, MAX>",
                                    file,
                                    span.line,
                                    span.col,
                                );
                                CheckedType::Unknown
                            }
                        } else {
                            diags.error(
                                "E_INVALID_DECIDE_TYPE",
                                "Score expects two integer bounds: Score<MIN, MAX>",
                                file,
                                span.line,
                                span.col,
                            );
                            CheckedType::Unknown
                        }
                    }
                    "Self" => CheckedType::Unknown,
                    _ => {
                        let resolved_args: Vec<CheckedType> = args
                            .iter()
                            .map(|a| self.resolve_type_expr(a, type_params, file, diags))
                            .collect();
                        let concrete = !resolved_args.iter().any(contains_type_param);

                        if self.struct_decls.contains_key(last) {
                            if !resolved_args.is_empty() && concrete {
                                self.enqueue_mono(MonoKind::Struct, last, &resolved_args);
                            }
                            CheckedType::Struct {
                                name: last.to_string(),
                                args: resolved_args,
                            }
                        } else if self.enum_decls.contains_key(last) {
                            if !resolved_args.is_empty() && concrete {
                                self.enqueue_mono(MonoKind::Enum, last, &resolved_args);
                            }
                            CheckedType::Enum {
                                name: last.to_string(),
                                args: resolved_args,
                            }
                        } else if let Some((_, _, ta)) = self.type_alias_decls.get(last).cloned() {
                            let target = self.resolve_type_expr(&ta.target, &[], file, diags);
                            CheckedType::Alias {
                                name: last.to_string(),
                                target: Box::new(target),
                            }
                        } else {
                            CheckedType::Struct {
                                name: path.join("::"),
                                args: resolved_args,
                            }
                        }
                    }
                }
            }
        }
    }

    fn resolve_named_type(&self, name: &str, args: &[CheckedType]) -> CheckedType {
        if self.enum_decls.contains_key(name) {
            CheckedType::Enum {
                name: name.to_string(),
                args: args.to_vec(),
            }
        } else {
            CheckedType::Struct {
                name: name.to_string(),
                args: args.to_vec(),
            }
        }
    }

    fn enqueue_mono(&mut self, kind: MonoKind, base_name: &str, type_args: &[CheckedType]) {
        if type_args.is_empty() || type_args.iter().any(contains_type_param) {
            return;
        }
        let mangled = format!(
            "{}__{}",
            sanitize_ident(base_name),
            type_args
                .iter()
                .map(|a| a.mangled_name())
                .collect::<Vec<_>>()
                .join("_")
        );
        let key = format!("{kind:?}:{mangled}");
        if self.mono_seen.insert(key) {
            self.mono_queue.push_back(MonoRequest {
                kind,
                base_name: base_name.to_string(),
                type_args: type_args.to_vec(),
            });
        }
    }

    fn process_monomorph_queue(&mut self, diags: &mut Diagnostics) {
        let mut guard = 0usize;
        while let Some(req) = self.mono_queue.pop_front() {
            guard += 1;
            if guard > 512 {
                break;
            }
            let mangled = format!(
                "{}__{}",
                sanitize_ident(&req.base_name),
                req.type_args
                    .iter()
                    .map(|a| a.mangled_name())
                    .collect::<Vec<_>>()
                    .join("_")
            );
            match req.kind {
                MonoKind::Struct => {
                    if let Some((mod_name, file, decl)) =
                        self.struct_decls.get(&req.base_name).cloned()
                    {
                        let subst = build_subst(&decl.type_params, &req.type_args);
                        let tp_names: Vec<String> =
                            decl.type_params.iter().map(|t| t.name.clone()).collect();
                        let mut fields = Vec::with_capacity(decl.fields.len());
                        for f in &decl.fields {
                            let raw = self.resolve_type_expr(&f.ty, &tp_names, &file, diags);
                            let ty = subst_type(&raw, &subst);
                            fields.push(CheckedField {
                                name: f.name.clone(),
                                ty,
                                raw_ty: f.ty.clone(),
                                is_pub: f.is_pub,
                                is_boxed: false,
                                desc: extract_desc(&f.attrs),
                                span: f.span,
                            });
                        }
                        self.structs.insert(
                            mangled.clone(),
                            CheckedStruct {
                                name: mangled,
                                base_name: req.base_name,
                                module: mod_name,
                                file,
                                is_pub: decl.is_pub,
                                type_params: Vec::new(),
                                type_args: req.type_args,
                                fields,
                                where_clause: decl.where_clause,
                                desc: extract_desc(&decl.attrs),
                                attrs: decl.attrs,
                                span: decl.span,
                            },
                        );
                    }
                }
                MonoKind::Enum => {
                    if let Some((mod_name, file, decl)) =
                        self.enum_decls.get(&req.base_name).cloned()
                    {
                        let subst = build_subst(&decl.type_params, &req.type_args);
                        let tp_names: Vec<String> =
                            decl.type_params.iter().map(|t| t.name.clone()).collect();
                        let mut variants = Vec::with_capacity(decl.variants.len());
                        let mut all_unit = true;
                        for v in &decl.variants {
                            let (fields, is_tuple, is_struct) = match &v.fields {
                                VariantFields::Unit => (Vec::new(), false, false),
                                VariantFields::Tuple(tys) => {
                                    all_unit = false;
                                    let fs = tys
                                        .iter()
                                        .enumerate()
                                        .map(|(i, te)| {
                                            let raw =
                                                self.resolve_type_expr(te, &tp_names, &file, diags);
                                            CheckedField {
                                                name: i.to_string(),
                                                ty: subst_type(&raw, &subst),
                                                raw_ty: te.clone(),
                                                is_pub: true,
                                                is_boxed: false,
                                                desc: None,
                                                span: te.span(),
                                            }
                                        })
                                        .collect();
                                    (fs, true, false)
                                }
                                VariantFields::Struct(decls) => {
                                    all_unit = false;
                                    let fs = decls
                                        .iter()
                                        .map(|d| {
                                            let raw = self.resolve_type_expr(
                                                &d.ty, &tp_names, &file, diags,
                                            );
                                            CheckedField {
                                                name: d.name.clone(),
                                                ty: subst_type(&raw, &subst),
                                                raw_ty: d.ty.clone(),
                                                is_pub: d.is_pub,
                                                is_boxed: false,
                                                desc: extract_desc(&d.attrs),
                                                span: d.span,
                                            }
                                        })
                                        .collect();
                                    (fs, false, true)
                                }
                            };
                            variants.push(CheckedVariant {
                                name: v.name.clone(),
                                desc: extract_desc(&v.attrs),
                                fields,
                                is_tuple,
                                is_struct,
                                has_boxed_field: false,
                                span: v.span,
                            });
                        }
                        let is_finite = all_unit && (2..=255).contains(&variants.len());
                        self.enums.insert(
                            mangled.clone(),
                            CheckedEnum {
                                name: mangled,
                                base_name: req.base_name,
                                module: mod_name,
                                file,
                                is_pub: decl.is_pub,
                                is_recursive: false,
                                is_finite_decide_type: is_finite,
                                type_params: Vec::new(),
                                type_args: req.type_args,
                                variants,
                                where_clause: decl.where_clause,
                                desc: extract_desc(&decl.attrs),
                                attrs: decl.attrs,
                                span: decl.span,
                            },
                        );
                    }
                }
                MonoKind::Fn => {
                    if let Some((mod_name, file, uses_caps, decl)) =
                        self.fn_decls.get(&req.base_name).cloned()
                    {
                        let subst = build_subst(&decl.sig.type_params, &req.type_args);
                        let tp_names: Vec<String> =
                            decl.sig.type_params.iter().map(|t| t.name.clone()).collect();
                        let params = decl
                            .sig
                            .params
                            .iter()
                            .map(|p| {
                                let raw = self.resolve_type_expr(&p.ty, &tp_names, &file, diags);
                                CheckedParam {
                                    name: p.name.clone(),
                                    ty: subst_type(&raw, &subst),
                                    raw_ty: p.ty.clone(),
                                    is_self: p.is_self,
                                    span: p.span,
                                }
                            })
                            .collect();
                        let ret_type = decl
                            .sig
                            .ret_type
                            .as_ref()
                            .map(|t| {
                                let raw = self.resolve_type_expr(t, &tp_names, &file, diags);
                                subst_type(&raw, &subst)
                            })
                            .unwrap_or(CheckedType::Unit);
                        let end_line = estimate_block_end_line(&decl.body, decl.span.line);
                        let line_count = (end_line.saturating_sub(decl.span.line) + 1) as usize;
                        self.functions.insert(
                            mangled.clone(),
                            CheckedFunction {
                                name: mangled.clone(),
                                base_name: req.base_name,
                                qualified_name: format!("{mod_name}::{mangled}"),
                                module: mod_name,
                                file,
                                is_pub: decl.sig.is_pub,
                                is_extern: false,
                                extern_abi: None,
                                is_method: false,
                                owner_type: None,
                                trait_name: None,
                                type_params: Vec::new(),
                                type_args: req.type_args,
                                params,
                                ret_type,
                                raw_ret_type: decl.sig.ret_type.clone(),
                                requires: decl.sig.requires.clone(),
                                ensures: decl.sig.ensures.clone(),
                                uses_caps,
                                attrs: decl.sig.attrs.clone(),
                                structural_hash: bitmunk_ast::structural_hash(&decl),
                                ast: Some(decl.clone()),
                                extern_sig: None,
                                span: decl.span,
                                end_line,
                                line_count,
                                calls: Vec::new(),
                                called_by_tests: false,
                                reachable_from_main: false,
                            },
                        );
                    }
                }
            }
        }
        // Re-run recursive enum detection in case monomorphized enums introduced recursion.
        self.detect_recursive_enums();
    }

    fn detect_recursive_enums(&mut self) {
        let enum_names: Vec<String> = self.enums.keys().cloned().collect();
        // Snapshot field types for reachability search.
        let enum_fields: HashMap<String, Vec<Vec<CheckedType>>> = self
            .enums
            .iter()
            .map(|(k, e)| {
                let vs = e
                    .variants
                    .iter()
                    .map(|v| v.fields.iter().map(|f| f.ty.clone()).collect())
                    .collect();
                (k.clone(), vs)
            })
            .collect();
        let struct_fields: HashMap<String, Vec<CheckedType>> = self
            .structs
            .iter()
            .map(|(k, s)| (k.clone(), s.fields.iter().map(|f| f.ty.clone()).collect()))
            .collect();

        for name in enum_names {
            let mut is_rec = false;
            if let Some(variants) = enum_fields.get(&name) {
                let mut boxed_flags: Vec<Vec<bool>> = Vec::with_capacity(variants.len());
                for fields in variants {
                    let mut flags = Vec::with_capacity(fields.len());
                    for ty in fields {
                        let mut visited = HashSet::new();
                        let reaches = type_reaches_enum(
                            ty,
                            &name,
                            &enum_fields,
                            &struct_fields,
                            &mut visited,
                        );
                        if reaches {
                            is_rec = true;
                        }
                        flags.push(reaches);
                    }
                    boxed_flags.push(flags);
                }

                if let Some(en) = self.enums.get_mut(&name) {
                    en.is_recursive = is_rec;
                    for (vi, variant) in en.variants.iter_mut().enumerate() {
                        let mut any_boxed = false;
                        for (fi, field) in variant.fields.iter_mut().enumerate() {
                            if boxed_flags[vi][fi] {
                                field.is_boxed = true;
                                any_boxed = true;
                            }
                        }
                        variant.has_boxed_field = any_boxed;
                    }
                }
            }
        }
    }

    fn check_all_where_clauses(&self, diags: &mut Diagnostics) {
        for ta in self.type_aliases.values() {
            if let Some(ref expr) = ta.where_clause {
                self.check_pure_where_expr(expr, &ta.file, &ta.name, diags);
            }
        }
        for st in self.structs.values() {
            if let Some(ref expr) = st.where_clause {
                self.check_pure_where_expr(expr, &st.file, &st.name, diags);
            }
        }
        for en in self.enums.values() {
            if let Some(ref expr) = en.where_clause {
                self.check_pure_where_expr(expr, &en.file, &en.name, diags);
            }
        }
    }

    fn check_pure_where_expr(
        &self,
        expr: &Expr,
        file: &str,
        owner: &str,
        diags: &mut Diagnostics,
    ) {
        match expr {
            Expr::Decide { span, .. }
            | Expr::Answer { span, .. }
            | Expr::Par { span, .. }
            | Expr::ParMap { span, .. }
            | Expr::Race { span, .. } => {
                diags.push(
                    crate::Diagnostic::error(
                        "E_IMPURE_WHERE",
                        format!("`where` clause on `{owner}` must be pure; AI and concurrency operators are forbidden"),
                        file,
                        span.line,
                        span.col,
                    )
                    .with_symbol(owner)
                    .with_invariant("Refinement predicates must be deterministic and side-effect free.")
                    .with_fix_hint("Use only pure comparisons, arithmetic, boolean logic, and pure helper functions in `where`."),
                );
            }
            Expr::Call {
                callee, args, span, ..
            } => {
                let cname = expr_callee_name(callee);
                if let Some(name) = cname {
                    if is_impure_call_name(&name)
                        || self
                            .functions
                            .get(&name)
                            .is_some_and(|f| f.is_extern || !f.uses_caps.is_empty())
                    {
                        diags.push(
                            crate::Diagnostic::error(
                                "E_IMPURE_WHERE",
                                format!("impure call `{name}` is forbidden inside `where` clause on `{owner}`"),
                                file,
                                span.line,
                                span.col,
                            )
                            .with_symbol(owner)
                            .with_invariant("Refinement predicates must be pure and free of I/O, FFI, or ambient effects.")
                            .with_fix_hint("Remove side-effecting calls from the `where` clause."),
                        );
                    }
                }
                self.check_pure_where_expr(callee, file, owner, diags);
                for a in args {
                    self.check_pure_where_expr(a, file, owner, diags);
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                args,
                span,
                ..
            } => {
                let mod_name = expr_callee_name(receiver).unwrap_or_default();
                let full = if mod_name.is_empty() {
                    method.clone()
                } else {
                    format!("{mod_name}.{method}")
                };
                if is_impure_call_name(&full) || is_impure_call_name(method) {
                    diags.push(
                        crate::Diagnostic::error(
                            "E_IMPURE_WHERE",
                            format!("impure method call `{full}` is forbidden inside `where` clause on `{owner}`"),
                            file,
                            span.line,
                            span.col,
                        )
                        .with_symbol(owner)
                        .with_invariant("Refinement predicates must be pure."),
                    );
                }
                self.check_pure_where_expr(receiver, file, owner, diags);
                for a in args {
                    self.check_pure_where_expr(a, file, owner, diags);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.check_pure_where_expr(lhs, file, owner, diags);
                self.check_pure_where_expr(rhs, file, owner, diags);
            }
            Expr::Unary { expr: inner, .. } => {
                self.check_pure_where_expr(inner, file, owner, diags);
            }
            Expr::Field { object, .. } => {
                self.check_pure_where_expr(object, file, owner, diags);
            }
            Expr::Index { object, index, .. } => {
                self.check_pure_where_expr(object, file, owner, diags);
                self.check_pure_where_expr(index, file, owner, diags);
            }
            Expr::Tuple { elems, .. } | Expr::List { elems, .. } => {
                for e in elems {
                    self.check_pure_where_expr(e, file, owner, diags);
                }
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                self.check_pure_where_expr(cond, file, owner, diags);
                self.check_pure_where_block(then_branch, file, owner, diags);
                if let Some(el) = else_branch {
                    self.check_pure_where_expr(el, file, owner, diags);
                }
            }
            Expr::Block(b) => self.check_pure_where_block(b, file, owner, diags),
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.check_pure_where_expr(scrutinee, file, owner, diags);
                for arm in arms {
                    self.check_pure_where_expr(&arm.body, file, owner, diags);
                }
            }
            Expr::Closure { span, .. } => {
                diags.error(
                    "E_IMPURE_WHERE",
                    format!("closures are not permitted inside `where` clause on `{owner}`"),
                    file,
                    span.line,
                    span.col,
                );
            }
            _ => {}
        }
    }

    fn check_pure_where_block(
        &self,
        block: &Block,
        file: &str,
        owner: &str,
        diags: &mut Diagnostics,
    ) {
        for stmt in &block.stmts {
            match stmt {
                Stmt::Assign { span, .. } | Stmt::Defer { span, .. } => {
                    diags.error(
                        "E_IMPURE_WHERE",
                        format!(
                            "mutation or defer is forbidden inside `where` clause on `{owner}`"
                        ),
                        file,
                        span.line,
                        span.col,
                    );
                }
                Stmt::Let { value, .. } => self.check_pure_where_expr(value, file, owner, diags),
                Stmt::Expr { expr, .. } => self.check_pure_where_expr(expr, file, owner, diags),
                Stmt::Return {
                    value: Some(val), ..
                } => self.check_pure_where_expr(val, file, owner, diags),
                _ => {}
            }
        }
        if let Some(ref tail) = block.tail {
            self.check_pure_where_expr(tail, file, owner, diags);
        }
    }

    fn check_trait_impls(&self, diags: &mut Diagnostics) {
        for (_mod_name, file, _caps, im) in &self.impl_blocks {
            let Some(ref tr_expr) = im.trait_name else {
                continue;
            };
            let tr_name = type_expr_head_name(tr_expr);
            let Some(tr_decl) = self.traits.get(&tr_name) else {
                diags.error(
                    "E_UNDEFINED_SYMBOL",
                    format!("unknown trait `{tr_name}` in impl block"),
                    file,
                    tr_expr.span().line,
                    tr_expr.span().col,
                );
                continue;
            };
            for required in &tr_decl.methods {
                let found = im.methods.iter().any(|m| m.sig.name == required.name);
                if !found {
                    diags.error(
                        "E_TYPE_MISMATCH",
                        format!(
                            "impl `{tr_name}` for `{}` is missing method `{}`",
                            type_expr_head_name(&im.target),
                            required.name
                        ),
                        file,
                        im.span.line,
                        im.span.col,
                    );
                }
            }
        }
    }

    fn check_all_bodies(&mut self, diags: &mut Diagnostics) {
        let bodies = std::mem::take(&mut self.pending_bodies);
        for pb in bodies {
            self.current_fn_key = Some(pb.fn_key.clone());
            let mut env: Vec<HashMap<String, LocalBinding>> = vec![HashMap::new()];
            for (name, ty) in &pb.params {
                env[0].insert(name.clone(), LocalBinding {
                    ty: ty.clone(),
                    is_tainted: ty.is_untrusted(),
                    is_secret: ty.is_secret(),
                });
            }
            for req in &pb.requires {
                self.check_expr(req, &mut env, &pb.uses_caps, &pb.file, false, diags);
            }
            let body_info =
                self.check_block(&pb.body, &mut env, &pb.uses_caps, &pb.file, false, diags);
            let ret_peeled = pb.ret_type.peel_alias();
            if !matches!(
                body_info.ty.peel_alias(),
                CheckedType::Unknown | CheckedType::Never
            ) && !matches!(ret_peeled, CheckedType::Unknown | CheckedType::Unit)
                && !types_compatible(&pb.ret_type, &body_info.ty)
                && !block_always_returns(&pb.body)
            {
                diags.error(
                    "E_TYPE_MISMATCH",
                    format!(
                        "function `{}` returns `{}`, expected `{}`",
                        pb.fn_key,
                        body_info.ty.display_name(),
                        pb.ret_type.display_name()
                    ),
                    &pb.file,
                    pb.body.span.line,
                    pb.body.span.col,
                );
            }
            if !matches!(pb.ret_type.peel_alias(), CheckedType::Unit) {
                env[0].insert(
                    "result".to_string(),
                    LocalBinding {
                        ty: pb.ret_type.clone(),
                        is_tainted: body_info.is_tainted,
                        is_secret: body_info.is_secret,
                    },
                );
            }
            for ens in &pb.ensures {
                self.check_expr(ens, &mut env, &pb.uses_caps, &pb.file, false, diags);
            }
        }
        self.current_fn_key = None;

        // Check test bodies (mocks exempt from ambient AI capability errors).
        let tests = self.tests.clone();
        for t in tests {
            let mut env: Vec<HashMap<String, LocalBinding>> = vec![HashMap::new()];
            for mock in &t.mocks {
                self.check_expr(&mock.handler, &mut env, &t.uses_caps, &t.file, true, diags);
                if matches!(mock.kind, bitmunk_ast::MockKind::Decide) {
                    let ty = self.resolve_type_expr(&mock.target_type, &[], &t.file, diags);
                    self.validate_decide_type(&ty, &t.file, mock.span, diags);
                }
            }
            self.current_fn_key = Some(format!("test::{}", t.name));
            self.check_block(&t.body, &mut env, &t.uses_caps, &t.file, true, diags);
            self.current_fn_key = None;
        }

        // Write collected calls back to CheckedFunction.
        for (fk, calls) in &self.fn_calls {
            if let Some(f) = self.functions.get_mut(fk) {
                let mut deduped = calls.clone();
                deduped.sort();
                deduped.dedup();
                f.calls = deduped;
            }
        }
    }

    fn record_call(&mut self, name: &str) {
        if let Some(ref fk) = self.current_fn_key {
            self.fn_calls
                .entry(fk.clone())
                .or_default()
                .push(name.to_string());
        }
    }

    fn check_block(
        &mut self,
        block: &Block,
        env: &mut Vec<HashMap<String, LocalBinding>>,
        uses_caps: &[String],
        file: &str,
        in_test: bool,
        diags: &mut Diagnostics,
    ) -> ExprInfo {
        env.push(HashMap::new());
        for stmt in &block.stmts {
            self.check_stmt(stmt, env, uses_caps, file, in_test, diags);
        }
        let tail_info = if let Some(ref tail) = block.tail {
            self.check_expr(tail, env, uses_caps, file, in_test, diags)
        } else {
            ExprInfo::pure(CheckedType::Unit)
        };
        env.pop();
        tail_info
    }

    fn check_stmt(
        &mut self,
        stmt: &Stmt,
        env: &mut Vec<HashMap<String, LocalBinding>>,
        uses_caps: &[String],
        file: &str,
        in_test: bool,
        diags: &mut Diagnostics,
    ) {
        match stmt {
            Stmt::Let {
                pattern, ty, value, ..
            } => {
                let val_info = self.check_expr(value, env, uses_caps, file, in_test, diags);
                let declared_ty = ty
                    .as_ref()
                    .map(|t| self.resolve_type_expr(t, &[], file, diags));
                let final_ty = if let Some(ref dt) = declared_ty {
                    if !matches!(
                        val_info.ty.peel_alias(),
                        CheckedType::Unknown | CheckedType::Never
                    ) && !matches!(dt.peel_alias(), CheckedType::Unknown)
                        && !types_compatible(dt, &val_info.ty)
                    {
                        diags.push(
                            crate::Diagnostic::error(
                                "E_TYPE_MISMATCH",
                                format!(
                                    "type mismatch in `let`: expected `{}`, found `{}`",
                                    dt.display_name(),
                                    val_info.ty.display_name()
                                ),
                                file,
                                value.span().line,
                                value.span().col,
                            )
                            .with_invariant("Bitmunk forbids implicit type coercions."),
                        );
                    }
                    dt.clone()
                } else {
                    val_info.ty.clone()
                };
                let tainted = val_info.is_tainted || final_ty.is_untrusted();
                let secret = val_info.is_secret || final_ty.is_secret();
                bind_pattern(
                    pattern,
                    LocalBinding {
                        ty: final_ty,
                        is_tainted: tainted,
                        is_secret: secret,
                    },
                    env,
                    &self.enums,
                );
            }
            Stmt::Assign { target, value, .. } => {
                let lhs = self.check_expr(target, env, uses_caps, file, in_test, diags);
                let rhs = self.check_expr(value, env, uses_caps, file, in_test, diags);
                if !matches!(lhs.ty.peel_alias(), CheckedType::Unknown)
                    && !matches!(rhs.ty.peel_alias(), CheckedType::Unknown | CheckedType::Never)
                    && !types_compatible(&lhs.ty, &rhs.ty)
                {
                    diags.error(
                        "E_TYPE_MISMATCH",
                        format!(
                            "cannot assign `{}` to `{}`",
                            rhs.ty.display_name(),
                            lhs.ty.display_name()
                        ),
                        file,
                        value.span().line,
                        value.span().col,
                    );
                }
                if let Expr::Ident { name, .. } = target {
                    for scope in env.iter_mut().rev() {
                        if let Some(binding) = scope.get_mut(name) {
                            binding.is_tainted = rhs.is_tainted || binding.ty.is_untrusted();
                            binding.is_secret = rhs.is_secret || binding.ty.is_secret();
                            break;
                        }
                    }
                }
            }
            Stmt::Return { value, .. } => {
                if let Some(v) = value {
                    self.check_expr(v, env, uses_caps, file, in_test, diags);
                }
            }
            Stmt::While { cond, body, .. } => {
                let c = self.check_expr(cond, env, uses_caps, file, in_test, diags);
                if !matches!(
                    c.ty.peel_alias(),
                    CheckedType::Bool | CheckedType::Unknown
                ) {
                    diags.error(
                        "E_TYPE_MISMATCH",
                        format!("`while` condition must be `Bool`, found `{}`", c.ty.display_name()),
                        file,
                        cond.span().line,
                        cond.span().col,
                    );
                }
                self.check_block(body, env, uses_caps, file, in_test, diags);
            }
            Stmt::For {
                pattern,
                iter,
                body,
                ..
            } => {
                let it = self.check_expr(iter, env, uses_caps, file, in_test, diags);
                let elem_ty = match it.ty.peel_alias() {
                    CheckedType::List(inner) | CheckedType::Set(inner) => (**inner).clone(),
                    CheckedType::Map(k, v) => {
                        CheckedType::Tuple(vec![(**k).clone(), (**v).clone()])
                    }
                    _ => CheckedType::Unknown,
                };
                env.push(HashMap::new());
                bind_pattern(
                    pattern,
                    LocalBinding {
                        ty: elem_ty.clone(),
                        is_tainted: it.is_tainted || elem_ty.is_untrusted(),
                        is_secret: it.is_secret || elem_ty.is_secret(),
                    },
                    env,
                    &self.enums,
                );
                self.check_block(body, env, uses_caps, file, in_test, diags);
                env.pop();
            }
            Stmt::Break { .. } | Stmt::Continue { .. } => {}
            Stmt::Defer { body, .. } => {
                self.check_block(body, env, uses_caps, file, in_test, diags);
            }
            Stmt::Expr { expr, has_semi, .. } => {
                let info = self.check_expr(expr, env, uses_caps, file, in_test, diags);
                let is_discarded = *has_semi || matches!(expr, Expr::Call { .. } | Expr::MethodCall { .. } | Expr::Decide { .. } | Expr::Answer { .. });
                if is_discarded && (info.ty.is_error_or_option() || (info.ty.is_must_use() && is_value_producing_call(expr))) {
                    let sp = expr.span();
                    diags.push(
                        crate::Diagnostic::error(
                            "E_UNUSED_MUST_USE",
                            format!(
                                "unused return value of type `{}` must be handled",
                                info.ty.display_name()
                            ),
                            file,
                            sp.line,
                            sp.col,
                        )
                        .with_invariant("All non-Unit call results, Option<T>, and Result<T, E> values are must_use.")
                        .with_fix_hint("Bind the result with `let val = ...`, propagate with `?`, or handle it in a `match` expression."),
                    );
                }
            }
        }
    }

    fn check_expr(
        &mut self,
        expr: &Expr,
        env: &mut Vec<HashMap<String, LocalBinding>>,
        uses_caps: &[String],
        file: &str,
        in_test: bool,
        diags: &mut Diagnostics,
    ) -> ExprInfo {
        match expr {
            Expr::Lit { lit, .. } => {
                let ty = match lit {
                    Literal::Int(_) => CheckedType::Int,
                    Literal::Float(_) => CheckedType::Float,
                    Literal::Decimal(_) => CheckedType::Decimal,
                    Literal::Duration(_) => CheckedType::Duration,
                    Literal::Str(_) => CheckedType::Str,
                    Literal::Char(_) => CheckedType::Char,
                    Literal::Bool(_) => CheckedType::Bool,
                };
                ExprInfo::pure(ty)
            }
            Expr::Ident { name, .. } => {
                if let Some(binding) = lookup_local(env, name) {
                    ExprInfo {
                        ty: binding.ty,
                        is_tainted: binding.is_tainted,
                        is_secret: binding.is_secret,
                    }
                } else if self.structs.contains_key(name) {
                    ExprInfo::pure(CheckedType::Struct {
                        name: name.clone(),
                        args: Vec::new(),
                    })
                } else if self.enums.contains_key(name) {
                    ExprInfo::pure(CheckedType::Enum {
                        name: name.clone(),
                        args: Vec::new(),
                    })
                } else if let Some(func) = self.functions.get(name).cloned() {
                    self.record_call(name);
                    ExprInfo::pure(CheckedType::Fn {
                        params: func.params.into_iter().map(|p| p.ty).collect(),
                        ret: Box::new(func.ret_type),
                    })
                } else {
                    ExprInfo::unknown()
                }
            }
            Expr::Path { segments, .. } => {
                if segments.len() == 2 {
                    let type_name = &segments[0];
                    if self.enums.contains_key(type_name) {
                        return ExprInfo::pure(CheckedType::Enum {
                            name: type_name.clone(),
                            args: Vec::new(),
                        });
                    }
                }
                ExprInfo::unknown()
            }
            Expr::TaggedStr { tag: _, parts, span } => {
                for p in parts {
                    if let TaggedInterpPart::Expr(e) = p {
                        let info = self.check_expr(e, env, uses_caps, file, in_test, diags);
                        if info.is_secret || info.ty.is_secret() {
                            diags.push(
                                crate::Diagnostic::error(
                                    "E_SECRET_LEAK",
                                    "cannot interpolate `Secret<T>` inside a tagged string",
                                    file,
                                    span.line,
                                    span.col,
                                )
                                .with_invariant("Secret<T> cannot be converted to text or interpolated outside Secret.expose.")
                                .with_fix_hint("Use `Secret.expose(val, fn(raw) { ... })` with `uses { secret.expose }`."),
                            );
                        }
                    }
                }
                ExprInfo::pure(CheckedType::Interp)
            }
            Expr::Binary { op, lhs, rhs, span } => {
                let l = self.check_expr(lhs, env, uses_caps, file, in_test, diags);
                let r = self.check_expr(rhs, env, uses_caps, file, in_test, diags);

                if matches!(op, BinOp::Add) {
                    // Secret leak via string concatenation
                    if l.is_secret || r.is_secret {
                        diags.error(
                            "E_SECRET_LEAK",
                            "cannot concatenate `Secret<T>` with `+`",
                            file,
                            span.line,
                            span.col,
                        );
                    }
                    // Taint check for raw SQL/shell string concatenation
                    if (l.is_tainted || r.is_tainted)
                        && (looks_like_sql_or_shell(lhs) || looks_like_sql_or_shell(rhs))
                    {
                        diags.push(
                            crate::Diagnostic::error(
                                "E_TAINT_VIOLATION",
                                "raw string concatenation with `Untrusted<Str>` into SQL/shell string is forbidden",
                                file,
                                span.line,
                                span.col,
                            )
                            .with_invariant("Untrusted data must never be concatenated into SQL or shell commands.")
                            .with_fix_hint("Use a tagged safe interpolation (`sql\"...\"` or `sh\"...\"`) or validate with `Untrusted.validate(...)` first."),
                        );
                    }
                }

                // Zero implicit coercions on binary ops
                let lt = l.ty.peel_alias();
                let rt = r.ty.peel_alias();
                let out_ty = match op {
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                        if matches!(lt, CheckedType::Unknown) || matches!(rt, CheckedType::Unknown) {
                            CheckedType::Unknown
                        } else if lt == rt {
                            lt.clone()
                        } else {
                            diags.push(
                                crate::Diagnostic::error(
                                    "E_TYPE_MISMATCH",
                                    format!(
                                        "no implicit coercion for `{op:?}` between `{}` and `{}`",
                                        lt.display_name(),
                                        rt.display_name()
                                    ),
                                    file,
                                    span.line,
                                    span.col,
                                )
                                .with_invariant("Bitmunk forbids implicit numeric or string coercions."),
                            );
                            CheckedType::Unknown
                        }
                    }
                    BinOp::Eq | BinOp::Neq | BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq => {
                        if !matches!(lt, CheckedType::Unknown)
                            && !matches!(rt, CheckedType::Unknown)
                            && !types_compatible(lt, rt)
                        {
                            diags.error(
                                "E_TYPE_MISMATCH",
                                format!(
                                    "cannot compare `{}` and `{}` without explicit conversion",
                                    lt.display_name(),
                                    rt.display_name()
                                ),
                                file,
                                span.line,
                                span.col,
                            );
                        }
                        CheckedType::Bool
                    }
                    BinOp::And | BinOp::Or => CheckedType::Bool,
                };
                ExprInfo {
                    ty: out_ty,
                    is_tainted: l.is_tainted || r.is_tainted,
                    is_secret: l.is_secret || r.is_secret,
                }
            }
            Expr::Unary { op, expr: inner, .. } => {
                let info = self.check_expr(inner, env, uses_caps, file, in_test, diags);
                match op {
                    UnaryOp::Not => ExprInfo::pure(CheckedType::Bool),
                    UnaryOp::Neg => info,
                }
            }
            Expr::Try { expr: inner, .. } => {
                let info = self.check_expr(inner, env, uses_caps, file, in_test, diags);
                match info.ty.peel_alias() {
                    CheckedType::Result(ok, _) | CheckedType::Option(ok) => ExprInfo {
                        ty: (**ok).clone(),
                        is_tainted: info.is_tainted || ok.is_untrusted(),
                        is_secret: info.is_secret || ok.is_secret(),
                    },
                    _ => info,
                }
            }
            Expr::Call {
                callee,
                type_args,
                args,
                span,
            } => self.check_call(callee, type_args, args, *span, env, uses_caps, file, in_test, diags),
            Expr::MethodCall {
                receiver,
                method,
                type_args,
                args,
                span,
            } => self.check_method_call(
                receiver, method, type_args, args, *span, env, uses_caps, file, in_test, diags,
            ),
            Expr::Field { object, field, .. } => {
                let obj = self.check_expr(object, env, uses_caps, file, in_test, diags);
                let field_ty = match obj.ty.peel_alias() {
                    CheckedType::Struct { name, .. } => self
                        .structs
                        .get(name)
                        .and_then(|s| s.fields.iter().find(|f| f.name == *field))
                        .map(|f| f.ty.clone())
                        .unwrap_or(CheckedType::Unknown),
                    CheckedType::Decision(inner) => match field.as_str() {
                        "value" => (**inner).clone(),
                        "confidence" | "expected" => CheckedType::Float,
                        "route_review" => CheckedType::Bool,
                        "model_used" => CheckedType::Str,
                        "probs" => CheckedType::Map(
                            Box::new(CheckedType::Str),
                            Box::new(CheckedType::Float),
                        ),
                        _ => CheckedType::Unknown,
                    },
                    _ => CheckedType::Unknown,
                };
                ExprInfo {
                    ty: field_ty.clone(),
                    is_tainted: obj.is_tainted || field_ty.is_untrusted(),
                    is_secret: obj.is_secret || field_ty.is_secret(),
                }
            }
            Expr::Index { object, index, .. } => {
                let obj = self.check_expr(object, env, uses_caps, file, in_test, diags);
                self.check_expr(index, env, uses_caps, file, in_test, diags);
                let elem_ty = match obj.ty.peel_alias() {
                    CheckedType::List(inner) => (**inner).clone(),
                    CheckedType::Map(_, v) => CheckedType::Option(v.clone()),
                    CheckedType::Bytes => CheckedType::Byte,
                    _ => CheckedType::Unknown,
                };
                ExprInfo {
                    ty: elem_ty.clone(),
                    is_tainted: obj.is_tainted || elem_ty.is_untrusted(),
                    is_secret: obj.is_secret || elem_ty.is_secret(),
                }
            }
            Expr::Range { start, end, .. } => {
                self.check_expr(start, env, uses_caps, file, in_test, diags);
                self.check_expr(end, env, uses_caps, file, in_test, diags);
                ExprInfo::pure(CheckedType::List(Box::new(CheckedType::Int)))
            }
            Expr::StructLit {
                path,
                type_args,
                fields,
                ..
            } => {
                let name = path.last().cloned().unwrap_or_default();
                let resolved_args: Vec<CheckedType> = type_args
                    .iter()
                    .map(|ta| self.resolve_type_expr(ta, &[], file, diags))
                    .collect();
                if !resolved_args.is_empty() {
                    self.enqueue_mono(MonoKind::Struct, &name, &resolved_args);
                }
                for f in fields {
                    let vinfo = self.check_expr(&f.value, env, uses_caps, file, in_test, diags);
                    if let Some(st) = self.structs.get(&name).cloned() {
                        if let Some(fd) = st.fields.iter().find(|sf| sf.name == f.name) {
                            if !matches!(vinfo.ty.peel_alias(), CheckedType::Unknown)
                                && !matches!(fd.ty.peel_alias(), CheckedType::Unknown | CheckedType::TypeParam(_))
                                && !types_compatible(&fd.ty, &vinfo.ty)
                            {
                                diags.error(
                                    "E_TYPE_MISMATCH",
                                    format!(
                                        "struct field `{name}.{}` expects `{}`, found `{}`",
                                        f.name,
                                        fd.ty.display_name(),
                                        vinfo.ty.display_name()
                                    ),
                                    file,
                                    f.value.span().line,
                                    f.value.span().col,
                                );
                            }
                        }
                    }
                }
                ExprInfo::pure(CheckedType::Struct {
                    name,
                    args: resolved_args,
                })
            }
            Expr::Tuple { elems, .. } => {
                let mut tys = Vec::with_capacity(elems.len());
                let mut tainted = false;
                let mut secret = false;
                for e in elems {
                    let info = self.check_expr(e, env, uses_caps, file, in_test, diags);
                    tainted |= info.is_tainted;
                    secret |= info.is_secret;
                    tys.push(info.ty);
                }
                if tys.is_empty() {
                    ExprInfo::pure(CheckedType::Unit)
                } else {
                    ExprInfo {
                        ty: CheckedType::Tuple(tys),
                        is_tainted: tainted,
                        is_secret: secret,
                    }
                }
            }
            Expr::List { elems, .. } => {
                let mut elem_ty = CheckedType::Unknown;
                let mut tainted = false;
                let mut secret = false;
                for e in elems {
                    let info = self.check_expr(e, env, uses_caps, file, in_test, diags);
                    tainted |= info.is_tainted;
                    secret |= info.is_secret;
                    if matches!(elem_ty, CheckedType::Unknown) {
                        elem_ty = info.ty;
                    }
                }
                ExprInfo {
                    ty: CheckedType::List(Box::new(elem_ty)),
                    is_tainted: tainted,
                    is_secret: secret,
                }
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                let c = self.check_expr(cond, env, uses_caps, file, in_test, diags);
                if !matches!(
                    c.ty.peel_alias(),
                    CheckedType::Bool | CheckedType::Unknown
                ) {
                    diags.error(
                        "E_TYPE_MISMATCH",
                        format!("`if` condition must be `Bool`, found `{}`", c.ty.display_name()),
                        file,
                        cond.span().line,
                        cond.span().col,
                    );
                }
                let t = self.check_block(then_branch, env, uses_caps, file, in_test, diags);
                if let Some(el) = else_branch {
                    let e = self.check_expr(el, env, uses_caps, file, in_test, diags);
                    let ty = if matches!(t.ty.peel_alias(), CheckedType::Never | CheckedType::Unknown) {
                        e.ty
                    } else {
                        t.ty
                    };
                    ExprInfo {
                        ty,
                        is_tainted: t.is_tainted || e.is_tainted,
                        is_secret: t.is_secret || e.is_secret,
                    }
                } else {
                    ExprInfo::pure(CheckedType::Unit)
                }
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let sc = self.check_expr(scrutinee, env, uses_caps, file, in_test, diags);
                let mut res_ty = CheckedType::Unknown;
                let mut tainted = false;
                let mut secret = false;
                for arm in arms {
                    self.check_match_arm(arm, &sc, env, uses_caps, file, in_test, diags);
                    env.push(HashMap::new());
                    let is_err_pat = matches!(
                        &arm.pattern,
                        Pattern::Variant { path, .. } if path.last().map(|s| s.as_str()) == Some("Err")
                    );
                    let inner_ty = match sc.ty.peel_alias() {
                        CheckedType::Option(t) => (**t).clone(),
                        CheckedType::Result(t, e) => {
                            if is_err_pat {
                                (**e).clone()
                            } else {
                                (**t).clone()
                            }
                        }
                        _ => CheckedType::Unknown,
                    };
                    bind_pattern(
                        &arm.pattern,
                        LocalBinding {
                            ty: inner_ty,
                            is_tainted: sc.is_tainted,
                            is_secret: sc.is_secret,
                        },
                        env,
                        &self.enums,
                    );
                    if let Some(ref g) = arm.guard {
                        self.check_expr(g, env, uses_caps, file, in_test, diags);
                    }
                    let body_info = self.check_expr(&arm.body, env, uses_caps, file, in_test, diags);
                    env.pop();
                    tainted |= body_info.is_tainted;
                    secret |= body_info.is_secret;
                    if matches!(res_ty, CheckedType::Unknown | CheckedType::Never) {
                        res_ty = body_info.ty;
                    }
                }
                ExprInfo {
                    ty: res_ty,
                    is_tainted: tainted,
                    is_secret: secret,
                }
            }
            Expr::Block(b) => self.check_block(b, env, uses_caps, file, in_test, diags),
            Expr::Closure {
                params,
                ret_type,
                body,
                ..
            } => {
                env.push(HashMap::new());
                let mut param_tys = Vec::with_capacity(params.len());
                for p in params {
                    let pt = self.resolve_type_expr(&p.ty, &[], file, diags);
                    env.last_mut().unwrap().insert(
                        p.name.clone(),
                        LocalBinding {
                            ty: pt.clone(),
                            is_tainted: pt.is_untrusted(),
                            is_secret: pt.is_secret(),
                        },
                    );
                    param_tys.push(pt);
                }
                let body_info = self.check_block(body, env, uses_caps, file, in_test, diags);
                env.pop();
                let rt = ret_type
                    .as_ref()
                    .map(|t| self.resolve_type_expr(t, &[], file, diags))
                    .unwrap_or(body_info.ty);
                ExprInfo::pure(CheckedType::Fn {
                    params: param_tys,
                    ret: Box::new(rt),
                })
            }
            Expr::Decide {
                type_arg,
                context,
                question,
                span,
            } => {
                self.uses_ai = true;
                if !in_test {
                    require_cap(uses_caps, "ai.decide", file, *span, diags);
                }
                let target_ty = self.resolve_type_expr(type_arg, &[], file, diags);
                self.validate_decide_type(&target_ty, file, *span, diags);

                let ctx_info = self.check_expr(context, env, uses_caps, file, in_test, diags);
                let q_info = self.check_expr(question, env, uses_caps, file, in_test, diags);
                if ctx_info.is_secret || ctx_info.ty.is_secret() {
                    diags.error(
                        "E_SECRET_LEAK",
                        "`Secret<T>` cannot be sent to `decide<T>` context",
                        file,
                        context.span().line,
                        context.span().col,
                    );
                }
                if q_info.is_tainted || q_info.ty.is_untrusted() {
                    diags.push(
                        crate::Diagnostic::error(
                            "E_TAINT_VIOLATION",
                            "`Untrusted<Str>` cannot enter `decide<T>` question slot",
                            file,
                            question.span().line,
                            question.span().col,
                        )
                        .with_invariant("Prompt injection defense: untrusted text may appear in context, never in the question/instruction slot.")
                        .with_fix_hint("Use a static literal question string and pass untrusted data in `context`, or validate via `Untrusted.validate(...)`."),
                    );
                }
                if q_info.is_secret || q_info.ty.is_secret() {
                    diags.error(
                        "E_SECRET_LEAK",
                        "`Secret<T>` cannot enter `decide<T>` question slot",
                        file,
                        question.span().line,
                        question.span().col,
                    );
                }
                ExprInfo::pure(CheckedType::Result(
                    Box::new(CheckedType::Decision(Box::new(target_ty))),
                    Box::new(CheckedType::Str),
                ))
            }
            Expr::Answer {
                type_arg,
                context,
                prompt,
                span,
            } => {
                self.uses_ai = true;
                if !in_test {
                    require_cap(uses_caps, "ai.answer", file, *span, diags);
                }
                let target_ty = self.resolve_type_expr(type_arg, &[], file, diags);
                let ctx_info = self.check_expr(context, env, uses_caps, file, in_test, diags);
                let p_info = self.check_expr(prompt, env, uses_caps, file, in_test, diags);
                if ctx_info.is_secret || ctx_info.ty.is_secret() {
                    diags.error(
                        "E_SECRET_LEAK",
                        "`Secret<T>` cannot be sent to `answer<T>` context",
                        file,
                        context.span().line,
                        context.span().col,
                    );
                }
                if p_info.is_tainted || p_info.ty.is_untrusted() {
                    diags.push(
                        crate::Diagnostic::error(
                            "E_TAINT_VIOLATION",
                            "`Untrusted<Str>` cannot enter `answer<T>` prompt slot",
                            file,
                            prompt.span().line,
                            prompt.span().col,
                        )
                        .with_invariant("Prompt injection defense: untrusted text must never enter the prompt slot.")
                        .with_fix_hint("Move untrusted data to `context` or validate via `Untrusted.validate(...)`."),
                    );
                }
                if p_info.is_secret || p_info.ty.is_secret() {
                    diags.error(
                        "E_SECRET_LEAK",
                        "`Secret<T>` cannot enter `answer<T>` prompt slot",
                        file,
                        prompt.span().line,
                        prompt.span().col,
                    );
                }
                ExprInfo::pure(CheckedType::Result(
                    Box::new(target_ty),
                    Box::new(CheckedType::Str),
                ))
            }
            Expr::Par { fields, timeout, .. } => {
                for f in fields {
                    self.check_expr(&f.expr, env, uses_caps, file, in_test, diags);
                }
                if let Some(t) = timeout {
                    self.check_expr(t, env, uses_caps, file, in_test, diags);
                }
                ExprInfo::pure(CheckedType::Result(
                    Box::new(CheckedType::Unknown),
                    Box::new(CheckedType::Str),
                ))
            }
            Expr::ParMap {
                list,
                limit,
                timeout,
                mapper,
                ..
            } => {
                self.check_expr(list, env, uses_caps, file, in_test, diags);
                if let Some(l) = limit {
                    self.check_expr(l, env, uses_caps, file, in_test, diags);
                }
                if let Some(t) = timeout {
                    self.check_expr(t, env, uses_caps, file, in_test, diags);
                }
                let m = self.check_expr(mapper, env, uses_caps, file, in_test, diags);
                let elem = match m.ty {
                    CheckedType::Fn { ret, .. } => *ret,
                    _ => CheckedType::Unknown,
                };
                ExprInfo::pure(CheckedType::Result(
                    Box::new(CheckedType::List(Box::new(elem))),
                    Box::new(CheckedType::Str),
                ))
            }
            Expr::Race {
                branches, timeout, ..
            } => {
                let mut ret_ty = CheckedType::Unknown;
                for b in branches {
                    let info = self.check_expr(b, env, uses_caps, file, in_test, diags);
                    if matches!(ret_ty, CheckedType::Unknown) {
                        ret_ty = info.ty;
                    }
                }
                if let Some(t) = timeout {
                    self.check_expr(t, env, uses_caps, file, in_test, diags);
                }
                ExprInfo::pure(CheckedType::Result(
                    Box::new(ret_ty),
                    Box::new(CheckedType::Str),
                ))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_call(
        &mut self,
        callee: &Expr,
        type_args: &[TypeExpr],
        args: &[Expr],
        span: bitmunk_ast::Span,
        env: &mut Vec<HashMap<String, LocalBinding>>,
        uses_caps: &[String],
        file: &str,
        in_test: bool,
        diags: &mut Diagnostics,
    ) -> ExprInfo {
        let callee_name = expr_callee_name(callee).unwrap_or_default();
        let resolved_targs: Vec<CheckedType> = type_args
            .iter()
            .map(|t| self.resolve_type_expr(t, &[], file, diags))
            .collect();

        let mut arg_infos = Vec::with_capacity(args.len());
        for a in args {
            arg_infos.push(self.check_expr(a, env, uses_caps, file, in_test, diags));
        }

        // Check enum tuple constructor like `Expr::Add(a, b)`
        if let Expr::Path { segments, .. } = callee {
            if segments.len() == 2 {
                let ename = &segments[0];
                let vname = &segments[1];
                if self.enums.contains_key(ename) {
                    if !resolved_targs.is_empty() {
                        self.enqueue_mono(MonoKind::Enum, ename, &resolved_targs);
                    }
                    return ExprInfo::pure(CheckedType::Enum {
                        name: ename.clone(),
                        args: resolved_targs,
                    });
                }
                if !in_test {
                    let cap_key = format!("{ename}.{vname}");
                    self.check_cap_and_sinks(&cap_key, &arg_infos, file, span, uses_caps, diags);
                }
            }
        }

        if !callee_name.is_empty() {
            self.record_call(&callee_name);
        }

        // Builtin capability & sink checks
        match callee_name.as_str() {
            "println" | "eprintln" | "print" => {
                if !in_test {
                    require_cap(uses_caps, "io", file, span, diags);
                }
                for ai in &arg_infos {
                    if ai.is_secret || ai.ty.is_secret() {
                        diags.push(
                            crate::Diagnostic::error(
                                "E_SECRET_LEAK",
                                format!("cannot pass `Secret<T>` to `{callee_name}`"),
                                file,
                                span.line,
                                span.col,
                            )
                            .with_invariant("Secret<T> values may never be printed or logged.")
                            .with_fix_hint("Avoid logging secrets, or unwrap inside `Secret.expose` only for authorized operations."),
                        );
                    }
                }
                return ExprInfo::pure(CheckedType::Unit);
            }
            "to_str" => {
                for ai in &arg_infos {
                    if ai.is_secret || ai.ty.is_secret() {
                        diags.error(
                            "E_SECRET_LEAK",
                            "cannot convert `Secret<T>` to `Str`",
                            file,
                            span.line,
                            span.col,
                        );
                    }
                }
                return ExprInfo::pure(CheckedType::Str);
            }
            "assert" | "assert_eq" => return ExprInfo::pure(CheckedType::Unit),
            "cli_args" => {
                if !in_test {
                    require_cap(uses_caps, "env", file, span, diags);
                }
                return ExprInfo::pure(CheckedType::List(Box::new(CheckedType::Str)));
            }
            "Some" => {
                let inner = arg_infos
                    .first()
                    .map(|a| a.ty.clone())
                    .unwrap_or(CheckedType::Unknown);
                return ExprInfo::pure(CheckedType::Option(Box::new(inner)));
            }
            "Ok" => {
                let ok = arg_infos
                    .first()
                    .map(|a| a.ty.clone())
                    .unwrap_or(CheckedType::Unit);
                return ExprInfo::pure(CheckedType::Result(
                    Box::new(ok),
                    Box::new(CheckedType::Str),
                ));
            }
            "Err" => {
                let err = arg_infos
                    .first()
                    .map(|a| a.ty.clone())
                    .unwrap_or(CheckedType::Str);
                return ExprInfo::pure(CheckedType::Result(
                    Box::new(CheckedType::Unknown),
                    Box::new(err),
                ));
            }
            _ => {}
        }

        // Known user or extern function lookup
        if let Some(func) = self.functions.get(&callee_name).cloned() {
            if func.is_extern && !in_test {
                require_cap(uses_caps, "ffi", file, span, diags);
            }
            if !func.type_params.is_empty() && !resolved_targs.is_empty() {
                self.enqueue_mono(MonoKind::Fn, &callee_name, &resolved_targs);
                let subst = build_subst_names(&func.type_params, &resolved_targs);
                return ExprInfo::pure(subst_type(&func.ret_type, &subst));
            }
            // Check secret leaks on direct calls to unknown/extern? No, passing Secret<T> between functions is valid!
            return ExprInfo::pure(func.ret_type);
        }

        ExprInfo::unknown()
    }

    #[allow(clippy::too_many_arguments)]
    fn check_method_call(
        &mut self,
        receiver: &Expr,
        method: &str,
        type_args: &[TypeExpr],
        args: &[Expr],
        span: bitmunk_ast::Span,
        env: &mut Vec<HashMap<String, LocalBinding>>,
        uses_caps: &[String],
        file: &str,
        in_test: bool,
        diags: &mut Diagnostics,
    ) -> ExprInfo {
        let resolved_targs: Vec<CheckedType> = type_args
            .iter()
            .map(|t| self.resolve_type_expr(t, &[], file, diags))
            .collect();

        // Detect module-qualified static calls like `Secret.expose(...)`, `Untrusted.validate(...)`, `Json.decode_validated<T>(...)`, `fs.read_to_str(...)`, `proc.run(...)`.
        let static_mod = match receiver {
            Expr::Ident { name, .. } if lookup_local(env, name).is_none() => Some(name.as_str()),
            _ => None,
        };

        if let Some(mod_name) = static_mod {
            // Special handling for `Secret.expose(secret_val, fn(raw) { ... })`
            if (mod_name == "Secret" || mod_name == "secret") && method == "expose" {
                if !in_test {
                    require_cap(uses_caps, "secret.expose", file, span, diags);
                }
                let secret_inner = if let Some(first) = args.first() {
                    let info = self.check_expr(first, env, uses_caps, file, in_test, diags);
                    match info.ty.peel_alias() {
                        CheckedType::Secret(inner) => (**inner).clone(),
                        other => other.clone(),
                    }
                } else {
                    CheckedType::Unknown
                };
                if let Some(Expr::Closure {
                    params,
                    ret_type,
                    body,
                    ..
                }) = args.get(1)
                {
                    env.push(HashMap::new());
                    if let Some(p0) = params.first() {
                        env.last_mut().unwrap().insert(
                            p0.name.clone(),
                            LocalBinding {
                                ty: secret_inner,
                                is_tainted: false,
                                is_secret: false,
                            },
                        );
                    }
                    let bi = self.check_block(body, env, uses_caps, file, in_test, diags);
                    env.pop();
                    let rt = ret_type
                        .as_ref()
                        .map(|t| self.resolve_type_expr(t, &[], file, diags))
                        .unwrap_or(bi.ty);
                    return ExprInfo::pure(rt);
                }
                for a in args.iter().skip(1) {
                    self.check_expr(a, env, uses_caps, file, in_test, diags);
                }
                return ExprInfo::pure(secret_inner);
            }

            // Evaluate arguments for other static calls
            let mut arg_infos = Vec::with_capacity(args.len());
            for a in args {
                arg_infos.push(self.check_expr(a, env, uses_caps, file, in_test, diags));
            }

            // Sanitizers
            if (mod_name == "Untrusted" || mod_name == "untrusted") && method == "validate" {
                let inner = arg_infos
                    .first()
                    .map(|a| match a.ty.peel_alias() {
                        CheckedType::Untrusted(t) => (**t).clone(),
                        other => other.clone(),
                    })
                    .unwrap_or(CheckedType::Str);
                return ExprInfo {
                    ty: CheckedType::Result(Box::new(inner), Box::new(CheckedType::Str)),
                    is_tainted: false,
                    is_secret: false,
                };
            }

            if (mod_name == "Json" || mod_name == "json") && method == "decode_validated" {
                let target = resolved_targs
                    .first()
                    .cloned()
                    .unwrap_or(CheckedType::Unknown);
                return ExprInfo {
                    ty: CheckedType::Result(Box::new(target), Box::new(CheckedType::Str)),
                    is_tainted: false,
                    is_secret: false,
                };
            }

            let qualified = format!("{mod_name}.{method}");
            if !in_test {
                self.check_cap_and_sinks(&qualified, &arg_infos, file, span, uses_caps, diags);
            } else {
                // Still enforce secret leak and taint rules in tests!
                self.check_sinks_only(&qualified, &arg_infos, file, span, diags);
            }

            // Record imported module/function call if present
            if self.functions.contains_key(method) {
                self.record_call(method);
            }

            if (mod_name == "Secret" || mod_name == "secret") && method == "new" {
                let inner = resolved_targs
                    .first()
                    .cloned()
                    .or_else(|| arg_infos.first().map(|a| a.ty.clone()))
                    .unwrap_or(CheckedType::Str);
                return ExprInfo {
                    ty: CheckedType::Secret(Box::new(inner)),
                    is_tainted: false,
                    is_secret: true,
                };
            }

            if (mod_name == "Untrusted" || mod_name == "untrusted") && method == "new" {
                let inner = resolved_targs
                    .first()
                    .cloned()
                    .or_else(|| arg_infos.first().map(|a| a.ty.clone()))
                    .unwrap_or(CheckedType::Str);
                return ExprInfo {
                    ty: CheckedType::Untrusted(Box::new(inner)),
                    is_tainted: true,
                    is_secret: false,
                };
            }

            return ExprInfo::pure(static_method_return_type(mod_name, method, &resolved_targs));
        }

        // Regular instance method call
        let recv_info = self.check_expr(receiver, env, uses_caps, file, in_test, diags);
        let mut arg_infos = Vec::with_capacity(args.len());
        for a in args {
            arg_infos.push(self.check_expr(a, env, uses_caps, file, in_test, diags));
        }

        // Secret leak checks on instance methods
        if (recv_info.is_secret || recv_info.ty.is_secret())
            && matches!(method, "to_str" | "to_json" | "stringify" | "display" | "print")
        {
            diags.push(
                crate::Diagnostic::error(
                    "E_SECRET_LEAK",
                    format!("cannot call `.{method}()` on `Secret<T>`"),
                    file,
                    span.line,
                    span.col,
                )
                .with_invariant("Secret<T> cannot be converted to Str or JSON outside Secret.expose."),
            );
        }

        // Static trait/impl method resolution
        let owner_name = match recv_info.ty.peel_alias() {
            CheckedType::Struct { name, .. } | CheckedType::Enum { name, .. } => Some(name.clone()),
            _ => None,
        };
        if let Some(owner) = owner_name {
            let mangled = format!("{}__{method}", sanitize_ident(&owner));
            if let Some(func) = self.functions.get(&mangled).cloned() {
                self.record_call(&mangled);
                return ExprInfo {
                    ty: func.ret_type,
                    is_tainted: recv_info.is_tainted,
                    is_secret: recv_info.is_secret,
                };
            }
        }

        // Common std instance methods
        let ret = match recv_info.ty.peel_alias() {
            CheckedType::Bytes => match method {
                "len" | "byte_at" => CheckedType::Int,
                "slice" => CheckedType::Bytes,
                "to_str" => CheckedType::Str,
                _ => CheckedType::Unknown,
            },
            CheckedType::ByteBuf => match method {
                "len" => CheckedType::Int,
                "push_byte" | "push_bytes" | "push_str" | "push_zeros" => CheckedType::Unit,
                "finish" => CheckedType::Bytes,
                _ => CheckedType::Unknown,
            },
            CheckedType::StrBuf => match method {
                "push" | "push_str" => CheckedType::Unit,
                "finish" => CheckedType::Str,
                _ => CheckedType::Unknown,
            },
            _ => match method {
                "len" => CheckedType::Int,
                "contains" | "starts_with" | "ends_with" | "is_empty" => CheckedType::Bool,
                "trim" | "slice" | "to_str" => CheckedType::Str,
                "push" | "insert" => CheckedType::Unit,
                _ => CheckedType::Unknown,
            },
        };
        ExprInfo {
            ty: ret,
            is_tainted: recv_info.is_tainted,
            is_secret: recv_info.is_secret,
        }
    }

    fn check_cap_and_sinks(
        &self,
        qualified: &str,
        arg_infos: &[ExprInfo],
        file: &str,
        span: bitmunk_ast::Span,
        uses_caps: &[String],
        diags: &mut Diagnostics,
    ) {
        let lower = qualified.to_ascii_lowercase();
        if lower.starts_with("fs.") {
            require_cap(uses_caps, "fs", file, span, diags);
        } else if lower.starts_with("net.") || lower.starts_with("http.") {
            require_cap(uses_caps, "net", file, span, diags);
        } else if lower.starts_with("env.") {
            require_cap(uses_caps, "env", file, span, diags);
        } else if lower.starts_with("proc.") {
            require_cap(uses_caps, "proc", file, span, diags);
        } else if lower.starts_with("crypto.") {
            require_cap(uses_caps, "crypto", file, span, diags);
        } else if lower.starts_with("io.") {
            require_cap(uses_caps, "io", file, span, diags);
        } else if lower == "secret.expose" {
            require_cap(uses_caps, "secret.expose", file, span, diags);
        }
        self.check_sinks_only(qualified, arg_infos, file, span, diags);
    }

    fn check_sinks_only(
        &self,
        qualified: &str,
        arg_infos: &[ExprInfo],
        file: &str,
        span: bitmunk_ast::Span,
        diags: &mut Diagnostics,
    ) {
        let lower = qualified.to_ascii_lowercase();
        // Taint sinks: fs paths & proc commands
        if (lower.starts_with("fs.") || lower.starts_with("proc."))
            && arg_infos
                .first()
                .is_some_and(|a| a.is_tainted || a.ty.is_untrusted())
        {
            diags.push(
                crate::Diagnostic::error(
                    "E_TAINT_VIOLATION",
                    format!("`Untrusted<Str>` cannot be passed to `{qualified}`"),
                    file,
                    span.line,
                    span.col,
                )
                .with_invariant("Filesystem paths and process commands require validated, non-tainted strings.")
                .with_fix_hint("Validate input with `Untrusted.validate(...)` before calling this sink."),
            );
        }
        // Secret sinks: io print/eprint, json encode/stringify
        if lower == "io.println"
            || lower == "io.eprintln"
            || lower == "json.encode"
            || lower == "json.stringify"
        {
            for a in arg_infos {
                if a.is_secret || a.ty.is_secret() {
                    diags.push(
                        crate::Diagnostic::error(
                            "E_SECRET_LEAK",
                            format!("`Secret<T>` cannot be passed to `{qualified}`"),
                            file,
                            span.line,
                            span.col,
                        )
                        .with_invariant("Secret<T> cannot be printed or JSON-encoded outside Secret.expose.")
                        .with_fix_hint("Unwrap inside `Secret.expose` only if authorized."),
                    );
                }
            }
        }
    }

    fn check_match_arm(
        &self,
        arm: &MatchArm,
        _scrutinee: &ExprInfo,
        _env: &[HashMap<String, LocalBinding>],
        _uses_caps: &[String],
        file: &str,
        _in_test: bool,
        diags: &mut Diagnostics,
    ) {
        let is_err_wildcard = match &arm.pattern {
            Pattern::Variant { path, fields, .. } => {
                path.last().map(|s| s.as_str()) == Some("Err")
                    && match fields {
                        PatternFields::Unit => true,
                        PatternFields::Tuple(elems) => elems.iter().all(|p| {
                            matches!(p, Pattern::Wildcard(_) | Pattern::Ident { .. })
                        }),
                        PatternFields::Struct(fs) => fs.iter().all(|(_, p)| {
                            matches!(p, Pattern::Wildcard(_) | Pattern::Ident { .. })
                        }),
                    }
            }
            _ => false,
        };

        if is_err_wildcard && is_empty_or_noop_expr(&arm.body) {
            diags.push(
                crate::Diagnostic::error(
                    "E_SILENT_ERROR_SWALLOW",
                    "empty or no-op `Err(_)` match arm silently swallows errors",
                    file,
                    arm.span.line,
                    arm.span.col,
                )
                .with_invariant("Silent error swallowing is forbidden in Bitmunk.")
                .with_fix_hint("Log the error, return a fallback with rationale, or propagate with `return Err(e)`."),
            );
        }
    }

    fn validate_decide_type(
        &self,
        ty: &CheckedType,
        file: &str,
        span: bitmunk_ast::Span,
        diags: &mut Diagnostics,
    ) {
        match ty.peel_alias() {
            CheckedType::Bool => {}
            CheckedType::Score { min, max } => {
                let levels = max.checked_sub(*min).and_then(|d| d.checked_add(1));
                if *min >= *max || !matches!(levels, Some(2..=255)) {
                    diags.push(
                        crate::Diagnostic::error(
                            "E_INVALID_DECIDE_TYPE",
                            format!("invalid `decide` score type `Score<{min}, {max}>`: requires MIN < MAX and 2..=255 discrete levels"),
                            file,
                            span.line,
                            span.col,
                        )
                        .with_invariant("decide<T> supports only Bool, finite payload-less enums (2..=255 variants), or Score<MIN, MAX> (2..=255 levels)."),
                    );
                }
            }
            CheckedType::Enum { name, .. } => {
                if let Some(en) = self.enums.get(name) {
                    if !en.is_finite_decide_type {
                        diags.push(
                            crate::Diagnostic::error(
                                "E_INVALID_DECIDE_TYPE",
                                format!("enum `{name}` is not a valid `decide<T>` type (must be payload-less with 2..=255 variants)"),
                                file,
                                span.line,
                                span.col,
                            )
                            .with_invariant("decide<T> enums cannot carry variant payloads and must have 2..=255 variants."),
                        );
                    }
                } else {
                    diags.error(
                        "E_INVALID_DECIDE_TYPE",
                        format!("unknown enum `{name}` used in `decide<T>`"),
                        file,
                        span.line,
                        span.col,
                    );
                }
            }
            other => {
                diags.push(
                    crate::Diagnostic::error(
                        "E_INVALID_DECIDE_TYPE",
                        format!(
                            "`{}` is not a valid `decide<T>` type (expected Bool, payload-less enum, or Score<MIN, MAX>)",
                            other.display_name()
                        ),
                        file,
                        span.line,
                        span.col,
                    )
                    .with_invariant("decide<T> supports only Bool, finite payload-less enums (2..=255 variants), or Score<MIN, MAX> (2..=255 levels).")
                    .with_fix_hint("Use `answer<T>` for open-ended structs/strings, or define a payload-less enum."),
                );
            }
        }
    }

    fn build_cov_sites(&mut self) {
        let mut next_id = 0u64;
        for f in self.functions.values() {
            if f.is_extern {
                continue;
            }
            self.cov_sites.push(CovSiteInfo {
                id: next_id,
                kind: "fn".to_string(),
                label: format!("fn:{}::{}", f.module, f.name),
                module: f.module.clone(),
                fn_name: f.name.clone(),
                file: f.file.clone(),
                line: f.span.line,
            });
            next_id += 1;

            if let Some(ref ast) = f.ast {
                let mut branch_idx = 0usize;
                collect_branch_sites(
                    &ast.body,
                    &f.module,
                    &f.name,
                    &f.file,
                    &mut branch_idx,
                    &mut next_id,
                    &mut self.cov_sites,
                );
            }
        }
    }
}

fn collect_branch_sites(
    block: &Block,
    module: &str,
    fn_name: &str,
    file: &str,
    branch_idx: &mut usize,
    next_id: &mut u64,
    out: &mut Vec<CovSiteInfo>,
) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::Return {
                value: Some(value), ..
            }
            | Stmt::Expr { expr: value, .. } => {
                collect_expr_branches(value, module, fn_name, file, branch_idx, next_id, out);
            }
            Stmt::While { cond, body, .. } => {
                collect_expr_branches(cond, module, fn_name, file, branch_idx, next_id, out);
                collect_branch_sites(body, module, fn_name, file, branch_idx, next_id, out);
            }
            Stmt::For { iter, body, .. } => {
                collect_expr_branches(iter, module, fn_name, file, branch_idx, next_id, out);
                collect_branch_sites(body, module, fn_name, file, branch_idx, next_id, out);
            }
            Stmt::Defer { body, .. } => {
                collect_branch_sites(body, module, fn_name, file, branch_idx, next_id, out);
            }
            _ => {}
        }
    }
    if let Some(ref tail) = block.tail {
        collect_expr_branches(tail, module, fn_name, file, branch_idx, next_id, out);
    }
}

fn collect_expr_branches(
    expr: &Expr,
    module: &str,
    fn_name: &str,
    file: &str,
    branch_idx: &mut usize,
    next_id: &mut u64,
    out: &mut Vec<CovSiteInfo>,
) {
    match expr {
        Expr::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            collect_expr_branches(cond, module, fn_name, file, branch_idx, next_id, out);
            out.push(CovSiteInfo {
                id: *next_id,
                kind: "branch".to_string(),
                label: format!("branch:{module}::{fn_name}#{}", *branch_idx),
                module: module.to_string(),
                fn_name: fn_name.to_string(),
                file: file.to_string(),
                line: then_branch.span.line,
            });
            *next_id += 1;
            *branch_idx += 1;
            collect_branch_sites(then_branch, module, fn_name, file, branch_idx, next_id, out);
            if let Some(el) = else_branch {
                out.push(CovSiteInfo {
                    id: *next_id,
                    kind: "branch".to_string(),
                    label: format!("branch:{module}::{fn_name}#{}", *branch_idx),
                    module: module.to_string(),
                    fn_name: fn_name.to_string(),
                    file: file.to_string(),
                    line: el.span().line,
                });
                *next_id += 1;
                *branch_idx += 1;
                collect_expr_branches(el, module, fn_name, file, branch_idx, next_id, out);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_expr_branches(scrutinee, module, fn_name, file, branch_idx, next_id, out);
            for arm in arms {
                out.push(CovSiteInfo {
                    id: *next_id,
                    kind: "branch".to_string(),
                    label: format!("branch:{module}::{fn_name}#{}", *branch_idx),
                    module: module.to_string(),
                    fn_name: fn_name.to_string(),
                    file: file.to_string(),
                    line: arm.span.line,
                });
                *next_id += 1;
                *branch_idx += 1;
                collect_expr_branches(&arm.body, module, fn_name, file, branch_idx, next_id, out);
            }
        }
        Expr::Block(b) => collect_branch_sites(b, module, fn_name, file, branch_idx, next_id, out),
        _ => {}
    }
}

fn require_cap(
    uses_caps: &[String],
    needed: &str,
    file: &str,
    span: bitmunk_ast::Span,
    diags: &mut Diagnostics,
) {
    if !uses_caps.iter().any(|c| c == needed) {
        diags.push(
            crate::Diagnostic::error(
                "E_MISSING_CAPABILITY",
                format!("operation requires capability `{needed}` in module `uses {{ ... }}` header"),
                file,
                span.line,
                span.col,
            )
            .with_invariant("All ambient effects must be explicitly declared in the module header.")
            .with_fix_hint(format!("Add `{needed}` to `module ... uses {{ {needed} }}`.")),
        );
    }
}

fn type_reaches_enum(
    ty: &CheckedType,
    target: &str,
    enum_fields: &HashMap<String, Vec<Vec<CheckedType>>>,
    struct_fields: &HashMap<String, Vec<CheckedType>>,
    visited: &mut HashSet<String>,
) -> bool {
    match ty {
        CheckedType::Enum { name, .. } => {
            if name == target {
                return true;
            }
            if !visited.insert(format!("E:{name}")) {
                return false;
            }
            if let Some(variants) = enum_fields.get(name) {
                for fields in variants {
                    for f in fields {
                        if type_reaches_enum(f, target, enum_fields, struct_fields, visited) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        CheckedType::Struct { name, .. } => {
            if !visited.insert(format!("S:{name}")) {
                return false;
            }
            if let Some(fields) = struct_fields.get(name) {
                for f in fields {
                    if type_reaches_enum(f, target, enum_fields, struct_fields, visited) {
                        return true;
                    }
                }
            }
            false
        }
        CheckedType::Option(inner)
        | CheckedType::Untrusted(inner)
        | CheckedType::Secret(inner)
        | CheckedType::Decision(inner) => {
            type_reaches_enum(inner, target, enum_fields, struct_fields, visited)
        }
        CheckedType::Result(a, b) => {
            type_reaches_enum(a, target, enum_fields, struct_fields, visited)
                || type_reaches_enum(b, target, enum_fields, struct_fields, visited)
        }
        CheckedType::Tuple(elems) => elems
            .iter()
            .any(|e| type_reaches_enum(e, target, enum_fields, struct_fields, visited)),
        CheckedType::Alias { target: inner, .. } => {
            type_reaches_enum(inner, target, enum_fields, struct_fields, visited)
        }
        // Heap-allocated collections break inline layout recursion.
        CheckedType::List(_) | CheckedType::Map(_, _) | CheckedType::Set(_) => false,
        _ => false,
    }
}

fn types_compatible(a: &CheckedType, b: &CheckedType) -> bool {
    let ap = a.peel_alias();
    let bp = b.peel_alias();
    if ap == bp {
        return true;
    }
    match (ap, bp) {
        (CheckedType::Unknown, _) | (_, CheckedType::Unknown) => true,
        (CheckedType::Never, _) | (_, CheckedType::Never) => true,
        (CheckedType::Option(x), CheckedType::Option(y)) => types_compatible(x, y),
        (CheckedType::Result(ok1, e1), CheckedType::Result(ok2, e2)) => {
            types_compatible(ok1, ok2) && types_compatible(e1, e2)
        }
        (CheckedType::List(x), CheckedType::List(y)) => types_compatible(x, y),
        (CheckedType::Set(x), CheckedType::Set(y)) => types_compatible(x, y),
        (CheckedType::Map(k1, v1), CheckedType::Map(k2, v2)) => {
            types_compatible(k1, k2) && types_compatible(v1, v2)
        }
        (CheckedType::Untrusted(x), CheckedType::Untrusted(y)) => types_compatible(x, y),
        (CheckedType::Secret(x), CheckedType::Secret(y)) => types_compatible(x, y),
        (CheckedType::Decision(x), CheckedType::Decision(y)) => types_compatible(x, y),
        (
            CheckedType::Struct { name: n1, args: a1 },
            CheckedType::Struct { name: n2, args: a2 },
        )
        | (
            CheckedType::Enum { name: n1, args: a1 },
            CheckedType::Enum { name: n2, args: a2 },
        ) => {
            n1 == n2
                && a1.len() == a2.len()
                && a1.iter().zip(a2).all(|(x, y)| types_compatible(x, y))
        }
        (CheckedType::Tuple(x), CheckedType::Tuple(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| types_compatible(a, b))
        }
        _ => false,
    }
}

fn contains_type_param(ty: &CheckedType) -> bool {
    match ty {
        CheckedType::TypeParam(_) => true,
        CheckedType::List(t)
        | CheckedType::Set(t)
        | CheckedType::Option(t)
        | CheckedType::Untrusted(t)
        | CheckedType::Secret(t)
        | CheckedType::Decision(t) => contains_type_param(t),
        CheckedType::Map(k, v) | CheckedType::Result(k, v) => {
            contains_type_param(k) || contains_type_param(v)
        }
        CheckedType::Tuple(elems) => elems.iter().any(contains_type_param),
        CheckedType::Struct { args, .. } | CheckedType::Enum { args, .. } => {
            args.iter().any(contains_type_param)
        }
        CheckedType::Fn { params, ret } => {
            params.iter().any(contains_type_param) || contains_type_param(ret)
        }
        _ => false,
    }
}

fn build_subst(
    params: &[bitmunk_ast::TypeParam],
    args: &[CheckedType],
) -> HashMap<String, CheckedType> {
    params
        .iter()
        .zip(args.iter())
        .map(|(p, a)| (p.name.clone(), a.clone()))
        .collect()
}

fn build_subst_names(params: &[String], args: &[CheckedType]) -> HashMap<String, CheckedType> {
    params
        .iter()
        .zip(args.iter())
        .map(|(p, a)| (p.clone(), a.clone()))
        .collect()
}

fn subst_type(ty: &CheckedType, subst: &HashMap<String, CheckedType>) -> CheckedType {
    match ty {
        CheckedType::TypeParam(n) => subst.get(n).cloned().unwrap_or_else(|| ty.clone()),
        CheckedType::List(t) => CheckedType::List(Box::new(subst_type(t, subst))),
        CheckedType::Set(t) => CheckedType::Set(Box::new(subst_type(t, subst))),
        CheckedType::Option(t) => CheckedType::Option(Box::new(subst_type(t, subst))),
        CheckedType::Untrusted(t) => CheckedType::Untrusted(Box::new(subst_type(t, subst))),
        CheckedType::Secret(t) => CheckedType::Secret(Box::new(subst_type(t, subst))),
        CheckedType::Decision(t) => CheckedType::Decision(Box::new(subst_type(t, subst))),
        CheckedType::Map(k, v) => CheckedType::Map(
            Box::new(subst_type(k, subst)),
            Box::new(subst_type(v, subst)),
        ),
        CheckedType::Result(ok, err) => CheckedType::Result(
            Box::new(subst_type(ok, subst)),
            Box::new(subst_type(err, subst)),
        ),
        CheckedType::Tuple(elems) => {
            CheckedType::Tuple(elems.iter().map(|e| subst_type(e, subst)).collect())
        }
        CheckedType::Fn { params, ret } => CheckedType::Fn {
            params: params.iter().map(|p| subst_type(p, subst)).collect(),
            ret: Box::new(subst_type(ret, subst)),
        },
        CheckedType::Struct { name, args } => CheckedType::Struct {
            name: name.clone(),
            args: args.iter().map(|a| subst_type(a, subst)).collect(),
        },
        CheckedType::Enum { name, args } => CheckedType::Enum {
            name: name.clone(),
            args: args.iter().map(|a| subst_type(a, subst)).collect(),
        },
        CheckedType::Alias { name, target } => CheckedType::Alias {
            name: name.clone(),
            target: Box::new(subst_type(target, subst)),
        },
        other => other.clone(),
    }
}

fn static_method_return_type(
    mod_name: &str,
    method: &str,
    type_args: &[CheckedType],
) -> CheckedType {
    match (mod_name.to_ascii_lowercase().as_str(), method) {
        ("fs", "read_to_str") => {
            CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str))
        }
        ("fs", "read_bytes") => {
            CheckedType::Result(Box::new(CheckedType::Bytes), Box::new(CheckedType::Str))
        }
        ("fs", "write_str") | ("fs", "write_bytes") | ("fs", "mkdir_all") => {
            CheckedType::Result(Box::new(CheckedType::Unit), Box::new(CheckedType::Str))
        }
        ("fs", "exists") => CheckedType::Bool,
        ("env", "get") => CheckedType::Option(Box::new(CheckedType::Str)),
        ("env", "args") => CheckedType::List(Box::new(CheckedType::Str)),
        ("proc", "run") | ("proc", "run_checked") => {
            CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str))
        }
        ("http", "get") | ("http", "post_json") | ("http", "request") => {
            CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str))
        }
        ("http", "serve") => {
            CheckedType::Result(Box::new(CheckedType::Unit), Box::new(CheckedType::Str))
        }
        ("crypto", "sha256_hex") | ("crypto", "hmac_sha256_hex") => CheckedType::Str,
        ("crypto", "argon2_hash") => {
            CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str))
        }
        ("crypto", "argon2_verify") => CheckedType::Bool,
        ("bytes", "from_str") | ("bytes", "gzip") | ("bytes", "concat") => CheckedType::Bytes,
        ("bytebuf", "new") => CheckedType::ByteBuf,
        ("strbuf", "new") => CheckedType::StrBuf,
        ("str", "from_int")
        | ("str", "from_float")
        | ("str", "from_bool")
        | ("str", "from_decimal")
        | ("str", "from_uuid") => CheckedType::Str,
        ("json", "parse") => {
            CheckedType::Result(Box::new(CheckedType::Json), Box::new(CheckedType::Str))
        }
        ("json", "stringify") | ("json", "encode") => CheckedType::Str,
        ("json", "decode_validated") => CheckedType::Result(
            Box::new(type_args.first().cloned().unwrap_or(CheckedType::Unknown)),
            Box::new(CheckedType::Str),
        ),
        ("uuid", "v4") => CheckedType::Uuid,
        ("uuid", "parse") => {
            CheckedType::Result(Box::new(CheckedType::Uuid), Box::new(CheckedType::Str))
        }
        ("decimal", "from_str") | ("decimal", "parse") => {
            CheckedType::Result(Box::new(CheckedType::Decimal), Box::new(CheckedType::Str))
        }
        ("instant", "now") => CheckedType::Instant,
        ("io", "println") | ("io", "eprintln") => CheckedType::Unit,
        ("secret", "new") => CheckedType::Secret(Box::new(
            type_args.first().cloned().unwrap_or(CheckedType::Str),
        )),
        ("untrusted", "new") => CheckedType::Untrusted(Box::new(
            type_args.first().cloned().unwrap_or(CheckedType::Str),
        )),
        _ => CheckedType::Unknown,
    }
}

fn is_impure_call_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "println"
            | "eprintln"
            | "print"
            | "cli_args"
            | "sleep_ms"
            | "instant.now"
            | "uuid.v4"
            | "secret.expose"
            | "decide"
            | "answer"
    ) || lower.starts_with("io.")
        || lower.starts_with("fs.")
        || lower.starts_with("net.")
        || lower.starts_with("http.")
        || lower.starts_with("env.")
        || lower.starts_with("proc.")
        || lower.starts_with("crypto.")
        || lower.starts_with("clock.")
}

fn looks_like_sql_or_shell(expr: &Expr) -> bool {
    if let Expr::Lit {
        lit: Literal::Str(s),
        ..
    } = expr
    {
        let upper = s.to_ascii_uppercase();
        upper.contains("SELECT ")
            || upper.contains("INSERT ")
            || upper.contains("UPDATE ")
            || upper.contains("DELETE ")
            || upper.contains("DROP ")
            || upper.contains("WHERE ")
            || upper.contains("SH -C")
            || upper.contains("BASH -C")
            || upper.contains("RM ")
            || upper.contains("CURL ")
            || upper.contains("SUDO ")
    } else {
        false
    }
}

fn is_empty_or_noop_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Block(b) => b.stmts.is_empty() && b.tail.is_none(),
        Expr::Tuple { elems, .. } => elems.is_empty(),
        _ => false,
    }
}

fn is_value_producing_call(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Call { .. }
            | Expr::MethodCall { .. }
            | Expr::Decide { .. }
            | Expr::Answer { .. }
    )
}

fn expr_callee_name(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Ident { name, .. } => Some(name.clone()),
        Expr::Path { segments, .. } => Some(segments.join("::")),
        _ => None,
    }
}

fn type_expr_head_name(te: &TypeExpr) -> String {
    match te {
        TypeExpr::Named { path, .. } => path.last().cloned().unwrap_or_default(),
        _ => String::new(),
    }
}

fn extract_const_int(te: &TypeExpr) -> Option<i64> {
    match te {
        TypeExpr::ConstInt { value, .. } => i64::try_from(*value).ok(),
        _ => None,
    }
}

fn extract_desc(attrs: &[Attribute]) -> Option<String> {
    attrs.iter().find(|a| a.name == "desc").and_then(|a| {
        a.args.first().and_then(|arg| match arg {
            AttrArg::Str(s) => Some(s.clone()),
            _ => None,
        })
    })
}

fn lookup_local(env: &[HashMap<String, LocalBinding>], name: &str) -> Option<LocalBinding> {
    for scope in env.iter().rev() {
        if let Some(b) = scope.get(name) {
            return Some(b.clone());
        }
    }
    None
}

fn bind_pattern(
    pat: &Pattern,
    binding: LocalBinding,
    env: &mut [HashMap<String, LocalBinding>],
    _enums: &IndexMap<String, CheckedEnum>,
) {
    match pat {
        Pattern::Wildcard(_) | Pattern::Lit { .. } => {}
        Pattern::Ident { name, .. } => {
            if let Some(scope) = env.last_mut() {
                scope.insert(name.clone(), binding);
            }
        }
        Pattern::Tuple { elems, .. } => {
            let elem_tys = match binding.ty.peel_alias() {
                CheckedType::Tuple(ts) => ts.clone(),
                _ => Vec::new(),
            };
            for (i, p) in elems.iter().enumerate() {
                let ty = elem_tys.get(i).cloned().unwrap_or(CheckedType::Unknown);
                bind_pattern(
                    p,
                    LocalBinding {
                        ty,
                        is_tainted: binding.is_tainted,
                        is_secret: binding.is_secret,
                    },
                    env,
                    _enums,
                );
            }
        }
        Pattern::Variant { fields, .. } => match fields {
            PatternFields::Unit => {}
            PatternFields::Tuple(ps) => {
                for p in ps {
                    bind_pattern(p, binding.clone(), env, _enums);
                }
            }
            PatternFields::Struct(fs) => {
                for (_, p) in fs {
                    bind_pattern(p, binding.clone(), env, _enums);
                }
            }
        },
    }
}

fn block_always_returns(block: &Block) -> bool {
    if block
        .stmts
        .iter()
        .any(|s| matches!(s, Stmt::Return { .. }))
    {
        return true;
    }
    false
}

fn estimate_block_end_line(block: &Block, start_line: u32) -> u32 {
    let mut max_line = block.span.line.max(start_line);
    for stmt in &block.stmts {
        let l = match stmt {
            Stmt::Let { span, value, .. } => span.line.max(value.span().line),
            Stmt::Assign { span, value, .. } => span.line.max(value.span().line),
            Stmt::Return { span, value } => {
                span.line.max(value.as_ref().map_or(span.line, |v| v.span().line))
            }
            Stmt::While { body, span, .. } => {
                span.line.max(estimate_block_end_line(body, span.line))
            }
            Stmt::For { body, span, .. } => {
                span.line.max(estimate_block_end_line(body, span.line))
            }
            Stmt::Break { span } | Stmt::Continue { span } => span.line,
            Stmt::Defer { body, span } => span.line.max(estimate_block_end_line(body, span.line)),
            Stmt::Expr { expr, span, .. } => span.line.max(expr.span().line),
        };
        max_line = max_line.max(l);
    }
    if let Some(ref tail) = block.tail {
        max_line = max_line.max(tail.span().line);
    }
    max_line
}
