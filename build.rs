//! Builds the runtime library of native programs (`runtime/`) and leaves it
//! where the compiler can embed it: `tarn build` carries the library inside
//! itself and needs nothing but a linker.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    for path in [
        "runtime/src",
        "runtime/Cargo.toml",
        "runtime/Cargo.lock",
        "src/text.rs",
        "src/beneath.rs",
        "build.rs",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    // Once for Linux, once for AetherOS.
    for (features, name) in [("", "libtarn_rt.a"), ("aetheros", "libtarn_rt_aetheros.a")] {
        // A target directory of its own: the outer build holds the lock on
        // the usual one. The flags and wrappers of the outer build
        // (clippy's, for one) are not meant for the runtime.
        let target = out.join(if features.is_empty() {
            "runtime".to_string()
        } else {
            format!("runtime-{features}")
        });
        let status = Command::new(&cargo)
            .args([
                "build",
                "--release",
                "--manifest-path",
                "runtime/Cargo.toml",
                "--features",
                features,
                "--target-dir",
            ])
            .arg(&target)
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env_remove("CLIPPY_ARGS")
            .env_remove("CARGO_TARGET_DIR")
            .status()
            .expect("run cargo to build the runtime");
        assert!(status.success(), "the runtime library did not build");
        let library = target.join("release/libtarn_rt.a");
        std::fs::copy(&library, out.join(name)).expect("copy the runtime library");
    }
}
