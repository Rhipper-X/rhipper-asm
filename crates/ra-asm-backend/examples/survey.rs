//! What the 64-bit PowerPC's target refuses in files of LLVM IR: each function is compiled and
//! assembled by itself, beside everything of its file that is no function, and the refusals are
//! counted by what they say: `survey file.ll...`.

use std::collections::BTreeMap;
use std::process::ExitCode;

use ra_asm_as::{Cpu, assemble_source};
use ra_asm_backend::{PowerPc64, compile};

fn main() -> ExitCode {
    let mut failed = false;
    for path in std::env::args().skip(1) {
        let source = match std::fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) => {
                eprintln!("{path}: {error}");
                failed = true;
                continue;
            }
        };
        // The functions, and the rest: a function goes from its `define` to a `}` by itself.
        let (mut rest, mut functions) = (String::new(), Vec::new());
        let mut inside = false;
        for line in source.lines() {
            if line.starts_with("define ") {
                inside = true;
                functions.push(String::new());
            }
            let to = if inside { functions.last_mut().expect("a function was just begun") } else { &mut rest };
            to.push_str(line);
            to.push('\n');
            inside &= line != "}";
        }
        let mut refusals: BTreeMap<String, (usize, String)> = BTreeMap::new();
        let mut taken = 0;
        for function in &functions {
            let module = format!("{rest}{function}");
            let result = compile(&module, &PowerPc64)
                .map_err(|error| error.message)
                .and_then(|assembly| assemble_source(Cpu::PPC64_ALTIVEC, &assembly).map_err(|error| format!("the assembler: {error}")));
            match result {
                Ok(_) => taken += 1,
                Err(message) => {
                    let name = function.split_once('@').and_then(|(_, rest)| rest.split_once('(')).map_or("", |(name, _)| name);
                    // Without the function's name, which some messages begin with.
                    let message = message.strip_prefix(&format!("{name}: ")).unwrap_or(&message).to_owned();
                    refusals.entry(message).or_insert_with(|| (0, name.to_owned())).0 += 1;
                }
            }
        }
        println!("{path}: {taken} of {} functions", functions.len());
        let mut refusals: Vec<_> = refusals.into_iter().collect();
        refusals.sort_by_key(|(_, (count, _))| std::cmp::Reverse(*count));
        for (message, (count, first)) in refusals {
            println!("  {count:5}  {message} (first in {first})");
        }
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
