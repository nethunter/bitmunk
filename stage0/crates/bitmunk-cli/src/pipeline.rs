use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use bitmunk_codegen::{emit_c, CodegenOptions, EmitMode};
use bitmunk_sema::{
    check_file, check_project, CheckOptions, CheckedProgram, CovSiteInfo, Diagnostic, Severity,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::paths::{
    absolutize, default_output_binary, infer_package_name, is_lib_project, liveness_json_path,
    locate_toolchain, locate_toolchain_for_target, resolve_project_dir, ToolchainPaths,
};

#[derive(Debug, Clone)]
pub struct CheckArgs {
    pub path: PathBuf,
    pub json: bool,
    pub allow_untested: bool,
}

#[derive(Debug, Clone)]
pub struct TestArgs {
    pub path: PathBuf,
    pub live_ai: bool,
    pub json: bool,
    pub allow_untested: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DockerBuildOpts {
    pub enabled: bool,
    pub tag: Option<String>,
    pub oci_layout: Option<PathBuf>,
    pub load: bool,
    pub push: bool,
    pub insecure: bool,
    pub port: Option<String>,
    pub user: Option<String>,
    pub allow_proc: bool,
}

#[derive(Debug, Clone)]
pub struct BuildArgs {
    pub path: PathBuf,
    pub output: Option<PathBuf>,
    pub release: bool,
    pub static_musl: bool,
    pub docker: DockerBuildOpts,
    pub ai_profile: Option<String>,
    pub no_liveness: bool,
    pub allow_untested: bool,
    pub skip_tests: bool,
    pub emit_c: Option<PathBuf>,
    pub emit_llvm: Option<PathBuf>,
    pub emit_asm: Option<PathBuf>,
    pub json: bool,
}

#[derive(Debug, Clone)]
pub struct RunArgs {
    pub path: PathBuf,
    pub release: bool,
    pub ai_profile: Option<String>,
    pub allow_untested: bool,
    pub skip_tests: bool,
    pub no_liveness: bool,
    pub args: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct DeadcodeArgs {
    pub path: PathBuf,
    pub json: bool,
    pub reset: bool,
}

#[derive(Debug, Clone)]
pub struct MapArgs {
    pub path: PathBuf,
    pub json: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeadcodeSite {
    pub id: u64,
    pub kind: String,
    pub label: String,
    pub module: String,
    pub fn_name: String,
    pub file: String,
    pub line: u32,
    pub test_calls: u64,
    pub runtime_calls: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeadcodeSummary {
    pub total: usize,
    pub active_at_runtime: usize,
    pub never_called_at_runtime: usize,
    pub never_called_anywhere: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeadcodeReport {
    pub liveness_file: String,
    pub liveness_present: bool,
    pub summary: DeadcodeSummary,
    pub active_at_runtime: Vec<DeadcodeSite>,
    pub never_called_at_runtime: Vec<DeadcodeSite>,
    pub never_called_anywhere: Vec<DeadcodeSite>,
}

#[derive(Debug, Clone)]
struct LivenessEntry {
    fn_name: String,
    file: String,
    line: u32,
    test_calls: u64,
    runtime_calls: u64,
}

fn build_check_opts(path: &Path, allow_untested: bool, check_dead_code: bool, check_clones: bool) -> CheckOptions {
    CheckOptions {
        allow_untested,
        check_dead_code,
        check_clones,
        is_lib: is_lib_project(path),
        ..CheckOptions::default()
    }
}

pub fn check_target(path: &Path, opts: &CheckOptions) -> CheckedProgram {
    if path.is_file() {
        check_file(path, opts)
    } else {
        check_project(path, opts)
    }
}

pub fn print_diagnostics(diags: &[Diagnostic], json_mode: bool) {
    if json_mode {
        let s = serde_json::to_string_pretty(diags).unwrap_or_else(|_| "[]".to_string());
        println!("{s}");
        return;
    }

    for d in diags {
        let sev = match d.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        };
        eprintln!(
            "{sev}[{}]: {} ({}:{}:{})",
            d.code, d.message, d.file, d.line, d.col
        );
        if let Some(ref sym) = d.symbol_path {
            eprintln!("  symbol: {sym}");
        }
        if let Some(ref inv) = d.invariant {
            eprintln!("  invariant: {inv}");
        }
        if let Some(ref hint) = d.fix_hint {
            eprintln!("  fix: {hint}");
        }
    }
}

fn emit_single_error(code: &str, message: String, file: &Path, json_mode: bool) {
    let diag = Diagnostic::error(code, message, file.to_string_lossy().to_string(), 1, 1);
    print_diagnostics(&[diag], json_mode);
}

fn write_file_creating_parents(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create directory `{}`: {e}", parent.display()))?;
        }
    }
    fs::write(path, content)
        .map_err(|e| format!("failed to write `{}`: {e}", path.display()))
}

fn clang_common_flags(opt_flag: &str, include_dir: &Path) -> Vec<String> {
    vec![
        opt_flag.to_string(),
        "-std=c11".to_string(),
        "-Wno-unused-function".to_string(),
        "-Wno-unused-parameter".to_string(),
        "-Wno-unused-variable".to_string(),
        "-Wno-unused-label".to_string(),
        "-I".to_string(),
        include_dir.to_string_lossy().to_string(),
    ]
}

pub fn compile_c_to_bin(
    c_path: &Path,
    bin_path: &Path,
    release: bool,
    uses_ai: bool,
    toolchain: &ToolchainPaths,
) -> Result<(), String> {
    compile_c_to_bin_with_target(c_path, bin_path, release, uses_ai, false, toolchain)
}

pub fn compile_c_to_bin_with_target(
    c_path: &Path,
    bin_path: &Path,
    release: bool,
    uses_ai: bool,
    static_musl: bool,
    toolchain: &ToolchainPaths,
) -> Result<(), String> {
    if let Some(parent) = bin_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create output dir `{}`: {e}", parent.display()))?;
        }
    }

    let opt_flag = if release { "-O3" } else { "-O2" };
    let cc = if static_musl { "musl-gcc" } else { "clang" };
    let mut cmd = Command::new(cc);
    if static_musl {
        cmd.arg("-static");
        cmd.arg("-Wl,--build-id=none");
        if release {
            cmd.arg("-s");
        }
    }
    cmd.args(clang_common_flags(opt_flag, &toolchain.include_dir));
    cmd.arg(c_path);
    cmd.arg("-o");
    cmd.arg(bin_path);

    // Link libbitmunk_ai.a BEFORE libbitmunk_rt.a so undefined bm_str_*/bm_map_* symbols resolve cleanly.
    if uses_ai {
        let ai_lib = toolchain.ai_lib.as_ref().ok_or_else(|| {
            "program uses AI capabilities but libbitmunk_ai.a was not found".to_string()
        })?;
        cmd.arg(ai_lib);
    }
    cmd.arg(&toolchain.rt_lib);
    if static_musl {
        if let Some(musl_self_contained) = find_rust_musl_self_contained_dir() {
            cmd.arg("-L");
            cmd.arg(musl_self_contained);
            cmd.arg("-lunwind");
        }
        cmd.args(["-lpthread", "-lm"]);
    } else {
        cmd.args(["-lpthread", "-ldl", "-lm"]);
    }

    let output = cmd
        .output()
        .map_err(|e| format!("failed to invoke `{cc}`: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "{cc} failed (exit {:?}):\n{}{}",
            output.status.code(),
            stdout,
            stderr
        ));
    }
    Ok(())
}

