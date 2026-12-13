//! Rust code generation from the [`ir`](super::ir).

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

pub(super) mod multi;
mod owned;
mod target;
mod wrap;

pub use wrap::{Ret, Wrap};

use super::ir::{
    Abi, Const, ConstValue, Enum, Field, Function, Header, Item, MacroArg, MacroFn, Record,
    RecordBody, RecordKind, Type, Typedef, Var,
};

/// Options controlling code generation.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Options {
    /// Name of the generated bindings struct.
    pub struct_name: String,
    /// Target triple for compile-time checks of recognized properties.
    /// [`super::Builder`] sets this when a target was selected explicitly.
    pub target: Option<String>,
    /// Pointer width in bits reported by Clang for [`target`](Self::target).
    /// Overrides the width implied by the triple when available.
    pub target_pointer_width: Option<u32>,
    /// Library file names to try, in order, in the generated `open_default`
    /// (e.g. `libz.so.1`, `libz.1.dylib`, `zlib1.dll`). When empty, no
    /// `open_default` is generated.
    pub library_names: Vec<String>,
    /// Glob patterns (`*`, `?`) of functions and variables to mark
    /// `#[optional]`: missing symbols then make the method return `None`
    /// instead of failing to load.
    pub optional: Vec<String>,
    /// Glob patterns of functions and variables declared `safe`: their
    /// methods can be called without `unsafe`. Only use this for functions
    /// that are sound to call with any arguments (e.g. pure math, version
    /// queries).
    pub safe: Vec<String>,
    /// Glob patterns of functions whose [`Owned`] handle methods are safe:
    /// the function must be sound with any live handle and any values of
    /// its other arguments (so typically none of them are pointers). The
    /// raw function stays `unsafe`.
    pub safe_handle: Vec<String>,
    /// Extra lines for the header comment (e.g. the source headers).
    pub comment: Vec<String>,
    /// Leave out the module-level `#![allow(..)]` attributes, for output
    /// pulled in with `include!` (which rejects inner attributes). Put
    /// [`ALLOW_ATTRIBUTES`] on the module around the `include!` instead.
    pub no_module_attributes: bool,
    /// Handle types to wrap in RAII owners; see [`Owned`].
    pub owned: Vec<Owned>,
    /// Typed wrapper annotations; see [`Wrap`].
    pub wraps: Vec<Wrap>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            struct_name: "Bindings".into(),
            target: None,
            target_pointer_width: None,
            library_names: Vec::new(),
            optional: Vec::new(),
            safe: Vec::new(),
            safe_handle: Vec::new(),
            comment: Vec::new(),
            no_module_attributes: false,
            owned: Vec::new(),
            wraps: Vec::new(),
        }
    }
}

/// An owned handle type: a pointer returned by `constructors` and released
/// by `free`.
///
/// The wrapper (e.g. `GzFile<'lib>` for `gzFile`) borrows the bindings and
/// calls `free` when dropped, discarding the result. Its `close` method
/// returns the raw cleanup result and consumes the wrapper even on error.
/// Use `into_raw` to take responsibility for cleanup if it can require a
/// retry. An optional cleanup symbol prevents generation of the owner.
/// Each constructor gets a `{name}_owned` method returning
/// `Option<Wrapper>` (`None` for null).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Owned {
    /// The C type of the handle: either the pointee (`demo_handle` for
    /// `demo_handle *`) or a pointer typedef (`gzFile`).
    pub type_name: String,
    /// The function releasing a handle; it takes the handle as its only
    /// argument.
    pub free: String,
    /// Functions returning a new handle that the caller owns.
    pub constructors: Vec<String>,
}

impl Owned {
    /// An owned handle of C type `type_name`, released by `free` and
    /// returned by `constructors`.
    pub fn new(
        type_name: impl Into<String>,
        free: impl Into<String>,
        constructors: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Owned {
            type_name: type_name.into(),
            free: free.into(),
            constructors: constructors.into_iter().map(Into::into).collect(),
        }
    }

    /// Parses the `TYPE=FREE[,CONSTRUCTOR...]` command-line syntax.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let (ty, rest) = spec
            .split_once('=')
            .ok_or_else(|| format!("expected TYPE=FREE[,CONSTRUCTOR...], got {spec:?}"))?;
        let mut fns = rest.split(',').map(str::trim).filter(|s| !s.is_empty());
        let free = fns
            .next()
            .ok_or_else(|| format!("missing free function in {spec:?}"))?;
        Ok(Owned {
            type_name: ty.trim().to_owned(),
            free: free.to_owned(),
            constructors: fns.map(str::to_owned).collect(),
        })
    }
}

/// The lints generated code needs allowed, as an outer attribute for a
/// module that `include!`s it.
pub const ALLOW_ATTRIBUTES: &str = "#[allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code, clippy::all, rustdoc::broken_intra_doc_links, rustdoc::invalid_html_tags, rustdoc::bare_urls)]";

/// Maximum number of items per generated `unsafe extern` block.
const BLOCK_SIZE: usize = 64;

/// Rust keywords that cannot be used as plain identifiers.
const KEYWORDS: &[&str] = &[
    "as", "async", "await", "box", "break", "const", "continue", "crate", "dyn", "else", "enum",
    "extern", "false", "fn", "for", "gen", "if", "impl", "in", "let", "loop", "match", "mod",
    "move", "mut", "priv", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
    "trait", "true", "try", "type", "unsafe", "use", "where", "while", "yield", "abstract",
    "become", "do", "final", "macro", "override", "typeof", "unsized", "virtual",
];

/// Generates a Rust module from `header`: type definitions, constants, and a
/// [`library!`](crate::library) struct for the functions and variables.
///
/// The output is meant to be a module file of its own (it starts with inner
/// `#![allow(..)]` attributes).
pub fn emit(header: &Header, opts: &Options) -> String {
    emit_with_warnings(header, opts).0
}

