//! Unix-specific functionality (`dlopen` and friends).

mod dlfcn;

use std::ffi::{CStr, OsStr, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::ptr::NonNull;

use super::Lookup;
use crate::{Error, Library, Result};

pub(crate) const DEFAULT_FLAGS: c_int = dlfcn::RTLD_NOW | dlfcn::RTLD_LOCAL;

/// Options for opening a library with `dlopen`.
///
/// The defaults match [`Library::open`]: `RTLD_NOW | RTLD_LOCAL`.
///
/// ```no_run
/// use dlsym::os::unix::OpenOptions;
///
/// // SAFETY: libm has no unsound initialisers.
/// let libm = unsafe { OpenOptions::new().global(true).open("libm.so.6") }?;
/// # Ok::<(), dlsym::Error>(())
/// ```
#[derive(Debug, Clone)]
pub struct OpenOptions {
    flags: c_int,
}

impl Default for OpenOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenOptions {
    /// Returns the default options (`RTLD_NOW | RTLD_LOCAL`).
    pub fn new() -> Self {
        Self {
            flags: DEFAULT_FLAGS,
        }
    }

    fn set(&mut self, flag: c_int, on: bool) -> &mut Self {
        if on {
            self.flags |= flag;
        } else {
            self.flags &= !flag;
        }
        self
    }

    /// Resolves undefined symbols on first use (`RTLD_LAZY`) instead of
    /// before `open` returns (`RTLD_NOW`).
    ///
    /// A symbol that then fails to resolve aborts the process when called,
    /// rather than making `open` fail.
    pub fn lazy(&mut self, lazy: bool) -> &mut Self {
        self.set(dlfcn::RTLD_NOW, !lazy).set(dlfcn::RTLD_LAZY, lazy)
    }

    /// Makes the library's symbols available to libraries loaded later
    /// (`RTLD_GLOBAL`) instead of keeping them private (`RTLD_LOCAL`).
    pub fn global(&mut self, global: bool) -> &mut Self {
        self.set(dlfcn::RTLD_LOCAL, !global)
            .set(dlfcn::RTLD_GLOBAL, global)
    }

    /// Never unloads the library, even once every handle is closed
    /// (`RTLD_NODELETE`). Use this for libraries that are unsound to unload,
    /// e.g. ones that register thread-local destructors.
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    pub fn no_delete(&mut self, no_delete: bool) -> &mut Self {
        self.set(dlfcn::RTLD_NODELETE, no_delete)
    }

    /// Only succeeds if the library is already loaded (`RTLD_NOLOAD`), in
    /// which case its reference count is incremented.
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    pub fn no_load(&mut self, no_load: bool) -> &mut Self {
        self.set(dlfcn::RTLD_NOLOAD, no_load)
    }

    /// Prefers the library's own symbols over global ones with the same name
    /// (`RTLD_DEEPBIND`, glibc only).
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub fn deep_bind(&mut self, deep_bind: bool) -> &mut Self {
        self.set(dlfcn::RTLD_DEEPBIND, deep_bind)
    }

    /// Replaces all flags with a raw `dlopen` flag set.
    pub fn custom_flags(&mut self, flags: c_int) -> &mut Self {
        self.flags = flags;
        self
    }

    /// Opens the library at `path` with these options.
    ///
    /// # Safety
    ///
    /// Same as [`Library::open`]. With [`lazy`](OpenOptions::lazy), calling a
    /// function whose dependencies fail to resolve aborts the process.
    pub unsafe fn open(&self, path: impl AsRef<OsStr>) -> Result<Library> {
        // SAFETY: forwarded to the caller.
        unsafe { open(path.as_ref(), self.flags) }.map(Library::from_handle)
    }
}

/// Unix-only extensions to [`Library`].
pub trait LibraryExt {
    /// Looks up a specific version of a symbol (`dlvsym`), such as
    /// `("memcpy", "GLIBC_2.2.5")`.
    ///
    /// # Safety
    ///
    /// Same as [`Library::get`].
    #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "freebsd"))]
    unsafe fn get_versioned<T: crate::SymbolType>(
        &self,
        name: impl crate::SymbolName,
        version: impl crate::SymbolName,
    ) -> Result<crate::Symbol<'_, T>>;
}

impl LibraryExt for Library {
    #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "freebsd"))]
    unsafe fn get_versioned<T: crate::SymbolType>(
        &self,
        name: impl crate::SymbolName,
        version: impl crate::SymbolName,
    ) -> Result<crate::Symbol<'_, T>> {
        let name = name.to_symbol_name()?;
        let version = version.to_symbol_name()?;
        take_error();
        // SAFETY: the handle is live and both names are valid C strings.
        let addr =
            unsafe { dlfcn::dlvsym(self.handle().raw.as_ptr(), name.as_ptr(), version.as_ptr()) };
        // SAFETY: the caller guarantees the provider is live through lookup.
        let lookup = unsafe { finish_lookup(self.handle(), addr) };
        crate::library::convert(name, lookup).map(crate::Symbol::new)
    }
}

