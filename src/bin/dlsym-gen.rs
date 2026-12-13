//! `dlsym-gen`: generate runtime-loaded `dlsym` bindings from C headers.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use dlsym::codegen::{Builder, Target, emit, parse, profile::Profile};

#[path = "dlsym-gen/manifest.rs"]
mod manifest;

const USAGE: &str = "\
usage: dlsym-gen [options] <header.h>... [-- <clang args>...]

Generates Rust bindings that load a C library at run time with dlsym.

Output:
  -o, --output <file>       write the bindings module to <file> (default: stdout)
      --crate <dir>         write a crate to <dir>: Cargo.toml and src/lib.rs
                            (only if missing) and update src/bindings.rs.
                            Refuse incompatible generated dlsym versions
      --abi-report <file>   list differences between targets (- for stderr)
      --crate-name <name>   package name for --crate (default: the directory name)

Bindings:
  -s, --struct <Name>       name of the generated struct (default: from the
                            first header, e.g. zlib.h -> Zlib)
  -l, --lib <file>          library file name tried by the generated
                            `open_default` (repeatable, e.g. -l libz.so.1).
                            Native generation probes the first loadable
                            library and marks missing symbols #[optional]
      --no-probe            do not open the library to probe its symbols
      --probe               probe a trusted host library even with --target
      --optional <glob>     mark matching functions and variables #[optional]
                            (repeatable)
      --profile <name>      add sqlite, zlib or curl defaults (repeatable).
                            Explicit --owned and --wrap entries take precedence
      --owned <TYPE=FREE[,CTOR...]>
                            wrap a handle type in an RAII owner released by
                            FREE, with CTOR_owned constructors returning it
                            (repeatable, e.g. --owned gzFile=gzclose,gzopen)
      --safe <glob>         declare matching functions `safe fn` (callable
                            without `unsafe`); only for functions that are
                            sound with any arguments (repeatable)
      --wrap <GLOB:ANNOTATIONS>
                            generate typed wrappers for matching functions,
                            as `NAME_rs` methods next to the raw ones (and
                            directly in --owned handle methods). Annotations,
                            comma-separated (repeatable):
                              str            const char * parameters -> &CStr
                              str=NAME       only that parameter
                              str? / str?=NAME  the same, as Option<&CStr>
                              slice=PTR/LEN  PTR -> &[T] / &mut [T], LEN its length
                              callback=NAME  synchronous host callback (unsafe,
                                             adds an outer dlsym::Result)
                              out=NAME       return NAME's value instead (an
                                             --owned handle as its wrapper)
                              ret=nonzero    non-zero return -> Err(code)
                              ret=negative   negative return -> Err(code)
                              ret=errno      negative return -> Err(io::Error)
                              ret=static-str const char * return -> Option<&CStr>
                              safe           the wrapper is a safe fn
                            e.g. --wrap 'gzopen:str' --wrap 'gzwrite:slice=buf/len'
      --safe-handle <glob>  make the --owned handle methods of matching
                            functions safe (the raw functions stay unsafe);
                            only for functions that are sound with any live
                            handle and any other arguments (repeatable)

Functions taking an --owned handle first become methods of its wrapper:
demo_handle_get(h) -> h.get(), gzwrite(f, ..) -> f.gzwrite(..).

Options can be read from a file with @<file>: arguments separated by
whitespace or newlines, \"double quotes\" for arguments containing spaces, and
# comments.

