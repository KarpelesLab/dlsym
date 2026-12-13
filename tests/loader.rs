//! Linux loader behavior requiring a library with custom symbols.
#![cfg(any(
    all(target_os = "linux", target_env = "gnu", target_arch = "x86_64"),
    target_os = "fullrust"
))]

use dlsym::{Error, Library};

fn fixture() -> Option<std::path::PathBuf> {
    // The fullrust tests also run in an Alpine container with no compiler.
    // Only the glibc run supports the indirect function in this fixture.
    #[cfg(target_os = "fullrust")]
    return std::env::var_os("DLSYM_GLIBC_FIXTURE").map(Into::into);

    #[cfg(not(target_os = "fullrust"))]
    {
        static FIXTURE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        let path = FIXTURE.get_or_init(|| {
            let out = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("libdlsym_fixture.so");
            let status = std::process::Command::new("cc")
                .args(["-shared", "-fPIC", "tests/fixtures/loader.c", "-o"])
                .arg(&out)
                .status()
                .expect("compile loader fixture");
            assert!(status.success());
            out
        });
        Some(path.clone())
    }
}

#[test]
fn null_function_is_distinct_from_missing() {
    let Some(path) = fixture() else { return };
    // SAFETY: the fixture defines no initializers.
    let lib = unsafe { Library::open(path) }.unwrap();
    type Function = unsafe extern "C" fn();
    // SAFETY: the indirect function has this signature.
    let null = unsafe { lib.get::<Function>(c"dlsym_fixture_null") };
    assert!(matches!(null, Err(Error::NullSymbol { .. })), "{null:?}");
    // SAFETY: this symbol is absent.
    let missing = unsafe { lib.get::<Function>(c"dlsym_fixture_missing") };
    assert!(matches!(missing, Err(Error::SymbolNotFound { .. })));
}

#[cfg(target_os = "linux")]
#[test]
fn arc_symbol_keeps_its_global_provider_loaded() {
    use dlsym::os::unix::OpenOptions;
    use std::sync::Arc;

    // Give this test its own loader identity, independent of parallel tests.
    let path = fixture().unwrap().with_file_name("libdlsym_global.so");
    std::fs::copy(fixture().unwrap(), &path).unwrap();
    let loaded = || {
        // SAFETY: NOLOAD only acquires an existing reference.
        unsafe { OpenOptions::new().no_load(true).open(&path) }.is_ok()
    };
    type Value = unsafe extern "C" fn() -> i32;
    for global in [false, true] {
        assert!(!loaded());
        // SAFETY: the fixture has no initializers or destructors.
        let provider = unsafe { OpenOptions::new().global(global).open(&path) }.unwrap();
        let provider = Arc::new(provider);
        let lookup = if global {
            Arc::new(Library::this().unwrap())
        } else {
            Arc::clone(&provider)
        };
        for _ in 0..2 {
            // SAFETY: the fixture exports this function and is still loaded.
            let _ = unsafe { lookup.get::<Value>(c"dlsym_fixture_value") }.unwrap();
        }
        // SAFETY: the same provider is live through lookup.
        let symbol = unsafe { lookup.get_arc::<Value>(c"dlsym_fixture_value") }.unwrap();
        drop(lookup);
        drop(provider);
        assert!(loaded(), "provider unloaded during use (global={global})");
        // SAFETY: the provider is still loaded and the function takes no arguments.
        assert_eq!(unsafe { symbol.call(()) }, 42);
        drop(symbol);
        assert!(!loaded(), "provider leaked (global={global})");
    }
}