/// Generates the same source as [`emit`] and returns diagnostics for items
/// or wrapper annotations that could not be emitted.
pub fn emit_with_warnings(header: &Header, opts: &Options) -> (String, Vec<String>) {
    let mut e = Emitter::new(header);
    e.preamble(opts);
    if let Some(triple) = &opts.target {
        e.target_guard(triple, opts.target_pointer_width);
    }

    for item in &header.items {
        e.declaration(item);
    }
    let symbols = e.symbols(header, opts);
    e.library(symbols, opts);
    e.open_default(header, opts);
    e.owned_names(header, opts);
    e.macro_fns(header, opts);
    e.wrappers(header, opts);
    e.owned(header, opts);
    e.objects(header, opts);
    (e.out, e.warnings)
}

struct Emitter<'h> {
    out: String,
    warnings: Vec<String>,
    /// Named enums (emitted as newtypes).
    enums: HashMap<&'h str, &'h Type>,
    typedefs: HashMap<&'h str, &'h Type>,
    /// Complete records with a layout that can be used for Rust storage.
    complete: HashSet<&'h str>,
    /// Names of generated wrapper types.
    wrappers: HashSet<String>,
    /// The wrapper type of each valid [`Owned`] handle type.
    owned_wrappers: HashMap<String, String>,
}

impl<'h> Emitter<'h> {
    fn new(header: &'h Header) -> Self {
        let mut e = Emitter {
            out: String::new(),
            warnings: Vec::new(),
            enums: HashMap::new(),
            typedefs: HashMap::new(),
            complete: HashSet::new(),
            wrappers: HashSet::new(),
            owned_wrappers: HashMap::new(),
        };
        for item in &header.items {
            match item {
                Item::Enum(Enum {
                    name: Some(n),
                    repr,
                    ..
                }) => {
                    e.enums.insert(n, repr);
                }
                Item::Typedef(t) => {
                    e.typedefs.insert(&t.name, &t.ty);
                }
                Item::Record(r)
                    if r.body.as_ref().is_some_and(|body| {
                        body.size > 0 && representable_record(r.kind, body)
                    }) =>
                {
                    e.complete.insert(&r.name);
                }
                _ => {}
            }
        }
        e
    }

    fn preamble(&mut self, opts: &Options) {
        self.out
            .push_str("// @generated by dlsym-gen. Do not edit by hand.\n");
        for line in &opts.comment {
            let _ = writeln!(self.out, "// {line}");
        }
        if !opts.no_module_attributes {
            self.out.push_str(concat!(
                "\n#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]\n",
                "#![allow(clippy::all, rustdoc::broken_intra_doc_links, ",
                "rustdoc::invalid_html_tags, rustdoc::bare_urls)]\n",
            ));
        }
    }

    fn declaration(&mut self, item: &Item) {
        match item {
            Item::Typedef(t) => self.typedef(t),
            Item::Record(r) => self.record(r),
            Item::Enum(en) => self.enumeration(en),
            Item::Const(c) => self.constant(c),
            _ => {}
        }
    }

    fn warn(&mut self, msg: String) {
        let _ = writeln!(self.out, "\n// {}", msg.replace(['\n', '\r'], " "));
        self.warnings.push(msg);
    }

    /// Whether the wrapper can provide storage for a value of this type.
    /// A pointer to an opaque record has known size even when the record
    /// itself has no usable Rust representation.
    fn can_allocate(&self, ty: &Type) -> bool {
        match self.resolve(ty) {
            Type::Named(n) => {
                self.complete.contains(n.as_str()) || self.enums.contains_key(n.as_str())
            }
            Type::Array { elem, len } => *len != 0 && self.can_allocate(elem),
            Type::Void | Type::Unsupported(_) => false,
            _ => true,
        }
    }

    /// Follows typedefs to the underlying type.
    fn resolve<'a>(&'a self, mut t: &'a Type) -> &'a Type {
        for _ in 0..64 {
            match t {
                Type::Named(n) => match self.typedefs.get(n.as_str()) {
                    Some(next) => t = next,
                    None => return t,
                },
                _ => return t,
            }
        }
        t
    }

    fn doc(&mut self, doc: Option<&str>, indent: &str) {
        if let Some(doc) = doc {
            for line in sanitize_doc(doc).lines() {
                if line.is_empty() {
                    let _ = writeln!(self.out, "{indent}///");
                } else {
                    let _ = writeln!(self.out, "{indent}/// {line}");
                }
            }
        }
    }

    fn typedef(&mut self, t: &Typedef) {
        self.out.push('\n');
        self.doc(t.doc.as_deref(), "");
        let _ = writeln!(
            self.out,
            "pub type {} = {};",
            ident(&t.name),
            rust_type(&t.ty)
        );
    }

    fn enumeration(&mut self, en: &Enum) {
        self.out.push('\n');
        let repr = rust_type(&en.repr);
        let ty = match &en.name {
            Some(name) => {
                let name = ident(name);
                self.doc(en.doc.as_deref(), "");
                let _ = writeln!(
                    self.out,
                    "#[repr(transparent)]\n\
                     #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]\n\
                     pub struct {name}(pub {repr});"
                );
                Some(name)
            }
            None => None,
        };
        for v in &en.variants {
            self.doc(v.doc.as_deref(), "");
            match &ty {
                Some(name) => {
                    let _ = writeln!(
                        self.out,
                        "pub const {}: {name} = {name}({});",
                        ident(&v.name),
                        v.value
                    );
                }
                None => {
                    let _ = writeln!(
                        self.out,
                        "pub const {}: {repr} = {};",
                        ident(&v.name),
                        v.value
                    );
                }
            }
        }
    }

