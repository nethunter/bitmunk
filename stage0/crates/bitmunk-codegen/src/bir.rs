use std::collections::{HashMap, HashSet};

use bitmunk_ast::{
    Block, Expr, FnDecl, FnSig, Literal, Pattern, Stmt, TaggedInterpPart, TypeExpr,
};
use bitmunk_sema::{
    CheckedEnum, CheckedFunction, CheckedProgram, CheckedStruct, CheckedTest, CheckedType,
    CheckedTypeAlias, CovSiteInfo,
};
use indexmap::{IndexMap, IndexSet};
use thiserror::Error;

use crate::c_util::mangle_type_key;
use crate::schema::{
    enum_json_schema, primitive_json_schema, score_json_schema, stringify_schema,
    struct_json_schema, SchemaField, SchemaVariant,
};

#[derive(Debug, Clone)]
pub enum EmitMode {
    TestBinary {
        live_ai: bool,
    },
    AppBinary {
        ai_profile: Option<String>,
        emit_liveness: bool,
        liveness_path: String,
    },
}

impl Default for EmitMode {
    fn default() -> Self {
        EmitMode::AppBinary {
            ai_profile: None,
            emit_liveness: true,
            liveness_path: ".bitmunk/liveness.json".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CodegenOptions {
    pub mode: EmitMode,
    pub emit_line_directives: bool,
}

impl Default for CodegenOptions {
    fn default() -> Self {
        Self {
            mode: EmitMode::default(),
            emit_line_directives: true,
        }
    }
}

#[derive(Debug, Error)]
pub enum CodegenError {
    #[error("semantic errors prevent code generation ({count} error(s)): {first}")]
    SemanticErrors { count: usize, first: String },
    #[error("unsupported construct during code generation: {0}")]
    Unsupported(String),
    #[error("missing entry function `main` for AppBinary emission")]
    MissingMain,
    #[error("internal codegen error: {0}")]
    Internal(String),
}

/// Lowered IR representation ready for deterministic C11 emission.
#[derive(Debug, Clone)]
pub struct BirProgram {
    pub uses_ai: bool,
    pub ai_profile: Option<String>,
    pub structs: IndexMap<String, CheckedStruct>,
    pub enums: IndexMap<String, CheckedEnum>,
    pub type_aliases: IndexMap<String, CheckedTypeAlias>,
    pub functions: IndexMap<String, CheckedFunction>,
    pub tests: Vec<CheckedTest>,
    pub cov_sites: Vec<CovSiteInfo>,
    /// Map from `(kind, fn_key)` -> coverage site IDs.
    pub fn_cov_ids: HashMap<String, u64>,
    pub branch_cov_ids: HashMap<String, Vec<u64>>,
    /// Collected concrete wrapper type instantiations needed for C typedefs.
    pub options: IndexMap<String, CheckedType>,
    pub results: IndexMap<String, (CheckedType, CheckedType)>,
    pub decisions: IndexMap<String, CheckedType>,
    pub untrusteds: IndexMap<String, CheckedType>,
    pub secrets: IndexMap<String, CheckedType>,
    pub scores: IndexMap<String, (i64, i64)>,
    pub tuples: IndexMap<String, Vec<CheckedType>>,
    pub fn_types: IndexMap<String, (Vec<CheckedType>, CheckedType)>,
    /// Pre-computed JSON Schema string keyed by mangled type name.
    pub json_schemas: IndexMap<String, String>,
    /// Topologically sorted struct names (value dependencies first).
    pub struct_order: Vec<String>,
    /// Topologically sorted enum names.
    pub enum_order: Vec<String>,
    /// Set of struct/enum names that contain a `where` refinement clause.
    pub validated_types: IndexSet<String>,
    /// Exact Bitmunk type name -> mangled C type name.
    pub type_display_to_mangled: HashMap<String, String>,
}

impl BirProgram {
    pub fn register_type(&mut self, ty: &CheckedType) {
        let peeled = ty.peel_alias();
        match peeled {
            CheckedType::Option(inner) => {
                self.register_type(inner);
                let key = peeled.mangled_name();
                self.options.entry(key).or_insert_with(|| (**inner).clone());
            }
            CheckedType::Result(ok, err) => {
                self.register_type(ok);
                self.register_type(err);
                let key = peeled.mangled_name();
                self.results
                    .entry(key)
                    .or_insert_with(|| ((**ok).clone(), (**err).clone()));
            }
            CheckedType::Decision(inner) => {
                self.register_type(inner);
                let key = peeled.mangled_name();
                self.decisions
                    .entry(key)
                    .or_insert_with(|| (**inner).clone());
            }
            CheckedType::Untrusted(inner) => {
                self.register_type(inner);
                let key = peeled.mangled_name();
                self.untrusteds
                    .entry(key)
                    .or_insert_with(|| (**inner).clone());
                let res = CheckedType::Result(inner.clone(), Box::new(CheckedType::Str));
                let rkey = res.mangled_name();
                self.results
                    .entry(rkey)
                    .or_insert_with(|| ((**inner).clone(), CheckedType::Str));
            }
            CheckedType::Secret(inner) => {
                self.register_type(inner);
                let key = peeled.mangled_name();
                self.secrets.entry(key).or_insert_with(|| (**inner).clone());
            }
            CheckedType::Score { min, max } => {
                let key = peeled.mangled_name();
                self.scores.entry(key.clone()).or_insert((*min, *max));
                self.json_schemas
                    .entry(key)
                    .or_insert_with(|| stringify_schema(&score_json_schema(*min as i128, *max as i128)));
            }
            CheckedType::List(inner) | CheckedType::Set(inner) => {
                self.register_type(inner);
            }
            CheckedType::Map(k, v) => {
                self.register_type(k);
                self.register_type(v);
            }
            CheckedType::Tuple(elems) => {
                for e in elems {
                    self.register_type(e);
                }
                if !elems.is_empty() {
                    let key = peeled.mangled_name();
                    self.tuples.entry(key).or_insert_with(|| elems.clone());
                }
            }
            CheckedType::Fn { params, ret } => {
                for p in params {
                    self.register_type(p);
                }
                self.register_type(ret);
                let key = peeled.mangled_name();
                self.fn_types
                    .entry(key)
                    .or_insert_with(|| (params.clone(), (**ret).clone()));
            }
            CheckedType::Struct { name, args } | CheckedType::Enum { name, args } => {
                for a in args {
                    self.register_type(a);
                }
                self.type_display_to_mangled
                    .entry(peeled.display_name())
                    .or_insert_with(|| peeled.mangled_name());
                let _ = name;
            }
            _ => {}
        }
    }

    pub fn register_type_expr(&mut self, te: &TypeExpr) {
        let ct = resolve_type_expr_shallow(te, &self.structs, &self.enums, &self.type_aliases);
        self.register_type(&ct);
    }
}

/// Convert a syntactic `TypeExpr` into a best-effort `CheckedType` using program definitions.
pub fn resolve_type_expr_shallow(
    te: &TypeExpr,
    structs: &IndexMap<String, CheckedStruct>,
    enums: &IndexMap<String, CheckedEnum>,
    aliases: &IndexMap<String, CheckedTypeAlias>,
) -> CheckedType {
    match te {
        TypeExpr::Unit(_) => CheckedType::Unit,
        TypeExpr::Tuple { elems, .. } => {
            if elems.is_empty() {
                CheckedType::Unit
            } else {
                CheckedType::Tuple(
                    elems
                        .iter()
                        .map(|e| resolve_type_expr_shallow(e, structs, enums, aliases))
                        .collect(),
                )
            }
        }
        TypeExpr::List { elem, .. } => CheckedType::List(Box::new(resolve_type_expr_shallow(
            elem, structs, enums, aliases,
        ))),
        TypeExpr::Fn { params, ret, .. } => CheckedType::Fn {
            params: params
                .iter()
                .map(|p| resolve_type_expr_shallow(p, structs, enums, aliases))
                .collect(),
            ret: Box::new(resolve_type_expr_shallow(ret, structs, enums, aliases)),
        },
        TypeExpr::Range { start, end, .. } => CheckedType::Score {
            min: *start as i64,
            max: *end as i64,
        },
        TypeExpr::ConstInt { .. } => CheckedType::Int,
        TypeExpr::Named { path, args, .. } => {
            let short = path.last().map(|s| s.as_str()).unwrap_or("");
            let full = path.join("::");
            match short {
                "Int" | "i64" => CheckedType::Int,
                "Float" | "f64" => CheckedType::Float,
                "Decimal" => CheckedType::Decimal,
                "Bool" | "bool" => CheckedType::Bool,
                "Byte" | "u8" => CheckedType::Byte,
                "Char" | "char" => CheckedType::Char,
                "Unit" | "void" => CheckedType::Unit,
                "Duration" => CheckedType::Duration,
                "Instant" => CheckedType::Instant,
                "Uuid" => CheckedType::Uuid,
                "Str" | "String" => CheckedType::Str,
                "Bytes" => CheckedType::Bytes,
                "StrBuf" => CheckedType::StrBuf,
                "ByteBuf" => CheckedType::ByteBuf,
                "Json" => CheckedType::Json,
                "Interp" => CheckedType::Interp,
                "List" if args.len() == 1 => CheckedType::List(Box::new(
                    resolve_type_expr_shallow(&args[0], structs, enums, aliases),
                )),
                "Set" if args.len() == 1 => CheckedType::Set(Box::new(
                    resolve_type_expr_shallow(&args[0], structs, enums, aliases),
                )),
                "Map" if args.len() == 2 => CheckedType::Map(
                    Box::new(resolve_type_expr_shallow(&args[0], structs, enums, aliases)),
                    Box::new(resolve_type_expr_shallow(&args[1], structs, enums, aliases)),
                ),
                "Option" if args.len() == 1 => CheckedType::Option(Box::new(
                    resolve_type_expr_shallow(&args[0], structs, enums, aliases),
                )),
                "Result" if args.len() == 2 => CheckedType::Result(
                    Box::new(resolve_type_expr_shallow(&args[0], structs, enums, aliases)),
                    Box::new(resolve_type_expr_shallow(&args[1], structs, enums, aliases)),
                ),
                "Result" if args.len() == 1 => CheckedType::Result(
                    Box::new(resolve_type_expr_shallow(&args[0], structs, enums, aliases)),
                    Box::new(CheckedType::Str),
                ),
                "Untrusted" if args.len() == 1 => CheckedType::Untrusted(Box::new(
                    resolve_type_expr_shallow(&args[0], structs, enums, aliases),
                )),
                "Secret" if args.len() == 1 => CheckedType::Secret(Box::new(
                    resolve_type_expr_shallow(&args[0], structs, enums, aliases),
                )),
                "Decision" if args.len() == 1 => CheckedType::Decision(Box::new(
                    resolve_type_expr_shallow(&args[0], structs, enums, aliases),
                )),
                "Score" if args.len() == 2 => {
                    let min = extract_const_int(&args[0]).unwrap_or(0);
                    let max = extract_const_int(&args[1]).unwrap_or(10);
                    CheckedType::Score { min, max }
                }
                "Score" if args.len() == 1 => {
                    if let TypeExpr::Range { start, end, .. } = &args[0] {
                        CheckedType::Score {
                            min: *start as i64,
                            max: *end as i64,
                        }
                    } else {
                        CheckedType::Score { min: 0, max: 10 }
                    }
                }
                _ => {
                    let resolved_args: Vec<CheckedType> = args
                        .iter()
                        .map(|a| resolve_type_expr_shallow(a, structs, enums, aliases))
                        .collect();
                    if structs.contains_key(&full) {
                        CheckedType::Struct {
                            name: full,
                            args: resolved_args,
                        }
                    } else if structs.contains_key(short) {
                        CheckedType::Struct {
                            name: short.to_string(),
                            args: resolved_args,
                        }
                    } else if let Some(found) = structs
                        .values()
                        .find(|s| s.base_name == short || s.name == short)
                    {
                        CheckedType::Struct {
                            name: found.name.clone(),
                            args: resolved_args,
                        }
                    } else if enums.contains_key(&full) {
                        CheckedType::Enum {
                            name: full,
                            args: resolved_args,
                        }
                    } else if enums.contains_key(short) {
                        CheckedType::Enum {
                            name: short.to_string(),
                            args: resolved_args,
                        }
                    } else if let Some(found) = enums
                        .values()
                        .find(|e| e.base_name == short || e.name == short)
                    {
                        CheckedType::Enum {
                            name: found.name.clone(),
                            args: resolved_args,
                        }
                    } else if let Some(alias) = aliases
                        .get(&full)
                        .or_else(|| aliases.get(short))
                        .or_else(|| aliases.values().find(|a| a.name == short))
                    {
                        CheckedType::Alias {
                            name: alias.name.clone(),
                            target: Box::new(alias.target.clone()),
                        }
                    } else {
                        CheckedType::Struct {
                            name: short.to_string(),
                            args: resolved_args,
                        }
                    }
                }
            }
        }
    }
}

fn extract_const_int(te: &TypeExpr) -> Option<i64> {
    match te {
        TypeExpr::ConstInt { value, .. } => Some(*value as i64),
        TypeExpr::Named { path, .. } if path.len() == 1 => path[0].parse::<i64>().ok(),
        _ => None,
    }
}

/// Lower a `CheckedProgram` into a `BirProgram` with all concrete wrapper types,
/// topological orderings, JSON Schemas, and coverage site indices computed.
pub fn lower_program(
    checked: &CheckedProgram,
    opts: &CodegenOptions,
) -> Result<BirProgram, CodegenError> {
    let errors: Vec<_> = checked.diagnostics.iter().filter(|d| d.is_error()).collect();
    if !errors.is_empty() {
        return Err(CodegenError::SemanticErrors {
            count: errors.len(),
            first: format!("[{}] {}", errors[0].code, errors[0].message),
        });
    }

    let ai_profile = match &opts.mode {
        EmitMode::AppBinary { ai_profile, .. } => ai_profile
            .clone()
            .or_else(|| checked.manifest.as_ref().and_then(|m| m.ai_profile.clone())),
        EmitMode::TestBinary { .. } => checked
            .manifest
            .as_ref()
            .and_then(|m| m.ai_profile.clone()),
    };

    let mut fn_cov_ids = HashMap::new();
    let mut branch_cov_ids: HashMap<String, Vec<u64>> = HashMap::new();
    for site in &checked.cov_sites {
        let key = format!("{}::{}", site.module, site.fn_name);
        if site.kind == "fn" || site.label.starts_with("fn:") {
            fn_cov_ids.insert(key, site.id);
            fn_cov_ids.insert(site.fn_name.clone(), site.id);
            fn_cov_ids.insert(site.label.clone(), site.id);
        } else {
            branch_cov_ids.entry(key).or_default().push(site.id);
            branch_cov_ids
                .entry(site.fn_name.clone())
                .or_default()
                .push(site.id);
        }
    }

    let mut bir = BirProgram {
        uses_ai: checked.uses_ai,
        ai_profile,
        structs: checked.structs.clone(),
        enums: checked.enums.clone(),
        type_aliases: checked.type_aliases.clone(),
        functions: checked.functions.clone(),
        tests: checked.tests.clone(),
        cov_sites: checked.cov_sites.clone(),
        fn_cov_ids,
        branch_cov_ids,
        options: IndexMap::new(),
        results: IndexMap::new(),
        decisions: IndexMap::new(),
        untrusteds: IndexMap::new(),
        secrets: IndexMap::new(),
        scores: IndexMap::new(),
        tuples: IndexMap::new(),
        fn_types: IndexMap::new(),
        json_schemas: IndexMap::new(),
        struct_order: Vec::new(),
        enum_order: Vec::new(),
        validated_types: IndexSet::new(),
        type_display_to_mangled: HashMap::new(),
    };

    // Always register common builtin Option/Result/Decision types used by stdlib builtins.
    bir.register_type(&CheckedType::Option(Box::new(CheckedType::Str)));
    bir.register_type(&CheckedType::Option(Box::new(CheckedType::Int)));
    bir.register_type(&CheckedType::Result(
        Box::new(CheckedType::Str),
        Box::new(CheckedType::Str),
    ));
    bir.register_type(&CheckedType::Result(
        Box::new(CheckedType::Unit),
        Box::new(CheckedType::Str),
    ));
    bir.register_type(&CheckedType::Result(
        Box::new(CheckedType::Int),
        Box::new(CheckedType::Str),
    ));
    bir.register_type(&CheckedType::Result(
        Box::new(CheckedType::Bool),
        Box::new(CheckedType::Str),
    ));
    bir.register_type(&CheckedType::Result(
        Box::new(CheckedType::Json),
        Box::new(CheckedType::Str),
    ));
    bir.register_type(&CheckedType::Result(
        Box::new(CheckedType::Decimal),
        Box::new(CheckedType::Str),
    ));
    bir.register_type(&CheckedType::Result(
        Box::new(CheckedType::Uuid),
        Box::new(CheckedType::Str),
    ));
    bir.register_type(&CheckedType::Decision(Box::new(CheckedType::Bool)));
    bir.register_type(&CheckedType::Result(
        Box::new(CheckedType::Decision(Box::new(CheckedType::Bool))),
        Box::new(CheckedType::Str),
    ));
    bir.register_type(&CheckedType::Result(
        Box::new(CheckedType::Str),
        Box::new(CheckedType::Str),
    ));
    bir.register_type(&CheckedType::Result(
        Box::new(CheckedType::Bytes),
        Box::new(CheckedType::Str),
    ));

    // Register primitive JSON schemas.
    for prim in [
        "Int", "Float", "Decimal", "Bool", "Byte", "Char", "Unit", "Duration", "Instant", "Uuid",
        "Str", "Bytes", "StrBuf", "ByteBuf", "Json",
    ] {
        bir.json_schemas
            .insert(prim.to_string(), stringify_schema(&primitive_json_schema(prim)));
    }

    // Register all struct fields, enum variants, aliases, and validation clauses.
    let structs_snapshot = bir.structs.clone();
    for (sname, st) in &structs_snapshot {
        let mname = mangle_type_key(sname);
        bir.type_display_to_mangled
            .insert(sname.clone(), mname.clone());
        bir.type_display_to_mangled
            .insert(st.base_name.clone(), mname.clone());
        if st.where_clause.is_some() {
            bir.validated_types.insert(mname.clone());
        }
        for f in &st.fields {
            bir.register_type(&f.ty);
        }
    }

    let enums_snapshot = bir.enums.clone();
    for (ename, en) in &enums_snapshot {
        let mname = mangle_type_key(ename);
        bir.type_display_to_mangled
            .insert(ename.clone(), mname.clone());
        bir.type_display_to_mangled
            .insert(en.base_name.clone(), mname.clone());
        if en.where_clause.is_some() {
            bir.validated_types.insert(mname.clone());
        }
        for v in &en.variants {
            for f in &v.fields {
                bir.register_type(&f.ty);
            }
        }
    }

    let aliases_snapshot = bir.type_aliases.clone();
    for (aname, al) in &aliases_snapshot {
        let mname = mangle_type_key(aname);
        bir.type_display_to_mangled
            .insert(aname.clone(), mname.clone());
        bir.register_type(&al.target);
        if al.where_clause.is_some() {
            bir.validated_types.insert(mname);
        }
    }

    // Scan function signatures and bodies for concrete types (generics, decide<T>, answer<T>, etc.).
    let fns_snapshot = bir.functions.clone();
    for func in fns_snapshot.values() {
        for p in &func.params {
            bir.register_type(&p.ty);
        }
        bir.register_type(&func.ret_type);
        if let Some(ref ast) = func.ast {
            scan_fn_ast(&mut bir, ast);
        }
        if let Some(ref sig) = func.extern_sig {
            scan_fn_sig(&mut bir, sig);
        }
    }

    // Scan test bodies and mock arms.
    let tests_snapshot = bir.tests.clone();
    for t in &tests_snapshot {
        for m in &t.mocks {
            let ct = resolve_type_expr_shallow(
                &m.target_type,
                &bir.structs,
                &bir.enums,
                &bir.type_aliases,
            );
            bir.register_type(&ct);
            match m.kind {
                bitmunk_ast::MockKind::Decide => {
                    let dec = CheckedType::Decision(Box::new(ct));
                    bir.register_type(&dec);
                }
                bitmunk_ast::MockKind::Answer => {
                    let res = CheckedType::Result(Box::new(ct), Box::new(CheckedType::Str));
                    bir.register_type(&res);
                }
            }
            scan_expr(&mut bir, &m.handler);
        }
        scan_block(&mut bir, &t.body);
    }

    // Compute JSON schemas for structs and enums.
    for (sname, st) in &bir.structs {
        let mut sfields = Vec::with_capacity(st.fields.len());
        for f in &st.fields {
            let ty_schema = type_to_json_schema(&f.ty, &bir.structs, &bir.enums, &mut HashSet::new());
            let (range_min, range_max) = match f.ty.peel_alias() {
                CheckedType::Score { min, max } => (Some(*min as f64), Some(*max as f64)),
                _ => (None, None),
            };
            let required = !matches!(f.ty.peel_alias(), CheckedType::Option(_));
            sfields.push(SchemaField {
                name: f.name.clone(),
                ty_schema,
                doc: f.desc.clone(),
                range_min,
                range_max,
                required,
            });
        }
        let schema_val = struct_json_schema(&st.base_name, st.desc.as_deref(), &sfields);
        bir.json_schemas
            .insert(mangle_type_key(sname), stringify_schema(&schema_val));
    }

    for (ename, en) in &bir.enums {
        let mut svariants = Vec::with_capacity(en.variants.len());
        for v in &en.variants {
            let mut payload_schemas = Vec::new();
            let mut struct_fields = Vec::new();
            if v.is_struct {
                for f in &v.fields {
                    let ty_schema =
                        type_to_json_schema(&f.ty, &bir.structs, &bir.enums, &mut HashSet::new());
                    struct_fields.push(SchemaField {
                        name: f.name.clone(),
                        ty_schema,
                        doc: f.desc.clone(),
                        range_min: None,
                        range_max: None,
                        required: !matches!(f.ty.peel_alias(), CheckedType::Option(_)),
                    });
                }
            } else {
                for f in &v.fields {
                    let ty_schema = if f.is_boxed {
                        serde_json::json!({ "type": "object" })
                    } else {
                        type_to_json_schema(&f.ty, &bir.structs, &bir.enums, &mut HashSet::new())
                    };
                    payload_schemas.push(ty_schema);
                }
            }
            svariants.push(SchemaVariant {
                name: v.name.clone(),
                doc: v.desc.clone(),
                payload_schemas,
                struct_fields,
            });
        }
        let schema_val = enum_json_schema(&en.base_name, en.desc.as_deref(), &svariants);
        bir.json_schemas
            .insert(mangle_type_key(ename), stringify_schema(&schema_val));
    }

    // Topological sort of structs and enums (handles boxed recursive enums safely).
    bir.struct_order = topo_sort_structs(&bir.structs);
    bir.enum_order = topo_sort_enums(&bir.enums);

    // Check `main` exists for AppBinary mode only if there are non-test functions.
    if matches!(opts.mode, EmitMode::AppBinary { .. }) {
        let has_main = bir
            .functions
            .values()
            .any(|f| !f.is_extern && !f.is_method && f.base_name == "main");
        if !has_main {
            return Err(CodegenError::MissingMain);
        }
    }

    Ok(bir)
}

fn type_to_json_schema(
    ty: &CheckedType,
    structs: &IndexMap<String, CheckedStruct>,
    enums: &IndexMap<String, CheckedEnum>,
    visiting: &mut HashSet<String>,
) -> serde_json::Value {
    match ty.peel_alias() {
        CheckedType::Int | CheckedType::Byte => primitive_json_schema("Int"),
        CheckedType::Float => primitive_json_schema("Float"),
        CheckedType::Decimal => primitive_json_schema("Decimal"),
        CheckedType::Bool => primitive_json_schema("Bool"),
        CheckedType::Char => primitive_json_schema("Char"),
        CheckedType::Unit => primitive_json_schema("Unit"),
        CheckedType::Duration => primitive_json_schema("Duration"),
        CheckedType::Instant => primitive_json_schema("Instant"),
        CheckedType::Uuid => primitive_json_schema("Uuid"),
        CheckedType::Str | CheckedType::StrBuf | CheckedType::ByteBuf | CheckedType::Bytes => {
            primitive_json_schema("Str")
        }
        CheckedType::Json => primitive_json_schema("Json"),
        CheckedType::Score { min, max } => score_json_schema(*min as i128, *max as i128),
        CheckedType::List(inner) | CheckedType::Set(inner) => {
            serde_json::json!({
                "type": "array",
                "items": type_to_json_schema(inner, structs, enums, visiting)
            })
        }
        CheckedType::Map(_, v) => {
            serde_json::json!({
                "type": "object",
                "additionalProperties": type_to_json_schema(v, structs, enums, visiting)
            })
        }
        CheckedType::Option(inner) => {
            serde_json::json!({
                "anyOf": [
                    type_to_json_schema(inner, structs, enums, visiting),
                    { "type": "null" }
                ]
            })
        }
        CheckedType::Untrusted(inner) | CheckedType::Secret(inner) => {
            type_to_json_schema(inner, structs, enums, visiting)
        }
        CheckedType::Struct { name, .. } => {
            if !visiting.insert(name.clone()) {
                return serde_json::json!({ "type": "object" });
            }
            let val = if let Some(st) = structs
                .get(name)
                .or_else(|| structs.values().find(|s| s.base_name == *name))
            {
                let mut fields = Vec::new();
                for f in &st.fields {
                    fields.push(SchemaField {
                        name: f.name.clone(),
                        ty_schema: type_to_json_schema(&f.ty, structs, enums, visiting),
                        doc: f.desc.clone(),
                        range_min: None,
                        range_max: None,
                        required: !matches!(f.ty.peel_alias(), CheckedType::Option(_)),
                    });
                }
                struct_json_schema(&st.base_name, st.desc.as_deref(), &fields)
            } else {
                serde_json::json!({ "type": "object" })
            };
            visiting.remove(name);
            val
        }
        CheckedType::Enum { name, .. } => {
            if !visiting.insert(name.clone()) {
                return serde_json::json!({ "type": "object" });
            }
            let val = if let Some(en) = enums
                .get(name)
                .or_else(|| enums.values().find(|e| e.base_name == *name))
            {
                let mut variants = Vec::new();
                for v in &en.variants {
                    let payload_schemas = if v.is_struct {
                        Vec::new()
                    } else {
                        v.fields
                            .iter()
                            .map(|f| {
                                if f.is_boxed {
                                    serde_json::json!({ "type": "object" })
                                } else {
                                    type_to_json_schema(&f.ty, structs, enums, visiting)
                                }
                            })
                            .collect()
                    };
                    let struct_fields = if v.is_struct {
                        v.fields
                            .iter()
                            .map(|f| SchemaField {
                                name: f.name.clone(),
                                ty_schema: type_to_json_schema(&f.ty, structs, enums, visiting),
                                doc: f.desc.clone(),
                                range_min: None,
                                range_max: None,
                                required: !matches!(f.ty.peel_alias(), CheckedType::Option(_)),
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    variants.push(SchemaVariant {
                        name: v.name.clone(),
                        doc: v.desc.clone(),
                        payload_schemas,
                        struct_fields,
                    });
                }
                enum_json_schema(&en.base_name, en.desc.as_deref(), &variants)
            } else {
                serde_json::json!({ "type": "string" })
            };
            visiting.remove(name);
            val
        }
        _ => serde_json::json!({ "type": "object" }),
    }
}

fn scan_fn_sig(bir: &mut BirProgram, sig: &FnSig) {
    for p in &sig.params {
        bir.register_type_expr(&p.ty);
    }
    if let Some(ref rt) = sig.ret_type {
        bir.register_type_expr(rt);
    }
    for r in &sig.requires {
        scan_expr(bir, r);
    }
    for e in &sig.ensures {
        scan_expr(bir, e);
    }
}

fn scan_fn_ast(bir: &mut BirProgram, f: &FnDecl) {
    scan_fn_sig(bir, &f.sig);
    scan_block(bir, &f.body);
}

fn scan_block(bir: &mut BirProgram, b: &Block) {
    for s in &b.stmts {
        scan_stmt(bir, s);
    }
    if let Some(ref tail) = b.tail {
        scan_expr(bir, tail);
    }
}

fn scan_stmt(bir: &mut BirProgram, s: &Stmt) {
    match s {
        Stmt::Let { ty, value, .. } => {
            if let Some(te) = ty {
                bir.register_type_expr(te);
            }
            scan_expr(bir, value);
        }
        Stmt::Assign { target, value, .. } => {
            scan_expr(bir, target);
            scan_expr(bir, value);
        }
        Stmt::Return { value, .. } => {
            if let Some(v) = value {
                scan_expr(bir, v);
            }
        }
        Stmt::While { cond, body, .. } => {
            scan_expr(bir, cond);
            scan_block(bir, body);
        }
        Stmt::For { iter, body, .. } => {
            scan_expr(bir, iter);
            scan_block(bir, body);
        }
        Stmt::Defer { body, .. } => {
            scan_block(bir, body);
        }
        Stmt::Expr { expr, .. } => {
            scan_expr(bir, expr);
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
    }
}

fn scan_expr(bir: &mut BirProgram, e: &Expr) {
    match e {
        Expr::Lit { .. } | Expr::Ident { .. } | Expr::Path { .. } => {}
        Expr::TaggedStr { parts, .. } => {
            for p in parts {
                if let TaggedInterpPart::Expr(inner) = p {
                    scan_expr(bir, inner);
                }
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            scan_expr(bir, lhs);
            scan_expr(bir, rhs);
        }
        Expr::Unary { expr, .. } | Expr::Try { expr, .. } => scan_expr(bir, expr),
        Expr::Call {
            callee,
            type_args,
            args,
            ..
        } => {
            for ta in type_args {
                bir.register_type_expr(ta);
            }
            scan_expr(bir, callee);
            for a in args {
                scan_expr(bir, a);
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            type_args,
            args,
            ..
        } => {
            for ta in type_args {
                bir.register_type_expr(ta);
                if method == "decode_validated" || method == "decode" {
                    let ct = resolve_type_expr_shallow(
                        ta,
                        &bir.structs,
                        &bir.enums,
                        &bir.type_aliases,
                    );
                    let res = CheckedType::Result(Box::new(ct), Box::new(CheckedType::Str));
                    bir.register_type(&res);
                }
            }
            if let Expr::Ident { name, .. } = receiver.as_ref() {
                if (name == "Untrusted" || name == "untrusted")
                    && (method == "new" || method == "wrap" || method == "validate")
                {
                    let inner = type_args
                        .first()
                        .map(|ta| {
                            resolve_type_expr_shallow(
                                ta,
                                &bir.structs,
                                &bir.enums,
                                &bir.type_aliases,
                            )
                        })
                        .or_else(|| {
                            if let Some(Expr::Lit { lit, .. }) = args.first() {
                                Some(lit_to_type(lit))
                            } else {
                                None
                            }
                        })
                        .unwrap_or(CheckedType::Str);
                    let ut = CheckedType::Untrusted(Box::new(inner));
                    bir.register_type(&ut);
                } else if (name == "Secret" || name == "secret") && method == "new" {
                    let inner = type_args
                        .first()
                        .map(|ta| {
                            resolve_type_expr_shallow(
                                ta,
                                &bir.structs,
                                &bir.enums,
                                &bir.type_aliases,
                            )
                        })
                        .or_else(|| {
                            if let Some(Expr::Lit { lit, .. }) = args.first() {
                                Some(lit_to_type(lit))
                            } else {
                                None
                            }
                        })
                        .unwrap_or(CheckedType::Str);
                    let st = CheckedType::Secret(Box::new(inner));
                    bir.register_type(&st);
                }
            }
            scan_expr(bir, receiver);
            for a in args {
                scan_expr(bir, a);
            }
        }
        Expr::Field { object, .. } => scan_expr(bir, object),
        Expr::Index { object, index, .. } => {
            scan_expr(bir, object);
            scan_expr(bir, index);
        }
        Expr::Range { start, end, .. } => {
            scan_expr(bir, start);
            scan_expr(bir, end);
        }
        Expr::StructLit {
            type_args, fields, ..
        } => {
            for ta in type_args {
                bir.register_type_expr(ta);
            }
            for f in fields {
                scan_expr(bir, &f.value);
            }
        }
        Expr::Tuple { elems, .. } | Expr::List { elems, .. } => {
            for el in elems {
                scan_expr(bir, el);
            }
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            scan_expr(bir, cond);
            scan_block(bir, then_branch);
            if let Some(el) = else_branch {
                scan_expr(bir, el);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            scan_expr(bir, scrutinee);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    scan_expr(bir, g);
                }
                scan_expr(bir, &arm.body);
                scan_pattern(&arm.pattern);
            }
        }
        Expr::Block(b) => scan_block(bir, b),
        Expr::Closure {
            params,
            ret_type,
            body,
            ..
        } => {
            for p in params {
                bir.register_type_expr(&p.ty);
            }
            if let Some(rt) = ret_type {
                bir.register_type_expr(rt);
            }
            scan_block(bir, body);
        }
        Expr::Decide {
            type_arg,
            context,
            question,
            ..
        } => {
            let ct = resolve_type_expr_shallow(
                type_arg,
                &bir.structs,
                &bir.enums,
                &bir.type_aliases,
            );
            bir.register_type(&CheckedType::Decision(Box::new(ct.clone())));
            bir.register_type(&CheckedType::Result(
                Box::new(CheckedType::Decision(Box::new(ct))),
                Box::new(CheckedType::Str),
            ));
            scan_expr(bir, context);
            scan_expr(bir, question);
        }
        Expr::Answer {
            type_arg,
            context,
            prompt,
            ..
        } => {
            let ct = resolve_type_expr_shallow(
                type_arg,
                &bir.structs,
                &bir.enums,
                &bir.type_aliases,
            );
            bir.register_type(&CheckedType::Result(
                Box::new(ct),
                Box::new(CheckedType::Str),
            ));
            scan_expr(bir, context);
            scan_expr(bir, prompt);
        }
        Expr::Par {
            fields, timeout, ..
        } => {
            for f in fields {
                scan_expr(bir, &f.expr);
            }
            if let Some(t) = timeout {
                scan_expr(bir, t);
            }
        }
        Expr::ParMap {
            list,
            limit,
            timeout,
            mapper,
            ..
        } => {
            scan_expr(bir, list);
            if let Some(l) = limit {
                scan_expr(bir, l);
            }
            if let Some(t) = timeout {
                scan_expr(bir, t);
            }
            scan_expr(bir, mapper);
        }
        Expr::Race {
            branches, timeout, ..
        } => {
            for b in branches {
                scan_expr(bir, b);
            }
            if let Some(t) = timeout {
                scan_expr(bir, t);
            }
        }
    }
}

fn scan_pattern(_p: &Pattern) {}

pub fn lit_to_type(lit: &Literal) -> CheckedType {
    match lit {
        Literal::Int(_) => CheckedType::Int,
        Literal::Float(_) => CheckedType::Float,
        Literal::Decimal(_) => CheckedType::Decimal,
        Literal::Duration(_) => CheckedType::Duration,
        Literal::Str(_) => CheckedType::Str,
        Literal::Char(_) => CheckedType::Char,
        Literal::Bool(_) => CheckedType::Bool,
    }
}

fn collect_direct_deps(ty: &CheckedType, deps: &mut Vec<String>) {
    match ty.peel_alias() {
        CheckedType::Struct { name, .. } | CheckedType::Enum { name, .. } => {
            deps.push(name.clone());
        }
        CheckedType::Option(inner)
        | CheckedType::Decision(inner)
        | CheckedType::Untrusted(inner)
        | CheckedType::Secret(inner) => collect_direct_deps(inner, deps),
        CheckedType::Result(ok, err) => {
            collect_direct_deps(ok, deps);
            collect_direct_deps(err, deps);
        }
        CheckedType::Tuple(elems) => {
            for e in elems {
                collect_direct_deps(e, deps);
            }
        }
        _ => {}
    }
}

fn topo_sort_structs(structs: &IndexMap<String, CheckedStruct>) -> Vec<String> {
    let mut visited = HashSet::new();
    let mut visiting = HashSet::new();
    let mut order = Vec::with_capacity(structs.len());

    fn visit(
        name: &str,
        structs: &IndexMap<String, CheckedStruct>,
        visited: &mut HashSet<String>,
        visiting: &mut HashSet<String>,
        order: &mut Vec<String>,
    ) {
        if visited.contains(name) || visiting.contains(name) {
            return;
        }
        visiting.insert(name.to_string());
        if let Some(st) = structs.get(name) {
            let mut deps = Vec::new();
            for f in &st.fields {
                if !f.is_boxed {
                    collect_direct_deps(&f.ty, &mut deps);
                }
            }
            for d in deps {
                if structs.contains_key(&d) {
                    visit(&d, structs, visited, visiting, order);
                }
            }
        }
        visiting.remove(name);
        visited.insert(name.to_string());
        order.push(name.to_string());
    }

    for k in structs.keys() {
        visit(k, structs, &mut visited, &mut visiting, &mut order);
    }
    order
}

fn topo_sort_enums(enums: &IndexMap<String, CheckedEnum>) -> Vec<String> {
    let mut visited = HashSet::new();
    let mut visiting = HashSet::new();
    let mut order = Vec::with_capacity(enums.len());

    fn visit(
        name: &str,
        enums: &IndexMap<String, CheckedEnum>,
        visited: &mut HashSet<String>,
        visiting: &mut HashSet<String>,
        order: &mut Vec<String>,
    ) {
        if visited.contains(name) || visiting.contains(name) {
            return;
        }
        visiting.insert(name.to_string());
        if let Some(en) = enums.get(name) {
            let mut deps = Vec::new();
            for v in &en.variants {
                for f in &v.fields {
                    if !f.is_boxed {
                        collect_direct_deps(&f.ty, &mut deps);
                    }
                }
            }
            for d in deps {
                if enums.contains_key(&d) {
                    visit(&d, enums, visited, visiting, order);
                }
            }
        }
        visiting.remove(name);
        visited.insert(name.to_string());
        order.push(name.to_string());
    }

    for k in enums.keys() {
        visit(k, enums, &mut visited, &mut visiting, &mut order);
    }
    order
}
