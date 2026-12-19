use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::ast::*;
use crate::parser::parse_module;

#[derive(Debug, Clone)]
pub struct StructField {
    pub name: String,
    pub ty: Ty,
}

#[derive(Debug, Clone)]
pub struct StructInfo {
    pub name: String,
    pub fields: Vec<StructField>,
}

#[derive(Debug, Clone)]
pub struct VariantField {
    pub ty: Ty,
    pub is_boxed: bool,
}

#[derive(Debug, Clone)]
pub struct VariantInfo {
    pub name: String,
    pub fields: Vec<VariantField>,
}

#[derive(Debug, Clone)]
pub struct EnumInfo {
    pub name: String,
    pub variants: Vec<VariantInfo>,
}

#[derive(Debug, Clone)]
pub struct FnInfo {
    pub name: String,
    pub params: Vec<(String, Ty)>,
    pub ret_ty: Ty,
    pub body: Block,
}

#[derive(Debug, Clone)]
pub struct Program {
    pub structs: Vec<StructInfo>,
    pub struct_idx: HashMap<String, usize>,
    pub enums: Vec<EnumInfo>,
    pub enum_idx: HashMap<String, usize>,
    pub fns: Vec<FnInfo>,
    pub fn_idx: HashMap<String, usize>,
}

pub fn load_program(path: &Path) -> Result<Program, String> {
    let (src_dir, entry) = if path.is_file() {
        let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        (dir, path.to_path_buf())
    } else {
        let dir = path.join("src");
        let main_bm = dir.join("main.bm");
        if !main_bm.is_file() {
            return Err(format!("missing entry module `{}`", main_bm.display()));
        }
        (dir, main_bm)
    };

    let mut visited = HashSet::new();
    let mut modules = Vec::new();
    load_dfs(&src_dir, &entry, &mut visited, &mut modules)?;
    build_program(modules)
}

pub fn load_source(src: &str, file: &str) -> Result<Program, String> {
    let m = parse_module(src, file)?;
    build_program(vec![m])
}

fn load_dfs(
    src_dir: &Path,
    file: &Path,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<Module>,
) -> Result<(), String> {
    let canon = fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    if !visited.insert(canon) {
        return Ok(());
    }
    let label = file.to_string_lossy().to_string();
    let src = fs::read_to_string(file).map_err(|e| format!("failed to read `{label}`: {e}"))?;
    let module = parse_module(&src, &label)?;
    for imp in &module.imports {
        let short = imp.rsplit("::").next().unwrap_or(imp);
        let imp_file = src_dir.join(format!("{short}.bm"));
        if imp_file.is_file() {
            load_dfs(src_dir, &imp_file, visited, out)?;
        } else {
            return Err(format!(
                "{label}: cannot resolve import `{imp}` (expected `{}`)",
                imp_file.display()
            ));
        }
    }
    out.push(module);
    Ok(())
}

fn build_program(modules: Vec<Module>) -> Result<Program, String> {
    let mut struct_names = HashSet::new();
    let mut enum_names = HashSet::new();
    for m in &modules {
        for s in &m.structs {
            struct_names.insert(s.name.clone());
        }
        for e in &m.enums {
            enum_names.insert(e.name.clone());
        }
    }

    let mut structs = Vec::new();
    let mut struct_idx = HashMap::new();
    let mut enums = Vec::new();
    let mut enum_idx = HashMap::new();
    let mut fns = Vec::new();
    let mut fn_idx = HashMap::new();

    for m in modules {
        for s in m.structs {
            if struct_idx.contains_key(&s.name) {
                continue;
            }
            let fields = s
                .fields
                .iter()
                .map(|f| StructField {
                    name: f.name.clone(),
                    ty: resolve_ty(&f.ty, &struct_names, &enum_names),
                })
                .collect();
            struct_idx.insert(s.name.clone(), structs.len());
            structs.push(StructInfo {
                name: s.name,
                fields,
            });
        }

        for e in m.enums {
            if enum_idx.contains_key(&e.name) {
                continue;
            }
            let variants = e
                .variants
                .iter()
                .map(|v| VariantInfo {
                    name: v.name.clone(),
                    fields: v
                        .fields
                        .iter()
                        .map(|te| VariantField {
                            ty: resolve_ty(te, &struct_names, &enum_names),
                            is_boxed: false,
                        })
                        .collect(),
                })
                .collect();
            enum_idx.insert(e.name.clone(), enums.len());
            enums.push(EnumInfo {
                name: e.name,
                variants,
            });
        }

        for f in m.fns {
            if fn_idx.contains_key(&f.name) {
                continue;
            }
            let params = f
                .params
                .iter()
                .map(|p| (p.name.clone(), resolve_ty(&p.ty, &struct_names, &enum_names)))
                .collect();
            let ret_ty = f
                .ret_ty
                .as_ref()
                .map(|te| resolve_ty(te, &struct_names, &enum_names))
                .unwrap_or(Ty::Unit);
            fn_idx.insert(f.name.clone(), fns.len());
            fns.push(FnInfo {
                name: f.name,
                params,
                ret_ty,
                body: f.body,
            });
        }
    }

    let mut prog = Program {
        structs,
        struct_idx,
        enums,
        enum_idx,
        fns,
        fn_idx,
    };
    detect_recursive_enums(&mut prog);
    Ok(prog)
}

