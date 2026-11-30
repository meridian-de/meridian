fn main() {
    println!("cargo:rerun-if-env-changed=POLKIT_AGENT_HELPER");
    if let Ok(path) = std::env::var("POLKIT_AGENT_HELPER")
        && !path.is_empty()
    {
        println!("cargo:rustc-env=MERIDIAN_POLKIT_AGENT_HELPER={path}");
    }
}
