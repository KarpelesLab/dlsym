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

#[test]
fn opaque_records_are_pointer_only_after_type_resolution() {
    use dlsym::codegen::ir::Item;
    let opts = header(
        "opaque.h",
        r#"
        typedef struct Price Price;
        typedef Price Cost;
        struct Price { long double amount; int currency; };
        struct Item { Cost amount[2]; };
        struct List { struct Item item; };
        struct Incomplete;
        union Bits { unsigned a:4; unsigned b:7; };
        typedef void (*Report)(Cost c);
        typedef Report Callback;
        typedef void (*Record)(const Cost *c);
        Price get_price(void);
        void charge(Cost value);
        extern const struct Item item;
        void nested(struct List list);
        void incomplete(struct Incomplete x);
        void unsupported_layout(union Bits x);
        void callback(Callback cb);
        void callback_ref(Callback *cb);
        void inline_callback(void (*fn)(Cost c));
        void pointer(Cost *value);
        void valid_callback(Record record);
        void linked(struct List *list);
    "#,
    );
    let Some(parsed) = parse_header(&opts) else {
        return;
    };
    let functions: Vec<_> = parsed
        .header
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Function(f) => Some(f.name.as_str()),
            Item::Typedef(t) if matches!(t.name.as_str(), "Report" | "Callback") => {
                panic!("unexpected typedef {t:?}")
            }
            Item::Var(v) => panic!("unexpected global {v:?}"),
            Item::Record(r) => {
                assert!(r.body.is_none(), "{r:?}");
                None
            }
            _ => None,
        })
        .collect();
    assert_eq!(functions, ["pointer", "valid_callback", "linked"]);
    for bad in [
        "get_price",
        "nested",
        "callback",
        "inline_callback",
        "unsupported_layout",
    ] {
        assert!(
            parsed
                .warnings
                .iter()
                .any(|w| w.contains(&format!("`{bad}`"))),
            "{:?}",
            parsed.warnings
        );
    }
}

#[test]
fn plain_char_bitfields_respect_target_signedness() {
    use dlsym::codegen::ir::{Item, Type};
    let mut opts = header(
        "signedness.h",
        "typedef char Byte; struct Bits { char a:3; Byte b:3; };",
    );
    for (flag, expected) in [
        ("-fsigned-char", Type::SChar),
        ("-funsigned-char", Type::UChar),
    ] {
        opts.clang_args = vec![flag.into()];
        let Some(parsed) = parse_header(&opts) else {
            return;
        };
        let fields = parsed
            .header
            .items
            .iter()
            .find_map(|item| match item {
                Item::Record(r) if r.name == "Bits" => Some(&r.body.as_ref().unwrap().fields),
                _ => None,
            })
            .unwrap();
        assert_eq!(fields[0].ty, expected);
        assert_eq!(fields[1].ty, expected);
    }
}
