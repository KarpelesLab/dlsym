//! Typed wrappers (`--wrap`): `&CStr` for C strings, slices for
//! `(pointer, length)` pairs, out-parameters returned, and error codes
//! turned into `Result`.

use std::collections::HashSet;
use std::fmt::Write;

use super::{Emitter, Options, glob, ident, rust_type};
use crate::codegen::ir::{Abi, Function, Header, Item, Type};

/// Annotations for the functions matching a glob, parsed from
/// `GLOB:ANNOTATION,...`:
///
/// | Annotation      | Effect                                                          |
/// |-----------------|-----------------------------------------------------------------|
/// | `str`           | every `const char *` parameter becomes `&CStr`                  |
/// | `str=NAME`      | only parameter `NAME` becomes `&CStr`                           |
/// | `str?` / `str?=NAME` | the same, as `Option<&CStr>` (`None` passes null)         |
/// | `slice=PTR/LEN` | `PTR` becomes `&[T]` (`&mut [T]` if not `const`; `u8` for `void` and `char`), and `LEN` is its length |
/// | `callback=NAME` | Pass a synchronous host callback. On fullrust the wrapper keeps a trampoline alive for this call. |
/// | `out=NAME`      | `NAME` (a `T *`) is removed and its value returned. An [`Owned`](super::Owned) handle comes back as its wrapper. With a status check a null handle on success is an error, otherwise it returns an `Option`. |
/// | `ret=nonzero`   | a non-zero return is `Err(code)`; `Ok` holds the out-parameters |
/// | `ret=negative`  | a negative return is `Err(code)`; `Ok` holds the return value and out-parameters |
/// | `ret=errno`     | a negative return is `Err(std::io::Error::last_os_error())`     |
/// | `ret=static-str`| a returned `const char *` is `Option<&CStr>`, borrowed from the bindings (for strings that live as long as the library, like version strings) |
/// | `safe`          | the wrapper is a safe `fn`: the author asserts the function is sound for any values of the remaining parameters |
///
/// Library functions get the wrapper as a `{name}_rs` method next to the
/// raw one; methods of [`Owned`](super::Owned) handles and C++ objects, and
/// their constructors, use the annotations directly.
///
/// A `safe` annotation on an owned handle method leaves the `_rs` wrapper
/// accepting a raw handle unsafe. Use `safe_handle` to make the intent explicit.
/// A failed conversion skips that wrapper and produces a warning.
///
/// A slice wrapper panics before the foreign call if its length does not
/// fit the C length type or if slices sharing a length differ in size.
///
/// A `callback=NAME` parameter must be a non-variadic C function pointer
/// (possibly a typedef). Pass `Some(host_fn)` or, if the library allows a
/// null callback, `None`. Repeat the annotation for multiple callbacks.
/// On every target the wrapper adds an outer [`crate::Result`] to report
/// trampoline setup errors separately from the function's result. Other
/// targets pass the pointer through unchanged. Callback wrappers remain
/// `unsafe` even with `safe` or `safe_handle`. The caller must ensure the
/// callbacks are valid for all invocations, never unwind, and are neither
/// retained nor called after the foreign call returns.
///
/// For retained callbacks use the raw API. On fullrust create a guard with
/// `dlsym::os::fullrust::context()?.callback(...)` and keep it alive until
/// the callback is unregistered and all invocations have finished.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Wrap {
    /// Glob (`*`, `?`) of the functions the annotations apply to.
    pub pattern: String,
    /// `str`: every `const char *` parameter.
    pub all_strings: bool,
    /// `str=NAME` parameters.
    pub strings: Vec<String>,
    /// `str?`: every `const char *` parameter, nullable.
    pub all_nullable_strings: bool,
    /// `str?=NAME` parameters.
    pub nullable_strings: Vec<String>,
    /// `slice=PTR/LEN` pairs.
    pub slices: Vec<(String, String)>,
    /// `callback=NAME` synchronous host callback parameters.
    pub callbacks: Vec<String>,
    /// `out=NAME` parameters.
    pub outs: Vec<String>,
    /// How the return value signals errors.
    pub ret: Option<Ret>,
    /// Whether the wrapper is safe to call.
    pub safe: bool,
}

