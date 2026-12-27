//! Compiles the shaders to SPIR-V, so that nothing but the crate is needed to build or run them.

use std::path::Path;

const SHADERS: [&str; 3] = ["ps2/gpu/draw", "ps2/gpu/patch", "psx/gpu/pixels"];

fn main() {
    let out = std::env::var("OUT_DIR").expect("cargo names the folder");
    for shader in SHADERS {
        let path = format!("src/{shader}.wgsl");
        println!("cargo::rerun-if-changed={path}");
        let source = std::fs::read_to_string(&path).expect("the shader is there");
        let words = compile(&source).unwrap_or_else(|why| panic!("{path}: {why}"));
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        let name = Path::new(shader).file_name().expect("a name").to_string_lossy().into_owned();
        std::fs::write(Path::new(&out).join(name + ".spv"), bytes).expect("the folder can be written to");
    }
}

fn compile(source: &str) -> Result<Vec<u32>, String> {
    use naga::proc::{BoundsCheckPolicies, BoundsCheckPolicy};
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    let module = naga::front::wgsl::parse_str(source).map_err(|why| why.emit_to_string(source))?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty()).validate(&module).map_err(|why| why.emit_to_string(source))?;
    // Every index is masked or made by the renderer.
    let unchecked = BoundsCheckPolicy::Unchecked;
    let options = naga::back::spv::Options {
        lang_version: (1, 3),
        flags: naga::back::spv::WriterFlags::empty(),
        bounds_check_policies: BoundsCheckPolicies { index: unchecked, buffer: unchecked, image_load: unchecked, binding_array: unchecked },
        ..Default::default()
    };
    naga::back::spv::write_vec(&module, &info, &options, None).map_err(|why| why.to_string())
}
