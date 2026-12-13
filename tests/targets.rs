//! Cross-target generation, including a downstream compile and runtime call.
#![cfg(feature = "codegen")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use dlsym::codegen::{Builder, Generated, Target, parse};

const LINUX: &str = "x86_64-unknown-linux-gnu";
const WINDOWS: &str = "x86_64-pc-windows-msvc";
const APPLE: &str = "aarch64-apple-darwin";
const FULLRUST: &str = "x86_64-unknown-linux-fullrust";

fn header(name: &str, text: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, text).unwrap();
    path
}

fn generate(builder: &Builder) -> Option<Generated> {
    match builder.generate() {
        Err(parse::Error::LibClang(e))
            if !std::env::var("DLSYM_REQUIRE_E2E").is_ok_and(|v| !v.is_empty() && v != "0") =>
        {
            eprintln!("skipping target test: {e}");
            None
        }
        result => Some(result.unwrap()),
    }
}

#[test]
fn merge_across_four_targets() {
    let common = header(
        "multi.h",
        r#"
        #define ANSWER 42
        struct Common { int a, b; };
        struct Fields { long a; int b; };
        int abs(int x);
        long native_long(long x);
        #ifdef _WIN32
        int platform(int x);
        int win_only(void);
        #else
        double platform(double x);
        #endif
        #ifdef __APPLE__
        typedef int Api;
        #endif
        #ifdef FOREIGN
        int foreign(void);
        #endif
    "#,
    );
    let builder = Builder::new()
        .header(&common)
        .struct_name("Api")
        .clang_arg("-nostdinc")
        .optional("native_long")
        .optional("platform")
        .optional("foreign")
        .optional("win_only")
        .target(Target::new(LINUX).library_name("libc.so.6"))
        .target(Target::new(WINDOWS).library_name("msvcrt.dll"))
        .target(Target::new(APPLE).library_name("libSystem.B.dylib"))
        .target(
            Target::new(FULLRUST)
                .library_name("libc.so.6")
                .clang_arg("-DFOREIGN"),
        );
    let Some(generated) = generate(&builder) else {
        return;
    };
    assert_eq!(generated.struct_name, "ApiLib");
    assert!(generated.headers.contains(&common.canonicalize().unwrap()));
    let src = &generated.code;
    assert_eq!(src.matches("pub fn abs(").count(), 1);
    assert_eq!(src.matches("pub fn platform(").count(), 2);
    assert_eq!(src.matches("pub const ANSWER:").count(), 1);
    assert_eq!(src.matches("pub struct Common {").count(), 1);
    assert_eq!(src.matches("pub struct Fields {").count(), 2);
    assert_eq!(src.matches("pub struct ApiLib {").count(), 1);
    assert_eq!(src.matches("pub const LIBRARY_NAMES:").count(), 3);
    assert!(src.contains("pub fn foreign("));
    assert!(!src.contains("#!["));
    assert_eq!(generate(&builder).unwrap().code, *src);
    let report = generated.differences.join("\n");
    for needle in [
        "record Fields",
        "size 16 align 8",
        "size 8 align 4",
        "function platform",
        "function win_only",
        "function foreign",
        "absent",
    ] {
        assert!(report.contains(needle), "{needle} in {report}");
    }
    assert!(!report.contains("function abs"));
    assert!(report.contains("function native_long"));
    assert!(report.contains("c_long (32 bits)"));
    assert!(report.contains("c_long (64 bits)"));
    assert!(report.contains(APPLE));
    #[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
    run_generated(src);
}

