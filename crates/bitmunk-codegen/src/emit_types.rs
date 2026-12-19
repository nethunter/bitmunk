use std::collections::HashSet;

use bitmunk_ast::Expr;
use bitmunk_sema::CheckedType;

use crate::c_util::{c_bm_str_const, c_bm_str_expr, c_string_literal, mangle_ident, mangle_type_key, CodeWriter};
use crate::emit_c::CEmitter;

impl CEmitter {
    pub(crate) fn emit_preamble_helpers(&self, out: &mut CodeWriter) {
        out.line_raw("typedef uint8_t BmUnit;");
        out.line_raw("static const BmUnit BM_UNIT = 0;");
        out.blank();
        out.line_raw("static inline BmStr __bm_interp_to_str(BmInterp interp) {");
        out.line_raw("    BmStrBuf* sb = bm_strbuf_new();");
        out.line_raw("    for (uint64_t i = 0; i < interp.parts_len; i++) {");
        out.line_raw("        bm_strbuf_push_str(sb, interp.parts[i]);");
        out.line_raw("        if (i < interp.args_len) {");
        out.line_raw("            bm_strbuf_push_str(sb, interp.args[i]);");
        out.line_raw("        }");
        out.line_raw("    }");
        out.line_raw("    BmStr res = bm_strbuf_finish(sb);");
        out.line_raw("    bm_strbuf_free(sb);");
        out.line_raw("    return res;");
        out.line_raw("}");
        out.blank();
        out.line_raw("static inline BmStr __bm_json_to_str_owned(BmJson* j) {");
        out.line_raw("    BmStr s = bm_json_stringify(j);");
        out.line_raw("    bm_json_free(j);");
        out.line_raw("    return s;");
        out.line_raw("}");
        out.blank();
        out.line_raw("static inline BmStr __bm_char_to_str(uint32_t ch) {");
        out.line_raw("    BmStrBuf* sb = bm_strbuf_new();");
        out.line_raw("    bm_strbuf_push_char(sb, ch);");
        out.line_raw("    BmStr s = bm_strbuf_finish(sb);");
        out.line_raw("    bm_strbuf_free(sb);");
        out.line_raw("    return s;");
        out.line_raw("}");
        out.blank();
        out.line_raw("static inline bool __bm_str_neq(BmStr a, BmStr b) {");
        out.line_raw("    return !bm_str_eq(a, b);");
        out.line_raw("}");
        out.blank();
        out.line_raw("static inline BmDecimal __bm_dec_lit(const char* lit) {");
        out.line_raw("    BmDecimal d = {{0}};");
        out.line_raw("    if (!bm_dec_from_str(bm_str_lit(lit), &d)) {");
        out.line_raw("        bm_panic(\"invalid decimal literal\", __FILE__, __LINE__);");
        out.line_raw("    }");
        out.line_raw("    return d;");
        out.line_raw("}");
        out.blank();
        out.line_raw("static inline BmDuration __bm_dur_ns(int64_t ns) {");
        out.line_raw("    BmDuration d; d.nanos = ns; return d;");
        out.line_raw("}");
        out.blank();
        out.line_raw("static inline BmList* __bm_list_push_i64(BmList* l, int64_t v) { bm_list_push(&l, &v); return l; }");
        out.line_raw("static inline int64_t __bm_list_get_i64(const BmList* l, uint64_t i) { int64_t v = 0; bm_list_get(l, i, &v); return v; }");
        out.line_raw("static inline BmList* __bm_list_push_str(BmList* l, BmStr v) { bm_list_push(&l, &v); return l; }");
        out.line_raw("static inline BmStr __bm_list_get_str(const BmList* l, uint64_t i) { BmStr v = {0}; bm_list_get(l, i, &v); return v; }");
        out.blank();
        out.line_raw("static inline void __bm_cov_hit(uint64_t id, size_t max_count, _Atomic uint64_t* counters) {");
        out.line_raw("    if (id < max_count) {");
        out.line_raw("        atomic_fetch_add_explicit(&counters[id], 1ULL, memory_order_relaxed);");
        out.line_raw("    }");
        out.line_raw("}");
        out.blank();

        if matches!(self.opts.mode, crate::bir::EmitMode::TestBinary { .. }) {
            out.line_raw("static jmp_buf __bm_test_jmp;");
            out.line_raw("static bool __bm_test_failed = false;");
            out.line_raw("static char __bm_test_fail_msg[1024];");
            out.line_raw("static inline void __bm_test_assert(bool cond, const char* msg, const char* file, int32_t line) {");
            out.line_raw("    if (!cond) {");
            out.line_raw("        __bm_test_failed = true;");
            out.line_raw("        snprintf(__bm_test_fail_msg, sizeof(__bm_test_fail_msg), \"%s (%s:%d)\", msg ? msg : \"assertion failed\", file ? file : \"?\", line);");
            out.line_raw("        longjmp(__bm_test_jmp, 1);");
            out.line_raw("    }");
            out.line_raw("}");
            out.line_raw("static inline void __bm_print_json_escaped(const char* s) {");
            out.line_raw("    putchar('\"');");
            out.line_raw("    if (s) {");
            out.line_raw("        for (const unsigned char* p = (const unsigned char*)s; *p; p++) {");
            out.line_raw("            if (*p == '\"') fputs(\"\\\\\\\"\", stdout);");
            out.line_raw("            else if (*p == '\\\\') fputs(\"\\\\\\\\\", stdout);");
            out.line_raw("            else if (*p == '\\n') fputs(\"\\\\n\", stdout);");
            out.line_raw("            else if (*p == '\\r') fputs(\"\\\\r\", stdout);");
            out.line_raw("            else if (*p == '\\t') fputs(\"\\\\t\", stdout);");
            out.line_raw("            else if (*p < 0x20) printf(\"\\\\u%04x\", (unsigned int)*p);");
            out.line_raw("            else putchar((int)*p);");
            out.line_raw("        }");
            out.line_raw("    }");
            out.line_raw("    putchar('\"');");
            out.line_raw("}");
            out.blank();
        }
    }

    pub(crate) fn emit_forward_typedefs(&self, out: &mut CodeWriter) {
        for name in &self.bir.struct_order {
            let cname = mangle_type_key(name);
            out.line(&format!("typedef struct {cname} {cname};"));
        }
        for name in &self.bir.enum_order {
            let cname = mangle_type_key(name);
            out.line(&format!("typedef struct {cname} {cname};"));
        }
        for key in self.bir.options.keys() {
            let k = mangle_type_key(key);
            out.line(&format!("typedef struct BmOption_{k} BmOption_{k};"));
        }
        for key in self.bir.results.keys() {
            let k = mangle_type_key(key);
            out.line(&format!("typedef struct BmResult_{k} BmResult_{k};"));
        }
        for key in self.bir.decisions.keys() {
            let k = mangle_type_key(key);
            out.line(&format!("typedef struct BmDecision_{k} BmDecision_{k};"));
        }
        for key in self.bir.untrusteds.keys() {
            let k = mangle_type_key(key);
            out.line(&format!("typedef struct BmUntrusted_{k} BmUntrusted_{k};"));
        }
        for key in self.bir.secrets.keys() {
            let k = mangle_type_key(key);
            out.line(&format!("typedef struct BmSecret_{k} BmSecret_{k};"));
        }
        for key in self.bir.tuples.keys() {
            let k = mangle_type_key(key);
            out.line(&format!("typedef struct BmTuple_{k} BmTuple_{k};"));
        }
        out.blank();
    }

