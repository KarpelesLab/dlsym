//! End-to-end tests of the generator: compile `tests/fixtures/demo` (C) and
//! `tests/fixtures/cpp` (C++) into shared libraries with the system
//! compiler, generate bindings for their headers, then build and run each
//! fixture's `main.rs` against them.
//!
//! Skipped (with a message) when libclang or a compiler is unavailable,
//! unless `DLSYM_REQUIRE_E2E` is set, as in CI.

#![cfg(feature = "codegen")]

use std::path::{Path, PathBuf};
use std::process::Command;

use dlsym::codegen::{Builder, parse};

#[path = "fixtures/callbacks/mod.rs"]
mod callbacks;

fn skip(why: &str) {
    if std::env::var("DLSYM_REQUIRE_E2E").is_ok_and(|v| !v.is_empty() && v != "0") {
        panic!("end-to-end test required but {why}");
    }
    eprintln!("skipping end-to-end test: {why}");
}

fn compiler(env: &str, names: [&str; 3]) -> Option<String> {
    let candidates = std::env::var(env)
        .into_iter()
        .chain(names.map(String::from));
    candidates.into_iter().find(|cc| {
        Command::new(cc)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/demo")
}

/// Compiles `source` into the shared library `lib`.
fn compile(cc: &str, source: &Path, lib: &Path) {
    let mut cmd = Command::new(cc);
    if cfg!(target_vendor = "apple") {
        cmd.arg("-dynamiclib");
    } else {
        cmd.arg("-shared");
    }
    if cfg!(unix) {
        cmd.arg("-fPIC");
    }
    let status = cmd
        .arg("-o")
        .arg(lib)
        .arg(source)
        .status()
        .expect("run the compiler");
    assert!(status.success(), "{cc} failed on {}", source.display());
}

/// Builds a crate from the generated `code` and `main`, and runs it with
/// `lib` as its argument; it must print `{name} ok`.
fn run(name: &str, work: &Path, code: &str, main: &Path, lib: &Path) {
    std::fs::create_dir_all(work.join("src")).unwrap();
    std::fs::write(work.join("src/bindings.rs"), code).unwrap();
    std::fs::copy(main, work.join("src/main.rs")).unwrap();
    std::fs::write(
        work.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}-e2e\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n\
             [dependencies]\ndlsym = {{ path = {:?} }}\n\n\
             [lints.rust]\n\
             unexpected_cfgs = {{ level = \"warn\", check-cfg = ['cfg(target_os, values(\"fullrust\"))'] }}\n\n\
             [workspace]\n",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();

    // The fixture only depends on this checkout. Reuse the versions built
    // by the outer Cargo invocation and keep the nested build offline too
    // (Cargo does not forward its command-line `--offline` to subprocesses).
    let lock = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.lock");
    if lock.exists() {
        std::fs::copy(lock, work.join("Cargo.lock")).unwrap();
    }
    let out = Command::new(env!("CARGO"))
        .args(["run", "--offline", "--quiet", "--manifest-path"])
        .arg(work.join("Cargo.toml"))
        .arg("--")
        .arg(lib)
        .env(
            "CARGO_TARGET_DIR",
            Path::new(env!("CARGO_TARGET_TMPDIR")).join("e2e-target"),
        )
        // Don't inherit `-D warnings` and the like, but let CI pass flags
        // the nested build needs (musl: `-C target-feature=-crt-static`).
        .env(
            "RUSTFLAGS",
            std::env::var("DLSYM_E2E_RUSTFLAGS").unwrap_or_default(),
        )
        .output()
        .expect("run cargo");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains(&format!("{name} ok")),
        "generated bindings failed:\n--- stdout\n{stdout}\n--- stderr\n{stderr}\n--- bindings\n{code}"
    );
}

#[test]
fn demo_library() {
    if cfg!(target_pointer_width = "32") {
        // libclang and the C compiler target the 64-bit host.
        eprintln!("skipping end-to-end test on a 32-bit target");
        return;
    }
    let Some(cc) = compiler("CC", ["cc", "clang", "gcc"]) else {
        return skip("no C compiler found");
    };
    let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join("e2e-demo");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    let lib = work.join(dlsym::library_filename("demo"));
    compile(&cc, &fixtures().join("demo.c"), &lib);

    let generated = match Builder::new()
        .header(fixtures().join("demo.h"))
        .struct_name("Demo")
        .safe("demo_add")
        .safe("demo_is_even")
        .owned("demo_handle", "demo_handle_free", ["demo_handle_new"])
        .safe_handle("demo_handle_get")
        .wrap("demo_strlen:str,safe")
        .wrap("demo_sum_bytes:slice=data/len,safe")
        .wrap("demo_fill:slice=buf/len")
        .wrap("demo_parse:str,out=out,ret=nonzero,safe")
        .wrap("demo_output:out=ret,ret=nonzero,safe")
        .wrap("demo_pair:slice=b/len,slice=a/len,safe")
        .wrap("demo_byte_name:str?=name,ret=static-str,safe")
        .wrap("demo_checked:ret=negative,safe")
        .wrap("demo_fail_errno:ret=errno,safe")
        .wrap("demo_version:ret=static-str,safe")
        .wrap("demo_handle_label:slice=buf/len,ret=negative")
        .safe_handle("demo_handle_label")
        .wrap("demo_greet:str?,safe")
        .wrap("demo_handle_open:out=out,ret=nonzero,safe")
        // Probing the built library marks `demo_not_implemented` optional.
        .library_name(lib.to_str().unwrap())
        .generate()
    {
        Ok(g) => g,
        Err(parse::Error::LibClang(e)) => return skip(&e),
        Err(e) => panic!("{e}"),
    };
    assert!(
        generated
            .warnings
            .iter()
            .any(|w| w.contains("demo_long_double")),
        "{:?}",
        generated.warnings
    );
    assert!(
        generated
            .warnings
            .iter()
            .any(|w| w.contains("`demo_not_implemented` is not exported")),
        "{:?}",
        generated.warnings
    );
    let mut code = generated.code;

    // Check the generated code, then build a crate around it.
    for needle in [
        "#[repr(C, packed)]\n#[derive(Clone, Copy, Debug)]\npub struct demo_packed",
        "#[repr(C, align(16))]",
        "#[repr(C, packed(2))]",
        "pub union demo_number",
        "pub struct demo_handle {\n    _private: [u8; 0],",
        "pub const DEMO_VERSION: &::core::ffi::CStr = c\"1.2.3\";",
        "pub fn demo_sum(count: ::core::ffi::c_int, ...) -> ::core::ffi::c_int;",
        "pub safe fn demo_add(",
        "pub struct DemoHandle<'lib> {",
        "pub unsafe fn demo_handle_label_rs(",
        "pub fn demo_add_ten(&self, x: ::core::ffi::c_int) -> ::core::ffi::c_int {",
        "#[optional]\n            pub fn demo_not_implemented()",
    ] {
        assert!(code.contains(needle), "missing {needle:?}");
    }
    assert!(
        !code.contains("demo_long_double"),
        "long double is unsupported"
    );
    assert!(
        !code.contains("demo_twice"),
        "only macros wrapping a call are bound"
    );
    assert!(
        !code.contains("demo_inline"),
        "static inline functions have no symbol"
    );
    assert!(!code.contains("DEMO_EMPTY") && !code.contains("DEMO_FUNC_LIKE"));
    check_builder_defaults(&work, &lib, &mut code);
    run("demo", &work, &code, &fixtures().join("main.rs"), &lib);
}

/// Use the same host library to distinguish a skipped probe from a real one.
/// A function-only header has no record layout assertions to catch a mismatch.
fn check_builder_defaults(work: &Path, lib: &Path, bindings: &mut String) {
    let dep = work.join("declaration.h");
    let header = work.join("inputs.h");
    std::fs::write(&dep, "int demo_not_implemented(void);\n").unwrap();
    std::fs::write(&header, "#include \"declaration.h\"\n").unwrap();
    let builder = || {
        Builder::default()
            .header(&header)
            .library_name(lib.to_str().unwrap())
    };
    let target = "i686-pc-windows-msvc";
    let generated = builder().target(target).generate().unwrap();
    for path in [dep, header.clone()] {
        assert!(generated.headers.contains(&path.canonicalize().unwrap()));
    }
    for needle in [
        "target_arch = \"x86\"",
        "target_os = \"windows\"",
        "::core::compile_error!",
        "pub fn demo_not_implemented()",
    ] {
        assert!(generated.code.contains(needle), "missing {needle:?}");
    }
    assert!(!generated.code.contains("#[optional]"));

    let probed = builder().probe(true).target(target).generate().unwrap();
    assert!(probed.code.contains("#[optional]"));
    let native = builder().generate().unwrap();
    assert!(native.code.contains("pub struct Bindings {"));
    assert!(native.code.contains("#[optional]"));
    bindings.push_str("\nmod defaults {\n");
    bindings.push_str(&native.code);
    bindings.push_str("}\n");
}

#[test]
fn invalid_annotations_do_not_create_safe_fallbacks() {
    let generated = match Builder::new()
        .header(fixtures().join("demo.h"))
        .owned("demo_handle", "demo_handle_free", ["demo_handle_new"])
        .wrap("demo_handle_new:str=path,safe")
        .wrap("demo_handle_label:slice=buf/count,safe")
        .safe_handle("demo_handle_label")
        .wrap("demo_handle_set:out=h,safe")
        .wrap("demo_greet:str?=typo,safe")
        .wrap("demo_handle_get:safe")
        .generate()
    {
        Ok(g) => g,
        Err(parse::Error::LibClang(e)) => return skip(&e),
        Err(e) => panic!("{e}"),
    };
    let warnings = generated.warnings.join("\n");
    for needle in [
        "no parameter `typo`",
        "no parameter `path`",
        "no parameter `count`",
        "output `h` requires a complete type",
        "skipped method `DemoHandle::label`",
        "skipped constructor `demo_handle_new`",
    ] {
        assert!(
            warnings.contains(needle),
            "missing {needle:?} in {warnings}"
        );
    }
    let code = generated.code;
    for absent in [
        "fn demo_handle_new_owned(",
        "fn demo_handle_label_rs(",
        "fn demo_handle_set_rs(",
        "fn demo_greet_rs(",
        "fn label(",
    ] {
        assert!(!code.contains(absent), "unexpected {absent} in bindings");
    }
    assert!(code.contains("pub fn get(&self)"));
    assert!(code.contains("pub unsafe fn demo_handle_get_rs("));
}

#[test]
fn optional_release_suppresses_owners_and_owned_outputs() {
    let generated = match Builder::new()
        .header(fixtures().join("demo.h"))
        .owned("demo_handle", "demo_handle_free", ["demo_handle_new"])
        .optional("demo_*_free")
        .wrap("demo_handle_open:out=out,ret=nonzero,safe")
        .wrap("demo_handle_label:slice=h/len")
        .generate()
    {
        Ok(g) => g,
        Err(parse::Error::LibClang(e)) => return skip(&e),
        Err(e) => panic!("{e}"),
    };
    let warnings = generated.warnings.join("\n");
    assert!(warnings.contains("release function `demo_handle_free` is optional"));
    assert!(warnings.contains("no owner available for `demo_handle`"));
    assert!(warnings.contains("slice `h` requires a complete element type"));
    assert!(!generated.code.contains("pub struct DemoHandle<'lib>"));
    assert!(!generated.code.contains("fn demo_handle_new_owned("));
    assert!(!generated.code.contains("fn demo_handle_open_rs("));
    assert!(generated.code.contains("fn demo_handle_new("));
}

#[test]
fn cpp_library() {
    if cfg!(target_pointer_width = "32") {
        eprintln!("skipping end-to-end test on a 32-bit target");
        return;
    }
    let Some(cxx) = compiler("CXX", ["c++", "clang++", "g++"]) else {
        return skip("no C++ compiler found");
    };
    let fixtures = fixtures().with_file_name("cpp");
    let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join("e2e-cpp");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).unwrap();
    let lib = work.join(dlsym::library_filename("cpp"));
    compile(&cxx, &fixtures.join("cpp.cpp"), &lib);

    let mut builder = Builder::new()
        .header(fixtures.join("cpp.hpp"))
        .struct_name("Cpp")
        .safe_handle("geo_Counter_get")
        .library_name(lib.to_str().unwrap());
    if let Ok(target) = std::env::var("CARGO_BUILD_TARGET") {
        // The nested build can run on fullrust using the host C++ fixture.
        builder = builder.target(target).probe(true);
    }
    let generated = match builder.generate() {
        Ok(g) => g,
        Err(parse::Error::LibClang(e)) => return skip(&e),
        Err(e) => panic!("{e}"),
    };
    let code = generated.code;
    let warnings = generated.warnings.join("\n");
    assert!(
        warnings.contains("non-trivial C++ type"),
        "make_name returns a non-trivial type by value:\n{warnings}"
    );
    assert!(
        !warnings.contains("not exported"),
        "every mangled name resolves:\n{warnings}"
    );
    for needle in [
        "unsafe extern \"C-unwind\"",
        "pub fn geo_checked_div(",
        "pub fn geo_name_len(n: *const geo_Name)",
        "pub fn cpp_plain(",
        "pub const geo_shape_square: geo_shape",
        // Private members are laid out but not `pub`.
        "pub struct geo_Registry {\n    v: ::core::ffi::c_int,",
        // Non-trivial classes keep their size, not their fields.
        "#[derive(Debug)]\npub struct geo_Name {\n    _opaque: [u8; 8],",
        "pub struct GeoCounter<'lib> {",
        "ObjectStorage::from_raw(self.raw)",
        "pub fn get(&self) -> ::core::ffi::c_int {",
        "pub unsafe fn add_int(&mut self, n: ::core::ffi::c_int)",
        "pub fn geo_Registry_value(this: *const geo_Registry)",
    ] {
        assert!(code.contains(needle), "missing {needle:?} in\n{code}");
    }
    for absent in ["secret", "make_name", "fn geo_Registry_Registry"] {
        assert!(
            !code.contains(absent),
            "{absent:?} must not be bound:\n{code}"
        );
    }
    assert!(
        !code.contains("#[link_name = \"cpp_plain\"]"),
        "extern \"C\" functions keep their plain names"
    );
    run("cpp", &work, &code, &fixtures.join("main.rs"), &lib);
}