    fn constant(&mut self, c: &Const) {
        let name = ident(&c.name);
        let line = match &c.value {
            ConstValue::Int(v, Type::Bool) => format!("pub const {name}: bool = {};", *v != 0),
            ConstValue::Int(v, ty) => format!("pub const {name}: {} = {v};", rust_type(ty)),
            ConstValue::Float(v, ty) => {
                let (t, lit) = match ty {
                    Type::Float => ("f32", float_literal(*v as f32 as f64, "f32")),
                    _ => ("f64", float_literal(*v, "f64")),
                };
                format!("pub const {name}: {t} = {lit};")
            }
            ConstValue::Str(bytes) => {
                format!(
                    "pub const {name}: &::core::ffi::CStr = {};",
                    c_string_literal(bytes)
                )
            }
        };
        self.out.push('\n');
        self.doc(c.doc.as_deref(), "");
        self.out.push_str(&line);
        self.out.push('\n');
    }

    fn record(&mut self, r: &Record) {
        let name = ident(&r.name);
        self.out.push('\n');
        self.doc(r.doc.as_deref(), "");
        if let (None, Some((size, align))) = (&r.body, r.opaque_layout) {
            // A C++ class that is not trivially copyable: allocatable, but
            // neither copyable nor movable once constructed, and its fields
            // are private.
            let _ = writeln!(
                self.out,
                "#[repr(C, align({align}))]\n\
                 #[derive(Debug)]\n\
                 pub struct {name} {{\n    \
                     _opaque: [u8; {size}],\n    \
                     _marker: ::core::marker::PhantomData<(*mut u8, ::core::marker::PhantomPinned)>,\n\
                 }}\n\n\
                 const _: () = {{\n    \
                     assert!(::core::mem::size_of::<{name}>() == {size});\n    \
                     assert!(::core::mem::align_of::<{name}>() == {align});\n\
                 }};"
            );
            return;
        }
        let Some(body) = &r.body else {
            let _ = writeln!(
                self.out,
                "#[repr(C)]\n\
                 #[derive(Debug)]\n\
                 pub struct {name} {{\n    \
                     _private: [u8; 0],\n    \
                     _marker: ::core::marker::PhantomData<(*mut u8, ::core::marker::PhantomPinned)>,\n\
                 }}"
            );
            return;
        };
        let layout = record_layout(r.kind, body);
        let Some(layout) = layout else {
            // Not expressible with Rust's representations: keep the size and
            // alignment, without field access.
            let _ = writeln!(
                self.out,
                "#[repr(C, align({}))]\n\
                 #[derive(Clone, Copy, Debug)]\n\
                 pub struct {name} {{\n    \
                     _opaque: [u8; {}],\n\
                 }}",
                body.align, body.size
            );
            self.zeroed_default(&name);
            self.layout_asserts(&name, body, &[]);
            return;
        };

        let keyword = match r.kind {
            RecordKind::Struct => "struct",
            RecordKind::Union => "union",
        };
        let derive = match r.kind {
            RecordKind::Struct => "Clone, Copy, Debug",
            RecordKind::Union => "Clone, Copy",
        };
        let _ = writeln!(
            self.out,
            "#[repr({})]\n#[derive({derive})]\npub {keyword} {name} {{",
            layout.repr
        );
        for slot in &layout.slots {
            match slot {
                Slot::Field(f) => {
                    self.doc(f.doc.as_deref(), "    ");
                    let _ = writeln!(
                        self.out,
                        "    {}{}: {},",
                        if f.is_private { "" } else { "pub " },
                        ident(&f.name),
                        rust_type(&f.ty)
                    );
                }
                Slot::Padding(i, n) => {
                    let _ = writeln!(self.out, "    _pad{i}: [u8; {n}],");
                }
                Slot::Bitfield(g) => {
                    let _ = writeln!(self.out, "    _bitfield{}: [u8; {}],", g.index, g.len);
                }
            }
        }
        self.out.push_str("}\n");
        if r.kind == RecordKind::Union {
            let _ = writeln!(
                self.out,
                "\nimpl ::core::fmt::Debug for {name} {{\n    \
                     fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {{\n        \
                         f.debug_struct(\"{name}\").finish_non_exhaustive()\n    \
                     }}\n\
                 }}"
            );
        }
        self.zeroed_default(&name);
        self.bitfield_accessors(&name, &layout);
        let fields: Vec<&Field> = layout
            .slots
            .iter()
            .filter_map(|s| match s {
                Slot::Field(f) => Some(*f),
                _ => None,
            })
            .collect();
        self.layout_asserts(&name, body, &fields);
    }

    fn zeroed_default(&mut self, name: &str) {
        let _ = writeln!(
            self.out,
            "\nimpl ::core::default::Default for {name} {{\n    \
                 fn default() -> Self {{\n        \
                     // SAFETY: generated records only contain integers, floats,\n        \
                     // raw pointers, nullable function pointers and other such\n        \
                     // records, for which all-zero bytes are a valid value.\n        \
                     unsafe {{ ::core::mem::zeroed() }}\n    \
                 }}\n\
             }}"
        );
    }

    fn layout_asserts(&mut self, name: &str, body: &RecordBody, fields: &[&Field]) {
        let _ = writeln!(
            self.out,
            "\nconst _: () = {{\n    \
                 assert!(::core::mem::size_of::<{name}>() == {});\n    \
                 assert!(::core::mem::align_of::<{name}>() == {});",
            body.size, body.align
        );
        for f in fields {
            let _ = writeln!(
                self.out,
                "    assert!(::core::mem::offset_of!({name}, {}) == {});",
                ident(&f.name),
                f.offset_bits / 8
            );
        }
        self.out.push_str("};\n");
    }

