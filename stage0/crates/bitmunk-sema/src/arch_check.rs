use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use bitmunk_ast::{
    Block, Expr, FnDecl, ImportDecl, Item, LexError, Literal, Module, ParseError, Stmt,
};
use indexmap::IndexMap;

use crate::diagnostics::{Diagnostic, Diagnostics};
use crate::manifest::{load_manifest, resolve_dep_dir, sha256_hex, AcornManifest, DepSpec};
use crate::typecheck;
use crate::{
    CheckOptions, CheckedFunction, CheckedModule, CheckedProgram, SymbolEntry, SymbolMap,
};

const DOT_ESCAPE: &str = "__BM_DOT__";

pub(crate) fn check_single_source(
    src: &str,
    file_name: &str,
    opts: &CheckOptions,
) -> CheckedProgram {
    let mut diags = Diagnostics::new();
    let module = match parse_bitmunk_source(src, file_name, 0, &mut diags) {
        Some(m) => m,
        None => return CheckedProgram::empty(diags.into_vec()),
    };

    let mod_name = module
        .header
        .as_ref()
        .map(|h| h.path.join("::"))
        .unwrap_or_else(|| {
            Path::new(file_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("main")
                .to_string()
        });
    let uses_caps = module
        .header
        .as_ref()
        .map(|h| h.uses.iter().map(|c| c.name.clone()).collect())
        .unwrap_or_default();
    let imports: Vec<ImportDecl> = module
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Import(imp) => Some(imp.clone()),
            _ => None,
        })
        .collect();

    let checked_mod = CheckedModule {
        name: mod_name,
        package: None,
        is_external_dep: false,
        file: file_name.to_string(),
        file_id: 0,
        line_count: count_lines(src),
        ast_node_count: count_ast_nodes(&module),
        uses_caps,
        imports,
        merkle_sha256: sha256_hex(src.as_bytes()),
        ast: module,
    };

    let mut raw_sources = HashMap::new();
    raw_sources.insert(file_name.to_string(), src.to_string());

    finish_check(None, vec![checked_mod], &raw_sources, &HashMap::new(), opts, diags)
}

pub(crate) fn load_and_check_project(path: &Path, opts: &CheckOptions) -> CheckedProgram {
    if path.is_file() {
        let label = path.to_string_lossy().to_string();
        match fs::read_to_string(path) {
            Ok(src) => return check_single_source(&src, &label, opts),
            Err(e) => {
                return CheckedProgram::empty(vec![Diagnostic::error(
                    "E_IO_ERROR",
                    format!("failed to read `{label}`: {e}"),
                    label,
                    1,
                    1,
                )]);
            }
        }
    }

    let mut diags = Diagnostics::new();
    let manifest = match load_manifest(path) {
        Ok(m) => m,
        Err(errs) => {
            diags.extend(errs);
            None
        }
    };

    let mut dep_map: HashMap<String, DepSpec> = HashMap::new();
    if let Some(ref m) = manifest {
        for dep in &m.deps {
            dep_map.insert(dep.name.clone(), dep.clone());
        }
    }

    let root_file = find_root_module(path, opts.is_lib);
    let Some(root_file) = root_file else {
        diags.error(
            "E_MODULE_NOT_FOUND",
            format!("no root module found under `{}` (expected src/main.bm or src/lib.bm)", path.display()),
            path.to_string_lossy().to_string(),
            1,
            1,
        );
        return CheckedProgram::empty(diags.into_vec());
    };

    let mut loader = ProjectLoader {
        root_dir: path.to_path_buf(),
        dep_map: dep_map.clone(),
        modules: Vec::new(),
        raw_sources: HashMap::new(),
        loaded_paths: HashMap::new(),
        visiting: Vec::new(),
        visiting_set: HashSet::new(),
        visited: HashSet::new(),
        next_file_id: 0,
        diags: &mut diags,
    };

    let root_mod_name = root_file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("main")
        .to_string();
    loader.load_module(&root_file, &root_mod_name, None, false);

    // Check for orphan `.bm` files in `<root_dir>/src/`
    let src_dir = path.join("src");
    if src_dir.is_dir() {
        let mut all_bm_files = Vec::new();
        collect_bm_files(&src_dir, &mut all_bm_files);
        all_bm_files.sort();
        for bm in all_bm_files {
            let canon = fs::canonicalize(&bm).unwrap_or_else(|_| bm.clone());
            if !loader.loaded_paths.contains_key(&canon) {
                loader.diags.push(
                    Diagnostic::error(
                        "E_ORPHAN_MODULE",
                        format!("module file `{}` is not imported from the root module", bm.display()),
                        bm.to_string_lossy().to_string(),
                        1,
                        1,
                    )
                    .with_invariant("Every .bm file in src/ must be reachable from the root module import DAG.")
                    .with_fix_hint("Import this module from src/main.bm (or another reachable module), or delete the dead file."),
                );
            }
        }
    }

    let modules = loader.modules;
    let raw_sources = loader.raw_sources;
    finish_check(manifest, modules, &raw_sources, &dep_map, opts, diags)
}

struct ProjectLoader<'a> {
    root_dir: PathBuf,
    dep_map: HashMap<String, DepSpec>,
    modules: Vec<CheckedModule>,
    raw_sources: HashMap<String, String>,
    loaded_paths: HashMap<PathBuf, String>,
    visiting: Vec<String>,
    visiting_set: HashSet<PathBuf>,
    visited: HashSet<PathBuf>,
    next_file_id: u32,
    diags: &'a mut Diagnostics,
}