Selection (declarations from the headers and the files they #include \"...\"):
      --header-dir <dir>    also bind declarations from headers under <dir>
      --allow <glob>        only bind items whose C name matches (repeatable)
      --block <glob>        never bind items whose C name matches (repeatable)

Clang:
      --target <triple>     repeat to merge Rust targets using #[cfg].
                            Disables host probing by default
      --target-header T=H   replace common headers for triple T (repeatable)
      --target-lib T=NAME   replace -l names for T (repeatable)
      --target-sysroot T=P  use P as the SDK/sysroot for T
      --target-arg T=ARG    append one Clang argument for T (repeatable)
      --cpp                 parse the headers as C++ (automatic for .hpp, .hh,
                            .hxx): namespaced functions and variables, public
                            static members and trivially copyable types are
                            bound through their mangled names. Supports
                            verified template layouts and a subset of Itanium
                            virtual methods. Overloads get a type suffix
      --libclang <path>     libclang to use (default: $LIBCLANG_PATH,
                            llvm-config, then well-known locations)
      --keep-going          generate even if clang reports errors
  -q, --quiet               do not print warnings
  -h, --help                show this help
  -V, --version             show the version
";

#[derive(Default)]
struct Args {
    headers: Vec<PathBuf>,
    targets: Vec<Target>,
    profiles: Vec<Profile>,
    report: Option<PathBuf>,
    output: Option<PathBuf>,
    crate_dir: Option<PathBuf>,
    crate_name: Option<String>,
    struct_name: Option<String>,
    libs: Vec<String>,
    parse: parse::Options,
    optional: Vec<String>,
    safe: Vec<String>,
    safe_handle: Vec<String>,
    wraps: Vec<emit::Wrap>,
    owned: Vec<emit::Owned>,
    probe: Option<bool>,
    quiet: bool,
}

enum Command {
    Run(Box<Args>),
    Help,
    Version,
}

// Reports can be written into a new crate or alongside existing output.
// Compare absolute paths even when the files do not exist yet.
fn output_path(path: &Path) -> PathBuf {
    path.canonicalize()
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_owned())
}

fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Command, String> {
    let mut a = Args::default();
    let mut overrides = Vec::new();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "-o" | "--output" => a.output = Some(value(&arg)?.into()),
            "--crate" => a.crate_dir = Some(value(&arg)?.into()),
            "--crate-name" => a.crate_name = Some(value(&arg)?),
            "-s" | "--struct" => a.struct_name = Some(value(&arg)?),
            "-l" | "--lib" => a.libs.push(value(&arg)?),
            "--optional" => a.optional.push(value(&arg)?),
            "--safe" => a.safe.push(value(&arg)?),
            "--safe-handle" => a.safe_handle.push(value(&arg)?),
            "--wrap" => a.wraps.push(emit::Wrap::parse(&value(&arg)?)?),
            "--owned" => a.owned.push(emit::Owned::parse(&value(&arg)?)?),
            "--no-probe" => a.probe = Some(false),
            "--probe" => a.probe = Some(true),
            "--header-dir" => a.parse.header_dirs.push(value(&arg)?.into()),
            "--allow" => a.parse.allow.push(value(&arg)?),
            "--block" => a.parse.block.push(value(&arg)?),
            "--libclang" => a.parse.libclang = Some(value(&arg)?.into()),
            "--target" => a.targets.push(Target::new(value(&arg)?)),
            "--target-header" | "--target-lib" | "--target-sysroot" | "--target-arg" => {
                overrides.push((arg.clone(), value(&arg)?));
            }
            "--profile" => a.profiles.push(value(&arg)?.parse()?),
            "--abi-report" => a.report = Some(value(&arg)?.into()),
            "--keep-going" => a.parse.keep_going = true,
            "--cpp" => a.parse.cpp = true,
            "-q" | "--quiet" => a.quiet = true,
            "--" => a.parse.clang_args.extend(it.by_ref()),
            s if s.starts_with('-') => return Err(format!("unknown option {s}")),
            s => a.headers.push(s.into()),
        }
    }
    for (option, assignment) in overrides {
        let (name, value) = assignment
            .split_once('=')
            .filter(|(name, value)| !name.is_empty() && !value.is_empty())
            .ok_or_else(|| format!("{option} requires TRIPLE=VALUE"))?;
        let target = a
            .targets
            .iter_mut()
            .find(|t| t.triple == name)
            .ok_or_else(|| format!("{option} references undeclared --target {name}"))?;
        match option.as_str() {
            "--target-header" => target.headers.push(value.into()),
            "--target-lib" => target.library_names.push(value.into()),
            "--target-arg" => target.clang_args.push(value.into()),
            "--target-sysroot" if target.sysroot.is_none() => target.sysroot = Some(value.into()),
            _ => return Err(format!("duplicate {option} for {name}")),
        }
    }
    if a.headers.is_empty()
        && (a.targets.is_empty() || a.targets.iter().any(|t| t.headers.is_empty()))
    {
        return Err("missing header path for one or more targets".into());
    }
    if let Some(report) = &a.report {
        if a.targets.len() < 2 {
            return Err("--abi-report needs at least two --target options".into());
        }
        let path = output_path(report);
        if report != Path::new("-")
            && (a.output.as_ref().is_some_and(|o| output_path(o) == path)
                || a.crate_dir.as_ref().is_some_and(|d| {
                    ["Cargo.toml", "src/lib.rs", "src/bindings.rs"]
                        .iter()
                        .any(|f| output_path(&d.join(f)) == path)
                }))
        {
            return Err("--abi-report cannot replace a bindings output".into());
        }
    }
    if a.output.is_some() && a.crate_dir.is_some() {
        return Err("--output and --crate are mutually exclusive".into());
    }
    a.parse.headers = a.headers.clone();
    // Include target-specific inputs in source comments and name inference.
    for target in &a.targets {
        for header in &target.headers {
            if !a.headers.contains(header) {
                a.headers.push(header.clone());
            }
        }
    }
    Ok(Command::Run(Box::new(a)))
}

