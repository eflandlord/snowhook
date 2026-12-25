use snowhook_core::auto::install_from_env;

fn main() {
    // Without this, Cargo would run the script again after any change in this folder.
    println!("cargo::rerun-if-changed=build.rs");
    for name in ["SNOWHOOK_ROOT", "SNOWHOOK", "CI"] {
        println!("cargo::rerun-if-env-changed={name}");
    }
    // Whatever goes wrong, the build must go on.
    let Ok(done) = std::panic::catch_unwind(install_from_env) else {
        return;
    };
    if let Some(config) = done.config {
        println!("cargo::rerun-if-changed={}", config.display());
    }
    for warning in done.warnings {
        println!("cargo::warning={}", warning.replace(['\r', '\n'], " "));
    }
}