    fn bitfield_accessors(&mut self, name: &str, layout: &Layout<'_>) {
        let mut methods = String::new();
        for slot in &layout.slots {
            let Slot::Bitfield(g) = slot else { continue };
            for f in &g.fields {
                if f.name.starts_with("__anon") || f.is_private {
                    continue;
                }
                let width = f.bit_width.unwrap_or(0);
                if width > 128 {
                    self.warn(format!(
                        "skipped accessors for `{name}.{}` ({width} bits exceeds 128)",
                        f.name
                    ));
                    continue;
                }
                let suffix = if width > 64 { "128" } else { "" };
                let bit = f.offset_bits - g.start * 8;
                let ty = rust_type(&f.ty);
                let storage = format!("_bitfield{}", g.index);
                let (get, set) = self.bitfield_conversions(&f.ty, width);
                let getter = ident(&f.name);
                let setter = ident(&format!("set_{}", f.name));
                self.doc_into(&mut methods, f.doc.as_deref());
                let _ = writeln!(
                    methods,
                    "    pub fn {getter}(&self) -> {ty} {{\n        \
                         let raw = ::dlsym::__private::bitfield_get{suffix}(&self.{storage}, {bit}, {width});\n        \
                         {get}\n    \
                     }}\n\n    \
                     pub fn {setter}(&mut self, value: {ty}) {{\n        \
                         ::dlsym::__private::bitfield_set{suffix}(&mut self.{storage}, {bit}, {width}, {set});\n    \
                     }}\n"
                );
            }
        }
        if !methods.is_empty() {
            let _ = write!(self.out, "\nimpl {name} {{\n{methods}}}\n");
        }
    }

    fn doc_into(&self, out: &mut String, doc: Option<&str>) {
        if let Some(doc) = doc {
            for line in sanitize_doc(doc).lines() {
                let _ = writeln!(out, "    /// {line}");
            }
        }
    }

    /// Converts between the helper's unsigned storage and the field type.
    fn bitfield_conversions(&self, ty: &Type, width: u32) -> (String, String) {
        let bits = if width > 64 { 128 } else { 64 };
        let resolved = self.resolve(ty);
        if let Type::Named(n) = resolved
            && let Some(repr) = self.enums.get(n.as_str())
        {
            let n = ident(n);
            let (get, _) = self.bitfield_conversions(repr, width);
            return (format!("{n}({get})"), format!("value.0 as u{bits}"));
        }
        let ty_s = rust_type(ty);
        let shift = bits - width;
        let signed = || format!("((raw << {shift}) as i{bits} >> {shift}) as {ty_s}");
        let get = match resolved {
            Type::Bool => "raw != 0".into(),
            // The parser resolves plain char fields from Clang's target.
            // Use the Rust target for any plain char left in an enum repr.
            Type::Char => format!(
                "if ::core::ffi::c_char::MIN != 0 {{ {} }} else {{ raw as {ty_s} }}",
                signed()
            ),
            t if is_signed(t) => signed(),
            _ => format!("raw as {ty_s}"),
        };
        (get, format!("value as u{bits}"))
    }

    fn symbols(&mut self, header: &Header, opts: &Options) -> Vec<(Abi, String)> {
        let mut symbols = Vec::new();
        for item in &header.items {
            let (abi, text) = match item {
                Item::Function(f) => match self.function(f, opts) {
                    Ok(text) => (f.abi, text),
                    Err(why) => {
                        self.warn(format!("skipped `{}`: {why}", f.name));
                        continue;
                    }
                },
                Item::Var(v) => (Abi::C, self.variable(v, opts)),
                _ => continue,
            };
            symbols.push((abi, text));
        }
        symbols
    }

    fn library(&mut self, symbols: Vec<(Abi, String)>, opts: &Options) {
        let mut blocks: Vec<(Abi, Vec<String>)> = Vec::new();
        for (abi, text) in symbols {
            // `library!` matches each block separately, at a cost quadratic
            // in its size: keep blocks small.
            match blocks
                .iter_mut()
                .rev()
                .find(|(a, b)| *a == abi && b.len() < BLOCK_SIZE)
            {
                Some((_, b)) => b.push(text),
                None => blocks.push((abi, vec![text])),
            }
        }
        let name = ident(&opts.struct_name);
        let _ = writeln!(
            self.out,
            "\n::dlsym::library! {{\n    \
                 /// Functions and variables, resolved when the library is loaded.\n    \
                 pub struct {name} {{"
        );
        for (abi, items) in &blocks {
            let _ = writeln!(self.out, "        unsafe extern \"{}\" {{", abi.as_str());
            for item in items {
                self.out.push_str(item);
            }
            self.out.push_str("        }\n");
        }
        self.out.push_str("    }\n}\n");
    }

    fn open_default(&mut self, header: &Header, opts: &Options) {
        let name = ident(&opts.struct_name);
        let conflicts = |s: &str| matches!(s, "LIBRARY_NAMES" | "open_default");
        if !opts.library_names.is_empty()
            && !header.items.iter().any(|item| match item {
                Item::Function(f) => conflicts(&f.name),
                Item::Var(v) => conflicts(&v.name),
                _ => false,
            })
        {
            let list: Vec<String> = opts
                .library_names
                .iter()
                .map(|n| format!("{n:?}"))
                .collect();
            let _ = writeln!(
                self.out,
                "\nimpl {name} {{\n    \
                     /// Library file names tried, in order, by [`{name}::open_default`].\n    \
                     pub const LIBRARY_NAMES: &'static [&'static str] = &[{}];\n\n    \
                     /// Loads the first library in [`{name}::LIBRARY_NAMES`] that exists\n    \
                     /// and resolves every symbol.\n    \
                     ///\n    \
                     /// # Safety\n    \
                     ///\n    \
                     /// Each candidate must satisfy [`dlsym::Bindings::open`],\n    \
                     /// including ABI compatibility and symbol lifetimes.\n    \
                     pub unsafe fn open_default() -> ::dlsym::Result<Self> {{\n        \
                         // SAFETY: forwarded to the caller.\n        \
                         unsafe {{ <Self as ::dlsym::Bindings>::open_first(Self::LIBRARY_NAMES) }}\n    \
                     }}\n\
                 }}",
                list.join(", ")
            );
        }
    }

