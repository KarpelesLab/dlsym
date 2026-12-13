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

#[test]
fn clang_arguments_can_override_the_requested_pointer_width() {
    let mut opts = header("pointer-width.h", "void take(void *ptr);");
    opts.target = Some("x86_64-unknown-linux-gnu".into());
    opts.clang_args = vec!["-nostdinc".into(), "-m32".into()];
    let Some(parsed) = parse_header(&opts) else {
        return;
    };
    assert_eq!(parsed.pointer_width, Some(32));
}

#[test]
fn calling_conventions_are_explicit_for_functions_and_callbacks() {
    use dlsym::codegen::ir::{Abi, Item, Type};
    let mut opts = header(
        "calling.h",
        r#"
      int normal(int a);
      int alternate(int a) __attribute__((ms_abi));
      typedef int (*Alternate)(int a) __attribute__((ms_abi));
      int unsupported_vector(int a) __attribute__((vectorcall));
      typedef int (*Vector)(int a) __attribute__((vectorcall));
      int pass_vector(Vector f);
      int variadic(int n, ...) __attribute__((ms_abi));
    "#,
    );
    opts.target = Some("x86_64-unknown-linux-gnu".into());
    opts.clang_args.push("-nostdinc".into());
    let Some(parsed) = parse_header(&opts) else {
        return;
    };
    assert!(parsed.explicit_target);
    assert_eq!(parsed.pointer_width, Some(64));
    let mut normal = false;
    let mut alternate = false;
    let mut callback = false;
    for item in parsed.header.items {
        match item {
            Item::Function(f) if f.name == "normal" => normal = f.abi == Abi::C,
            Item::Function(f) if f.name == "alternate" => alternate = f.abi == Abi::Win64,
            Item::Typedef(t) if t.name == "Alternate" => {
                callback = matches!(
                    t.ty,
                    Type::FnPtr {
                        abi: Abi::Win64,
                        ..
                    }
                )
            }
            Item::Function(_) | Item::Typedef(_) => panic!("unexpected item {item:?}"),
            _ => {}
        }
    }
    assert!(normal && alternate && callback);
    for name in ["unsupported_vector", "Vector", "pass_vector", "variadic"] {
        assert!(
            parsed
                .warnings
                .iter()
                .any(|w| w.contains(name) && w.contains("calling convention")),
            "{:?}",
            parsed.warnings
        );
    }
}

#[test]
fn explicit_asm_labels_are_c_link_names() {
    use dlsym::codegen::ir::{Abi, Item};
    let opts = header(
        "alias.h",
        r#"
        extern int remapped(int n);
        extern int remapped(int n) __asm__("remapped64");
        extern int counter;
        extern int counter __asm__("real_counter");
    "#,
    );
    let Some(parsed) = parse_header(&opts) else {
        return;
    };
    assert_eq!(parsed.header.items.len(), 2, "{:?}", parsed.header.items);
    assert!(
        parsed
            .header
            .items
            .iter()
            .any(|i| matches!(i, Item::Function(f)
        if f.name=="remapped" && f.symbol()=="remapped64" && f.abi==Abi::C))
    );
    assert!(parsed.header.items.iter().any(|i| matches!(i, Item::Var(v)
        if v.name=="counter" && v.symbol()=="real_counter")));
}

#[test]
fn method_allowlist_selects_its_class_and_cpp_exceptions_follow_the_declaration() {
    use dlsym::codegen::ir::{Abi, Item};
    let mut opts = header(
        "allow.hpp",
        r#"
        class Thing {
        public:
            int get() const noexcept;
            int ignore();
            ~Thing() noexcept(false);
        };
        extern "C" void can_throw();
        extern "C" void no_throw() noexcept;
    "#,
    );
    opts.clang_args = vec![
        "-target".into(),
        "x86_64-unknown-linux-gnu".into(),
        "-nostdinc".into(),
    ];
    opts.allow = ["Thing::get", "Thing::~Thing", "can_throw", "no_throw"]
        .map(str::to_string)
        .to_vec();
    let Some(parsed) = parse_header(&opts) else {
        return;
    };
    assert!(
        parsed
            .header
            .items
            .iter()
            .any(|i| matches!(i, Item::Record(r) if r.name=="Thing"))
    );
    let funcs: Vec<_> = parsed
        .header
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Function(f) => Some((f.name.as_str(), f.abi)),
            _ => None,
        })
        .collect();
    assert_eq!(
        funcs,
        [
            ("Thing_get", Abi::C),
            ("Thing_destroy", Abi::CUnwind),
            ("can_throw", Abi::CUnwind),
            ("no_throw", Abi::C)
        ]
    );
}