/// How a wrapped function's return value is interpreted; see [`Wrap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ret {
    /// Zero is success; anything else is the error code.
    NonZero,
    /// Negative values are error codes.
    Negative,
    /// Negative values mean failure, with the reason in `errno`.
    Errno,
    /// A C string that lives as long as the library.
    StaticStr,
}

impl Wrap {
    /// Parses `GLOB:ANNOTATION,...` (see [`Wrap`]).
    pub fn parse(spec: &str) -> Result<Self, String> {
        let (pattern, annotations) = spec
            .split_once(':')
            .ok_or_else(|| format!("expected GLOB:ANNOTATION,..., got {spec:?}"))?;
        if pattern.trim().is_empty() || annotations.split(',').all(|a| a.trim().is_empty()) {
            return Err(format!("expected GLOB:ANNOTATION,..., got {spec:?}"));
        }
        let mut w = Wrap {
            pattern: pattern.trim().to_owned(),
            ..Wrap::default()
        };
        for a in annotations
            .split(',')
            .map(str::trim)
            .filter(|a| !a.is_empty())
        {
            let (key, value) = match a.split_once('=') {
                Some((k, v)) => (k.trim(), Some(v.trim())),
                None => (a, None),
            };
            match (key, value) {
                (_, Some("")) => return Err(format!("missing value in {a:?}")),
                ("str", None) => w.all_strings = true,
                ("str", Some(name)) => w.strings.push(name.to_owned()),
                ("str?", None) => w.all_nullable_strings = true,
                ("str?", Some(name)) => w.nullable_strings.push(name.to_owned()),
                ("slice", Some(pair)) => {
                    let (ptr, len) = pair
                        .split_once('/')
                        .filter(|(ptr, len)| !ptr.trim().is_empty() && !len.trim().is_empty())
                        .ok_or_else(|| format!("expected slice=PTR/LEN, got {a:?}"))?;
                    w.slices
                        .push((ptr.trim().to_owned(), len.trim().to_owned()));
                }
                ("callback", Some(name)) => w.callbacks.push(name.to_owned()),
                ("out", Some(name)) => w.outs.push(name.to_owned()),
                ("ret", Some(kind)) => {
                    if w.ret.is_some() {
                        return Err(format!("multiple return annotations in {spec:?}"));
                    }
                    w.ret = Some(match kind {
                        "nonzero" => Ret::NonZero,
                        "negative" => Ret::Negative,
                        "errno" => Ret::Errno,
                        "static-str" => Ret::StaticStr,
                        _ => return Err(format!("unknown ret= kind {kind:?} in {spec:?}")),
                    })
                }
                ("safe", None) => w.safe = true,
                _ => return Err(format!("unknown annotation {a:?} in {spec:?}")),
            }
        }
        Ok(w)
    }

    /// Merges the annotations of every spec matching `name`, or `None` if
    /// none does.
    pub(super) fn find(wraps: &[Wrap], name: &str) -> Option<Wrap> {
        let mut found: Option<Wrap> = None;
        for w in wraps.iter().filter(|w| glob(&w.pattern, name)) {
            let m = found.get_or_insert_with(Wrap::default);
            m.all_strings |= w.all_strings;
            m.strings.extend(w.strings.iter().cloned());
            m.all_nullable_strings |= w.all_nullable_strings;
            m.nullable_strings
                .extend(w.nullable_strings.iter().cloned());
            m.slices.extend(w.slices.iter().cloned());
            m.callbacks.extend(w.callbacks.iter().cloned());
            m.outs.extend(w.outs.iter().cloned());
            m.ret = w.ret.or(m.ret);
            m.safe |= w.safe;
        }
        found
    }
}