    /// Emits methods wrapping function-like macros (see [`MacroFn`]).
    fn macro_fns(&mut self, header: &Header, opts: &Options) {
        let mut functions = HashMap::new();
        let mut consts = HashMap::new();
        for item in &header.items {
            match item {
                Item::Function(f) => {
                    functions.insert(f.name.as_str(), f);
                }
                Item::Const(c) => {
                    consts.insert(c.name.as_str(), &c.value);
                }
                _ => {}
            }
        }
        let mut methods = String::new();
        for item in &header.items {
            let Item::MacroFn(m) = item else { continue };
            match self.macro_fn(m, &functions, &consts, opts) {
                Some(text) => methods.push_str(&text),
                None => {
                    self.warn(format!(
                        "skipped macro `{}`: arguments not representable",
                        m.name
                    ));
                }
            }
        }
        if !methods.is_empty() {
            let _ = write!(
                self.out,
                "\nimpl {} {{\n{methods}}}\n",
                ident(&opts.struct_name)
            );
        }
    }

    fn macro_fn(
        &self,
        m: &MacroFn,
        functions: &HashMap<&str, &Function>,
        consts: &HashMap<&str, &ConstValue>,
        opts: &Options,
    ) -> Option<String> {
        let f = functions.get(m.target.as_str())?;
        if f.variadic || f.params.len() != m.args.len() {
            return None;
        }
        let mut param_types = vec![None; m.params.len()];
        let mut args = Vec::new();
        // Rust's `as` cannot convert integers into bool. Reject casts we
        // cannot reproduce instead of forwarding the unconverted argument.
        let integer = |t| {
            let t = self.resolve(t);
            t.is_integer() && !matches!(t, Type::Bool)
        };
        for (mut arg, p) in m.args.iter().zip(&f.params) {
            let is_ptr = matches!(p.ty, Type::Pointer { .. });
            let mut casts = Vec::new();
            while let MacroArg::Cast(inner, cast) = arg {
                if !integer(&p.ty) || !integer(cast) {
                    return None;
                }
                casts.push(cast);
                arg = inner;
            }
            let mut expr = match arg {
                MacroArg::Param(i) => {
                    param_types[*i] = Some(rust_type(&p.ty));
                    ident(&m.params[*i])
                }
                MacroArg::Int(v) => format!("{v}i128"),
                MacroArg::Str(bytes) if is_ptr => format!("{}.as_ptr()", c_string_literal(bytes)),
                MacroArg::Const(name) => match consts.get(name.as_str())? {
                    ConstValue::Str(_) if is_ptr => format!("{}.as_ptr()", ident(name)),
                    ConstValue::Int(..) | ConstValue::Float(..) if !is_ptr => ident(name),
                    _ => return None,
                },
                MacroArg::SizeOf(t) if !is_ptr && self.can_allocate(&Type::Named(t.clone())) => {
                    format!("::core::mem::size_of::<{}>()", ident(t))
                }
                _ => return None,
            };
            // C applies explicit casts from the inside out, then converts
            // the result to the function's parameter type.
            let mut current = matches!(arg, MacroArg::Param(_)).then_some(&p.ty);
            if !is_ptr || matches!(arg, MacroArg::Int(_)) {
                for cast in casts.into_iter().rev().chain([&p.ty]) {
                    if Some(cast) != current {
                        let _ = write!(expr, " as {}", rust_type(cast));
                        current = Some(cast);
                    }
                }
            }
            args.push(expr);
        }
        let params: Vec<String> = m
            .params
            .iter()
            .zip(param_types)
            .map(|(n, t)| Some(format!("{}: {}", ident(n), t?)))
            .collect::<Option<_>>()?;
        let optional = opts.optional.iter().any(|p| glob(p, &f.name));
        let safe = opts.safe.iter().any(|p| glob(p, &f.name));
        let ret = match (&f.ret, optional) {
            (Type::Void, false) => String::new(),
            (Type::Void, true) => " -> ::core::option::Option<()>".into(),
            (t, false) => format!(" -> {}", rust_type(t)),
            (t, true) => format!(" -> ::core::option::Option<{}>", rust_type(t)),
        };
        let target = ident(&f.name);
        let call = format!("self.{target}({})", args.join(", "));
        let mut out = format!(
            "    /// Wraps the C macro `{}`, which calls [`{target}`](Self::{target}).\n",
            m.name
        );
        if safe {
            let _ = writeln!(
                out,
                "    #[allow(clippy::too_many_arguments)]\n    \
                     pub fn {}(&self, {}){ret} {{\n        {call}\n    }}\n",
                ident(&m.name),
                params.join(", ")
            );
        } else {
            let _ = writeln!(
                out,
                "    ///\n    /// # Safety\n    ///\n    /// Same as calling `{target}`.\n    \
                     #[allow(clippy::too_many_arguments)]\n    \
                     pub unsafe fn {}(&self, {}){ret} {{\n        \
                         // SAFETY: forwarded to the caller.\n        \
                         unsafe {{ {call} }}\n    }}\n",
                ident(&m.name),
                params.join(", ")
            );
        }
        Some(out)
    }