#[test]
fn macros_use_the_active_definition() {
    use dlsym::codegen::ir::{ConstValue, Item, MacroArg};
    let opts = header(
        "redefined.h",
        r#"
        int add(int a, int b);
        #define LABEL "first"
        #undef LABEL
        #define LABEL "last"
        #define MARKER 2
        #undef MARKER
        #define MARKER 3
        #define CALL(x) add(x, 4)
        #undef CALL
        #define CALL(x) add(x, 5)
        #define OBSOLETE(x) add(x, 6)
        #undef OBSOLETE
        #define INACTIVE "old"
        #undef INACTIVE
        #define SWITCH(x) add(x, 7)
        #undef SWITCH
        #define SWITCH "now a string"
    "#,
    );
    let Some(parsed) = parse_header(&opts) else {
        return;
    };
    let mut expected = vec!["LABEL", "MARKER", "CALL", "SWITCH"];
    for item in parsed.header.items {
        let name = match item {
            Item::Const(c) => {
                match c.name.as_str() {
                    "LABEL" => assert_eq!(c.value, ConstValue::Str(b"last".to_vec())),
                    "SWITCH" => assert_eq!(c.value, ConstValue::Str(b"now a string".to_vec())),
                    "MARKER" => assert!(matches!(c.value, ConstValue::Int(3, _))),
                    _ => panic!("unexpected constant {c:?}"),
                }
                c.name
            }
            Item::MacroFn(f) => {
                assert_eq!(f.name, "CALL");
                assert_eq!(f.args, [MacroArg::Param(0), MacroArg::Int(5)]);
                f.name
            }
            _ => continue,
        };
        let i = expected.iter().position(|n| *n == name).unwrap();
        expected.remove(i);
    }
    assert!(expected.is_empty(), "missing {expected:?}");
}

#[test]
fn macro_wrappers_keep_integer_casts_in_evaluation_order() {
    use dlsym::codegen::emit;
    let opts = header(
        "macro_casts.h",
        r#"
        typedef unsigned char Byte;
        int take(int a);
        #define LOW_BYTE(x) take((unsigned char)(x))
        #define SIGNED_LOW_BYTE(x) take((signed char)(Byte)(x))
        #define FIXED_BYTE() take((unsigned char)257)
        #define UNSUPPORTED(x) take((float)(x))
    "#,
    );
    let Some(parsed) = parse_header(&opts) else {
        return;
    };
    let (code, warnings) = emit::emit_with_warnings(&parsed.header, &emit::Options::default());
    for expected in [
        "self.take(x as ::core::ffi::c_uchar as ::core::ffi::c_int)",
        "self.take(x as Byte as ::core::ffi::c_schar as ::core::ffi::c_int)",
        "self.take(257i128 as ::core::ffi::c_uchar as ::core::ffi::c_int)",
    ] {
        assert!(code.contains(expected), "{code}");
    }
    assert!(!code.contains("fn UNSUPPORTED("));
    assert!(warnings.iter().any(|w| w.contains("UNSUPPORTED")));
}

#[test]
fn fullrust_uses_linux_headers_and_guards_the_rust_os() {
    let mut opts = header(
        "fullrust.h",
        "#if !defined(__linux__) || !defined(__x86_64__)\n#error wrong C ABI\n#endif\nint value(void);",
    );
    opts.target = Some("x86_64-unknown-linux-fullrust".into());
    let Some(parsed) = parse_header(&opts) else {
        return;
    };
    assert_eq!(parsed.pointer_width, Some(64));
    let generated = parsed.generate(Default::default(), None);
    assert!(generated.code.contains("target_os = \"fullrust\""));
    assert!(!generated.code.contains("target_env ="));
    assert!(generated.code.contains("fn value("));

    opts.clang_args.push("-m32".into());
    assert!(parse::parse(&opts).is_err());
}