pub fn resolve_ty(
    te: &TypeExpr,
    structs: &HashSet<String>,
    enums: &HashSet<String>,
) -> Ty {
    match te.name.as_str() {
        "Int" | "i64" => Ty::Int,
        "Bool" => Ty::Bool,
        "Str" => Ty::Str,
        "StrBuf" => Ty::StrBuf,
        "Unit" => Ty::Unit,
        "List" => {
            let inner = te
                .args
                .first()
                .map(|a| resolve_ty(a, structs, enums))
                .unwrap_or(Ty::Int);
            Ty::List(Box::new(inner))
        }
        "Option" => {
            let inner = te
                .args
                .first()
                .map(|a| resolve_ty(a, structs, enums))
                .unwrap_or(Ty::Str);
            Ty::Option(Box::new(inner))
        }
        "Result" => {
            let ok = te
                .args
                .first()
                .map(|a| resolve_ty(a, structs, enums))
                .unwrap_or(Ty::Unit);
            let err = te
                .args
                .get(1)
                .map(|a| resolve_ty(a, structs, enums))
                .unwrap_or(Ty::Str);
            Ty::Result(Box::new(ok), Box::new(err))
        }
        other => {
            if enums.contains(other) {
                Ty::Enum(other.to_string())
            } else if structs.contains(other) {
                Ty::Struct(other.to_string())
            } else {
                Ty::Struct(other.to_string())
            }
        }
    }
}

fn detect_recursive_enums(prog: &mut Program) {
    let struct_fields: HashMap<String, Vec<Ty>> = prog
        .structs
        .iter()
        .map(|s| (s.name.clone(), s.fields.iter().map(|f| f.ty.clone()).collect()))
        .collect();
    let enum_fields: HashMap<String, Vec<Vec<Ty>>> = prog
        .enums
        .iter()
        .map(|e| {
            (
                e.name.clone(),
                e.variants
                    .iter()
                    .map(|v| v.fields.iter().map(|f| f.ty.clone()).collect())
                    .collect(),
            )
        })
        .collect();

    for en in &mut prog.enums {
        let target = en.name.clone();
        for v in &mut en.variants {
            for f in &mut v.fields {
                let mut seen = HashSet::new();
                if type_reaches_enum(&f.ty, &target, &struct_fields, &enum_fields, &mut seen) {
                    f.is_boxed = true;
                }
            }
        }
    }
}

fn type_reaches_enum(
    ty: &Ty,
    target: &str,
    structs: &HashMap<String, Vec<Ty>>,
    enums: &HashMap<String, Vec<Vec<Ty>>>,
    seen: &mut HashSet<String>,
) -> bool {
    match ty {
        Ty::Enum(n) => {
            if n == target {
                return true;
            }
            if !seen.insert(format!("E:{n}")) {
                return false;
            }
            if let Some(vars) = enums.get(n) {
                for fields in vars {
                    for f in fields {
                        if type_reaches_enum(f, target, structs, enums, seen) {
                            return true;
                        }
                    }
                }
            }
            false
        }
        Ty::Struct(n) => {
            if !seen.insert(format!("S:{n}")) {
                return false;
            }
            if let Some(fields) = structs.get(n) {
                for f in fields {
                    if type_reaches_enum(f, target, structs, enums, seen) {
                        return true;
                    }
                }
            }
            false
        }
        Ty::Option(inner) => type_reaches_enum(inner, target, structs, enums, seen),
        Ty::Result(ok, err) => {
            type_reaches_enum(ok, target, structs, enums, seen)
                || type_reaches_enum(err, target, structs, enums, seen)
        }
        // List<T> lowers to BmList* (heap pointer), breaking C struct value cycles.
        _ => false,
    }
}