    fn function(&self, f: &Function, opts: &Options) -> Result<String, String> {
        if f.variadic {
            if !matches!(f.abi, Abi::C | Abi::CUnwind) {
                return Err("variadic functions are only supported with the C ABI".into());
            }
            if f.params.is_empty() || f.params.len() > 6 {
                return Err("variadic functions need 1 to 6 fixed parameters".into());
            }
        }
        let mut out = String::new();
        if let Some(doc) = &f.doc {
            let _ = writeln!(out, "            #[doc = {:?}]", sanitize_doc(doc));
        }
        if opts.optional.iter().any(|p| glob(p, &f.name)) {
            out.push_str("            #[optional]\n");
        }
        let fname = item_ident(&f.name, f.symbol(), &mut out);
        let safety = if !f.variadic && opts.safe.iter().any(|p| glob(p, &f.name)) {
            "safe "
        } else {
            ""
        };
        let mut params: Vec<String> = Vec::new();
        let mut used = HashSet::new();
        for (i, p) in f.params.iter().enumerate() {
            let mut n = match &p.name {
                Some(n) => ident(n),
                None => format!("arg{i}"),
            };
            while !used.insert(n.clone()) {
                n = format!("{n}_");
            }
            params.push(format!("{n}: {}", rust_type(&p.ty)));
        }
        if f.variadic {
            params.push("...".into());
        }
        let ret = match &f.ret {
            Type::Void => String::new(),
            t => format!(" -> {}", rust_type(t)),
        };
        let _ = writeln!(
            out,
            "            pub {safety}fn {fname}({}){ret};",
            params.join(", ")
        );
        Ok(out)
    }

    fn variable(&self, v: &Var, opts: &Options) -> String {
        let mut out = String::new();
        if let Some(doc) = &v.doc {
            let _ = writeln!(out, "            #[doc = {:?}]", sanitize_doc(doc));
        }
        if opts.optional.iter().any(|p| glob(p, &v.name)) {
            out.push_str("            #[optional]\n");
        }
        let name = item_ident(&v.name, v.symbol(), &mut out);
        let kind = match (v.is_const, opts.safe.iter().any(|p| glob(p, &v.name))) {
            (false, _) => "static mut",
            (true, true) => "safe static",
            (true, false) => "static",
        };
        let _ = writeln!(out, "            pub {kind} {name}: {};", rust_type(&v.ty));
        out
    }
}

/// Escapes a Rust name for use as a `library!` item, adding a
/// `#[link_name]` when it differs from the symbol.
fn item_ident(name: &str, symbol: &str, out: &mut String) -> String {
    let id = ident(name);
    if symbol != id.strip_prefix("r#").unwrap_or(&id) {
        let _ = writeln!(out, "            #[link_name = {symbol:?}]");
    }
    id
}

/// One slot of a generated record.
enum Slot<'a> {
    Field(&'a Field),
    Padding(usize, u64),
    Bitfield(BitfieldGroup<'a>),
}

struct BitfieldGroup<'a> {
    index: usize,
    /// First byte of the storage.
    start: u64,
    /// Storage length in bytes.
    len: u64,
    fields: Vec<&'a Field>,
}

struct Layout<'a> {
    repr: String,
    slots: Vec<Slot<'a>>,
}

// Callers passing a record by value need its actual fields. A byte array
// with matching size and alignment can use a different register class.
pub(super) fn representable_record(kind: RecordKind, body: &RecordBody) -> bool {
    record_layout(kind, body).is_some()
}

fn record_layout(kind: RecordKind, body: &RecordBody) -> Option<Layout<'_>> {
    match kind {
        RecordKind::Struct => struct_layout(body),
        RecordKind::Union => union_layout(body),
    }
}

/// Reproduces a struct's C layout with `repr(C)`, explicit padding, and
/// `packed`/`align` where needed. Returns `None` if that is impossible.
fn struct_layout(body: &RecordBody) -> Option<Layout<'_>> {
    // Group consecutive bitfields into byte storage.
    enum Unit<'a> {
        Field(&'a Field),
        Bits(BitfieldGroup<'a>),
    }
    let mut units: Vec<Unit<'_>> = Vec::new();
    let mut groups = 0;
    for f in &body.fields {
        match f.bit_width {
            None => units.push(Unit::Field(f)),
            Some(0) => {}
            Some(w) => {
                let end = (f.offset_bits + w as u64).div_ceil(8);
                match units.last_mut() {
                    Some(Unit::Bits(g)) if f.offset_bits / 8 <= g.start + g.len => {
                        g.len = g.len.max(end - g.start);
                        g.fields.push(f);
                    }
                    _ => {
                        groups += 1;
                        let start = f.offset_bits / 8;
                        units.push(Unit::Bits(BitfieldGroup {
                            index: groups,
                            start,
                            len: end - start,
                            fields: vec![f],
                        }));
                    }
                }
            }
        }
    }
    let place = |u: &Unit<'_>| -> (u64, u64, u64) {
        match u {
            Unit::Field(f) => (f.offset_bits / 8, f.layout.0, f.layout.1.max(1)),
            Unit::Bits(g) => (g.start, g.len, 1),
        }
    };
    if units
        .iter()
        .any(|u| matches!(u, Unit::Field(f) if f.offset_bits % 8 != 0))
    {
        return None;
    }
    // Packing can lower the aggregate alignment without changing a single
    // offset, for instance with two consecutive doubles under pack(1).
    let packed = units.iter().any(|u| place(u).2 > body.align);

    let mut slots = Vec::new();
    let mut cur = 0u64;
    let mut max_align = 1u64;
    let mut pads = 0;
    for u in units {
        let (off, size, align) = place(&u);
        let align = align.min(body.align);
        max_align = max_align.max(align);
        let natural = cur.next_multiple_of(align);
        if off < natural || !off.is_multiple_of(align) {
            return None;
        }
        if off > natural {
            pads += 1;
            slots.push(Slot::Padding(pads, off - cur));
        }
        cur = off + size;
        slots.push(match u {
            Unit::Field(f) => Slot::Field(f),
            Unit::Bits(g) => Slot::Bitfield(g),
        });
    }
    let repr = match (packed, body.align) {
        (true, 1) => "C, packed".to_owned(),
        (true, p) => format!("C, packed({p})"),
        (false, a) if a > max_align => format!("C, align({a})"),
        _ => "C".to_owned(),
    };
    if cur > body.size {
        return None;
    }
    if cur.next_multiple_of(body.align) < body.size {
        pads += 1;
        slots.push(Slot::Padding(pads, body.size - cur));
    }
    Some(Layout { repr, slots })
}

