//! The `library!` macro.
#![allow(missing_docs, clippy::multiple_unsafe_ops_per_block)]

use std::ffi::{CStr, c_char, c_int};

use dlsym::{Bindings, Error, Library};

dlsym::library! {
    /// Bindings exercising every kind of item.
    pub struct LibC {
        unsafe extern "C" {
            /// Safe to call from any thread.
            #[cfg(not(windows))]
            pub safe fn getpid() -> c_int;
            #[cfg(windows)]
            #[link_name = "_getpid"]
            pub safe fn getpid() -> c_int;
            pub fn strlen(s: *const c_char) -> usize;
            pub unsafe fn strcmp(a: *const c_char, b: *const c_char,) -> c_int;
            pub fn sprintf(buf: *mut c_char, fmt: *const c_char, ...) -> c_int;
            #[link_name = "strlen"]
            pub fn string_length(s: *const c_char) -> usize;
            #[optional]
            pub fn dlsym_definitely_missing(x: c_int) -> c_int;
            #[optional]
            pub fn abs(x: c_int) -> c_int;
            #[optional]
            pub fn dlsym_missing_variadic(x: c_int, ...);
            #[optional]
            pub static dlsym_missing_static: c_int;
            fn r#free(p: *mut std::ffi::c_void);
            /// Never looked up: disabled by `cfg`.
            #[cfg(any())]
            pub fn dlsym_disabled_by_cfg();
            #[cfg(all())]
            #[link_name = "strlen"]
            pub fn strlen_enabled_by_cfg(s: *const c_char) -> usize;
        }
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
dlsym::library! {
    struct Glibc {
        unsafe extern "C" {
            static program_invocation_name: *const c_char;
            #[link_name = "program_invocation_name"]
            static mut invocation_name_mut: *const c_char;
            #[link_name = "program_invocation_name"]
            safe static invocation_name_addr: usize;
        }
    }
}

dlsym::library! {
    struct Empty {}
}

fn libc() -> LibC {
    #[cfg(not(windows))]
    let lib = Library::this().unwrap();
    // SAFETY: msvcrt is a system library.
    #[cfg(windows)]
    let lib = unsafe { Library::open("msvcrt.dll") }.unwrap();
    // SAFETY: the platform C runtime matches these declarations.
    unsafe { LibC::load(lib) }.unwrap()
}

#[test]
fn functions() {
    let c = libc();
    assert_eq!(c.getpid() as u32, std::process::id());
    // SAFETY: valid C strings.
    unsafe {
        assert_eq!(c.strlen(c"hello".as_ptr()), 5);
        assert_eq!(c.string_length(c"hi".as_ptr()), 2);
        assert_eq!(c.strcmp(c"a".as_ptr(), c"a".as_ptr()), 0);
    }
    // SAFETY: valid C string.
    assert_eq!(unsafe { c.strlen_enabled_by_cfg(c"abc".as_ptr()) }, 3);
    // `r#free` resolves the `free` symbol.
    // SAFETY: freeing null is a no-op.
    unsafe { c.r#free(std::ptr::null_mut()) };
}

#[test]
fn variadic() {
    let c = libc();
    let mut buf = [0 as c_char; 16];
    // SAFETY: format matches the arguments; `f` does not escape.
    let n = unsafe {
        c.sprintf()
            .with(|f| f(buf.as_mut_ptr(), c"%03d".as_ptr(), 7))
    };
    assert_eq!(n, 3);
    // SAFETY: NUL-terminated by `sprintf`.
    assert_eq!(unsafe { CStr::from_ptr(buf.as_ptr()) }, c"007");
}

#[test]
fn optional() {
    let c = libc();
    // SAFETY: never actually called.
    assert_eq!(unsafe { c.dlsym_definitely_missing(1) }, None);
    // SAFETY: the absolute value of -3 is representable.
    assert_eq!(unsafe { c.abs(-3) }, Some(3));
    assert!(c.dlsym_missing_variadic().is_none());
    // SAFETY: missing, so never dereferenced.
    assert!(unsafe { c.dlsym_missing_static() }.is_none());
}

#[test]
fn mutually_exclusive_declarations_share_a_rust_name() {
    dlsym::library! {
        struct Conditional {
            unsafe extern "C" {
                #[cfg(all())]
                #[link_name = "abs"]
                #[optional]
                fn first(x: c_int) -> c_int;
                #[cfg(any())]
                #[link_name = "dlsym_disabled"]
                fn first();

                #[cfg(any())]
                #[link_name = "dlsym_disabled"]
                fn last();
                #[cfg(all())]
                #[link_name = "abs"]
                #[optional]
                fn last(x: c_int) -> c_int;
            }
        }
    }
    // SAFETY: the enabled aliases both match C abs.
    let bindings = unsafe { Conditional::load(libc_library()) }.unwrap();
    // SAFETY: both enabled declarations are abs with a representable result.
    unsafe {
        assert_eq!(bindings.first(-5), Some(5));
        assert_eq!(bindings.last(-7), Some(7));
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn statics() {
    // SAFETY: the glibc globals are process-wide and stable in this test.
    let g = unsafe { Glibc::load(Library::this().unwrap()) }.unwrap();
    // SAFETY: glibc sets it before `main` and never changes it.
    let name = unsafe { CStr::from_ptr(*g.program_invocation_name()) };
    assert!(!name.to_bytes().is_empty());
    let ptr: *mut *const c_char = g.invocation_name_mut();
    // SAFETY: same object as above.
    assert_eq!(unsafe { *ptr }, unsafe { *g.program_invocation_name() });
    assert_ne!(*g.invocation_name_addr(), 0);
}

#[test]
fn missing_required_symbol() {
    dlsym::library! {
        struct Missing {
            unsafe extern "C" {
                fn dlsym_definitely_missing();
            }
        }
    }
    // SAFETY: the only declared symbol is absent.
    let err = unsafe { Missing::load(libc_library()) }.unwrap_err();
    match err {
        Error::SymbolNotFound { name, .. } => {
            assert_eq!(name.as_c_str(), c"dlsym_definitely_missing")
        }
        e => panic!("{e:?}"),
    }
}

#[test]
fn empty_and_debug() {
    // SAFETY: there are no declared symbols.
    let e = unsafe { Empty::load(libc_library()) }.unwrap();
    assert!(format!("{e:?}").starts_with("Empty { library: Library"));
    let _ = e.library();
}

#[test]
fn send_sync() {
    fn check<T: Send + Sync>() {}
    check::<LibC>();
}

fn libc_library() -> Library {
    #[cfg(not(windows))]
    return Library::this().unwrap();
    // SAFETY: msvcrt is a system library.
    #[cfg(windows)]
    return unsafe { Library::open("msvcrt.dll") }.unwrap();
}

// 32-bit x86 calling conventions, as generated for Windows APIs and C++
// member functions. Only checked to compile.
#[cfg(target_arch = "x86")]
dlsym::library! {
    pub struct X86Conventions {
        unsafe extern "stdcall" {
            #[optional]
            pub fn dlsym_missing_stdcall(x: c_int) -> c_int;
        }
        unsafe extern "fastcall" {
            #[optional]
            pub fn dlsym_missing_fastcall(x: c_int) -> c_int;
        }
        unsafe extern "thiscall-unwind" {
            #[optional]
            pub fn dlsym_missing_thiscall(this: *mut c_char, x: c_int) -> c_int;
        }
    }
}
