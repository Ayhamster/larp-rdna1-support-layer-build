//! Standalone hardware checks. No files or game installation required.
fn main() {
    let debug = std::env::args_os().any(|arg| arg == "--debug");
    larp_gpu::rdna1_check::run(debug);
}
