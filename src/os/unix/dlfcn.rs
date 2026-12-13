//! The native dynamic loader ABI from <dlfcn.h>. These are userspace
//! entry points, including on Linux where there is no dlopen system call.

use std::ffi::{c_char, c_int, c_void};

#[repr(C)]
pub(super) struct DlInfo {
    pub dli_fname: *const c_char,
    pub dli_fbase: *mut c_void,
    pub dli_sname: *const c_char,
    pub dli_saddr: *mut c_void,
}

#[cfg_attr(
    any(
        target_os = "linux",
        target_os = "android",
        target_os = "hurd",
        target_os = "solaris",
        target_os = "illumos"
    ),
    link(name = "dl")
)]
unsafe extern "C" {
    pub(super) fn dlopen(path: *const c_char, flags: c_int) -> *mut c_void;
    pub(super) fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    pub(super) fn dlerror() -> *const c_char;
    pub(super) fn dlclose(handle: *mut c_void) -> c_int;
    pub(super) fn dladdr(addr: *const c_void, info: *mut DlInfo) -> c_int;

    #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "freebsd"))]
    pub(super) fn dlvsym(
        handle: *mut c_void,
        name: *const c_char,
        version: *const c_char,
    ) -> *mut c_void;
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub(super) fn dladdr1(
        addr: *const c_void,
        info: *mut DlInfo,
        extra: *mut *mut c_void,
        flags: c_int,
    ) -> c_int;
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub(super) fn dlinfo(handle: *mut c_void, request: c_int, info: *mut c_void) -> c_int;
}

// Lazy, now, local, global. Some ABIs use zero for a default mode.
const FLAGS: (c_int, c_int, c_int, c_int) = if cfg!(target_vendor = "apple") {
    (1, 2, 4, 8)
} else if cfg!(all(target_os = "android", target_pointer_width = "32")) {
    (1, 0, 0, 2)
} else if cfg!(any(target_os = "netbsd", target_os = "nto")) {
    (1, 2, 0x200, 0x100)
} else if cfg!(target_os = "aix") {
    (4, 2, 0x80000, 0x10000)
} else if cfg!(target_os = "haiku") {
    (0, 1, 0, 2)
} else if cfg!(any(
    target_os = "cygwin",
    all(
        target_os = "linux",
        not(target_env = "musl"),
        any(
            target_arch = "mips",
            target_arch = "mips64",
            target_arch = "mips32r6",
            target_arch = "mips64r6"
        )
    )
)) {
    (1, 2, 0, 4)
} else {
    (1, 2, 0, 0x100)
};

pub(super) const RTLD_LAZY: c_int = FLAGS.0;
pub(super) const RTLD_NOW: c_int = FLAGS.1;
pub(super) const RTLD_LOCAL: c_int = FLAGS.2;
pub(super) const RTLD_GLOBAL: c_int = FLAGS.3;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(super) const RTLD_DI_LINKMAP: c_int = 2;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(super) const RTLD_DL_LINKMAP: c_int = 2;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(super) const RTLD_DEEPBIND: c_int = if RTLD_GLOBAL == 4 { 16 } else { 8 };

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
pub(super) const RTLD_NOLOAD: c_int = if cfg!(target_vendor = "apple") {
    0x10
} else if cfg!(target_env = "gnu") && RTLD_GLOBAL == 4 {
    8
} else {
    4
};

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
pub(super) const RTLD_NODELETE: c_int = if cfg!(target_vendor = "apple") {
    0x80
} else {
    0x1000
};