/// A wrapper's signature and body pieces.
pub(super) struct Plan {
    /// `, name: Type` for each Rust parameter.
    pub params: String,
    /// Statements before the call.
    pub setup: String,
    /// Statements after the call (taking ownership of out-handles).
    pub post: String,
    /// The C arguments after the skipped ones, as Rust expressions.
    pub args: Vec<String>,
    /// The return type (without ` -> `), and the expression producing it
    /// from `ret` (the raw return value) and the out-parameters.
    pub ret_ty: String,
    pub ret_expr: String,
    /// Whether the call's result is used.
    pub uses_ret: bool,
    /// Callback setup can fail before the library call.
    pub callbacks: bool,
}

impl Plan {
    pub(super) fn result_type(&self, ty: String) -> String {
        if self.callbacks {
            format!("::dlsym::Result<{ty}>")
        } else {
            ty
        }
    }

    pub(super) fn success(&self, expr: String) -> String {
        if self.callbacks {
            format!("::core::result::Result::Ok({expr})")
        } else {
            expr
        }
    }

    pub(super) fn unwrap_optional(&self, call: String) -> String {
        if self.callbacks {
            // `?` cannot propagate the optional symbol through the outer Result.
            format!(
                "match {call} {{\n            \
                     ::core::option::Option::Some(ret) => ret,\n            \
                     ::core::option::Option::None => return ::core::result::Result::Ok(::core::option::Option::None),\n        \
                 }}"
            )
        } else {
            format!("{call}?")
        }
    }

    pub(super) fn callback_doc(&self) -> &'static str {
        if self.callbacks {
            "    /// Supply host callbacks valid for every invocation. They must not unwind.\n    \
             /// The library must finish all calls before returning and must not retain\n    \
             /// the callbacks. Pass `None` only when the library allows a null callback.\n"
        } else {
            ""
        }
    }
}

