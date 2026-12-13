# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.1](https://github.com/KarpelesLab/dlsym/compare/v0.2.0...v0.2.1) - 2026-12-13

### Added

- *(cli)* accept target-specific inputs, ABI reports and built-in profiles
- *(codegen)* add reusable SQLite, zlib and libcurl annotation profiles
- *(codegen)* merge distinct targets into shared declarations and report ABI differences
- *(codegen)* dispatch virtual C++ methods through supported Itanium vtables
- *(codegen)* distinguish vtable dispatch from exported functions in the IR
- *(codegen)* instantiate and verify trivially copyable C++ templates by value
- *(codegen)* guard synchronous callback trampolines on fullrust

### Fixed

- *(cli)* support reports inside new crates and avoid shadowing the Bindings struct
- *(codegen)* apply profile defaults only to selected functions and test CLI parity
- *(codegen)* report target C long widths and char signedness using Clang data
- *(cli)* check generated crate dependencies before replacing bindings

### Other

- *(fullrust)* run virtual C++ calls and template round trips in generated fixtures
- explain multi-target generation, upgrades, profiles, callbacks and C++ limits
- *(codegen)* exercise generated callbacks and fullrust host thread locals
- *(cli)* preserve custom crate settings and reject incompatible regeneration
- *(codegen)* separate declarations, symbol blocks and loader defaults for target merging

## [0.2.0](https://github.com/KarpelesLab/dlsym/compare/v0.1.1...v0.2.0) - 2026-12-13

### Added

- *(codegen)* generate guarded fullrust bindings using the Linux C ABI
- *(codegen)* report the pointer width used by libclang
- support explicit Win64 and System V x86-64 function types
- add a guard for releasing object storage during destructor unwinding
- *(codegen)* report transitive header paths for build scripts

### Fixed

- preserve the order of existing loader error variants
- *(codegen)* use asm labels declared on later C prototypes for all declarations
- *(loader)* retain providers for global lookups on glibc Linux
- *(codegen)* guard actual Clang pointer width and ARM and Apple target ABIs
- *(codegen)* translate Apple simulator and Windows gnullvm triples for Clang
- [**breaking**] require ABI compatibility when loading bindings or extracting typed pointers
- *(fullrust)* wrap the libclang visitor and check static linkage in CI
- *(codegen)* preserve explicit integer casts in macro wrappers
- *(codegen)* deduplicate constructors and test both shared length orders
- *(codegen)* guard explicit targets, limit host probes and expose header dependencies
- *(fullrust)* distinguish null functions and wrapping failures from missing symbols
- *(codegen)* resolve active macros after redefinitions and undef
- *(codegen)* require cleanup for owned handles and expose explicit close
- *(codegen)* preserve calling conventions and C aliases, select C++ members independently
- *(codegen)* validate wrapper conversions and keep raw handle calls unsafe
- *(codegen)* emit alias-aware bitfield accessors up to 128 bits and exercise packed calls
- *(codegen)* validate by-value layouts after resolving record dependencies
- *(codegen)* check shared slice lengths and preserve typed wrapper values
- *(codegen)* preserve packed field types and report unusable layouts and skipped items
- exclude cfg-disabled declarations from symbol index searches
- support unaligned bitfields up to 128 bits
- *(codegen)* make the default builder generate an includable Bindings module

### Other

- cover loader lifetimes, fullrust, target selection and owned handle migration
- cover the Windows process ID alias in the bindings example
- keep safe fixture calls valid for concurrent and boundary inputs
- clarify pointer and lifetime guarantees and test default rustdoc in CI
- *(codegen)* verify default builders, target checks and explicit probe overrides
- replace the libc crate with oscall path conversion and native loader declarations
- *(codegen)* keep nested fixture builds offline and reuse dependency versions
- *(codegen)* isolate C and C++ owner emission

### Changed

- **`Bindings::load` now requires `unsafe`.** Check the selected
  library's ABI, safe item contracts and provider lifetimes. Typed pointer
  reconstruction through `SymbolType::from_address` also requires `unsafe`.
- Removed the `libc` crate. Use `oscall` for path conversion on supported
  targets and declare the Unix loader ABI directly.
- Explicit generator targets disable host probing by default. Use `--probe`
  or `.probe(true)` to opt in.

### Added

- Fullrust target generation, compile-time target checks, transitive header
  tracking, 128-bit bitfields and x86-64 Win64 and System V calling conventions.
- Generated owned handles expose `close(self)` to report cleanup status.
  It consumes the owner even when cleanup fails.

### Fixed

- Retain global symbol providers on glibc Linux and distinguish missing,
  null and trampoline creation errors on fullrust.
- Resolve mutually exclusive declarations correctly and use the same
  defaults for both generator constructors.
- Validate by-value layouts, cleanup functions, wrapper parameters and
  shared lengths. Preserve C aliases, integer casts and active macro definitions.

## [0.1.1](https://github.com/KarpelesLab/dlsym/compare/v0.1.0...v0.1.1) - 2026-11-28

### Added

- Library::wrap for function pointers returned at run time

### Fixed

- add Error::Wrap after the existing variants

### Other

- use slice::swap in the compile-time sort (clippy manual_swap)
- drop note about older dldota
- require dldota 0.1.2
- fullrust host threads each get a foreign thread

## [0.1.0](https://github.com/KarpelesLab/dlsym/compare/v0.0.4...v0.1.0) - 2026-11-05

First 0.1 release. No changes since 0.0.4.

## [0.0.4](https://github.com/KarpelesLab/dlsym/compare/v0.0.3...v0.0.4) - 2026-11-05

### Added

- fullrust support through dldota

### Other

- mark option, output and IR types #[non_exhaustive]

## [0.0.3](https://github.com/KarpelesLab/dlsym/compare/v0.0.2...v0.0.3) - 2026-10-27

### Added

- per-item #[cfg] in library!
- *(codegen)* RAII wrappers for owned handles
- *(codegen)* --target for cross-generation
- *(codegen)* bind function-like macros that wrap a call
- Library::path, AddressInfo and Symbol::info

### Fixed

- fix clippy on Windows: one unsafe operation per block in errno_error
- build on macOS with current libc; FreeBSD test fixes

### Other

- reflow
- nullable strings (str?) and owned out-parameters
- rustfmt
- typed wrappers (--wrap): &CStr, slices, out-parameters, Result
- export the C++ fixture's Name class on Windows
- use MSVC's base-object destructor symbol (??1)
- C++ member functions, constructors, destructors and RAII objects
- spell C++ operator functions as identifiers (operator<< -> operator_shl)
- C++ headers through clang's mangled names
- methods on owned handles, --safe-handle, @file argument files
- big-endian bitfields verified on s390x
- weekly big-endian (s390x) test run
- lazy resolution is not planned
- faster library! expansion for large APIs
- test on musl (Alpine, dynamically linked)

## [0.0.2](https://github.com/KarpelesLab/dlsym/compare/v0.0.1...v0.0.2) - 2026-10-22

### Added

- *(codegen)* probe the library for missing symbols; follow in-library includes
- *(codegen)* libclang front end, full emitter and crate generation
- [**breaking**] loader extensions and extern-block syntax for library!

### Fixed

- *(codegen)* never unload libclang; add Builder and --safe

### Other

- add symbols and bindings examples