impl<'a> ProjectLoader<'a> {
    fn load_module(
        &mut self,
        file_path: &Path,
        fallback_name: &str,
        package: Option<String>,
        is_external_dep: bool,
    ) {
        let canon = fs::canonicalize(file_path).unwrap_or_else(|_| file_path.to_path_buf());
        if self.visiting_set.contains(&canon) {
            let cycle = format!("{} -> {}", self.visiting.join(" -> "), fallback_name);
            self.diags.push(
                Diagnostic::error(
                    "E_IMPORT_CYCLE",
                    format!("cyclic module import detected: {cycle}"),
                    file_path.to_string_lossy().to_string(),
                    1,
                    1,
                )
                .with_invariant("Module import graph must be a strict DAG (acyclic).")
                .with_fix_hint("Extract shared types/functions into a lower-level module imported by both."),
            );
            return;
        }
        if self.visited.contains(&canon) {
            return;
        }

        let label = file_path.to_string_lossy().to_string();
        let src = match fs::read_to_string(file_path) {
            Ok(s) => s,
            Err(e) => {
                self.diags.error(
                    "E_MODULE_NOT_FOUND",
                    format!("failed to read module `{label}`: {e}"),
                    label,
                    1,
                    1,
                );
                return;
            }
        };

        let file_id = self.next_file_id;
        self.next_file_id += 1;
        let module = match parse_bitmunk_source(&src, &label, file_id, self.diags) {
            Some(m) => m,
            None => {
                self.visited.insert(canon.clone());
                self.loaded_paths.insert(canon, fallback_name.to_string());
                return;
            }
        };

        let mod_name = module
            .header
            .as_ref()
            .map(|h| h.path.join("::"))
            .unwrap_or_else(|| fallback_name.to_string());
        let uses_caps: Vec<String> = module
            .header
            .as_ref()
            .map(|h| h.uses.iter().map(|c| c.name.clone()).collect())
            .unwrap_or_default();
        let imports: Vec<ImportDecl> = module
            .items
            .iter()
            .filter_map(|it| match it {
                Item::Import(imp) => Some(imp.clone()),
                _ => None,
            })
            .collect();

        self.visiting_set.insert(canon.clone());
        self.visiting.push(mod_name.clone());
        self.loaded_paths.insert(canon.clone(), mod_name.clone());

        // Resolve imports depth-first for cycle detection & topological ordering.
        for imp in &imports {
            if imp.path.first().map(|s| s.as_str()) == Some("std") {
                continue;
            }
            if let Some((target_path, target_pkg, target_is_dep, target_name)) =
                self.resolve_import_path(imp, file_path, package.as_deref())
            {
                self.load_module(&target_path, &target_name, target_pkg, target_is_dep);
            } else {
                self.diags.error(
                    "E_MODULE_NOT_FOUND",
                    format!("cannot resolve import `{}`", imp.path.join("::")),
                    label.clone(),
                    imp.span.line,
                    imp.span.col,
                );
            }
        }

        self.visiting.pop();
        self.visiting_set.remove(&canon);
        self.visited.insert(canon);

        self.raw_sources.insert(label.clone(), src.clone());
        self.modules.push(CheckedModule {
            name: mod_name,
            package,
            is_external_dep,
            file: label,
            file_id,
            line_count: count_lines(&src),
            ast_node_count: count_ast_nodes(&module),
            uses_caps,
            imports,
            merkle_sha256: sha256_hex(src.as_bytes()),
            ast: module,
        });
    }

    fn resolve_import_path(
        &self,
        imp: &ImportDecl,
        current_file: &Path,
        current_pkg: Option<&str>,
    ) -> Option<(PathBuf, Option<String>, bool, String)> {
        if imp.path.is_empty() {
            return None;
        }
        // Cross-package import: `import dep::mod_name;`
        if imp.path.len() >= 2 {
            if let Some(dep) = self.dep_map.get(&imp.path[0]) {
                if let Some(ref rel_dir) = dep.path {
                    let dep_root = resolve_dep_dir(&self.root_dir, rel_dir);
                    let rest = &imp.path[1..];
                    let cand1 = dep_root.join("src").join(format!("{}.bm", rest.join("/")));
                    if cand1.is_file() {
                        return Some((
                            cand1,
                            Some(dep.name.clone()),
                            true,
                            imp.path.join("::"),
                        ));
                    }
                    let cand2 = dep_root.join(format!("{}.bm", rest.join("/")));
                    if cand2.is_file() {
                        return Some((
                            cand2,
                            Some(dep.name.clone()),
                            true,
                            imp.path.join("::"),
                        ));
                    }
                }
                return None;
            }
        }

        // Intra-package import relative to current package's src/ or current directory.
        let joined = imp.path.join("/");
        let pkg_src_root = current_file
            .parent()
            .and_then(|p| {
                if p.ends_with("src") {
                    Some(p.to_path_buf())
                } else {
                    Some(self.root_dir.join("src"))
                }
            })
            .unwrap_or_else(|| self.root_dir.join("src"));

        let cand_src = pkg_src_root.join(format!("{joined}.bm"));
        if cand_src.is_file() {
            return Some((
                cand_src,
                current_pkg.map(|s| s.to_string()),
                current_pkg.is_some(),
                imp.path.join("::"),
            ));
        }

        if let Some(parent) = current_file.parent() {
            let cand_local = parent.join(format!("{joined}.bm"));
            if cand_local.is_file() {
                return Some((
                    cand_local,
                    current_pkg.map(|s| s.to_string()),
                    current_pkg.is_some(),
                    imp.path.join("::"),
                ));
            }
        }

        let cand_sub = pkg_src_root.join(&joined).join("mod.bm");
        if cand_sub.is_file() {
            return Some((
                cand_sub,
                current_pkg.map(|s| s.to_string()),
                current_pkg.is_some(),
                imp.path.join("::"),
            ));
        }

        None
    }
}