/// An owned `dlopen` handle.
#[derive(Debug)]
pub(crate) struct Handle {
    raw: NonNull<c_void>,
    // Only dlopen(NULL) can use the global search scope. Keep one reference
    // per provider for that handle, including for borrowed data symbols.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    providers: Option<Box<std::sync::Mutex<Vec<NonNull<c_void>>>>>,
}

// SAFETY: `dlopen` handles are process-global and the dl* functions are
// thread-safe on every supported Unix.
unsafe impl Send for Handle {}
// SAFETY: see above.
unsafe impl Sync for Handle {}

/// Takes the pending `dlerror` message for the current thread, if any.
fn take_error() -> Option<String> {
    // SAFETY: `dlerror` has no preconditions.
    let msg = unsafe { dlfcn::dlerror() };
    if msg.is_null() {
        return None;
    }
    // SAFETY: a non-null `dlerror` result is a valid C string that stays
    // alive until the next dl* call on this thread.
    Some(
        unsafe { CStr::from_ptr(msg) }
            .to_string_lossy()
            .into_owned(),
    )
}

unsafe fn raw_open(path: Option<&CStr>, flags: c_int) -> Option<Handle> {
    let ptr = path.map_or(std::ptr::null(), CStr::as_ptr);
    // SAFETY: `ptr` is null or a valid C string; running the library's
    // initialisers is the caller's responsibility.
    NonNull::new(unsafe { dlfcn::dlopen(ptr, flags) }).map(|raw| Handle {
        raw,
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        providers: path.is_none().then(Box::default),
    })
}

pub(crate) unsafe fn open(path: &OsStr, flags: c_int) -> Result<Handle> {
    super::with_path(path, |cpath| {
        // SAFETY: forwarded to the caller.
        unsafe { raw_open(Some(cpath), flags) }.ok_or_else(|| Error::Open {
            path: path.to_owned(),
            message: take_error().unwrap_or_else(|| "unknown error".into()),
        })
    })
}

pub(crate) fn this() -> Result<Handle> {
    // SAFETY: the main program and its dependencies are already loaded,
    // so no initialiser runs.
    unsafe { raw_open(None, DEFAULT_FLAGS) }.ok_or_else(|| Error::Open {
        path: Default::default(),
        message: take_error().unwrap_or_else(|| "unknown error".into()),
    })
}

/// The caller must keep the global provider loaded throughout lookup.
pub(crate) unsafe fn lookup(handle: &Handle, name: &CStr, _function: bool) -> Lookup {
    // `dlsym` may legitimately return null, so the only reliable failure
    // signal is `dlerror`. Clear any stale message first.
    take_error();
    // SAFETY: the handle is live and `name` is a valid C string.
    let addr = unsafe { dlfcn::dlsym(handle.raw.as_ptr(), name.as_ptr()) };
    // SAFETY: the provider is live through lookup by the caller's contract.
    unsafe { finish_lookup(handle, addr) }
}

