use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::token::Span;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attribute {
    pub name: String,
    pub args: Vec<AttrArg>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AttrArg {
    Str(String),
    Int(i128),
    Float(f64),
    Bool(bool),
    Ident(String),
    Named { name: String, value: Box<AttrArg> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Module {
    pub header: Option<ModuleHeader>,
    pub items: Vec<Item>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleHeader {
    pub path: Vec<String>,
    pub uses: Vec<Capability>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Capability {
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Item {
    Import(ImportDecl),
    TypeAlias(TypeAliasDecl),
    Struct(StructDecl),
    Enum(EnumDecl),
    Trait(TraitDecl),
    Impl(ImplDecl),
    ExternBlock(ExternBlock),
    Fn(FnDecl),
    Test(TestDecl),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportDecl {
    pub path: Vec<String>,
    pub alias: Option<String>,
    pub items: Option<Vec<String>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypeAliasDecl {
    pub attrs: Vec<Attribute>,
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub target: TypeExpr,
    pub where_clause: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructDecl {
    pub attrs: Vec<Attribute>,
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub fields: Vec<FieldDecl>,
    pub where_clause: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldDecl {
    pub attrs: Vec<Attribute>,
    pub is_pub: bool,
    pub name: String,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnumDecl {
    pub attrs: Vec<Attribute>,
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub variants: Vec<VariantDecl>,
    pub where_clause: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VariantDecl {
    pub attrs: Vec<Attribute>,
    pub name: String,
    pub fields: VariantFields,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum VariantFields {
    Unit,
    Tuple(Vec<TypeExpr>),
    Struct(Vec<FieldDecl>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraitDecl {
    pub attrs: Vec<Attribute>,
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub methods: Vec<FnSig>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImplDecl {
    pub attrs: Vec<Attribute>,
    pub type_params: Vec<TypeParam>,
    pub trait_name: Option<TypeExpr>,
    pub target: TypeExpr,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExternBlock {
    pub abi: String,
    pub fns: Vec<FnSig>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypeParam {
    pub name: String,
    pub bounds: Vec<TypeExpr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Param {
    pub name: String,
    pub ty: TypeExpr,
    pub is_self: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FnSig {
    pub attrs: Vec<Attribute>,
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub params: Vec<Param>,
    pub ret_type: Option<TypeExpr>,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FnDecl {
    pub sig: FnSig,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestDecl {
    pub attrs: Vec<Attribute>,
    pub name: String,
    pub mocks: Vec<MockArm>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MockKind {
    Decide,
    Answer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MockArm {
    pub kind: MockKind,
    pub target_type: TypeExpr,
    pub handler: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TypeExpr {
    Named {
        path: Vec<String>,
        args: Vec<TypeExpr>,
        span: Span,
    },
    Tuple {
        elems: Vec<TypeExpr>,
        span: Span,
    },
    List {
        elem: Box<TypeExpr>,
        span: Span,
    },
    Fn {
        params: Vec<TypeExpr>,
        ret: Box<TypeExpr>,
        span: Span,
    },
    Range {
        start: i128,
        end: i128,
        span: Span,
    },
    ConstInt {
        value: i128,
        span: Span,
    },
    Unit(Span),
}

impl TypeExpr {
    pub fn span(&self) -> Span {
        match self {
            TypeExpr::Named { span, .. }
            | TypeExpr::Tuple { span, .. }
            | TypeExpr::List { span, .. }
            | TypeExpr::Fn { span, .. }
            | TypeExpr::Range { span, .. }
            | TypeExpr::ConstInt { span, .. }
            | TypeExpr::Unit(span) => *span,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Stmt {
    Let {
        is_mut: bool,
        pattern: Pattern,
        ty: Option<TypeExpr>,
        value: Expr,
        span: Span,
    },
    Assign {
        target: Expr,
        value: Expr,
        span: Span,
    },
    Return {
        value: Option<Expr>,
        span: Span,
    },
    While {
        cond: Expr,
        body: Block,
        span: Span,
    },
    For {
        pattern: Pattern,
        iter: Expr,
        body: Block,
        span: Span,
    },
    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
    Defer {
        body: Block,
        span: Span,
    },
    Expr {
        expr: Expr,
        has_semi: bool,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TaggedInterpPart {
    Lit(String),
    Expr(Expr),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StructLitField {
    pub name: String,
    pub value: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParField {
    pub name: String,
    pub expr: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Pattern {
    Wildcard(Span),
    Ident {
        name: String,
        span: Span,
    },
    Lit {
        lit: Literal,
        span: Span,
    },
    Variant {
        path: Vec<String>,
        fields: PatternFields,
        span: Span,
    },
    Tuple {
        elems: Vec<Pattern>,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PatternFields {
    Unit,
    Tuple(Vec<Pattern>),
    Struct(Vec<(String, Pattern)>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Literal {
    Int(i128),
    Float(f64),
    Decimal(String),
    Duration(i64),
    Str(String),
    Char(char),
    Bool(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Neq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    And,
    Or,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Expr {
    Lit {
        lit: Literal,
        span: Span,
    },
    Ident {
        name: String,
        span: Span,
    },
    Path {
        segments: Vec<String>,
        span: Span,
    },
    TaggedStr {
        tag: String,
        parts: Vec<TaggedInterpPart>,
        span: Span,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        span: Span,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
        span: Span,
    },
    Call {
        callee: Box<Expr>,
        type_args: Vec<TypeExpr>,
        args: Vec<Expr>,
        span: Span,
    },
    MethodCall {
        receiver: Box<Expr>,
        method: String,
        type_args: Vec<TypeExpr>,
        args: Vec<Expr>,
        span: Span,
    },
    Field {
        object: Box<Expr>,
        field: String,
        span: Span,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
        span: Span,
    },
    Try {
        expr: Box<Expr>,
        span: Span,
    },
    Range {
        start: Box<Expr>,
        end: Box<Expr>,
        span: Span,
    },
    StructLit {
        path: Vec<String>,
        type_args: Vec<TypeExpr>,
        fields: Vec<StructLitField>,
        span: Span,
    },
    Tuple {
        elems: Vec<Expr>,
        span: Span,
    },
    List {
        elems: Vec<Expr>,
        span: Span,
    },
    If {
        cond: Box<Expr>,
        then_branch: Block,
        else_branch: Option<Box<Expr>>,
        span: Span,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
        span: Span,
    },
    Block(Block),
    Closure {
        params: Vec<Param>,
        ret_type: Option<TypeExpr>,
        body: Block,
        span: Span,
    },
    Decide {
        type_arg: TypeExpr,
        context: Box<Expr>,
        question: Box<Expr>,
        span: Span,
    },
    Answer {
        type_arg: TypeExpr,
        context: Box<Expr>,
        prompt: Box<Expr>,
        span: Span,
    },
    Par {
        fields: Vec<ParField>,
        timeout: Option<Box<Expr>>,
        span: Span,
    },
    ParMap {
        list: Box<Expr>,
        limit: Option<Box<Expr>>,
        timeout: Option<Box<Expr>>,
        mapper: Box<Expr>,
        span: Span,
    },
    Race {
        branches: Vec<Expr>,
        timeout: Option<Box<Expr>>,
        span: Span,
    },
}

impl Expr {
    pub fn span(&self) -> Span {
        match self {
            Expr::Lit { span, .. }
            | Expr::Ident { span, .. }
            | Expr::Path { span, .. }
            | Expr::TaggedStr { span, .. }
            | Expr::Binary { span, .. }
            | Expr::Unary { span, .. }
            | Expr::Call { span, .. }
            | Expr::MethodCall { span, .. }
            | Expr::Field { span, .. }
            | Expr::Index { span, .. }
            | Expr::Try { span, .. }
            | Expr::Range { span, .. }
            | Expr::StructLit { span, .. }
            | Expr::Tuple { span, .. }
            | Expr::List { span, .. }
            | Expr::If { span, .. }
            | Expr::Match { span, .. }
            | Expr::Closure { span, .. }
            | Expr::Decide { span, .. }
            | Expr::Answer { span, .. }
            | Expr::Par { span, .. }
            | Expr::ParMap { span, .. }
            | Expr::Race { span, .. } => *span,
            Expr::Block(b) => b.span,
        }
    }
}

/* ============================================================================
 * Alpha-Invariant Structural Hashing (FNV-1a 64-bit)
 * ============================================================================ */

struct StructuralHasher {
    hash: u64,
    scopes: Vec<HashMap<String, u32>>,
    next_var: u32,
}

impl StructuralHasher {
    fn new() -> Self {
        Self {
            hash: 0xcbf2_9ce4_8422_2325,
            scopes: vec![HashMap::new()],
            next_var: 0,
        }
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.hash ^= b as u64;
            self.hash = self.hash.wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn tag(&mut self, t: &str) {
        self.write_bytes(t.as_bytes());
        self.write_bytes(&[0xff]);
    }

    fn write_u32(&mut self, v: u32) {
        self.write_bytes(&v.to_le_bytes());
    }

    fn write_usize(&mut self, v: usize) {
        self.write_bytes(&(v as u64).to_le_bytes());
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn bind_var(&mut self, name: &str) -> u32 {
        let id = self.next_var;
        self.next_var += 1;
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), id);
        }
        id
    }

    fn lookup_var(&self, name: &str) -> Option<u32> {
        for scope in self.scopes.iter().rev() {
            if let Some(&id) = scope.get(name) {
                return Some(id);
            }
        }
        None
    }

    fn hash_type(&mut self, ty: &TypeExpr) {
        match ty {
            TypeExpr::Named { path, args, .. } => {
                self.tag("ty_named");
                self.write_usize(path.len());
                for seg in path {
                    self.tag(seg);
                }
                self.write_usize(args.len());
                for a in args {
                    self.hash_type(a);
                }
            }
            TypeExpr::Tuple { elems, .. } => {
                self.tag("ty_tuple");
                self.write_usize(elems.len());
                for e in elems {
                    self.hash_type(e);
                }
            }
            TypeExpr::List { elem, .. } => {
                self.tag("ty_list");
                self.hash_type(elem);
            }
            TypeExpr::Fn { params, ret, .. } => {
                self.tag("ty_fn");
                self.write_usize(params.len());
                for p in params {
                    self.hash_type(p);
                }
                self.hash_type(ret);
            }
            TypeExpr::Range { .. } => {
                self.tag("ty_range");
            }
            TypeExpr::ConstInt { .. } => {
                self.tag("ty_const_int");
            }
            TypeExpr::Unit(_) => {
                self.tag("ty_unit");
            }
        }
    }

    fn hash_lit_shape(&mut self, lit: &Literal) {
        match lit {
            Literal::Int(_) => self.tag("lit_int"),
            Literal::Float(_) => self.tag("lit_float"),
            Literal::Decimal(_) => self.tag("lit_decimal"),
            Literal::Duration(_) => self.tag("lit_duration"),
            Literal::Str(_) => self.tag("lit_str"),
            Literal::Char(_) => self.tag("lit_char"),
            Literal::Bool(_) => self.tag("lit_bool"),
        }
    }

    fn hash_pattern_bind(&mut self, pat: &Pattern) {
        match pat {
            Pattern::Wildcard(_) => self.tag("pat_wild"),
            Pattern::Ident { name, .. } => {
                self.tag("pat_ident");
                let id = self.bind_var(name);
                self.write_u32(id);
            }
            Pattern::Lit { lit, .. } => {
                self.tag("pat_lit");
                self.hash_lit_shape(lit);
            }
            Pattern::Variant { path, fields, .. } => {
                self.tag("pat_var");
                self.write_usize(path.len());
                for seg in path {
                    self.tag(seg);
                }
                match fields {
                    PatternFields::Unit => self.tag("pf_unit"),
                    PatternFields::Tuple(ps) => {
                        self.tag("pf_tuple");
                        self.write_usize(ps.len());
                        for p in ps {
                            self.hash_pattern_bind(p);
                        }
                    }
                    PatternFields::Struct(fs) => {
                        self.tag("pf_struct");
                        self.write_usize(fs.len());
                        for (fname, p) in fs {
                            self.tag(fname);
                            self.hash_pattern_bind(p);
                        }
                    }
                }
            }
            Pattern::Tuple { elems, .. } => {
                self.tag("pat_tuple");
                self.write_usize(elems.len());
                for p in elems {
                    self.hash_pattern_bind(p);
                }
            }
        }
    }

    fn hash_block(&mut self, block: &Block) {
        self.tag("block");
        self.push_scope();
        self.write_usize(block.stmts.len());
        for stmt in &block.stmts {
            self.hash_stmt(stmt);
        }
        match &block.tail {
            Some(expr) => {
                self.tag("tail_some");
                self.hash_expr(expr);
            }
            None => self.tag("tail_none"),
        }
        self.pop_scope();
    }

    fn hash_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let {
                is_mut,
                pattern,
                ty,
                value,
                ..
            } => {
                self.tag(if *is_mut { "let_mut" } else { "let" });
                if let Some(t) = ty {
                    self.tag("ty_some");
                    self.hash_type(t);
                } else {
                    self.tag("ty_none");
                }
                // Evaluate initializer before binding new pattern names so shadowing resolves accurately.
                self.hash_expr(value);
                self.hash_pattern_bind(pattern);
            }
            Stmt::Assign { target, value, .. } => {
                self.tag("assign");
                self.hash_expr(target);
                self.hash_expr(value);
            }
            Stmt::Return { value, .. } => {
                self.tag("return");
                if let Some(v) = value {
                    self.tag("some");
                    self.hash_expr(v);
                } else {
                    self.tag("none");
                }
            }
            Stmt::While { cond, body, .. } => {
                self.tag("while");
                self.hash_expr(cond);
                self.hash_block(body);
            }
            Stmt::For {
                pattern,
                iter,
                body,
                ..
            } => {
                self.tag("for");
                self.hash_expr(iter);
                self.push_scope();
                self.hash_pattern_bind(pattern);
                self.hash_block(body);
                self.pop_scope();
            }
            Stmt::Break { .. } => self.tag("break"),
            Stmt::Continue { .. } => self.tag("continue"),
            Stmt::Defer { body, .. } => {
                self.tag("defer");
                self.hash_block(body);
            }
            Stmt::Expr { expr, has_semi, .. } => {
                self.tag(if *has_semi { "expr_semi" } else { "expr_nosemi" });
                self.hash_expr(expr);
            }
        }
    }

    fn hash_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Lit { lit, .. } => {
                self.tag("e_lit");
                self.hash_lit_shape(lit);
            }
            Expr::Ident { name, .. } => {
                if let Some(id) = self.lookup_var(name) {
                    self.tag("e_local");
                    self.write_u32(id);
                } else {
                    self.tag("e_global");
                    self.tag(name);
                }
            }
            Expr::Path { segments, .. } => {
                self.tag("e_path");
                self.write_usize(segments.len());
                for seg in segments {
                    self.tag(seg);
                }
            }
            Expr::TaggedStr { tag, parts, .. } => {
                self.tag("e_tagged");
                self.tag(tag);
                self.write_usize(parts.len());
                for p in parts {
                    match p {
                        TaggedInterpPart::Lit(_) => self.tag("tp_lit"),
                        TaggedInterpPart::Expr(e) => {
                            self.tag("tp_expr");
                            self.hash_expr(e);
                        }
                    }
                }
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                self.tag("e_bin");
                let op_tag = match op {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Mod => "%",
                    BinOp::Eq => "==",
                    BinOp::Neq => "!=",
                    BinOp::Lt => "<",
                    BinOp::LtEq => "<=",
                    BinOp::Gt => ">",
                    BinOp::GtEq => ">=",
                    BinOp::And => "&&",
                    BinOp::Or => "||",
                };
                self.tag(op_tag);
                self.hash_expr(lhs);
                self.hash_expr(rhs);
            }
            Expr::Unary { op, expr, .. } => {
                self.tag("e_un");
                self.tag(match op {
                    UnaryOp::Neg => "-",
                    UnaryOp::Not => "!",
                });
                self.hash_expr(expr);
            }
            Expr::Call {
                callee,
                type_args,
                args,
                ..
            } => {
                self.tag("e_call");
                self.hash_expr(callee);
                self.write_usize(type_args.len());
                for t in type_args {
                    self.hash_type(t);
                }
                self.write_usize(args.len());
                for a in args {
                    self.hash_expr(a);
                }
            }
            Expr::MethodCall {
                receiver,
                method,
                type_args,
                args,
                ..
            } => {
                self.tag("e_mcall");
                self.hash_expr(receiver);
                self.tag(method);
                self.write_usize(type_args.len());
                for t in type_args {
                    self.hash_type(t);
                }
                self.write_usize(args.len());
                for a in args {
                    self.hash_expr(a);
                }
            }
            Expr::Field { object, field, .. } => {
                self.tag("e_field");
                self.hash_expr(object);
                self.tag(field);
            }
            Expr::Index { object, index, .. } => {
                self.tag("e_index");
                self.hash_expr(object);
                self.hash_expr(index);
            }
            Expr::Try { expr, .. } => {
                self.tag("e_try");
                self.hash_expr(expr);
            }
            Expr::Range { start, end, .. } => {
                self.tag("e_range");
                self.hash_expr(start);
                self.hash_expr(end);
            }
            Expr::StructLit {
                path,
                type_args,
                fields,
                ..
            } => {
                self.tag("e_struct");
                self.write_usize(path.len());
                for seg in path {
                    self.tag(seg);
                }
                self.write_usize(type_args.len());
                for t in type_args {
                    self.hash_type(t);
                }
                self.write_usize(fields.len());
                for f in fields {
                    self.tag(&f.name);
                    self.hash_expr(&f.value);
                }
            }
            Expr::Tuple { elems, .. } => {
                self.tag("e_tuple");
                self.write_usize(elems.len());
                for e in elems {
                    self.hash_expr(e);
                }
            }
            Expr::List { elems, .. } => {
                self.tag("e_list");
                self.write_usize(elems.len());
                for e in elems {
                    self.hash_expr(e);
                }
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                self.tag("e_if");
                self.hash_expr(cond);
                self.hash_block(then_branch);
                if let Some(el) = else_branch {
                    self.tag("else_some");
                    self.hash_expr(el);
                } else {
                    self.tag("else_none");
                }
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                self.tag("e_match");
                self.hash_expr(scrutinee);
                self.write_usize(arms.len());
                for arm in arms {
                    self.push_scope();
                    self.hash_pattern_bind(&arm.pattern);
                    if let Some(g) = &arm.guard {
                        self.tag("guard_some");
                        self.hash_expr(g);
                    } else {
                        self.tag("guard_none");
                    }
                    self.hash_expr(&arm.body);
                    self.pop_scope();
                }
            }
            Expr::Block(b) => self.hash_block(b),
            Expr::Closure {
                params,
                ret_type,
                body,
                ..
            } => {
                self.tag("e_closure");
                self.push_scope();
                self.write_usize(params.len());
                for p in params {
                    self.hash_type(&p.ty);
                    let id = self.bind_var(&p.name);
                    self.write_u32(id);
                }
                if let Some(rt) = ret_type {
                    self.tag("rt_some");
                    self.hash_type(rt);
                } else {
                    self.tag("rt_none");
                }
                self.hash_block(body);
                self.pop_scope();
            }
            Expr::Decide {
                type_arg,
                context,
                question,
                ..
            } => {
                self.tag("e_decide");
                self.hash_type(type_arg);
                self.hash_expr(context);
                self.hash_expr(question);
            }
            Expr::Answer {
                type_arg,
                context,
                prompt,
                ..
            } => {
                self.tag("e_answer");
                self.hash_type(type_arg);
                self.hash_expr(context);
                self.hash_expr(prompt);
            }
            Expr::Par {
                fields, timeout, ..
            } => {
                self.tag("e_par");
                self.write_usize(fields.len());
                for f in fields {
                    self.tag(&f.name);
                    self.hash_expr(&f.expr);
                }
                if let Some(t) = timeout {
                    self.tag("to_some");
                    self.hash_expr(t);
                } else {
                    self.tag("to_none");
                }
            }
            Expr::ParMap {
                list,
                limit,
                timeout,
                mapper,
                ..
            } => {
                self.tag("e_par_map");
                self.hash_expr(list);
                if let Some(l) = limit {
                    self.tag("lim_some");
                    self.hash_expr(l);
                } else {
                    self.tag("lim_none");
                }
                if let Some(t) = timeout {
                    self.tag("to_some");
                    self.hash_expr(t);
                } else {
                    self.tag("to_none");
                }
                self.hash_expr(mapper);
            }
            Expr::Race {
                branches, timeout, ..
            } => {
                self.tag("e_race");
                self.write_usize(branches.len());
                for b in branches {
                    self.hash_expr(b);
                }
                if let Some(t) = timeout {
                    self.tag("to_some");
                    self.hash_expr(t);
                } else {
                    self.tag("to_none");
                }
            }
        }
    }
}

/// Computes an alpha-invariant structural hash for a function declaration.
/// Function name, attributes, source spans, and exact literal values are ignored;
/// local variables and parameters are alpha-renamed to `v0, v1, ...` so near-duplicate
/// copy-paste functions yield identical hashes.
pub fn structural_hash(fn_decl: &FnDecl) -> u64 {
    let mut h = StructuralHasher::new();
    h.tag("fn");
    h.write_usize(fn_decl.sig.params.len());
    for p in &fn_decl.sig.params {
        h.hash_type(&p.ty);
        let id = h.bind_var(&p.name);
        h.write_u32(id);
    }
    if let Some(rt) = &fn_decl.sig.ret_type {
        h.tag("rt_some");
        h.hash_type(rt);
    } else {
        h.tag("rt_none");
    }
    h.write_usize(fn_decl.sig.requires.len());
    for req in &fn_decl.sig.requires {
        h.hash_expr(req);
    }
    h.write_usize(fn_decl.sig.ensures.len());
    for ens in &fn_decl.sig.ensures {
        h.hash_expr(ens);
    }
    h.hash_block(&fn_decl.body);
    h.hash
}
