# dlsym

[![CI](https://github.com/KarpelesLab/dlsym/actions/workflows/ci.yml/badge.svg)](https://github.com/KarpelesLab/dlsym/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/dlsym.svg)](https://crates.io/crates/dlsym)
[![docs.rs](https://img.shields.io/docsrs/dlsym)](https://docs.rs/dlsym)
[![MSRV](https://img.shields.io/badge/MSRV-1.95-orange.svg)](Cargo.toml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Load shared libraries at run time and keep each symbol tied to its library
handle. **`dlsym-gen`** turns C headers into a Rust module or crate. Building
the generated bindings requires neither LLVM nor a link-time dependency on
the library being loaded.

The crate has no Cargo dependency on `libc`. On Unix it declares the native
loader functions directly. `dlopen` and `dlsym` are userspace functions.
On supported Linux architectures, macOS and fullrust, `oscall` prepares
paths for the loader. Other Unix targets use `CString`. Windows uses
`windows-sys`. See [fullrust](#static-libc-free-binaries-fullrust) for
static hosts.

## Loading symbols

```rust
use dlsym::Library;

// SAFETY: libm's initialisers are trusted.
let libm = unsafe { Library::open("libm.so.6")? };
// SAFETY: `cos` has this signature.
let cos = unsafe { libm.get::<unsafe extern "C" fn(f64) -> f64>(c"cos")? };
// drop(libm); // Rejected here because the next line still uses cos.
// SAFETY: 0.0 is a valid argument for cos.
assert_eq!(unsafe { cos.call((0.0,)) }, 1.0);
drop(libm); // OK after the last use of cos.
```

- `Symbol<'lib, T>` borrows its `Library`, so the borrow checker rejects
  unloading while a symbol is in use.
- Call functions with `call((args,))` and variadic functions with
  `with(|f| f(..))`. Extracting a typed function pointer requires `unsafe`.
  `as_ptr()` exposes the untyped address for inspection. It carries no
  lifetime and does not keep anything loaded.
- `ArcSymbol<T>` (from `Library::get_arc`) keeps the library alive through an
  `Arc`, and `Library::leak` gives `'static` symbols, both without
  `transmute`.
- Only `unsafe extern` function pointers and raw data pointers can be
  requested: `get::<u64>` and safe `extern "C" fn` types don't compile.
- Looking up a missing symbol returns `SymbolNotFound`. A symbol with a null
  address returns `NullSymbol` for functions and a null pointer for data.
- `Library::path()` and `AddressInfo::of(ptr)` / `Symbol::info()` (which
  library, and which symbol, an address belongs to).
- `Library::open_first([...])`, `Library::this()`, `library_filename("z")`,
  plus `os::unix::OpenOptions` (`RTLD_LAZY`/`GLOBAL`/`NODELETE`/`NOLOAD`/
  `DEEPBIND`, `dlvsym`) and `os::windows::OpenOptions`
  (`LOAD_LIBRARY_SEARCH_*`, already-loaded modules; loader error dialogs are
  suppressed).

For symbols in unloadable libraries, open the provider directly when possible.
`Library::this()` can search several libraries on Unix and fullrust. Keep the
provider loaded through lookup. On glibc Linux, the lookup handle then
retains the shared object containing each resolved address until the handle
closes. On other platforms, or for addresses outside a loaded image, keep
the provider alive for every use, including through an `ArcSymbol` or leaked
handle. Use thread-local data only on the thread that resolved it.

## Binding a whole API

`library!` declares a struct that owns the library and every symbol, using
the same syntax as a Rust 2024 `unsafe extern` block:

```rust
use std::ffi::{c_char, c_int};
use dlsym::Bindings;

dlsym::library! {
    pub struct LibC {
        unsafe extern "C" {
            pub safe fn getpid() -> c_int;                   // callable without `unsafe`
            pub fn strlen(s: *const c_char) -> usize;        // an `unsafe` method
            pub fn printf(fmt: *const c_char, ...) -> c_int; // variadic
            #[optional]                                      // may be missing
            pub fn strlcpy(d: *mut c_char, s: *const c_char, n: usize) -> usize;
            #[link_name = "strlen"]                          // renamed
            pub fn len(s: *const c_char) -> usize;
            pub static mut environ: *const *const c_char;    // data
        }
    }
}

// SAFETY: this glibc version matches these bindings and is safe to load.
let libc = unsafe { LibC::open("libc.so.6")? };
assert_eq!(libc.getpid() as u32, std::process::id());
assert_eq!(unsafe { libc.strlen(c"abc".as_ptr()) }, 3);
unsafe { libc.printf().with(|f| f(c"%d\n".as_ptr(), 42)) };
```

Every non-`#[optional]` symbol is resolved when the struct is created, so a
call is a constant-index load plus the call itself. Mutually exclusive
`#[cfg]` declarations may use the same Rust name.

Loading an existing handle **now requires an unsafe call** such as
`unsafe { LibC::load(lib) }`. For `load`, `open`, `open_first` and generated
`open_default`, verify each candidate's ABI, version and contracts. A name
match alone cannot establish these. Every `safe` item must support all inputs
and concurrent uses its Rust API permits. Bind only stable, non-thread-local
data as statics.

## Generating bindings from C headers

Install the generator with `cargo install dlsym --features codegen`, or
download a prebuilt `dlsym-gen` (Linux, macOS universal and Windows, for
x86_64 and aarch64) from the
[releases page](https://github.com/KarpelesLab/dlsym/releases). It needs a
libclang at run time: one from LLVM, Xcode, or your distribution's
`libclang` package. It is found through `--libclang`, `$LIBCLANG_PATH`,
`llvm-config`, or the usual install locations.

```sh
# A crate (Cargo.toml and lib.rs are only written if missing):
dlsym-gen /usr/include/zlib.h --crate zlib-dl -l libz.so.1 -l libz.1.dylib -l zlib1.dll

# Or a single module:
dlsym-gen /usr/include/foo/foo.h -o src/foo.rs --struct Foo -- -I/usr/include/foo
```

When updating a generated crate, `--crate` preserves the existing
`Cargo.toml` and `src/lib.rs`. If a plain `dlsym` dependency is on an
incompatible release line (for example, `0.1.1` with a `0.2` generator),
generation stops before replacing the bindings. Update the dependency or
use a matching generator. Workspace, path and complex version requirements
produce a warning when the generator cannot verify them.

```rust
use zlib_dl::*;

let z = unsafe { Zlib::open_default() }?;       // tries each -l name in turn
let mut strm = z_stream::default();             // zeroed, like C's `= {0}`
let rc = unsafe { z.deflateInit(&mut strm, Z_BEST_COMPRESSION) }; // the C macro
assert_eq!(rc, Z_OK);                           // #defines become constants
assert_eq!(unsafe { z.deflateEnd(&mut strm) }, Z_OK);
```

What it handles:

- Functions (variadic, calling conventions), global variables, structs and
  unions (packed, aligned, `#pragma pack`, bitfields with typed accessors,
  C11 anonymous members, flexible array members), enums (as newtypes, so an
  unexpected value from C is never undefined behaviour), typedefs and
  function pointers.
- Object-like `#define`s, evaluated by clang: integers, floats, strings and
  constant expressions. Function-like macros that wrap a single call (zlib's
  `deflateInit(strm, level)`) become methods too.
- Owned handles: `--owned gzFile=gzclose,gzopen` generates a `GzFile<'lib>`
  that calls `gzclose` when dropped, and a `gzopen_owned` constructor. The
  handle borrows the bindings. If cleanup is optional or missing, generation
  skips the owner and reports a warning. Functions taking the handle first
  become methods (`f.gzwrite(..)` or `h.get()` for `demo_handle_get(h)`), and
  `--safe-handle gzeof` makes a method safe while the raw function, which
  would accept any pointer, stays `unsafe`.
- Generated records have compile-time layout assertions for size, alignment
  and field offsets. Unsupported by-value layouts and calling conventions
  produce warnings. Pointers to opaque records can still be used.
- It binds what the given headers declare, plus the headers they include
  with `#include "..."` (`--header-dir` adds more). Types from elsewhere are
  pulled in as needed: in full when used by value, opaque when only used
  behind pointers.
- Headers often declare functions that only some builds of a library export
  (SQLite's Windows-only functions, optional features). By default a native
  run with `-l` opens the installed library and marks missing exports
  `#[optional]`. Calling a missing optional function returns `None`.
- `--allow`/`--block` filter by name, `--optional` marks more symbols that
  may be missing, and `--safe` declares functions callable without
  `unsafe`. Unsupported items (e.g. `long double`) are skipped with a
  warning.
- Tested on zlib, sqlite3, curl, libpng, xz, bzip2, zstd, expat, libarchive,
  libmagic, ogg, opus, libsodium, libuv, libyaml, lz4, pcre2, SDL2, Xlib,
  OpenGL, EGL, Vulkan, OpenSSL, libxml2, GLib, D-Bus, cairo, FreeType, ALSA,
  PulseAudio, ncurses, readline, libpcap, libusb, libudev, libevent,
  libjpeg, libtiff, libwebp, fontconfig, gdbm and libuuid: every generated
  module compiles.

### Cross-compilation and build scripts

Pass `--target` or `Builder::target` and supply the target's headers and
sysroot. Generated code checks recognized properties such as architecture,
pointer width, byte order, OS and ABI, even for function-only headers.
These checks cannot verify a particular library version or every ABI detail.

An explicit target disables host probing by default. `--no-probe` or
`.probe(false)` also disables it for native runs. Use `--probe` or
`.probe(true)` only if the host library is trusted and its exports match
the target. In a build script, watch each path in `Generated::headers`
and forward `Generated::warnings` to Cargo. See the
[`Builder` example](src/codegen/mod.rs).

Repeat `--target` to generate one crate for several platforms. For a
self-contained header, the following command shares the Linux library name
between GNU and fullrust and overrides it on macOS and Windows.

```sh
dlsym-gen api.h --crate api-dl -l libapi.so \
    --target x86_64-unknown-linux-gnu --target x86_64-unknown-linux-fullrust \
    --target aarch64-apple-darwin --target x86_64-pc-windows-msvc \
    --target-lib aarch64-apple-darwin=libapi.dylib \
    --target-lib x86_64-pc-windows-msvc=api.dll \
    --abi-report abi.txt
```

For each declared triple, `--target-header TRIPLE=PATH` and
`--target-lib TRIPLE=NAME` replace the common lists. Repeat either option
to supply multiple entries. Set the SDK with `--target-sysroot TRIPLE=PATH`
and append Clang flags with `--target-arg TRIPLE=-DFEATURE=1`.
Build scripts can pass a [`Target`](src/codegen/targets.rs) to
`Builder::target` for each set of overrides.

The generator shares identical declarations and uses `#[cfg]` for
differences. It rejects target combinations it cannot distinguish.
`--abi-report FILE` lists differences in declarations, availability and
record layouts. Use `--abi-report -` for stderr or `Generated::differences`
in a build script. The report compares the parsed headers. Verify the ABI
of the library you load separately.

### Typed wrappers

Start with a [built-in profile](src/codegen/profile.rs) for SQLite database
handles, zlib gzip streams or libcurl easy handles.

```sh
dlsym-gen sqlite3.h -l libsqlite3.so.0 --profile sqlite --crate sqlite-dl
dlsym-gen zlib.h -l libz.so.1 --profile zlib --crate zlib-dl
dlsym-gen curl/curl.h -l libcurl.so.4 --profile curl --crate curl-dl
```

Profiles can be combined with repeated `--profile` or `Builder::profile`
calls. Explicit `--owned` and `--wrap` annotations replace the defaults for
the matching handle or function, regardless of option order. Profiles
leave calls unsafe. Follow the library's initialization, threading and
cleanup rules, including libcurl global initialization.

Typed wrappers turn C strings, `(pointer, length)` pairs, out-parameters
and error codes into Rust types. Each annotated function keeps its raw
method and gets a `_rs` one next to it (handle methods use the annotations
directly):

```sh
dlsym-gen sqlite3.h -l libsqlite3.so.0 --owned sqlite3=sqlite3_close \
    --wrap 'sqlite3_open:str,out=ppDb,ret=nonzero,safe' \
    --wrap 'sqlite3_exec:str=sql,ret=nonzero' \
    --wrap 'sqlite3_libversion:ret=static-str,safe'
dlsym-gen zlib.h -l libz.so.1 --owned gzFile=gzclose,gzopen \
    --wrap gzopen:str --wrap 'gzwrite:slice=buf/len' --safe-handle gzwrite
```

```rust
use std::ptr::null_mut;

// SAFETY: the installed libraries match the headers used for generation.
let s = unsafe { Sqlite3::open_default() }.unwrap();
let z = unsafe { Zlib::open_default() }.unwrap();
let mut db = s.sqlite3_open_rs(c":memory:")?;          // Result<Sqlite3Owned, c_int>
unsafe { db.exec(c"create table t(x)", None, null_mut(), null_mut()) }?;
let version = s.sqlite3_libversion_rs().unwrap();
assert!(!version.is_empty());
assert_eq!(db.close(), SQLITE_OK);

let mut f = unsafe { z.gzopen_owned(c"out.gz", c"wb") }.unwrap();
assert_eq!(f.gzwrite(b"hello"), 5);
assert_eq!(f.close(), Z_OK);
```

For nonempty input, `gzwrite` returns zero on error. Check the byte count
and consult `gzerror` before closing if a write is incomplete.
`--safe-handle gzwrite` applies only to the method on a live handle.
The library-level `gzwrite_rs` accepts a raw handle and remains unsafe.

`Drop` attempts cleanup once and discards the status. `close(self)` returns
the cleanup result and consumes the owner even on failure. For APIs that
require a retry, use `into_raw()` and manage release yourself. A failed
`sqlite3_open_rs` attempts to close any handle returned on the error path.

Slices sharing a length must have equal lengths. A mismatch or a length
outside the C parameter's range panics before the call. Invalid parameter
annotations produce warnings and skip the affected wrapper.

`str?` makes strings nullable (`Option<&CStr>`). `out=` of an `--owned`
handle type returns the handle's RAII wrapper. `safe` makes the wrapper
callable without `unsafe`: it is the author's assertion that the function
is sound for any values of the remaining parameters. `ret=errno` reads
`errno` right after the call.

Long option lists can live in a file, passed as `@zlib.args` (whitespace-
separated arguments, `"quotes"`, `#` comments).

### Synchronous callbacks

Use `callback=NAME` for a host function pointer that the library calls
only during the wrapped call. For example, the
[callback fixture](tests/fixtures/callbacks/callbacks.h) takes two callbacks.

```sh
dlsym-gen tests/fixtures/callbacks/callbacks.h \
    --wrap 'apply:callback=first,callback=second' -o callbacks.rs
```

On fullrust, `apply_rs` keeps a trampoline guard alive for each non-null
callback until the call returns. Other targets pass the pointers through.
The wrapper returns an outer `dlsym::Result` for trampoline setup errors
and always requires `unsafe`, even with `safe` or `--safe-handle`. Ensure
callbacks cannot unwind across the ABI or run after the call returns.
For callbacks retained by the library, use the raw method and keep the
[fullrust guard](#static-libc-free-binaries-fullrust) alive until
unregistration and completion of all pending calls.

### C++ headers

C++ headers (`--cpp`, automatic for `.hpp`/`.hh`/`.hxx`) work for the parts
with a C-like ABI: functions and variables in namespaces and public static
members are bound through the mangled names clang computes for the target
(`geo::add(int, int)` becomes `geo_add_int_int` when overloaded), references
become pointers, and functions not declared `noexcept` use
`extern "C-unwind"`. Non-virtual member functions take `this` first, and a
class with public constructors and a destructor gets an RAII wrapper: Rust
allocates the object, constructs it in place, never moves it, and destroys
and frees it on drop, with the methods on the wrapper:

```rust
let mut h = unsafe { HunspellObject::new(&lib, aff.as_ptr(), dic.as_ptr(), null()) };
let ok = unsafe { h.spell_const_char_ptr_int_ptr_char_ptr_ptr(word.as_ptr(), null_mut(), null_mut()) };
// `~Hunspell()` runs and the memory is freed here.
```

Clang verifies concrete class template specializations before passing
them by value. They need standard layout, trivial copying and destruction,
nonempty fields and no bases. Non-POD specializations also require a
supported Itanium ABI target. Unverified types can still be used through
pointers and references.

Public virtual methods declared on a class without bases use the primary
vtable on 64-bit x86-64 and AArch64 Linux, FreeBSD and macOS targets with
the Itanium C++ ABI. This includes fullrust. A derived object can supply
a valid base pointer. Raw methods require `unsafe` and return
`dlsym::Result` because wrapping a function pointer can fail. Typed
conversions and optional symbol lookup do not apply to virtual calls.
Inherited or relative vtables, MSVC virtual dispatch, variadic methods
and more than eleven explicit arguments are unsupported. See the
[C++ tests](tests/fixtures/cpp) for working examples.

## Static, libc-free binaries (fullrust)

On [fullrust](https://github.com/KarpelesLab/fullrust)
(`x86_64-unknown-linux-fullrust`), the Rust executable is static. It has
no linked libc, ELF interpreter or shared-library dependency. Its Cargo
dependencies here are `oscall` and [`dldota`](https://crates.io/crates/dldota).
On first use, `dldota` starts the system loader. Loading shared libraries
still requires a compatible loader and their runtime dependencies, which
can include glibc or musl.

Function symbols resolve to trampolines that switch the thread pointer
around each call. Wrap host callbacks with
`dlsym::os::fullrust::context()?.callback(..)` and keep the returned guard
alive while foreign code can call back. Use `Library::wrap` on function
pointers returned at run time, such as those from `vkGetInstanceProcAddr`.
`AddressInfo` and `Library::path` are unavailable. See the
[fullrust module](src/os/fullrust.rs).

`dlsym-gen --target x86_64-unknown-linux-fullrust` parses the x86-64 Linux
C ABI and emits a fullrust target guard. Supply the headers and sysroot of
the runtime that provides the foreign library.

## Testing

Run `cargo test --all-features` with libclang and C and C++ compilers
installed. Set `DLSYM_REQUIRE_E2E=1` to require the generator fixtures.
With dependencies cached, `cargo test --offline --all-features` keeps
the nested fixture builds offline too.

On an x86-64 GNU/Linux host with the fullrust toolchain active, run the
generator on the host and build the callback and C++ fixtures for fullrust
with the following command.

```sh
DLSYM_REQUIRE_E2E=1 CARGO_BUILD_TARGET=x86_64-unknown-linux-fullrust \
    cargo test --target x86_64-unknown-linux-gnu --all-features \
    --test codegen -- callbacks cpp_library
```

## Compared to libloading

|                                      | libloading | dlsym |
|--------------------------------------|:----------:|:-----:|
| Symbols borrow their library         | ✓          | ✓     |
| Extract typed function pointer       | via `*sym` | only `unsafe` |
| `'static` symbols without transmute  |            | `ArcSymbol`, `leak` |
| Symbol type checked to be a pointer  |            | ✓     |
| Whole-API structs (`library!`)       |            | ✓     |
| Header → bindings generator          |            | ✓     |

See [ROADMAP.md](ROADMAP.md) for what's next.

## License

MIT