impl Emitter<'_> {
    /// Plans a wrapper for `f`, whose first `skip` parameters are supplied
    /// by the caller (e.g. a handle), and where `lib` is the expression for
    /// the bindings. `Err` if an annotation does not fit (with the reason).
    pub(super) fn plan(
        &self,
        f: &Function,
        skip: usize,
        w: &Wrap,
        opts: &Options,
        lib: &str,
    ) -> Result<Plan, String> {
        let params = &f.params[skip..];
        let names: Vec<String> = params
            .iter()
            .enumerate()
            .map(|(i, p)| p.name.clone().unwrap_or_else(|| format!("arg{}", i + skip)))
            .collect();
        let find = |n: &str| {
            names
                .iter()
                .position(|m| m == n)
                .ok_or_else(|| format!("no parameter `{n}`"))
        };
        for name in w.strings.iter().chain(&w.nullable_strings) {
            find(name)?;
        }
        if w.all_strings && w.all_nullable_strings {
            return Err("conflicting str and str? annotations".into());
        }
        // How each C parameter is supplied.
        enum Arg {
            Plain,
            Callback,
            Str,
            OptStr,
            Slice {
                mutable: bool,
                elem: String,
            },
            Len(Vec<usize>),
            Out(String),
            /// An out-parameter receiving an owned handle (its wrapper).
            OutOwned(String, String),
        }
        let mut how: Vec<Arg> = params.iter().map(|_| Arg::Plain).collect();
        for (i, p) in params.iter().enumerate() {
            let wanted = w.strings.contains(&names[i]);
            let wanted_opt = w.nullable_strings.contains(&names[i]);
            if wanted && wanted_opt {
                return Err(format!("conflicting string annotations for `{}`", names[i]));
            }
            if (w.all_nullable_strings && !wanted || wanted_opt) && self.is_c_string(&p.ty) {
                how[i] = Arg::OptStr;
            } else if (w.all_strings || wanted) && self.is_c_string(&p.ty) {
                how[i] = Arg::Str;
            } else if wanted || wanted_opt {
                return Err(format!("`{}` is not a `const char *`", names[i]));
            }
        }
        for (ptr, len) in &w.slices {
            let (p, l) = (find(ptr)?, find(len)?);
            if w.strings.contains(ptr) || w.nullable_strings.contains(ptr) {
                return Err(format!("conflicting annotations for `{ptr}`"));
            }
            if matches!(how[p], Arg::Slice { .. }) {
                return Err(format!("multiple slice lengths for `{ptr}`"));
            }
            let Type::Pointer { pointee, is_const } = self.resolve(&params[p].ty) else {
                return Err(format!("`{ptr}` is not a pointer"));
            };
            if !is_integer(self.resolve(&params[l].ty)) {
                return Err(format!("`{len}` is not an integer"));
            }
            // `char` buffers are bytes (`c_char` is `i8` or `u8` depending on
            // the target).
            let elem = match self.resolve(pointee) {
                Type::Void | Type::Char => "u8".to_owned(),
                _ if !self.can_allocate(pointee) => {
                    return Err(format!("slice `{ptr}` requires a complete element type"));
                }
                _ => rust_type(pointee),
            };
            how[p] = Arg::Slice {
                mutable: !is_const,
                elem,
            };
            match &mut how[l] {
                Arg::Plain => how[l] = Arg::Len(vec![p]),
                Arg::Len(pointers) => pointers.push(p),
                _ => return Err(format!("conflicting annotations for `{len}`")),
            }
        }
        if (w.all_strings || w.all_nullable_strings)
            && !how.iter().any(|a| matches!(a, Arg::Str | Arg::OptStr))
        {
            return Err("no matching `const char *` string parameter".into());
        }
        for callback in &w.callbacks {
            let i = find(callback)?;
            if !matches!(how[i], Arg::Plain) {
                return Err(format!("conflicting annotations for `{callback}`"));
            }
            if !matches!(
                self.resolve(&params[i].ty),
                Type::FnPtr {
                    abi: Abi::C,
                    variadic: false,
                    ..
                }
            ) {
                return Err(format!(
                    "callback `{callback}` requires a non-variadic C function pointer"
                ));
            }
            how[i] = Arg::Callback;
        }
        for out in &w.outs {
            let i = find(out)?;
            if !matches!(how[i], Arg::Plain) {
                return Err(format!("conflicting annotations for `{out}`"));
            }
            let Type::Pointer {
                pointee,
                is_const: false,
            } = self.resolve(&params[i].ty)
            else {
                return Err(format!("`{out}` is not a mutable pointer"));
            };
            if !self.can_allocate(pointee) {
                return Err(format!("output `{out}` requires a complete type"));
            }
            // When the requested owner could not be emitted (e.g. missing
            // cleanup), never silently substitute an unowned raw pointer.
            let owned = opts
                .owned
                .iter()
                .find(|o| self.handle_param(pointee, &o.type_name).is_some());
            how[i] = match owned {
                Some(o) => {
                    let wrapper = self.owned_wrappers.get(&o.type_name).ok_or_else(|| {
                        format!("no owner available for `{}` output `{out}`", o.type_name)
                    })?;
                    Arg::OutOwned(rust_type(pointee), wrapper.clone())
                }
                None => Arg::Out(rust_type(pointee)),
            };
        }

        let mut plan = Plan {
            params: String::new(),
            setup: String::new(),
            post: String::new(),
            args: Vec::new(),
            ret_ty: String::new(),
            ret_expr: String::new(),
            uses_ret: true,
            callbacks: !w.callbacks.is_empty(),
        };
        // Look up annotations using the original C names, then give each
        // parameter a distinct Rust identifier. Reserve all internal locals
        // (including the bindings and object storage of C++ constructors).
        let mut used: HashSet<String> = ["ret", "lib", "storage"].map(String::from).into();
        let names: Vec<_> = names
            .iter()
            .map(|name| {
                let mut name = ident(name);
                while !used.insert(name.clone()) {
                    name.push('_');
                }
                name
            })
            .collect();
        // Out-parameters: name, returned type, and whether it is a handle.
        let mut outs: Vec<(String, String, bool)> = Vec::new();
        for (i, a) in how.iter().enumerate() {
            let n = names[i].clone();
            match a {
                Arg::Plain => {
                    let _ = write!(plan.params, ", {n}: {}", rust_type(&params[i].ty));
                    plan.args.push(n);
                }
                Arg::Callback => {
                    let _ = write!(plan.params, ", {n}: {}", rust_type(&params[i].ty));
                    let _ = writeln!(
                        plan.setup,
                        "        // SAFETY: this parameter is a nullable host C function pointer.\n        \
                         let {n} = unsafe {{ ::dlsym::__private::Callback::new({n}) }}?;"
                    );
                    plan.args.push(format!("{n}.get()"));
                }
                Arg::Str => {
                    let _ = write!(plan.params, ", {n}: &::core::ffi::CStr");
                    plan.args.push(format!("{n}.as_ptr().cast()"));
                }
                Arg::OptStr => {
                    let _ = write!(
                        plan.params,
                        ", {n}: ::core::option::Option<&::core::ffi::CStr>"
                    );
                    plan.args.push(format!(
                        "{n}.map_or(::core::ptr::null(), ::core::ffi::CStr::as_ptr).cast()"
                    ));
                }
                Arg::Slice { mutable, elem } => {
                    let (r, m) = if *mutable {
                        ("&mut ", "as_mut_ptr")
                    } else {
                        ("&", "as_ptr")
                    };
                    let _ = write!(plan.params, ", {n}: {r}[{elem}]");
                    plan.args.push(format!("{n}.{m}().cast()"));
                }
                Arg::Len(pointers) => {
                    let slice = &names[pointers[0]];
                    for &p in &pointers[1..] {
                        let _ = writeln!(
                            plan.setup,
                            "        assert_eq!({slice}.len(), {}.len(), \"slices sharing `{n}` must have equal lengths\");",
                            names[p],
                        );
                    }
                    let ty = rust_type(&params[i].ty);
                    if ty == "usize" {
                        let _ = writeln!(plan.setup, "        let {n} = {slice}.len();");
                    } else {
                        let _ = writeln!(
                            plan.setup,
                            "        let {n} = <{ty}>::try_from({slice}.len()).expect(\"`{slice}` is too long\");"
                        );
                    }
                    plan.args.push(n);
                }
                Arg::Out(ty) => {
                    let _ = writeln!(
                        plan.setup,
                        "        // SAFETY: generated types are valid when zeroed.\n        \
                         let mut {n}: {ty} = unsafe {{ ::core::mem::zeroed() }};"
                    );
                    plan.args.push(format!("&raw mut {n}"));
                    outs.push((n, ty.clone(), false));
                }
                Arg::OutOwned(ty, wrapper) => {
                    let _ = writeln!(
                        plan.setup,
                        "        // SAFETY: generated types are valid when zeroed.\n        \
                         let mut {n}: {ty} = unsafe {{ ::core::mem::zeroed() }};"
                    );
                    plan.args.push(format!("&raw mut {n}"));
                    // Owned right after the call, so that it is released on
                    // every path (some libraries return a handle even on
                    // failure, e.g. `sqlite3_open`).
                    let _ = writeln!(
                        plan.post,
                        "        // SAFETY: `{}` hands over the handle it stores in `{n}`.\n        \
                         let {n} = unsafe {{ {wrapper}::from_raw({lib}, {n}) }};",
                        f.name
                    );
                    outs.push((n, format!("{wrapper}<'_>"), true));
                }
            }
        }

        let raw = (f.ret != Type::Void).then(|| rust_type(&f.ret));
        // `(value, out...)` as a type and an expression.
        let tuple = |with_ret: bool| {
            let mut tys = Vec::new();
            let mut exprs = Vec::new();
            if with_ret && let Some(r) = &raw {
                tys.push(r.clone());
                exprs.push("ret".to_owned());
            }
            for (n, t, handle) in &outs {
                if *handle && matches!(w.ret, None | Some(Ret::StaticStr)) {
                    tys.push(format!("::core::option::Option<{t}>"));
                } else {
                    tys.push(t.clone());
                }
                exprs.push(n.clone());
            }
            match tys.len() {
                1 => (tys.remove(0), exprs.remove(0)),
                _ => (
                    format!("({})", tys.join(", ")),
                    format!("({})", exprs.join(", ")),
                ),
            }
        };
        let code = || -> Result<String, String> {
            match self.resolve(&f.ret) {
                t if is_integer(t) => Ok("ret".to_owned()),
                Type::Named(n) if self.enums.contains_key(n.as_str()) => Ok("ret.0".to_owned()),
                _ => Err("ret= needs an integer return type".to_owned()),
            }
        };
        // With `ret=`, the error check also requires every out-handle to be
        // non-null: `match (ok, h1, ..) { (true, Some(h1), ..) => Ok(..), .. }`.
        let handles: Vec<&str> = outs.iter().filter(|o| o.2).map(|o| o.0.as_str()).collect();
        let checked = |cond: String, ok: &str, null_err: &str, err: &str| {
            if handles.is_empty() {
                return format!(
                    "if {cond} {{ ::core::result::Result::Ok({ok}) }} else {{ {err} }}"
                );
            }
            let somes: Vec<String> = handles
                .iter()
                .map(|h| format!("::core::option::Option::Some({h})"))
                .collect();
            format!(
                "match ({cond}, {}) {{\n            \
                     (true, {}) => ::core::result::Result::Ok({ok}),\n            \
                     (true, ..) => {null_err},\n            \
                     _ => {err},\n        \
                 }}",
                handles.join(", "),
                somes.join(", ")
            )
        };
        match w.ret {
            None => {
                let (ty, expr) = tuple(true);
                plan.uses_ret = raw.is_some();
                (plan.ret_ty, plan.ret_expr) = (ty, expr);
            }
            Some(Ret::NonZero) => {
                let c = code()?;
                let (ok, expr) = tuple(false);
                let r = raw.clone().unwrap_or_default();
                plan.ret_ty = format!("::core::result::Result<{ok}, {r}>");
                let err = "::core::result::Result::Err(ret)";
                plan.ret_expr = checked(format!("{c} == 0"), &expr, err, err);
            }
            Some(Ret::Negative) => {
                let c = code()?;
                let (ok, expr) = tuple(true);
                let r = raw.clone().unwrap_or_default();
                plan.ret_ty = format!("::core::result::Result<{ok}, {r}>");
                let err = "::core::result::Result::Err(ret)";
                plan.ret_expr = checked(format!("{c} >= 0"), &expr, err, err);
            }
            Some(Ret::Errno) => {
                let c = code()?;
                let (ok, expr) = tuple(true);
                plan.ret_ty = format!("::std::io::Result<{ok}>");
                plan.ret_expr = checked(
                    format!("{c} >= 0"),
                    &expr,
                    "::core::result::Result::Err(::std::io::Error::other(\"null handle\"))",
                    "::core::result::Result::Err(::dlsym::__private::errno_error())",
                );
            }
            Some(Ret::StaticStr) => {
                if !self.is_c_string(&f.ret) {
                    return Err("ret=static-str needs a `const char *` return type".into());
                }
                let s = "::core::option::Option<&::core::ffi::CStr>";
                let conv = "if ret.is_null() { ::core::option::Option::None } else {\n            \
                            // SAFETY: the library returns a NUL-terminated string that lives as\n            \
                            // long as it does (`ret=static-str`), and `self` borrows the library.\n            \
                            ::core::option::Option::Some(unsafe { ::core::ffi::CStr::from_ptr(ret.cast()) })\n        }";
                if outs.is_empty() {
                    (plan.ret_ty, plan.ret_expr) = (s.into(), conv.into());
                } else {
                    let (ty, expr) = tuple(false);
                    plan.ret_ty = format!("({s}, {ty})");
                    plan.ret_expr = format!("({conv}, {expr})");
                }
            }
        }
        Ok(plan)
    }

    /// Whether `ty` is `const char *` (or a typedef of `char`).
    pub(super) fn is_c_string(&self, ty: &Type) -> bool {
        matches!(self.resolve(ty), Type::Pointer { pointee, is_const: true }
            if matches!(self.resolve(pointee), Type::Char | Type::SChar | Type::UChar))
    }

    /// The body of a wrapper calling `call` (a raw method call returning
    /// `Option` if `optional`), in an `unsafe` block if `unsafe_call`.
    pub(super) fn wrapper_body(
        plan: &Plan,
        call: &str,
        optional: bool,
        unsafe_call: bool,
    ) -> String {
        if plan.setup.is_empty()
            && plan.post.is_empty()
            && (plan.ret_expr == "ret" || !plan.uses_ret)
        {
            // Nothing to convert: forward directly.
            let call = if unsafe_call {
                format!(
                    "        // SAFETY: the requirements are the caller's (or declared met).\n        \
                     unsafe {{ {call} }}\n"
                )
            } else {
                format!("        {call}\n")
            };
            return call;
        }
        let mut call = if unsafe_call {
            format!("unsafe {{ {call} }}")
        } else {
            call.to_owned()
        };
        if optional {
            call = plan.unwrap_optional(call);
        }
        let mut body = plan.setup.clone();
        if unsafe_call {
            body.push_str("        // SAFETY: the arguments are converted from valid Rust values; the\n        \
                           // remaining requirements are the caller's (or `safe` asserts them).\n");
        }
        let expr = if optional {
            format!("::core::option::Option::Some({})", plan.ret_expr)
        } else {
            plan.ret_expr.clone()
        };
        if plan.uses_ret {
            let _ = writeln!(body, "        let ret = {call};");
        } else {
            let _ = writeln!(body, "        {call};");
        }
        let _ = writeln!(body, "{}        {}", plan.post, plan.success(expr));
        body
    }

    /// The return type of a wrapper (` -> T`, or nothing for `()`).
    pub(super) fn wrapper_ret(plan: &Plan, optional: bool) -> String {
        let mut ty = plan.ret_ty.clone();
        if optional {
            ty = format!("::core::option::Option<{ty}>");
        }
        let ty = plan.result_type(ty);
        if ty == "()" {
            String::new()
        } else {
            format!(" -> {ty}")
        }
    }

    /// Emits `{name}_rs` wrappers on the bindings struct for functions with
    /// [`Options::wraps`] annotations.
    pub(super) fn wrappers(&mut self, header: &Header, opts: &Options) {
        if opts.wraps.is_empty() {
            return;
        }
        for w in &opts.wraps {
            if !header
                .items
                .iter()
                .any(|i| matches!(i, Item::Function(f) if glob(&w.pattern, &f.name)))
            {
                self.warn(format!("no function matches wrap pattern `{}`", w.pattern));
            }
        }
        let taken: HashSet<&str> = header
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Function(f) => Some(f.name.as_str()),
                Item::Var(v) => Some(v.name.as_str()),
                Item::MacroFn(m) => Some(m.name.as_str()),
                _ => None,
            })
            .collect();
        let mut methods = String::new();
        for item in &header.items {
            let Item::Function(f) = item else { continue };
            let Some(w) = Wrap::find(&opts.wraps, &f.name) else {
                continue;
            };
            let name = format!("{}_rs", f.name);
            if f.variadic || taken.contains(name.as_str()) {
                self.warn(format!("skipped wrapper `{name}`: variadic or name taken"));
                continue;
            }
            let plan = match self.plan(f, 0, &w, opts, "self") {
                Ok(p) => p,
                Err(why) => {
                    self.warn(format!("skipped wrapper `{name}`: {why}"));
                    continue;
                }
            };
            let optional = opts.optional.iter().any(|p| glob(p, &f.name));
            let raw_safe = !f.variadic && opts.safe.iter().any(|p| glob(p, &f.name));
            let call = format!("self.{}({})", ident(&f.name), plan.args.join(", "));
            let body = Self::wrapper_body(&plan, &call, optional, !raw_safe);
            let ret = Self::wrapper_ret(&plan, optional);
            // A receiver supplies a known live handle only on the owned
            // method. Its sibling on the bindings still takes a raw handle.
            let has_handle = f.member.is_some()
                || f.params.iter().any(|p| {
                    opts.owned
                        .iter()
                        .any(|o| self.handle_param(&p.ty, &o.type_name).is_some())
                });
            let callback_doc = plan.callback_doc();
            let (qual, safety) = if w.safe && (!has_handle || raw_safe) && !plan.callbacks {
                ("", String::new())
            } else {
                (
                    "unsafe ",
                    format!(
                        "    ///\n    /// # Safety\n    ///\n    /// Same as calling `{}`, except for the converted arguments.\n",
                        f.name
                    ),
                )
            };
            let _ = write!(
                methods,
                "    /// [`{0}`](Self::{0}) with Rust types.\n\
                 {safety}{callback_doc}    \
                 #[allow(clippy::too_many_arguments)]\n    \
                 pub {qual}fn {1}(&self{2}){ret} {{\n{body}    }}\n\n",
                ident(&f.name),
                ident(&name),
                plan.params,
            );
        }
        if !methods.is_empty() {
            let _ = write!(
                self.out,
                "\nimpl {} {{\n{}}}\n",
                ident(&opts.struct_name),
                methods.trim_end_matches('\n').to_owned() + "\n"
            );
        }
    }
}