fn finish_check(
    manifest: Option<AcornManifest>,
    modules: Vec<CheckedModule>,
    raw_sources: &HashMap<String, String>,
    dep_map: &HashMap<String, DepSpec>,
    opts: &CheckOptions,
    mut diags: Diagnostics,
) -> CheckedProgram {
    let arch = manifest
        .as_ref()
        .map(|m| m.arch.clone())
        .unwrap_or_default();
    let max_file_lines = opts.max_file_lines.unwrap_or(arch.max_file_lines);
    let max_fn_lines = opts.max_fn_lines.unwrap_or(arch.max_fn_lines);
    let max_file_ast_nodes = opts.max_file_ast_nodes.unwrap_or(arch.max_file_ast_nodes);
    let max_clone_stmts = opts.max_clone_stmts.unwrap_or(arch.max_clone_stmts);

    // 1. Check module budgets, stubs, clones, tautological tests, and dep capability ceilings.
    let mut clone_buckets: HashMap<u64, Vec<(String, String, u32, u32)>> = HashMap::new();

    for m in &modules {
        // File line budget
        if m.line_count > max_file_lines {
            diags.push(
                Diagnostic::error(
                    "E_BUDGET_EXCEEDED",
                    format!(
                        "file `{}` has {} lines, exceeding budget of {max_file_lines}",
                        m.file, m.line_count
                    ),
                    &m.file,
                    1,
                    1,
                )
                .with_invariant("Modules must stay within architectural line budgets for maintainability.")
                .with_fix_hint("Split cohesive responsibilities into smaller imported modules."),
            );
        }

        // File AST node budget
        if m.ast_node_count > max_file_ast_nodes {
            diags.push(
                Diagnostic::error(
                    "E_BUDGET_EXCEEDED",
                    format!(
                        "file `{}` has {} AST nodes, exceeding budget of {max_file_ast_nodes}",
                        m.file, m.ast_node_count
                    ),
                    &m.file,
                    1,
                    1,
                )
                .with_invariant("Modules must stay within AST complexity budgets."),
            );
        }

        // External dependency capability ceiling
        if m.is_external_dep {
            if let Some(pkg) = &m.package {
                if let Some(dep) = dep_map.get(pkg) {
                    for cap in &m.uses_caps {
                        if !dep.allow_uses.iter().any(|allowed| allowed == cap) {
                            diags.push(
                                Diagnostic::error(
                                    "E_DEP_CAPABILITY_VIOLATION",
                                    format!(
                                        "dependency `{pkg}` module `{}` declares capability `{cap}` which is not allowed by acorn.bm `allow_uses`",
                                        m.name
                                    ),
                                    &m.file,
                                    1,
                                    1,
                                )
                                .with_invariant("External dependencies may only use capabilities explicitly granted in acorn.bm.")
                                .with_fix_hint(format!("Remove `{cap}` from the dependency or add \"{cap}\" to `Dep {{ name: \"{pkg}\", allow_uses: [...] }}`.")),
                            );
                        }
                    }
                    // Also inspect inferred capabilities inside dep AST
                    let used = collect_used_caps_in_module(&m.ast);
                    for (cap, line, col) in used {
                        if !dep.allow_uses.iter().any(|allowed| allowed == &cap) {
                            diags.push(
                                Diagnostic::error(
                                    "E_DEP_CAPABILITY_VIOLATION",
                                    format!(
                                        "dependency `{pkg}` module `{}` uses capability `{cap}` which is not allowed by acorn.bm `allow_uses`",
                                        m.name
                                    ),
                                    &m.file,
                                    line,
                                    col,
                                )
                                .with_invariant("External dependencies cannot exceed granted capabilities."),
                            );
                        }
                    }
                }
            }
        }

        let src_text = raw_sources.get(&m.file).map(|s| s.as_str()).unwrap_or("");
        for item in &m.ast.items {
            match item {
                Item::Fn(f) => {
                    check_fn_arch(f, &m.file, src_text, max_fn_lines, max_clone_stmts, opts.check_clones, &mut clone_buckets, &mut diags);
                }
                Item::Impl(im) => {
                    for f in &im.methods {
                        check_fn_arch(f, &m.file, src_text, max_fn_lines, max_clone_stmts, opts.check_clones, &mut clone_buckets, &mut diags);
                    }
                }
                Item::Test(t) => {
                    check_test_tautology(t, &m.file, &mut diags);
                    check_block_stubs(&t.body, &m.file, &t.name, &mut diags);
                }
                _ => {}
            }
        }
    }

    // Emit duplicate AST clone diagnostics
    if opts.check_clones {
        for entries in clone_buckets.values() {
            if entries.len() >= 2 {
                let first = &entries[0];
                for dup in entries.iter().skip(1) {
                    diags.push(
                        Diagnostic::error(
                            "E_DUPLICATE_AST_CLONE",
                            format!(
                                "function `{}` is a structural AST clone of `{}`",
                                dup.0, first.0
                            ),
                            &dup.1,
                            dup.2,
                            dup.3,
                        )
                        .with_symbol(&dup.0)
                        .with_invariant("Structurally identical functions >= max_clone_stmts statements must be factored into a shared helper.")
                        .with_fix_hint(format!("Extract shared logic between `{}` and `{}` into a single reusable function.", first.0, dup.0)),
                    );
                }
            }
        }
    }

    // 2. Run semantic typechecking
    let mut tc = typecheck::check_modules(&modules, &mut diags);

    // Compute exact line counts for functions using raw source spans where available
    for f in tc.functions.values_mut() {
        if let Some(src) = raw_sources.get(&f.file) {
            if let Some(ref ast) = f.ast {
                let end_line = line_at_byte(src, ast.span.end.saturating_sub(1));
                if end_line >= f.span.line {
                    f.end_line = end_line;
                    f.line_count = (end_line - f.span.line + 1) as usize;
                }
            }
        }
    }

    // 3. Call graph reachability (main + tests)
    let has_main = tc.functions.contains_key("main");
    let mut callers_map: HashMap<String, Vec<String>> = HashMap::new();

    // Collect test root calls
    let mut test_queue: VecDeque<String> = VecDeque::new();
    let mut tested_set: HashSet<String> = HashSet::new();
    for t in &tc.tests {
        let mut calls = Vec::new();
        collect_block_calls(&t.body, &mut calls);
        for c in calls {
            if let Some(target) = resolve_fn_key(&c, &tc.functions) {
                callers_map
                    .entry(target.clone())
                    .or_default()
                    .push(format!("test::{}", t.name));
                if tested_set.insert(target.clone()) {
                    test_queue.push_back(target);
                }
            }
        }
    }
    while let Some(cur) = test_queue.pop_front() {
        let callees = tc
            .functions
            .get(&cur)
            .map(|f| f.calls.clone())
            .unwrap_or_default();
        for c in callees {
            if let Some(target) = resolve_fn_key(&c, &tc.functions) {
                callers_map
                    .entry(target.clone())
                    .or_default()
                    .push(cur.clone());
                if tested_set.insert(target.clone()) {
                    test_queue.push_back(target);
                }
            }
        }
    }

    // Collect main reachability
    let mut main_queue: VecDeque<String> = VecDeque::new();
    let mut main_set: HashSet<String> = HashSet::new();
    if has_main {
        main_set.insert("main".to_string());
        main_queue.push_back("main".to_string());
    } else {
        for (k, f) in &tc.functions {
            if f.is_pub || opts.is_lib {
                if main_set.insert(k.clone()) {
                    main_queue.push_back(k.clone());
                }
            }
        }
    }
    while let Some(cur) = main_queue.pop_front() {
        let callees = tc
            .functions
            .get(&cur)
            .map(|f| f.calls.clone())
            .unwrap_or_default();
        for c in callees {
            if let Some(target) = resolve_fn_key(&c, &tc.functions) {
                if !has_main {
                    // already recorded callers below
                }
                if main_set.insert(target.clone()) {
                    main_queue.push_back(target);
                }
            }
        }
    }

    // Populate reverse callers from all functions
    let fn_callees: Vec<(String, Vec<String>)> = tc
        .functions
        .iter()
        .map(|(k, f)| (k.clone(), f.calls.clone()))
        .collect();
    for (caller, calls) in fn_callees {
        for c in calls {
            if let Some(target) = resolve_fn_key(&c, &tc.functions) {
                callers_map.entry(target).or_default().push(caller.clone());
            }
        }
    }

    // Also count function references that aren't direct calls (e.g. passed as callback)
    let mut referenced_variants: HashSet<(String, String)> = HashSet::new();
    for m in &modules {
        collect_variant_refs_in_module(&m.ast, &mut referenced_variants);
    }

    // Update flags & emit E_STATIC_DEAD_CODE and E_UNTESTED_FUNCTION
    let fn_keys: Vec<String> = tc.functions.keys().cloned().collect();
    for k in fn_keys {
        let (is_extern, is_pub, base_name, file, line, col, attrs, mod_name) = {
            let f = tc.functions.get_mut(&k).unwrap();
            f.called_by_tests = tested_set.contains(&k);
            f.reachable_from_main = main_set.contains(&k);
            (
                f.is_extern,
                f.is_pub,
                f.base_name.clone(),
                f.file.clone(),
                f.span.line,
                f.span.col,
                f.attrs.clone(),
                f.module.clone(),
            )
        };

        let is_main = base_name == "main";
        if is_extern || is_main {
            continue;
        }
        // Skip monomorphized duplicates for untested/dead diagnostics (base fn covers it)
        let f_ref = &tc.functions[&k];
        if !f_ref.type_args.is_empty() {
            continue;
        }

        let is_live = if opts.is_lib {
            is_pub || f_ref.reachable_from_main || f_ref.called_by_tests
        } else if has_main {
            f_ref.reachable_from_main
        } else {
            is_pub || f_ref.called_by_tests
        };

        if opts.check_dead_code && !is_live {
            diags.push(
                Diagnostic::error(
                    "E_STATIC_DEAD_CODE",
                    format!("function `{mod_name}::{k}` is unreachable dead code"),
                    &file,
                    line,
                    col,
                )
                .with_symbol(format!("{mod_name}::{k}"))
                .with_invariant("All non-main functions must be reachable from main (or exported/tested in library mode).")
                .with_fix_hint("Call this function from main, mark it `pub` in a library crate, or remove it."),
            );
        }

        let allow_untested = opts.allow_untested || attrs.iter().any(|a| a.name == "allow_untested");
        if !allow_untested && !f_ref.called_by_tests {
            diags.push(
                Diagnostic::error(
                    "E_UNTESTED_FUNCTION",
                    format!("function `{mod_name}::{k}` is not transitively called by any `test` block"),
                    &file,
                    line,
                    col,
                )
                .with_symbol(format!("{mod_name}::{k}"))
                .with_invariant("Every non-main, non-extern function must be exercised by at least one test.")
                .with_fix_hint(format!("Add a `test` block calling `{base_name}(...)`, or annotate with `@allow_untested`.")),
            );
        }
    }

    // Check dead enum variants (skip finite decide enums, pub enums in lib mode)
    if opts.check_dead_code && has_main && !opts.is_lib {
        let used_in_decide = collect_decide_enum_names(&modules);
        for en in tc.enums.values() {
            if !en.type_args.is_empty() || used_in_decide.contains(&en.base_name) {
                continue;
            }
            for v in &en.variants {
                if !referenced_variants.contains(&(en.base_name.clone(), v.name.clone()))
                    && !referenced_variants.contains(&(String::new(), v.name.clone()))
                {
                    diags.push(
                        Diagnostic::error(
                            "E_STATIC_DEAD_CODE",
                            format!("enum variant `{}::{}` is never constructed or matched", en.base_name, v.name),
                            &en.file,
                            v.span.line,
                            v.span.col,
                        )
                        .with_symbol(format!("{}::{}::{}", en.module, en.base_name, v.name))
                        .with_invariant("Unused enum variants are disallowed in binary builds."),
                    );
                }
            }
        }
    }

    // 4. Build symbol map with Merkle hashes & reverse callers
    let symbol_map = build_symbol_map(&modules, &tc.functions, &tc.structs, &tc.enums, &tc.type_aliases, &tc.tests, &callers_map);

    CheckedProgram {
        manifest,
        modules,
        structs: tc.structs,
        enums: tc.enums,
        type_aliases: tc.type_aliases,
        traits: tc.traits,
        functions: tc.functions,
        tests: tc.tests,
        uses_ai: tc.uses_ai,
        symbol_map,
        cov_sites: tc.cov_sites,
        diagnostics: diags.into_vec(),
    }
}

