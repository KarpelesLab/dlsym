//! Regression coverage for libclang conversion and declaration selection.

#![cfg(feature = "codegen")]

use std::path::Path;

use dlsym::codegen::parse::{self, Options, Parsed};

/// Each test uses a separate header, so tests can share a scratch directory.
fn header(name: &str, source: &str) -> Options {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, source).unwrap();
    let mut opts = Options::default();
    opts.headers.push(path);
    opts
}

fn parse_header(opts: &Options) -> Option<Parsed> {
    match parse::parse(opts) {
        Err(parse::Error::LibClang(e))
            if !std::env::var("DLSYM_REQUIRE_E2E").is_ok_and(|v| !v.is_empty() && v != "0") =>
        {
            eprintln!("skipping parser test: {e}");
            None
        }
        result => Some(result.unwrap()),
    }
}

#[test]
fn transitive_headers_include_unselected_files_once() {
    let mut opts = header("inputs.h", "#include <other.h>\n#include <other.h>\n");
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let external = root.join("external");
    std::fs::create_dir_all(&external).unwrap();
    let dep = external.join("other.h");
    let sub = external.join("more.h");
    std::fs::write(&dep, "#include \"more.h\"\n").unwrap();
    std::fs::write(&sub, "int ignored(void);\n").unwrap();
    opts.allow.push("included_only".into());
    opts.clang_args.push(format!("-I{}", external.display()));
    let Some(parsed) = parse_header(&opts) else {
        return;
    };
    // Clang may also include target-specific preamble files.
    assert!(parsed.headers.windows(2).all(|w| w[0] < w[1]));
    for p in [dep, sub, opts.headers[0].clone()] {
        assert!(parsed.headers.contains(&p.canonicalize().unwrap()));
    }
    assert!(parsed.header.items.is_empty());
}