fn find_rust_musl_self_contained_dir() -> Option<PathBuf> {
    let out = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sysroot = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if sysroot.is_empty() {
        return None;
    }
    let dir = PathBuf::from(sysroot)
        .join("lib")
        .join("rustlib")
        .join("x86_64-unknown-linux-musl")
        .join("lib")
        .join("self-contained");
    if dir.join("libunwind.a").is_file() {
        Some(dir)
    } else {
        None
    }
}

pub fn emit_llvm_ir(
    c_path: &Path,
    llvm_path: &Path,
    release: bool,
    toolchain: &ToolchainPaths,
) -> Result<(), String> {
    if let Some(parent) = llvm_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create dir `{}`: {e}", parent.display()))?;
        }
    }
    let opt_flag = if release { "-O3" } else { "-O2" };
    let mut cmd = Command::new("clang");
    cmd.args(clang_common_flags(opt_flag, &toolchain.include_dir));
    cmd.args(["-S", "-emit-llvm"]);
    cmd.arg(c_path);
    cmd.arg("-o");
    cmd.arg(llvm_path);

    let output = cmd
        .output()
        .map_err(|e| format!("failed to invoke `clang -emit-llvm`: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "clang -emit-llvm failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

pub fn emit_asm(
    c_path: &Path,
    asm_path: &Path,
    release: bool,
    toolchain: &ToolchainPaths,
) -> Result<(), String> {
    if let Some(parent) = asm_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create dir `{}`: {e}", parent.display()))?;
        }
    }
    let opt_flag = if release { "-O3" } else { "-O2" };
    let mut cmd = Command::new("clang");
    cmd.args(clang_common_flags(opt_flag, &toolchain.include_dir));
    cmd.arg("-S");
    cmd.arg(c_path);
    cmd.arg("-o");
    cmd.arg(asm_path);

    let output = cmd
        .output()
        .map_err(|e| format!("failed to invoke `clang -S`: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "clang -S failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

fn compile_and_run_tests(
    checked: &CheckedProgram,
    proj_dir: &Path,
    live_ai: bool,
    toolchain: &ToolchainPaths,
) -> Result<(i32, String, String), String> {
    let build_dir = proj_dir.join("target").join(".bitmunk_build");
    fs::create_dir_all(&build_dir)
        .map_err(|e| format!("failed to create `{}`: {e}", build_dir.display()))?;
    let liveness_dir = proj_dir.join(".bitmunk");
    fs::create_dir_all(&liveness_dir)
        .map_err(|e| format!("failed to create `{}`: {e}", liveness_dir.display()))?;

    let c_src = emit_c(
        checked,
        &CodegenOptions {
            mode: EmitMode::TestBinary { live_ai },
            emit_line_directives: true,
        },
    )
    .map_err(|e| format!("codegen failed for tests: {e}"))?;

    let pkg_name = infer_package_name(proj_dir, checked.manifest.as_ref());
    let c_path = build_dir.join(format!("{pkg_name}_tests.c"));
    let bin_path = build_dir.join(format!("{pkg_name}_tests"));

    write_file_creating_parents(&c_path, &c_src)?;
    compile_c_to_bin(&c_path, &bin_path, false, checked.uses_ai, toolchain)?;

    let output = Command::new(&bin_path)
        .current_dir(proj_dir)
        .output()
        .map_err(|e| format!("failed to execute test binary `{}`: {e}", bin_path.display()))?;

    let code = output.status.code().unwrap_or(1);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    Ok((code, stdout, stderr))
}

fn print_human_test_report(stdout: &str, stderr: &str) {
    if let Ok(val) = serde_json::from_str::<Value>(stdout) {
        if let Some(results) = val.get("results").and_then(|v| v.as_array()) {
            for r in results {
                let name = r.get("name").and_then(|v| v.as_str()).unwrap_or("<unnamed>");
                let status = r.get("status").and_then(|v| v.as_str()).unwrap_or("unknown");
                match status {
                    "passed" => println!("PASS  {name}"),
                    "skipped" => {
                        let reason = r.get("reason").and_then(|v| v.as_str()).unwrap_or("");
                        println!("SKIP  {name} ({reason})");
                    }
                    _ => {
                        let err = r.get("error").and_then(|v| v.as_str()).unwrap_or("failed");
                        println!("FAIL  {name}: {err}");
                    }
                }
            }
        }
        let total = val.get("total").and_then(|v| v.as_i64()).unwrap_or(0);
        let passed = val.get("passed").and_then(|v| v.as_i64()).unwrap_or(0);
        let failed = val.get("failed").and_then(|v| v.as_i64()).unwrap_or(0);
        let skipped = val.get("skipped").and_then(|v| v.as_i64()).unwrap_or(0);
        println!("tests: {passed} passed, {failed} failed, {skipped} skipped (total {total})");
    } else if !stdout.is_empty() {
        print!("{stdout}");
    }
    if !stderr.is_empty() {
        eprint!("{stderr}");
    }
}

pub fn run_check(args: CheckArgs) -> i32 {
    let opts = build_check_opts(&args.path, args.allow_untested, true, true);
    let checked = check_target(&args.path, &opts);

    if args.json {
        print_diagnostics(&checked.diagnostics, true);
    } else if !checked.diagnostics.is_empty() {
        print_diagnostics(&checked.diagnostics, false);
    } else {
        println!(
            "ok: {} module(s), {} function(s), {} test(s), uses_ai={}",
            checked.modules.len(),
            checked.functions.len(),
            checked.tests.len(),
            checked.uses_ai
        );
    }

    if checked.has_errors() {
        1
    } else {
        0
    }
}

pub fn run_test(args: TestArgs) -> i32 {
    let opts = build_check_opts(&args.path, args.allow_untested, true, true);
    let checked = check_target(&args.path, &opts);
    if checked.has_errors() {
        print_diagnostics(&checked.diagnostics, args.json);
        return 1;
    }

    let toolchain = match locate_toolchain(checked.uses_ai) {
        Ok(t) => t,
        Err(msg) => {
            emit_single_error("E_TOOLCHAIN_ERROR", msg, &args.path, args.json);
            return 1;
        }
    };

    let proj_dir = resolve_project_dir(&args.path);
    match compile_and_run_tests(&checked, &proj_dir, args.live_ai, &toolchain) {
        Ok((code, stdout, stderr)) => {
            if args.json {
                print!("{stdout}");
                if !stderr.is_empty() {
                    eprint!("{stderr}");
                }
            } else {
                print_human_test_report(&stdout, &stderr);
            }
            code
        }
        Err(msg) => {
            emit_single_error("E_TEST_BUILD_ERROR", msg, &args.path, args.json);
            1
        }
    }
}

pub fn run_build(args: BuildArgs) -> i32 {
    run_build_inner(args, false).0
}

fn bmdock_needs_rebuild(bin_path: &Path, bmdock_dir: &Path) -> bool {
    let Ok(bin_meta) = fs::metadata(bin_path) else {
        return true;
    };
    let Ok(bin_mtime) = bin_meta.modified() else {
        return false;
    };
    let src_dir = bmdock_dir.join("src");
    let Ok(entries) = fs::read_dir(&src_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        if let Ok(m) = entry.metadata() {
            if let Ok(t) = m.modified() {
                if t > bin_mtime {
                    return true;
                }
            }
        }
    }
    false
}

fn locate_or_build_bmdock(home: &Path) -> Result<PathBuf, String> {
    if let Ok(env_bin) = std::env::var("BMDOCK_BIN") {
        let p = PathBuf::from(env_bin);
        if p.is_file() {
            return Ok(p);
        }
    }

    let bmdock_proj = home.join("bmdock");
    let installed_bin = home.join("bin").join("bmdock");
    if installed_bin.is_file() && !bmdock_needs_rebuild(&installed_bin, &bmdock_proj) {
        return Ok(installed_bin);
    }

    let proj_bin = bmdock_proj.join("target").join("bmdock");
    if proj_bin.is_file() && !bmdock_needs_rebuild(&proj_bin, &bmdock_proj) {
        return Ok(proj_bin);
    }

    if bmdock_proj.join("acorn.bm").is_file() {
        let (code, maybe_bin, _) = run_build_inner(
            BuildArgs {
                path: bmdock_proj.clone(),
                output: Some(proj_bin.clone()),
                release: true,
                static_musl: false,
                docker: DockerBuildOpts::default(),
                ai_profile: None,
                no_liveness: true,
                allow_untested: false,
                skip_tests: true,
                emit_c: None,
                emit_llvm: None,
                emit_asm: None,
                json: false,
            },
            true,
        );
        if code == 0 {
            if let Some(built) = maybe_bin {
                if built.is_file() {
                    return Ok(built);
                }
            }
        }
        return Err(format!(
            "failed to bootstrap bmdock from `{}` (exit {})",
            bmdock_proj.display(),
            code
        ));
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("bmdock");
            if sibling.is_file() {
                return Ok(sibling);
            }
        }
    }

    Ok(PathBuf::from("bmdock"))
}

fn collect_capabilities_csv(checked: &CheckedProgram) -> (String, bool) {
    let mut caps = BTreeSet::new();
    for m in &checked.modules {
        for c in &m.uses_caps {
            caps.insert(c.clone());
        }
    }
    let uses_proc = caps.contains("proc");
    let csv = caps.into_iter().collect::<Vec<_>>().join(",");
    (csv, uses_proc)
}

fn run_build_inner(args: BuildArgs, quiet_stdout: bool) -> (i32, Option<PathBuf>, bool) {
    let opts = build_check_opts(&args.path, args.allow_untested, true, true);
    let checked = check_target(&args.path, &opts);
    if checked.has_errors() {
        print_diagnostics(&checked.diagnostics, args.json);
        return (1, None, false);
    }

    let docker_mode = args.docker.enabled;
    let effective_static = args.static_musl || docker_mode;
    let effective_release = args.release || docker_mode;
    let effective_no_liveness = args.no_liveness || docker_mode;

    let (caps_csv, uses_proc) = collect_capabilities_csv(&checked);
    if docker_mode && uses_proc && !args.docker.allow_proc {
        emit_single_error(
            "E_SCRATCH_PROC_FORBIDDEN",
            "target uses capability `proc`, which requires external binaries absent in `scratch`; pass --allow-proc to override".to_string(),
            &args.path,
            args.json,
        );
        return (1, None, checked.uses_ai);
    }

    let toolchain = match locate_toolchain_for_target(checked.uses_ai, effective_static) {
        Ok(t) => t,
        Err(msg) => {
            emit_single_error("E_TOOLCHAIN_ERROR", msg, &args.path, args.json);
            return (1, None, false);
        }
    };

    let proj_dir = resolve_project_dir(&args.path);
    let mut test_report_json: Option<Value> = None;

    // Step 2: Mandatory inline TDD gate unless --skip-tests or --allow-untested.
    if !args.skip_tests && !args.allow_untested && !checked.tests.is_empty() {
        let test_tc = if effective_static {
            locate_toolchain(checked.uses_ai).unwrap_or_else(|_| toolchain.clone())
        } else {
            toolchain.clone()
        };
        match compile_and_run_tests(&checked, &proj_dir, false, &test_tc) {
            Ok((code, stdout, stderr)) => {
                if args.json {
                    test_report_json = serde_json::from_str::<Value>(&stdout).ok();
                } else if !quiet_stdout {
                    print_human_test_report(&stdout, &stderr);
                } else if code != 0 {
                    eprint!("{stderr}");
                    eprint!("{stdout}");
                }
                if code != 0 {
                    if args.json {
                        let out = json!({
                            "ok": false,
                            "stage": "test",
                            "tests": test_report_json.unwrap_or(Value::String(stdout)),
                            "stderr": stderr,
                        });
                        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
                    } else {
                        eprintln!("error[E_TEST_FAILED]: build aborted because inline tests failed");
                    }
                    return (code, None, checked.uses_ai);
                }
            }
            Err(msg) => {
                emit_single_error("E_TEST_BUILD_ERROR", msg, &args.path, args.json);
                return (1, None, checked.uses_ai);
            }
        }
    }

    // Step 3: Emit production C11.
    let liveness_path = liveness_json_path(&args.path);
    if !effective_no_liveness {
        if let Some(parent) = liveness_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
    }

    let c_src = match emit_c(
        &checked,
        &CodegenOptions {
            mode: EmitMode::AppBinary {
                ai_profile: args.ai_profile.clone(),
                emit_liveness: !effective_no_liveness,
                liveness_path: liveness_path.to_string_lossy().to_string(),
            },
            emit_line_directives: true,
        },
    ) {
        Ok(c) => c,
        Err(e) => {
            emit_single_error("E_CODEGEN_ERROR", format!("codegen failed: {e}"), &args.path, args.json);
            return (1, None, checked.uses_ai);
        }
    };

    let build_dir = proj_dir.join("target").join(".bitmunk_build");
    let pkg_name = infer_package_name(&args.path, checked.manifest.as_ref());
    let work_c_path = build_dir.join(format!("{pkg_name}.c"));
    if let Err(msg) = write_file_creating_parents(&work_c_path, &c_src) {
        emit_single_error("E_IO_ERROR", msg, &work_c_path, args.json);
        return (1, None, checked.uses_ai);
    }

    let emitted_c_path = if let Some(ref emit_c_dest) = args.emit_c {
        let dest = absolutize(emit_c_dest);
        if let Err(msg) = write_file_creating_parents(&dest, &c_src) {
            emit_single_error("E_IO_ERROR", msg, &dest, args.json);
            return (1, None, checked.uses_ai);
        }
        Some(dest)
    } else {
        None
    };

    // Step 4: Compile native binary (clang or static musl-gcc).
    let bin_path = if docker_mode {
        proj_dir
            .join("target")
            .join(".bmdock")
            .join(format!("{pkg_name}.static"))
    } else {
        args.output
            .as_ref()
            .map(|p| absolutize(p))
            .unwrap_or_else(|| default_output_binary(&args.path, checked.manifest.as_ref()))
    };

    if let Err(msg) = compile_c_to_bin_with_target(
        &work_c_path,
        &bin_path,
        effective_release,
        checked.uses_ai,
        effective_static,
        &toolchain,
    ) {
        emit_single_error("E_LINK_ERROR", msg, &bin_path, args.json);
        return (1, None, checked.uses_ai);
    }

    // Step 5: Optional LLVM IR and assembly output.
    let emitted_llvm_path = if let Some(ref llvm_dest) = args.emit_llvm {
        let dest = absolutize(llvm_dest);
        if let Err(msg) = emit_llvm_ir(&work_c_path, &dest, effective_release, &toolchain) {
            emit_single_error("E_EMIT_LLVM_ERROR", msg, &dest, args.json);
            return (1, None, checked.uses_ai);
        }
        Some(dest)
    } else {
        None
    };

    let emitted_asm_path = if let Some(ref asm_dest) = args.emit_asm {
        let dest = absolutize(asm_dest);
        if let Err(msg) = emit_asm(&work_c_path, &dest, effective_release, &toolchain) {
            emit_single_error("E_EMIT_ASM_ERROR", msg, &dest, args.json);
            return (1, None, checked.uses_ai);
        }
        Some(dest)
    } else {
        None
    };

    // Step 6: Package scratch Docker/OCI image via Bitmunk-written bmdock when --docker is set.
    if docker_mode {
        let bmdock_bin = match locate_or_build_bmdock(&toolchain.home) {
            Ok(p) => p,
            Err(msg) => {
                emit_single_error("E_BMDOCK_ERROR", msg, &args.path, args.json);
                return (1, None, checked.uses_ai);
            }
        };

        let out_tar = args
            .output
            .as_ref()
            .map(|p| absolutize(p))
            .unwrap_or_else(|| proj_dir.join("target").join(format!("{pkg_name}.docker.tar")));

        let mut cmd = Command::new(&bmdock_bin);
        cmd.arg("build")
            .arg(&proj_dir)
            .arg("--binary")
            .arg(&bin_path)
            .arg("--name")
            .arg(&pkg_name)
            .arg("-o")
            .arg(&out_tar)
            .arg("--merkle")
            .arg(&checked.symbol_map.root_merkle_sha256)
            .arg("--caps")
            .arg(&caps_csv);

        if checked.uses_ai {
            cmd.arg("--uses-ai");
        }
        if let Some(ref tag) = args.docker.tag {
            cmd.arg("--tag").arg(tag);
        }
        if let Some(ref layout) = args.docker.oci_layout {
            cmd.arg("--oci-layout").arg(absolutize(layout));
        }
        if let Some(ref port) = args.docker.port {
            cmd.arg("--port").arg(port);
        }
        if let Some(ref user) = args.docker.user {
            cmd.arg("--user").arg(user);
        }
        if args.docker.load {
            cmd.arg("--load");
        }
        if args.docker.push {
            cmd.arg("--push");
        }
        if args.docker.insecure {
            cmd.arg("--insecure");
        }
        if args.docker.allow_proc {
            cmd.arg("--allow-proc");
        }
        if args.json {
            cmd.arg("--json");
        }

        let output = match cmd.output() {
            Ok(o) => o,
            Err(e) => {
                emit_single_error(
                    "E_BMDOCK_ERROR",
                    format!("failed to invoke `{}`: {e}", bmdock_bin.display()),
                    &bmdock_bin,
                    args.json,
                );
                return (1, None, checked.uses_ai);
            }
        };

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        if !quiet_stdout && !stdout.is_empty() {
            print!("{stdout}");
        }
        if !stderr.is_empty() {
            eprint!("{stderr}");
        }
        let code = output.status.code().unwrap_or(1);
        return (code, if code == 0 { Some(out_tar) } else { None }, checked.uses_ai);
    }

    if args.json {
        let out = json!({
            "ok": true,
            "output": bin_path.to_string_lossy(),
            "uses_ai": checked.uses_ai,
            "release": effective_release,
            "static": effective_static,
            "liveness_enabled": !effective_no_liveness,
            "liveness_path": liveness_path.to_string_lossy(),
            "emit_c": emitted_c_path.as_ref().map(|p| p.to_string_lossy().to_string()),
            "emit_llvm": emitted_llvm_path.as_ref().map(|p| p.to_string_lossy().to_string()),
            "emit_asm": emitted_asm_path.as_ref().map(|p| p.to_string_lossy().to_string()),
            "tests": test_report_json,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    } else if !quiet_stdout {
        println!(
            "built: {} (uses_ai={}, profile={}, static={})",
            bin_path.display(),
            checked.uses_ai,
            if effective_release { "release" } else { "dev" },
            effective_static,
        );
    }

    (0, Some(bin_path), checked.uses_ai)
}

pub fn run_run(args: RunArgs) -> i32 {
    let build_args = BuildArgs {
        path: args.path.clone(),
        output: None,
        release: args.release,
        static_musl: false,
        docker: DockerBuildOpts::default(),
        ai_profile: args.ai_profile,
        no_liveness: args.no_liveness,
        allow_untested: args.allow_untested,
        skip_tests: args.skip_tests,
        emit_c: None,
        emit_llvm: None,
        emit_asm: None,
        json: false,
    };

    let (code, maybe_bin, _) = run_build_inner(build_args, true);
    if code != 0 {
        return code;
    }
    let Some(bin_path) = maybe_bin else {
        return 1;
    };

    match Command::new(&bin_path)
        .args(&args.args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
    {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!(
                "error[E_RUN_ERROR]: failed to execute `{}`: {e}",
                bin_path.display()
            );
            1
        }
    }
}

fn cov_site_label(site: &CovSiteInfo) -> String {
    if site.label.is_empty() {
        if site.kind == "branch" {
            format!("branch:{}::{}#{}", site.module, site.fn_name, site.id)
        } else {
            format!("fn:{}::{}", site.module, site.fn_name)
        }
    } else {
        site.label.clone()
    }
}

fn load_liveness_entries(path: &Path) -> (bool, HashMap<String, LivenessEntry>) {
    let mut map = HashMap::new();
    let Ok(content) = fs::read_to_string(path) else {
        return (false, map);
    };
    let Ok(root) = serde_json::from_str::<Value>(&content) else {
        return (false, map);
    };
    if let Some(sites_obj) = root.get("sites").and_then(|v| v.as_object()) {
        for (k, v) in sites_obj {
            let fn_name = v
                .get("fn_name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let file = v
                .get("file")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let line = v.get("line").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
            let test_calls = v.get("test_calls").and_then(|x| x.as_u64()).unwrap_or(0);
            let runtime_calls = v.get("runtime_calls").and_then(|x| x.as_u64()).unwrap_or(0);
            map.insert(
                k.clone(),
                LivenessEntry {
                    fn_name,
                    file,
                    line,
                    test_calls,
                    runtime_calls,
                },
            );
        }
    }
    (true, map)
}

fn match_liveness_entry<'a>(
    entries: &'a HashMap<String, LivenessEntry>,
    label: &str,
    site: &CovSiteInfo,
) -> Option<&'a LivenessEntry> {
    let exact_key = format!("{}@{}:{}", label, site.file, site.line);
    if let Some(e) = entries.get(&exact_key) {
        return Some(e);
    }
    entries.values().find(|e| {
        e.fn_name == label
            && e.line == site.line
            && (e.file == site.file
                || e.file.ends_with(&site.file)
                || site.file.ends_with(&e.file))
    })
}

pub fn run_deadcode(args: DeadcodeArgs) -> i32 {
    let liv_path = liveness_json_path(&args.path);
    if args.reset {
        let mut removed = false;
        if liv_path.exists() {
            let _ = fs::remove_file(&liv_path);
            removed = true;
        }
        let lock_path = liv_path.with_extension("json.lock");
        if lock_path.exists() {
            let _ = fs::remove_file(&lock_path);
        }
        if args.json {
            let out = json!({
                "ok": true,
                "reset": true,
                "removed": removed,
                "liveness_file": liv_path.to_string_lossy(),
            });
            println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
        } else {
            println!("reset liveness telemetry: {}", liv_path.display());
        }
        return 0;
    }

    let opts = build_check_opts(&args.path, true, false, false);
    let checked = check_target(&args.path, &opts);
    if checked.cov_sites.is_empty() && checked.has_errors() {
        print_diagnostics(&checked.diagnostics, args.json);
        return 1;
    }

    let (liveness_present, entries) = load_liveness_entries(&liv_path);
    let mut active_at_runtime = Vec::new();
    let mut never_called_at_runtime = Vec::new();
    let mut never_called_anywhere = Vec::new();

    for site in &checked.cov_sites {
        let label = cov_site_label(site);
        let (test_calls, runtime_calls) = match match_liveness_entry(&entries, &label, site) {
            Some(e) => (e.test_calls, e.runtime_calls),
            None => (0, 0),
        };
        let ds = DeadcodeSite {
            id: site.id,
            kind: site.kind.clone(),
            label,
            module: site.module.clone(),
            fn_name: site.fn_name.clone(),
            file: site.file.clone(),
            line: site.line,
            test_calls,
            runtime_calls,
        };
        if runtime_calls > 0 {
            active_at_runtime.push(ds);
        } else if test_calls > 0 {
            never_called_at_runtime.push(ds);
        } else {
            never_called_anywhere.push(ds);
        }
    }

    let report = DeadcodeReport {
        liveness_file: liv_path.to_string_lossy().to_string(),
        liveness_present,
        summary: DeadcodeSummary {
            total: checked.cov_sites.len(),
            active_at_runtime: active_at_runtime.len(),
            never_called_at_runtime: never_called_at_runtime.len(),
            never_called_anywhere: never_called_anywhere.len(),
        },
        active_at_runtime,
        never_called_at_runtime,
        never_called_anywhere,
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
    } else {
        println!(
            "liveness: {} (present={})",
            report.liveness_file, report.liveness_present
        );
        println!(
            "summary: {} total | {} active_at_runtime | {} never_called_at_runtime | {} never_called_anywhere",
            report.summary.total,
            report.summary.active_at_runtime,
            report.summary.never_called_at_runtime,
            report.summary.never_called_anywhere
        );
        if !report.never_called_anywhere.is_empty() {
            println!("never_called_anywhere:");
            for s in &report.never_called_anywhere {
                println!("  {} ({}:{})", s.label, s.file, s.line);
            }
        }
        if !report.never_called_at_runtime.is_empty() {
            println!("never_called_at_runtime:");
            for s in &report.never_called_at_runtime {
                println!(
                    "  {} ({}:{}) [test_calls={}]",
                    s.label, s.file, s.line, s.test_calls
                );
            }
        }
        if !report.active_at_runtime.is_empty() {
            println!("active_at_runtime:");
            for s in &report.active_at_runtime {
                println!(
                    "  {} ({}:{}) [test_calls={}, runtime_calls={}]",
                    s.label, s.file, s.line, s.test_calls, s.runtime_calls
                );
            }
        }
    }

    0
}

pub fn run_map(args: MapArgs) -> i32 {
    let opts = build_check_opts(&args.path, true, false, false);
    let checked = check_target(&args.path, &opts);
    if checked.symbol_map.symbols.is_empty() && checked.has_errors() {
        print_diagnostics(&checked.diagnostics, args.json);
        return 1;
    }

    if args.json {
        println!(
            "{}",
            serde_json::to_string(&checked.symbol_map).unwrap_or_else(|_| "{}".to_string())
        );
    } else {
        println!(
            "{}",
            serde_json::to_string(&checked.symbol_map).unwrap_or_else(|_| "{}".to_string())
        );
    }
    0
}
