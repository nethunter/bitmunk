pub mod arch_check;
pub mod diagnostics;
pub mod manifest;
pub mod typecheck;

use std::path::Path;

use bitmunk_ast::{
    Attribute, Block, Expr, FnDecl, FnSig, ImportDecl, MockArm, Module, Span, TraitDecl, TypeExpr,
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

pub use diagnostics::{Diagnostic, Diagnostics, Severity};
pub use manifest::{
    build_lockfile, compute_dir_merkle_sha256, load_manifest, parse_acorn_bm, parse_acorn_json,
    resolve_dep_dir, sha256_hex, AcornLock, AcornManifest, ArchConfig, DepSpec, LockEntry,
    DEFAULT_MAX_CLONE_STMTS, DEFAULT_MAX_FILE_AST_NODES, DEFAULT_MAX_FILE_LINES,
    DEFAULT_MAX_FN_LINES,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckOptions {
    pub allow_untested: bool,
    pub max_file_lines: Option<usize>,
    pub max_fn_lines: Option<usize>,
    pub max_file_ast_nodes: Option<usize>,
    pub max_clone_stmts: Option<usize>,
    pub check_dead_code: bool,
    pub check_clones: bool,
    pub is_lib: bool,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            allow_untested: false,
            max_file_lines: None,
            max_fn_lines: None,
            max_file_ast_nodes: None,
            max_clone_stmts: None,
            check_dead_code: true,
            check_clones: true,
            is_lib: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CheckedType {
    Int,
    Float,
    Decimal,
    Bool,
    Byte,
    Char,
    Unit,
    Duration,
    Instant,
    Uuid,
    Str,
    Bytes,
    StrBuf,
    ByteBuf,
    Json,
    Interp,
    List(Box<CheckedType>),
    Map(Box<CheckedType>, Box<CheckedType>),
    Set(Box<CheckedType>),
    Option(Box<CheckedType>),
    Result(Box<CheckedType>, Box<CheckedType>),
    Untrusted(Box<CheckedType>),
    Secret(Box<CheckedType>),
    Score {
        min: i64,
        max: i64,
    },
    Decision(Box<CheckedType>),
    Tuple(Vec<CheckedType>),
    Fn {
        params: Vec<CheckedType>,
        ret: Box<CheckedType>,
    },
    Struct {
        name: String,
        args: Vec<CheckedType>,
    },
    Enum {
        name: String,
        args: Vec<CheckedType>,
    },
    Alias {
        name: String,
        target: Box<CheckedType>,
    },
    TypeParam(String),
    Unknown,
    Never,
}

impl CheckedType {
    pub fn display_name(&self) -> String {
        match self {
            CheckedType::Int => "Int".to_string(),
            CheckedType::Float => "Float".to_string(),
            CheckedType::Decimal => "Decimal".to_string(),
            CheckedType::Bool => "Bool".to_string(),
            CheckedType::Byte => "Byte".to_string(),
            CheckedType::Char => "Char".to_string(),
            CheckedType::Unit => "Unit".to_string(),
            CheckedType::Duration => "Duration".to_string(),
            CheckedType::Instant => "Instant".to_string(),
            CheckedType::Uuid => "Uuid".to_string(),
            CheckedType::Str => "Str".to_string(),
            CheckedType::Bytes => "Bytes".to_string(),
            CheckedType::StrBuf => "StrBuf".to_string(),
            CheckedType::ByteBuf => "ByteBuf".to_string(),
            CheckedType::Json => "Json".to_string(),
            CheckedType::Interp => "Interp".to_string(),
            CheckedType::List(t) => format!("List<{}>", t.display_name()),
            CheckedType::Map(k, v) => format!("Map<{}, {}>", k.display_name(), v.display_name()),
            CheckedType::Set(t) => format!("Set<{}>", t.display_name()),
            CheckedType::Option(t) => format!("Option<{}>", t.display_name()),
            CheckedType::Result(ok, err) => {
                format!("Result<{}, {}>", ok.display_name(), err.display_name())
            }
            CheckedType::Untrusted(t) => format!("Untrusted<{}>", t.display_name()),
            CheckedType::Secret(t) => format!("Secret<{}>", t.display_name()),
            CheckedType::Score { min, max } => format!("Score<{min}, {max}>"),
            CheckedType::Decision(t) => format!("Decision<{}>", t.display_name()),
            CheckedType::Tuple(elems) => {
                let inner = elems
                    .iter()
                    .map(|e| e.display_name())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("({inner})")
            }
            CheckedType::Fn { params, ret } => {
                let ps = params
                    .iter()
                    .map(|p| p.display_name())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("fn({ps}) -> {}", ret.display_name())
            }
            CheckedType::Struct { name, args } | CheckedType::Enum { name, args } => {
                if args.is_empty() {
                    name.clone()
                } else {
                    let inner = args
                        .iter()
                        .map(|a| a.display_name())
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("{name}<{inner}>")
                }
            }
            CheckedType::Alias { name, .. } => name.clone(),
            CheckedType::TypeParam(n) => n.clone(),
            CheckedType::Unknown => "Unknown".to_string(),
            CheckedType::Never => "Never".to_string(),
        }
    }

    pub fn mangled_name(&self) -> String {
        match self {
            CheckedType::Int => "Int".to_string(),
            CheckedType::Float => "Float".to_string(),
            CheckedType::Decimal => "Decimal".to_string(),
            CheckedType::Bool => "Bool".to_string(),
            CheckedType::Byte => "Byte".to_string(),
            CheckedType::Char => "Char".to_string(),
            CheckedType::Unit => "Unit".to_string(),
            CheckedType::Duration => "Duration".to_string(),
            CheckedType::Instant => "Instant".to_string(),
            CheckedType::Uuid => "Uuid".to_string(),
            CheckedType::Str => "Str".to_string(),
            CheckedType::Bytes => "Bytes".to_string(),
            CheckedType::StrBuf => "StrBuf".to_string(),
            CheckedType::ByteBuf => "ByteBuf".to_string(),
            CheckedType::Json => "Json".to_string(),
            CheckedType::Interp => "Interp".to_string(),
            CheckedType::List(t) => format!("List__{}", t.mangled_name()),
            CheckedType::Map(k, v) => format!("Map__{}_{}", k.mangled_name(), v.mangled_name()),
            CheckedType::Set(t) => format!("Set__{}", t.mangled_name()),
            CheckedType::Option(t) => format!("Option__{}", t.mangled_name()),
            CheckedType::Result(ok, err) => {
                format!("Result__{}_{}", ok.mangled_name(), err.mangled_name())
            }
            CheckedType::Untrusted(t) => format!("Untrusted__{}", t.mangled_name()),
            CheckedType::Secret(t) => format!("Secret__{}", t.mangled_name()),
            CheckedType::Score { min, max } => {
                let mn = if *min < 0 {
                    format!("n{}", min.unsigned_abs())
                } else {
                    min.to_string()
                };
                let mx = if *max < 0 {
                    format!("n{}", max.unsigned_abs())
                } else {
                    max.to_string()
                };
                format!("Score__{mn}_{mx}")
            }
            CheckedType::Decision(t) => format!("Decision__{}", t.mangled_name()),
            CheckedType::Tuple(elems) => {
                let parts = elems
                    .iter()
                    .map(|e| e.mangled_name())
                    .collect::<Vec<_>>()
                    .join("_");
                format!("Tuple__{parts}")
            }
            CheckedType::Fn { params, ret } => {
                let ps = params
                    .iter()
                    .map(|p| p.mangled_name())
                    .collect::<Vec<_>>()
                    .join("_");
                format!("Fn__{ps}__{}", ret.mangled_name())
            }
            CheckedType::Struct { name, args } | CheckedType::Enum { name, args } => {
                if args.is_empty() {
                    sanitize_ident(name)
                } else {
                    let parts = args
                        .iter()
                        .map(|a| a.mangled_name())
                        .collect::<Vec<_>>()
                        .join("_");
                    format!("{}__{parts}", sanitize_ident(name))
                }
            }
            CheckedType::Alias { name, .. } => sanitize_ident(name),
            CheckedType::TypeParam(n) => sanitize_ident(n),
            CheckedType::Unknown => "Unknown".to_string(),
            CheckedType::Never => "Never".to_string(),
        }
    }

    pub fn peel_alias(&self) -> &CheckedType {
        match self {
            CheckedType::Alias { target, .. } => target.peel_alias(),
            other => other,
        }
    }

    pub fn is_untrusted(&self) -> bool {
        matches!(self.peel_alias(), CheckedType::Untrusted(_))
    }

    pub fn is_secret(&self) -> bool {
        matches!(self.peel_alias(), CheckedType::Secret(_))
    }

    pub fn is_must_use(&self) -> bool {
        !matches!(
            self.peel_alias(),
            CheckedType::Unit | CheckedType::Unknown | CheckedType::Never
        )
    }

    pub fn is_error_or_option(&self) -> bool {
        matches!(
            self.peel_alias(),
            CheckedType::Result(_, _) | CheckedType::Option(_)
        )
    }

    pub fn is_numeric(&self) -> bool {
        matches!(
            self.peel_alias(),
            CheckedType::Int | CheckedType::Float | CheckedType::Decimal | CheckedType::Byte
        )
    }
}

pub fn sanitize_ident(s: &str) -> String {
    s.replace("::", "__").replace('.', "_")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckedField {
    pub name: String,
    pub ty: CheckedType,
    pub raw_ty: TypeExpr,
    pub is_pub: bool,
    pub is_boxed: bool,
    pub desc: Option<String>,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckedVariant {
    pub name: String,
    pub desc: Option<String>,
    pub fields: Vec<CheckedField>,
    pub is_tuple: bool,
    pub is_struct: bool,
    pub has_boxed_field: bool,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckedStruct {
    pub name: String,
    pub base_name: String,
    pub module: String,
    pub file: String,
    pub is_pub: bool,
    pub type_params: Vec<String>,
    pub type_args: Vec<CheckedType>,
    pub fields: Vec<CheckedField>,
    pub where_clause: Option<Expr>,
    pub desc: Option<String>,
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckedEnum {
    pub name: String,
    pub base_name: String,
    pub module: String,
    pub file: String,
    pub is_pub: bool,
    pub is_recursive: bool,
    pub is_finite_decide_type: bool,
    pub type_params: Vec<String>,
    pub type_args: Vec<CheckedType>,
    pub variants: Vec<CheckedVariant>,
    pub where_clause: Option<Expr>,
    pub desc: Option<String>,
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckedTypeAlias {
    pub name: String,
    pub module: String,
    pub file: String,
    pub is_pub: bool,
    pub type_params: Vec<String>,
    pub target: CheckedType,
    pub raw_target: TypeExpr,
    pub where_clause: Option<Expr>,
    pub attrs: Vec<Attribute>,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckedParam {
    pub name: String,
    pub ty: CheckedType,
    pub raw_ty: TypeExpr,
    pub is_self: bool,
    pub span: Span,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckedFunction {
    pub name: String,
    pub base_name: String,
    pub qualified_name: String,
    pub module: String,
    pub file: String,
    pub is_pub: bool,
    pub is_extern: bool,
    pub extern_abi: Option<String>,
    pub is_method: bool,
    pub owner_type: Option<String>,
    pub trait_name: Option<String>,
    pub type_params: Vec<String>,
    pub type_args: Vec<CheckedType>,
    pub params: Vec<CheckedParam>,
    pub ret_type: CheckedType,
    pub raw_ret_type: Option<TypeExpr>,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub uses_caps: Vec<String>,
    pub attrs: Vec<Attribute>,
    pub structural_hash: u64,
    pub ast: Option<FnDecl>,
    pub extern_sig: Option<FnSig>,
    pub span: Span,
    pub end_line: u32,
    pub line_count: usize,
    pub calls: Vec<String>,
    pub called_by_tests: bool,
    pub reachable_from_main: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckedTest {
    pub name: String,
    pub module: String,
    pub file: String,
    pub is_live_ai: bool,
    pub attrs: Vec<Attribute>,
    pub mocks: Vec<MockArm>,
    pub body: Block,
    pub ast: TestDeclAlias,
    pub span: Span,
    pub uses_caps: Vec<String>,
}

pub type TestDeclAlias = bitmunk_ast::TestDecl;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckedModule {
    pub name: String,
    pub package: Option<String>,
    pub is_external_dep: bool,
    pub file: String,
    pub file_id: u32,
    pub line_count: usize,
    pub ast_node_count: usize,
    pub uses_caps: Vec<String>,
    pub imports: Vec<ImportDecl>,
    pub merkle_sha256: String,
    pub ast: Module,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CovSiteInfo {
    pub id: u64,
    pub kind: String,
    pub label: String,
    pub module: String,
    pub fn_name: String,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolEntry {
    pub qualified_name: String,
    pub kind: String,
    pub module: String,
    pub file: String,
    pub line: u32,
    pub end_line: u32,
    pub signature: String,
    pub merkle_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structural_hash: Option<u64>,
    pub calls: Vec<String>,
    pub callers: Vec<String>,
    pub uses_caps: Vec<String>,
    pub is_pub: bool,
    pub is_tested: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SymbolMap {
    pub root_merkle_sha256: String,
    pub modules: IndexMap<String, String>,
    pub symbols: IndexMap<String, SymbolEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckedProgram {
    pub manifest: Option<AcornManifest>,
    pub modules: Vec<CheckedModule>,
    pub structs: IndexMap<String, CheckedStruct>,
    pub enums: IndexMap<String, CheckedEnum>,
    pub type_aliases: IndexMap<String, CheckedTypeAlias>,
    pub traits: IndexMap<String, TraitDecl>,
    pub functions: IndexMap<String, CheckedFunction>,
    pub tests: Vec<CheckedTest>,
    pub uses_ai: bool,
    pub symbol_map: SymbolMap,
    pub cov_sites: Vec<CovSiteInfo>,
    pub diagnostics: Vec<Diagnostic>,
}

impl CheckedProgram {
    pub fn empty(diagnostics: Vec<Diagnostic>) -> Self {
        Self {
            manifest: None,
            modules: Vec::new(),
            structs: IndexMap::new(),
            enums: IndexMap::new(),
            type_aliases: IndexMap::new(),
            traits: IndexMap::new(),
            functions: IndexMap::new(),
            tests: Vec::new(),
            uses_ai: false,
            symbol_map: SymbolMap::default(),
            cov_sites: Vec::new(),
            diagnostics,
        }
    }

    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(|d| d.is_error())
    }

    pub fn has_error_code(&self, code: &str) -> bool {
        self.diagnostics.iter().any(|d| d.code == code)
    }

    pub fn diagnostics_json(&self) -> String {
        serde_json::to_string_pretty(&self.diagnostics).unwrap_or_else(|_| "[]".to_string())
    }

    pub fn symbol_map_json(&self) -> String {
        serde_json::to_string_pretty(&self.symbol_map).unwrap_or_else(|_| "{}".to_string())
    }
}

pub fn check_source(src: &str, file_name: &str, opts: &CheckOptions) -> CheckedProgram {
    arch_check::check_single_source(src, file_name, opts)
}

pub fn check_file(path: &Path, opts: &CheckOptions) -> CheckedProgram {
    arch_check::load_and_check_project(path, opts)
}

pub fn check_project(path: &Path, opts: &CheckOptions) -> CheckedProgram {
    arch_check::load_and_check_project(path, opts)
}