unsafe fn finish_lookup(_handle: &Handle, addr: *mut c_void) -> Lookup {
    if addr.is_null()
        && let Some(message) = take_error()
    {
        return Lookup::NotFound(message);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if let Some(providers) = &_handle.providers
        && !addr.is_null()
        // SAFETY: the provider is live through lookup.
        && let Err(err) = unsafe { retain_provider(providers, addr) }
    {
        return Lookup::Failed(err);
    }
    Lookup::Found(addr)
}

// The public prefix of glibc's struct link_map.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[repr(C)]
struct LinkMap {
    l_addr: usize,
    l_name: *const std::ffi::c_char,
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
unsafe fn retain_provider(
    providers: &std::sync::Mutex<Vec<NonNull<c_void>>>,
    addr: *mut c_void,
) -> Result<()> {
    let mut info = std::mem::MaybeUninit::uninit();
    let mut map = std::ptr::null_mut();
    // SAFETY: both outputs are writable. The caller keeps the defining
    // object loaded until we acquire a reference of our own.
    let found =
        unsafe { dlfcn::dladdr1(addr, info.as_mut_ptr(), &mut map, dlfcn::RTLD_DL_LINKMAP) };
    if found == 0 || map.is_null() {
        // No mapped object, e.g. a thread-local variable. The caller
        // remains responsible for these lifetimes (see Library::get).
        return Ok(());
    }
    // SAFETY: RTLD_DL_LINKMAP returned a live link map with a C string name.
    let name = unsafe { (*map.cast::<LinkMap>()).l_name };
    // SAFETY: the provider is still live.
    if unsafe { CStr::from_ptr(name) }.is_empty() {
        return Ok(()); // The main program never unloads.
    }
    // Never take the mutex across a loader call. NOLOAD acquires a
    // reference without loading a different object from disk.
    let flags = dlfcn::RTLD_NOLOAD | dlfcn::RTLD_LAZY;
    // SAFETY: name is still owned by the provider.
    let raw =
        NonNull::new(unsafe { dlfcn::dlopen(name, flags) }).ok_or_else(|| Error::Provider {
            message: take_error().unwrap_or_else(|| "RTLD_NOLOAD failed".into()),
        })?;
    if link_map(raw) != Some(map.cast()) {
        close_raw(raw)?;
        return Err(Error::Provider {
            message: "provider identity changed".into(),
        });
    }
    let mut refs = providers.lock().unwrap_or_else(|err| err.into_inner());
    if refs.contains(&raw) {
        drop(refs);
        return close_raw(raw);
    }
    refs.push(raw);
    Ok(())
}

pub(crate) fn close(handle: Handle) -> Result<()> {
    let result = close_raw(handle.raw);
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if let Some(providers) = handle.providers {
        // Release every reference even if a previous close failed.
        return providers
            .into_inner()
            .unwrap_or_else(|err| err.into_inner())
            .into_iter()
            .fold(result, |result, raw| result.and(close_raw(raw)));
    }
    result
}

fn close_raw(raw: NonNull<c_void>) -> Result<()> {
    // SAFETY: the caller passes one live, owned loader reference.
    if unsafe { dlfcn::dlclose(raw.as_ptr()) } == 0 {
        Ok(())
    } else {
        Err(Error::Close {
            message: take_error().unwrap_or_else(|| "unknown error".into()),
        })
    }
}

/// Foreign function pointers are directly callable here.
pub(crate) fn wrap(addr: NonNull<c_void>) -> Result<*mut c_void> {
    Ok(addr.as_ptr())
}

pub(crate) fn address_info(addr: *const c_void) -> Option<crate::AddressInfo> {
    // SAFETY: `DlInfo` is plain data; all-zero is a valid initial value.
    let mut info: dlfcn::DlInfo = unsafe { std::mem::zeroed() };
    // SAFETY: `dladdr` only reads `addr` as a number and writes `info`.
    if unsafe { dlfcn::dladdr(addr, &mut info) } == 0 || info.dli_fname.is_null() {
        return None;
    }
    // SAFETY: on success, `dli_fname` (checked above) is a valid C string
    // owned by the loader.
    let library = unsafe { CStr::from_ptr(info.dli_fname) };
    let library = std::ffi::OsStr::from_bytes(library.to_bytes()).into();
    // SAFETY: as above, for a non-null `dli_sname`.
    let symbol =
        (!info.dli_sname.is_null()).then(|| unsafe { CStr::from_ptr(info.dli_sname) }.to_owned());
    Some(crate::AddressInfo {
        library,
        library_base: info.dli_fbase,
        symbol,
        symbol_address: info.dli_saddr,
    })
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn link_map(raw: NonNull<c_void>) -> Option<*const LinkMap> {
    let mut map: *const LinkMap = std::ptr::null();
    // SAFETY: the handle is live and `RTLD_DI_LINKMAP` writes a
    // `struct link_map *` into `map`.
    let rc = unsafe { dlfcn::dlinfo(raw.as_ptr(), dlfcn::RTLD_DI_LINKMAP, (&raw mut map).cast()) };
    if rc != 0 || map.is_null() {
        take_error();
        return None;
    }
    Some(map)
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) fn library_path(handle: &Handle) -> Option<std::path::PathBuf> {
    let map = link_map(handle.raw)?;
    // SAFETY: glibc keeps the link map alive while the library is loaded.
    let name = unsafe { (*map).l_name };
    // SAFETY: `l_name` is a valid C string.
    let name = unsafe { CStr::from_ptr(name) };
    if name.is_empty() {
        // The main program has an empty name.
        return std::env::current_exe().ok();
    }
    Some(std::ffi::OsStr::from_bytes(name.to_bytes()).into())
}

// dyld's image list, exported by libSystem.
#[cfg(target_vendor = "apple")]
unsafe extern "C" {
    fn _dyld_image_count() -> u32;
    fn _dyld_get_image_name(image_index: u32) -> *const std::ffi::c_char;
}

#[cfg(target_vendor = "apple")]
// One invariant covers every call in the block below.
#[allow(clippy::multiple_unsafe_ops_per_block)]
pub(crate) fn library_path(handle: &Handle) -> Option<std::path::PathBuf> {
    // There is no `dlinfo`: find the loaded image whose handle matches.
    // SAFETY: the dyld image list functions have no preconditions; each
    // `dlopen(.., RTLD_NOLOAD)` that succeeds is balanced by a `dlclose`.
    unsafe {
        for i in 0.._dyld_image_count() {
            let name = _dyld_get_image_name(i);
            if name.is_null() {
                continue;
            }
            let h = dlfcn::dlopen(name, dlfcn::RTLD_NOLOAD | dlfcn::RTLD_LAZY);
            if h.is_null() {
                continue;
            }
            dlfcn::dlclose(h);
            if h == handle.raw.as_ptr() {
                return Some(std::ffi::OsStr::from_bytes(CStr::from_ptr(name).to_bytes()).into());
            }
        }
        // `dlopen(NULL)` returns a special handle for the main program.
        let main = dlfcn::dlopen(std::ptr::null(), dlfcn::RTLD_NOLOAD | dlfcn::RTLD_LAZY);
        if !main.is_null() {
            dlfcn::dlclose(main);
            if main == handle.raw.as_ptr() {
                return std::env::current_exe().ok();
            }
        }
    }
    None
}

#[cfg(not(any(all(target_os = "linux", target_env = "gnu"), target_vendor = "apple")))]
pub(crate) fn library_path(_handle: &Handle) -> Option<std::path::PathBuf> {
    None
}