#[allow(clippy::too_many_arguments)]
fn check_fn_arch(
    f: &FnDecl,
    file: &str,
    src_text: &str,
    max_fn_lines: usize,
    max_clone_stmts: usize,
    check_clones: bool,
    clone_buckets: &mut HashMap<u64, Vec<(String, String, u32, u32)>>,
    diags: &mut Diagnostics,
) {
    let end_line = if !src_text.is_empty() {
        line_at_byte(src_text, f.span.end.saturating_sub(1))
    } else {
        f.span.line
    };
    let line_count = (end_line.saturating_sub(f.span.line) + 1) as usize;
    if line_count > max_fn_lines {
        diags.push(
            Diagnostic::error(
                "E_BUDGET_EXCEEDED",
                format!(
                    "function `{}` spans {line_count} lines, exceeding budget of {max_fn_lines}",
                    f.sig.name
                ),
                file,
                f.span.line,
                f.span.col,
            )
            .with_symbol(&f.sig.name)
            .with_invariant("Functions must stay within the configured line budget.")
            .with_fix_hint("Decompose this function into smaller helper functions."),
        );
    }

    if f.body.stmts.is_empty() && f.body.tail.is_none() {
        diags.push(
            Diagnostic::error(
                "E_STUB_FORBIDDEN",
                format!("function `{}` has an empty stub body", f.sig.name),
                file,
                f.span.line,
                f.span.col,
            )
            .with_symbol(&f.sig.name)
            .with_invariant("Empty functions, todo(), and unimplemented() stubs are forbidden.")
            .with_fix_hint("Provide a complete implementation."),
        );
    } else {
        check_block_stubs(&f.body, file, &f.sig.name, diags);
    }

    if check_clones {
        let stmt_count = count_block_stmts(&f.body);
        if stmt_count >= max_clone_stmts {
            let h = bitmunk_ast::structural_hash(f);
            clone_buckets.entry(h).or_default().push((
                f.sig.name.clone(),
                file.to_string(),
                f.span.line,
                f.span.col,
            ));
        }
    }
}

fn check_block_stubs(block: &Block, file: &str, owner: &str, diags: &mut Diagnostics) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::Return {
                value: Some(value), ..
            }
            | Stmt::Expr { expr: value, .. } => check_expr_stubs(value, file, owner, diags),
            Stmt::While { cond, body, .. } => {
                check_expr_stubs(cond, file, owner, diags);
                check_block_stubs(body, file, owner, diags);
            }
            Stmt::For { iter, body, .. } => {
                check_expr_stubs(iter, file, owner, diags);
                check_block_stubs(body, file, owner, diags);
            }
            Stmt::Defer { body, .. } => check_block_stubs(body, file, owner, diags),
            _ => {}
        }
    }
    if let Some(ref tail) = block.tail {
        check_expr_stubs(tail, file, owner, diags);
    }
}