    pub(crate) fn emit_structs_and_enums(&self, out: &mut CodeWriter) {
        // Enum tags first so structs can embed enums seamlessly.
        for ename in &self.bir.enum_order {
            let Some(en) = self.bir.enums.get(ename) else {
                continue;
            };
            let cname = mangle_type_key(ename);
            out.line(&format!("typedef enum {cname}_Tag {{"));
            out.push_indent();
            if en.variants.is_empty() {
                out.line(&format!("{cname}_TAG__EMPTY = 0,"));
            } else {
                for (idx, v) in en.variants.iter().enumerate() {
                    let vname = mangle_ident(&v.name);
                    out.line(&format!("{cname}_TAG_{vname} = {idx},"));
                }
            }
            out.pop_indent();
            out.line(&format!("}} {cname}_Tag;"));
        }
        out.blank();

        // Emit structs & enums interleaved in dependency order using a fixed-point pass
        // so e.g. a struct embedding a non-boxed enum OR an enum containing a struct always works.
        let mut emitted_structs = HashSet::new();
        let mut emitted_enums = HashSet::new();
        let total = self.bir.struct_order.len() + self.bir.enum_order.len();
        for _ in 0..=total {
            let mut progressed = false;

            for sname in &self.bir.struct_order {
                if emitted_structs.contains(sname) {
                    continue;
                }
                let Some(st) = self.bir.structs.get(sname) else {
                    emitted_structs.insert(sname.clone());
                    continue;
                };
                if !self.type_deps_ready(
                    st.fields.iter().filter(|f| !f.is_boxed).map(|f| &f.ty),
                    &emitted_structs,
                    &emitted_enums,
                ) {
                    continue;
                }
                self.emit_single_struct(out, sname, st);
                emitted_structs.insert(sname.clone());
                progressed = true;
            }

            for ename in &self.bir.enum_order {
                if emitted_enums.contains(ename) {
                    continue;
                }
                let Some(en) = self.bir.enums.get(ename) else {
                    emitted_enums.insert(ename.clone());
                    continue;
                };
                let ready = en.variants.iter().all(|v| {
                    self.type_deps_ready(
                        v.fields.iter().filter(|f| !f.is_boxed).map(|f| &f.ty),
                        &emitted_structs,
                        &emitted_enums,
                    )
                });
                if !ready {
                    continue;
                }
                self.emit_single_enum(out, ename, en);
                emitted_enums.insert(ename.clone());
                progressed = true;
            }

            if !progressed {
                break;
            }
        }

        // Flush any remaining mutually-recursive definitions (safety net).
        for sname in &self.bir.struct_order {
            if !emitted_structs.contains(sname) {
                if let Some(st) = self.bir.structs.get(sname) {
                    self.emit_single_struct(out, sname, st);
                }
            }
        }
        for ename in &self.bir.enum_order {
            if !emitted_enums.contains(ename) {
                if let Some(en) = self.bir.enums.get(ename) {
                    self.emit_single_enum(out, ename, en);
                }
            }
        }
    }

