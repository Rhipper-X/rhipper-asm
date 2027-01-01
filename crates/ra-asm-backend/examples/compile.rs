//! Compiles a file of LLVM IR and prints the assembly: `compile sh4 file.ll`, or `sh2`, or
//! `ppc64`. For `ppc64` a third argument names a file the object is written to as well:
//! `compile ppc64 file.ll file.o`.

use std::process::ExitCode;

use ra_asm_as::{Cpu, assemble_source};
use ra_asm_backend::{PowerPc64, SuperH, Target, compile};

const USAGE: &str = "usage: compile sh4|sh2|ppc64 file.ll [file.o]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let target: &dyn Target = match args.get(1).map(String::as_str) {
        Some("sh4") => &SuperH::Sh4,
        Some("sh2") => &SuperH::Sh2,
        Some("ppc64") => &PowerPc64,
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    let Some(path) = args.get(2) else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("{path}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let assembly = match compile(&source, target) {
        Ok(assembly) => assembly,
        Err(error) => {
            eprintln!("{path}: {error}");
            return ExitCode::FAILURE;
        }
    };
    print!("{assembly}");
    let Some(object) = args.get(3).filter(|_| args[1] == "ppc64") else {
        return ExitCode::SUCCESS;
    };
    let written = assemble_source(Cpu::PPC64_ALTIVEC, &assembly)
        .map_err(|error| error.to_string())
        .and_then(|assembled| assembled.to_elf64().map_err(|error| error.to_string()))
        .and_then(|bytes| std::fs::write(object, bytes).map_err(|error| error.to_string()));
    match written {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{object}: {error}");
            ExitCode::FAILURE
        }
    }
}
