use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use crate::ast::*;
use crate::load::{resolve_ty, Program};

pub fn emit_c(prog: &Program) -> Result<String, String> {
    if !prog.fn_idx.contains_key("main") {
        return Err("bootstrap program is missing `main` function".into());
    }
    let mut em = Emitter::new(prog);
    em.collect_wrappers();
    Ok(em.emit_all())
}

#[derive(Debug, Clone)]
struct CVal {
    code: String,
    ty: Ty,
}

struct Emitter<'a> {
    prog: &'a Program,
    struct_names: HashSet<String>,
    enum_names: HashSet<String>,
    options: Vec<(String, Ty)>,
    option_keys: HashSet<String>,
    results: Vec<(String, Ty, Ty)>,
    result_keys: HashSet<String>,
    scopes: Vec<HashMap<String, (String, Ty)>>,
    tmp_id: u64,
    cur_ret: Ty,
    yield_stack: Vec<(String, String, Option<Ty>, Option<Ty>)>,
}

impl<'a> Emitter<'a> {
    fn new(prog: &'a Program) -> Self {
        let struct_names = prog.struct_idx.keys().cloned().collect();
        let enum_names = prog.enum_idx.keys().cloned().collect();
        Self {
            prog,
            struct_names,
            enum_names,
            options: Vec::new(),
            option_keys: HashSet::new(),
            results: Vec::new(),
            result_keys: HashSet::new(),
            scopes: Vec::new(),
            tmp_id: 0,
            cur_ret: Ty::Unit,
            yield_stack: Vec::new(),
        }
    }