/// Reproduces a union's C layout.
fn union_layout(body: &RecordBody) -> Option<Layout<'_>> {
    if body
        .fields
        .iter()
        .any(|f| f.bit_width.is_some() || f.offset_bits != 0)
    {
        return None;
    }
    let max_align = body
        .fields
        .iter()
        .map(|f| f.layout.1.max(1))
        .max()
        .unwrap_or(1);
    let max_size = body.fields.iter().map(|f| f.layout.0).max().unwrap_or(0);
    let repr = if body.align > max_align {
        format!("C, align({})", body.align)
    } else if body.align < max_align {
        if body.align == 1 {
            "C, packed".to_owned()
        } else {
            format!("C, packed({})", body.align)
        }
    } else {
        "C".to_owned()
    };
    let mut slots: Vec<Slot<'_>> = body.fields.iter().map(Slot::Field).collect();
    if max_size.next_multiple_of(body.align) < body.size {
        slots.push(Slot::Padding(1, body.size));
    }
    Some(Layout { repr, slots })
}

fn is_signed(t: &Type) -> bool {
    matches!(
        t,
        Type::SChar
            | Type::Short
            | Type::Int
            | Type::Long
            | Type::LongLong
            | Type::Fixed(_, true)
            | Type::ISize
    )
}

/// `gz_file` / `gzFile` -> `GzFile`.
fn camel_case(name: &str) -> String {
    let mut out = String::new();
    for part in name.split('_').filter(|p| !p.is_empty()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'H');
    }
    out
}

/// Escapes `name` if it collides with a Rust keyword.
fn ident(name: &str) -> String {
    match name {
        // These cannot be raw identifiers.
        "self" | "Self" | "super" | "crate" | "_" => format!("{name}_"),
        n if KEYWORDS.contains(&n) => format!("r#{n}"),
        n => n.to_owned(),
    }
}

/// Maps a C type to its Rust spelling.
fn rust_type(ty: &Type) -> String {
    let ffi = |name: &str| format!("::core::ffi::{name}");
    match ty {
        Type::Void => "()".into(),
        Type::Bool => "bool".into(),
        Type::Char => ffi("c_char"),
        Type::SChar => ffi("c_schar"),
        Type::UChar => ffi("c_uchar"),
        Type::Short => ffi("c_short"),
        Type::UShort => ffi("c_ushort"),
        Type::Int => ffi("c_int"),
        Type::UInt => ffi("c_uint"),
        Type::Long => ffi("c_long"),
        Type::ULong => ffi("c_ulong"),
        Type::LongLong => ffi("c_longlong"),
        Type::ULongLong => ffi("c_ulonglong"),
        Type::Float => "f32".into(),
        Type::Double => "f64".into(),
        Type::Fixed(bits, true) => format!("i{bits}"),
        Type::Fixed(bits, false) => format!("u{bits}"),
        Type::USize => "usize".into(),
        Type::ISize => "isize".into(),
        Type::Pointer { pointee, is_const } => {
            let qual = if *is_const { "const" } else { "mut" };
            let inner = match **pointee {
                Type::Void => ffi("c_void"),
                ref t => rust_type(t),
            };
            format!("*{qual} {inner}")
        }
        Type::Array { elem, len } => format!("[{}; {len}]", rust_type(elem)),
        Type::FnPtr {
            params,
            ret,
            variadic,
            abi,
        } => {
            let mut p: Vec<String> = params.iter().map(rust_type).collect();
            if *variadic {
                p.push("...".into());
            }
            let ret = match **ret {
                Type::Void => String::new(),
                ref t => format!(" -> {}", rust_type(t)),
            };
            format!(
                "::core::option::Option<unsafe extern \"{}\" fn({}){ret}>",
                abi.as_str(),
                p.join(", ")
            )
        }
        Type::Named(name) => ident(name),
        Type::Unsupported(what) => format!("/* unsupported: {what} */ ()"),
    }
}

fn float_literal(v: f64, ty: &str) -> String {
    if v.is_nan() {
        format!("{ty}::NAN")
    } else if v.is_infinite() {
        format!("{}{ty}::INFINITY", if v < 0.0 { "-" } else { "" })
    } else {
        let s = format!("{v:?}");
        if s.contains(['.', 'e']) {
            s
        } else {
            format!("{s}.0")
        }
    }
}

fn c_string_literal(bytes: &[u8]) -> String {
    let mut s = String::from("c\"");
    for &b in bytes {
        match b {
            b'"' => s.push_str("\\\""),
            b'\\' => s.push_str("\\\\"),
            0x20..=0x7e => s.push(b as char),
            _ => {
                let _ = write!(s, "\\x{b:02x}");
            }
        }
    }
    s.push('"');
    s
}

/// Keeps C documentation from being read as Rust code by rustdoc: text that
/// would form a code block (indented lines, fences) is wrapped in a `text`
/// fence.
fn sanitize_doc(doc: &str) -> String {
    let risky = doc
        .lines()
        .any(|l| l.starts_with("    ") || l.starts_with('\t') || l.trim_start().starts_with("```"));
    if risky {
        format!("```text\n{}\n```", doc.replace("```", "'''"))
    } else {
        doc.to_owned()
    }
}

