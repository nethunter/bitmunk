use std::path::PathBuf;
use std::process::ExitCode;

use bitmunk_cli::acorn::cmd_new_or_init;
use bitmunk_cli::pipeline::{
    run_build, run_check, run_deadcode, run_map, run_run, run_test, BuildArgs, CheckArgs,
    DeadcodeArgs, DockerBuildOpts, MapArgs, RunArgs, TestArgs,
};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "bitmunk-stage0", version, about = "Bitmunk Stage-0 bootstrap compiler and seed toolchain")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Scaffold a new Bitmunk project with acorn.bm, acorn.lock.json, and src/main.bm
    New {
        dir: PathBuf,
        #[arg(long)]
        lib: bool,
        #[arg(long)]
        json: bool,
    },
    /// Run static type, capability, architecture, and TDD checks
    Check {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        allow_untested: bool,
    },
    /// Compile and execute inline TDD test blocks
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
    /// Check, test, emit C11, and compile a native binary (or scratch Docker/OCI image via --docker)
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
    /// Build and execute the native binary forwarding trailing arguments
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
    /// Emit the semantic symbol map (Merkle root, capabilities, symbols, callers) as JSON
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
        Commands::Check {
            path,
            json,
            allow_untested,
        } => run_check(CheckArgs {
            path,
            json,
            allow_untested,
        }),
        Commands::Test {
            path,
            live_ai,
            json,
            allow_untested,
        } => run_test(TestArgs {
            path,
            live_ai,
            json,
            allow_untested,
        }),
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
        } => run_build(BuildArgs {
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
        }),
        Commands::Run {
            path,
            release,
            ai_profile,
            allow_untested,
            skip_tests,
            no_liveness,
            args,
        } => run_run(RunArgs {
            path,
            release,
            ai_profile,
            allow_untested,
            skip_tests,
            no_liveness,
            args,
        }),
        Commands::Deadcode { path, json, reset } => run_deadcode(DeadcodeArgs { path, json, reset }),
        Commands::Map { path, json } => run_map(MapArgs { path, json }),
    };

    ExitCode::from(code.clamp(0, 255) as u8)
}
