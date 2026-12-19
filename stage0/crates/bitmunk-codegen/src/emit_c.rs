use std::collections::{HashMap, HashSet};

use bitmunk_ast::{
    BinOp, Block, Expr, Literal, MatchArm, MockKind, Pattern, PatternFields, Stmt,
    TaggedInterpPart, TypeExpr, UnaryOp,
};
use bitmunk_sema::{CheckedEnum, CheckedFunction, CheckedProgram, CheckedStruct, CheckedType};

use crate::bir::{
    lower_program, resolve_type_expr_shallow, BirProgram, CodegenError, CodegenOptions, EmitMode,
};
use crate::c_util::{
    c_bm_str_expr, c_string_literal, mangle_ident, mangle_path, mangle_type_key, CodeWriter,
};

pub fn emit_c(checked: &CheckedProgram, opts: &CodegenOptions) -> Result<String, CodegenError> {
    let bir = lower_program(checked, opts)?;
    let mut emitter = CEmitter::new(bir, opts.clone());
    emitter.emit_all()
}

fn strip_outer_parens(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'(' || bytes[bytes.len() - 1] != b')' {
        return s;
    }
    let mut depth = 0i32;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 && i + 1 < bytes.len() {
                return s;
            }
        }
    }
    if depth == 0 {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

#[derive(Debug, Clone)]
pub(crate) struct LocalVar {
    pub(crate) c_name: String,
    pub(crate) ty: CheckedType,
}

#[derive(Debug, Clone)]
struct DeferEntry {
    block: Block,
    scope_depth: usize,
    #[allow(dead_code)]
    loop_depth: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct CExpr {
    pub(crate) code: String,
    pub(crate) ty: CheckedType,
}

pub(crate) struct CEmitter {
    pub(crate) bir: BirProgram,
    pub(crate) opts: CodegenOptions,
    tmp_counter: u64,
    hoisted_counter: u64,
    hoisted_decls: CodeWriter,
    hoisted_defs: CodeWriter,
    par_struct_defs: CodeWriter,
    par_struct_fields: HashMap<String, Vec<(String, CheckedType)>>,
    scopes: Vec<HashMap<String, LocalVar>>,
    defer_stack: Vec<DeferEntry>,
    in_defer: bool,
    loop_depth: usize,
    loop_scope_depths: Vec<usize>,
    current_ret_type: CheckedType,
    current_ensures: Vec<Expr>,
    current_file: String,
    current_fn_key: String,
    current_branch_cursor: usize,
    in_test_mode: bool,
    pub(crate) current_struct_where_self: Option<(String, CheckedType)>,
    pub(crate) fn_symbols: HashMap<String, String>,
    pub(crate) emitted_types_info: HashSet<String>,
}

impl CEmitter {
    fn new(bir: BirProgram, opts: CodegenOptions) -> Self {
        let mut fn_symbols = HashMap::new();
        for (key, f) in &bir.functions {
            let c_sym = if f.is_extern {
                f.base_name.clone()
            } else if f.is_method {
                let owner = f
                    .owner_type
                    .as_deref()
                    .map(mangle_type_key)
                    .unwrap_or_else(|| "Anon".to_string());
                format!("__bm_method_{owner}__{}", mangle_ident(&f.base_name))
            } else {
                format!("__bm_fn_{}", mangle_path(&f.module, &f.base_name))
            };
            fn_symbols.insert(key.clone(), c_sym.clone());
            fn_symbols.insert(f.qualified_name.clone(), c_sym.clone());
            fn_symbols
                .entry(f.name.clone())
                .or_insert_with(|| c_sym.clone());
            fn_symbols
                .entry(f.base_name.clone())
                .or_insert_with(|| c_sym.clone());
        }

        Self {
            bir,
            opts,
            tmp_counter: 0,
            hoisted_counter: 0,
            hoisted_decls: CodeWriter::new(),
            hoisted_defs: CodeWriter::new(),
            par_struct_defs: CodeWriter::new(),
            par_struct_fields: HashMap::new(),
            scopes: Vec::new(),
            defer_stack: Vec::new(),
            in_defer: false,
            loop_depth: 0,
            loop_scope_depths: Vec::new(),
            current_ret_type: CheckedType::Unit,
            current_ensures: Vec::new(),
            current_file: String::new(),
            current_fn_key: String::new(),
            current_branch_cursor: 0,
            in_test_mode: false,
            current_struct_where_self: None,
            fn_symbols,
            emitted_types_info: HashSet::new(),
        }
    }

    fn fresh_tmp(&mut self, prefix: &str) -> String {
        self.tmp_counter += 1;
        format!("__bm_{prefix}_{}", self.tmp_counter)
    }

    fn fresh_hoisted(&mut self) -> u64 {
        self.hoisted_counter += 1;
        self.hoisted_counter
    }

    pub(crate) fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    pub(crate) fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn bind_var(&mut self, name: &str, ty: CheckedType) -> String {
        self.tmp_counter += 1;
        let c_name = format!("_bm_v_{}_{}", mangle_ident(name), self.tmp_counter);
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                name.to_string(),
                LocalVar {
                    c_name: c_name.clone(),
                    ty,
                },
            );
        }
        c_name
    }

    fn lookup_var(&self, name: &str) -> Option<LocalVar> {
        for scope in self.scopes.iter().rev() {
            if let Some(v) = scope.get(name) {
                return Some(v.clone());
            }
        }
        None
    }

    fn collect_all_locals(&self) -> Vec<(String, LocalVar)> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for scope in self.scopes.iter().rev() {
            for (k, v) in scope {
                if seen.insert(k.clone()) {
                    out.push((k.clone(), v.clone()));
                }
            }
        }
        out.reverse();
        out
    }

    pub(crate) fn c_type(&self, ty: &CheckedType) -> String {
        match ty.peel_alias() {
            CheckedType::Int | CheckedType::Score { .. } => "int64_t".to_string(),
            CheckedType::Float => "double".to_string(),
            CheckedType::Decimal => "BmDecimal".to_string(),
            CheckedType::Bool => "bool".to_string(),
            CheckedType::Byte => "uint8_t".to_string(),
            CheckedType::Char => "uint32_t".to_string(),
            CheckedType::Unit | CheckedType::Never => "BmUnit".to_string(),
            CheckedType::Duration => "BmDuration".to_string(),
            CheckedType::Instant => "BmInstant".to_string(),
            CheckedType::Uuid => "BmUuid".to_string(),
            CheckedType::Str => "BmStr".to_string(),
            CheckedType::Bytes => "BmBytes".to_string(),
            CheckedType::StrBuf => "BmStrBuf*".to_string(),
            CheckedType::ByteBuf => "BmByteBuf*".to_string(),
            CheckedType::Json => "BmJson*".to_string(),
            CheckedType::Interp => "BmInterp".to_string(),
            CheckedType::List(_) => "BmList*".to_string(),
            CheckedType::Map(_, _) => "BmMap*".to_string(),
            CheckedType::Set(_) => "BmSet*".to_string(),
            CheckedType::Option(_) => {
                format!("BmOption_{}", mangle_type_key(&ty.peel_alias().mangled_name()))
            }
            CheckedType::Result(_, _) => {
                format!("BmResult_{}", mangle_type_key(&ty.peel_alias().mangled_name()))
            }
            CheckedType::Decision(_) => format!(
                "BmDecision_{}",
                mangle_type_key(&ty.peel_alias().mangled_name())
            ),
            CheckedType::Untrusted(_) => format!(
                "BmUntrusted_{}",
                mangle_type_key(&ty.peel_alias().mangled_name())
            ),
            CheckedType::Secret(_) => {
                format!("BmSecret_{}", mangle_type_key(&ty.peel_alias().mangled_name()))
            }
            CheckedType::Tuple(elems) => {
                if elems.is_empty() {
                    "BmUnit".to_string()
                } else {
                    format!("BmTuple_{}", mangle_type_key(&ty.peel_alias().mangled_name()))
                }
            }
            CheckedType::Fn { .. } => "void*".to_string(),
            CheckedType::Struct { name, args } | CheckedType::Enum { name, args } => {
                if name.starts_with("__bm_par_res_") {
                    return name.clone();
                }
                if args.is_empty() {
                    self.resolve_named_c_type(name)
                } else {
                    let mangled = mangle_type_key(&ty.peel_alias().mangled_name());
                    if self.bir.structs.contains_key(&mangled)
                        || self.bir.enums.contains_key(&mangled)
                    {
                        mangled
                    } else {
                        self.resolve_named_c_type(name)
                    }
                }
            }
            CheckedType::Alias { target, .. } => self.c_type(target),
            CheckedType::TypeParam(_) | CheckedType::Unknown => "int64_t".to_string(),
        }
    }

    pub(crate) fn resolve_named_c_type(&self, name: &str) -> String {
        if self.bir.structs.contains_key(name) || self.bir.enums.contains_key(name) {
            return mangle_type_key(name);
        }
        if let Some(m) = self.bir.type_display_to_mangled.get(name) {
            return m.clone();
        }
        if let Some(st) = self.bir.structs.values().find(|s| s.base_name == name) {
            return mangle_type_key(&st.name);
        }
        if let Some(en) = self.bir.enums.values().find(|e| e.base_name == name) {
            return mangle_type_key(&en.name);
        }
        mangle_type_key(name)
    }

    pub(crate) fn find_struct(&self, name: &str) -> Option<&CheckedStruct> {
        self.bir
            .structs
            .get(name)
            .or_else(|| self.bir.structs.values().find(|s| s.base_name == name))
            .or_else(|| {
                self.bir
                    .structs
                    .values()
                    .find(|s| mangle_type_key(&s.name) == name)
            })
    }

    pub(crate) fn find_enum(&self, name: &str) -> Option<&CheckedEnum> {
        self.bir
            .enums
            .get(name)
            .or_else(|| self.bir.enums.values().find(|e| e.base_name == name))
            .or_else(|| {
                self.bir
                    .enums
                    .values()
                    .find(|e| mangle_type_key(&e.name) == name)
            })
    }

    fn type_info_sym(&self, ty: &CheckedType) -> String {
        match ty.peel_alias() {
            CheckedType::Bool => "__bm_type_Bool".to_string(),
            CheckedType::Int | CheckedType::Byte => "__bm_type_Int".to_string(),
            CheckedType::Float => "__bm_type_Float".to_string(),
            CheckedType::Decimal => "__bm_type_Decimal".to_string(),
            CheckedType::Str | CheckedType::Char | CheckedType::Uuid => "__bm_type_Str".to_string(),
            CheckedType::Json => "__bm_type_Json".to_string(),
            CheckedType::Score { min, max } => {
                let k = mangle_type_key(&CheckedType::Score { min: *min, max: *max }.mangled_name());
                format!("__bm_type_{k}")
            }
            CheckedType::Struct { name, .. } | CheckedType::Enum { name, .. } => {
                format!("__bm_type_{}", self.resolve_named_c_type(name))
            }
            _ => "__bm_type_Str".to_string(),
        }
    }

    fn zero_val(&self, ty: &CheckedType) -> String {
        match ty.peel_alias() {
            CheckedType::Int
            | CheckedType::Score { .. }
            | CheckedType::Byte
            | CheckedType::Char
            | CheckedType::Unit
            | CheckedType::Never => "0".to_string(),
            CheckedType::Float => "0.0".to_string(),
            CheckedType::Bool => "false".to_string(),
            CheckedType::StrBuf
            | CheckedType::ByteBuf
            | CheckedType::Json
            | CheckedType::List(_)
            | CheckedType::Map(_, _)
            | CheckedType::Set(_)
            | CheckedType::Fn { .. } => "NULL".to_string(),
            _ => format!("(({}){{0}})", self.c_type(ty)),
        }
    }

    pub(crate) fn emit_line_dir(&self, w: &mut CodeWriter, line: u32, file: &str) {
        if self.opts.emit_line_directives && !file.is_empty() && line > 0 {
            w.emit_line_directive(line, file);
        }
    }

    fn emit_assert_call(&self, w: &mut CodeWriter, cond: &str, msg: &str, line: u32) {
        let assert_fn = if self.in_test_mode {
            "__bm_test_assert"
        } else {
            "bm_assert"
        };
        w.line(&format!(
            "{assert_fn}({cond}, {}, {}, {});",
            c_string_literal(msg),
            c_string_literal(&self.current_file),
            line as i32
        ));
    }

    fn emit_cov_fn_entry(&mut self, w: &mut CodeWriter, key: &str, fn_name: &str, module: &str) {
        let id = self
            .bir
            .fn_cov_ids
            .get(&format!("{module}::{fn_name}"))
            .or_else(|| self.bir.fn_cov_ids.get(&format!("fn:{module}::{fn_name}")))
            .or_else(|| self.bir.fn_cov_ids.get(key))
            .or_else(|| self.bir.fn_cov_ids.get(fn_name))
            .copied();
        if let Some(id) = id {
            let max_count = self.bir.cov_sites.len();
            w.line(&format!(
                "__bm_cov_hit({id}ULL, {max_count}ULL, __bm_cov_counters);"
            ));
        }
    }

    fn emit_cov_branch(&mut self, w: &mut CodeWriter) {
        let ids = self
            .bir
            .branch_cov_ids
            .get(&self.current_fn_key)
            .cloned()
            .unwrap_or_default();
        if self.current_branch_cursor < ids.len() {
            let id = ids[self.current_branch_cursor];
            self.current_branch_cursor += 1;
            let max_count = self.bir.cov_sites.len();
            w.line(&format!(
                "__bm_cov_hit({id}ULL, {max_count}ULL, __bm_cov_counters);"
            ));
        }
    }

    fn emit_all(&mut self) -> Result<String, CodegenError> {
        let mut out = CodeWriter::new();

        // 1. Headers — NEVER include bitmunk_ai.h when uses_ai == false!
        out.line_raw("/* Generated by bitmunk-codegen (strict C11) */");
        out.line_raw("#include \"bitmunk_rt.h\"");
        if self.bir.uses_ai {
            out.line_raw("#include \"bitmunk_ai.h\"");
            out.line_raw("extern void bm_ai_set_compiled_profile(BmStr profile);");
        }
        out.line_raw("#include <stdio.h>");
        out.line_raw("#include <inttypes.h>");
        out.line_raw("#include <math.h>");
        if matches!(self.opts.mode, EmitMode::TestBinary { .. }) {
            out.line_raw("#include <setjmp.h>");
        }
        out.blank();

        // 2. Preamble helpers
        self.emit_preamble_helpers(&mut out);

        // 3. Forward typedefs
        self.emit_forward_typedefs(&mut out);

        // 4. Structs & tagged-union enums (with ARC boxing)
        self.emit_structs_and_enums(&mut out);

        // 5. Option, Result, Decision, Untrusted, Secret, Tuple wrappers
        self.emit_wrapper_types(&mut out);

        // 6. Reflection tables + compile-time JSON Schemas
        self.emit_reflection_tables(&mut out);

        // 7. Liveness globals
        self.emit_liveness_globals(&mut out);

        // 8. Function prototypes
        self.emit_fn_prototypes(&mut out);

        // 9. Validation functions (`where` clauses & `Score` bounds)
        self.emit_validators(&mut out);

        // 10. JSON codecs & `Json.decode_validated<T>`
        self.emit_json_codecs(&mut out);

        // 11. Emit Bitmunk function bodies (collects hoisted par/par_map/race structs & helpers)
        let mut fn_bodies = CodeWriter::new();
        self.emit_function_bodies(&mut fn_bodies)?;

        // 12. Emit test bodies (only in TestBinary mode)
        let mut test_bodies = CodeWriter::new();
        if let EmitMode::TestBinary { live_ai } = self.opts.mode.clone() {
            self.emit_test_harness(&mut test_bodies, live_ai)?;
        }

        // Emit hoisted concurrency structs & functions before bodies
        if !self.par_struct_defs.is_empty() {
            out.append(&self.par_struct_defs);
            out.blank();
        }
        if !self.hoisted_decls.is_empty() {
            out.append(&self.hoisted_decls);
            out.blank();
        }
        if !self.hoisted_defs.is_empty() {
            out.append(&self.hoisted_defs);
            out.blank();
        }

        out.append(&fn_bodies);
        out.blank();

        match self.opts.mode.clone() {
            EmitMode::TestBinary { .. } => {
                out.append(&test_bodies);
            }
            EmitMode::AppBinary {
                emit_liveness,
                liveness_path,
                ..
            } => {
                self.emit_app_main(&mut out, emit_liveness, &liveness_path);
            }
        }

        Ok(out.into_string())
    }

    fn emit_function_bodies(&mut self, out: &mut CodeWriter) -> Result<(), CodegenError> {
        let fn_keys: Vec<String> = self.bir.functions.keys().cloned().collect();
        for key in fn_keys {
            let Some(func) = self.bir.functions.get(&key).cloned() else {
                continue;
            };
            if func.is_extern {
                continue;
            }
            if !func.type_params.is_empty() && func.type_args.is_empty() {
                continue;
            }
            let Some(ast) = func.ast.clone() else {
                continue;
            };
            self.emit_single_function(out, &key, &func, &ast.body)?;
        }
        Ok(())
    }

    fn emit_single_function(
        &mut self,
        out: &mut CodeWriter,
        key: &str,
        func: &CheckedFunction,
        body: &Block,
    ) -> Result<(), CodegenError> {
        let c_sym = self
            .fn_symbols
            .get(key)
            .cloned()
            .unwrap_or_else(|| format!("__bm_fn_{}", mangle_ident(&func.base_name)));
        let c_ret = self.c_type(&func.ret_type);
        let params_sig = if func.params.is_empty() {
            "void".to_string()
        } else {
            func.params
                .iter()
                .map(|p| format!("{} _p_{}", self.c_type(&p.ty), mangle_ident(&p.name)))
                .collect::<Vec<_>>()
                .join(", ")
        };

        self.scopes.clear();
        self.defer_stack.clear();
        self.in_defer = false;
        self.loop_depth = 0;
        self.loop_scope_depths.clear();
        self.current_ret_type = func.ret_type.clone();
        self.current_ensures = func.ensures.clone();
        self.current_file = func.file.clone();
        self.current_fn_key = format!("{}::{}", func.module, func.base_name);
        if !self.bir.branch_cov_ids.contains_key(&self.current_fn_key) {
            self.current_fn_key = func.base_name.clone();
        }
        self.current_branch_cursor = 0;
        self.in_test_mode = false;

        self.emit_line_dir(out, func.span.line, &func.file);
        out.line(&format!("static {c_ret} {c_sym}({params_sig}) {{"));
        out.push_indent();
        self.push_scope();

        // Bind parameters to local scope
        for p in &func.params {
            let p_c = format!("_p_{}", mangle_ident(&p.name));
            if let Some(scope) = self.scopes.last_mut() {
                scope.insert(
                    p.name.clone(),
                    LocalVar {
                        c_name: p_c,
                        ty: p.ty.clone(),
                    },
                );
            }
        }

        // Liveness coverage counter on function entry
        self.emit_cov_fn_entry(out, key, &func.base_name, &func.module);

        // Contract `requires` entry assertions
        for req in &func.requires {
            let cond = self.emit_expr(out, req);
            self.emit_assert_call(out, &cond.code, "precondition (requires) failed", req.span().line);
        }

        // Body
        let tail_val = self.emit_block_inner(out, body, true);

        // Unwind any remaining defers at function exit
        self.emit_defers_from(out, 0);

        if let Some(tv) = tail_val {
            let ret_expr = self.coerce_expr(out, tv, &func.ret_type);
            let ret_tmp = self.fresh_tmp("ret");
            out.line(&format!("{c_ret} {ret_tmp} = {};", ret_expr.code));
            self.emit_ensures_checks(out, &ret_tmp, &func.ret_type);
            out.line(&format!("return {ret_tmp};"));
        } else {
            let z = self.zero_val(&func.ret_type);
            if matches!(func.ret_type.peel_alias(), CheckedType::Unit | CheckedType::Never) {
                self.emit_ensures_checks(out, "BM_UNIT", &CheckedType::Unit);
                out.line("return BM_UNIT;");
            } else {
                out.line(&format!("return {z};"));
            }
        }

        self.pop_scope();
        out.pop_indent();
        out.line("}");
        out.blank();
        out.reset_line_directive();
        Ok(())
    }

    fn emit_ensures_checks(&mut self, w: &mut CodeWriter, ret_tmp: &str, ret_ty: &CheckedType) {
        if self.current_ensures.is_empty() {
            return;
        }
        let ensures = self.current_ensures.clone();
        self.push_scope();
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                "result".to_string(),
                LocalVar {
                    c_name: ret_tmp.to_string(),
                    ty: ret_ty.clone(),
                },
            );
        }
        for ens in &ensures {
            let cond = self.emit_expr(w, ens);
            self.emit_assert_call(
                w,
                &cond.code,
                "postcondition (ensures) failed",
                ens.span().line,
            );
        }
        self.pop_scope();
    }

    fn emit_defers_from(&mut self, w: &mut CodeWriter, min_scope_depth: usize) {
        if self.in_defer {
            return;
        }
        let entries: Vec<DeferEntry> = self
            .defer_stack
            .iter()
            .rev()
            .filter(|e| e.scope_depth >= min_scope_depth)
            .cloned()
            .collect();
        if entries.is_empty() {
            return;
        }
        self.in_defer = true;
        for entry in entries {
            self.push_scope();
            let _ = self.emit_block_inner(w, &entry.block, false);
            self.pop_scope();
        }
        self.in_defer = false;
    }

    fn emit_block_inner(
        &mut self,
        w: &mut CodeWriter,
        block: &Block,
        is_fn_root: bool,
    ) -> Option<CExpr> {
        let depth = self.scopes.len();
        for stmt in &block.stmts {
            self.emit_stmt(w, stmt);
        }
        let tail = block.tail.as_ref().map(|e| self.emit_expr(w, e));

        if !is_fn_root {
            // Execute defers registered in this block in LIFO order before popping them.
            if !self.in_defer {
                let block_defers: Vec<Block> = self
                    .defer_stack
                    .iter()
                    .rev()
                    .filter(|e| e.scope_depth == depth)
                    .map(|e| e.block.clone())
                    .collect();
                if !block_defers.is_empty() {
                    self.in_defer = true;
                    for dblock in block_defers {
                        self.push_scope();
                        let _ = self.emit_block_inner(w, &dblock, false);
                        self.pop_scope();
                    }
                    self.in_defer = false;
                }
            }
            self.defer_stack.retain(|e| e.scope_depth < depth);
        }

        tail
    }

    fn emit_stmt(&mut self, w: &mut CodeWriter, stmt: &Stmt) {
        match stmt {
            Stmt::Let {
                pattern, ty, value, span, ..
            } => {
                self.emit_line_dir(w, span.line, &self.current_file);
                let val = self.emit_expr(w, value);
                let resolved_ty = ty
                    .as_ref()
                    .map(|te| {
                        resolve_type_expr_shallow(
                            te,
                            &self.bir.structs,
                            &self.bir.enums,
                            &self.bir.type_aliases,
                        )
                    })
                    .unwrap_or_else(|| val.ty.clone());
                let coerced = self.coerce_expr(w, val, &resolved_ty);
                self.emit_let_pattern(w, pattern, coerced, &resolved_ty);
            }
            Stmt::Assign {
                target,
                value,
                span,
            } => {
                self.emit_line_dir(w, span.line, &self.current_file);
                let lhs = self.emit_lvalue(w, target);
                let rhs = self.emit_expr(w, value);
                let coerced = self.coerce_expr(w, rhs, &lhs.ty);
                w.line(&format!("{} = {};", lhs.code, coerced.code));
            }
            Stmt::Return { value, span } => {
                self.emit_line_dir(w, span.line, &self.current_file);
                let ret_ty = self.current_ret_type.clone();
                if let Some(expr) = value {
                    let val = self.emit_expr(w, expr);
                    let coerced = self.coerce_expr(w, val, &ret_ty);
                    let ret_tmp = self.fresh_tmp("ret");
                    w.line(&format!("{} {ret_tmp} = {};", self.c_type(&ret_ty), coerced.code));
                    self.emit_defers_from(w, 0);
                    self.emit_ensures_checks(w, &ret_tmp, &ret_ty);
                    w.line(&format!("return {ret_tmp};"));
                } else {
                    self.emit_defers_from(w, 0);
                    self.emit_ensures_checks(w, "BM_UNIT", &CheckedType::Unit);
                    w.line(&format!("return {};", self.zero_val(&ret_ty)));
                }
            }
            Stmt::While { cond, body, span } => {
                self.emit_line_dir(w, span.line, &self.current_file);
                w.line("while (1) {");
                w.push_indent();
                let c = self.emit_expr(w, cond);
                w.line(&format!("if (!({})) break;", c.code));
                self.loop_depth += 1;
                self.push_scope();
                self.loop_scope_depths.push(self.scopes.len());
                let _ = self.emit_block_inner(w, body, false);
                self.loop_scope_depths.pop();
                self.pop_scope();
                self.loop_depth -= 1;
                w.pop_indent();
                w.line("}");
            }
            Stmt::For {
                pattern,
                iter,
                body,
                span,
            } => {
                self.emit_line_dir(w, span.line, &self.current_file);
                if let Expr::Range { start, end, .. } = iter {
                    let s = self.emit_expr(w, start);
                    let e = self.emit_expr(w, end);
                    let idx_v = self.fresh_tmp("idx");
                    let end_v = self.fresh_tmp("end");
                    w.line(&format!("int64_t {idx_v} = (int64_t)({});", s.code));
                    w.line(&format!("int64_t {end_v} = (int64_t)({});", e.code));
                    w.line(&format!("for (; {idx_v} < {end_v}; {idx_v}++) {{"));
                    w.push_indent();
                    self.loop_depth += 1;
                    self.push_scope();
                    self.loop_scope_depths.push(self.scopes.len());
                    self.emit_let_pattern(
                        w,
                        pattern,
                        CExpr {
                            code: idx_v,
                            ty: CheckedType::Int,
                        },
                        &CheckedType::Int,
                    );
                    let _ = self.emit_block_inner(w, body, false);
                    self.loop_scope_depths.pop();
                    self.pop_scope();
                    self.loop_depth -= 1;
                    w.pop_indent();
                    w.line("}");
                } else {
                    let list_expr = self.emit_expr(w, iter);
                    let elem_ty = match list_expr.ty.peel_alias() {
                        CheckedType::List(inner) => (**inner).clone(),
                        CheckedType::Set(_) => CheckedType::Str,
                        _ => CheckedType::Int,
                    };
                    let lv = self.fresh_tmp("list");
                    let len_v = self.fresh_tmp("len");
                    let i_v = self.fresh_tmp("fi");
                    w.line(&format!("const BmList* {lv} = {};", list_expr.code));
                    w.line(&format!("uint64_t {len_v} = bm_list_len({lv});"));
                    w.line(&format!("for (uint64_t {i_v} = 0; {i_v} < {len_v}; {i_v}++) {{"));
                    w.push_indent();
                    let ev = self.fresh_tmp("elem");
                    let ect = self.c_type(&elem_ty);
                    w.line(&format!("{ect} {ev} = {};", self.zero_val(&elem_ty)));
                    w.line(&format!("bm_list_get({lv}, {i_v}, &{ev});"));
                    self.loop_depth += 1;
                    self.push_scope();
                    self.loop_scope_depths.push(self.scopes.len());
                    self.emit_let_pattern(
                        w,
                        pattern,
                        CExpr {
                            code: ev,
                            ty: elem_ty.clone(),
                        },
                        &elem_ty,
                    );
                    let _ = self.emit_block_inner(w, body, false);
                    self.loop_scope_depths.pop();
                    self.pop_scope();
                    self.loop_depth -= 1;
                    w.pop_indent();
                    w.line("}");
                }
            }
            Stmt::Break { span } => {
                self.emit_line_dir(w, span.line, &self.current_file);
                if let Some(&ld) = self.loop_scope_depths.last() {
                    self.emit_defers_from(w, ld);
                }
                w.line("break;");
            }
            Stmt::Continue { span } => {
                self.emit_line_dir(w, span.line, &self.current_file);
                if let Some(&ld) = self.loop_scope_depths.last() {
                    self.emit_defers_from(w, ld);
                }
                w.line("continue;");
            }
            Stmt::Defer { body, .. } => {
                self.defer_stack.push(DeferEntry {
                    block: body.clone(),
                    scope_depth: self.scopes.len(),
                    loop_depth: self.loop_depth,
                });
            }
            Stmt::Expr { expr, span, .. } => {
                self.emit_line_dir(w, span.line, &self.current_file);
                let ex = self.emit_expr(w, expr);
                if !ex.code.is_empty() && ex.code != "BM_UNIT" {
                    w.line(&format!("(void)({});", ex.code));
                }
            }
        }
    }

    fn emit_let_pattern(&mut self, w: &mut CodeWriter, pat: &Pattern, val: CExpr, ty: &CheckedType) {
        match pat {
            Pattern::Wildcard(_) => {
                w.line(&format!("(void)({});", val.code));
            }
            Pattern::Ident { name, .. } => {
                let c_name = self.bind_var(name, ty.clone());
                let c_ty = self.c_type(ty);
                w.line(&format!("{c_ty} {c_name} = {};", val.code));
            }
            Pattern::Tuple { elems, .. } => {
                let tmp = self.fresh_tmp("tup");
                let c_ty = self.c_type(ty);
                w.line(&format!("{c_ty} {tmp} = {};", val.code));
                let elem_tys: Vec<CheckedType> = match ty.peel_alias() {
                    CheckedType::Tuple(ts) => ts.clone(),
                    _ => vec![CheckedType::Unknown; elems.len()],
                };
                for (i, ep) in elems.iter().enumerate() {
                    let et = elem_tys.get(i).cloned().unwrap_or(CheckedType::Int);
                    self.emit_let_pattern(
                        w,
                        ep,
                        CExpr {
                            code: format!("{tmp}.f{i}"),
                            ty: et.clone(),
                        },
                        &et,
                    );
                }
            }
            _ => {
                w.line(&format!("(void)({});", val.code));
            }
        }
    }

    fn emit_lvalue(&mut self, w: &mut CodeWriter, target: &Expr) -> CExpr {
        match target {
            Expr::Ident { name, .. } => {
                if let Some(v) = self.lookup_var(name) {
                    CExpr {
                        code: v.c_name,
                        ty: v.ty,
                    }
                } else {
                    CExpr {
                        code: mangle_ident(name),
                        ty: CheckedType::Unknown,
                    }
                }
            }
            Expr::Field { object, field, .. } => {
                let obj = self.emit_lvalue(w, object);
                let fty = self.lookup_field_type(&obj.ty, field);
                CExpr {
                    code: format!("{}.{}", obj.code, mangle_ident(field)),
                    ty: fty,
                }
            }
            _ => self.emit_expr(w, target),
        }
    }

    fn lookup_field_type(&self, obj_ty: &CheckedType, field: &str) -> CheckedType {
        match obj_ty.peel_alias() {
            CheckedType::Struct { name, .. } => {
                if let Some(fields) = self.par_struct_fields.get(name) {
                    if let Some((_, t)) = fields.iter().find(|(n, _)| n == field) {
                        return t.clone();
                    }
                }
                if let Some(st) = self.find_struct(name) {
                    if let Some(f) = st.fields.iter().find(|f| f.name == field) {
                        return f.ty.clone();
                    }
                }
                CheckedType::Unknown
            }
            CheckedType::Decision(inner) => match field {
                "value" => (**inner).clone(),
                "confidence" | "expected" => CheckedType::Float,
                "probs" => CheckedType::Map(Box::new(CheckedType::Str), Box::new(CheckedType::Float)),
                "route_review" => CheckedType::Bool,
                "model_used" => CheckedType::Str,
                _ => CheckedType::Unknown,
            },
            CheckedType::Duration | CheckedType::Instant => CheckedType::Int,
            CheckedType::Tuple(elems) => {
                if let Ok(idx) = field.parse::<usize>() {
                    elems.get(idx).cloned().unwrap_or(CheckedType::Unknown)
                } else {
                    CheckedType::Unknown
                }
            }
            _ => CheckedType::Unknown,
        }
    }

    fn coerce_expr(&mut self, w: &mut CodeWriter, expr: CExpr, target: &CheckedType) -> CExpr {
        let _ = w;
        if matches!(target.peel_alias(), CheckedType::Unit) {
            return CExpr {
                code: expr.code,
                ty: CheckedType::Unit,
            };
        }
        if matches!(expr.ty.peel_alias(), CheckedType::Never) {
            return CExpr {
                code: self.zero_val(target),
                ty: target.clone(),
            };
        }
        // Handle Ok/Err/Some/None placeholder coercions seamlessly
        expr
    }

    pub(crate) fn emit_expr(&mut self, w: &mut CodeWriter, expr: &Expr) -> CExpr {
        match expr {
            Expr::Lit { lit, .. } => self.emit_lit(lit),
            Expr::Ident { name, .. } => {
                if name == "self" {
                    if let Some((ref self_code, ref self_ty)) = self.current_struct_where_self {
                        return CExpr {
                            code: self_code.clone(),
                            ty: self_ty.clone(),
                        };
                    }
                }
                if name == "None" {
                    if let CheckedType::Option(inner) = self.current_ret_type.peel_alias().clone() {
                        let k = mangle_type_key(&CheckedType::Option(inner.clone()).mangled_name());
                        return CExpr {
                            code: format!("__bm_none_{k}()"),
                            ty: CheckedType::Option(inner),
                        };
                    }
                    let k = mangle_type_key(&CheckedType::Option(Box::new(CheckedType::Str)).mangled_name());
                    return CExpr {
                        code: format!("__bm_none_{k}()"),
                        ty: CheckedType::Option(Box::new(CheckedType::Str)),
                    };
                }
                if let Some(v) = self.lookup_var(name) {
                    CExpr {
                        code: v.c_name,
                        ty: v.ty,
                    }
                } else if let Some(sym) = self.fn_symbols.get(name) {
                    CExpr {
                        code: sym.clone(),
                        ty: CheckedType::Fn {
                            params: Vec::new(),
                            ret: Box::new(CheckedType::Unknown),
                        },
                    }
                } else {
                    CExpr {
                        code: mangle_ident(name),
                        ty: CheckedType::Unknown,
                    }
                }
            }
            Expr::Path { segments, .. } => self.emit_path_expr(segments),
            Expr::TaggedStr { tag, parts, .. } => self.emit_tagged_str(w, tag, parts),
            Expr::Binary {
                op, lhs, rhs, span, ..
            } => self.emit_binary(w, *op, lhs, rhs, span.line),
            Expr::Unary {
                op, expr: inner, span,
            } => self.emit_unary(w, *op, inner, span.line),
            Expr::Field { object, field, .. } => self.emit_field(w, object, field),
            Expr::Index { object, index, .. } => self.emit_index(w, object, index),
            Expr::Call {
                callee,
                type_args,
                args,
                span,
            } => self.emit_call(w, callee, type_args, args, span.line),
            Expr::MethodCall {
                receiver,
                method,
                type_args,
                args,
                span,
            } => self.emit_method_call(w, receiver, method, type_args, args, span.line),
            Expr::Try { expr: inner, span } => self.emit_try(w, inner, span.line),
            Expr::Range { start, end, .. } => {
                let _ = (start, end);
                CExpr {
                    code: "0".to_string(),
                    ty: CheckedType::Int,
                }
            }
            Expr::StructLit {
                path,
                type_args,
                fields,
                ..
            } => self.emit_struct_lit(w, path, type_args, fields),
            Expr::Tuple { elems, .. } => self.emit_tuple(w, elems),
            Expr::List { elems, .. } => self.emit_list(w, elems),
            Expr::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => self.emit_if(w, cond, then_branch, else_branch.as_deref()),
            Expr::Match {
                scrutinee, arms, ..
            } => self.emit_match(w, scrutinee, arms),
            Expr::Block(b) => {
                self.push_scope();
                let res = self.emit_block_inner(w, b, false);
                self.pop_scope();
                res.unwrap_or(CExpr {
                    code: "BM_UNIT".to_string(),
                    ty: CheckedType::Unit,
                })
            }
            Expr::Closure { .. } => CExpr {
                code: "NULL".to_string(),
                ty: CheckedType::Fn {
                    params: Vec::new(),
                    ret: Box::new(CheckedType::Unknown),
                },
            },
            Expr::Decide {
                type_arg,
                context,
                question,
                span,
            } => self.emit_decide(w, type_arg, context, question, span.line),
            Expr::Answer {
                type_arg,
                context,
                prompt,
                span,
            } => self.emit_answer(w, type_arg, context, prompt, span.line),
            Expr::Par {
                fields,
                timeout,
                span,
            } => self.emit_par(w, fields, timeout.as_deref(), span.line),
            Expr::ParMap {
                list,
                limit,
                timeout,
                mapper,
                span,
            } => self.emit_par_map(
                w,
                list,
                limit.as_deref(),
                timeout.as_deref(),
                mapper,
                span.line,
            ),
            Expr::Race {
                branches,
                timeout,
                span,
            } => self.emit_race(w, branches, timeout.as_deref(), span.line),
        }
    }

    fn emit_lit(&self, lit: &Literal) -> CExpr {
        match lit {
            Literal::Int(v) => CExpr {
                code: format!("((int64_t){v}LL)"),
                ty: CheckedType::Int,
            },
            Literal::Float(v) => CExpr {
                code: format!("{v:?}"),
                ty: CheckedType::Float,
            },
            Literal::Decimal(s) => CExpr {
                code: format!("__bm_dec_lit({})", c_string_literal(s)),
                ty: CheckedType::Decimal,
            },
            Literal::Duration(ns) => CExpr {
                code: format!("__bm_dur_ns({ns}LL)"),
                ty: CheckedType::Duration,
            },
            Literal::Str(s) => CExpr {
                code: c_bm_str_expr(s),
                ty: CheckedType::Str,
            },
            Literal::Char(c) => CExpr {
                code: format!("((uint32_t){}U)", *c as u32),
                ty: CheckedType::Char,
            },
            Literal::Bool(b) => CExpr {
                code: if *b { "true" } else { "false" }.to_string(),
                ty: CheckedType::Bool,
            },
        }
    }

    fn emit_path_expr(&self, segments: &[String]) -> CExpr {
        if segments.len() == 2 {
            let ty_name = &segments[0];
            let var_name = &segments[1];
            if let Some(en) = self.find_enum(ty_name) {
                let cname = mangle_type_key(&en.name);
                let vname = mangle_ident(var_name);
                return CExpr {
                    code: format!("__bm_mk_{cname}_{vname}()"),
                    ty: CheckedType::Enum {
                        name: en.name.clone(),
                        args: en.type_args.clone(),
                    },
                };
            }
        }
        let joined = segments.join("::");
        if let Some(sym) = self.fn_symbols.get(&joined) {
            return CExpr {
                code: sym.clone(),
                ty: CheckedType::Unknown,
            };
        }
        CExpr {
            code: mangle_ident(&joined),
            ty: CheckedType::Unknown,
        }
    }

    fn emit_tagged_str(
        &mut self,
        w: &mut CodeWriter,
        tag: &str,
        parts: &[TaggedInterpPart],
    ) -> CExpr {
        let mut lit_chunks: Vec<String> = Vec::new();
        let mut arg_exprs: Vec<CExpr> = Vec::new();
        let mut cur_lit = String::new();
        for p in parts {
            match p {
                TaggedInterpPart::Lit(s) => cur_lit.push_str(s),
                TaggedInterpPart::Expr(ex) => {
                    lit_chunks.push(std::mem::take(&mut cur_lit));
                    let ev = self.emit_expr(w, ex);
                    arg_exprs.push(ev);
                }
            }
        }
        lit_chunks.push(cur_lit);

        let id = self.fresh_tmp("interp");
        let parts_arr = format!("{id}_parts");
        let args_arr = format!("{id}_args");
        let taint_arr = format!("{id}_taint");

        let parts_inits: Vec<String> = lit_chunks
            .iter()
            .map(|s| crate::c_util::c_bm_str_const(s))
            .collect();
        w.line(&format!(
            "static const BmStr {parts_arr}[{}] = {{ {} }};",
            parts_inits.len().max(1),
            if parts_inits.is_empty() {
                crate::c_util::c_bm_str_const("")
            } else {
                parts_inits.join(", ")
            }
        ));

        let args_len = arg_exprs.len();
        let mut arg_codes = Vec::with_capacity(args_len);
        let mut taint_flags = Vec::with_capacity(args_len);
        for ae in &arg_exprs {
            let is_tainted = ae.ty.is_untrusted();
            taint_flags.push(if is_tainted { "1" } else { "0" });
            let as_str = self.expr_to_bm_str(w, ae);
            arg_codes.push(as_str);
        }

        if args_len == 0 {
            w.line(&format!(
                "BmInterp {id} = {{ {}, {parts_arr}, {}ULL, NULL, NULL, 0ULL }};",
                c_bm_str_expr(tag),
                lit_chunks.len()
            ));
        } else {
            w.line(&format!(
                "BmStr {args_arr}[{args_len}] = {{ {} }};",
                arg_codes.join(", ")
            ));
            w.line(&format!(
                "uint8_t {taint_arr}[{args_len}] = {{ {} }};",
                taint_flags.join(", ")
            ));
            w.line(&format!(
                "BmInterp {id} = {{ {}, {parts_arr}, {}ULL, {args_arr}, {taint_arr}, {args_len}ULL }};",
                c_bm_str_expr(tag),
                lit_chunks.len()
            ));
        }

        CExpr {
            code: id,
            ty: CheckedType::Interp,
        }
    }

    fn expr_to_bm_str(&mut self, w: &mut CodeWriter, ex: &CExpr) -> String {
        match ex.ty.peel_alias() {
            CheckedType::Str => ex.code.clone(),
            CheckedType::Int | CheckedType::Score { .. } | CheckedType::Byte => {
                format!("bm_int_to_str((int64_t)({}))", ex.code)
            }
            CheckedType::Float => format!("bm_float_to_str({})", ex.code),
            CheckedType::Bool => format!("bm_bool_to_str({})", ex.code),
            CheckedType::Decimal => format!("bm_dec_to_str({})", ex.code),
            CheckedType::Uuid => format!("bm_uuid_to_str({})", ex.code),
            CheckedType::Char => format!("__bm_char_to_str({})", ex.code),
            CheckedType::Interp => format!("__bm_interp_to_str({})", ex.code),
            CheckedType::Json => format!("bm_json_stringify({})", ex.code),
            CheckedType::Untrusted(inner) => {
                let inner_ex = CExpr {
                    code: format!("({}).inner", ex.code),
                    ty: (**inner).clone(),
                };
                self.expr_to_bm_str(w, &inner_ex)
            }
            CheckedType::Struct { name, .. } | CheckedType::Enum { name, .. } => {
                let cname = self.resolve_named_c_type(name);
                let tmp = self.fresh_tmp("strctx");
                w.line(&format!("{cname} {tmp} = {};", ex.code));
                format!("__bm_json_to_str_owned(__bm_to_json_{cname}(&{tmp}))")
            }
            _ => c_bm_str_expr(""),
        }
    }

    fn emit_binary(
        &mut self,
        w: &mut CodeWriter,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        line: u32,
    ) -> CExpr {
        let l = self.emit_expr(w, lhs);
        let r = self.emit_expr(w, rhs);
        let l_ty = l.ty.peel_alias();

        // String operations
        if matches!(l_ty, CheckedType::Str) || matches!(r.ty.peel_alias(), CheckedType::Str) {
            return match op {
                BinOp::Add => CExpr {
                    code: format!("bm_str_concat({}, {})", l.code, r.code),
                    ty: CheckedType::Str,
                },
                BinOp::Eq => CExpr {
                    code: format!("bm_str_eq({}, {})", l.code, r.code),
                    ty: CheckedType::Bool,
                },
                BinOp::Neq => CExpr {
                    code: format!("__bm_str_neq({}, {})", l.code, r.code),
                    ty: CheckedType::Bool,
                },
                _ => CExpr {
                    code: format!("bm_str_eq({}, {})", l.code, r.code),
                    ty: CheckedType::Bool,
                },
            };
        }

        // Exact Decimal operations
        if matches!(l_ty, CheckedType::Decimal) || matches!(r.ty.peel_alias(), CheckedType::Decimal)
        {
            return match op {
                BinOp::Add => CExpr {
                    code: format!("bm_dec_add({}, {})", l.code, r.code),
                    ty: CheckedType::Decimal,
                },
                BinOp::Sub => CExpr {
                    code: format!("bm_dec_sub({}, {})", l.code, r.code),
                    ty: CheckedType::Decimal,
                },
                BinOp::Mul => CExpr {
                    code: format!("bm_dec_mul({}, {})", l.code, r.code),
                    ty: CheckedType::Decimal,
                },
                BinOp::Div => CExpr {
                    code: format!("bm_dec_div({}, {})", l.code, r.code),
                    ty: CheckedType::Decimal,
                },
                BinOp::Eq => CExpr {
                    code: format!("bm_dec_eq({}, {})", l.code, r.code),
                    ty: CheckedType::Bool,
                },
                BinOp::Neq => CExpr {
                    code: format!("(!bm_dec_eq({}, {}))", l.code, r.code),
                    ty: CheckedType::Bool,
                },
                BinOp::Lt => CExpr {
                    code: format!("(bm_dec_cmp({}, {}) < 0)", l.code, r.code),
                    ty: CheckedType::Bool,
                },
                BinOp::LtEq => CExpr {
                    code: format!("(bm_dec_cmp({}, {}) <= 0)", l.code, r.code),
                    ty: CheckedType::Bool,
                },
                BinOp::Gt => CExpr {
                    code: format!("(bm_dec_cmp({}, {}) > 0)", l.code, r.code),
                    ty: CheckedType::Bool,
                },
                BinOp::GtEq => CExpr {
                    code: format!("(bm_dec_cmp({}, {}) >= 0)", l.code, r.code),
                    ty: CheckedType::Bool,
                },
                _ => CExpr {
                    code: format!("bm_dec_eq({}, {})", l.code, r.code),
                    ty: CheckedType::Bool,
                },
            };
        }

        // UUID equality
        if matches!(l_ty, CheckedType::Uuid) {
            return CExpr {
                code: match op {
                    BinOp::Neq => format!("(!bm_uuid_eq({}, {}))", l.code, r.code),
                    _ => format!("bm_uuid_eq({}, {})", l.code, r.code),
                },
                ty: CheckedType::Bool,
            };
        }

        // Enum tag equality (unit enums)
        if matches!(l_ty, CheckedType::Enum { .. }) {
            return match op {
                BinOp::Eq => CExpr {
                    code: format!("(({}).tag == ({}).tag)", l.code, r.code),
                    ty: CheckedType::Bool,
                },
                BinOp::Neq => CExpr {
                    code: format!("(({}).tag != ({}).tag)", l.code, r.code),
                    ty: CheckedType::Bool,
                },
                _ => CExpr {
                    code: "false".to_string(),
                    ty: CheckedType::Bool,
                },
            };
        }

        // Float arithmetic
        if matches!(l_ty, CheckedType::Float) || matches!(r.ty.peel_alias(), CheckedType::Float) {
            let sym = match op {
                BinOp::Add => "+",
                BinOp::Sub => "-",
                BinOp::Mul => "*",
                BinOp::Div => "/",
                BinOp::Mod => {
                    return CExpr {
                        code: format!("fmod({}, {})", l.code, r.code),
                        ty: CheckedType::Float,
                    }
                }
                BinOp::Eq => "==",
                BinOp::Neq => "!=",
                BinOp::Lt => "<",
                BinOp::LtEq => "<=",
                BinOp::Gt => ">",
                BinOp::GtEq => ">=",
                BinOp::And => "&&",
                BinOp::Or => "||",
            };
            let res_ty = match op {
                BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div => CheckedType::Float,
                _ => CheckedType::Bool,
            };
            return CExpr {
                code: format!("(({}) {sym} ({}))", l.code, r.code),
                ty: res_ty,
            };
        }

        // Checked signed 64-bit integer arithmetic!
        let _ = line;
        match op {
            BinOp::Add => CExpr {
                code: format!(
                    "bm_checked_add_i64((int64_t)({}), (int64_t)({}), __FILE__, __LINE__)",
                    l.code, r.code
                ),
                ty: CheckedType::Int,
            },
            BinOp::Sub => CExpr {
                code: format!(
                    "bm_checked_sub_i64((int64_t)({}), (int64_t)({}), __FILE__, __LINE__)",
                    l.code, r.code
                ),
                ty: CheckedType::Int,
            },
            BinOp::Mul => CExpr {
                code: format!(
                    "bm_checked_mul_i64((int64_t)({}), (int64_t)({}), __FILE__, __LINE__)",
                    l.code, r.code
                ),
                ty: CheckedType::Int,
            },
            BinOp::Div => CExpr {
                code: format!(
                    "bm_checked_div_i64((int64_t)({}), (int64_t)({}), __FILE__, __LINE__)",
                    l.code, r.code
                ),
                ty: CheckedType::Int,
            },
            BinOp::Mod => CExpr {
                code: format!(
                    "bm_checked_mod_i64((int64_t)({}), (int64_t)({}), __FILE__, __LINE__)",
                    l.code, r.code
                ),
                ty: CheckedType::Int,
            },
            BinOp::Eq => CExpr {
                code: format!("(({}) == ({}))", l.code, r.code),
                ty: CheckedType::Bool,
            },
            BinOp::Neq => CExpr {
                code: format!("(({}) != ({}))", l.code, r.code),
                ty: CheckedType::Bool,
            },
            BinOp::Lt => CExpr {
                code: format!("(({}) < ({}))", l.code, r.code),
                ty: CheckedType::Bool,
            },
            BinOp::LtEq => CExpr {
                code: format!("(({}) <= ({}))", l.code, r.code),
                ty: CheckedType::Bool,
            },
            BinOp::Gt => CExpr {
                code: format!("(({}) > ({}))", l.code, r.code),
                ty: CheckedType::Bool,
            },
            BinOp::GtEq => CExpr {
                code: format!("(({}) >= ({}))", l.code, r.code),
                ty: CheckedType::Bool,
            },
            BinOp::And => CExpr {
                code: format!("(({}) && ({}))", l.code, r.code),
                ty: CheckedType::Bool,
            },
            BinOp::Or => CExpr {
                code: format!("(({}) || ({}))", l.code, r.code),
                ty: CheckedType::Bool,
            },
        }
    }

    fn emit_unary(&mut self, w: &mut CodeWriter, op: UnaryOp, inner: &Expr, line: u32) -> CExpr {
        let _ = line;
        let v = self.emit_expr(w, inner);
        match op {
            UnaryOp::Not => CExpr {
                code: format!("(!({}))", v.code),
                ty: CheckedType::Bool,
            },
            UnaryOp::Neg => {
                if matches!(v.ty.peel_alias(), CheckedType::Float) {
                    CExpr {
                        code: format!("(-({}))", v.code),
                        ty: CheckedType::Float,
                    }
                } else {
                    CExpr {
                        code: format!(
                            "bm_checked_neg_i64((int64_t)({}), __FILE__, __LINE__)",
                            v.code
                        ),
                        ty: CheckedType::Int,
                    }
                }
            }
        }
    }

    fn emit_field(&mut self, w: &mut CodeWriter, object: &Expr, field: &str) -> CExpr {
        let obj = self.emit_expr(w, object);
        let fty = self.lookup_field_type(&obj.ty, field);
        CExpr {
            code: format!("({}).{}", obj.code, mangle_ident(field)),
            ty: fty,
        }
    }

    fn emit_index(&mut self, w: &mut CodeWriter, object: &Expr, index: &Expr) -> CExpr {
        let obj = self.emit_expr(w, object);
        let idx = self.emit_expr(w, index);
        match obj.ty.peel_alias() {
            CheckedType::List(inner) => {
                let tmp = self.fresh_tmp("idxv");
                let cty = self.c_type(inner);
                w.line(&format!("{cty} {tmp} = {};", self.zero_val(inner)));
                w.line(&format!(
                    "bm_list_get({}, (uint64_t)({}), &{tmp});",
                    obj.code, idx.code
                ));
                CExpr {
                    code: tmp,
                    ty: (**inner).clone(),
                }
            }
            CheckedType::Map(_, v) => {
                let tmp = self.fresh_tmp("mapv");
                let cty = self.c_type(v);
                w.line(&format!("{cty} {tmp} = {};", self.zero_val(v)));
                w.line(&format!("bm_map_get({}, {}, &{tmp});", obj.code, idx.code));
                CExpr {
                    code: tmp,
                    ty: (**v).clone(),
                }
            }
            _ => CExpr {
                code: "0".to_string(),
                ty: CheckedType::Int,
            },
        }
    }

    fn emit_call(
        &mut self,
        w: &mut CodeWriter,
        callee: &Expr,
        type_args: &[TypeExpr],
        args: &[Expr],
        line: u32,
    ) -> CExpr {
        // Check special builtins and enum/Result/Option constructors
        if let Expr::Ident { name, .. } = callee {
            match name.as_str() {
                "println" => {
                    if let Some(a) = args.first() {
                        let ev = self.emit_expr(w, a);
                        let s = self.expr_to_bm_str(w, &ev);
                        w.line(&format!("bm_io_println({s});"));
                    } else {
                        w.line(&format!("bm_io_println({});", c_bm_str_expr("")));
                    }
                    return CExpr {
                        code: "BM_UNIT".to_string(),
                        ty: CheckedType::Unit,
                    };
                }
                "eprintln" => {
                    if let Some(a) = args.first() {
                        let ev = self.emit_expr(w, a);
                        let s = self.expr_to_bm_str(w, &ev);
                        w.line(&format!("bm_io_eprintln({s});"));
                    }
                    return CExpr {
                        code: "BM_UNIT".to_string(),
                        ty: CheckedType::Unit,
                    };
                }
                "assert" => {
                    let cond = args
                        .first()
                        .map(|a| self.emit_expr(w, a).code)
                        .unwrap_or_else(|| "true".to_string());
                    let msg = if let Some(Expr::Lit {
                        lit: Literal::Str(s),
                        ..
                    }) = args.get(1)
                    {
                        s.clone()
                    } else {
                        "assertion failed".to_string()
                    };
                    self.emit_assert_call(w, &cond, &msg, line);
                    return CExpr {
                        code: "BM_UNIT".to_string(),
                        ty: CheckedType::Unit,
                    };
                }
                "assert_eq" if args.len() >= 2 => {
                    let a = self.emit_expr(w, &args[0]);
                    let b = self.emit_expr(w, &args[1]);
                    let cond = match a.ty.peel_alias() {
                        CheckedType::Str => format!("bm_str_eq({}, {})", a.code, b.code),
                        CheckedType::Decimal => format!("bm_dec_eq({}, {})", a.code, b.code),
                        CheckedType::Uuid => format!("bm_uuid_eq({}, {})", a.code, b.code),
                        CheckedType::Enum { .. } => {
                            format!("(({}).tag == ({}).tag)", a.code, b.code)
                        }
                        _ => format!("(({}) == ({}))", a.code, b.code),
                    };
                    self.emit_assert_call(w, &cond, "assert_eq failed", line);
                    return CExpr {
                        code: "BM_UNIT".to_string(),
                        ty: CheckedType::Unit,
                    };
                }
                "Ok" if args.len() == 1 => {
                    let val = self.emit_expr(w, &args[0]);
                    let (ok_ty, err_ty) = match self.current_ret_type.peel_alias().clone() {
                        CheckedType::Result(o, e) => ((*o).clone(), (*e).clone()),
                        _ => (val.ty.clone(), CheckedType::Str),
                    };
                    let res_ty = CheckedType::Result(Box::new(ok_ty.clone()), Box::new(err_ty));
                    let rk = mangle_type_key(&res_ty.mangled_name());
                    return CExpr {
                        code: format!("__bm_ok_{rk}({})", val.code),
                        ty: res_ty,
                    };
                }
                "Err" if args.len() == 1 => {
                    let val = self.emit_expr(w, &args[0]);
                    let (ok_ty, err_ty) = match self.current_ret_type.peel_alias().clone() {
                        CheckedType::Result(o, e) => ((*o).clone(), (*e).clone()),
                        _ => (CheckedType::Unit, val.ty.clone()),
                    };
                    let res_ty = CheckedType::Result(Box::new(ok_ty), Box::new(err_ty));
                    let rk = mangle_type_key(&res_ty.mangled_name());
                    return CExpr {
                        code: format!("__bm_err_{rk}({})", val.code),
                        ty: res_ty,
                    };
                }
                "Some" if args.len() == 1 => {
                    let val = self.emit_expr(w, &args[0]);
                    let inner = match self.current_ret_type.peel_alias().clone() {
                        CheckedType::Option(t) => (*t).clone(),
                        _ => val.ty.clone(),
                    };
                    let opt_ty = CheckedType::Option(Box::new(inner));
                    let ok = mangle_type_key(&opt_ty.mangled_name());
                    return CExpr {
                        code: format!("__bm_some_{ok}({})", val.code),
                        ty: opt_ty,
                    };
                }
                _ => {}
            }
        }

        // Enum tuple variant constructor: e.g. `Expr::Add(a, b)`
        if let Expr::Path { segments, .. } = callee {
            if segments.len() == 2 {
                if let Some(en) = self.find_enum(&segments[0]).cloned() {
                    let cname = mangle_type_key(&en.name);
                    let vname = mangle_ident(&segments[1]);
                    let evaled: Vec<String> =
                        args.iter().map(|a| self.emit_expr(w, a).code).collect();
                    return CExpr {
                        code: format!("__bm_mk_{cname}_{vname}({})", evaled.join(", ")),
                        ty: CheckedType::Enum {
                            name: en.name,
                            args: en.type_args,
                        },
                    };
                }
            }
        }

        // Regular function call
        let mut arg_codes = Vec::with_capacity(args.len());
        for a in args {
            arg_codes.push(self.emit_expr(w, a).code);
        }

        let (sym, ret_ty) = match callee {
            Expr::Ident { name, .. } => {
                let mut key = name.clone();
                if !type_args.is_empty() {
                    let suffix = type_args
                        .iter()
                        .map(|t| {
                            resolve_type_expr_shallow(
                                t,
                                &self.bir.structs,
                                &self.bir.enums,
                                &self.bir.type_aliases,
                            )
                            .mangled_name()
                        })
                        .collect::<Vec<_>>()
                        .join("_");
                    let cand = format!("{name}__{suffix}");
                    if self.fn_symbols.contains_key(&cand) {
                        key = cand;
                    }
                }
                let sym = self
                    .fn_symbols
                    .get(&key)
                    .or_else(|| self.fn_symbols.get(name))
                    .cloned()
                    .unwrap_or_else(|| format!("__bm_fn_{}", mangle_ident(name)));
                let ret = self
                    .bir
                    .functions
                    .values()
                    .find(|f| f.name == key || f.base_name == *name)
                    .map(|f| f.ret_type.clone())
                    .unwrap_or(CheckedType::Int);
                (sym, ret)
            }
            Expr::Path { segments, .. } => {
                let joined = segments.join("::");
                let sym = self
                    .fn_symbols
                    .get(&joined)
                    .cloned()
                    .unwrap_or_else(|| format!("__bm_fn_{}", mangle_ident(&joined)));
                let ret = self
                    .bir
                    .functions
                    .values()
                    .find(|f| f.qualified_name == joined || f.base_name == segments.last().map(|s| s.as_str()).unwrap_or(""))
                    .map(|f| f.ret_type.clone())
                    .unwrap_or(CheckedType::Int);
                (sym, ret)
            }
            _ => (self.emit_expr(w, callee).code, CheckedType::Int),
        };

        CExpr {
            code: format!("{sym}({})", arg_codes.join(", ")),
            ty: ret_ty,
        }
    }

    fn emit_method_call(
        &mut self,
        w: &mut CodeWriter,
        receiver: &Expr,
        method: &str,
        type_args: &[TypeExpr],
        args: &[Expr],
        line: u32,
    ) -> CExpr {
        let _ = line;
        // Static stdlib namespace calls: `Json.decode_validated<T>(raw)`, `fs.read_to_str(path)`, etc.
        if let Expr::Ident { name, .. } = receiver {
            if (name == "Secret" || name == "secret") && method == "expose" {
                if let Some(res) = self.emit_secret_expose(w, args) {
                    return res;
                }
            }
            if (name == "Untrusted" || name == "untrusted") && method == "validate" {
                if let Some(res) = self.emit_untrusted_validate(w, args) {
                    return res;
                }
            }
            if let Some(res) = self.try_emit_stdlib_call(w, name, method, type_args, args) {
                return res;
            }
        }

        // Instance method call: check builtin methods on Str/List/Map/Set/StrBuf/Untrusted/Secret
        let recv = self.emit_expr(w, receiver);
        let evaled_args: Vec<CExpr> = args.iter().map(|a| self.emit_expr(w, a)).collect();

        match recv.ty.peel_alias() {
            CheckedType::Str => match method {
                "len" => {
                    return CExpr {
                        code: format!("((int64_t)bm_str_len({}))", recv.code),
                        ty: CheckedType::Int,
                    }
                }
                "contains" if evaled_args.len() == 1 => {
                    return CExpr {
                        code: format!("bm_str_contains({}, {})", recv.code, evaled_args[0].code),
                        ty: CheckedType::Bool,
                    }
                }
                "starts_with" if evaled_args.len() == 1 => {
                    return CExpr {
                        code: format!("bm_str_starts_with({}, {})", recv.code, evaled_args[0].code),
                        ty: CheckedType::Bool,
                    }
                }
                "ends_with" if evaled_args.len() == 1 => {
                    return CExpr {
                        code: format!("bm_str_ends_with({}, {})", recv.code, evaled_args[0].code),
                        ty: CheckedType::Bool,
                    }
                }
                "trim" => {
                    return CExpr {
                        code: format!("bm_str_trim({})", recv.code),
                        ty: CheckedType::Str,
                    }
                }
                "slice" if evaled_args.len() == 2 => {
                    return CExpr {
                        code: format!(
                            "bm_str_slice({}, (uint64_t)({}), (uint64_t)({}))",
                            recv.code, evaled_args[0].code, evaled_args[1].code
                        ),
                        ty: CheckedType::Str,
                    }
                }
                _ => {}
            },
            CheckedType::List(inner) => match method {
                "len" => {
                    return CExpr {
                        code: format!("((int64_t)bm_list_len({}))", recv.code),
                        ty: CheckedType::Int,
                    }
                }
                "push" if evaled_args.len() == 1 => {
                    let tmp = self.fresh_tmp("lpush");
                    let cty = self.c_type(inner);
                    w.line(&format!("{cty} {tmp} = {};", evaled_args[0].code));
                    w.line(&format!("bm_list_push(&({}), &{tmp});", recv.code));
                    return CExpr {
                        code: "BM_UNIT".to_string(),
                        ty: CheckedType::Unit,
                    };
                }
                _ => {}
            },
            CheckedType::Map(_, v) => match method {
                "len" => {
                    return CExpr {
                        code: format!("((int64_t)bm_map_len({}))", recv.code),
                        ty: CheckedType::Int,
                    }
                }
                "contains" if evaled_args.len() == 1 => {
                    return CExpr {
                        code: format!("bm_map_contains({}, {})", recv.code, evaled_args[0].code),
                        ty: CheckedType::Bool,
                    }
                }
                "insert" if evaled_args.len() == 2 => {
                    let tmp = self.fresh_tmp("minsert");
                    let cty = self.c_type(v);
                    w.line(&format!("{cty} {tmp} = {};", evaled_args[1].code));
                    w.line(&format!(
                        "bm_map_insert(&({}), {}, &{tmp});",
                        recv.code, evaled_args[0].code
                    ));
                    return CExpr {
                        code: "BM_UNIT".to_string(),
                        ty: CheckedType::Unit,
                    };
                }
                _ => {}
            },
            CheckedType::Set(_) => match method {
                "len" => {
                    return CExpr {
                        code: format!("((int64_t)bm_set_len({}))", recv.code),
                        ty: CheckedType::Int,
                    }
                }
                "contains" if evaled_args.len() == 1 => {
                    return CExpr {
                        code: format!("bm_set_contains({}, {})", recv.code, evaled_args[0].code),
                        ty: CheckedType::Bool,
                    }
                }
                "insert" if evaled_args.len() == 1 => {
                    w.line(&format!("bm_set_insert(&({}), {});", recv.code, evaled_args[0].code));
                    return CExpr {
                        code: "BM_UNIT".to_string(),
                        ty: CheckedType::Unit,
                    };
                }
                _ => {}
            },
            CheckedType::StrBuf => match method {
                "push" | "push_str" if evaled_args.len() == 1 => {
                    w.line(&format!("bm_strbuf_push_str({}, {});", recv.code, evaled_args[0].code));
                    return CExpr {
                        code: "BM_UNIT".to_string(),
                        ty: CheckedType::Unit,
                    };
                }
                "finish" => {
                    return CExpr {
                        code: format!("bm_strbuf_finish({})", recv.code),
                        ty: CheckedType::Str,
                    }
                }
                _ => {}
            },
            CheckedType::Bytes => match method {
                "len" => {
                    return CExpr {
                        code: format!("((int64_t)bm_bytes_len({}))", recv.code),
                        ty: CheckedType::Int,
                    }
                }
                "byte_at" if evaled_args.len() == 1 => {
                    return CExpr {
                        code: format!(
                            "bm_bytes_byte_at({}, (uint64_t)({}))",
                            recv.code, evaled_args[0].code
                        ),
                        ty: CheckedType::Int,
                    }
                }
                "slice" if evaled_args.len() == 2 => {
                    return CExpr {
                        code: format!(
                            "bm_bytes_slice({}, (uint64_t)({}), (uint64_t)({}))",
                            recv.code, evaled_args[0].code, evaled_args[1].code
                        ),
                        ty: CheckedType::Bytes,
                    }
                }
                "to_str" => {
                    return CExpr {
                        code: format!("bm_bytes_to_str({})", recv.code),
                        ty: CheckedType::Str,
                    }
                }
                _ => {}
            },
            CheckedType::ByteBuf => match method {
                "len" => {
                    return CExpr {
                        code: format!("((int64_t)bm_bytebuf_len({}))", recv.code),
                        ty: CheckedType::Int,
                    }
                }
                "push_byte" if evaled_args.len() == 1 => {
                    w.line(&format!(
                        "bm_bytebuf_push_byte({}, {});",
                        recv.code, evaled_args[0].code
                    ));
                    return CExpr {
                        code: "BM_UNIT".to_string(),
                        ty: CheckedType::Unit,
                    };
                }
                "push_bytes" if evaled_args.len() == 1 => {
                    w.line(&format!(
                        "bm_bytebuf_push_bytes({}, {});",
                        recv.code, evaled_args[0].code
                    ));
                    return CExpr {
                        code: "BM_UNIT".to_string(),
                        ty: CheckedType::Unit,
                    };
                }
                "push_str" if evaled_args.len() == 1 => {
                    w.line(&format!(
                        "bm_bytebuf_push_str({}, {});",
                        recv.code, evaled_args[0].code
                    ));
                    return CExpr {
                        code: "BM_UNIT".to_string(),
                        ty: CheckedType::Unit,
                    };
                }
                "push_zeros" if evaled_args.len() == 1 => {
                    w.line(&format!(
                        "bm_bytebuf_push_zeros({}, {});",
                        recv.code, evaled_args[0].code
                    ));
                    return CExpr {
                        code: "BM_UNIT".to_string(),
                        ty: CheckedType::Unit,
                    };
                }
                "finish" => {
                    return CExpr {
                        code: format!("bm_bytebuf_finish({})", recv.code),
                        ty: CheckedType::Bytes,
                    }
                }
                _ => {}
            },
            CheckedType::Untrusted(inner) if method == "validate" => {
                let res_ty =
                    CheckedType::Result(Box::new((**inner).clone()), Box::new(CheckedType::Str));
                let rk = mangle_type_key(&res_ty.mangled_name());
                return CExpr {
                    code: format!("__bm_ok_{rk}(({}).inner)", recv.code),
                    ty: res_ty,
                };
            }
            CheckedType::Secret(inner) if method == "expose" => {
                return CExpr {
                    code: format!("({}).inner", recv.code),
                    ty: (**inner).clone(),
                };
            }
            _ => {}
        }

        // User-defined impl method resolution
        let owner = match recv.ty.peel_alias() {
            CheckedType::Struct { name, .. } | CheckedType::Enum { name, .. } => {
                mangle_type_key(name)
            }
            _ => mangle_type_key(&recv.ty.mangled_name()),
        };
        let sym = format!("__bm_method_{owner}__{}", mangle_ident(method));
        let ret = self
            .bir
            .functions
            .values()
            .find(|f| f.is_method && f.base_name == method)
            .map(|f| f.ret_type.clone())
            .unwrap_or(CheckedType::Int);
        let mut call_args = vec![recv.code];
        for ea in evaled_args {
            call_args.push(ea.code);
        }
        CExpr {
            code: format!("{sym}({})", call_args.join(", ")),
            ty: ret,
        }
    }

    fn try_emit_stdlib_call(
        &mut self,
        w: &mut CodeWriter,
        ns: &str,
        method: &str,
        type_args: &[TypeExpr],
        args: &[Expr],
    ) -> Option<CExpr> {
        if ns == "http" && method == "serve" && args.len() == 3 {
            let host_e = self.emit_expr(w, &args[0]);
            let port_e = self.emit_expr(w, &args[1]);
            let handler_sym = match &args[2] {
                Expr::Ident { name, .. } => self
                    .fn_symbols
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| format!("__bm_fn_{}", mangle_ident(name))),
                Expr::Path { segments, .. } => {
                    let joined = segments.join("::");
                    self.fn_symbols
                        .get(&joined)
                        .cloned()
                        .unwrap_or_else(|| format!("__bm_fn_{}", mangle_ident(&joined)))
                }
                _ => return None,
            };
            let hid = self.fresh_hoisted();
            let tramp_fn = format!("__bm_http_srv_{hid}");
            self.hoisted_defs.line(&format!(
                "static BmStr {tramp_fn}(BmStr method, BmStr path, BmStr body, void* _ctx) {{"
            ));
            self.hoisted_defs.push_indent();
            self.hoisted_defs.line("(void)_ctx;");
            self.hoisted_defs
                .line(&format!("return {handler_sym}(method, path, body);"));
            self.hoisted_defs.pop_indent();
            self.hoisted_defs.line("}");
            let err = self.fresh_tmp("hsrv_e");
            let ok = self.fresh_tmp("hsrv_ok");
            let res_ty =
                CheckedType::Result(Box::new(CheckedType::Unit), Box::new(CheckedType::Str));
            let rk = mangle_type_key(&res_ty.mangled_name());
            w.line(&format!("BmStr {err} = {{0}};"));
            w.line(&format!(
                "bool {ok} = bm_http_serve({}, (uint16_t)({}), {tramp_fn}, NULL, &{err});",
                host_e.code, port_e.code
            ));
            return Some(CExpr {
                code: format!("({ok} ? __bm_ok_{rk}(BM_UNIT) : __bm_err_{rk}({err}))"),
                ty: res_ty,
            });
        }
        let evaled: Vec<CExpr> = args.iter().map(|a| self.emit_expr(w, a)).collect();
        match (ns, method) {
            ("Json", "decode_validated") if !type_args.is_empty() && evaled.len() == 1 => {
                let ct = resolve_type_expr_shallow(
                    &type_args[0],
                    &self.bir.structs,
                    &self.bir.enums,
                    &self.bir.type_aliases,
                );
                let cname = mangle_type_key(&ct.mangled_name());
                let res_ty = CheckedType::Result(Box::new(ct), Box::new(CheckedType::Str));
                let raw_code = if matches!(evaled[0].ty.peel_alias(), CheckedType::Untrusted(_)) {
                    format!("({}).inner", evaled[0].code)
                } else {
                    evaled[0].code.clone()
                };
                Some(CExpr {
                    code: format!("__bm_decode_validated_{cname}({raw_code})"),
                    ty: res_ty,
                })
            }
            ("Json", "parse") if evaled.len() == 1 => {
                let tmp_j = self.fresh_tmp("jp");
                let tmp_e = self.fresh_tmp("je");
                let rk = mangle_type_key(
                    &CheckedType::Result(Box::new(CheckedType::Json), Box::new(CheckedType::Str))
                        .mangled_name(),
                );
                w.line(&format!("BmStr {tmp_e} = {{0}};"));
                w.line(&format!("BmJson* {tmp_j} = bm_json_parse({}, &{tmp_e});", evaled[0].code));
                Some(CExpr {
                    code: format!("({tmp_j} ? __bm_ok_{rk}({tmp_j}) : __bm_err_{rk}({tmp_e}))"),
                    ty: CheckedType::Result(
                        Box::new(CheckedType::Json),
                        Box::new(CheckedType::Str),
                    ),
                })
            }
            ("Json", "stringify") if evaled.len() == 1 => Some(CExpr {
                code: format!("bm_json_stringify({})", evaled[0].code),
                ty: CheckedType::Str,
            }),
            ("fs", "read_to_str") if evaled.len() == 1 => {
                let out_s = self.fresh_tmp("fs_s");
                let out_e = self.fresh_tmp("fs_e");
                let rk = mangle_type_key(
                    &CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str))
                        .mangled_name(),
                );
                w.line(&format!("BmStr {out_s} = {{0}}; BmStr {out_e} = {{0}};"));
                w.line(&format!(
                    "bool {out_s}_ok = bm_fs_read_to_str({}, &{out_s}, &{out_e});",
                    evaled[0].code
                ));
                Some(CExpr {
                    code: format!("({out_s}_ok ? __bm_ok_{rk}({out_s}) : __bm_err_{rk}({out_e}))"),
                    ty: CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str)),
                })
            }
            ("fs", "write_str") if evaled.len() == 2 => {
                let out_e = self.fresh_tmp("fw_e");
                let rk = mangle_type_key(
                    &CheckedType::Result(Box::new(CheckedType::Unit), Box::new(CheckedType::Str))
                        .mangled_name(),
                );
                w.line(&format!("BmStr {out_e} = {{0}};"));
                w.line(&format!(
                    "bool {out_e}_ok = bm_fs_write_str({}, {}, &{out_e});",
                    evaled[0].code, evaled[1].code
                ));
                Some(CExpr {
                    code: format!("({out_e}_ok ? __bm_ok_{rk}(BM_UNIT) : __bm_err_{rk}({out_e}))"),
                    ty: CheckedType::Result(
                        Box::new(CheckedType::Unit),
                        Box::new(CheckedType::Str),
                    ),
                })
            }
            ("fs", "read_bytes") if evaled.len() == 1 => {
                let out_b = self.fresh_tmp("fs_b");
                let out_e = self.fresh_tmp("fs_be");
                let rk = mangle_type_key(
                    &CheckedType::Result(
                        Box::new(CheckedType::Bytes),
                        Box::new(CheckedType::Str),
                    )
                    .mangled_name(),
                );
                w.line(&format!("BmBytes {out_b} = {{0}}; BmStr {out_e} = {{0}};"));
                w.line(&format!(
                    "bool {out_b}_ok = bm_fs_read_bytes({}, &{out_b}, &{out_e});",
                    evaled[0].code
                ));
                Some(CExpr {
                    code: format!("({out_b}_ok ? __bm_ok_{rk}({out_b}) : __bm_err_{rk}({out_e}))"),
                    ty: CheckedType::Result(
                        Box::new(CheckedType::Bytes),
                        Box::new(CheckedType::Str),
                    ),
                })
            }
            ("fs", "write_bytes") if evaled.len() == 2 => {
                let out_e = self.fresh_tmp("fwb_e");
                let rk = mangle_type_key(
                    &CheckedType::Result(Box::new(CheckedType::Unit), Box::new(CheckedType::Str))
                        .mangled_name(),
                );
                w.line(&format!("BmStr {out_e} = {{0}};"));
                w.line(&format!(
                    "bool {out_e}_ok = bm_fs_write_bytes({}, {}, &{out_e});",
                    evaled[0].code, evaled[1].code
                ));
                Some(CExpr {
                    code: format!("({out_e}_ok ? __bm_ok_{rk}(BM_UNIT) : __bm_err_{rk}({out_e}))"),
                    ty: CheckedType::Result(
                        Box::new(CheckedType::Unit),
                        Box::new(CheckedType::Str),
                    ),
                })
            }
            ("fs", "mkdir_all") if evaled.len() == 1 => {
                let out_e = self.fresh_tmp("fmk_e");
                let rk = mangle_type_key(
                    &CheckedType::Result(Box::new(CheckedType::Unit), Box::new(CheckedType::Str))
                        .mangled_name(),
                );
                w.line(&format!("BmStr {out_e} = {{0}};"));
                w.line(&format!(
                    "bool {out_e}_ok = bm_fs_mkdir_all({}, &{out_e});",
                    evaled[0].code
                ));
                Some(CExpr {
                    code: format!("({out_e}_ok ? __bm_ok_{rk}(BM_UNIT) : __bm_err_{rk}({out_e}))"),
                    ty: CheckedType::Result(
                        Box::new(CheckedType::Unit),
                        Box::new(CheckedType::Str),
                    ),
                })
            }
            ("fs", "exists") if evaled.len() == 1 => Some(CExpr {
                code: format!("bm_fs_exists({})", evaled[0].code),
                ty: CheckedType::Bool,
            }),
            ("env", "get") if evaled.len() == 1 => {
                let out_v = self.fresh_tmp("env_v");
                let ok_k = mangle_type_key(
                    &CheckedType::Option(Box::new(CheckedType::Str)).mangled_name(),
                );
                w.line(&format!("BmStr {out_v} = {{0}};"));
                w.line(&format!(
                    "bool {out_v}_ok = bm_env_get({}, &{out_v});",
                    evaled[0].code
                ));
                Some(CExpr {
                    code: format!("({out_v}_ok ? __bm_some_{ok_k}({out_v}) : __bm_none_{ok_k}())"),
                    ty: CheckedType::Option(Box::new(CheckedType::Str)),
                })
            }
            ("env", "args") => Some(CExpr {
                code: "bm_cli_args()".to_string(),
                ty: CheckedType::List(Box::new(CheckedType::Str)),
            }),
            ("proc", "run" | "run_checked") if evaled.len() >= 2 => {
                let out_so = self.fresh_tmp("pcso");
                let out_se = self.fresh_tmp("pcse");
                let out_rc = self.fresh_tmp("pcrc");
                let out_e = self.fresh_tmp("pcerr");
                let out_msg = self.fresh_tmp("pcmsg");
                let rk = mangle_type_key(
                    &CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str))
                        .mangled_name(),
                );
                w.line(&format!("BmStr {out_so} = {{0}}, {out_se} = {{0}}, {out_e} = {{0}}; int32_t {out_rc} = 0;"));
                w.line(&format!(
                    "bool {out_so}_ok = bm_proc_run({}, {}, &{out_so}, &{out_se}, &{out_rc}, &{out_e});",
                    evaled[0].code, evaled[1].code
                ));
                w.line(&format!(
                    "BmStr {out_msg} = (!{out_so}_ok ? {out_e} : (bm_str_len({out_se}) > 0 ? {out_se} : {out_so}));"
                ));
                Some(CExpr {
                    code: format!(
                        "(({out_so}_ok && {out_rc} == 0) ? __bm_ok_{rk}({out_so}) : __bm_err_{rk}({out_msg}))"
                    ),
                    ty: CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str)),
                })
            }
            ("crypto", "sha256_hex") if evaled.len() == 1 => Some(CExpr {
                code: format!("bm_crypto_sha256_hex({})", evaled[0].code),
                ty: CheckedType::Str,
            }),
            ("crypto", "hmac_sha256_hex") if evaled.len() == 2 => Some(CExpr {
                code: format!(
                    "bm_crypto_hmac_sha256_hex({}, {})",
                    evaled[0].code, evaled[1].code
                ),
                ty: CheckedType::Str,
            }),
            ("crypto", "argon2_hash") if evaled.len() == 1 => {
                let h = self.fresh_tmp("a2h");
                let rk = mangle_type_key(
                    &CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str))
                        .mangled_name(),
                );
                w.line(&format!(
                    "BmStr {h} = bm_crypto_argon2_hash({});",
                    evaled[0].code
                ));
                Some(CExpr {
                    code: format!(
                        "(bm_str_len({h}) > 0 ? __bm_ok_{rk}({h}) : __bm_err_{rk}({}))",
                        c_bm_str_expr("argon2 hash failed")
                    ),
                    ty: CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str)),
                })
            }
            ("crypto", "argon2_verify") if evaled.len() == 2 => Some(CExpr {
                code: format!(
                    "bm_crypto_argon2_verify({}, {})",
                    evaled[0].code, evaled[1].code
                ),
                ty: CheckedType::Bool,
            }),
            ("http", "get") if evaled.len() == 1 => {
                let st = self.fresh_tmp("hst");
                let body = self.fresh_tmp("hbody");
                let err = self.fresh_tmp("herr");
                let rk = mangle_type_key(
                    &CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str))
                        .mangled_name(),
                );
                w.line(&format!("int32_t {st} = 0; BmStr {body} = {{0}}, {err} = {{0}};"));
                w.line(&format!(
                    "bool {body}_ok = bm_http_get({}, &{st}, &{body}, &{err}); (void){st};",
                    evaled[0].code
                ));
                Some(CExpr {
                    code: format!("({body}_ok ? __bm_ok_{rk}({body}) : __bm_err_{rk}({err}))"),
                    ty: CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str)),
                })
            }
            ("http", "post_json") if evaled.len() >= 2 => {
                let st = self.fresh_tmp("hpst");
                let body = self.fresh_tmp("hpbody");
                let err = self.fresh_tmp("hperr");
                let headers = evaled
                    .get(2)
                    .map(|e| e.code.clone())
                    .unwrap_or_else(|| "NULL".to_string());
                let rk = mangle_type_key(
                    &CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str))
                        .mangled_name(),
                );
                w.line(&format!("int32_t {st} = 0; BmStr {body} = {{0}}, {err} = {{0}};"));
                w.line(&format!(
                    "bool {body}_ok = bm_http_post_json({}, {}, {headers}, &{st}, &{body}, &{err}); (void){st};",
                    evaled[0].code, evaled[1].code
                ));
                Some(CExpr {
                    code: format!("({body}_ok ? __bm_ok_{rk}({body}) : __bm_err_{rk}({err}))"),
                    ty: CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str)),
                })
            }
            ("http", "request") if evaled.len() == 4 => {
                let resp = self.fresh_tmp("hreq_r");
                let err = self.fresh_tmp("hreq_e");
                let rk = mangle_type_key(
                    &CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str))
                        .mangled_name(),
                );
                w.line(&format!("BmStr {resp} = {{0}}, {err} = {{0}};"));
                w.line(&format!(
                    "bool {resp}_ok = bm_http_request({}, {}, {}, {}, &{resp}, &{err});",
                    evaled[0].code, evaled[1].code, evaled[2].code, evaled[3].code
                ));
                Some(CExpr {
                    code: format!("({resp}_ok ? __bm_ok_{rk}({resp}) : __bm_err_{rk}({err}))"),
                    ty: CheckedType::Result(Box::new(CheckedType::Str), Box::new(CheckedType::Str)),
                })
            }
            ("Decimal", "parse") if evaled.len() == 1 => {
                let dv = self.fresh_tmp("dec");
                let rk = mangle_type_key(
                    &CheckedType::Result(
                        Box::new(CheckedType::Decimal),
                        Box::new(CheckedType::Str),
                    )
                    .mangled_name(),
                );
                w.line(&format!("BmDecimal {dv} = {{{{0}}}};"));
                Some(CExpr {
                    code: format!(
                        "(bm_dec_from_str({}, &{dv}) ? __bm_ok_{rk}({dv}) : __bm_err_{rk}({}))",
                        evaled[0].code,
                        c_bm_str_expr("invalid decimal")
                    ),
                    ty: CheckedType::Result(
                        Box::new(CheckedType::Decimal),
                        Box::new(CheckedType::Str),
                    ),
                })
            }
            ("Uuid", "v4") => Some(CExpr {
                code: "bm_uuid_v4()".to_string(),
                ty: CheckedType::Uuid,
            }),
            ("Uuid", "parse") if evaled.len() == 1 => {
                let uv = self.fresh_tmp("uid");
                let rk = mangle_type_key(
                    &CheckedType::Result(Box::new(CheckedType::Uuid), Box::new(CheckedType::Str))
                        .mangled_name(),
                );
                w.line(&format!("BmUuid {uv} = {{{{0}}}};"));
                Some(CExpr {
                    code: format!(
                        "(bm_uuid_parse({}, &{uv}) ? __bm_ok_{rk}({uv}) : __bm_err_{rk}({}))",
                        evaled[0].code,
                        c_bm_str_expr("invalid uuid")
                    ),
                    ty: CheckedType::Result(
                        Box::new(CheckedType::Uuid),
                        Box::new(CheckedType::Str),
                    ),
                })
            }
            ("List", "new") => Some(CExpr {
                code: "bm_list_new(sizeof(int64_t))".to_string(),
                ty: CheckedType::List(Box::new(CheckedType::Int)),
            }),
            ("Map", "new") => Some(CExpr {
                code: "bm_map_new(sizeof(int64_t))".to_string(),
                ty: CheckedType::Map(Box::new(CheckedType::Str), Box::new(CheckedType::Int)),
            }),
            ("Set", "new") => Some(CExpr {
                code: "bm_set_new()".to_string(),
                ty: CheckedType::Set(Box::new(CheckedType::Str)),
            }),
            ("StrBuf", "new") => Some(CExpr {
                code: "bm_strbuf_new()".to_string(),
                ty: CheckedType::StrBuf,
            }),
            ("ByteBuf", "new") => Some(CExpr {
                code: "bm_bytebuf_new()".to_string(),
                ty: CheckedType::ByteBuf,
            }),
            ("Bytes", "from_str") if evaled.len() == 1 => {
                let tmp = self.fresh_tmp("bfs");
                w.line(&format!("BmStr {tmp} = {};", evaled[0].code));
                Some(CExpr {
                    code: format!("bm_bytes_from_raw({tmp}.ptr, {tmp}.len)"),
                    ty: CheckedType::Bytes,
                })
            }
            ("Bytes", "gzip") if evaled.len() == 1 => Some(CExpr {
                code: format!("bm_bytes_gzip({})", evaled[0].code),
                ty: CheckedType::Bytes,
            }),
            ("Bytes", "concat") if evaled.len() == 2 => Some(CExpr {
                code: format!("bm_bytes_concat({}, {})", evaled[0].code, evaled[1].code),
                ty: CheckedType::Bytes,
            }),
            ("Untrusted" | "untrusted", "new" | "wrap") if evaled.len() == 1 => {
                let inner = type_args
                    .first()
                    .map(|ta| {
                        resolve_type_expr_shallow(
                            ta,
                            &self.bir.structs,
                            &self.bir.enums,
                            &self.bir.type_aliases,
                        )
                    })
                    .unwrap_or_else(|| evaled[0].ty.clone());
                let coerced = self.coerce_expr(w, evaled[0].clone(), &inner);
                let untrusted_ty = CheckedType::Untrusted(Box::new(inner));
                let uk = mangle_type_key(&untrusted_ty.mangled_name());
                Some(CExpr {
                    code: format!("((BmUntrusted_{uk}){{ .inner = {} }})", coerced.code),
                    ty: untrusted_ty,
                })
            }
            ("Secret" | "secret", "new") if evaled.len() == 1 => {
                let inner = type_args
                    .first()
                    .map(|ta| {
                        resolve_type_expr_shallow(
                            ta,
                            &self.bir.structs,
                            &self.bir.enums,
                            &self.bir.type_aliases,
                        )
                    })
                    .unwrap_or_else(|| evaled[0].ty.clone());
                let coerced = self.coerce_expr(w, evaled[0].clone(), &inner);
                let secret_ty = CheckedType::Secret(Box::new(inner));
                let sk = mangle_type_key(&secret_ty.mangled_name());
                Some(CExpr {
                    code: format!("((BmSecret_{sk}){{ .inner = {} }})", coerced.code),
                    ty: secret_ty,
                })
            }
            ("Str", "from_int") if evaled.len() == 1 => Some(CExpr {
                code: format!("bm_int_to_str({})", evaled[0].code),
                ty: CheckedType::Str,
            }),
            ("Str", "from_float") if evaled.len() == 1 => Some(CExpr {
                code: format!("bm_float_to_str({})", evaled[0].code),
                ty: CheckedType::Str,
            }),
            ("Str", "from_bool") if evaled.len() == 1 => Some(CExpr {
                code: format!("bm_bool_to_str({})", evaled[0].code),
                ty: CheckedType::Str,
            }),
            ("Str", "from_decimal") if evaled.len() == 1 => Some(CExpr {
                code: format!("bm_dec_to_str({})", evaled[0].code),
                ty: CheckedType::Str,
            }),
            ("Str", "from_uuid") if evaled.len() == 1 => Some(CExpr {
                code: format!("bm_uuid_to_str({})", evaled[0].code),
                ty: CheckedType::Str,
            }),
            _ => None,
        }
    }

    fn emit_secret_expose(&mut self, w: &mut CodeWriter, args: &[Expr]) -> Option<CExpr> {
        if args.is_empty() || args.len() > 2 {
            return None;
        }
        let sec = self.emit_expr(w, &args[0]);
        let (inner_ty, is_wrapped) = match sec.ty.peel_alias() {
            CheckedType::Secret(t) => ((**t).clone(), true),
            other => (other.clone(), false),
        };
        let sec_tmp = self.fresh_tmp("sec");
        let sec_ct = self.c_type(&sec.ty);
        w.line(&format!("{sec_ct} {sec_tmp} = {};", sec.code));
        let inner_code = if is_wrapped {
            format!("{sec_tmp}.inner")
        } else {
            sec_tmp
        };

        if args.len() == 1 {
            return Some(CExpr {
                code: inner_code,
                ty: inner_ty,
            });
        }

        if let Expr::Closure {
            params,
            ret_type,
            body,
            ..
        } = &args[1]
        {
            return Some(self.emit_hoisted_closure_call(
                w,
                "expose",
                inner_ty,
                &inner_code,
                params,
                ret_type.as_ref(),
                body,
                None,
            ));
        }

        let fn_expr = self.emit_expr(w, &args[1]);
        let ret_ty = match &args[1] {
            Expr::Ident { name, .. } => self
                .bir
                .functions
                .values()
                .find(|f| f.name == *name || f.base_name == *name)
                .map(|f| f.ret_type.clone()),
            Expr::Path { segments, .. } => {
                let joined = segments.join("::");
                let short = segments.last().map(|s| s.as_str()).unwrap_or("");
                self.bir
                    .functions
                    .values()
                    .find(|f| f.qualified_name == joined || f.base_name == short)
                    .map(|f| f.ret_type.clone())
            }
            _ => None,
        }
        .or_else(|| match fn_expr.ty.peel_alias() {
            CheckedType::Fn { ret, .. } if !matches!(ret.peel_alias(), CheckedType::Unknown) => {
                Some((**ret).clone())
            }
            _ => None,
        })
        .unwrap_or(inner_ty);

        Some(CExpr {
            code: format!("({})({inner_code})", fn_expr.code),
            ty: ret_ty,
        })
    }

    fn emit_untrusted_validate(&mut self, w: &mut CodeWriter, args: &[Expr]) -> Option<CExpr> {
        if args.is_empty() || args.len() > 2 {
            return None;
        }
        let val = self.emit_expr(w, &args[0]);
        let (inner_ty, is_wrapped) = match val.ty.peel_alias() {
            CheckedType::Untrusted(t) => ((**t).clone(), true),
            other => (other.clone(), false),
        };
        let res_ty = CheckedType::Result(Box::new(inner_ty.clone()), Box::new(CheckedType::Str));
        let rk = mangle_type_key(&res_ty.mangled_name());
        let val_tmp = self.fresh_tmp("uval");
        let inner_ct = self.c_type(&inner_ty);
        let raw_code = if is_wrapped {
            format!("({}).inner", val.code)
        } else {
            val.code.clone()
        };
        w.line(&format!("{inner_ct} {val_tmp} = {raw_code};"));

        if args.len() == 1 {
            return Some(CExpr {
                code: format!("__bm_ok_{rk}({val_tmp})"),
                ty: res_ty,
            });
        }

        let pred_res = if let Expr::Closure {
            params,
            ret_type,
            body,
            ..
        } = &args[1]
        {
            self.emit_hoisted_closure_call(
                w,
                "uval_pred",
                inner_ty,
                &val_tmp,
                params,
                ret_type.as_ref(),
                body,
                Some(CheckedType::Bool),
            )
        } else {
            let pred_expr = self.emit_expr(w, &args[1]);
            CExpr {
                code: format!("({})({val_tmp})", pred_expr.code),
                ty: CheckedType::Bool,
            }
        };

        Some(CExpr {
            code: format!(
                "(({}) ? __bm_ok_{rk}({val_tmp}) : __bm_err_{rk}({}))",
                pred_res.code,
                c_bm_str_expr("validation failed")
            ),
            ty: res_ty,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_hoisted_closure_call(
        &mut self,
        w: &mut CodeWriter,
        prefix: &str,
        arg_ty: CheckedType,
        arg_code: &str,
        closure_params: &[bitmunk_ast::Param],
        closure_ret_type: Option<&TypeExpr>,
        closure_body: &Block,
        default_ret_ty: Option<CheckedType>,
    ) -> CExpr {
        let hid = self.fresh_hoisted();
        let captured = self.collect_all_locals();
        let env_struct = format!("__bm_{prefix}_env_{hid}");
        self.hoisted_decls
            .line(&format!("typedef struct {env_struct} {{"));
        self.hoisted_decls.push_indent();
        if captured.is_empty() {
            self.hoisted_decls.line("uint8_t __empty;");
        } else {
            for (i, (_, lv)) in captured.iter().enumerate() {
                self.hoisted_decls
                    .line(&format!("{} c_{i};", self.c_type(&lv.ty)));
            }
        }
        self.hoisted_decls.pop_indent();
        self.hoisted_decls.line(&format!("}} {env_struct};"));

        let saved_scopes = self.scopes.clone();
        let saved_defers = self.defer_stack.clone();
        let saved_ret = self.current_ret_type.clone();
        let saved_ensures = self.current_ensures.clone();
        let saved_loop_depth = self.loop_depth;
        let saved_loop_depths = self.loop_scope_depths.clone();
        let saved_in_defer = self.in_defer;

        self.defer_stack.clear();
        self.current_ensures.clear();
        self.loop_depth = 0;
        self.loop_scope_depths.clear();
        self.in_defer = false;

        let mut fn_scope = HashMap::new();
        for (i, (name, lv)) in captured.iter().enumerate() {
            fn_scope.insert(
                name.clone(),
                LocalVar {
                    c_name: format!("_env->c_{i}"),
                    ty: lv.ty.clone(),
                },
            );
        }
        if let Some(p0) = closure_params.first() {
            fn_scope.insert(
                p0.name.clone(),
                LocalVar {
                    c_name: "_arg0".to_string(),
                    ty: arg_ty.clone(),
                },
            );
        }
        self.scopes = vec![fn_scope];

        let explicit_ret = closure_ret_type
            .map(|r| {
                resolve_type_expr_shallow(
                    r,
                    &self.bir.structs,
                    &self.bir.enums,
                    &self.bir.type_aliases,
                )
            })
            .or(default_ret_ty);

        let mut body_w = CodeWriter::new();
        let ret_ty = if let Some(rt) = explicit_ret {
            self.current_ret_type = rt.clone();
            let tail_val = self.emit_block_inner(&mut body_w, closure_body, true);
            self.emit_defers_from(&mut body_w, 0);
            if let Some(tv) = tail_val {
                let coerced = self.coerce_expr(&mut body_w, tv, &rt);
                body_w.line(&format!("return {};", coerced.code));
            } else if matches!(rt.peel_alias(), CheckedType::Unit | CheckedType::Never) {
                body_w.line("return BM_UNIT;");
            } else {
                body_w.line(&format!("return {};", self.zero_val(&rt)));
            }
            rt
        } else if closure_body.tail.is_some() {
            self.current_ret_type = CheckedType::Unknown;
            let tail_val = self.emit_block_inner(&mut body_w, closure_body, true);
            self.emit_defers_from(&mut body_w, 0);
            if let Some(tv) = tail_val {
                let rt = if matches!(tv.ty.peel_alias(), CheckedType::Unknown) {
                    CheckedType::Unit
                } else {
                    tv.ty.clone()
                };
                if matches!(rt.peel_alias(), CheckedType::Unit | CheckedType::Never) {
                    body_w.line(&format!("(void)({});", tv.code));
                    body_w.line("return BM_UNIT;");
                } else {
                    body_w.line(&format!("return {};", tv.code));
                }
                rt
            } else {
                body_w.line("return BM_UNIT;");
                CheckedType::Unit
            }
        } else {
            self.current_ret_type = CheckedType::Unknown;
            let mut inferred: Option<CheckedType> = None;
            for stmt in &closure_body.stmts {
                match stmt {
                    Stmt::Return { value: Some(v), .. } => {
                        let ev = self.emit_expr(&mut body_w, v);
                        inferred = Some(ev.ty.clone());
                        self.emit_defers_from(&mut body_w, 0);
                        body_w.line(&format!("return {};", ev.code));
                        break;
                    }
                    Stmt::Return { value: None, .. } => {
                        inferred = Some(CheckedType::Unit);
                        self.emit_defers_from(&mut body_w, 0);
                        body_w.line("return BM_UNIT;");
                        break;
                    }
                    _ => self.emit_stmt(&mut body_w, stmt),
                }
            }
            if inferred.is_none() {
                self.emit_defers_from(&mut body_w, 0);
                body_w.line("return BM_UNIT;");
            }
            inferred.unwrap_or(CheckedType::Unit)
        };

        self.scopes = saved_scopes;
        self.defer_stack = saved_defers;
        self.current_ret_type = saved_ret;
        self.current_ensures = saved_ensures;
        self.loop_depth = saved_loop_depth;
        self.loop_scope_depths = saved_loop_depths;
        self.in_defer = saved_in_defer;

        let helper_fn = format!("__bm_{prefix}_fn_{hid}");
        let arg_ct = self.c_type(&arg_ty);
        let ret_ct = self.c_type(&ret_ty);
        self.hoisted_defs.line(&format!(
            "static {ret_ct} {helper_fn}(const {env_struct}* _env, {arg_ct} _arg0) {{"
        ));
        self.hoisted_defs.push_indent();
        self.hoisted_defs.line("(void)_env;");
        self.hoisted_defs.line("(void)_arg0;");
        self.hoisted_defs.append(&body_w);
        self.hoisted_defs.pop_indent();
        self.hoisted_defs.line("}");

        let env_v = self.fresh_tmp(&format!("{prefix}_env"));
        w.line(&format!("{env_struct} {env_v} = {{0}};"));
        for (i, (_, lv)) in captured.iter().enumerate() {
            w.line(&format!("{env_v}.c_{i} = {};", lv.c_name));
        }

        CExpr {
            code: format!("{helper_fn}(&{env_v}, {arg_code})"),
            ty: ret_ty,
        }
    }

    fn emit_try(&mut self, w: &mut CodeWriter, inner: &Expr, line: u32) -> CExpr {
        let val = self.emit_expr(w, inner);
        let tmp = self.fresh_tmp("try");
        let cty = self.c_type(&val.ty);
        w.line(&format!("{cty} {tmp} = {};", val.code));

        match val.ty.peel_alias().clone() {
            CheckedType::Result(ok_ty, err_ty) => {
                w.line(&format!("if (!{tmp}.is_ok) {{"));
                w.push_indent();
                // Deterministic LIFO defer unwinding before `?` early exit!
                self.emit_defers_from(w, 0);
                if let CheckedType::Result(r_ok, r_err) = self.current_ret_type.peel_alias().clone()
                {
                    let rk = mangle_type_key(
                        &CheckedType::Result(r_ok, r_err).mangled_name(),
                    );
                    w.line(&format!("return __bm_err_{rk}({tmp}.data.err);"));
                } else {
                    self.emit_assert_call(w, "false", "unwrapped Err with ?", line);
                }
                w.pop_indent();
                w.line("}");
                let _ = err_ty;
                CExpr {
                    code: format!("{tmp}.data.ok"),
                    ty: (*ok_ty).clone(),
                }
            }
            CheckedType::Option(some_ty) => {
                w.line(&format!("if (!{tmp}.is_some) {{"));
                w.push_indent();
                self.emit_defers_from(w, 0);
                if let CheckedType::Option(r_some) = self.current_ret_type.peel_alias().clone() {
                    let ok = mangle_type_key(&CheckedType::Option(r_some).mangled_name());
                    w.line(&format!("return __bm_none_{ok}();"));
                } else {
                    self.emit_assert_call(w, "false", "unwrapped None with ?", line);
                }
                w.pop_indent();
                w.line("}");
                CExpr {
                    code: format!("{tmp}.value"),
                    ty: (*some_ty).clone(),
                }
            }
            _ => CExpr {
                code: tmp,
                ty: val.ty,
            },
        }
    }

    fn emit_struct_lit(
        &mut self,
        w: &mut CodeWriter,
        path: &[String],
        _type_args: &[TypeExpr],
        fields: &[bitmunk_ast::StructLitField],
    ) -> CExpr {
        let name = path.last().map(|s| s.as_str()).unwrap_or("");
        let cname = self.resolve_named_c_type(name);
        let ty = CheckedType::Struct {
            name: self
                .find_struct(name)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| name.to_string()),
            args: Vec::new(),
        };
        let tmp = self.fresh_tmp("st");
        w.line(&format!("{cname} {tmp} = {{0}};"));
        for f in fields {
            let fv = self.emit_expr(w, &f.value);
            w.line(&format!("{tmp}.{} = {};", mangle_ident(&f.name), fv.code));
        }
        if self.bir.validated_types.contains(&cname) {
            let err_tmp = self.fresh_tmp("werr");
            w.line(&format!("BmStr {err_tmp} = {{0}};"));
            w.line(&format!(
                "bm_assert(__bm_validate_{cname}(&{tmp}, &{err_tmp}), \"struct where clause failed\", {}, 0);",
                c_string_literal(&self.current_file)
            ));
        }
        CExpr { code: tmp, ty }
    }

    fn emit_tuple(&mut self, w: &mut CodeWriter, elems: &[Expr]) -> CExpr {
        if elems.is_empty() {
            return CExpr {
                code: "BM_UNIT".to_string(),
                ty: CheckedType::Unit,
            };
        }
        let evaled: Vec<CExpr> = elems.iter().map(|e| self.emit_expr(w, e)).collect();
        let tys: Vec<CheckedType> = evaled.iter().map(|e| e.ty.clone()).collect();
        let tup_ty = CheckedType::Tuple(tys);
        let tk = mangle_type_key(&tup_ty.mangled_name());
        let tmp = self.fresh_tmp("tup");
        w.line(&format!(
            "BmTuple_{tk} {tmp} = {{ {} }};",
            evaled
                .iter()
                .map(|e| e.code.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
        CExpr {
            code: tmp,
            ty: tup_ty,
        }
    }

    fn emit_list(&mut self, w: &mut CodeWriter, elems: &[Expr]) -> CExpr {
        let evaled: Vec<CExpr> = elems.iter().map(|e| self.emit_expr(w, e)).collect();
        let elem_ty = evaled
            .first()
            .map(|e| e.ty.clone())
            .unwrap_or(CheckedType::Int);
        let ect = self.c_type(&elem_ty);
        let lv = self.fresh_tmp("list");
        w.line(&format!("BmList* {lv} = bm_list_new(sizeof({ect}));"));
        for ev in &evaled {
            let tv = self.fresh_tmp("lelem");
            w.line(&format!("{ect} {tv} = {};", ev.code));
            w.line(&format!("bm_list_push(&{lv}, &{tv});"));
        }
        CExpr {
            code: lv,
            ty: CheckedType::List(Box::new(elem_ty)),
        }
    }

    fn emit_if(
        &mut self,
        w: &mut CodeWriter,
        cond: &Expr,
        then_branch: &Block,
        else_branch: Option<&Expr>,
    ) -> CExpr {
        let c = self.emit_expr(w, cond);
        let res_tmp = self.fresh_tmp("ifres");
        let cond_code = strip_outer_parens(&c.code).to_string();

        let mut then_w = CodeWriter::new();
        then_w.push_indent();
        self.emit_cov_branch(&mut then_w);
        self.push_scope();
        let then_tv = self.emit_block_inner(&mut then_w, then_branch, false);
        self.pop_scope();
        let then_diverges = Self::block_diverges(then_branch);

        let else_res = else_branch.map(|el| {
            let mut else_w = CodeWriter::new();
            else_w.push_indent();
            self.emit_cov_branch(&mut else_w);
            self.push_scope();
            let ev = self.emit_expr(&mut else_w, el);
            self.pop_scope();
            let diverges = Self::expr_diverges(el);
            (else_w, ev, diverges)
        });

        let res_ty = if let Some((_, ref ev, else_diverges)) = else_res {
            match (&then_tv, then_diverges, else_diverges) {
                (Some(tv), false, _)
                    if !matches!(tv.ty.peel_alias(), CheckedType::Unknown | CheckedType::Never) =>
                {
                    tv.ty.clone()
                }
                (_, _, false)
                    if !matches!(ev.ty.peel_alias(), CheckedType::Unknown | CheckedType::Never) =>
                {
                    ev.ty.clone()
                }
                _ => CheckedType::Unit,
            }
        } else {
            CheckedType::Unit
        };
        let is_unit = matches!(res_ty.peel_alias(), CheckedType::Unit | CheckedType::Never);
        let rct = self.c_type(&res_ty);
        if !is_unit {
            w.line(&format!("{rct} {res_tmp} = {};", self.zero_val(&res_ty)));
        }

        w.line(&format!("if ({cond_code}) {{"));
        w.append(&then_w);
        w.push_indent();
        if let Some(tv) = then_tv {
            if !then_diverges && !matches!(tv.ty.peel_alias(), CheckedType::Never) {
                if !is_unit && !(tv.code == "BM_UNIT" && matches!(tv.ty.peel_alias(), CheckedType::Unit)) {
                    w.line(&format!("{res_tmp} = {};", tv.code));
                } else if is_unit && tv.code != "BM_UNIT" {
                    w.line(&format!("(void)({});", tv.code));
                }
            }
        }
        w.pop_indent();

        if let Some((else_w, ev, else_diverges)) = else_res {
            w.line("} else {");
            w.append(&else_w);
            w.push_indent();
            if !else_diverges && !matches!(ev.ty.peel_alias(), CheckedType::Never) {
                if !is_unit && !(ev.code == "BM_UNIT" && matches!(ev.ty.peel_alias(), CheckedType::Unit)) {
                    w.line(&format!("{res_tmp} = {};", ev.code));
                } else if is_unit && ev.code != "BM_UNIT" {
                    w.line(&format!("(void)({});", ev.code));
                }
            }
            w.pop_indent();
        }
        w.line("}");
        CExpr {
            code: if is_unit {
                "BM_UNIT".to_string()
            } else {
                res_tmp
            },
            ty: res_ty,
        }
    }

    fn block_diverges(b: &Block) -> bool {
        if let Some(ref tail) = b.tail {
            return Self::expr_diverges(tail);
        }
        matches!(
            b.stmts.last(),
            Some(Stmt::Return { .. } | Stmt::Break { .. } | Stmt::Continue { .. })
        )
    }

    fn expr_diverges(e: &Expr) -> bool {
        match e {
            Expr::Block(b) => Self::block_diverges(b),
            Expr::If {
                then_branch,
                else_branch: Some(el),
                ..
            } => Self::block_diverges(then_branch) && Self::expr_diverges(el),
            Expr::Match { arms, .. } if !arms.is_empty() => {
                arms.iter().all(|a| Self::expr_diverges(&a.body))
            }
            _ => false,
        }
    }

    fn emit_match(&mut self, w: &mut CodeWriter, scrutinee: &Expr, arms: &[MatchArm]) -> CExpr {
        let scr = self.emit_expr(w, scrutinee);
        let stmp = self.fresh_tmp("scr");
        w.line(&format!("{} {stmp} = {};", self.c_type(&scr.ty), scr.code));

        // Emit arm bodies into scratch buffers first so we know the exact result C type
        // (handles Expr::Ident bound by pattern, calls, binary ops, nested matches, etc.).
        let res_tmp = self.fresh_tmp("mres");
        let mut arm_records: Vec<(String, CodeWriter, CExpr, bool)> =
            Vec::with_capacity(arms.len());
        let mut inferred_ty: Option<CheckedType> = None;

        for arm in arms {
            let cond = self.pattern_condition(&stmp, &scr.ty, &arm.pattern);
            let mut body_w = CodeWriter::new();
            body_w.push_indent();
            self.emit_cov_branch(&mut body_w);
            self.push_scope();
            self.bind_pattern_fields(&mut body_w, &stmp, &scr.ty, &arm.pattern);
            let bv = self.emit_expr(&mut body_w, &arm.body);
            self.pop_scope();
            let diverges = Self::expr_diverges(&arm.body);
            if inferred_ty.is_none()
                && !diverges
                && !matches!(bv.ty.peel_alias(), CheckedType::Unknown | CheckedType::Never)
            {
                inferred_ty = Some(bv.ty.clone());
            }
            arm_records.push((cond, body_w, bv, diverges));
        }

        let res_ty = inferred_ty.unwrap_or(CheckedType::Unit);
        let is_unit = matches!(res_ty.peel_alias(), CheckedType::Unit | CheckedType::Never);
        let rct = self.c_type(&res_ty);
        if !is_unit {
            w.line(&format!("{rct} {res_tmp} = {};", self.zero_val(&res_ty)));
        }

        for (ai, (cond, mut body_w, bv, diverges)) in arm_records.into_iter().enumerate() {
            let kw = if ai == 0 { "if" } else { "else if" };
            w.line(&format!("{kw} ({cond}) {{"));
            w.append(&body_w);
            body_w.pop_indent();
            w.push_indent();
            if !diverges && !matches!(bv.ty.peel_alias(), CheckedType::Never) {
                if !is_unit
                    && !(bv.code == "BM_UNIT" && matches!(bv.ty.peel_alias(), CheckedType::Unit))
                {
                    w.line(&format!("{res_tmp} = {};", bv.code));
                } else if is_unit && bv.code != "BM_UNIT" {
                    w.line(&format!("(void)({});", bv.code));
                }
            }
            w.pop_indent();
            w.line("}");
        }

        CExpr {
            code: if is_unit {
                "BM_UNIT".to_string()
            } else {
                res_tmp
            },
            ty: res_ty,
        }
    }

    fn pattern_condition(&self, scrut: &str, scr_ty: &CheckedType, pat: &Pattern) -> String {
        match pat {
            Pattern::Wildcard(_) | Pattern::Ident { .. } => "true".to_string(),
            Pattern::Lit { lit, .. } => match lit {
                Literal::Str(s) => format!("bm_str_eq({scrut}, {})", c_bm_str_expr(s)),
                Literal::Decimal(s) => format!(
                    "bm_dec_eq({scrut}, __bm_dec_lit({}))",
                    c_string_literal(s)
                ),
                Literal::Bool(b) => format!("{scrut} == {}", if *b { "true" } else { "false" }),
                Literal::Int(v) => format!("{scrut} == {v}LL"),
                Literal::Float(v) => format!("{scrut} == {v:?}"),
                Literal::Char(c) => format!("{scrut} == {}U", *c as u32),
                Literal::Duration(ns) => format!("({scrut}).nanos == {ns}LL"),
            },
            Pattern::Variant { path, .. } => {
                let short = path.last().map(|s| s.as_str()).unwrap_or("");
                match scr_ty.peel_alias() {
                    CheckedType::Result(_, _) => match short {
                        "Ok" => format!("{scrut}.is_ok"),
                        "Err" => format!("!{scrut}.is_ok"),
                        _ => "true".to_string(),
                    },
                    CheckedType::Option(_) => match short {
                        "Some" => format!("{scrut}.is_some"),
                        "None" => format!("!{scrut}.is_some"),
                        _ => "true".to_string(),
                    },
                    CheckedType::Enum { name, .. } => {
                        let cname = self.resolve_named_c_type(name);
                        format!("{scrut}.tag == {cname}_TAG_{}", mangle_ident(short))
                    }
                    _ => "true".to_string(),
                }
            }
            Pattern::Tuple { .. } => "true".to_string(),
        }
    }

    fn bind_pattern_fields(
        &mut self,
        w: &mut CodeWriter,
        scrut: &str,
        scr_ty: &CheckedType,
        pat: &Pattern,
    ) {
        match pat {
            Pattern::Ident { name, .. } => {
                let cn = self.bind_var(name, scr_ty.clone());
                w.line(&format!("{} {cn} = {scrut};", self.c_type(scr_ty)));
            }
            Pattern::Variant { path, fields, .. } => {
                let short = path.last().map(|s| s.as_str()).unwrap_or("");
                match scr_ty.peel_alias().clone() {
                    CheckedType::Result(ok_ty, err_ty) => {
                        if let PatternFields::Tuple(ps) = fields {
                            if let Some(p0) = ps.first() {
                                let (val_code, fty) = if short == "Ok" {
                                    (format!("{scrut}.data.ok"), (*ok_ty).clone())
                                } else {
                                    (format!("{scrut}.data.err"), (*err_ty).clone())
                                };
                                self.emit_let_pattern(
                                    w,
                                    p0,
                                    CExpr {
                                        code: val_code,
                                        ty: fty.clone(),
                                    },
                                    &fty,
                                );
                            }
                        }
                    }
                    CheckedType::Option(inner) => {
                        if let PatternFields::Tuple(ps) = fields {
                            if let Some(p0) = ps.first() {
                                self.emit_let_pattern(
                                    w,
                                    p0,
                                    CExpr {
                                        code: format!("{scrut}.value"),
                                        ty: (*inner).clone(),
                                    },
                                    &inner,
                                );
                            }
                        }
                    }
                    CheckedType::Enum { name, .. } => {
                        let Some(en) = self.find_enum(&name).cloned() else {
                            return;
                        };
                        let Some(var) = en.variants.iter().find(|v| v.name == short) else {
                            return;
                        };
                        let vname = mangle_ident(&var.name);
                        match fields {
                            PatternFields::Tuple(ps) => {
                                for (i, p) in ps.iter().enumerate() {
                                    let Some(f) = var.fields.get(i) else {
                                        continue;
                                    };
                                    let access = if f.is_boxed {
                                        format!("(*{scrut}.data.{vname}.f{i})")
                                    } else {
                                        format!("{scrut}.data.{vname}.f{i}")
                                    };
                                    self.emit_let_pattern(
                                        w,
                                        p,
                                        CExpr {
                                            code: access,
                                            ty: f.ty.clone(),
                                        },
                                        &f.ty,
                                    );
                                }
                            }
                            PatternFields::Struct(fs) => {
                                for (fname, p) in fs {
                                    let Some(f) = var.fields.iter().find(|fd| fd.name == *fname)
                                    else {
                                        continue;
                                    };
                                    let fnm = mangle_ident(fname);
                                    let access = if f.is_boxed {
                                        format!("(*{scrut}.data.{vname}.{fnm})")
                                    } else {
                                        format!("{scrut}.data.{vname}.{fnm}")
                                    };
                                    self.emit_let_pattern(
                                        w,
                                        p,
                                        CExpr {
                                            code: access,
                                            ty: f.ty.clone(),
                                        },
                                        &f.ty,
                                    );
                                }
                            }
                            PatternFields::Unit => {}
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn emit_decide(
        &mut self,
        w: &mut CodeWriter,
        type_arg: &TypeExpr,
        context: &Expr,
        question: &Expr,
        _line: u32,
    ) -> CExpr {
        let target_ty = resolve_type_expr_shallow(
            type_arg,
            &self.bir.structs,
            &self.bir.enums,
            &self.bir.type_aliases,
        );
        let ctx_e = self.emit_expr(w, context);
        let ctx_s = self.expr_to_bm_str(w, &ctx_e);
        let q_e = self.emit_expr(w, question);
        let q_s = self.expr_to_bm_str(w, &q_e);

        let dec_ty = CheckedType::Decision(Box::new(target_ty.clone()));
        let res_ty = CheckedType::Result(Box::new(dec_ty.clone()), Box::new(CheckedType::Str));
        let dk = mangle_type_key(&dec_ty.mangled_name());
        let rk = mangle_type_key(&res_ty.mangled_name());

        if !self.bir.uses_ai {
            return CExpr {
                code: format!(
                    "__bm_err_{rk}({})",
                    c_bm_str_expr("AI disabled in non-AI compilation unit")
                ),
                ty: res_ty,
            };
        }

        let ti_sym = self.type_info_sym(&target_ty);
        let dr = self.fresh_tmp("dr");
        let rvar = self.fresh_tmp("dres");
        w.line(&format!(
            "BmDecisionResult {dr} = bm_ai_decide(&{ti_sym}, {ctx_s}, {q_s});"
        ));
        w.line(&format!("BmResult_{rk} {rvar} = {{0}};"));
        w.line(&format!("if (!{dr}.ok) {{"));
        w.push_indent();
        w.line(&format!(
            "{rvar} = __bm_err_{rk}(bm_str_retain({dr}.err_msg));"
        ));
        w.pop_indent();
        w.line("} else {");
        w.push_indent();
        w.line(&format!("BmDecision_{dk} {rvar}_val = {{0}};"));
        match target_ty.peel_alias() {
            CheckedType::Bool => {
                w.line(&format!(
                    "{rvar}_val.value = ({dr}.choice_idx != 0 || {dr}.expected >= 0.5);"
                ));
            }
            CheckedType::Score { min, max } => {
                let s_tmp = self.fresh_tmp("sc");
                w.line(&format!("int64_t {s_tmp} = (int64_t)llround({dr}.expected);"));
                w.line(&format!("if ({s_tmp} < {min}LL) {s_tmp} = {min}LL;"));
                w.line(&format!("if ({s_tmp} > {max}LL) {s_tmp} = {max}LL;"));
                w.line(&format!("{rvar}_val.value = {s_tmp};"));
            }
            CheckedType::Enum { name, .. } => {
                let cname = self.resolve_named_c_type(name);
                w.line(&format!("{rvar}_val.value.tag = ({cname}_Tag){dr}.choice_idx;"));
            }
            _ => {}
        }
        w.line(&format!("{rvar}_val.confidence = {dr}.confidence;"));
        w.line(&format!("{rvar}_val.expected = {dr}.expected;"));
        w.line(&format!(
            "{rvar}_val.probs = {dr}.probs ? bm_map_retain({dr}.probs) : NULL;"
        ));
        w.line(&format!("{rvar}_val.route_review = {dr}.route_review;"));
        w.line(&format!(
            "{rvar}_val.model_used = bm_str_retain({dr}.model_used);"
        ));
        w.line(&format!("{rvar} = __bm_ok_{rk}({rvar}_val);"));
        w.pop_indent();
        w.line("}");
        w.line(&format!("bm_ai_decision_result_free(&{dr});"));

        CExpr {
            code: rvar,
            ty: res_ty,
        }
    }

    fn emit_answer(
        &mut self,
        w: &mut CodeWriter,
        type_arg: &TypeExpr,
        context: &Expr,
        prompt: &Expr,
        _line: u32,
    ) -> CExpr {
        let target_ty = resolve_type_expr_shallow(
            type_arg,
            &self.bir.structs,
            &self.bir.enums,
            &self.bir.type_aliases,
        );
        let ctx_e = self.emit_expr(w, context);
        let ctx_s = self.expr_to_bm_str(w, &ctx_e);
        let p_e = self.emit_expr(w, prompt);
        let p_s = self.expr_to_bm_str(w, &p_e);

        let res_ty = CheckedType::Result(Box::new(target_ty.clone()), Box::new(CheckedType::Str));
        let rk = mangle_type_key(&res_ty.mangled_name());

        if !self.bir.uses_ai {
            return CExpr {
                code: format!(
                    "__bm_err_{rk}({})",
                    c_bm_str_expr("AI disabled in non-AI compilation unit")
                ),
                ty: res_ty,
            };
        }

        let ti_sym = self.type_info_sym(&target_ty);
        let ar = self.fresh_tmp("ar");
        let rvar = self.fresh_tmp("ares");
        w.line(&format!(
            "BmAnswerResult {ar} = bm_ai_answer(&{ti_sym}, {ctx_s}, {p_s});"
        ));
        w.line(&format!("BmResult_{rk} {rvar} = {{0}};"));
        w.line(&format!("if (!{ar}.ok) {{"));
        w.push_indent();
        w.line(&format!(
            "{rvar} = __bm_err_{rk}(bm_str_retain({ar}.err_msg));"
        ));
        w.pop_indent();
        w.line("} else {");
        w.push_indent();
        match target_ty.peel_alias() {
            CheckedType::Str => {
                w.line(&format!(
                    "{rvar} = __bm_ok_{rk}(bm_str_retain({ar}.raw_text));"
                ));
            }
            CheckedType::Struct { name, .. } | CheckedType::Enum { name, .. } => {
                let cname = self.resolve_named_c_type(name);
                w.line(&format!(
                    "{rvar} = __bm_decode_validated_{cname}({ar}.raw_text);"
                ));
            }
            _ => {
                w.line(&format!(
                    "{rvar} = __bm_ok_{rk}({});",
                    self.zero_val(&target_ty)
                ));
            }
        }
        w.pop_indent();
        w.line("}");
        w.line(&format!("bm_ai_answer_result_free(&{ar});"));

        CExpr {
            code: rvar,
            ty: res_ty,
        }
    }

    fn emit_par(
        &mut self,
        w: &mut CodeWriter,
        fields: &[bitmunk_ast::ParField],
        timeout: Option<&Expr>,
        line: u32,
    ) -> CExpr {
        let hid = self.fresh_hoisted();
        let res_struct = format!("__bm_par_res_{hid}");
        let captured = self.collect_all_locals();
        let env_struct = format!("__bm_par_env_{hid}");

        // Emit env struct capturing current locals
        self.hoisted_decls.line(&format!("typedef struct {env_struct} {{"));
        self.hoisted_decls.push_indent();
        if captured.is_empty() {
            self.hoisted_decls.line("uint8_t __empty;");
        } else {
            for (_, lv) in &captured {
                self.hoisted_decls
                    .line(&format!("{} {};", self.c_type(&lv.ty), lv.c_name));
            }
        }
        self.hoisted_decls.pop_indent();
        self.hoisted_decls.line(&format!("}} {env_struct};"));

        let mut field_tys = Vec::new();
        for (fi, pf) in fields.iter().enumerate() {
            let task_fn = format!("__bm_par_task_{hid}_{fi}");
            let mut body_w = CodeWriter::new();
            let saved_scopes = self.scopes.clone();
            let saved_defers = self.defer_stack.clone();
            self.defer_stack.clear();
            let mut task_scope = HashMap::new();
            for (name, lv) in &captured {
                task_scope.insert(
                    name.clone(),
                    LocalVar {
                        c_name: format!("_env->{}", lv.c_name),
                        ty: lv.ty.clone(),
                    },
                );
            }
            self.scopes = vec![task_scope];
            let expr_res = self.emit_expr(&mut body_w, &pf.expr);
            self.scopes = saved_scopes;
            self.defer_stack = saved_defers;

            let fty = expr_res.ty.clone();
            let fct = self.c_type(&fty);
            field_tys.push((pf.name.clone(), fty));

            self.hoisted_defs.line(&format!(
                "static void {task_fn}(void* _raw_env, void* _raw_out) {{"
            ));
            self.hoisted_defs.push_indent();
            self.hoisted_defs
                .line(&format!("const {env_struct}* _env = (const {env_struct}*)_raw_env;"));
            self.hoisted_defs.line("(void)_env;");
            self.hoisted_defs.append(&body_w);
            self.hoisted_defs
                .line(&format!("*({fct}*)_raw_out = {};", expr_res.code));
            self.hoisted_defs.pop_indent();
            self.hoisted_defs.line("}");
        }

        // Emit anonymous result struct
        self.par_struct_defs
            .line(&format!("typedef struct {res_struct} {{"));
        self.par_struct_defs.push_indent();
        if field_tys.is_empty() {
            self.par_struct_defs.line("uint8_t __empty;");
        } else {
            for (fname, fty) in &field_tys {
                self.par_struct_defs
                    .line(&format!("{} {};", self.c_type(fty), mangle_ident(fname)));
            }
        }
        self.par_struct_defs.pop_indent();
        self.par_struct_defs.line(&format!("}} {res_struct};"));
        self.par_struct_fields
            .insert(res_struct.clone(), field_tys);

        // Emit call site
        let env_v = self.fresh_tmp("penv");
        let res_v = self.fresh_tmp("pres");
        let tasks_v = self.fresh_tmp("ptasks");
        let err_v = self.fresh_tmp("perr");
        let dur_code = timeout
            .map(|t| self.emit_expr(w, t).code)
            .unwrap_or_else(|| "__bm_dur_ns(30000000000LL)".to_string());

        w.line(&format!("{env_struct} {env_v} = {{0}};"));
        for (_, lv) in &captured {
            w.line(&format!("{env_v}.{} = {};", lv.c_name, lv.c_name));
        }
        w.line(&format!("{res_struct} {res_v} = {{0}};"));
        let count = fields.len();
        w.line(&format!("BmParTask {tasks_v}[{}];", count.max(1)));
        for (fi, pf) in fields.iter().enumerate() {
            let task_fn = format!("__bm_par_task_{hid}_{fi}");
            w.line(&format!(
                "{tasks_v}[{fi}].fn = {task_fn}; {tasks_v}[{fi}].env = &{env_v}; {tasks_v}[{fi}].out_result = &{res_v}.{};",
                mangle_ident(&pf.name)
            ));
        }
        w.line(&format!("BmStr {err_v} = {{0}};"));
        w.line(&format!(
            "bool {res_v}_ok = bm_par_run({tasks_v}, {count}ULL, {dur_code}, &{err_v});"
        ));
        self.emit_assert_call(w, &format!("{res_v}_ok"), "par block failed or timed out", line);
        w.line(&format!("bm_str_release({err_v});"));

        CExpr {
            code: res_v,
            ty: CheckedType::Struct {
                name: res_struct,
                args: Vec::new(),
            },
        }
    }

    fn emit_par_map(
        &mut self,
        w: &mut CodeWriter,
        list: &Expr,
        limit: Option<&Expr>,
        timeout: Option<&Expr>,
        mapper: &Expr,
        line: u32,
    ) -> CExpr {
        let hid = self.fresh_hoisted();
        let list_e = self.emit_expr(w, list);
        let in_ty = match list_e.ty.peel_alias() {
            CheckedType::List(inner) => (**inner).clone(),
            _ => CheckedType::Int,
        };
        let in_ct = self.c_type(&in_ty);

        let captured = self.collect_all_locals();
        let env_struct = format!("__bm_pmap_env_{hid}");
        self.hoisted_decls
            .line(&format!("typedef struct {env_struct} {{"));
        self.hoisted_decls.push_indent();
        if captured.is_empty() {
            self.hoisted_decls.line("uint8_t __empty;");
        } else {
            for (_, lv) in &captured {
                self.hoisted_decls
                    .line(&format!("{} {};", self.c_type(&lv.ty), lv.c_name));
            }
        }
        self.hoisted_decls.pop_indent();
        self.hoisted_decls.line(&format!("}} {env_struct};"));

        let mut body_w = CodeWriter::new();
        let out_ty;
        let out_code;
        if let Expr::Closure {
            params,
            ret_type,
            body,
            ..
        } = mapper
        {
            let saved_scopes = self.scopes.clone();
            let saved_defers = self.defer_stack.clone();
            let saved_ret = self.current_ret_type.clone();
            self.defer_stack.clear();

            let mut task_scope = HashMap::new();
            for (name, lv) in &captured {
                task_scope.insert(
                    name.clone(),
                    LocalVar {
                        c_name: format!("_env->{}", lv.c_name),
                        ty: lv.ty.clone(),
                    },
                );
            }
            if let Some(p0) = params.first() {
                let pty = resolve_type_expr_shallow(
                    &p0.ty,
                    &self.bir.structs,
                    &self.bir.enums,
                    &self.bir.type_aliases,
                );
                task_scope.insert(
                    p0.name.clone(),
                    LocalVar {
                        c_name: format!("(*(const {in_ct}*)_raw_item)"),
                        ty: pty,
                    },
                );
            }
            let rt = ret_type
                .as_ref()
                .map(|r| {
                    resolve_type_expr_shallow(
                        r,
                        &self.bir.structs,
                        &self.bir.enums,
                        &self.bir.type_aliases,
                    )
                })
                .unwrap_or(CheckedType::Int);
            self.current_ret_type = rt.clone();
            self.scopes = vec![task_scope];

            let mut found_ret = None;
            for stmt in &body.stmts {
                if let Stmt::Return { value: Some(v), .. } = stmt {
                    let ev = self.emit_expr(&mut body_w, v);
                    found_ret = Some(ev.code);
                    break;
                }
                self.emit_stmt(&mut body_w, stmt);
            }
            let tail = body.tail.as_ref().map(|e| self.emit_expr(&mut body_w, e).code);
            out_code = found_ret
                .or(tail)
                .unwrap_or_else(|| self.zero_val(&rt));
            out_ty = rt;

            self.scopes = saved_scopes;
            self.defer_stack = saved_defers;
            self.current_ret_type = saved_ret;
        } else {
            out_ty = in_ty.clone();
            out_code = format!("(*(const {in_ct}*)_raw_item)");
        }
        let out_ct = self.c_type(&out_ty);
        let map_fn = format!("__bm_pmap_fn_{hid}");

        self.hoisted_defs.line(&format!(
            "static void {map_fn}(const void* _raw_item, void* _raw_env, void* _raw_out) {{"
        ));
        self.hoisted_defs.push_indent();
        self.hoisted_defs
            .line(&format!("const {env_struct}* _env = (const {env_struct}*)_raw_env;"));
        self.hoisted_defs.line("(void)_env;");
        self.hoisted_defs.append(&body_w);
        self.hoisted_defs
            .line(&format!("*({out_ct}*)_raw_out = {out_code};"));
        self.hoisted_defs.pop_indent();
        self.hoisted_defs.line("}");

        let env_v = self.fresh_tmp("pmenv");
        let n_v = self.fresh_tmp("pmn");
        let in_buf = self.fresh_tmp("pmin");
        let out_buf = self.fresh_tmp("pmout");
        let res_list = self.fresh_tmp("pmres");
        let err_v = self.fresh_tmp("pmerr");
        let limit_code = limit
            .map(|l| format!("(uint64_t)({})", self.emit_expr(w, l).code))
            .unwrap_or_else(|| "4ULL".to_string());
        let dur_code = timeout
            .map(|t| self.emit_expr(w, t).code)
            .unwrap_or_else(|| "__bm_dur_ns(30000000000LL)".to_string());

        w.line(&format!("{env_struct} {env_v} = {{0}};"));
        for (_, lv) in &captured {
            w.line(&format!("{env_v}.{} = {};", lv.c_name, lv.c_name));
        }
        w.line(&format!("uint64_t {n_v} = bm_list_len({});", list_e.code));
        w.line(&format!(
            "{in_ct}* {in_buf} = {n_v} ? ({in_ct}*)calloc((size_t){n_v}, sizeof({in_ct})) : NULL;"
        ));
        w.line(&format!(
            "{out_ct}* {out_buf} = {n_v} ? ({out_ct}*)calloc((size_t){n_v}, sizeof({out_ct})) : NULL;"
        ));
        w.line(&format!("for (uint64_t _pmi = 0; _pmi < {n_v}; _pmi++) bm_list_get({}, _pmi, &{in_buf}[_pmi]);", list_e.code));
        w.line(&format!("BmStr {err_v} = {{0}};"));
        w.line(&format!(
            "bool {res_list}_ok = ({n_v} == 0) || bm_par_map_run({in_buf}, {n_v}, sizeof({in_ct}), {out_buf}, sizeof({out_ct}), {limit_code}, {dur_code}, {map_fn}, &{env_v}, &{err_v});"
        ));
        self.emit_assert_call(
            w,
            &format!("{res_list}_ok"),
            "par_map failed or timed out",
            line,
        );
        w.line(&format!("bm_str_release({err_v});"));
        w.line(&format!("BmList* {res_list} = bm_list_new(sizeof({out_ct}));"));
        w.line(&format!("for (uint64_t _pmi = 0; _pmi < {n_v}; _pmi++) bm_list_push(&{res_list}, &{out_buf}[_pmi]);"));
        w.line(&format!("free({in_buf}); free({out_buf});"));

        CExpr {
            code: res_list,
            ty: CheckedType::List(Box::new(out_ty)),
        }
    }

    fn emit_race(
        &mut self,
        w: &mut CodeWriter,
        branches: &[Expr],
        timeout: Option<&Expr>,
        line: u32,
    ) -> CExpr {
        let hid = self.fresh_hoisted();
        let captured = self.collect_all_locals();
        let env_struct = format!("__bm_race_env_{hid}");

        self.hoisted_decls
            .line(&format!("typedef struct {env_struct} {{"));
        self.hoisted_decls.push_indent();
        if captured.is_empty() {
            self.hoisted_decls.line("uint8_t __empty;");
        } else {
            for (_, lv) in &captured {
                self.hoisted_decls
                    .line(&format!("{} {};", self.c_type(&lv.ty), lv.c_name));
            }
        }
        self.hoisted_decls.pop_indent();
        self.hoisted_decls.line(&format!("}} {env_struct};"));

        let mut res_ty = CheckedType::Int;
        for (bi, br) in branches.iter().enumerate() {
            let task_fn = format!("__bm_race_task_{hid}_{bi}");
            let mut body_w = CodeWriter::new();
            let saved_scopes = self.scopes.clone();
            let saved_defers = self.defer_stack.clone();
            self.defer_stack.clear();
            let mut task_scope = HashMap::new();
            for (name, lv) in &captured {
                task_scope.insert(
                    name.clone(),
                    LocalVar {
                        c_name: format!("_env->{}", lv.c_name),
                        ty: lv.ty.clone(),
                    },
                );
            }
            self.scopes = vec![task_scope];
            let expr_res = self.emit_expr(&mut body_w, br);
            self.scopes = saved_scopes;
            self.defer_stack = saved_defers;

            if bi == 0 {
                res_ty = expr_res.ty.clone();
            }
            let rct = self.c_type(&res_ty);

            self.hoisted_defs.line(&format!(
                "static void {task_fn}(void* _raw_env, void* _raw_out) {{"
            ));
            self.hoisted_defs.push_indent();
            self.hoisted_defs
                .line(&format!("const {env_struct}* _env = (const {env_struct}*)_raw_env;"));
            self.hoisted_defs.line("(void)_env;");
            self.hoisted_defs.append(&body_w);
            self.hoisted_defs
                .line(&format!("*({rct}*)_raw_out = {};", expr_res.code));
            self.hoisted_defs.pop_indent();
            self.hoisted_defs.line("}");
        }

        let rct = self.c_type(&res_ty);
        let env_v = self.fresh_tmp("renv");
        let res_arr = self.fresh_tmp("rres");
        let tasks_v = self.fresh_tmp("rtasks");
        let win_v = self.fresh_tmp("rwin");
        let err_v = self.fresh_tmp("rerr");
        let count = branches.len();
        let dur_code = timeout
            .map(|t| self.emit_expr(w, t).code)
            .unwrap_or_else(|| "__bm_dur_ns(30000000000LL)".to_string());

        w.line(&format!("{env_struct} {env_v} = {{0}};"));
        for (_, lv) in &captured {
            w.line(&format!("{env_v}.{} = {};", lv.c_name, lv.c_name));
        }
        w.line(&format!("{rct} {res_arr}[{}] = {{0}};", count.max(1)));
        w.line(&format!("BmParTask {tasks_v}[{}];", count.max(1)));
        for bi in 0..count {
            let task_fn = format!("__bm_race_task_{hid}_{bi}");
            w.line(&format!(
                "{tasks_v}[{bi}].fn = {task_fn}; {tasks_v}[{bi}].env = &{env_v}; {tasks_v}[{bi}].out_result = &{res_arr}[{bi}];"
            ));
        }
        w.line(&format!("uint64_t {win_v} = 0; BmStr {err_v} = {{0}};"));
        w.line(&format!(
            "bool {win_v}_ok = bm_race_run({tasks_v}, {count}ULL, {dur_code}, &{win_v}, &{err_v});"
        ));
        self.emit_assert_call(w, &format!("{win_v}_ok"), "race failed or timed out", line);
        w.line(&format!("bm_str_release({err_v});"));

        CExpr {
            code: format!("{res_arr}[{win_v}]"),
            ty: res_ty,
        }
    }

    fn emit_test_harness(&mut self, out: &mut CodeWriter, live_ai: bool) -> Result<(), CodegenError> {
        let tests = self.bir.tests.clone();
        for (ti, t) in tests.iter().enumerate() {
            if t.is_live_ai && !live_ai {
                continue;
            }
            self.scopes.clear();
            self.defer_stack.clear();
            self.in_defer = false;
            self.loop_depth = 0;
            self.loop_scope_depths.clear();
            self.current_ret_type = CheckedType::Unit;
            self.current_ensures.clear();
            self.current_file = t.file.clone();
            self.current_fn_key = format!("{}::test_{ti}", t.module);
            self.current_branch_cursor = 0;
            self.in_test_mode = true;

            out.line(&format!("static void __bm_test_{ti}(void) {{"));
            out.push_indent();
            self.push_scope();

            // Register AI mocks if present and uses_ai == true
            if self.bir.uses_ai && !t.mocks.is_empty() {
                out.line("bm_ai_mock_begin();");
                for m in &t.mocks {
                    let target_ct = resolve_type_expr_shallow(
                        &m.target_type,
                        &self.bir.structs,
                        &self.bir.enums,
                        &self.bir.type_aliases,
                    );
                    let tname_expr = c_bm_str_expr(&target_ct.display_name());
                    match m.kind {
                        MockKind::Decide => {
                            let dr = self.fresh_tmp("mockd");
                            let hv = self.emit_expr(out, &m.handler);
                            out.line(&format!("BmDecisionResult {dr} = {{0}};"));
                            out.line(&format!("{dr}.ok = true;"));
                            out.line(&format!("{dr}.confidence = 1.0;"));
                            out.line(&format!("{dr}.route_review = false;"));
                            out.line(&format!("{dr}.model_used = {};", c_bm_str_expr("mock")));
                            match target_ct.peel_alias() {
                                CheckedType::Bool => {
                                    out.line(&format!("{dr}.choice_idx = ({}) ? 1 : 0;", hv.code));
                                    out.line(&format!("{dr}.expected = ({}) ? 1.0 : 0.0;", hv.code));
                                }
                                CheckedType::Score { .. } => {
                                    out.line(&format!("{dr}.expected = (double)({});", hv.code));
                                }
                                CheckedType::Enum { .. } => {
                                    out.line(&format!("{dr}.choice_idx = (int32_t)({}).tag;", hv.code));
                                }
                                _ => {}
                            }
                            out.line(&format!("bm_ai_mock_register_decide({tname_expr}, {dr});"));
                        }
                        MockKind::Answer => {
                            let ar = self.fresh_tmp("mocka");
                            let hv = self.emit_expr(out, &m.handler);
                            let raw_s = self.expr_to_bm_str(out, &hv);
                            out.line(&format!("BmAnswerResult {ar} = {{0}};"));
                            out.line(&format!("{ar}.ok = true;"));
                            out.line(&format!("{ar}.raw_text = {raw_s};"));
                            out.line(&format!("{ar}.model_used = {};", c_bm_str_expr("mock")));
                            out.line(&format!("bm_ai_mock_register_answer({tname_expr}, {ar});"));
                        }
                    }
                }
            }

            let _ = self.emit_block_inner(out, &t.body, true);
            self.emit_defers_from(out, 0);

            self.pop_scope();
            out.pop_indent();
            out.line("}");
            out.blank();
        }

        // Emit TestBinary main()
        out.line("int main(void) {");
        out.push_indent();
        out.line(&format!(
            "bm_liveness_init(\".bitmunk/liveness.json\", __bm_cov_sites, __bm_cov_counters, {}ULL, 1);",
            self.bir.cov_sites.len()
        ));
        out.line("int64_t total = 0, passed = 0, failed = 0, skipped = 0;");
        out.line("fputs(\"{\\\"results\\\":[\\n\", stdout);");
        out.line("bool first = true;");
        for (ti, t) in tests.iter().enumerate() {
            let tname_c = c_string_literal(&t.name);
            out.line("if (!first) fputs(\",\\n\", stdout);");
            out.line("first = false;");
            out.line("total++;");
            if t.is_live_ai && !live_ai {
                out.line("skipped++;");
                out.line(&format!(
                    "fputs(\"  {{\\\"name\\\":\", stdout); __bm_print_json_escaped({tname_c}); fputs(\",\\\"status\\\":\\\"skipped\\\",\\\"reason\\\":\\\"live_ai\\\"}}\", stdout);"
                ));
            } else {
                out.line("__bm_test_failed = false;");
                out.line("__bm_test_fail_msg[0] = '\\0';");
                out.line("if (setjmp(__bm_test_jmp) == 0) {");
                out.push_indent();
                out.line(&format!("__bm_test_{ti}();"));
                out.pop_indent();
                out.line("}");
                if self.bir.uses_ai && !t.mocks.is_empty() {
                    out.line("bm_ai_mock_end();");
                }
                out.line("if (__bm_test_failed) {");
                out.push_indent();
                out.line("failed++;");
                out.line(&format!(
                    "fputs(\"  {{\\\"name\\\":\", stdout); __bm_print_json_escaped({tname_c}); fputs(\",\\\"status\\\":\\\"failed\\\",\\\"error\\\":\", stdout); __bm_print_json_escaped(__bm_test_fail_msg); fputs(\"}}\", stdout);"
                ));
                out.pop_indent();
                out.line("} else {");
                out.push_indent();
                out.line("passed++;");
                out.line(&format!(
                    "fputs(\"  {{\\\"name\\\":\", stdout); __bm_print_json_escaped({tname_c}); fputs(\",\\\"status\\\":\\\"passed\\\"}}\", stdout);"
                ));
                out.pop_indent();
                out.line("}");
            }
        }
        out.line("printf(\"\\n],\\\"total\\\":%\" PRId64 \",\\\"passed\\\":%\" PRId64 \",\\\"failed\\\":%\" PRId64 \",\\\"skipped\\\":%\" PRId64 \"}\\n\", total, passed, failed, skipped);");
        out.line("bm_liveness_flush();");
        out.line("return failed > 0 ? 1 : 0;");
        out.pop_indent();
        out.line("}");
        out.blank();
        Ok(())
    }

    fn emit_app_main(&self, out: &mut CodeWriter, emit_liveness: bool, liveness_path: &str) {
        let main_fn = self
            .bir
            .functions
            .iter()
            .find(|(_, f)| !f.is_extern && !f.is_method && f.base_name == "main");

        out.line("int main(void) {");
        out.push_indent();
        if emit_liveness {
            out.line(&format!(
                "bm_liveness_init({}, __bm_cov_sites, __bm_cov_counters, {}ULL, 0);",
                c_string_literal(liveness_path),
                self.bir.cov_sites.len()
            ));
        }

        if self.bir.uses_ai {
            let profile = self.bir.ai_profile.as_deref().unwrap_or("");
            out.line(&format!(
                "bm_ai_set_compiled_profile({});",
                c_bm_str_expr(profile)
            ));
            out.line("BmStr __bm_ai_err = {0};");
            out.line("if (!bm_ai_startup_check(&__bm_ai_err)) {");
            out.push_indent();
            out.line("bm_io_eprintln(__bm_ai_err);");
            out.line("bm_str_release(__bm_ai_err);");
            if emit_liveness {
                out.line("bm_liveness_flush();");
            }
            out.line("return 1;");
            out.pop_indent();
            out.line("}");
        }

        if let Some((key, f)) = main_fn {
            let sym = self
                .fn_symbols
                .get(key)
                .cloned()
                .unwrap_or_else(|| format!("__bm_fn_{}", mangle_path(&f.module, &f.base_name)));
            match f.ret_type.peel_alias() {
                CheckedType::Int => {
                    out.line(&format!("int64_t __bm_exit = {sym}();"));
                    if emit_liveness {
                        out.line("bm_liveness_flush();");
                    }
                    out.line("return (int)__bm_exit;");
                }
                CheckedType::Result(_, _) => {
                    let rk = mangle_type_key(&f.ret_type.peel_alias().mangled_name());
                    out.line(&format!("BmResult_{rk} __bm_main_res = {sym}();"));
                    out.line("int __bm_exit = __bm_main_res.is_ok ? 0 : 1;");
                    if emit_liveness {
                        out.line("bm_liveness_flush();");
                    }
                    out.line("return __bm_exit;");
                }
                _ => {
                    out.line(&format!("{sym}();"));
                    if emit_liveness {
                        out.line("bm_liveness_flush();");
                    }
                    out.line("return 0;");
                }
            }
        } else {
            if emit_liveness {
                out.line("bm_liveness_flush();");
            }
            out.line("return 0;");
        }

        out.pop_indent();
        out.line("}");
        out.blank();
    }
}