/// Replaces each `@file` argument with the arguments read from `file`
/// (recursively, up to a fixed depth).
fn expand_args(args: impl IntoIterator<Item = String>, depth: u32) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for arg in args {
        match arg.strip_prefix('@') {
            Some(path) if !path.is_empty() => {
                if depth >= 8 {
                    return Err(format!("@{path}: argument files nested too deeply"));
                }
                let text = std::fs::read_to_string(path).map_err(|e| format!("@{path}: {e}"))?;
                let words = split_args_file(&text).map_err(|e| format!("@{path}: {e}"))?;
                out.extend(expand_args(words, depth + 1)?);
            }
            _ => out.push(arg),
        }
    }
    Ok(out)
}

/// Splits an argument file: arguments are separated by whitespace,
/// `"double quotes"` group (with `\"` and `\\` escapes), and `#` starts a
/// comment running to the end of the line.
fn split_args_file(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '#' {
            while chars.next().is_some_and(|c| c != '\n') {}
        } else {
            let mut word = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                chars.next();
                if c != '"' {
                    word.push(c);
                    continue;
                }
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') if matches!(chars.peek(), Some('"' | '\\')) => {
                            word.extend(chars.next());
                        }
                        Some(c) => word.push(c),
                        None => return Err("unterminated quote".into()),
                    }
                }
            }
            out.push(word);
        }
    }
    Ok(out)
}

/// `zlib.h` -> `Zlib`, `foo-bar_baz.h` -> `FooBarBaz`.
fn struct_name_for(header: &Path) -> String {
    let stem = header
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("bindings");
    let mut out = String::new();
    for part in stem
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|p| !p.is_empty())
    {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert_str(0, "Lib");
    }
    out
}

