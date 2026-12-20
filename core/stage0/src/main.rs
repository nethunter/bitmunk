use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use bitmunk_stage0::emit_c::emit_c;
use bitmunk_stage0::load::load_program;

fn usage() {
    eprintln!("bitmunk-stage0 0.1.0 (frozen bootstrap seed)");
    eprintln!("usage: bitmunk-stage0 build <dir-or-file> [-o <out>] [--emit-c <path>]");
    eprintln!("       bitmunk-stage0 --version");
}

fn is_core_subdir(dir: &Path) -> bool {
    dir.join("include").join("bitmunk_core.h").is_file()
        && dir.join("runtime").join("Cargo.toml").is_file()
}

fn has_rt_header(dir: &Path) -> bool {
    !is_core_subdir(dir)
        && (dir.join("include").join("bitmunk_core.h").is_file()
            || dir.join("core").join("include").join("bitmunk_core.h").is_file())
}

fn locate_include_dir(home: &Path) -> PathBuf {
    let flat = home.join("include");
    if flat.join("bitmunk_core.h").is_file() {
        flat
    } else {
        home.join("core").join("include")
    }
}

fn locate_home() -> PathBuf {
    if let Ok(h) = env::var("BITMUNK_HOME") {
        let p = PathBuf::from(h);
        if has_rt_header(&p) {
            return p;
        }
    }
    if let Ok(exe) = env::current_exe() {
        let mut cands = Vec::new();
        if let Ok(canon) = fs::canonicalize(&exe) {
            cands.push(canon);
        }
        cands.push(exe);
        for c in cands {
            if let Some(dir) = c.parent() {
                for anc in dir.ancestors() {
                    if has_rt_header(anc) {
                        return anc.to_path_buf();
                    }
                }
            }
        }
    }
    if let Ok(cwd) = env::current_dir() {
        for anc in cwd.ancestors() {
            if has_rt_header(anc) {
                return anc.to_path_buf();
            }
        }
    }
    for anc in Path::new(env!("CARGO_MANIFEST_DIR")).ancestors() {
        if has_rt_header(anc) {
            return anc.to_path_buf();
        }
    }
    PathBuf::from(".")
}

fn locate_rt_lib(home: &Path) -> Result<PathBuf, String> {
    let dirs = [
        home.join("lib"),
        home.join("core").join("runtime").join("target").join("release"),
        home.join("core").join("runtime").join("target").join("debug"),
    ];
    for d in &dirs {
        let cand = d.join("libbitmunk_core.a");
        if cand.is_file() {
            return Ok(cand);
        }
    }
    Err(format!(
        "cannot find libbitmunk_core.a under `{}`; build core/runtime/ first",
        home.display()
    ))
}

fn run_build(input: &Path, output: &Path, emit_c_dest: Option<&Path>) -> Result<(), String> {
    let home = locate_home();
    let inc = locate_include_dir(&home);
    if !inc.join("bitmunk_core.h").is_file() {
        return Err(format!(
            "cannot find include/bitmunk_core.h or core/include/bitmunk_core.h under `{}`; set BITMUNK_HOME",
            home.display()
        ));
    }
    let rt_lib = locate_rt_lib(&home)?;

    let prog = load_program(input)?;
    let c_src = emit_c(&prog)?;

    let c_path = emit_c_dest
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("{}.c", output.display())));

    for p in [&c_path, &output.to_path_buf()] {
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
            }
        }
    }

    fs::write(&c_path, &c_src)
        .map_err(|e| format!("failed to write `{}`: {e}", c_path.display()))?;

    let out = Command::new("clang")
        .args([
            "-std=c11",
            "-O2",
            "-Wno-unused-function",
            "-Wno-unused-parameter",
            "-Wno-unused-variable",
            "-Wno-parentheses-equality",
        ])
        .arg("-I")
        .arg(&inc)
        .arg(&c_path)
        .arg(&rt_lib)
        .args(["-lpthread", "-ldl", "-lm", "-o"])
        .arg(output)
        .output()
        .map_err(|e| format!("failed to invoke clang: {e}"))?;

    if !out.status.success() {
        return Err(format!(
            "clang failed (exit {:?}):\n{}{}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        usage();
        return ExitCode::from(1);
    }
    match args[0].as_str() {
        "--version" | "-V" | "version" => {
            println!("bitmunk-stage0 0.1.0 (bootstrap seed)");
            return ExitCode::SUCCESS;
        }
        "--help" | "-h" | "help" => {
            usage();
            return ExitCode::SUCCESS;
        }
        "build" => {}
        other => {
            eprintln!("error: unknown command `{other}` (bitmunk-stage0 only supports `build` and `--version`)");
            return ExitCode::from(1);
        }
    }

    let mut input = PathBuf::from(".");
    let mut output = PathBuf::from("a.out");
    let mut emit_c_path: Option<PathBuf> = None;
    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--output" if i + 1 < args.len() => {
                output = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--emit-c" if i + 1 < args.len() => {
                emit_c_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--skip-tests" | "--allow-untested" | "--no-liveness" | "--release" => {
                i += 1;
            }
            other if !other.starts_with('-') => {
                input = PathBuf::from(other);
                i += 1;
            }
            other => {
                eprintln!("error: unsupported flag `{other}` in minimal bitmunk-stage0");
                return ExitCode::from(1);
            }
        }
    }

    match run_build(&input, &output, emit_c_path.as_deref()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}