fn check_expr_stubs(expr: &Expr, file: &str, owner: &str, diags: &mut Diagnostics) {
    match expr {
        Expr::Call {
            callee, args, span, ..
        } => {
            if let Expr::Ident { name, .. } = callee.as_ref() {
                if name == "todo" || name == "unimplemented" {
                    diags.push(
                        Diagnostic::error(
                            "E_STUB_FORBIDDEN",
                            format!("stub call `{name}(...)` is forbidden inside `{owner}`"),
                            file,
                            span.line,
                            span.col,
                        )
                        .with_symbol(owner)
                        .with_invariant("No todo() or unimplemented() stubs are permitted."),
                    );
                }
            }
            for a in args {
                check_expr_stubs(a, file, owner, diags);
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            check_expr_stubs(receiver, file, owner, diags);
            for a in args {
                check_expr_stubs(a, file, owner, diags);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            check_expr_stubs(lhs, file, owner, diags);
            check_expr_stubs(rhs, file, owner, diags);
        }
        Expr::Unary { expr: inner, .. } | Expr::Try { expr: inner, .. } => {
            check_expr_stubs(inner, file, owner, diags);
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            check_expr_stubs(cond, file, owner, diags);
            check_block_stubs(then_branch, file, owner, diags);
            if let Some(el) = else_branch {
                check_expr_stubs(el, file, owner, diags);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            check_expr_stubs(scrutinee, file, owner, diags);
            for arm in arms {
                check_expr_stubs(&arm.body, file, owner, diags);
            }
        }
        Expr::Block(b) => check_block_stubs(b, file, owner, diags),
        Expr::Closure { body, .. } => check_block_stubs(body, file, owner, diags),
        _ => {}
    }
}

fn check_test_tautology(t: &bitmunk_ast::TestDecl, file: &str, diags: &mut Diagnostics) {
    if t.body.stmts.is_empty() && t.body.tail.is_none() {
        diags.push(
            Diagnostic::error(
                "E_TAUTOLOGICAL_TEST",
                format!("test `{}` has an empty body", t.name),
                file,
                t.span.line,
                t.span.col,
            )
            .with_symbol(format!("test::{}", t.name))
            .with_invariant("Tests must contain at least one non-tautological assertion."),
        );
        return;
    }

    let mut check = |e: &Expr| {
        if let Expr::Call {
            callee, args, span, ..
        } = e
        {
            if let Expr::Ident { name, .. } = callee.as_ref() {
                if name == "assert"
                    && args.len() == 1
                    && matches!(
                        args[0],
                        Expr::Lit {
                            lit: Literal::Bool(true),
                            ..
                        }
                    )
                {
                    diags.push(
                        Diagnostic::error(
                            "E_TAUTOLOGICAL_TEST",
                            format!("test `{}` contains tautological `assert(true)`", t.name),
                            file,
                            span.line,
                            span.col,
                        )
                        .with_symbol(format!("test::{}", t.name))
                        .with_invariant("Assertions must verify meaningful behavior, not constants."),
                    );
                }
                if name == "assert_eq" && args.len() == 2 && expr_syntactically_eq(&args[0], &args[1]) {
                    diags.push(
                        Diagnostic::error(
                            "E_TAUTOLOGICAL_TEST",
                            format!("test `{}` contains tautological `assert_eq(x, x)`", t.name),
                            file,
                            span.line,
                            span.col,
                        )
                        .with_symbol(format!("test::{}", t.name)),
                    );
                }
            }
        }
    };

    for stmt in &t.body.stmts {
        if let Stmt::Expr { expr, .. } = stmt {
            check(expr);
        }
    }
    if let Some(ref tail) = t.body.tail {
        check(tail);
    }
}

fn expr_syntactically_eq(a: &Expr, b: &Expr) -> bool {
    match (a, b) {
        (Expr::Lit { lit: l1, .. }, Expr::Lit { lit: l2, .. }) => l1 == l2,
        (Expr::Ident { name: n1, .. }, Expr::Ident { name: n2, .. }) => n1 == n2,
        _ => false,
    }
}

pub(crate) fn parse_bitmunk_source(
    src: &str,
    file_name: &str,
    file_id: u32,
    diags: &mut Diagnostics,
) -> Option<Module> {
    let preprocessed = preprocess_dotted_uses(src);
    match bitmunk_ast::parse(&preprocessed, file_id) {
        Ok(mut module) => {
            if let Some(ref mut header) = module.header {
                for cap in &mut header.uses {
                    if cap.name.contains(DOT_ESCAPE) {
                        cap.name = cap.name.replace(DOT_ESCAPE, ".");
                    }
                }
            }
            Some(module)
        }
        Err(ParseError::Lex(LexError::ProseCommentBanned { span, message })) => {
            diags.push(
                Diagnostic::error(
                    "E_PROSE_COMMENT_BANNED",
                    message,
                    file_name,
                    span.line,
                    span.col,
                )
                .with_invariant("Prose comments (// and /* */) are banned by the Bitmunk grammar.")
                .with_fix_hint("Use structured attributes like `@intent(\"...\")` or `@desc(\"...\")` instead of prose comments."),
            );
            None
        }
        Err(other) => {
            let (line, col) = match &other {
                ParseError::UnexpectedToken { span, .. }
                | ParseError::InvalidSyntax { span, .. } => (span.line, span.col),
                ParseError::Lex(l) => match l {
                    LexError::ProseCommentBanned { span, .. }
                    | LexError::UnterminatedString { span }
                    | LexError::UnterminatedChar { span }
                    | LexError::InvalidEscape { span, .. }
                    | LexError::InvalidNumber { span, .. }
                    | LexError::InvalidDuration { span, .. }
                    | LexError::UnterminatedInterpolation { span }
                    | LexError::UnexpectedChar { span, .. } => (span.line, span.col),
                },
            };
            diags.error(
                "E_PARSE_ERROR",
                format!("parse error: {other}"),
                file_name,
                line,
                col,
            );
            None
        }
    }
}

/// Normalizes dotted capability names inside a leading `module ... uses { ai.decide, secret.expose }`
/// header so `bitmunk-ast` (whose `parse_module_header` expects plain idents) accepts them without
/// shifting line numbers or hiding prose comments (`//`, `/* */`).
fn preprocess_dotted_uses(src: &str) -> String {
    let trimmed = src.trim_start();
    if !trimmed.starts_with("module") {
        return src.to_string();
    }
    let after_kw = &trimmed["module".len()..];
    if !after_kw.starts_with(|c: char| c.is_whitespace()) {
        return src.to_string();
    }
    // Never touch headers containing prose comments before the closing brace.
    let prefix_end = src.len().min(512);
    let head_slice = &src[..prefix_end];
    let Some(uses_rel) = head_slice.find("uses") else {
        return src.to_string();
    };
    let before_uses = &src[..uses_rel];
    if before_uses.contains("//") || before_uses.contains("/*") {
        return src.to_string();
    }
    let rest = &src[uses_rel + 4..];
    let Some(open_rel) = rest.find('{') else {
        return src.to_string();
    };
    let between = &rest[..open_rel];
    if !between.trim().is_empty() {
        return src.to_string();
    }
    let open_abs = uses_rel + 4 + open_rel;
    let Some(close_rel) = src[open_abs + 1..].find('}') else {
        return src.to_string();
    };
    let inner = &src[open_abs + 1..open_abs + 1 + close_rel];
    if inner.contains("//") || inner.contains("/*") {
        return src.to_string();
    }
    if !inner.contains('.') {
        return src.to_string();
    }
    let replaced = inner.replace('.', DOT_ESCAPE);
    let mut out = String::with_capacity(src.len() + replaced.len());
    out.push_str(&src[..open_abs + 1]);
    out.push_str(&replaced);
    out.push_str(&src[open_abs + 1 + close_rel..]);
    out
}

fn find_root_module(dir: &Path, is_lib: bool) -> Option<PathBuf> {
    let main_bm = dir.join("src").join("main.bm");
    let lib_bm = dir.join("src").join("lib.bm");
    let top_main = dir.join("main.bm");
    if is_lib && lib_bm.is_file() {
        return Some(lib_bm);
    }
    if main_bm.is_file() {
        return Some(main_bm);
    }
    if lib_bm.is_file() {
        return Some(lib_bm);
    }
    if top_main.is_file() {
        return Some(top_main);
    }
    None
}

fn collect_bm_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_bm_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("bm") {
            out.push(p);
        }
    }
}

fn count_lines(src: &str) -> usize {
    if src.is_empty() {
        0
    } else {
        src.lines().count()
    }
}

fn line_at_byte(src: &str, byte_idx: usize) -> u32 {
    let clamped = byte_idx.min(src.len());
    src[..clamped].bytes().filter(|&b| b == b'\n').count() as u32 + 1
}

fn count_ast_nodes(module: &Module) -> usize {
    let mut n = 1usize;
    for item in &module.items {
        n += 1;
        match item {
            Item::Fn(f) => n += count_block_nodes(&f.body),
            Item::Impl(im) => {
                for m in &im.methods {
                    n += 1 + count_block_nodes(&m.body);
                }
            }
            Item::Test(t) => n += count_block_nodes(&t.body),
            Item::Struct(s) => n += s.fields.len(),
            Item::Enum(e) => n += e.variants.len(),
            Item::Trait(tr) => n += tr.methods.len(),
            Item::ExternBlock(ex) => n += ex.fns.len(),
            _ => {}
        }
    }
    n
}

fn count_block_stmts(block: &Block) -> usize {
    let mut total = block.stmts.len() + usize::from(block.tail.is_some());
    for s in &block.stmts {
        match s {
            Stmt::While { body, .. } | Stmt::For { body, .. } | Stmt::Defer { body, .. } => {
                total += count_block_stmts(body);
            }
            Stmt::Expr { expr, .. } | Stmt::Let { value: expr, .. } => {
                if let Expr::If {
                    then_branch,
                    else_branch,
                    ..
                } = expr
                {
                    total += count_block_stmts(then_branch);
                    if let Some(el) = else_branch {
                        if let Expr::Block(eb) = el.as_ref() {
                            total += count_block_stmts(eb);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    total
}

fn count_block_nodes(block: &Block) -> usize {
    let mut n = 1usize;
    for s in &block.stmts {
        n += 1;
        match s {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::Return {
                value: Some(value), ..
            }
            | Stmt::Expr { expr: value, .. } => n += count_expr_nodes(value),
            Stmt::While { cond, body, .. } => n += count_expr_nodes(cond) + count_block_nodes(body),
            Stmt::For { iter, body, .. } => n += count_expr_nodes(iter) + count_block_nodes(body),
            Stmt::Defer { body, .. } => n += count_block_nodes(body),
            _ => {}
        }
    }
    if let Some(ref tail) = block.tail {
        n += count_expr_nodes(tail);
    }
    n
}

fn count_expr_nodes(expr: &Expr) -> usize {
    1 + match expr {
        Expr::Binary { lhs, rhs, .. } => count_expr_nodes(lhs) + count_expr_nodes(rhs),
        Expr::Unary { expr: inner, .. } | Expr::Try { expr: inner, .. } => count_expr_nodes(inner),
        Expr::Call { callee, args, .. } => {
            count_expr_nodes(callee) + args.iter().map(count_expr_nodes).sum::<usize>()
        }
        Expr::MethodCall { receiver, args, .. } => {
            count_expr_nodes(receiver) + args.iter().map(count_expr_nodes).sum::<usize>()
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            count_expr_nodes(cond)
                + count_block_nodes(then_branch)
                + else_branch.as_ref().map_or(0, |e| count_expr_nodes(e))
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            count_expr_nodes(scrutinee)
                + arms
                    .iter()
                    .map(|a| 1 + count_expr_nodes(&a.body))
                    .sum::<usize>()
        }
        Expr::Block(b) => count_block_nodes(b),
        Expr::Closure { body, .. } => count_block_nodes(body),
        Expr::Tuple { elems, .. } | Expr::List { elems, .. } => {
            elems.iter().map(count_expr_nodes).sum()
        }
        Expr::StructLit { fields, .. } => fields.iter().map(|f| count_expr_nodes(&f.value)).sum(),
        _ => 0,
    }
}

fn collect_used_caps_in_module(module: &Module) -> Vec<(String, u32, u32)> {
    let mut out = Vec::new();
    for item in &module.items {
        match item {
            Item::Fn(f) => collect_used_caps_block(&f.body, &mut out),
            Item::Impl(im) => {
                for m in &im.methods {
                    collect_used_caps_block(&m.body, &mut out);
                }
            }
            Item::ExternBlock(ex) => {
                out.push(("ffi".to_string(), ex.span.line, ex.span.col));
            }
            _ => {}
        }
    }
    out
}

fn collect_used_caps_block(block: &Block, out: &mut Vec<(String, u32, u32)>) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::Return {
                value: Some(value), ..
            }
            | Stmt::Expr { expr: value, .. } => collect_used_caps_expr(value, out),
            Stmt::While { cond, body, .. } => {
                collect_used_caps_expr(cond, out);
                collect_used_caps_block(body, out);
            }
            Stmt::For { iter, body, .. } => {
                collect_used_caps_expr(iter, out);
                collect_used_caps_block(body, out);
            }
            Stmt::Defer { body, .. } => collect_used_caps_block(body, out),
            _ => {}
        }
    }
    if let Some(ref tail) = block.tail {
        collect_used_caps_expr(tail, out);
    }
}

fn collect_used_caps_expr(expr: &Expr, out: &mut Vec<(String, u32, u32)>) {
    match expr {
        Expr::Decide { span, .. } => out.push(("ai.decide".to_string(), span.line, span.col)),
        Expr::Answer { span, .. } => out.push(("ai.answer".to_string(), span.line, span.col)),
        Expr::Call {
            callee, args, span, ..
        } => {
            if let Expr::Ident { name, .. } = callee.as_ref() {
                if matches!(name.as_str(), "println" | "eprintln" | "print") {
                    out.push(("io".to_string(), span.line, span.col));
                } else if name == "cli_args" {
                    out.push(("env".to_string(), span.line, span.col));
                }
            }
            for a in args {
                collect_used_caps_expr(a, out);
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            span,
            ..
        } => {
            if let Expr::Ident { name, .. } = receiver.as_ref() {
                match name.to_ascii_lowercase().as_str() {
                    "fs" => out.push(("fs".to_string(), span.line, span.col)),
                    "net" | "http" => out.push(("net".to_string(), span.line, span.col)),
                    "env" => out.push(("env".to_string(), span.line, span.col)),
                    "proc" => out.push(("proc".to_string(), span.line, span.col)),
                    "crypto" => out.push(("crypto".to_string(), span.line, span.col)),
                    "io" => out.push(("io".to_string(), span.line, span.col)),
                    "secret" if method == "expose" => {
                        out.push(("secret.expose".to_string(), span.line, span.col))
                    }
                    _ => {}
                }
            }
            for a in args {
                collect_used_caps_expr(a, out);
            }
        }
        Expr::Block(b) => collect_used_caps_block(b, out),
        Expr::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            collect_used_caps_expr(cond, out);
            collect_used_caps_block(then_branch, out);
            if let Some(el) = else_branch {
                collect_used_caps_expr(el, out);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_used_caps_expr(scrutinee, out);
            for a in arms {
                collect_used_caps_expr(&a.body, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_used_caps_expr(lhs, out);
            collect_used_caps_expr(rhs, out);
        }
        _ => {}
    }
}

fn collect_block_calls(block: &Block, out: &mut Vec<String>) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::Return {
                value: Some(value), ..
            }
            | Stmt::Expr { expr: value, .. } => collect_expr_calls(value, out),
            Stmt::While { cond, body, .. } => {
                collect_expr_calls(cond, out);
                collect_block_calls(body, out);
            }
            Stmt::For { iter, body, .. } => {
                collect_expr_calls(iter, out);
                collect_block_calls(body, out);
            }
            Stmt::Defer { body, .. } => collect_block_calls(body, out),
            _ => {}
        }
    }
    if let Some(ref tail) = block.tail {
        collect_expr_calls(tail, out);
    }
}

fn collect_expr_calls(expr: &Expr, out: &mut Vec<String>) {
    match expr {
        Expr::Call { callee, args, .. } => {
            match callee.as_ref() {
                Expr::Ident { name, .. } => out.push(name.clone()),
                Expr::Path { segments, .. } => {
                    if let Some(last) = segments.last() {
                        out.push(last.clone());
                    }
                    out.push(segments.join("::"));
                }
                _ => collect_expr_calls(callee, out),
            }
            for a in args {
                collect_expr_calls(a, out);
            }
        }
        Expr::MethodCall {
            receiver,
            method,
            args,
            ..
        } => {
            out.push(method.clone());
            collect_expr_calls(receiver, out);
            for a in args {
                collect_expr_calls(a, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr_calls(lhs, out);
            collect_expr_calls(rhs, out);
        }
        Expr::Unary { expr: inner, .. } | Expr::Try { expr: inner, .. } => {
            collect_expr_calls(inner, out);
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            collect_expr_calls(cond, out);
            collect_block_calls(then_branch, out);
            if let Some(el) = else_branch {
                collect_expr_calls(el, out);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_expr_calls(scrutinee, out);
            for arm in arms {
                collect_expr_calls(&arm.body, out);
            }
        }
        Expr::Block(b) | Expr::Closure { body: b, .. } => collect_block_calls(b, out),
        Expr::Par { fields, .. } => {
            for f in fields {
                collect_expr_calls(&f.expr, out);
            }
        }
        Expr::ParMap { list, mapper, .. } => {
            collect_expr_calls(list, out);
            collect_expr_calls(mapper, out);
        }
        Expr::Race { branches, .. } => {
            for b in branches {
                collect_expr_calls(b, out);
            }
        }
        Expr::Decide {
            context, question, ..
        } => {
            collect_expr_calls(context, out);
            collect_expr_calls(question, out);
        }
        Expr::Answer {
            context, prompt, ..
        } => {
            collect_expr_calls(context, out);
            collect_expr_calls(prompt, out);
        }
        Expr::Tuple { elems, .. } | Expr::List { elems, .. } => {
            for e in elems {
                collect_expr_calls(e, out);
            }
        }
        Expr::StructLit { fields, .. } => {
            for f in fields {
                collect_expr_calls(&f.value, out);
            }
        }
        Expr::TaggedStr { parts, .. } => {
            for p in parts {
                if let bitmunk_ast::TaggedInterpPart::Expr(e) = p {
                    collect_expr_calls(e, out);
                }
            }
        }
        _ => {}
    }
}

fn collect_variant_refs_in_module(module: &Module, out: &mut HashSet<(String, String)>) {
    for item in &module.items {
        match item {
            Item::Fn(f) => collect_variant_refs_block(&f.body, out),
            Item::Impl(im) => {
                for m in &im.methods {
                    collect_variant_refs_block(&m.body, out);
                }
            }
            Item::Test(t) => collect_variant_refs_block(&t.body, out),
            _ => {}
        }
    }
}

fn collect_variant_refs_block(block: &Block, out: &mut HashSet<(String, String)>) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::Return {
                value: Some(value), ..
            }
            | Stmt::Expr { expr: value, .. } => collect_variant_refs_expr(value, out),
            Stmt::While { cond, body, .. } => {
                collect_variant_refs_expr(cond, out);
                collect_variant_refs_block(body, out);
            }
            Stmt::For { iter, body, .. } => {
                collect_variant_refs_expr(iter, out);
                collect_variant_refs_block(body, out);
            }
            Stmt::Defer { body, .. } => collect_variant_refs_block(body, out),
            _ => {}
        }
    }
    if let Some(ref tail) = block.tail {
        collect_variant_refs_expr(tail, out);
    }
}

fn collect_variant_refs_expr(expr: &Expr, out: &mut HashSet<(String, String)>) {
    match expr {
        Expr::Path { segments, .. } if segments.len() >= 2 => {
            let e = segments[segments.len() - 2].clone();
            let v = segments[segments.len() - 1].clone();
            out.insert((e, v));
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_variant_refs_expr(scrutinee, out);
            for arm in arms {
                collect_variant_refs_pattern(&arm.pattern, out);
                collect_variant_refs_expr(&arm.body, out);
            }
        }
        Expr::Call { callee, args, .. } => {
            collect_variant_refs_expr(callee, out);
            for a in args {
                collect_variant_refs_expr(a, out);
            }
        }
        Expr::MethodCall { receiver, args, .. } => {
            collect_variant_refs_expr(receiver, out);
            for a in args {
                collect_variant_refs_expr(a, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_variant_refs_expr(lhs, out);
            collect_variant_refs_expr(rhs, out);
        }
        Expr::Unary { expr: inner, .. } | Expr::Try { expr: inner, .. } => {
            collect_variant_refs_expr(inner, out);
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            collect_variant_refs_expr(cond, out);
            collect_variant_refs_block(then_branch, out);
            if let Some(el) = else_branch {
                collect_variant_refs_expr(el, out);
            }
        }
        Expr::Block(b) | Expr::Closure { body: b, .. } => collect_variant_refs_block(b, out),
        Expr::Tuple { elems, .. } | Expr::List { elems, .. } => {
            for e in elems {
                collect_variant_refs_expr(e, out);
            }
        }
        Expr::StructLit { fields, .. } => {
            for f in fields {
                collect_variant_refs_expr(&f.value, out);
            }
        }
        _ => {}
    }
}

fn collect_variant_refs_pattern(pat: &bitmunk_ast::Pattern, out: &mut HashSet<(String, String)>) {
    match pat {
        bitmunk_ast::Pattern::Variant { path, fields, .. } => {
            if path.len() >= 2 {
                out.insert((
                    path[path.len() - 2].clone(),
                    path[path.len() - 1].clone(),
                ));
            } else if path.len() == 1 {
                out.insert((String::new(), path[0].clone()));
            }
            match fields {
                bitmunk_ast::PatternFields::Unit => {}
                bitmunk_ast::PatternFields::Tuple(ps) => {
                    for p in ps {
                        collect_variant_refs_pattern(p, out);
                    }
                }
                bitmunk_ast::PatternFields::Struct(fs) => {
                    for (_, p) in fs {
                        collect_variant_refs_pattern(p, out);
                    }
                }
            }
        }
        bitmunk_ast::Pattern::Tuple { elems, .. } => {
            for p in elems {
                collect_variant_refs_pattern(p, out);
            }
        }
        _ => {}
    }
}

fn collect_decide_enum_names(modules: &[CheckedModule]) -> HashSet<String> {
    let mut out = HashSet::new();
    for m in modules {
        for item in &m.ast.items {
            if let Item::Fn(f) = item {
                collect_decide_block(&f.body, &mut out);
            }
        }
    }
    out
}

fn collect_decide_block(block: &Block, out: &mut HashSet<String>) {
    for stmt in &block.stmts {
        if let Stmt::Let { value, .. }
        | Stmt::Assign { value, .. }
        | Stmt::Return {
            value: Some(value), ..
        }
        | Stmt::Expr { expr: value, .. } = stmt
        {
            collect_decide_expr(value, out);
        }
    }
    if let Some(ref tail) = block.tail {
        collect_decide_expr(tail, out);
    }
}

fn collect_decide_expr(expr: &Expr, out: &mut HashSet<String>) {
    match expr {
        Expr::Decide { type_arg, .. } => {
            if let bitmunk_ast::TypeExpr::Named { path, .. } = type_arg {
                if let Some(last) = path.last() {
                    out.insert(last.clone());
                }
            }
        }
        Expr::Try { expr: inner, .. } | Expr::Unary { expr: inner, .. } => {
            collect_decide_expr(inner, out);
        }
        Expr::Block(b) => collect_decide_block(b, out),
        Expr::If {
            then_branch,
            else_branch,
            ..
        } => {
            collect_decide_block(then_branch, out);
            if let Some(el) = else_branch {
                collect_decide_expr(el, out);
            }
        }
        Expr::Match { arms, .. } => {
            for a in arms {
                collect_decide_expr(&a.body, out);
            }
        }
        _ => {}
    }
}

fn resolve_fn_key(name: &str, functions: &IndexMap<String, CheckedFunction>) -> Option<String> {
    if functions.contains_key(name) {
        return Some(name.to_string());
    }
    if let Some(last) = name.rsplit("::").next() {
        if functions.contains_key(last) {
            return Some(last.to_string());
        }
    }
    for (k, f) in functions {
        if f.base_name == name && !f.is_method {
            return Some(k.clone());
        }
    }
    None
}

fn build_symbol_map(
    modules: &[CheckedModule],
    functions: &IndexMap<String, CheckedFunction>,
    structs: &IndexMap<String, crate::CheckedStruct>,
    enums: &IndexMap<String, crate::CheckedEnum>,
    aliases: &IndexMap<String, crate::CheckedTypeAlias>,
    tests: &[crate::CheckedTest],
    callers_map: &HashMap<String, Vec<String>>,
) -> SymbolMap {
    let mut mod_hashes = IndexMap::new();
    let mut combined = Vec::new();
    for m in modules {
        mod_hashes.insert(m.name.clone(), m.merkle_sha256.clone());
        combined.push(format!("{}:{}", m.name, m.merkle_sha256));
    }
    combined.sort();
    let root_merkle_sha256 = sha256_hex(combined.join("\n").as_bytes());

    let mut symbols = IndexMap::new();
    for f in functions.values() {
        let params_sig = f
            .params
            .iter()
            .map(|p| format!("{}: {}", p.name, p.ty.display_name()))
            .collect::<Vec<_>>()
            .join(", ");
        let sig = format!("fn {}({params_sig}) -> {}", f.base_name, f.ret_type.display_name());
        let mut callers = callers_map.get(&f.name).cloned().unwrap_or_default();
        callers.sort();
        callers.dedup();
        let entry_hash = sha256_hex(format!("{sig}|{}", f.structural_hash).as_bytes());
        symbols.insert(
            f.qualified_name.clone(),
            SymbolEntry {
                qualified_name: f.qualified_name.clone(),
                kind: if f.is_extern {
                    "extern".to_string()
                } else {
                    "fn".to_string()
                },
                module: f.module.clone(),
                file: f.file.clone(),
                line: f.span.line,
                end_line: f.end_line,
                signature: sig,
                merkle_sha256: entry_hash,
                structural_hash: if f.is_extern {
                    None
                } else {
                    Some(f.structural_hash)
                },
                calls: f.calls.clone(),
                callers,
                uses_caps: f.uses_caps.clone(),
                is_pub: f.is_pub,
                is_tested: f.called_by_tests,
            },
        );
    }

    for s in structs.values() {
        let qn = format!("{}::{}", s.module, s.name);
        let sig = format!("struct {}", s.name);
        let h = sha256_hex(sig.as_bytes());
        symbols.insert(
            qn.clone(),
            SymbolEntry {
                qualified_name: qn,
                kind: "struct".to_string(),
                module: s.module.clone(),
                file: s.file.clone(),
                line: s.span.line,
                end_line: s.span.line,
                signature: sig,
                merkle_sha256: h,
                structural_hash: None,
                calls: Vec::new(),
                callers: Vec::new(),
                uses_caps: Vec::new(),
                is_pub: s.is_pub,
                is_tested: true,
            },
        );
    }

    for e in enums.values() {
        let qn = format!("{}::{}", e.module, e.name);
        let sig = format!("enum {} ({} variants)", e.name, e.variants.len());
        let h = sha256_hex(sig.as_bytes());
        symbols.insert(
            qn.clone(),
            SymbolEntry {
                qualified_name: qn,
                kind: "enum".to_string(),
                module: e.module.clone(),
                file: e.file.clone(),
                line: e.span.line,
                end_line: e.span.line,
                signature: sig,
                merkle_sha256: h,
                structural_hash: None,
                calls: Vec::new(),
                callers: Vec::new(),
                uses_caps: Vec::new(),
                is_pub: e.is_pub,
                is_tested: true,
            },
        );
    }

    for a in aliases.values() {
        let qn = format!("{}::{}", a.module, a.name);
        let sig = format!("type {} = {}", a.name, a.target.display_name());
        let h = sha256_hex(sig.as_bytes());
        symbols.insert(
            qn.clone(),
            SymbolEntry {
                qualified_name: qn,
                kind: "type".to_string(),
                module: a.module.clone(),
                file: a.file.clone(),
                line: a.span.line,
                end_line: a.span.line,
                signature: sig,
                merkle_sha256: h,
                structural_hash: None,
                calls: Vec::new(),
                callers: Vec::new(),
                uses_caps: Vec::new(),
                is_pub: a.is_pub,
                is_tested: true,
            },
        );
    }

    for t in tests {
        let qn = format!("{}::test::{}", t.module, t.name);
        let sig = format!("test \"{}\"", t.name);
        let h = sha256_hex(sig.as_bytes());
        symbols.insert(
            qn.clone(),
            SymbolEntry {
                qualified_name: qn,
                kind: "test".to_string(),
                module: t.module.clone(),
                file: t.file.clone(),
                line: t.span.line,
                end_line: t.span.line,
                signature: sig,
                merkle_sha256: h,
                structural_hash: None,
                calls: Vec::new(),
                callers: Vec::new(),
                uses_caps: t.uses_caps.clone(),
                is_pub: false,
                is_tested: true,
            },
        );
    }

    SymbolMap {
        root_merkle_sha256,
        modules: mod_hashes,
        symbols,
    }
}