    fn fresh(&mut self, pfx: &str) -> String {
        self.tmp_id += 1;
        format!("__bm_{pfx}_{}", self.tmp_id)
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn bind_var(&mut self, name: &str, ty: Ty) -> String {
        let cname = self.fresh(&format!("v_{}", mangle_ident(name)));
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name.to_string(), (cname.clone(), ty));
        }
        cname
    }

    fn lookup_var(&self, name: &str) -> Option<(String, Ty)> {
        for s in self.scopes.iter().rev() {
            if let Some(v) = s.get(name) {
                return Some(v.clone());
            }
        }
        None
    }

    fn c_ty(&self, ty: &Ty) -> String {
        match ty {
            Ty::Int => "int64_t".into(),
            Ty::Bool => "bool".into(),
            Ty::Str => "BmStr".into(),
            Ty::StrBuf => "BmStrBuf*".into(),
            Ty::Unit | Ty::Never => "BmUnit".into(),
            Ty::List(_) => "BmList*".into(),
            Ty::Option(_) => format!("BmOption_{}", ty.mangled_key()),
            Ty::Result(_, _) => format!("BmResult_{}", ty.mangled_key()),
            Ty::Struct(n) | Ty::Enum(n) => mangle_ident(n),
        }
    }

    fn zero_val(&self, ty: &Ty) -> String {
        match ty {
            Ty::Int => "0".into(),
            Ty::Bool => "false".into(),
            Ty::Unit | Ty::Never => "BM_UNIT".into(),
            Ty::StrBuf | Ty::List(_) => "NULL".into(),
            _ => format!("(({}){{0}})", self.c_ty(ty)),
        }
    }

    fn reg_ty(&mut self, ty: &Ty) {
        match ty {
            Ty::List(inner) => self.reg_ty(inner),
            Ty::Option(inner) => {
                self.reg_ty(inner);
                let k = ty.mangled_key();
                if self.option_keys.insert(k.clone()) {
                    self.options.push((k, (**inner).clone()));
                }
            }
            Ty::Result(ok, err) => {
                self.reg_ty(ok);
                self.reg_ty(err);
                let k = ty.mangled_key();
                if self.result_keys.insert(k.clone()) {
                    self.results.push((k, (**ok).clone(), (**err).clone()));
                }
            }
            _ => {}
        }
    }

    fn collect_wrappers(&mut self) {
        // Stdlib return wrappers used by src/*.bm
        self.reg_ty(&Ty::Option(Box::new(Ty::Str)));
        self.reg_ty(&Ty::Result(Box::new(Ty::Str), Box::new(Ty::Str)));
        self.reg_ty(&Ty::Result(Box::new(Ty::Unit), Box::new(Ty::Str)));
        self.reg_ty(&Ty::Result(Box::new(Ty::Int), Box::new(Ty::Str)));
        self.reg_ty(&Ty::Result(
            Box::new(Ty::List(Box::new(Ty::Str))),
            Box::new(Ty::Str),
        ));

        for s in &self.prog.structs {
            for f in &s.fields {
                self.reg_ty(&f.ty);
            }
        }
        for e in &self.prog.enums {
            for v in &e.variants {
                for f in &v.fields {
                    self.reg_ty(&f.ty);
                }
            }
        }
        for f in &self.prog.fns {
            for (_, ty) in &f.params {
                self.reg_ty(ty);
            }
            self.reg_ty(&f.ret_ty);
            self.scan_block(&f.body);
        }
    }

    fn scan_block(&mut self, b: &Block) {
        for s in &b.stmts {
            match s {
                Stmt::Let {
                    ty: Some(te),
                    value,
                    ..
                } => {
                    let t = resolve_ty(te, &self.struct_names, &self.enum_names);
                    self.reg_ty(&t);
                    self.scan_expr(value);
                }
                Stmt::Let { value, .. } => self.scan_expr(value),
                Stmt::Assign { target, value } => {
                    self.scan_expr(target);
                    self.scan_expr(value);
                }
                Stmt::Return(Some(e)) => self.scan_expr(e),
                Stmt::Yield(e) => self.scan_expr(e),
                Stmt::While { cond, body } => {
                    self.scan_expr(cond);
                    self.scan_block(body);
                }
                Stmt::Expr { expr, .. } => self.scan_expr(expr),
                _ => {}
            }
        }
        if let Some(t) = &b.tail {
            self.scan_expr(t);
        }
    }

    fn scan_expr(&mut self, e: &Expr) {
        match e {
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.scan_expr(cond);
                self.scan_block(then_branch);
                if let Some(el) = else_branch {
                    self.scan_expr(el);
                }
            }
            Expr::Match { scrutinee, arms } => {
                self.scan_expr(scrutinee);
                for a in arms {
                    self.scan_expr(&a.body);
                }
            }
            Expr::Block(b) => self.scan_block(b),
            _ => {}
        }
    }

    fn emit_all(&mut self) -> String {
        let mut out = String::with_capacity(64 * 1024);
        out.push_str("/* Generated by bitmunk-stage0 (frozen minimal bootstrap seed) */\n");
        out.push_str("#include \"bitmunk_core.h\"\n#include \"bitmunk_os.h\"\n#include \"bitmunk_crypto.h\"\n");
        out.push_str("#include <stdio.h>\n#include <inttypes.h>\n\n");
        out.push_str("typedef uint8_t BmUnit;\nstatic const BmUnit BM_UNIT = 0;\n");
        out.push_str("static inline bool __bm_str_neq(BmStr a, BmStr b) { return !bm_str_eq(a, b); }\n\n");

        // Forward typedefs
        for s in &self.prog.structs {
            let cn = mangle_ident(&s.name);
            let _ = writeln!(out, "typedef struct {cn} {cn};");
        }
        for e in &self.prog.enums {
            let cn = mangle_ident(&e.name);
            let _ = writeln!(out, "typedef struct {cn} {cn};");
            let _ = write!(out, "typedef enum {cn}_Tag {{ ");
            for (i, v) in e.variants.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(out, "{cn}_TAG_{} = {i}", mangle_ident(&v.name));
            }
            let _ = writeln!(out, " }} {cn}_Tag;");
        }
        for (k, _) in &self.options {
            let _ = writeln!(out, "typedef struct BmOption_{k} BmOption_{k};");
        }
        for (k, _, _) in &self.results {
            let _ = writeln!(out, "typedef struct BmResult_{k} BmResult_{k};");
        }
        out.push('\n');

        // Emit structs and enums in value-dependency order (multi-pass fixed point)
        self.emit_structs_and_enums(&mut out);

        // Emit Option and Result wrappers
        for (k, inner) in &self.options {
            let ct = self.c_ty(inner);
            let _ = writeln!(out, "struct BmOption_{k} {{ bool is_some; {ct} value; }};");
            let _ = writeln!(
                out,
                "static inline BmOption_{k} __bm_some_{k}({ct} _v) {{ BmOption_{k} _o = {{true, _v}}; return _o; }}"
            );
            let _ = writeln!(
                out,
                "static inline BmOption_{k} __bm_none_{k}(void) {{ BmOption_{k} _o = {{0}}; return _o; }}"
            );
        }
        for (k, ok_ty, err_ty) in &self.results {
            let oc = self.c_ty(ok_ty);
            let ec = self.c_ty(err_ty);
            let _ = writeln!(
                out,
                "struct BmResult_{k} {{ bool is_ok; union {{ {oc} ok; {ec} err; }} data; }};"
            );
            let _ = writeln!(
                out,
                "static inline BmResult_{k} __bm_ok_{k}({oc} _v) {{ BmResult_{k} _r = {{0}}; _r.is_ok = true; _r.data.ok = _v; return _r; }}"
            );
            let _ = writeln!(
                out,
                "static inline BmResult_{k} __bm_err_{k}({ec} _e) {{ BmResult_{k} _r = {{0}}; _r.is_ok = false; _r.data.err = _e; return _r; }}"
            );
        }
        out.push('\n');

        // Function prototypes
        for f in &self.prog.fns {
            self.emit_fn_sig(&mut out, f);
            out.push_str(";\n");
        }
        out.push('\n');

        // Function definitions
        for f in &self.prog.fns {
            self.emit_fn_def(&mut out, f);
        }

        // C entrypoint
        let main_fn = &self.prog.fns[self.prog.fn_idx["main"]];
        out.push_str("int main(void) {\n");
        if main_fn.ret_ty == Ty::Int {
            out.push_str("    return (int)__bm_fn_main();\n");
        } else {
            out.push_str("    __bm_fn_main();\n    return 0;\n");
        }
        out.push_str("}\n");
        out
    }

    fn ty_ready(ty: &Ty, done: &HashSet<String>) -> bool {
        match ty {
            Ty::Struct(n) | Ty::Enum(n) => done.contains(n),
            Ty::Option(inner) => Self::ty_ready(inner, done),
            Ty::Result(ok, err) => Self::ty_ready(ok, done) && Self::ty_ready(err, done),
            _ => true,
        }
    }

    fn emit_structs_and_enums(&self, out: &mut String) {
        let mut done: HashSet<String> = HashSet::new();
        let total = self.prog.structs.len() + self.prog.enums.len();
        for _ in 0..=total {
            let mut progressed = false;
            for e in &self.prog.enums {
                if done.contains(&e.name) {
                    continue;
                }
                let ready = e.variants.iter().all(|v| {
                    v.fields
                        .iter()
                        .all(|f| f.is_boxed || Self::ty_ready(&f.ty, &done))
                });
                if ready {
                    self.emit_enum(out, e);
                    done.insert(e.name.clone());
                    progressed = true;
                }
            }
            for s in &self.prog.structs {
                if done.contains(&s.name) {
                    continue;
                }
                if s.fields.iter().all(|f| Self::ty_ready(&f.ty, &done)) {
                    let cn = mangle_ident(&s.name);
                    let _ = writeln!(out, "struct {cn} {{");
                    for f in &s.fields {
                        let _ = writeln!(out, "    {} {};", self.c_ty(&f.ty), mangle_ident(&f.name));
                    }
                    out.push_str("};\n\n");
                    done.insert(s.name.clone());
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }
    }

    fn emit_enum(&self, out: &mut String, en: &crate::load::EnumInfo) {
        let cn = mangle_ident(&en.name);
        let has_payload = en.variants.iter().any(|v| !v.fields.is_empty());
        let _ = writeln!(out, "struct {cn} {{\n    {cn}_Tag tag;");
        if has_payload {
            out.push_str("    union {\n");
            for v in &en.variants {
                if v.fields.is_empty() {
                    continue;
                }
                out.push_str("        struct {\n");
                for (fi, f) in v.fields.iter().enumerate() {
                    let ct = self.c_ty(&f.ty);
                    let star = if f.is_boxed { "*" } else { "" };
                    let _ = writeln!(out, "            {ct}{star} f{fi};");
                }
                let _ = writeln!(out, "        }} {};", mangle_ident(&v.name));
            }
            out.push_str("    } data;\n");
        }
        out.push_str("};\n");

        // ARC drop helper for boxed fields
        let _ = writeln!(
            out,
            "static void __bm_drop_{cn}(void* _raw) {{\n    {cn}* _v = ({cn}*)_raw;\n    if (!_v) return;"
        );
        if has_payload {
            out.push_str("    switch (_v->tag) {\n");
            for v in &en.variants {
                if !v.fields.iter().any(|f| f.is_boxed) {
                    continue;
                }
                let vn = mangle_ident(&v.name);
                let _ = writeln!(out, "    case {cn}_TAG_{vn}:");
                for (fi, f) in v.fields.iter().enumerate() {
                    if f.is_boxed {
                        let _ = writeln!(
                            out,
                            "        if (_v->data.{vn}.f{fi}) bm_arc_release(_v->data.{vn}.f{fi});"
                        );
                    }
                }
                out.push_str("        break;\n");
            }
            out.push_str("    default: break;\n    }\n");
        }
        out.push_str("}\n");

        // Variant constructors (auto-boxing recursive fields with bm_arc_alloc)
        for v in &en.variants {
            let vn = mangle_ident(&v.name);
            let _ = write!(out, "static inline {cn} __bm_mk_{cn}_{vn}(");
            if v.fields.is_empty() {
                out.push_str("void");
            } else {
                for (fi, f) in v.fields.iter().enumerate() {
                    if fi > 0 {
                        out.push_str(", ");
                    }
                    let _ = write!(out, "{} _a{fi}", self.c_ty(&f.ty));
                }
            }
            let _ = writeln!(out, ") {{\n    {cn} _o = {{0}};\n    _o.tag = {cn}_TAG_{vn};");
            for (fi, f) in v.fields.iter().enumerate() {
                if f.is_boxed {
                    let ct = self.c_ty(&f.ty);
                    let drop_fn = match &f.ty {
                        Ty::Enum(n) => format!("__bm_drop_{}", mangle_ident(n)),
                        _ => "NULL".into(),
                    };
                    let _ = writeln!(
                        out,
                        "    {ct}* _b{fi} = ({ct}*)bm_arc_alloc(sizeof({ct}), {drop_fn});\n    *_b{fi} = _a{fi};\n    _o.data.{vn}.f{fi} = _b{fi};"
                    );
                } else {
                    let _ = writeln!(out, "    _o.data.{vn}.f{fi} = _a{fi};");
                }
            }
            out.push_str("    return _o;\n}\n");
        }
        out.push('\n');
    }

    fn emit_fn_sig(&self, out: &mut String, f: &crate::load::FnInfo) {
        let _ = write!(
            out,
            "static {} __bm_fn_{}(",
            self.c_ty(&f.ret_ty),
            mangle_ident(&f.name)
        );
        if f.params.is_empty() {
            out.push_str("void");
        } else {
            for (i, (pn, pt)) in f.params.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(out, "{} _p_{}", self.c_ty(pt), mangle_ident(pn));
            }
        }
        out.push(')');
    }

    fn emit_fn_def(&mut self, out: &mut String, f: &crate::load::FnInfo) {
        self.emit_fn_sig(out, f);
        out.push_str(" {\n");
        self.scopes.clear();
        self.push_scope();
        self.cur_ret = f.ret_ty.clone();
        for (pn, pt) in &f.params {
            let cname = format!("_p_{}", mangle_ident(pn));
            if let Some(s) = self.scopes.last_mut() {
                s.insert(pn.clone(), (cname, pt.clone()));
            }
        }
        let mut body = String::new();
        let tail = self.emit_block(&mut body, &f.body, true);
        out.push_str(&body);
        if f.ret_ty == Ty::Unit {
            if let Some(v) = tail {
                if v.code != "BM_UNIT" && !v.code.is_empty() {
                    let _ = writeln!(out, "    (void)({});", v.code);
                }
            }
            out.push_str("    return BM_UNIT;\n");
        } else if let Some(v) = tail {
            if v.ty != Ty::Never && v.code != "BM_UNIT" && !v.code.is_empty() {
                let _ = writeln!(out, "    return {};", v.code);
            } else {
                let _ = writeln!(out, "    return {};", self.zero_val(&f.ret_ty));
            }
        } else {
            let _ = writeln!(out, "    return {};", self.zero_val(&f.ret_ty));
        }
        self.pop_scope();
        out.push_str("}\n\n");
    }

    fn emit_block(&mut self, w: &mut String, b: &Block, want_val: bool) -> Option<CVal> {
        self.emit_block_exp(w, b, want_val, None)
    }

    fn block_has_yield(b: &Block) -> bool {
        let multi = b.stmts.len() > 1;
        for s in &b.stmts {
            match s {
                Stmt::Yield(_) => return true,
                Stmt::While { body, .. } => {
                    if Self::block_has_yield(body) {
                        return true;
                    }
                }
                Stmt::Expr { expr, has_semi } => match expr {
                    Expr::If {
                        then_branch,
                        else_branch,
                        ..
                    } if else_branch.is_none() || multi || *has_semi => {
                        if Self::block_has_yield(then_branch) {
                            return true;
                        }
                        if let Some(el) = else_branch {
                            if let Expr::Block(eb) = el.as_ref() {
                                if Self::block_has_yield(eb) {
                                    return true;
                                }
                            } else if let Expr::If { then_branch: t2, else_branch: e2, .. } = el.as_ref() {
                                if Self::block_has_yield(t2)
                                    || matches!(e2.as_deref(), Some(Expr::Block(eb2)) if Self::block_has_yield(eb2))
                                {
                                    return true;
                                }
                            }
                        }
                    }
                    Expr::Block(ib) if multi || *has_semi => {
                        if Self::block_has_yield(ib) {
                            return true;
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        false
    }

    fn emit_block_exp(
        &mut self,
        w: &mut String,
        b: &Block,
        want_val: bool,
        expected: Option<&Ty>,
    ) -> Option<CVal> {
        if want_val && Self::block_has_yield(b) {
            let bres = self.fresh("bres");
            let ylbl = format!("__bm_yend_{bres}");
            self.yield_stack
                .push((bres.clone(), ylbl.clone(), expected.cloned(), None));
            self.push_scope();
            let mut body_buf = String::new();
            for s in &b.stmts {
                self.emit_stmt(&mut body_buf, s);
            }
            self.pop_scope();
            let (_, _, exp_opt, inf_opt) = self.yield_stack.pop().unwrap();
            let res_ty = exp_opt
                .filter(|t| *t != Ty::Unit)
                .or(inf_opt)
                .unwrap_or(Ty::Unit);
            if res_ty == Ty::Unit {
                w.push_str(&body_buf);
                let _ = writeln!(w, "    {ylbl}: ;");
                return Some(CVal {
                    code: "BM_UNIT".into(),
                    ty: Ty::Unit,
                });
            }
            let _ = writeln!(w, "    {} {bres} = {};", self.c_ty(&res_ty), self.zero_val(&res_ty));
            w.push_str(&body_buf);
            let _ = writeln!(w, "    {ylbl}: ;");
            return Some(CVal {
                code: bres,
                ty: res_ty,
            });
        }
        self.push_scope();
        for s in &b.stmts {
            self.emit_stmt(w, s);
        }
        let res = if let Some(t) = &b.tail {
            if want_val {
                Some(self.emit_expr_exp(w, t, expected))
            } else {
                self.emit_expr_stmt(w, t);
                None
            }
        } else {
            None
        };
        self.pop_scope();
        res
    }

    fn emit_expr_stmt(&mut self, w: &mut String, expr: &Expr) {
        match expr {
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let cv = self.emit_expr(w, cond);
                let _ = writeln!(w, "    if ({}) {{", cv.code);
                let _ = self.emit_block(w, then_branch, false);
                w.push_str("    }");
                if let Some(el) = else_branch {
                    w.push_str(" else {\n");
                    self.emit_expr_stmt(w, el);
                    w.push_str("    }");
                }
                w.push('\n');
            }
            Expr::Block(b) => {
                let _ = self.emit_block(w, b, false);
            }
            _ => {
                let ev = self.emit_expr(w, expr);
                if ev.code != "BM_UNIT" && !ev.code.is_empty() {
                    let _ = writeln!(w, "    (void)({});", ev.code);
                }
            }
        }
    }

    fn emit_stmt(&mut self, w: &mut String, stmt: &Stmt) {
        match stmt {
            Stmt::Let { name, ty, value } => {
                let ann_ty = ty
                    .as_ref()
                    .map(|te| resolve_ty(te, &self.struct_names, &self.enum_names));
                let val = match (&ann_ty, value) {
                    (Some(Ty::List(elem)), Expr::List(elems)) if elems.is_empty() => {
                        self.emit_list_with_elem_ty(w, elems, Some(elem))
                    }
                    _ => self.emit_expr_exp(w, value, ann_ty.as_ref()),
                };
                if name == "_" {
                    if val.code != "BM_UNIT" && !val.code.is_empty() {
                        let _ = writeln!(w, "    (void)({});", val.code);
                    }
                    return;
                }
                let eff_ty = ann_ty.unwrap_or_else(|| val.ty.clone());
                let cn = self.bind_var(name, eff_ty.clone());
                let _ = writeln!(w, "    {} {cn} = {};", self.c_ty(&eff_ty), val.code);
            }
            Stmt::Assign { target, value } => {
                let lhs = self.emit_lvalue(target);
                let rhs = match (&lhs.ty, value) {
                    (Ty::List(elem), Expr::List(elems)) if elems.is_empty() => {
                        self.emit_list_with_elem_ty(w, elems, Some(elem))
                    }
                    _ => self.emit_expr_exp(w, value, Some(&lhs.ty)),
                };
                let _ = writeln!(w, "    {} = {};", lhs.code, rhs.code);
            }
            Stmt::Return(None) => {
                w.push_str("    return BM_UNIT;\n");
            }
            Stmt::Return(Some(e)) => {
                let cur_ret = self.cur_ret.clone();
                let ev = match (&cur_ret, e) {
                    (Ty::List(elem), Expr::List(elems)) if elems.is_empty() => {
                        self.emit_list_with_elem_ty(w, elems, Some(elem))
                    }
                    _ => self.emit_expr_exp(w, e, Some(&cur_ret)),
                };
                let _ = writeln!(w, "    return {};", ev.code);
            }
            Stmt::Yield(e) => {
                let exp_ty = self.yield_stack.last().and_then(|(_, _, exp, inf)| {
                    inf.clone().or_else(|| exp.clone().filter(|t| *t != Ty::Unit))
                });
                let ev = self.emit_expr_exp(w, e, exp_ty.as_ref());
                if let Some((bres, ylbl, _, inf)) = self.yield_stack.last_mut() {
                    if inf.is_none() && ev.ty != Ty::Unit && ev.ty != Ty::Never {
                        *inf = Some(ev.ty.clone());
                    }
                    let bres = bres.clone();
                    let ylbl = ylbl.clone();
                    if ev.ty != Ty::Unit && ev.ty != Ty::Never && ev.code != "BM_UNIT" && !ev.code.is_empty() {
                        let _ = writeln!(w, "    {bres} = {};", ev.code);
                    }
                    let _ = writeln!(w, "    goto {ylbl};");
                }
            }
            Stmt::While { cond, body } => {
                w.push_str("    while (1) {\n");
                let cv = self.emit_expr(w, cond);
                let _ = writeln!(w, "        if (!({})) break;", cv.code);
                let _ = self.emit_block(w, body, false);
                w.push_str("    }\n");
            }
            Stmt::Break => w.push_str("    break;\n"),
            Stmt::Continue => w.push_str("    continue;\n"),
            Stmt::Expr { expr, .. } => self.emit_expr_stmt(w, expr),
        }
    }

    fn emit_lvalue(&self, target: &Expr) -> CVal {
        match target {
            Expr::Ident(n) => {
                if let Some((cn, ty)) = self.lookup_var(n) {
                    CVal { code: cn, ty }
                } else {
                    CVal {
                        code: mangle_ident(n),
                        ty: Ty::Int,
                    }
                }
            }
            Expr::Field { obj, field } => {
                let o = self.emit_lvalue(obj);
                let fty = self.lookup_field_ty(&o.ty, field);
                CVal {
                    code: format!("({}).{}", o.code, mangle_ident(field)),
                    ty: fty,
                }
            }
            _ => CVal {
                code: "_unused".into(),
                ty: Ty::Int,
            },
        }
    }

    fn lookup_field_ty(&self, obj_ty: &Ty, field: &str) -> Ty {
        if let Ty::Struct(sname) = obj_ty {
            if let Some(&idx) = self.prog.struct_idx.get(sname) {
                for f in &self.prog.structs[idx].fields {
                    if f.name == field {
                        return f.ty.clone();
                    }
                }
            }
        }
        Ty::Int
    }

    fn resolve_enum_for_variant(&self, vname: &str, expected: Option<&Ty>) -> String {
        if let Some(Ty::Enum(en)) = expected {
            if let Some(&idx) = self.prog.enum_idx.get(en) {
                if self.prog.enums[idx].variants.iter().any(|v| v.name == vname) {
                    return en.clone();
                }
            }
        }
        let matches: Vec<&str> = self
            .prog
            .enums
            .iter()
            .filter(|e| e.variants.iter().any(|v| v.name == vname))
            .map(|e| e.name.as_str())
            .collect();
        if matches.len() == 1 {
            return matches[0].to_string();
        }
        panic!("cannot uniquely resolve enum variant `.{vname}` (expected={expected:?}, matches={matches:?})");
    }

    fn variant_field_tys(&self, en: &str, vn: &str) -> Vec<Ty> {
        if let Some(&idx) = self.prog.enum_idx.get(en) {
            if let Some(v) = self.prog.enums[idx].variants.iter().find(|v| v.name == vn) {
                return v.fields.iter().map(|f| f.ty.clone()).collect();
            }
        }
        Vec::new()
    }

    fn emit_expr(&mut self, w: &mut String, expr: &Expr) -> CVal {
        self.emit_expr_exp(w, expr, None)
    }

    fn emit_expr_exp(&mut self, w: &mut String, expr: &Expr, expected: Option<&Ty>) -> CVal {
        match expr {
            Expr::Int(v) => CVal {
                code: format!("((int64_t){v}LL)"),
                ty: Ty::Int,
            },
            Expr::Bool(b) => CVal {
                code: if *b { "true" } else { "false" }.into(),
                ty: Ty::Bool,
            },
            Expr::Str(s) => CVal {
                code: format!("bm_str_lit({})", c_str_lit(s)),
                ty: Ty::Str,
            },
            Expr::Ident(n) => {
                if n == "Unit" {
                    return CVal {
                        code: "BM_UNIT".into(),
                        ty: Ty::Unit,
                    };
                }
                if n == "None" {
                    let k = expected.unwrap_or(&self.cur_ret).mangled_key();
                    return CVal {
                        code: format!("__bm_none_{k}()"),
                        ty: expected.unwrap_or(&self.cur_ret).clone(),
                    };
                }
                if let Some((cn, ty)) = self.lookup_var(n) {
                    CVal { code: cn, ty }
                } else {
                    CVal {
                        code: mangle_ident(n),
                        ty: Ty::Int,
                    }
                }
            }
            Expr::Path(en, vn) => {
                let eff_en = if en.is_empty() {
                    self.resolve_enum_for_variant(vn, expected)
                } else {
                    en.clone()
                };
                CVal {
                    code: format!("__bm_mk_{}_{}()", mangle_ident(&eff_en), mangle_ident(vn)),
                    ty: Ty::Enum(eff_en),
                }
            }
            Expr::Unary(op, inner) => {
                let v = self.emit_expr(w, inner);
                match op {
                    UnaryOp::Not => CVal {
                        code: format!("(!({}))", v.code),
                        ty: Ty::Bool,
                    },
                    UnaryOp::Neg => CVal {
                        code: format!("bm_checked_neg_i64((int64_t)({}), __FILE__, __LINE__)", v.code),
                        ty: Ty::Int,
                    },
                }
            }
            Expr::Binary(op, l, r) => self.emit_binary(w, *op, l, r),
            Expr::Call { callee, args } => self.emit_call(w, callee, args, expected),
            Expr::MethodCall { recv, method, args } => self.emit_method(w, recv, method, args),
            Expr::Field { obj, field } => {
                if let Expr::Ident(ns) = obj.as_ref() {
                    if self.lookup_var(ns).is_none() && self.prog.enum_idx.contains_key(ns) {
                        return CVal {
                            code: format!("__bm_mk_{}_{}()", mangle_ident(ns), mangle_ident(field)),
                            ty: Ty::Enum(ns.clone()),
                        };
                    }
                }
                let ov = self.emit_expr(w, obj);
                let fty = self.lookup_field_ty(&ov.ty, field);
                CVal {
                    code: format!("({}).{}", ov.code, mangle_ident(field)),
                    ty: fty,
                }
            }
            Expr::Index { obj, index } => {
                let ov = self.emit_expr(w, obj);
                let iv = self.emit_expr(w, index);
                let ety = match &ov.ty {
                    Ty::List(t) => (**t).clone(),
                    _ => Ty::Int,
                };
                let t = self.fresh("ix");
                let _ = writeln!(w, "    {} {t} = {};", self.c_ty(&ety), self.zero_val(&ety));
                let _ = writeln!(w, "    bm_list_get({}, (uint64_t)({}), &{t});", ov.code, iv.code);
                CVal { code: t, ty: ety }
            }
            Expr::StructLit { name, fields } => {
                let t = self.fresh("st");
                let cn = mangle_ident(name);
                let _ = writeln!(w, "    {cn} {t} = {{0}};");
                let struct_ty = Ty::Struct(name.clone());
                for (fname, fexpr) in fields {
                    let fty = self.lookup_field_ty(&struct_ty, fname);
                    let fv = match (&fty, fexpr) {
                        (Ty::List(elem), Expr::List(elems)) if elems.is_empty() => {
                            self.emit_list_with_elem_ty(w, elems, Some(elem))
                        }
                        _ => self.emit_expr_exp(w, fexpr, Some(&fty)),
                    };
                    let _ = writeln!(w, "    {t}.{} = {};", mangle_ident(fname), fv.code);
                }
                CVal {
                    code: t,
                    ty: struct_ty,
                }
            }
            Expr::List(elems) => {
                let elem_exp = match expected {
                    Some(Ty::List(inner)) => Some(inner.as_ref()),
                    _ => None,
                };
                self.emit_list_with_elem_ty(w, elems, elem_exp)
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => self.emit_if_expr(w, cond, then_branch, else_branch.as_deref(), expected),
            Expr::Match { scrutinee, arms } => self.emit_match(w, scrutinee, arms, expected),
            Expr::Block(b) => self
                .emit_block_exp(w, b, true, expected)
                .unwrap_or(CVal {
                    code: "BM_UNIT".into(),
                    ty: Ty::Unit,
                }),
        }
    }

    fn emit_list_with_elem_ty(
        &mut self,
        w: &mut String,
        elems: &[Expr],
        expected_elem: Option<&Ty>,
    ) -> CVal {
        let evaled: Vec<CVal> = elems
            .iter()
            .map(|e| self.emit_expr_exp(w, e, expected_elem))
            .collect();
        let ety = expected_elem
            .cloned()
            .or_else(|| evaled.first().map(|v| v.ty.clone()))
            .unwrap_or(Ty::Int);
        let ect = self.c_ty(&ety);
        let lv = self.fresh("ls");
        let _ = writeln!(w, "    BmList* {lv} = bm_list_new(sizeof({ect}));");
        for ev in evaled {
            let tv = self.fresh("le");
            let _ = writeln!(w, "    {ect} {tv} = {};\n    bm_list_push(&{lv}, &{tv});", ev.code);
        }
        CVal {
            code: lv,
            ty: Ty::List(Box::new(ety)),
        }
    }

    fn emit_binary(&mut self, w: &mut String, op: BinOp, lhs: &Expr, rhs: &Expr) -> CVal {
        let l_is_dot = matches!(lhs, Expr::Path(en, _) if en.is_empty());
        let r_is_dot = matches!(rhs, Expr::Path(en, _) if en.is_empty());
        let (l, r) = if (op == BinOp::Eq || op == BinOp::Neq) && l_is_dot && !r_is_dot {
            let rv = self.emit_expr(w, rhs);
            let lv = self.emit_expr_exp(w, lhs, Some(&rv.ty));
            (lv, rv)
        } else if (op == BinOp::Eq || op == BinOp::Neq) && r_is_dot && !l_is_dot {
            let lv = self.emit_expr(w, lhs);
            let rv = self.emit_expr_exp(w, rhs, Some(&lv.ty));
            (lv, rv)
        } else {
            (self.emit_expr(w, lhs), self.emit_expr(w, rhs))
        };
        if l.ty == Ty::Str || r.ty == Ty::Str {
            return match op {
                BinOp::Add => CVal {
                    code: format!("bm_str_concat({}, {})", l.code, r.code),
                    ty: Ty::Str,
                },
                BinOp::Neq => CVal {
                    code: format!("__bm_str_neq({}, {})", l.code, r.code),
                    ty: Ty::Bool,
                },
                _ => CVal {
                    code: format!("bm_str_eq({}, {})", l.code, r.code),
                    ty: Ty::Bool,
                },
            };
        }
        if matches!(l.ty, Ty::Enum(_)) {
            let cmp = if op == BinOp::Neq { "!=" } else { "==" };
            return CVal {
                code: format!("(({}).tag {cmp} ({}).tag)", l.code, r.code),
                ty: Ty::Bool,
            };
        }
        match op {
            BinOp::Add => CVal {
                code: format!("bm_checked_add_i64((int64_t)({}), (int64_t)({}), __FILE__, __LINE__)", l.code, r.code),
                ty: Ty::Int,
            },
            BinOp::Sub => CVal {
                code: format!("bm_checked_sub_i64((int64_t)({}), (int64_t)({}), __FILE__, __LINE__)", l.code, r.code),
                ty: Ty::Int,
            },
            BinOp::Mul => CVal {
                code: format!("bm_checked_mul_i64((int64_t)({}), (int64_t)({}), __FILE__, __LINE__)", l.code, r.code),
                ty: Ty::Int,
            },
            BinOp::Div => CVal {
                code: format!("bm_checked_div_i64((int64_t)({}), (int64_t)({}), __FILE__, __LINE__)", l.code, r.code),
                ty: Ty::Int,
            },
            BinOp::Mod => CVal {
                code: format!("bm_checked_mod_i64((int64_t)({}), (int64_t)({}), __FILE__, __LINE__)", l.code, r.code),
                ty: Ty::Int,
            },
            other => {
                let sym = match other {
                    BinOp::Eq => "==",
                    BinOp::Neq => "!=",
                    BinOp::Lt => "<",
                    BinOp::LtEq => "<=",
                    BinOp::Gt => ">",
                    BinOp::GtEq => ">=",
                    BinOp::And => "&&",
                    BinOp::Or => "||",
                    _ => "==",
                };
                CVal {
                    code: format!("(({}) {sym} ({}))", l.code, r.code),
                    ty: Ty::Bool,
                }
            }
        }
    }

    fn emit_call(
        &mut self,
        w: &mut String,
        callee: &str,
        args: &[Expr],
        expected: Option<&Ty>,
    ) -> CVal {
        if let Some(vn) = callee.strip_prefix('.') {
            let en = self.resolve_enum_for_variant(vn, expected);
            let ftys = self.variant_field_tys(&en, vn);
            let vals: Vec<CVal> = args
                .iter()
                .enumerate()
                .map(|(i, a)| self.emit_expr_exp(w, a, ftys.get(i)))
                .collect();
            let joined = vals.iter().map(|v| v.code.as_str()).collect::<Vec<_>>().join(", ");
            return CVal {
                code: format!("__bm_mk_{}_{}({joined})", mangle_ident(&en), mangle_ident(vn)),
                ty: Ty::Enum(en),
            };
        }
        let target_wrap = match expected {
            Some(t @ (Ty::Result(_, _) | Ty::Option(_))) => t.clone(),
            _ => self.cur_ret.clone(),
        };
        let param_tys: Vec<Ty> = self
            .prog
            .fn_idx
            .get(callee)
            .map(|&i| self.prog.fns[i].params.iter().map(|(_, t)| t.clone()).collect())
            .unwrap_or_default();
        let vals: Vec<CVal> = if callee == "assert_eq" && args.len() >= 2 {
            let l_is_dot = matches!(args[0], Expr::Path(ref en, _) if en.is_empty());
            let r_is_dot = matches!(args[1], Expr::Path(ref en, _) if en.is_empty());
            if l_is_dot && !r_is_dot {
                let rv = self.emit_expr(w, &args[1]);
                let lv = self.emit_expr_exp(w, &args[0], Some(&rv.ty));
                vec![lv, rv]
            } else {
                let lv = self.emit_expr(w, &args[0]);
                let rv = self.emit_expr_exp(w, &args[1], Some(&lv.ty));
                vec![lv, rv]
            }
        } else {
            args.iter()
                .enumerate()
                .map(|(i, a)| {
                    let inner_exp = if i == 0 {
                        match (callee, &target_wrap) {
                            ("Ok", Ty::Result(ok, _)) => Some(ok.as_ref()),
                            ("Err", Ty::Result(_, er)) => Some(er.as_ref()),
                            ("Some", Ty::Option(inner)) => Some(inner.as_ref()),
                            _ => param_tys.get(i),
                        }
                    } else {
                        param_tys.get(i)
                    };
                    self.emit_expr_exp(w, a, inner_exp)
                })
                .collect()
        };
        match callee {
            "println" if !vals.is_empty() => {
                let _ = writeln!(w, "    bm_io_println({});", vals[0].code);
                return CVal { code: "BM_UNIT".into(), ty: Ty::Unit };
            }
            "eprintln" if !vals.is_empty() => {
                let _ = writeln!(w, "    bm_io_eprintln({});", vals[0].code);
                return CVal { code: "BM_UNIT".into(), ty: Ty::Unit };
            }
            "assert" if !vals.is_empty() => {
                let _ = writeln!(w, "    bm_assert({}, \"assertion failed\", __FILE__, __LINE__);", vals[0].code);
                return CVal { code: "BM_UNIT".into(), ty: Ty::Unit };
            }
            "assert_eq" if vals.len() >= 2 => {
                let cond = if vals[0].ty == Ty::Str {
                    format!("bm_str_eq({}, {})", vals[0].code, vals[1].code)
                } else if matches!(vals[0].ty, Ty::Enum(_)) {
                    format!("(({}).tag == ({}).tag)", vals[0].code, vals[1].code)
                } else {
                    format!("(({}) == ({}))", vals[0].code, vals[1].code)
                };
                let _ = writeln!(w, "    bm_assert({cond}, \"assert_eq failed\", __FILE__, __LINE__);");
                return CVal { code: "BM_UNIT".into(), ty: Ty::Unit };
            }
            "Ok" if vals.is_empty() => {
                let eff_t = match &target_wrap {
                    Ty::Result(_, _) => target_wrap.clone(),
                    _ => Ty::Result(Box::new(Ty::Unit), Box::new(Ty::Str)),
                };
                let k = eff_t.mangled_key();
                return CVal { code: format!("__bm_ok_{k}(BM_UNIT)"), ty: eff_t };
            }
            "Ok" if !vals.is_empty() => {
                let k = target_wrap.mangled_key();
                return CVal { code: format!("__bm_ok_{k}({})", vals[0].code), ty: target_wrap };
            }
            "Err" if !vals.is_empty() => {
                let k = target_wrap.mangled_key();
                return CVal { code: format!("__bm_err_{k}({})", vals[0].code), ty: target_wrap };
            }
            "Some" if !vals.is_empty() => {
                let k = target_wrap.mangled_key();
                return CVal { code: format!("__bm_some_{k}({})", vals[0].code), ty: target_wrap };
            }
            _ => {}
        }

        let joined = vals.iter().map(|v| v.code.as_str()).collect::<Vec<_>>().join(", ");
        let ret_ty = self
            .prog
            .fn_idx
            .get(callee)
            .map(|&i| self.prog.fns[i].ret_ty.clone())
            .unwrap_or(Ty::Int);
        CVal {
            code: format!("__bm_fn_{}({joined})", mangle_ident(callee)),
            ty: ret_ty,
        }
    }

    fn emit_method(&mut self, w: &mut String, recv: &Expr, meth: &str, args: &[Expr]) -> CVal {
        // Static stdlib calls or Enum.Variant(args) ONLY when receiver is an unbound identifier
        if let Expr::Ident(ns) = recv {
            if self.lookup_var(ns).is_none() {
                if self.prog.enum_idx.contains_key(ns) {
                    let ftys = self.variant_field_tys(ns, meth);
                    let vals: Vec<CVal> = args
                        .iter()
                        .enumerate()
                        .map(|(i, a)| self.emit_expr_exp(w, a, ftys.get(i)))
                        .collect();
                    let joined = vals.iter().map(|v| v.code.as_str()).collect::<Vec<_>>().join(", ");
                    return CVal {
                        code: format!("__bm_mk_{}_{}({joined})", mangle_ident(ns), mangle_ident(meth)),
                        ty: Ty::Enum(ns.clone()),
                    };
                }
                let vals: Vec<CVal> = args.iter().map(|a| self.emit_expr(w, a)).collect();
                if let Some(res) = self.try_static_stdlib(w, ns, meth, &vals) {
                    return res;
                }
            }
        }

        let rv = self.emit_expr(w, recv);
        let push_exp = match &rv.ty {
            Ty::List(inner) if meth == "push" => Some(inner.as_ref().clone()),
            _ => None,
        };
        let vals: Vec<CVal> = args
            .iter()
            .map(|a| self.emit_expr_exp(w, a, push_exp.as_ref()))
            .collect();
        match &rv.ty {
            Ty::Str => match meth {
                "len" => CVal { code: format!("((int64_t)bm_str_len({}))", rv.code), ty: Ty::Int },
                "trim" => CVal { code: format!("bm_str_trim({})", rv.code), ty: Ty::Str },
                "contains" => CVal { code: format!("bm_str_contains({}, {})", rv.code, vals[0].code), ty: Ty::Bool },
                "starts_with" => CVal { code: format!("bm_str_starts_with({}, {})", rv.code, vals[0].code), ty: Ty::Bool },
                "ends_with" => CVal { code: format!("bm_str_ends_with({}, {})", rv.code, vals[0].code), ty: Ty::Bool },
                "slice" => CVal {
                    code: format!("bm_str_slice({}, (uint64_t)({}), (uint64_t)({}))", rv.code, vals[0].code, vals[1].code),
                    ty: Ty::Str,
                },
                _ => CVal { code: "0".into(), ty: Ty::Int },
            },
            Ty::StrBuf => match meth {
                "push" | "push_str" => {
                    let _ = writeln!(w, "    bm_strbuf_push_str({}, {});", rv.code, vals[0].code);
                    CVal { code: "BM_UNIT".into(), ty: Ty::Unit }
                }
                "finish" => CVal { code: format!("bm_strbuf_finish({})", rv.code), ty: Ty::Str },
                _ => CVal { code: "BM_UNIT".into(), ty: Ty::Unit },
            },
            Ty::List(inner) => match meth {
                "len" => CVal { code: format!("((int64_t)bm_list_len({}))", rv.code), ty: Ty::Int },
                "push" => {
                    let t = self.fresh("lp");
                    let _ = writeln!(w, "    {} {t} = {};", self.c_ty(inner), vals[0].code);
                    let _ = writeln!(w, "    bm_list_push(&({}), &{t});", rv.code);
                    CVal { code: "BM_UNIT".into(), ty: Ty::Unit }
                }
                _ => CVal { code: "0".into(), ty: Ty::Int },
            },
            _ => CVal { code: "0".into(), ty: Ty::Int },
        }
    }

    fn try_static_stdlib(
        &mut self,
        w: &mut String,
        ns: &str,
        meth: &str,
        a: &[CVal],
    ) -> Option<CVal> {
        let res_str = Ty::Result(Box::new(Ty::Str), Box::new(Ty::Str));
        let res_unit = Ty::Result(Box::new(Ty::Unit), Box::new(Ty::Str));
        let res_int = Ty::Result(Box::new(Ty::Int), Box::new(Ty::Str));
        let res_lstr = Ty::Result(Box::new(Ty::List(Box::new(Ty::Str))), Box::new(Ty::Str));
        let opt_str = Ty::Option(Box::new(Ty::Str));

        Some(match (ns, meth) {
            ("Str", "from_int") => CVal { code: format!("bm_int_to_str({})", a[0].code), ty: Ty::Str },
            ("Str", "from_bool") => CVal { code: format!("bm_bool_to_str({})", a[0].code), ty: Ty::Str },
            ("StrBuf", "new") => CVal { code: "bm_strbuf_new()".into(), ty: Ty::StrBuf },
            ("env", "args") => CVal { code: "bm_cli_args()".into(), ty: Ty::List(Box::new(Ty::Str)) },
            ("env", "cwd") => CVal { code: "bm_env_cwd()".into(), ty: Ty::Str },
            ("env", "get") => {
                let t = self.fresh("ev");
                let k = opt_str.mangled_key();
                let _ = writeln!(w, "    BmStr {t} = {{0}};\n    bool {t}_ok = bm_env_get({}, &{t});", a[0].code);
                CVal { code: format!("({t}_ok ? __bm_some_{k}({t}) : __bm_none_{k}())"), ty: opt_str }
            }
            ("fs", "exists") => CVal { code: format!("bm_fs_exists({})", a[0].code), ty: Ty::Bool },
            ("fs", "is_dir") => CVal { code: format!("bm_fs_is_dir({})", a[0].code), ty: Ty::Bool },
            ("fs", "mtime_ms") => CVal { code: format!("bm_fs_mtime_ms({})", a[0].code), ty: Ty::Int },
            ("fs", "read_to_str") | ("fs", "canonicalize") => {
                let s = self.fresh("fss");
                let e = self.fresh("fse");
                let k = res_str.mangled_key();
                let cfn = if meth == "read_to_str" { "bm_fs_read_to_str" } else { "bm_fs_canonicalize" };
                let _ = writeln!(w, "    BmStr {s} = {{0}}, {e} = {{0}};\n    bool {s}_ok = {cfn}({}, &{s}, &{e});", a[0].code);
                CVal { code: format!("({s}_ok ? __bm_ok_{k}({s}) : __bm_err_{k}({e}))"), ty: res_str }
            }
            ("fs", "write_str") => {
                let e = self.fresh("fwe");
                let k = res_unit.mangled_key();
                let _ = writeln!(w, "    BmStr {e} = {{0}};\n    bool {e}_ok = bm_fs_write_str({}, {}, &{e});", a[0].code, a[1].code);
                CVal { code: format!("({e}_ok ? __bm_ok_{k}(BM_UNIT) : __bm_err_{k}({e}))"), ty: res_unit }
            }
            ("fs", "mkdir_all") | ("fs", "remove_file") => {
                let e = self.fresh("fop");
                let k = res_unit.mangled_key();
                let cfn = if meth == "mkdir_all" { "bm_fs_mkdir_all" } else { "bm_fs_remove_file" };
                let _ = writeln!(w, "    BmStr {e} = {{0}};\n    bool {e}_ok = {cfn}({}, &{e});", a[0].code);
                CVal { code: format!("({e}_ok ? __bm_ok_{k}(BM_UNIT) : __bm_err_{k}({e}))"), ty: res_unit }
            }
            ("fs", "read_dir") => {
                let l = self.fresh("frd");
                let e = self.fresh("frde");
                let k = res_lstr.mangled_key();
                let _ = writeln!(w, "    BmList* {l} = NULL; BmStr {e} = {{0}};\n    bool {l}_ok = bm_fs_read_dir({}, &{l}, &{e});", a[0].code);
                CVal { code: format!("({l}_ok ? __bm_ok_{k}({l}) : __bm_err_{k}({e}))"), ty: res_lstr }
            }
            ("proc", "run") => {
                let so = self.fresh("pso");
                let se = self.fresh("pse");
                let rc = self.fresh("prc");
                let er = self.fresh("perr");
                let msg = self.fresh("pmsg");
                let k = res_str.mangled_key();
                let _ = writeln!(
                    w,
                    "    BmStr {so} = {{0}}, {se} = {{0}}, {er} = {{0}}; int32_t {rc} = 0;\n    bool {so}_ok = bm_proc_run({}, {}, &{so}, &{se}, &{rc}, &{er});\n    BmStr {msg} = (!{so}_ok ? {er} : (bm_str_len({se}) > 0 ? {se} : {so}));",
                    a[0].code, a[1].code
                );
                CVal { code: format!("(({so}_ok && {rc} == 0) ? __bm_ok_{k}({so}) : __bm_err_{k}({msg}))"), ty: res_str }
            }
            ("proc", "exec_inherit") => {
                let rc = self.fresh("pxrc");
                let er = self.fresh("pxe");
                let k = res_int.mangled_key();
                let _ = writeln!(
                    w,
                    "    int64_t {rc} = 0; BmStr {er} = {{0}};\n    bool {rc}_ok = bm_proc_exec_inherit({}, {}, &{rc}, &{er});",
                    a[0].code, a[1].code
                );
                CVal { code: format!("({rc}_ok ? __bm_ok_{k}({rc}) : __bm_err_{k}({er}))"), ty: res_int }
            }
            ("crypto", "sha256_hex") => {
                let s = self.fresh("shas");
                let _ = writeln!(w, "    BmStr {s} = {};", a[0].code);
                CVal {
                    code: format!("bm_crypto_sha256_hex((BmBytes){{ .ptr = {s}.ptr, .len = {s}.len, .arc = NULL }})"),
                    ty: Ty::Str,
                }
            }
            _ => return None,
        })
    }

    fn emit_if_expr(
        &mut self,
        w: &mut String,
        cond: &Expr,
        then_b: &Block,
        else_e: Option<&Expr>,
        expected: Option<&Ty>,
    ) -> CVal {
        let want_val = else_e.is_some() && !matches!(expected, Some(Ty::Unit));
        let cv = self.emit_expr(w, cond);
        let mut tbuf = String::new();
        let tv = self.emit_block_exp(&mut tbuf, then_b, want_val, expected);
        let mut ebuf = String::new();
        let ev = else_e.map(|el| self.emit_expr_exp(&mut ebuf, el, expected));

        let res_ty = if !want_val {
            Ty::Unit
        } else {
            tv.as_ref()
                .filter(|v| v.ty != Ty::Unit && v.ty != Ty::Never)
                .or_else(|| ev.as_ref().filter(|v| v.ty != Ty::Unit && v.ty != Ty::Never))
                .map(|v| v.ty.clone())
                .unwrap_or(Ty::Unit)
        };

        if res_ty == Ty::Unit {
            let _ = write!(w, "    if ({}) {{\n{tbuf}", cv.code);
            if let Some(v) = tv {
                if v.code != "BM_UNIT" && !v.code.is_empty() {
                    let _ = writeln!(w, "        (void)({});", v.code);
                }
            }
            w.push_str("    }");
            if else_e.is_some() {
                w.push_str(" else {\n");
                w.push_str(&ebuf);
                if let Some(v) = ev {
                    if v.code != "BM_UNIT" && !v.code.is_empty() {
                        let _ = writeln!(w, "        (void)({});", v.code);
                    }
                }
                w.push_str("    }");
            }
            w.push('\n');
            return CVal { code: "BM_UNIT".into(), ty: Ty::Unit };
        }

        let r = self.fresh("if");
        let _ = writeln!(w, "    {} {r} = {};", self.c_ty(&res_ty), self.zero_val(&res_ty));
        let _ = write!(w, "    if ({}) {{\n{tbuf}", cv.code);
        if let Some(v) = tv {
            if v.ty != Ty::Unit && v.ty != Ty::Never && v.code != "BM_UNIT" {
                let _ = writeln!(w, "        {r} = {};", v.code);
            }
        }
        w.push_str("    } else {\n");
        w.push_str(&ebuf);
        if let Some(v) = ev {
            if v.ty != Ty::Unit && v.ty != Ty::Never && v.code != "BM_UNIT" {
                let _ = writeln!(w, "        {r} = {};", v.code);
            }
        }
        w.push_str("    }\n");
        CVal { code: r, ty: res_ty }
    }

    fn emit_match(
        &mut self,
        w: &mut String,
        scrut: &Expr,
        arms: &[MatchArm],
        expected: Option<&Ty>,
    ) -> CVal {
        let sv = self.emit_expr(w, scrut);
        let scr = self.fresh("scr");
        let _ = writeln!(w, "    {} {scr} = {};", self.c_ty(&sv.ty), sv.code);

        let mut rendered: Vec<(String, String, CVal)> = Vec::with_capacity(arms.len());
        let mut res_ty = Ty::Unit;
        for arm in arms {
            let cond = self.pat_cond(&scr, &sv.ty, &arm.pat);
            let mut abuf = String::new();
            self.push_scope();
            self.bind_pat(&mut abuf, &scr, &sv.ty, &arm.pat);
            let bv = self.emit_expr_exp(&mut abuf, &arm.body, expected);
            self.pop_scope();
            if res_ty == Ty::Unit && bv.ty != Ty::Unit && bv.ty != Ty::Never {
                res_ty = bv.ty.clone();
            }
            rendered.push((cond, abuf, bv));
        }

        let is_unit = res_ty == Ty::Unit;
        let mr = self.fresh("mr");
        if !is_unit {
            let _ = writeln!(w, "    {} {mr} = {};", self.c_ty(&res_ty), self.zero_val(&res_ty));
        }
        for (idx, (cond, abuf, bv)) in rendered.into_iter().enumerate() {
            let kw = if idx == 0 { "if" } else { "else if" };
            let _ = write!(w, "    {kw} ({cond}) {{\n{abuf}");
            if !is_unit && bv.ty != Ty::Unit && bv.ty != Ty::Never && bv.code != "BM_UNIT" && !bv.code.is_empty() {
                let _ = writeln!(w, "        {mr} = {};", bv.code);
            } else if is_unit && bv.code != "BM_UNIT" && !bv.code.is_empty() {
                let _ = writeln!(w, "        (void)({});", bv.code);
            }
            w.push_str("    }\n");
        }
        CVal {
            code: if is_unit { "BM_UNIT".into() } else { mr },
            ty: res_ty,
        }
    }

    fn pat_cond(&self, scr: &str, scr_ty: &Ty, pat: &Pattern) -> String {
        match pat {
            Pattern::Wildcard | Pattern::Ident(_) => "true".into(),
            Pattern::Int(v) => format!("({scr} == {v}LL)"),
            Pattern::Bool(b) => format!("({scr} == {})", if *b { "true" } else { "false" }),
            Pattern::Str(s) => format!("bm_str_eq({scr}, bm_str_lit({}))", c_str_lit(s)),
            Pattern::Variant {
                enum_name, variant, ..
            } => {
                if let Some(en) = enum_name {
                    format!("({scr}.tag == {}_TAG_{})", mangle_ident(en), mangle_ident(variant))
                } else {
                    match (scr_ty, variant.as_str()) {
                        (Ty::Result(_, _), "Ok") => format!("{scr}.is_ok"),
                        (Ty::Result(_, _), "Err") => format!("!{scr}.is_ok"),
                        (Ty::Option(_), "Some") => format!("{scr}.is_some"),
                        (Ty::Option(_), "None") => format!("!{scr}.is_some"),
                        (Ty::Enum(en), vn) => {
                            format!("({scr}.tag == {}_TAG_{})", mangle_ident(en), mangle_ident(vn))
                        }
                        _ => "true".into(),
                    }
                }
            }
        }
    }

    fn bind_pat(&mut self, w: &mut String, scr: &str, scr_ty: &Ty, pat: &Pattern) {
        match pat {
            Pattern::Ident(n) => {
                let cn = self.bind_var(n, scr_ty.clone());
                let _ = writeln!(w, "        {} {cn} = {scr};", self.c_ty(scr_ty));
            }
            Pattern::Variant {
                enum_name,
                variant,
                binds,
            } => {
                let user_en = enum_name.as_deref().or(match scr_ty {
                    Ty::Enum(en) => Some(en.as_str()),
                    _ => None,
                });
                if let Some(en) = user_en {
                    if let Some(&eidx) = self.prog.enum_idx.get(en) {
                        if let Some(var) = self.prog.enums[eidx]
                            .variants
                            .iter()
                            .find(|v| v.name == *variant)
                        {
                            let vn = mangle_ident(variant);
                            for (fi, bname) in binds.iter().enumerate() {
                                if bname == "_" {
                                    continue;
                                }
                                if let Some(vf) = var.fields.get(fi) {
                                    let cn = self.bind_var(bname, vf.ty.clone());
                                    let acc = format!("{scr}.data.{vn}.f{fi}");
                                    let rhs = if vf.is_boxed { format!("(*{acc})") } else { acc };
                                    let _ = writeln!(w, "        {} {cn} = {rhs};", self.c_ty(&vf.ty));
                                }
                            }
                        }
                    }
                } else if let Some(bname) = binds.first() {
                    if bname == "_" {
                        return;
                    }
                    match (scr_ty, variant.as_str()) {
                        (Ty::Result(ok, _), "Ok") => {
                            let cn = self.bind_var(bname, (**ok).clone());
                            let _ = writeln!(w, "        {} {cn} = {scr}.data.ok;", self.c_ty(ok));
                        }
                        (Ty::Result(_, err), "Err") => {
                            let cn = self.bind_var(bname, (**err).clone());
                            let _ = writeln!(w, "        {} {cn} = {scr}.data.err;", self.c_ty(err));
                        }
                        (Ty::Option(inner), "Some") => {
                            let cn = self.bind_var(bname, (**inner).clone());
                            let _ = writeln!(w, "        {} {cn} = {scr}.value;", self.c_ty(inner));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

fn c_str_lit(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
