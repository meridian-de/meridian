fn main() {
    // gtk4-layer-shell wraps libwayland-client and only works when it is
    // loaded before it. The binary's own libraries are linked ahead of its
    // dependencies', whatever order those come in.
    println!("cargo:rustc-link-lib=dylib=gtk4-layer-shell");
    println!("cargo::rerun-if-changed=data");
    println!("cargo::rerun-if-changed=../../data/icons");
    glib_build_tools::compile_resources(
        &["data", "../../data"],
        "data/keyboard.gresource.xml",
        "keyboard.gresource",
    );
}
