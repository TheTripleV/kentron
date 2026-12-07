// Python extension modules leave the interpreter's symbols to be found when they are loaded:
// on macOS the linker must be told so (`-undefined dynamic_lookup`), as maturin tells it;
// `build.py` builds with plain cargo, which does not.
fn main() {
    pyo3_build_config::add_extension_module_link_args();
}
