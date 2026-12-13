//! Platform-specific functionality.
//!
//! The portable API lives at the crate root. These modules expose extension
//! traits for loader features that only exist on one platform family.

#[cfg(unix)]
pub mod unix;
#[cfg(unix)]
pub(crate) use self::unix as imp;

#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
pub(crate) use self::windows as imp;

// fullrust is Linux underneath but not `cfg(unix)`: it has no libc, so
// libraries are loaded through the system's `ld.so`, booted by `dldota`.
#[cfg(target_os = "fullrust")]
pub mod fullrust;
#[cfg(target_os = "fullrust")]
pub(crate) use self::fullrust as imp;

#[cfg(not(any(unix, windows, target_os = "fullrust")))]
compile_error!("dlsym supports only Unix-like, Windows and fullrust targets");

/// Converts the filesystem path for the platform loader. oscall uses a
/// stack buffer for short paths and supports non-UTF-8 file names.
#[cfg(any(unix, target_os = "fullrust"))]
fn with_path<T>(
    path: &std::ffi::OsStr,
    open: impl FnOnce(&std::ffi::CStr) -> crate::Result<T>,
) -> crate::Result<T> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_bytes();
    #[cfg(any(
        target_os = "macos",
        target_os = "fullrust",
        all(
            target_os = "linux",
            target_endian = "little",
            any(
                target_arch = "x86",
                all(target_arch = "x86_64", target_pointer_width = "64"),
                target_arch = "arm",
                target_arch = "aarch64",
                target_arch = "riscv32",
                target_arch = "riscv64"
            )
        )
    ))]
    {
        oscall::raw::with_cstr(bytes, |s| Ok(open(s))).map_err(|error| {
            match bytes.iter().position(|&b| b == 0) {
                Some(position) => crate::Error::InteriorNul { position },
                None => crate::Error::Open {
                    path: path.to_owned(),
                    message: error.to_string(),
                },
            }
        })?
    }
    // Other Unix platforms, including FreeBSD, Android and s390x Linux.
    #[cfg(not(any(
        target_os = "macos",
        target_os = "fullrust",
        all(
            target_os = "linux",
            target_endian = "little",
            any(
                target_arch = "x86",
                all(target_arch = "x86_64", target_pointer_width = "64"),
                target_arch = "arm",
                target_arch = "aarch64",
                target_arch = "riscv32",
                target_arch = "riscv64"
            )
        )
    )))]
    {
        let cpath = std::ffi::CString::new(bytes).map_err(|e| crate::Error::InteriorNul {
            position: e.nul_position(),
        })?;
        open(&cpath)
    }
}

/// Outcome of a raw symbol lookup.
pub(crate) enum Lookup {
    /// The symbol exists. Its address may legitimately be null.
    Found(*mut std::ffi::c_void),
    /// The symbol does not exist; carries the loader's message.
    NotFound(String),
    /// A symbol was found, but could not be retained or wrapped.
    #[cfg(any(target_os = "fullrust", all(target_os = "linux", target_env = "gnu")))]
    Failed(crate::Error),
}
