//! Compiles a file of LLVM IR and prints the assembly: `compile sh4 file.ll`, or `sh2`.

use std::process::ExitCode;

use ra_asm_backend::{SuperH, compile};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let target = match args.get(1).map(String::as_str) {
        Some("sh4") => SuperH::Sh4,
        Some("sh2") => SuperH::Sh2,
        _ => {
            eprintln!("usage: compile sh4|sh2 file.ll");
            return ExitCode::FAILURE;
        }
    };
    let Some(path) = args.get(2) else {
        eprintln!("usage: compile sh4|sh2 file.ll");
        return ExitCode::FAILURE;
    };
    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("{path}: {error}");
            return ExitCode::FAILURE;
        }
    };
    match compile(&source, &target) {
        Ok(assembly) => {
            print!("{assembly}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{path}: {error}");
            ExitCode::FAILURE
        }
    }
}
