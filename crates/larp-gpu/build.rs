//! Compiles D3D12 Memory Allocator and the layer's two C functions over it (`d3d12ma/`), for
//! `src/texheap.rs`. Only a Windows target has D3D12.

fn main() {
    println!("cargo:rerun-if-changed=d3d12ma");
    // The directory line covers files added or removed; these name the files
    // compiled below and the header both of them include, so an edit of one
    // reruns the build even where a directory timestamp would not.
    println!("cargo:rerun-if-changed=d3d12ma/D3D12MemAlloc.cpp");
    println!("cargo:rerun-if-changed=d3d12ma/D3D12MemAlloc.h");
    println!("cargo:rerun-if-changed=d3d12ma/shim.cpp");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    internal_shaders();
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .include("d3d12ma")
        .file("d3d12ma/D3D12MemAlloc.cpp")
        .file("d3d12ma/shim.cpp")
        .warnings(false)
        .compile("larp_d3d12ma");
}

/// The internal passes can use the same DXC as the application's replacements.
/// A build without it uses the system HLSL compiler at runtime instead.
fn internal_shaders() {
    use std::path::PathBuf;
    use std::process::Command;

    println!("cargo:rerun-if-env-changed=DXC");
    println!("cargo:rerun-if-env-changed=PATH");
    let compiler = std::env::var_os("DXC").filter(|value| !value.is_empty()).unwrap_or_else(|| "dxc".into());
    if std::path::Path::new(&compiler).is_file() {
        println!("cargo:rerun-if-changed={}", std::path::Path::new(&compiler).display());
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo output directory"));
    for (shader, profile, entry) in [
        ("ambient-average", "cs_6_0", "main"),
        ("ambient-fill", "cs_6_0", "main"),
        ("ambient-material", "cs_6_0", "main"),
        ("detile", "cs_6_0", "main"),
        ("mesh-prepare", "cs_6_0", "main"),
        ("mesh-run", "cs_6_0", "main"),
        ("mesh-regions", "cs_6_0", "main"),
        ("planes", "vs_6_0", "corner"),
        ("planes", "ps_6_0", "texel"),
    ] {
        let source = format!("shaders/{shader}.hlsl");
        println!("cargo:rerun-if-changed={source}");
        let suffix = if entry == "main" { String::new() } else { format!("-{entry}") };
        let dxil = out.join(format!("{shader}{suffix}.dxil"));
        let mut dxc = Command::new(&compiler);
        if shader.starts_with("mesh-") {
            dxc.arg("-DRDNA1=1");
        }
        match dxc.args(["-T", profile, "-E", entry, "-Qstrip_debug", "-Qstrip_reflect", "-Fo"])
            .arg(&dxil).arg(&source).status()
        {
            Ok(status) if status.success() => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::write(dxil, []).expect("mark the compute shader for runtime compilation");
            }
            other => panic!("could not compile {source} {entry}: {other:?}"),
        }
    }
}