fn main() -> ExitCode {
    let args =
        match expand_args(std::env::args().skip(1), 0).and_then(|a| parse_args(a.into_iter())) {
            Ok(Command::Run(a)) => a,
            Ok(Command::Help) => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            Ok(Command::Version) => {
                println!("dlsym-gen {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprint!("dlsym-gen: {e}\n\n{USAGE}");
                return ExitCode::from(2);
            }
        };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dlsym-gen: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &Args) -> Result<(), String> {
    if let Some(dir) = &args.crate_dir {
        manifest::check(dir, args.quiet)?;
    }
    let headers: Vec<String> = args
        .headers
        .iter()
        .map(|h| {
            h.file_name()
                .unwrap_or(h.as_os_str())
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    let mut emit_opts = emit::Options::default();
    emit_opts.struct_name = args
        .struct_name
        .clone()
        .unwrap_or_else(|| struct_name_for(&args.headers[0]));
    emit_opts.library_names = args.libs.clone();
    emit_opts.optional = args.optional.clone();
    emit_opts.safe = args.safe.clone();
    emit_opts.safe_handle = args.safe_handle.clone();
    emit_opts.wraps = args.wraps.clone();
    emit_opts.owned = args.owned.clone();
    emit_opts.comment = vec![format!("Source: {}", headers.join(", "))];
    let mut builder = Builder::from_options(args.parse.clone(), emit_opts);
    for target in &args.targets {
        builder = builder.target(target.clone());
    }
    for &profile in &args.profiles {
        builder = builder.profile(profile);
    }
    if let Some(probe) = args.probe {
        builder = builder.probe(probe);
    }
    let generated = builder.generate().map_err(|e| e.to_string())?;
    if let Some(dir) = &args.crate_dir {
        // The report may live under the new crate, including in src/.
        let src = dir.join("src");
        std::fs::create_dir_all(&src).map_err(|e| format!("{}: {e}", src.display()))?;
    }
    if let Some(path) = &args.report {
        let report = if generated.differences.is_empty() {
            "No declaration differences detected.\n".into()
        } else {
            format!("{}\n", generated.differences.join("\n"))
        };
        if path == Path::new("-") {
            eprint!("{report}");
        } else {
            if generated.headers.contains(&output_path(path)) {
                return Err(format!(
                    "--abi-report cannot replace input header {}",
                    path.display()
                ));
            }
            std::fs::write(path, report).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    let struct_name = generated.struct_name;
    let code = generated.code;
    if !args.quiet {
        for w in generated.warnings {
            eprintln!("warning: {w}");
        }
    }

    if let Some(dir) = &args.crate_dir {
        write_crate(
            dir,
            args.crate_name.as_deref(),
            &struct_name,
            &headers,
            !args.libs.is_empty()
                || (!args.targets.is_empty()
                    && args.targets.iter().all(|t| !t.library_names.is_empty())),
            &code,
        )
    } else if let Some(path) = &args.output {
        std::fs::write(path, code).map_err(|e| format!("{}: {e}", path.display()))
    } else {
        print!("{code}");
        Ok(())
    }
}

fn write_crate(
    dir: &Path,
    name: Option<&str>,
    struct_name: &str,
    headers: &[String],
    has_default: bool,
    code: &str,
) -> Result<(), String> {
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let src = dir.join("src");
    let name = match name {
        Some(n) => n.to_owned(),
        None => std::fs::canonicalize(dir)
            .ok()
            .and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
            .ok_or("cannot derive a crate name; pass --crate-name")?,
    };
    let lib_name = name.replace('-', "_");

    let manifest = dir.join("Cargo.toml");
    if !manifest.exists() {
        let text = format!(
            "[package]\n\
             name = \"{name}\"\n\
             version = \"0.1.0\"\n\
             edition = \"2024\"\n\
             description = \"Bindings to {headers}, loaded at run time\"\n\
             \n\
             [dependencies]\n\
             dlsym = \"{version}\"\n",
            headers = headers.join(", "),
            version = env!("CARGO_PKG_VERSION"),
        );
        std::fs::write(&manifest, text).map_err(|e| io(&manifest, e))?;
    }

    let lib_rs = src.join("lib.rs");
    if !lib_rs.exists() {
        // A header named bindings.h defaults to a struct named Bindings.
        // Re-exporting the trait under that name would hide the struct.
        let (trait_export, trait_name) = if struct_name == "Bindings" {
            ("Bindings as BindingsTrait", "BindingsTrait")
        } else {
            ("Bindings", "Bindings")
        };
        let open = if !has_default {
            format!("{struct_name}::open(\"path/to/library\")")
        } else {
            format!("{struct_name}::open_default()")
        };
        let text = format!(
            "//! Bindings to `{headers}`, loaded at run time with [`dlsym`].\n\
             //!\n\
             //! ```no_run\n\
             //! use {lib_name}::{{{trait_name}, {struct_name}}};\n\
             //!\n\
             //! # fn main() -> dlsym::Result<()> {{\n\
             //! // SAFETY: the trusted library matches these bindings and its\n\
             //! // symbols stay valid until unload.\n\
             //! let lib = unsafe {{ {open} }}?;\n\
             //! # let _ = lib;\n\
             //! # Ok(())\n\
             //! # }}\n\
             //! ```\n\
             \n\
             mod bindings;\n\
             \n\
             pub use bindings::*;\n\
             pub use dlsym::{{self, {trait_export}}};\n",
            headers = headers.join("`, `"),
        );
        std::fs::write(&lib_rs, text).map_err(|e| io(&lib_rs, e))?;
    }

    let bindings = src.join("bindings.rs");
    std::fs::write(&bindings, code).map_err(|e| io(&bindings, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_names() {
        assert_eq!(struct_name_for(Path::new("/usr/include/zlib.h")), "Zlib");
        assert_eq!(struct_name_for(Path::new("foo-bar_baz.h")), "FooBarBaz");
        assert_eq!(struct_name_for(Path::new("3d.h")), "Lib3d");
    }

    #[test]
    fn args() {
        let a = |v: &[&str]| parse_args(v.iter().map(|s| s.to_string()));
        assert!(matches!(a(&["-h"]), Ok(Command::Help)));
        assert!(a(&[]).is_err());
        assert!(a(&["x.h", "-o", "a", "--crate", "b"]).is_err());
        let Ok(Command::Run(r)) = a(&["x.h", "-l", "libx.so.1", "--", "-DFOO", "-I", "inc"]) else {
            panic!()
        };
        assert_eq!(r.libs, ["libx.so.1"]);
        assert_eq!(r.parse.clang_args, ["-DFOO", "-I", "inc"]);
        assert_eq!(r.parse.headers, [PathBuf::from("x.h")]);
        assert_eq!(r.probe, None);
        for (flag, probe) in [("--probe", true), ("--no-probe", false)] {
            let Ok(Command::Run(r)) = a(&["x.h", "--target", "i686-pc-windows-msvc", flag]) else {
                panic!()
            };
            assert_eq!(r.probe, Some(probe));
        }
    }

    #[test]
    fn reject_incomplete_target_options() {
        for args in [
            &["--target", "t", "--target-lib", "other=lib", "x.h"][..],
            &["--target", "t", "--target-lib", "t=", "x.h"],
            &["--target", "t", "--target-arg", "broken", "x.h"],
            &["--target", "a", "--target", "b", "--target-header", "b=b.h"],
            &["--abi-report", "report", "x.h"],
            &[
                "--target",
                "a",
                "--target",
                "b",
                "--abi-report",
                "Cargo.toml",
                "--crate",
                ".",
                "x.h",
            ],
            &[
                "--target",
                "a",
                "--target",
                "b",
                "--abi-report",
                "x",
                "-o",
                "x",
                "x.h",
            ],
            &["--profile", "typo", "x.h"],
        ] {
            assert!(
                parse_args(args.iter().copied().map(String::from)).is_err(),
                "{args:?}"
            );
        }
    }

    #[test]
    fn args_files() {
        let words = split_args_file(
            "# zlib\n--owned gzFile=gzclose,gzopen  # handles\n\
             -l \"my lib.so\" a\"b c\"d \"q\\\"\\\\\"\n",
        )
        .unwrap();
        assert_eq!(
            words,
            [
                "--owned",
                "gzFile=gzclose,gzopen",
                "-l",
                "my lib.so",
                "ab cd",
                "q\"\\"
            ]
        );
        assert!(split_args_file("\"open").is_err());
        assert_eq!(expand_args(["@".to_string()], 0).unwrap(), ["@"]);
        assert!(expand_args(["@/nonexistent/args".to_string()], 0).is_err());
    }
}