    fn type_deps_ready<'a>(
        &self,
        tys: impl Iterator<Item = &'a CheckedType>,
        emitted_structs: &HashSet<String>,
        emitted_enums: &HashSet<String>,
    ) -> bool {
        for ty in tys {
            if !self.single_type_ready(ty, emitted_structs, emitted_enums) {
                return false;
            }
        }
        true
    }

    fn single_type_ready(
        &self,
        ty: &CheckedType,
        emitted_structs: &HashSet<String>,
        emitted_enums: &HashSet<String>,
    ) -> bool {
        match ty.peel_alias() {
            CheckedType::Struct { name, .. } => {
                if let Some(s) = self.find_struct(name) {
                    emitted_structs.contains(&s.name)
                } else {
                    true
                }
            }
            CheckedType::Enum { name, .. } => {
                if let Some(e) = self.find_enum(name) {
                    emitted_enums.contains(&e.name)
                } else {
                    true
                }
            }
            // Wrappers (Option, Result, Decision, Untrusted, Secret, Tuple) are emitted after structs/enums,
            // so we handle wrapper fields cleanly via emitting wrappers in dependency pass too if needed.
            _ => true,
        }
    }

    fn emit_single_struct(&self, out: &mut CodeWriter, sname: &str, st: &bitmunk_sema::CheckedStruct) {
        let cname = mangle_type_key(sname);
        self.emit_line_dir(out, st.span.line, &st.file);
        out.line(&format!("struct {cname} {{"));
        out.push_indent();
        if st.fields.is_empty() {
            out.line("uint8_t __bm_empty;");
        } else {
            for f in &st.fields {
                let fty = self.c_type(&f.ty);
                let fname = mangle_ident(&f.name);
                if f.is_boxed {
                    out.line(&format!("{fty}* {fname};"));
                } else {
                    out.line(&format!("{fty} {fname};"));
                }
            }
        }
        out.pop_indent();
        out.line("};");
        out.blank();
        out.reset_line_directive();
    }

    fn emit_single_enum(&self, out: &mut CodeWriter, ename: &str, en: &bitmunk_sema::CheckedEnum) {
        let cname = mangle_type_key(ename);
        let has_payload = en.variants.iter().any(|v| !v.fields.is_empty());

        self.emit_line_dir(out, en.span.line, &en.file);
        out.line(&format!("struct {cname} {{"));
        out.push_indent();
        out.line(&format!("{cname}_Tag tag;"));
        if has_payload {
            out.line("union {");
            out.push_indent();
            for v in &en.variants {
                if v.fields.is_empty() {
                    continue;
                }
                let vname = mangle_ident(&v.name);
                out.line("struct {");
                out.push_indent();
                for (fi, f) in v.fields.iter().enumerate() {
                    let fty = self.c_type(&f.ty);
                    let fname = if v.is_struct {
                        mangle_ident(&f.name)
                    } else {
                        format!("f{fi}")
                    };
                    if f.is_boxed {
                        out.line(&format!("{fty}* {fname};"));
                    } else {
                        out.line(&format!("{fty} {fname};"));
                    }
                }
                out.pop_indent();
                out.line(&format!("}} {vname};"));
            }
            out.pop_indent();
            out.line("} data;");
        }
        out.pop_indent();
        out.line("};");
        out.blank();
        out.reset_line_directive();

        // ARC drop callback
        out.line(&format!("static void __bm_drop_{cname}(void* _raw) {{"));
        out.push_indent();
        out.line(&format!("{cname}* _v = ({cname}*)_raw;"));
        out.line("if (!_v) return;");
        if has_payload {
            out.line("switch (_v->tag) {");
            out.push_indent();
            for v in &en.variants {
                if v.fields.is_empty() {
                    continue;
                }
                let vname = mangle_ident(&v.name);
                let needs_drop = v.fields.iter().any(|f| {
                    f.is_boxed
                        || matches!(
                            f.ty.peel_alias(),
                            CheckedType::Str
                                | CheckedType::Bytes
                                | CheckedType::List(_)
                                | CheckedType::Map(_, _)
                                | CheckedType::Set(_)
                        )
                });
                if !needs_drop {
                    continue;
                }
                out.line(&format!("case {cname}_TAG_{vname}:"));
                out.push_indent();
                for (fi, f) in v.fields.iter().enumerate() {
                    let fname = if v.is_struct {
                        mangle_ident(&f.name)
                    } else {
                        format!("f{fi}")
                    };
                    let access = format!("_v->data.{vname}.{fname}");
                    if f.is_boxed {
                        out.line(&format!("if ({access}) bm_arc_release({access});"));
                    } else {
                        match f.ty.peel_alias() {
                            CheckedType::Str => out.line(&format!("bm_str_release({access});")),
                            CheckedType::Bytes => out.line(&format!("bm_bytes_release({access});")),
                            CheckedType::List(_) => {
                                out.line(&format!("if ({access}) bm_list_release({access});"))
                            }
                            CheckedType::Map(_, _) => {
                                out.line(&format!("if ({access}) bm_map_release({access});"))
                            }
                            CheckedType::Set(_) => {
                                out.line(&format!("if ({access}) bm_set_release({access});"))
                            }
                            _ => {}
                        }
                    }
                }
                out.line("break;");
                out.pop_indent();
            }
            out.line("default: break;");
            out.pop_indent();
            out.line("}");
        } else {
            out.line("(void)_v;");
        }
        out.pop_indent();
        out.line("}");
        out.blank();

        // Retain/Release helpers
        out.line(&format!(
            "static inline {cname} __bm_retain_{cname}({cname} _v) {{"
        ));
        out.push_indent();
        if has_payload {
            let any_boxed = en
                .variants
                .iter()
                .any(|v| v.fields.iter().any(|f| f.is_boxed));
            if any_boxed {
                out.line("switch (_v.tag) {");
                out.push_indent();
                for v in &en.variants {
                    if !v.fields.iter().any(|f| f.is_boxed) {
                        continue;
                    }
                    let vname = mangle_ident(&v.name);
                    out.line(&format!("case {cname}_TAG_{vname}:"));
                    out.push_indent();
                    for (fi, f) in v.fields.iter().enumerate() {
                        if !f.is_boxed {
                            continue;
                        }
                        let fname = if v.is_struct {
                            mangle_ident(&f.name)
                        } else {
                            format!("f{fi}")
                        };
                        let access = format!("_v.data.{vname}.{fname}");
                        out.line(&format!("if ({access}) bm_arc_retain({access});"));
                    }
                    out.line("break;");
                    out.pop_indent();
                }
                out.line("default: break;");
                out.pop_indent();
                out.line("}");
            }
        }
        out.line("return _v;");
        out.pop_indent();
        out.line("}");
        out.blank();

        out.line(&format!(
            "static inline void __bm_release_{cname}({cname} _v) {{"
        ));
        out.push_indent();
        out.line(&format!("__bm_drop_{cname}(&_v);"));
        out.pop_indent();
        out.line("}");
        out.blank();

        // Variant constructor helpers (auto-allocating ARC boxes for recursive fields!)
        for v in &en.variants {
            let vname = mangle_ident(&v.name);
            let mut params = Vec::new();
            for (fi, f) in v.fields.iter().enumerate() {
                let fty = self.c_type(&f.ty);
                let pname = if v.is_struct {
                    format!("_a_{}", mangle_ident(&f.name))
                } else {
                    format!("_a_{fi}")
                };
                params.push(format!("{fty} {pname}"));
            }
            let param_str = if params.is_empty() {
                "void".to_string()
            } else {
                params.join(", ")
            };
            out.line(&format!(
                "static inline {cname} __bm_mk_{cname}_{vname}({param_str}) {{"
            ));
            out.push_indent();
            out.line(&format!("{cname} _out = {{0}};"));
            out.line(&format!("_out.tag = {cname}_TAG_{vname};"));
            for (fi, f) in v.fields.iter().enumerate() {
                let fty = self.c_type(&f.ty);
                let fname = if v.is_struct {
                    mangle_ident(&f.name)
                } else {
                    format!("f{fi}")
                };
                let pname = if v.is_struct {
                    format!("_a_{}", mangle_ident(&f.name))
                } else {
                    format!("_a_{fi}")
                };
                if f.is_boxed {
                    let drop_fn = self.drop_fn_for_type(&f.ty);
                    out.line(&format!(
                        "{fty}* _box_{fi} = ({fty}*)bm_arc_alloc(sizeof({fty}), {drop_fn});"
                    ));
                    out.line(&format!("*_box_{fi} = {pname};"));
                    out.line(&format!("_out.data.{vname}.{fname} = _box_{fi};"));
                } else {
                    out.line(&format!("_out.data.{vname}.{fname} = {pname};"));
                }
            }
            out.line("return _out;");
            out.pop_indent();
            out.line("}");
        }
        out.blank();
    }

    pub(crate) fn drop_fn_for_type(&self, ty: &CheckedType) -> String {
        match ty.peel_alias() {
            CheckedType::Enum { name, .. } => {
                let cname = self.resolve_named_c_type(name);
                format!("__bm_drop_{cname}")
            }
            _ => "NULL".to_string(),
        }
    }

    pub(crate) fn emit_wrapper_types(&self, out: &mut CodeWriter) {
        // Emit in dependency-safe order (multi-pass fixed point so Result<Decision<T>, Str> comes after Decision<T>).
        let mut emitted = HashSet::new();
        let max_passes = 8;
        for _ in 0..max_passes {
            let mut progressed = false;

            for (key, inner) in &self.bir.untrusteds {
                let k = mangle_type_key(key);
                let id = format!("U:{k}");
                if emitted.contains(&id) || !self.wrapper_ready(inner, &emitted) {
                    continue;
                }
                let ct = self.c_type(inner);
                out.line(&format!(
                    "struct BmUntrusted_{k} {{ {ct} inner; }};"
                ));
                emitted.insert(id);
                progressed = true;
            }

            for (key, inner) in &self.bir.secrets {
                let k = mangle_type_key(key);
                let id = format!("S:{k}");
                if emitted.contains(&id) || !self.wrapper_ready(inner, &emitted) {
                    continue;
                }
                let ct = self.c_type(inner);
                out.line(&format!("struct BmSecret_{k} {{ {ct} inner; }};"));
                emitted.insert(id);
                progressed = true;
            }

            for (key, inner) in &self.bir.options {
                let k = mangle_type_key(key);
                let id = format!("O:{k}");
                if emitted.contains(&id) || !self.wrapper_ready(inner, &emitted) {
                    continue;
                }
                let ct = self.c_type(inner);
                out.line(&format!(
                    "struct BmOption_{k} {{ bool is_some; {ct} value; }};"
                ));
                out.line(&format!(
                    "static inline BmOption_{k} __bm_some_{k}({ct} _v) {{ BmOption_{k} _o = {{true, _v}}; return _o; }}"
                ));
                out.line(&format!(
                    "static inline BmOption_{k} __bm_none_{k}(void) {{ BmOption_{k} _o = {{0}}; return _o; }}"
                ));
                emitted.insert(id);
                progressed = true;
            }

            for (key, inner) in &self.bir.decisions {
                let k = mangle_type_key(key);
                let id = format!("D:{k}");
                if emitted.contains(&id) || !self.wrapper_ready(inner, &emitted) {
                    continue;
                }
                let ct = self.c_type(inner);
                out.line(&format!(
                    "struct BmDecision_{k} {{ {ct} value; double confidence; double expected; BmMap* probs; bool route_review; BmStr model_used; }};"
                ));
                emitted.insert(id);
                progressed = true;
            }

            for (key, (ok_ty, err_ty)) in &self.bir.results {
                let k = mangle_type_key(key);
                let id = format!("R:{k}");
                if emitted.contains(&id)
                    || !self.wrapper_ready(ok_ty, &emitted)
                    || !self.wrapper_ready(err_ty, &emitted)
                {
                    continue;
                }
                let ok_c = self.c_type(ok_ty);
                let err_c = self.c_type(err_ty);
                out.line(&format!(
                    "struct BmResult_{k} {{ bool is_ok; union {{ {ok_c} ok; {err_c} err; }} data; }};"
                ));
                out.line(&format!(
                    "static inline BmResult_{k} __bm_ok_{k}({ok_c} _v) {{ BmResult_{k} _r = {{0}}; _r.is_ok = true; _r.data.ok = _v; return _r; }}"
                ));
                out.line(&format!(
                    "static inline BmResult_{k} __bm_err_{k}({err_c} _e) {{ BmResult_{k} _r = {{0}}; _r.is_ok = false; _r.data.err = _e; return _r; }}"
                ));
                emitted.insert(id);
                progressed = true;
            }

            for (key, elems) in &self.bir.tuples {
                let k = mangle_type_key(key);
                let id = format!("T:{k}");
                if emitted.contains(&id) || !elems.iter().all(|e| self.wrapper_ready(e, &emitted)) {
                    continue;
                }
                out.line(&format!("struct BmTuple_{k} {{"));
                out.push_indent();
                for (i, e) in elems.iter().enumerate() {
                    out.line(&format!("{} f{i};", self.c_type(e)));
                }
                out.pop_indent();
                out.line("};");
                emitted.insert(id);
                progressed = true;
            }

            if !progressed {
                break;
            }
        }
        out.blank();
    }

    fn wrapper_ready(&self, ty: &CheckedType, emitted: &HashSet<String>) -> bool {
        let p = ty.peel_alias();
        let k = mangle_type_key(&p.mangled_name());
        match p {
            CheckedType::Option(_) => emitted.contains(&format!("O:{k}")),
            CheckedType::Result(_, _) => emitted.contains(&format!("R:{k}")),
            CheckedType::Decision(_) => emitted.contains(&format!("D:{k}")),
            CheckedType::Untrusted(_) => emitted.contains(&format!("U:{k}")),
            CheckedType::Secret(_) => emitted.contains(&format!("S:{k}")),
            CheckedType::Tuple(elems) => elems.is_empty() || emitted.contains(&format!("T:{k}")),
            _ => true,
        }
    }

    pub(crate) fn emit_reflection_tables(&mut self, out: &mut CodeWriter) {
        // Primitive BmTypeInfo entries (constant-expression BmStr initializers!)
        for (prim, kind) in [
            ("Bool", "BM_TYPE_PRIMITIVE"),
            ("Int", "BM_TYPE_PRIMITIVE"),
            ("Float", "BM_TYPE_PRIMITIVE"),
            ("Decimal", "BM_TYPE_PRIMITIVE"),
            ("Str", "BM_TYPE_PRIMITIVE"),
            ("Json", "BM_TYPE_PRIMITIVE"),
        ] {
            let schema = self
                .bir
                .json_schemas
                .get(prim)
                .map(|s| s.as_str())
                .unwrap_or("{}");
            out.line(&format!(
                "static const BmTypeInfo __bm_type_{prim} = {{ {}, {kind}, NULL, 0ULL, NULL, 0ULL, 0, 0.0, 0.0, {} }};",
                c_bm_str_const(prim),
                c_bm_str_const(schema)
            ));
            self.emitted_types_info.insert(prim.to_string());
        }

        // Score<MIN, MAX> BmTypeInfo entries
        for (key, (min, max)) in &self.bir.scores {
            let k = mangle_type_key(key);
            let schema = self
                .bir
                .json_schemas
                .get(&k)
                .or_else(|| self.bir.json_schemas.get(key))
                .map(|s| s.as_str())
                .unwrap_or("{}");
            let display = format!("Score<{min}, {max}>");
            out.line(&format!(
                "static const BmTypeInfo __bm_type_{k} = {{ {}, BM_TYPE_SCORE, NULL, 0ULL, NULL, 0ULL, 1, {:.1}, {:.1}, {} }};",
                c_bm_str_const(&display),
                *min as f64,
                *max as f64,
                c_bm_str_const(schema)
            ));
            self.emitted_types_info.insert(k);
        }

        // Struct reflection tables
        let struct_order = self.bir.struct_order.clone();
        for sname in &struct_order {
            let Some(st) = self.bir.structs.get(sname).cloned() else {
                continue;
            };
            let cname = mangle_type_key(sname);
            let fields_ptr = if st.fields.is_empty() {
                "NULL".to_string()
            } else {
                out.line(&format!(
                    "static const BmFieldInfo __bm_fields_{cname}[] = {{"
                ));
                out.push_indent();
                for f in &st.fields {
                    let doc = f.desc.as_deref().unwrap_or("");
                    let (has_range, rmin, rmax) = match f.ty.peel_alias() {
                        CheckedType::Score { min, max } => (1, *min as f64, *max as f64),
                        _ => (0, 0.0, 0.0),
                    };
                    let fname = mangle_ident(&f.name);
                    out.line(&format!(
                        "{{ {}, {}, {}, {has_range}, {rmin:.1}, {rmax:.1}, (uint64_t)offsetof({cname}, {fname}) }},",
                        c_bm_str_const(&f.name),
                        c_bm_str_const(&f.ty.display_name()),
                        c_bm_str_const(doc),
                    ));
                }
                out.pop_indent();
                out.line("};");
                format!("__bm_fields_{cname}")
            };
            let schema = self
                .bir
                .json_schemas
                .get(&cname)
                .map(|s| s.as_str())
                .unwrap_or("{}");
            out.line(&format!(
                "static const BmTypeInfo __bm_type_{cname} = {{ {}, BM_TYPE_STRUCT, {fields_ptr}, {}ULL, NULL, 0ULL, 0, 0.0, 0.0, {} }};",
                c_bm_str_const(&st.base_name),
                st.fields.len(),
                c_bm_str_const(schema)
            ));
            self.emitted_types_info.insert(cname);
        }

        // Enum reflection tables
        let enum_order = self.bir.enum_order.clone();
        for ename in &enum_order {
            let Some(en) = self.bir.enums.get(ename).cloned() else {
                continue;
            };
            let cname = mangle_type_key(ename);
            for (vi, v) in en.variants.iter().enumerate() {
                if !v.fields.is_empty() {
                    out.line(&format!(
                        "static const BmStr __bm_vpayloads_{cname}_{vi}[] = {{"
                    ));
                    out.push_indent();
                    for f in &v.fields {
                        out.line(&format!("{},", c_bm_str_const(&f.ty.display_name())));
                    }
                    out.pop_indent();
                    out.line("};");
                }
            }
            let vars_ptr = if en.variants.is_empty() {
                "NULL".to_string()
            } else {
                out.line(&format!(
                    "static const BmVariantInfo __bm_variants_{cname}[] = {{"
                ));
                out.push_indent();
                for (vi, v) in en.variants.iter().enumerate() {
                    let doc = v.desc.as_deref().unwrap_or("");
                    let payload_ptr = if v.fields.is_empty() {
                        "NULL".to_string()
                    } else {
                        format!("__bm_vpayloads_{cname}_{vi}")
                    };
                    out.line(&format!(
                        "{{ {}, {}, {vi}U, {}U, {payload_ptr} }},",
                        c_bm_str_const(&v.name),
                        c_bm_str_const(doc),
                        v.fields.len()
                    ));
                }
                out.pop_indent();
                out.line("};");
                format!("__bm_variants_{cname}")
            };
            let schema = self
                .bir
                .json_schemas
                .get(&cname)
                .map(|s| s.as_str())
                .unwrap_or("{}");
            out.line(&format!(
                "static const BmTypeInfo __bm_type_{cname} = {{ {}, BM_TYPE_ENUM, NULL, 0ULL, {vars_ptr}, {}ULL, 0, 0.0, 0.0, {} }};",
                c_bm_str_const(&en.base_name),
                en.variants.len(),
                c_bm_str_const(schema)
            ));
            self.emitted_types_info.insert(cname);
        }
        out.blank();
    }

    pub(crate) fn emit_liveness_globals(&self, out: &mut CodeWriter) {
        let count = self.bir.cov_sites.len();
        let arr_len = count.max(1);
        out.line(&format!("static _Atomic uint64_t __bm_cov_counters[{arr_len}];"));
        out.line(&format!("static const BmCovSite __bm_cov_sites[{arr_len}] = {{"));
        out.push_indent();
        if count == 0 {
            out.line("{ 0ULL, \"fn:__empty\", \"\", 0 },");
        } else {
            for site in &self.bir.cov_sites {
                let label = if site.label.is_empty() {
                    if site.kind == "branch" {
                        format!("branch:{}::{}#{}", site.module, site.fn_name, site.id)
                    } else {
                        format!("fn:{}::{}", site.module, site.fn_name)
                    }
                } else {
                    site.label.clone()
                };
                out.line(&format!(
                    "{{ {}ULL, {}, {}, {} }},",
                    site.id,
                    c_string_literal(&label),
                    c_string_literal(&site.file),
                    site.line as i32
                ));
            }
        }
        out.pop_indent();
        out.line("};");
        out.blank();
    }

    pub(crate) fn emit_fn_prototypes(&self, out: &mut CodeWriter) {
        // Extern "C" functions
        for f in self.bir.functions.values() {
            if !f.is_extern {
                continue;
            }
            let c_ret = if matches!(f.ret_type.peel_alias(), CheckedType::Unit | CheckedType::Never) {
                "void".to_string()
            } else {
                self.c_type(&f.ret_type)
            };
            let params = if f.params.is_empty() {
                "void".to_string()
            } else {
                f.params
                    .iter()
                    .map(|p| self.c_type(&p.ty))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            out.line(&format!("extern {c_ret} {}({params});", f.base_name));
        }

        // Bitmunk functions
        for (key, f) in &self.bir.functions {
            if f.is_extern {
                continue;
            }
            if !f.type_params.is_empty() && f.type_args.is_empty() {
                continue;
            }
            let c_sym = self
                .fn_symbols
                .get(key)
                .cloned()
                .unwrap_or_else(|| format!("__bm_fn_{}", mangle_ident(&f.base_name)));
            let c_ret = self.c_type(&f.ret_type);
            let params = if f.params.is_empty() {
                "void".to_string()
            } else {
                f.params
                    .iter()
                    .map(|p| format!("{} _p_{}", self.c_type(&p.ty), mangle_ident(&p.name)))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            out.line(&format!("static {c_ret} {c_sym}({params});"));
        }
        out.blank();
    }

    pub(crate) fn emit_validators(&mut self, out: &mut CodeWriter) {
        // Score<MIN, MAX> validators
        for (key, (min, max)) in self.bir.scores.clone() {
            let k = mangle_type_key(&key);
            out.line(&format!(
                "static inline bool __bm_validate_{k}(const int64_t* _self, BmStr* _err) {{"
            ));
            out.push_indent();
            out.line(&format!("if (*_self < {min}LL || *_self > {max}LL) {{"));
            out.push_indent();
            out.line(&format!(
                "if (_err) *_err = {};",
                c_bm_str_expr(&format!("Score value out of range [{min}, {max}]"))
            ));
            out.line("return false;");
            out.pop_indent();
            out.line("}");
            out.line("return true;");
            out.pop_indent();
            out.line("}");
        }

        // Type alias validators
        for (aname, al) in self.bir.type_aliases.clone() {
            let k = mangle_type_key(&aname);
            let cty = self.c_type(&al.target);
            out.line(&format!(
                "static bool __bm_validate_{k}(const {cty}* _self, BmStr* _err) {{"
            ));
            out.push_indent();
            if let Some(ref wc) = al.where_clause {
                self.push_scope();
                self.current_struct_where_self = Some(("(*_self)".to_string(), al.target.clone()));
                let cond = self.emit_expr(out, wc);
                self.current_struct_where_self = None;
                self.pop_scope();
                out.line(&format!("if (!({})) {{", cond.code));
                out.push_indent();
                out.line(&format!(
                    "if (_err) *_err = {};",
                    c_bm_str_expr(&format!("where clause failed for type {aname}"))
                ));
                out.line("return false;");
                out.pop_indent();
                out.line("}");
            } else {
                out.line("(void)_self; (void)_err;");
            }
            out.line("return true;");
            out.pop_indent();
            out.line("}");
        }

        // Struct validators
        for sname in self.bir.struct_order.clone() {
            let Some(st) = self.bir.structs.get(&sname).cloned() else {
                continue;
            };
            let cname = mangle_type_key(&sname);
            out.line(&format!(
                "static bool __bm_validate_{cname}(const {cname}* _self, BmStr* _err) {{"
            ));
            out.push_indent();
            // Validate Score fields first
            for f in &st.fields {
                if let CheckedType::Score { min, max } = f.ty.peel_alias() {
                    let sk = mangle_type_key(&CheckedType::Score { min: *min, max: *max }.mangled_name());
                    let fname = mangle_ident(&f.name);
                    out.line(&format!(
                        "if (!__bm_validate_{sk}(&_self->{fname}, _err)) return false;"
                    ));
                }
            }
            if let Some(ref wc) = st.where_clause {
                self.push_scope();
                self.current_struct_where_self = Some((
                    "(*_self)".to_string(),
                    CheckedType::Struct {
                        name: sname.clone(),
                        args: st.type_args.clone(),
                    },
                ));
                let cond = self.emit_expr(out, wc);
                self.current_struct_where_self = None;
                self.pop_scope();
                out.line(&format!("if (!({})) {{", cond.code));
                out.push_indent();
                out.line(&format!(
                    "if (_err) *_err = {};",
                    c_bm_str_expr(&format!("where clause failed for struct {}", st.base_name))
                ));
                out.line("return false;");
                out.pop_indent();
                out.line("}");
            } else {
                out.line("(void)_self; (void)_err;");
            }
            out.line("return true;");
            out.pop_indent();
            out.line("}");
        }

        // Enum validators
        for ename in self.bir.enum_order.clone() {
            let Some(en) = self.bir.enums.get(&ename).cloned() else {
                continue;
            };
            let cname = mangle_type_key(&ename);
            out.line(&format!(
                "static bool __bm_validate_{cname}(const {cname}* _self, BmStr* _err) {{"
            ));
            out.push_indent();
            if let Some(ref wc) = en.where_clause {
                self.push_scope();
                self.current_struct_where_self = Some((
                    "(*_self)".to_string(),
                    CheckedType::Enum {
                        name: ename.clone(),
                        args: en.type_args.clone(),
                    },
                ));
                let cond = self.emit_expr(out, wc);
                self.current_struct_where_self = None;
                self.pop_scope();
                out.line(&format!("if (!({})) {{", cond.code));
                out.push_indent();
                out.line(&format!(
                    "if (_err) *_err = {};",
                    c_bm_str_expr(&format!("where clause failed for enum {}", en.base_name))
                ));
                out.line("return false;");
                out.pop_indent();
                out.line("}");
            } else {
                out.line("(void)_self; (void)_err;");
            }
            out.line("return true;");
            out.pop_indent();
            out.line("}");
        }
        out.blank();
    }

    pub(crate) fn emit_json_codecs(&self, out: &mut CodeWriter) {
        // Forward decls for recursive struct/enum JSON codecs
        for sname in &self.bir.struct_order {
            let cname = mangle_type_key(sname);
            out.line(&format!(
                "static BmJson* __bm_to_json_{cname}(const {cname}* _v);"
            ));
            out.line(&format!(
                "static bool __bm_from_json_{cname}(const BmJson* _j, {cname}* _out, BmStr* _err);"
            ));
        }
        for ename in &self.bir.enum_order {
            let cname = mangle_type_key(ename);
            out.line(&format!(
                "static BmJson* __bm_to_json_{cname}(const {cname}* _v);"
            ));
            out.line(&format!(
                "static bool __bm_from_json_{cname}(const BmJson* _j, {cname}* _out, BmStr* _err);"
            ));
        }
        out.blank();

        // Struct JSON codecs + decode_validated
        for sname in &self.bir.struct_order {
            let Some(st) = self.bir.structs.get(sname) else {
                continue;
            };
            let cname = mangle_type_key(sname);

            // to_json
            out.line(&format!(
                "static BmJson* __bm_to_json_{cname}(const {cname}* _v) {{"
            ));
            out.push_indent();
            out.line("BmJson* _obj = bm_json_obj_new();");
            for f in &st.fields {
                let fname = mangle_ident(&f.name);
                let key_expr = c_bm_str_expr(&f.name);
                self.emit_json_set_field(out, "_obj", &key_expr, &format!("_v->{fname}"), &f.ty);
            }
            out.line("return _obj;");
            out.pop_indent();
            out.line("}");

            // from_json
            out.line(&format!(
                "static bool __bm_from_json_{cname}(const BmJson* _j, {cname}* _out, BmStr* _err) {{"
            ));
            out.push_indent();
            out.line("if (!_j || bm_json_kind(_j) != BM_JSON_OBJECT) {");
            out.push_indent();
            out.line(&format!(
                "if (_err) *_err = {};",
                c_bm_str_expr(&format!("expected JSON object for {}", st.base_name))
            ));
            out.line("return false;");
            out.pop_indent();
            out.line("}");
            out.line(&format!("memset(_out, 0, sizeof({cname}));"));
            for f in &st.fields {
                let fname = mangle_ident(&f.name);
                let key_expr = c_bm_str_expr(&f.name);
                let ftmp = format!("_jf_{fname}");
                out.line(&format!(
                    "const BmJson* {ftmp} = bm_json_get_field(_j, {key_expr});"
                ));
                self.emit_json_decode_value(
                    out,
                    &ftmp,
                    &format!("_out->{fname}"),
                    &f.ty,
                    &format!("{}.{}", st.base_name, f.name),
                );
            }
            out.line(&format!(
                "return __bm_validate_{cname}(_out, _err);"
            ));
            out.pop_indent();
            out.line("}");

            // decode_validated helper if Result<T, Str> is registered
            let res_key = mangle_type_key(
                &CheckedType::Result(
                    Box::new(CheckedType::Struct {
                        name: sname.clone(),
                        args: st.type_args.clone(),
                    }),
                    Box::new(CheckedType::Str),
                )
                .mangled_name(),
            );
            if self.bir.results.contains_key(&res_key)
                || self
                    .bir
                    .results
                    .contains_key(&mangle_type_key(&format!("Result__{cname}_Str")))
            {
                let rk = if self.bir.results.contains_key(&res_key) {
                    res_key
                } else {
                    mangle_type_key(&format!("Result__{cname}_Str"))
                };
                out.line(&format!(
                    "static inline BmResult_{rk} __bm_decode_validated_{cname}(BmStr _raw) {{"
                ));
                out.push_indent();
                out.line("BmStr _err = {0};");
                out.line("BmJson* _j = bm_json_parse(_raw, &_err);");
                out.line(&format!("if (!_j) return __bm_err_{rk}(_err);"));
                out.line(&format!("{cname} _val = {{0}};"));
                out.line(&format!(
                    "bool _ok = __bm_from_json_{cname}(_j, &_val, &_err);"
                ));
                out.line("bm_json_free(_j);");
                out.line(&format!("if (!_ok) return __bm_err_{rk}(_err);"));
                out.line(&format!("return __bm_ok_{rk}(_val);"));
                out.pop_indent();
                out.line("}");
            }
            out.blank();
        }

        // Enum JSON codecs + decode_validated
        for ename in &self.bir.enum_order {
            let Some(en) = self.bir.enums.get(ename) else {
                continue;
            };
            let cname = mangle_type_key(ename);
            let all_unit = en.variants.iter().all(|v| v.fields.is_empty());

            // to_json
            out.line(&format!(
                "static BmJson* __bm_to_json_{cname}(const {cname}* _v) {{"
            ));
            out.push_indent();
            out.line("BmJson* _obj = bm_json_obj_new();");
            out.line("switch (_v->tag) {");
            out.push_indent();
            for v in &en.variants {
                let vname = mangle_ident(&v.name);
                out.line(&format!("case {cname}_TAG_{vname}:"));
                out.push_indent();
                out.line(&format!(
                    "bm_json_obj_set_str(_obj, {}, {});",
                    c_bm_str_expr("tag"),
                    c_bm_str_expr(&v.name)
                ));
                if v.is_struct {
                    for f in &v.fields {
                        let fname = mangle_ident(&f.name);
                        let access = if f.is_boxed {
                            format!("(*_v->data.{vname}.{fname})")
                        } else {
                            format!("_v->data.{vname}.{fname}")
                        };
                        self.emit_json_set_field(
                            out,
                            "_obj",
                            &c_bm_str_expr(&f.name),
                            &access,
                            &f.ty,
                        );
                    }
                } else if v.fields.len() == 1 {
                    let f = &v.fields[0];
                    let access = if f.is_boxed {
                        format!("(*_v->data.{vname}.f0)")
                    } else {
                        format!("_v->data.{vname}.f0")
                    };
                    self.emit_json_set_field(out, "_obj", &c_bm_str_expr("value"), &access, &f.ty);
                }
                out.line("break;");
                out.pop_indent();
            }
            out.line("default: break;");
            out.pop_indent();
            out.line("}");
            out.line("return _obj;");
            out.pop_indent();
            out.line("}");

            // from_json
            out.line(&format!(
                "static bool __bm_from_json_{cname}(const BmJson* _j, {cname}* _out, BmStr* _err) {{"
            ));
            out.push_indent();
            out.line("if (!_j) {");
            out.push_indent();
            out.line(&format!(
                "if (_err) *_err = {};",
                c_bm_str_expr(&format!("null JSON for enum {}", en.base_name))
            ));
            out.line("return false;");
            out.pop_indent();
            out.line("}");
            out.line(&format!("memset(_out, 0, sizeof({cname}));"));
            if all_unit {
                out.line("BmStr _tag = {0};");
                out.line("if (bm_json_kind(_j) == BM_JSON_STRING) {");
                out.push_indent();
                out.line("if (!bm_json_as_str(_j, &_tag)) return false;");
                out.pop_indent();
                out.line("} else if (bm_json_kind(_j) == BM_JSON_OBJECT) {");
                out.push_indent();
                out.line(&format!(
                    "const BmJson* _tj = bm_json_get_field(_j, {});",
                    c_bm_str_expr("tag")
                ));
                out.line("if (!_tj || !bm_json_as_str(_tj, &_tag)) {");
                out.push_indent();
                out.line(&format!(
                    "if (_err) *_err = {};",
                    c_bm_str_expr(&format!("missing tag field for enum {}", en.base_name))
                ));
                out.line("return false;");
                out.pop_indent();
                out.line("}");
                out.pop_indent();
                out.line("} else {");
                out.push_indent();
                out.line(&format!(
                    "if (_err) *_err = {};",
                    c_bm_str_expr(&format!("expected string or object for enum {}", en.base_name))
                ));
                out.line("return false;");
                out.pop_indent();
                out.line("}");
                for (vi, v) in en.variants.iter().enumerate() {
                    let vname = mangle_ident(&v.name);
                    let kw = if vi == 0 { "if" } else { "else if" };
                    out.line(&format!(
                        "{kw} (bm_str_eq(_tag, {})) {{ _out->tag = {cname}_TAG_{vname}; return __bm_validate_{cname}(_out, _err); }}",
                        c_bm_str_expr(&v.name)
                    ));
                }
                out.line("bm_str_release(_tag);");
                out.line(&format!(
                    "if (_err) *_err = {};",
                    c_bm_str_expr(&format!("unknown variant for enum {}", en.base_name))
                ));
                out.line("return false;");
            } else {
                out.line("BmStr _tag = {0};");
                out.line("if (bm_json_kind(_j) == BM_JSON_STRING) {");
                out.push_indent();
                out.line("if (!bm_json_as_str(_j, &_tag)) return false;");
                out.pop_indent();
                out.line("} else if (bm_json_kind(_j) == BM_JSON_OBJECT) {");
                out.push_indent();
                out.line(&format!(
                    "const BmJson* _tj = bm_json_get_field(_j, {});",
                    c_bm_str_expr("tag")
                ));
                out.line("if (!_tj || !bm_json_as_str(_tj, &_tag)) {");
                out.push_indent();
                out.line(&format!(
                    "if (_err) *_err = {};",
                    c_bm_str_expr(&format!("missing tag for enum {}", en.base_name))
                ));
                out.line("return false;");
                out.pop_indent();
                out.line("}");
                out.pop_indent();
                out.line("} else {");
                out.push_indent();
                out.line(&format!(
                    "if (_err) *_err = {};",
                    c_bm_str_expr(&format!("expected JSON object/string for enum {}", en.base_name))
                ));
                out.line("return false;");
                out.pop_indent();
                out.line("}");
                for (vi, v) in en.variants.iter().enumerate() {
                    let vname = mangle_ident(&v.name);
                    let kw = if vi == 0 { "if" } else { "else if" };
                    out.line(&format!(
                        "{kw} (bm_str_eq(_tag, {})) {{",
                        c_bm_str_expr(&v.name)
                    ));
                    out.push_indent();
                    out.line(&format!("_out->tag = {cname}_TAG_{vname};"));
                    if v.is_struct {
                        for f in &v.fields {
                            let fname = mangle_ident(&f.name);
                            let ftmp = format!("_jv_{fname}");
                            out.line(&format!(
                                "const BmJson* {ftmp} = bm_json_get_field(_j, {});",
                                c_bm_str_expr(&f.name)
                            ));
                            if f.is_boxed {
                                let fty = self.c_type(&f.ty);
                                let drop_fn = self.drop_fn_for_type(&f.ty);
                                out.line(&format!(
                                    "{fty}* _bx_{fname} = ({fty}*)bm_arc_alloc(sizeof({fty}), {drop_fn});"
                                ));
                                self.emit_json_decode_value(
                                    out,
                                    &ftmp,
                                    &format!("(*_bx_{fname})"),
                                    &f.ty,
                                    &format!("{}::{}::{}", en.base_name, v.name, f.name),
                                );
                                out.line(&format!("_out->data.{vname}.{fname} = _bx_{fname};"));
                            } else {
                                self.emit_json_decode_value(
                                    out,
                                    &ftmp,
                                    &format!("_out->data.{vname}.{fname}"),
                                    &f.ty,
                                    &format!("{}::{}::{}", en.base_name, v.name, f.name),
                                );
                            }
                        }
                    } else if v.fields.len() == 1 {
                        let f = &v.fields[0];
                        out.line(&format!(
                            "const BmJson* _jv0 = bm_json_get_field(_j, {});",
                            c_bm_str_expr("value")
                        ));
                        if f.is_boxed {
                            let fty = self.c_type(&f.ty);
                            let drop_fn = self.drop_fn_for_type(&f.ty);
                            out.line(&format!(
                                "{fty}* _bx0 = ({fty}*)bm_arc_alloc(sizeof({fty}), {drop_fn});"
                            ));
                            self.emit_json_decode_value(
                                out,
                                "_jv0",
                                "(*_bx0)",
                                &f.ty,
                                &format!("{}::{}", en.base_name, v.name),
                            );
                            out.line(&format!("_out->data.{vname}.f0 = _bx0;"));
                        } else {
                            self.emit_json_decode_value(
                                out,
                                "_jv0",
                                &format!("_out->data.{vname}.f0"),
                                &f.ty,
                                &format!("{}::{}", en.base_name, v.name),
                            );
                        }
                    }
                    out.line(&format!("return __bm_validate_{cname}(_out, _err);"));
                    out.pop_indent();
                    out.line("}");
                }
                out.line(&format!(
                    "if (_err) *_err = {};",
                    c_bm_str_expr(&format!("unknown variant for enum {}", en.base_name))
                ));
                out.line("return false;");
            }
            out.pop_indent();
            out.line("}");

            let res_key = mangle_type_key(
                &CheckedType::Result(
                    Box::new(CheckedType::Enum {
                        name: ename.clone(),
                        args: en.type_args.clone(),
                    }),
                    Box::new(CheckedType::Str),
                )
                .mangled_name(),
            );
            if self.bir.results.contains_key(&res_key) {
                out.line(&format!(
                    "static inline BmResult_{res_key} __bm_decode_validated_{cname}(BmStr _raw) {{"
                ));
                out.push_indent();
                out.line("BmStr _err = {0};");
                out.line("BmJson* _j = bm_json_parse(_raw, &_err);");
                out.line(&format!("if (!_j) return __bm_err_{res_key}(_err);"));
                out.line(&format!("{cname} _val = {{0}};"));
                out.line(&format!(
                    "bool _ok = __bm_from_json_{cname}(_j, &_val, &_err);"
                ));
                out.line("bm_json_free(_j);");
                out.line(&format!("if (!_ok) return __bm_err_{res_key}(_err);"));
                out.line(&format!("return __bm_ok_{res_key}(_val);"));
                out.pop_indent();
                out.line("}");
            }
            out.blank();
        }
    }

    fn emit_json_set_field(
        &self,
        out: &mut CodeWriter,
        obj_expr: &str,
        key_expr: &str,
        val_expr: &str,
        ty: &CheckedType,
    ) {
        match ty.peel_alias() {
            CheckedType::Int | CheckedType::Score { .. } | CheckedType::Byte => {
                out.line(&format!(
                    "bm_json_obj_set_i64({obj_expr}, {key_expr}, (int64_t)({val_expr}));"
                ));
            }
            CheckedType::Float => {
                out.line(&format!(
                    "bm_json_obj_set_f64({obj_expr}, {key_expr}, {val_expr});"
                ));
            }
            CheckedType::Bool => {
                out.line(&format!(
                    "bm_json_obj_set_bool({obj_expr}, {key_expr}, {val_expr});"
                ));
            }
            CheckedType::Str => {
                out.line(&format!(
                    "bm_json_obj_set_str({obj_expr}, {key_expr}, {val_expr});"
                ));
            }
            CheckedType::Decimal => {
                out.line(&format!(
                    "bm_json_obj_set_str({obj_expr}, {key_expr}, bm_dec_to_str({val_expr}));"
                ));
            }
            CheckedType::Uuid => {
                out.line(&format!(
                    "bm_json_obj_set_str({obj_expr}, {key_expr}, bm_uuid_to_str({val_expr}));"
                ));
            }
            CheckedType::Duration => {
                out.line(&format!(
                    "bm_json_obj_set_i64({obj_expr}, {key_expr}, ({val_expr}).nanos);"
                ));
            }
            CheckedType::Instant => {
                out.line(&format!(
                    "bm_json_obj_set_i64({obj_expr}, {key_expr}, ({val_expr}).epoch_nanos);"
                ));
            }
            CheckedType::Option(inner) => {
                out.line(&format!("if (({val_expr}).is_some) {{"));
                out.push_indent();
                self.emit_json_set_field(
                    out,
                    obj_expr,
                    key_expr,
                    &format!("({val_expr}).value"),
                    inner,
                );
                out.pop_indent();
                out.line(&format!(
                    "}} else {{ bm_json_obj_set_null({obj_expr}, {key_expr}); }}"
                ));
            }
            CheckedType::Struct { name, .. } | CheckedType::Enum { name, .. } => {
                let cname = self.resolve_named_c_type(name);
                out.line(&format!(
                    "bm_json_obj_set_json({obj_expr}, {key_expr}, __bm_to_json_{cname}(&({val_expr})));"
                ));
            }
            _ => {
                out.line(&format!("bm_json_obj_set_null({obj_expr}, {key_expr});"));
            }
        }
    }

    fn emit_json_decode_value(
        &self,
        out: &mut CodeWriter,
        json_var: &str,
        dst_expr: &str,
        ty: &CheckedType,
        field_label: &str,
    ) {
        match ty.peel_alias() {
            CheckedType::Int | CheckedType::Byte => {
                out.line(&format!(
                    "if (!{json_var} || !bm_json_as_i64({json_var}, (int64_t*)&({dst_expr}))) {{ if (_err) *_err = {}; return false; }}",
                    c_bm_str_expr(&format!("expected integer for {field_label}"))
                ));
            }
            CheckedType::Score { min, max } => {
                let sk = mangle_type_key(&CheckedType::Score { min: *min, max: *max }.mangled_name());
                out.line(&format!(
                    "if (!{json_var} || !bm_json_as_i64({json_var}, &({dst_expr}))) {{ if (_err) *_err = {}; return false; }}",
                    c_bm_str_expr(&format!("expected score integer for {field_label}"))
                ));
                out.line(&format!(
                    "if (!__bm_validate_{sk}(&({dst_expr}), _err)) return false;"
                ));
            }
            CheckedType::Float => {
                out.line(&format!(
                    "if (!{json_var} || !bm_json_as_f64({json_var}, &({dst_expr}))) {{ if (_err) *_err = {}; return false; }}",
                    c_bm_str_expr(&format!("expected number for {field_label}"))
                ));
            }
            CheckedType::Bool => {
                out.line(&format!(
                    "if (!{json_var} || !bm_json_as_bool({json_var}, &({dst_expr}))) {{ if (_err) *_err = {}; return false; }}",
                    c_bm_str_expr(&format!("expected bool for {field_label}"))
                ));
            }
            CheckedType::Str => {
                out.line(&format!(
                    "if (!{json_var} || !bm_json_as_str({json_var}, &({dst_expr}))) {{ if (_err) *_err = {}; return false; }}",
                    c_bm_str_expr(&format!("expected string for {field_label}"))
                ));
            }
            CheckedType::Decimal => {
                out.line(&format!(
                    "if (!{json_var} || !bm_json_as_decimal({json_var}, &({dst_expr}))) {{ if (_err) *_err = {}; return false; }}",
                    c_bm_str_expr(&format!("expected decimal for {field_label}"))
                ));
            }
            CheckedType::Uuid => {
                out.line(&format!("{{ BmStr _us = {{0}}; if (!{json_var} || !bm_json_as_str({json_var}, &_us) || !bm_uuid_parse(_us, &({dst_expr}))) {{ bm_str_release(_us); if (_err) *_err = {}; return false; }} bm_str_release(_us); }}", c_bm_str_expr(&format!("expected UUID string for {field_label}"))));
            }
            CheckedType::Option(inner) => {
                out.line(&format!(
                    "if (!{json_var} || bm_json_kind({json_var}) == BM_JSON_NULL) {{ ({dst_expr}).is_some = false; }} else {{ ({dst_expr}).is_some = true;"
                ));
                out.push_indent();
                self.emit_json_decode_value(
                    out,
                    json_var,
                    &format!("({dst_expr}).value"),
                    inner,
                    field_label,
                );
                out.pop_indent();
                out.line("}");
            }
            CheckedType::Struct { name, .. } | CheckedType::Enum { name, .. } => {
                let cname = self.resolve_named_c_type(name);
                out.line(&format!(
                    "if (!__bm_from_json_{cname}({json_var}, &({dst_expr}), _err)) return false;"
                ));
            }
            CheckedType::Untrusted(inner) => {
                self.emit_json_decode_value(
                    out,
                    json_var,
                    &format!("({dst_expr}).inner"),
                    inner,
                    field_label,
                );
            }
            _ => {
                out.line(&format!("(void){json_var};"));
            }
        }
    }

    #[allow(dead_code)]
    pub(crate) fn dummy_keep_expr_import(_: Option<&Expr>) {}
}