#[cfg(all(target_arch = "x86_64", target_os = "linux", target_env = "gnu"))]
fn run_generated(code: &str) {
    let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join("multi-target");
    std::fs::create_dir_all(work.join("src")).unwrap();
    std::fs::write(work.join("src/generated.rs"), code).unwrap();
    std::fs::write(
        work.join("src/main.rs"),
        r#"
        #[allow(dead_code, non_snake_case, non_camel_case_types)]
        mod bindings { include!("generated.rs"); }
        use bindings::*;
        fn main() {
            assert_eq!(ANSWER, 42);
            assert_eq!(ApiLib::LIBRARY_NAMES, &["libc.so.6"]);
            assert_eq!(size_of::<Fields>(), 16);
            // SAFETY: the test binds the platform C library.
            let lib = unsafe { ApiLib::open_default().unwrap() };
            assert_eq!(unsafe { lib.abs(-5) }, 5);
            assert_eq!(unsafe { lib.platform(2.0) }, None);
        }
    "#,
    )
    .unwrap();
    std::fs::write(
        work.join("Cargo.toml"),
        format!(
            r#"
        [package]
        name = "dlsym-target-test"
        version = "0.0.0"
        edition = "2024"
        [dependencies]
        dlsym = {{ path = {:?} }}
        [workspace]
    "#,
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    let lock = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.lock");
    if lock.is_file() {
        std::fs::copy(lock, work.join("Cargo.lock")).unwrap();
    }
    let result = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--offline"])
        .current_dir(&work)
        .env("CARGO_TARGET_DIR", work.join("target"))
        .env("RUSTFLAGS", "-D warnings")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{code}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn per_target_headers_and_duplicate_guards() {
    let a = header("linux-api.h", "int only_linux(void);");
    let b = header("windows-api.h", "int only_windows(void);");
    let base = Builder::new().header(&a).target(LINUX);
    let Some(out) = generate(&base.clone().target(Target::new(WINDOWS).header(&b))) else {
        return;
    };
    assert!(out.headers.contains(&a.canonicalize().unwrap()));
    assert!(out.headers.contains(&b.canonicalize().unwrap()));
    assert_eq!(out.code.matches("pub fn only_linux(").count(), 1);
    assert_eq!(out.code.matches("pub fn only_windows(").count(), 1);
    for triple in [LINUX, "x86_64-unknown-linux"] {
        let error = base
            .clone()
            .target(triple)
            .generate()
            .unwrap_err()
            .to_string();
        assert!(error.contains("overlapping"), "{error}");
    }
}

fn check_cli(output: &Output) -> bool {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success()
        && stderr.contains("libclang")
        && !std::env::var("DLSYM_REQUIRE_E2E").is_ok_and(|v| !v.is_empty() && v != "0")
    {
        eprintln!("skipping CLI test: {stderr}");
        return false;
    }
    assert!(output.status.success(), "{stderr}");
    true
}

#[test]
fn cli_target_inputs_and_abi_report() {
    use std::fs;
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("target-inputs");
    fs::create_dir_all(root.join("sdk/usr/include")).unwrap();
    fs::write(
        root.join("sdk/usr/include/unique_dlsym_api.h"),
        "#define VALUE 24\nint from_sdk(void);",
    )
    .unwrap();
    fs::write(
        root.join("native.h"),
        "#include <unique_dlsym_api.h>\nint shared(void);\nint variant(int x);",
    )
    .unwrap();
    fs::write(
        root.join("foreign.h"),
        r#"
        #ifndef EXAMPLE
        #error Missing target definition
        #endif
        #define VALUE EXAMPLE
        int shared(void);
        float variant(float x);
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dlsym-gen"))
        .current_dir(&root)
        .args([
            "--target-header",
            &format!("{LINUX}=native.h"),
            "--target",
            LINUX,
            "--target-sysroot",
            &format!("{LINUX}=sdk"),
            "--target",
            WINDOWS,
            "--target-header",
            &format!("{WINDOWS}=foreign.h"),
            "--target-arg",
            &format!("{WINDOWS}=-DEXAMPLE=28"),
            "--target-lib",
            &format!("{LINUX}=libexample.so"),
            "--target-lib",
            &format!("{WINDOWS}=example.dll"),
            "--abi-report",
            "abi.txt",
            "-o",
            "bindings.rs",
        ])
        .output()
        .unwrap();
    if !check_cli(&output) {
        return;
    }
    let code = fs::read_to_string(root.join("bindings.rs")).unwrap();
    assert_eq!(code.matches("pub fn shared(").count(), 1);
    assert_eq!(code.matches("pub fn variant(").count(), 2);
    for needle in ["from_sdk", "libexample.so", "example.dll"] {
        assert!(code.contains(needle), "missing {needle}");
    }
    let report = fs::read_to_string(root.join("abi.txt")).unwrap();
    for needle in [
        "function variant",
        "constant VALUE",
        "function from_sdk",
        "absent",
    ] {
        assert!(report.contains(needle), "{report}");
    }
    assert!(!report.contains("function shared"));
}

#[test]
fn new_crate_accepts_a_nested_report_and_a_bindings_header() {
    use std::fs;
    let root =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("new-crate-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let header = "long example(long value);";
    fs::write(root.join("bindings.h"), header).unwrap();
    let generate = |report: &str| {
        Command::new(env!("CARGO_BIN_EXE_dlsym-gen"))
            .current_dir(&root)
            .args([
                "bindings.h",
                "--target",
                LINUX,
                "--target",
                WINDOWS,
                "--crate",
                "example-dl",
                "--abi-report",
                report,
            ])
            .output()
            .unwrap()
    };
    let output = generate("example-dl/abi.txt");
    if !check_cli(&output) {
        return;
    }
    let report = fs::read_to_string(root.join("example-dl/abi.txt")).unwrap();
    assert!(report.contains("function example"), "{report}");
    let lib = fs::read_to_string(root.join("example-dl/src/lib.rs")).unwrap();
    assert!(lib.contains("Bindings as BindingsTrait"));
    assert!(lib.contains("use example_dl::{BindingsTrait, Bindings};"));

    let output = generate("./bindings.h");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("input header"));
    assert_eq!(fs::read_to_string(root.join("bindings.h")).unwrap(), header);
}
