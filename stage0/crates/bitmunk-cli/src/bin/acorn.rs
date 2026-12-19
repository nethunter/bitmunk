use std::path::PathBuf;
use std::process::ExitCode;

use bitmunk_cli::acorn::{
    cmd_add, cmd_lock, cmd_new_or_init, cmd_tree, cmd_verify, maybe_verify_deps,
};
use bitmunk_cli::pipeline::{
    run_build, run_check, run_deadcode, run_map, run_run, run_test, BuildArgs, CheckArgs,
    DeadcodeArgs, DockerBuildOpts, MapArgs, RunArgs, TestArgs,
};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "acorn", version, about = "Acorn package manager for Bitmunk (.bm)")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Create a new Bitmunk package directory
    New {
        dir: PathBuf,
        #[arg(long)]
        lib: bool,
        #[arg(long)]
        json: bool,
    },
    /// Initialize a Bitmunk package in an existing directory
    Init {
        #[arg(default_value = ".")]
        dir: PathBuf,
        #[arg(long)]
        lib: bool,
        #[arg(long)]
        json: bool,
    },
    /// Add or update a dependency in acorn.bm and pin its Merkle hash in acorn.lock.json
    Add {
        name: String,
        #[arg(long = "path")]
        dep_path: String,
        #[arg(long = "allow-uses")]
        allow_uses: Vec<String>,
        #[arg(long = "project", default_value = ".")]
        project: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Recompute and write deterministic acorn.lock.json
    Lock {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Verify dependency Merkle hashes and capability ceilings
    Verify {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Print package dependency tree with Merkle hashes and allow_uses capabilities
    Tree {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Verify dependencies and run static checks
    Check {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        allow_untested: bool,
    },
    /// Verify dependencies and run inline TDD tests
    Test {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        live_ai: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        allow_untested: bool,
    },
    /// Verify dependencies, test, emit C11, and compile a native binary (or scratch Docker/OCI image via --docker)
    Build {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
        #[arg(long)]
        release: bool,
        #[arg(long = "static")]
        static_musl: bool,
        /// Package the static binary as a scratch OCI/Docker container via bmdock
        #[arg(long)]
        docker: bool,
        /// Container image tag (used with --docker, e.g. myorg/app:v1)
        #[arg(short = 't', long)]
        tag: Option<String>,
        /// Write an OCI Image Layout directory (used with --docker)
        #[arg(long)]
        oci_layout: Option<PathBuf>,
        /// Load the built scratch container into the local Docker daemon (used with --docker)
        #[arg(long)]
        load: bool,
        /// Push the built scratch container directly to an OCI registry without Docker (used with --docker)
        #[arg(long)]
        push: bool,
        /// Use plain HTTP for local OCI registry pushes (used with --docker --push)
        #[arg(long)]
        insecure: bool,
        /// Expose a container port in OCI config (e.g. 8080/tcp, used with --docker)
        #[arg(long)]
        port: Option<String>,
        /// Container UID:GID user (default 65532:65532, used with --docker)
        #[arg(long)]
        user: Option<String>,
        /// Override static scratch guard for programs declaring `uses { proc }`
        #[arg(long)]
        allow_proc: bool,
        #[arg(long)]
        ai_profile: Option<String>,
        #[arg(long)]
        no_liveness: bool,
        #[arg(long)]
        allow_untested: bool,
        #[arg(long)]
        skip_tests: bool,
        #[arg(long)]
        emit_c: Option<PathBuf>,
        #[arg(long)]
        emit_llvm: Option<PathBuf>,
        #[arg(long)]
        emit_asm: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Verify dependencies, build, and execute the native binary
    Run {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        release: bool,
        #[arg(long)]
        ai_profile: Option<String>,
        #[arg(long)]
        allow_untested: bool,
        #[arg(long)]
        skip_tests: bool,
        #[arg(long)]
        no_liveness: bool,
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Compare static coverage sites against .bitmunk/liveness.json telemetry
    Deadcode {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        reset: bool,
    },
    /// Emit the semantic symbol map as JSON
    Map {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let code = match cli.command {
        Commands::New { dir, lib, json } => cmd_new_or_init(&dir, lib, false, json),
        Commands::Init { dir, lib, json } => cmd_new_or_init(&dir, lib, true, json),
        Commands::Add {
            name,
            dep_path,
            allow_uses,
            project,
            json,
        } => cmd_add(&project, &name, &dep_path, allow_uses, json),
        Commands::Lock { path, json } => cmd_lock(&path, json),
        Commands::Verify { path, json } => cmd_verify(&path, json),
        Commands::Tree { path, json } => cmd_tree(&path, json),
        Commands::Check {
            path,
            json,
            allow_untested,
        } => {
            if !maybe_verify_deps(&path, json) {
                return ExitCode::from(1);
            }
            run_check(CheckArgs {
                path,
                json,
                allow_untested,
            })
        }
        Commands::Test {
            path,
            live_ai,
            json,
            allow_untested,
        } => {
            if !maybe_verify_deps(&path, json) {
                return ExitCode::from(1);
            }
            run_test(TestArgs {
                path,
                live_ai,
                json,
                allow_untested,
            })
        }
        Commands::Build {
            path,
            output,
            release,
            static_musl,
            docker,
            tag,
            oci_layout,
            load,
            push,
            insecure,
            port,
            user,
            allow_proc,
            ai_profile,
            no_liveness,
            allow_untested,
            skip_tests,
            emit_c,
            emit_llvm,
            emit_asm,
            json,
        } => {
            if !maybe_verify_deps(&path, json) {
                return ExitCode::from(1);
            }
            run_build(BuildArgs {
                path,
                output,
                release,
                static_musl,
                docker: DockerBuildOpts {
                    enabled: docker,
                    tag,
                    oci_layout,
                    load,
                    push,
                    insecure,
                    port,
                    user,
                    allow_proc,
                },
                ai_profile,
                no_liveness,
                allow_untested,
                skip_tests,
                emit_c,
                emit_llvm,
                emit_asm,
                json,
            })
        }
        Commands::Run {
            path,
            release,
            ai_profile,
            allow_untested,
            skip_tests,
            no_liveness,
            args,
        } => {
            if !maybe_verify_deps(&path, false) {
                return ExitCode::from(1);
            }
            run_run(RunArgs {
                path,
                release,
                ai_profile,
                allow_untested,
                skip_tests,
                no_liveness,
                args,
            })
        }
        Commands::Deadcode { path, json, reset } => run_deadcode(DeadcodeArgs { path, json, reset }),
        Commands::Map { path, json } => run_map(MapArgs { path, json }),
    };

    ExitCode::from(code.clamp(0, 255) as u8)
}