/// Matches `name` against a glob with `*` and `?`.
pub(super) fn glob(pattern: &str, name: &str) -> bool {
    let (p, n) = (pattern.as_bytes(), name.as_bytes());
    let (mut pi, mut ni) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::ir::{Param, Variant};

    fn field(name: &str, ty: Type, offset: u64, layout: (u64, u64)) -> Field {
        Field {
            name: name.into(),
            ty,
            offset_bits: offset * 8,
            bit_width: None,
            layout,
            is_private: false,
            doc: None,
        }
    }

    #[test]
    fn idents() {
        assert_eq!(ident("type"), "r#type");
        assert_eq!(ident("self"), "self_");
        assert_eq!(ident("deflate"), "deflate");
    }

    #[test]
    fn natural_struct() {
        let body = RecordBody {
            size: 16,
            align: 8,
            fields: vec![
                field("a", Type::Int, 0, (4, 4)),
                field("b", Type::ptr(Type::Void), 8, (8, 8)),
            ],
        };
        let l = struct_layout(&body).unwrap();
        assert_eq!(l.repr, "C");
        assert_eq!(l.slots.len(), 2);
    }

    #[test]
    fn packed_struct() {
        let body = RecordBody {
            size: 5,
            align: 1,
            fields: vec![
                field("a", Type::UChar, 0, (1, 1)),
                field("b", Type::Int, 1, (4, 4)),
            ],
        };
        assert_eq!(struct_layout(&body).unwrap().repr, "C, packed");
    }

    #[test]
    fn packing_can_lower_alignment_alone() {
        let mut body = RecordBody {
            size: 16,
            align: 1,
            fields: vec![
                field("x", Type::Double, 0, (8, 8)),
                field("y", Type::Double, 8, (8, 8)),
            ],
        };
        for (alignment, repr) in [(1, "C, packed"), (2, "C, packed(2)")] {
            body.align = alignment;
            let layout = struct_layout(&body).unwrap();
            assert_eq!(layout.repr, repr);
            assert!(layout.slots.iter().all(|s| matches!(s, Slot::Field(_))));
        }
        body.fields[1].offset_bits = 9 * 8;
        body.size = 18;
        assert!(!representable_record(RecordKind::Struct, &body));
    }

    #[test]
    fn over_aligned_struct() {
        let body = RecordBody {
            size: 64,
            align: 64,
            fields: vec![field("a", Type::Int, 0, (4, 4))],
        };
        let l = struct_layout(&body).unwrap();
        assert_eq!(l.repr, "C, align(64)");
    }

    #[test]
    fn bitfields_grouped() {
        let mut a = field("a", Type::UInt, 0, (4, 4));
        a.bit_width = Some(3);
        let mut b = field("b", Type::UInt, 0, (4, 4));
        b.offset_bits = 3;
        b.bit_width = Some(5);
        let body = RecordBody {
            size: 4,
            align: 4,
            fields: vec![a, b],
        };
        let l = struct_layout(&body).unwrap();
        assert_eq!(l.repr, "C, align(4)");
        // `align(4)` provides the tail padding.
        assert_eq!(l.slots.len(), 1);
        assert!(matches!(&l.slots[0], Slot::Bitfield(g) if g.len == 1 && g.fields.len() == 2));
    }

    #[test]
    fn emits_everything() {
        let header = Header {
            items: vec![
                Item::Record(Record {
                    name: "opaque".into(),
                    kind: RecordKind::Struct,
                    body: None,
                    opaque_layout: None,
                    doc: None,
                }),
                Item::Enum(Enum {
                    name: Some("color".into()),
                    repr: Type::UInt,
                    variants: vec![Variant {
                        name: "RED".into(),
                        value: 1,
                        doc: None,
                    }],
                    doc: None,
                }),
                Item::Const(Const {
                    name: "VERSION".into(),
                    value: ConstValue::Str(b"1.0\n".to_vec()),
                    doc: None,
                }),
                Item::Function(Function {
                    name: "type".into(),
                    link_name: None,
                    params: vec![Param {
                        name: None,
                        ty: Type::Named("color".into()),
                    }],
                    ret: Type::Void,
                    variadic: false,
                    abi: Abi::C,
                    doc: Some("Sets the type.".into()),
                    member: None,
                }),
                Item::Var(Var {
                    name: "counter".into(),
                    link_name: None,
                    ty: Type::Int,
                    is_const: false,
                    doc: None,
                }),
            ],
        };
        let out = emit(
            &header,
            &Options {
                struct_name: "Demo".into(),
                library_names: vec!["libdemo.so".into()],
                optional: vec!["count*".into()],
                safe: vec!["type".into()],
                ..Default::default()
            },
        );
        for needle in [
            "pub struct opaque {",
            "pub struct color(pub ::core::ffi::c_uint);",
            "pub const RED: color = color(1);",
            r#"pub const VERSION: &::core::ffi::CStr = c"1.0\x0a";"#,
            "#[doc = \"Sets the type.\"]",
            "pub safe fn r#type(arg0: color);",
            "#[optional]\n            pub static mut counter: ::core::ffi::c_int;",
            "pub const LIBRARY_NAMES: &'static [&'static str] = &[\"libdemo.so\"];",
        ] {
            assert!(out.contains(needle), "missing {needle:?} in:\n{out}");
        }
    }

    #[test]
    fn owned_specs() {
        let o = Owned::parse("gzFile=gzclose,gzopen, gzdopen").unwrap();
        assert_eq!(o.type_name, "gzFile");
        assert_eq!(o.free, "gzclose");
        assert_eq!(o.constructors, ["gzopen", "gzdopen"]);
        assert!(Owned::parse("gzFile").is_err());
        assert!(Owned::parse("gzFile=").is_err());
        assert_eq!(camel_case("demo_handle"), "DemoHandle");
        assert_eq!(camel_case("gzFile"), "GzFile");
    }

    #[test]
    fn docs_with_code_are_fenced() {
        assert_eq!(sanitize_doc("plain"), "plain");
        assert_eq!(
            sanitize_doc("ex:\n    x = 1;"),
            "```text\nex:\n    x = 1;\n```"
        );
    }
}