#[test]
fn cpp_templates_require_concrete_trivially_copyable_fields() {
    use dlsym::codegen::ir::{Item, Type};
    let mut opts = header(
        "templates.hpp",
        r#"
        namespace api {
        template<class T> struct Value { T data; explicit Value(T x) : data(x) {} };
        template<class T> struct Pair { T left, right; };
        template<class T> struct Resource { T data; ~Resource(); };
        template<class T> struct Empty {};
        struct Base {};
        template<class T> struct Derived : Base { T data; };
        Value<float> scale(Value<float> v);
        Pair<Value<int>> nested(Pair<Value<int>> v);
        void copy(Resource<int> value);
        void inspect(const Resource<int>& value);
        void derived(Derived<int> value);
        void empty(Empty<int> value);
        void unsupported(Pair<long double> value);
        }
    "#,
    );
    opts.target = Some("x86_64-unknown-linux-gnu".into());
    opts.clang_args.push("-nostdinc".into());
    let Some(parsed) = parse_header(&opts) else {
        return;
    };
    let mut funcs = vec![];
    let mut field = false;
    for item in &parsed.header.items {
        match item {
            Item::Function(f) => funcs.push(f.name.as_str()),
            Item::Record(r) if r.name == "api_Value_float" => {
                let body = r.body.as_ref().unwrap();
                assert_eq!((body.size, body.align), (4, 4));
                assert_eq!(body.fields.len(), 1);
                assert_eq!(body.fields[0].ty, Type::Float);
                field = true;
            }
            _ => {}
        }
    }
    assert!(field);
    assert_eq!(
        funcs,
        ["api_scale", "api_nested", "api_inspect"],
        "{:?}",
        parsed.warnings
    );
    for skipped in ["api_copy", "api_derived", "api_empty", "api_unsupported"] {
        assert!(
            parsed.warnings.iter().any(|w| w.contains(skipped)),
            "{:?}",
            parsed.warnings
        );
    }
}

#[test]
fn virtual_slots_include_filtered_methods_and_both_destructors() {
    use dlsym::codegen::{
        emit,
        ir::{Abi, Item},
    };
    let mut opts = header(
        "virtual.hpp",
        r#"
        class Device {
            virtual int secret() const = 0;
        public:
            virtual ~Device() = default;
            virtual operator bool() const = 0;
            virtual int filtered() const = 0;
            virtual int unsupported(int, ...) = 0;
            virtual long double unsupported_result() = 0;
            virtual int read(int) const noexcept = 0;
            virtual int read(double x) { return int(x); }
        };
        class Derived : public Device {
        public:
            int read(int) const noexcept override;
        };
        "#,
    );
    opts.target = Some("x86_64-unknown-linux-gnu".into());
    opts.allow = ["Device::read", "Device::unsupported*", "Derived::read"]
        .map(str::to_owned)
        .into();
    opts.clang_args.push("-nostdinc".into());
    let Some(parsed) = parse_header(&opts) else {
        return;
    };
    let methods: Vec<_> = parsed
        .header
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Function(f) => panic!("unexpected symbol {}", f.name),
            Item::VirtualMethod { function: f, slot } => Some((f.name.as_str(), *slot, f.abi)),
            _ => None,
        })
        .collect();
    assert_eq!(
        methods,
        [
            ("Device_read_int_const", 7, Abi::C),
            ("Device_read_double", 8, Abi::CUnwind)
        ]
    );
    for warning in [
        "inherited vtable",
        "Device_unsupported",
        "Device_unsupported_result",
    ] {
        assert!(
            parsed.warnings.iter().any(|w| w.contains(warning)),
            "{:?}",
            parsed.warnings
        );
    }
    let mut emit = emit::Options::default();
    emit.struct_name = "Api".into();
    emit.safe.push("*".into());
    emit.optional.push("*".into());
    let (code, warnings) = emit::emit_with_warnings(&parsed.header, &emit);
    assert!(code.contains("pub unsafe fn Device_read_int_const(&self, this: *const Device"));
    assert!(code.contains("__table.add(7)"));
    assert!(code.contains("::dlsym::Bindings::library(self).wrap(__entry)"));
    assert!(!code.contains("link_name"));
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("ignored safe annotation"))
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("ignored optional annotation"))
    );

    for (target, flags, reason) in [
        (
            "x86_64-pc-windows-msvc",
            vec![],
            "unsupported C++ vtable ABI",
        ),
        (
            "i686-unknown-linux-gnu",
            vec![],
            "unsupported C++ vtable ABI",
        ),
        (
            "x86_64-unknown-linux-gnu",
            vec!["-fexperimental-relative-c++-abi-vtables".into()],
            "relative vtables",
        ),
    ] {
        opts.target = Some(target.into());
        opts.clang_args = flags;
        let Some(parsed) = parse_header(&opts) else {
            return;
        };
        assert!(
            !parsed
                .header
                .items
                .iter()
                .any(|i| matches!(i, Item::VirtualMethod { .. }))
        );
        assert!(
            parsed.warnings.iter().any(|w| w.contains(reason)),
            "{:?}",
            parsed.warnings
        );
    }
}