fn is_integer(t: &Type) -> bool {
    matches!(
        t,
        Type::Char
            | Type::SChar
            | Type::UChar
            | Type::Short
            | Type::UShort
            | Type::Int
            | Type::UInt
            | Type::Long
            | Type::ULong
            | Type::LongLong
            | Type::ULongLong
            | Type::Fixed(..)
            | Type::USize
            | Type::ISize
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs() {
        let w = Wrap::parse("gz*: str, slice=buf/len ,out=n,ret=errno,safe").unwrap();
        assert_eq!(w.pattern, "gz*");
        assert!(w.all_strings && w.safe);
        assert_eq!(w.slices, [("buf".to_owned(), "len".to_owned())]);
        assert_eq!(w.outs, ["n"]);
        assert_eq!(w.ret, Some(Ret::Errno));
        let w = Wrap::parse("f:str?,str?=name").unwrap();
        assert!(w.all_nullable_strings && !w.all_strings);
        assert_eq!(w.nullable_strings, ["name"]);
        assert!(Wrap::parse("gzopen").is_err());
        assert!(Wrap::parse("gzopen:slice=buf").is_err());
        assert!(Wrap::parse("gzopen:ret=maybe").is_err());
        assert!(Wrap::parse("gzopen:frobnicate").is_err());
        assert!(Wrap::parse("gzopen:").is_err());
        assert!(Wrap::parse("gzopen:str=").is_err());
        assert!(Wrap::parse("gzopen:slice=buf/").is_err());
        assert!(Wrap::parse("gzopen:ret=negative,ret=errno").is_err());

        let all = [
            Wrap::parse("gz*:str").unwrap(),
            Wrap::parse("gzread:slice=buf/len,ret=negative").unwrap(),
        ];
        let m = Wrap::find(&all, "gzread").unwrap();
        assert!(m.all_strings);
        assert_eq!(m.ret, Some(Ret::Negative));
        assert!(Wrap::find(&all, "deflate").is_none());
    }
}
