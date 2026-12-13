//! Regeneration must preserve user edits and fail before writing incompatible code.

#![cfg(feature = "codegen")]

use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn incompatible_runtime_leaves_the_entire_crate_untouched() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("old-bindings");
    fs::create_dir_all(dir.join("src")).unwrap();
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"custom\"\nversion = \"0.1.0\"\n\n[dependencies]\ndlsym = \"0.1.1\"\n",
        ),
        ("src/lib.rs", "// custom library root\n"),
        ("src/bindings.rs", "// previously generated bindings\n"),
    ];
    for (name, contents) in files {
        fs::write(dir.join(name), contents).unwrap();
    }

    // Use a missing header so this also checks that validation precedes parsing.
    let output = Command::new(env!("CARGO_BIN_EXE_dlsym-gen"))
        .arg("--crate")
        .arg(&dir)
        .arg(dir.join("missing.h"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    for needle in ["Cargo.toml", "0.1.1", env!("CARGO_PKG_VERSION"), "rerun"] {
        assert!(stderr.contains(needle), "missing {needle:?} in {stderr}");
    }
    for (name, contents) in files {
        assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), contents);
    }
}

#[test]
fn custom_dependencies_are_preserved_when_regenerating() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("custom-bindings");
    fs::create_dir_all(dir.join("src")).unwrap();
    let header = dir.join("api.h");
    let manifest = dir.join("Cargo.toml");
    let lib = dir.join("src/lib.rs");
    let bindings = dir.join("src/bindings.rs");
    let text = "[package]\nname = \"custom\"\nversion = \"0.1.0\"\n\n[dependencies]\n\
                dlsym = { path = \"../runtime\", default-features = false }\n";
    fs::write(&header, "void example(void);\n").unwrap();
    fs::write(&manifest, text).unwrap();
    fs::write(&lib, "// custom library root\n").unwrap();
    fs::write(&bindings, "// previously generated bindings\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dlsym-gen"))
        .arg("--crate")
        .arg(&dir)
        .arg(&header)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cannot verify"), "{stderr}");
    assert_eq!(fs::read_to_string(manifest).unwrap(), text);
    assert_eq!(fs::read_to_string(lib).unwrap(), "// custom library root\n");
    if !output.status.success()
        && stderr.contains("libclang")
        && !std::env::var("DLSYM_REQUIRE_E2E").is_ok_and(|s| !s.is_empty() && s != "0")
    {
        eprintln!("skipping regeneration: {stderr}");
        return;
    }
    assert!(output.status.success(), "{stderr}");
    assert!(
        fs::read_to_string(bindings)
            .unwrap()
            .contains("pub fn example(")
    );
}
