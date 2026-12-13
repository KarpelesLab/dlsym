//! Ownership wrappers for C handles and C++ objects.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use super::{Emitter, Options, Owned, Wrap, camel_case, glob, ident, rust_type};
use crate::codegen::ir::{Function, Header, Item, MemberKind, Type};

impl Emitter<'_> {
    /// Names the wrapper type of every valid [`Options::owned`] handle
    /// type, before anything refers to them.
    pub(super) fn owned_names(&mut self, header: &Header, opts: &Options) {
        let mut taken: HashSet<String> = header
            .items
            .iter()
            .filter_map(|i| i.type_name().map(str::to_owned))
            .collect();
        taken.insert(opts.struct_name.clone());
        for o in &opts.owned {
            let valid = header.items.iter().any(|i| {
                matches!(i, Item::Function(f) if f.name == o.free
                    && matches!(f.params.as_slice(), [p] if self.handle_param(&p.ty, &o.type_name).is_some()))
            });
            if !valid || self.owned_wrappers.contains_key(&o.type_name) {
                continue;
            }
            let mut wrapper = camel_case(&o.type_name);
            while !taken.insert(wrapper.clone()) {
                wrapper.push_str("Owned");
            }
            self.wrappers.insert(wrapper.clone());
            self.owned_wrappers.insert(o.type_name.clone(), wrapper);
        }
    }

    /// Emits RAII wrappers for [`Options::owned`] handle types.
    pub(super) fn owned(&mut self, header: &Header, opts: &Options) {
        let functions: HashMap<&str, &Function> = header
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Function(f) => Some((f.name.as_str(), f)),
                _ => None,
            })
            .collect();
        let method_names: HashSet<&str> = header
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Function(f) => Some(f.name.as_str()),
                Item::Var(v) => Some(v.name.as_str()),
                Item::MacroFn(m) => Some(m.name.as_str()),
                _ => None,
            })
            .collect();
        let lib = ident(&opts.struct_name);
        let mut ctor_methods = String::new();
        for o in &opts.owned {
            let Some(free) = functions.get(o.free.as_str()) else {
                let _ = writeln!(
                    self.out,
                    "\n// skipped owned `{}`: no function `{}`",
                    o.type_name, o.free
                );
                continue;
            };
            let [param] = free.params.as_slice() else {
                let _ = writeln!(
                    self.out,
                    "\n// skipped owned `{}`: `{}` must take one argument",
                    o.type_name, o.free
                );
                continue;
            };
            // The handle is what `free` takes: `T *` or a pointer typedef.
            if self.handle_param(&param.ty, &o.type_name).is_none() {
                let _ = writeln!(
                    self.out,
                    "\n// skipped owned `{}`: `{}` does not take a `{0}` handle",
                    o.type_name, o.free
                );
                continue;
            }
            let raw = rust_type(&param.ty);
            let Some(wrapper) = self.owned_wrappers.get(&o.type_name).cloned() else {
                continue;
            };
            let free_call = format!("self.lib.{}(self.raw)", ident(&free.name));
            let _ = writeln!(
                self.out,
                "\n/// An owned `{ty}` handle, released with `{free}` when dropped.\n\
                 ///\n\
                 /// It borrows the [`{lib}`] it came from, so it cannot outlive the library.\n\
                 pub struct {wrapper}<'lib> {{\n    \
                     raw: {raw},\n    \
                     lib: &'lib {lib},\n\
                 }}\n\n\
                 impl<'lib> {wrapper}<'lib> {{\n    \
                     /// Takes ownership of `raw`. Returns `None` if it is null.\n    \
                     ///\n    \
                     /// # Safety\n    \
                     ///\n    \
                     /// `raw` must be a live handle from `lib` that nothing else releases.\n    \
                     pub unsafe fn from_raw(lib: &'lib {lib}, raw: {raw}) -> ::core::option::Option<Self> {{\n        \
                         if (raw as *const ::core::ffi::c_void).is_null() {{\n            \
                             ::core::option::Option::None\n        \
                         }} else {{\n            \
                             ::core::option::Option::Some(Self {{ raw, lib }})\n        \
                         }}\n    \
                     }}\n\n    \
                     /// Returns the handle, still owned by `self`.\n    \
                     pub fn as_raw(&self) -> {raw} {{\n        \
                         self.raw\n    \
                     }}\n\n    \
                     /// Gives up ownership: the caller must release the handle.\n    \
                     pub fn into_raw(self) -> {raw} {{\n        \
                         let raw = self.raw;\n        \
                         ::core::mem::forget(self);\n        \
                         raw\n    \
                     }}\n\n    \
                     /// Returns the bindings the handle came from.\n    \
                     pub fn library(&self) -> &'lib {lib} {{\n        \
                         self.lib\n    \
                     }}\n\
                 }}\n\n\
                 impl ::core::ops::Drop for {wrapper}<'_> {{\n    \
                     fn drop(&mut self) {{\n        \
                         // SAFETY: `self` owns the handle, so it is released exactly once.\n        \
                         let _ = unsafe {{ {free_call} }};\n    \
                     }}\n\
                 }}\n\n\
                 impl ::core::fmt::Debug for {wrapper}<'_> {{\n    \
                     fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {{\n        \
                         f.debug_tuple(\"{wrapper}\").field(&(self.raw as *const ::core::ffi::c_void)).finish()\n    \
                     }}\n\
                 }}",
                ty = o.type_name,
                free = o.free,
            );
            self.handle_methods(header, o, &wrapper, opts);
            for ctor in &o.constructors {
                let Some(f) = functions.get(ctor.as_str()) else {
                    let _ = writeln!(
                        self.out,
                        "// skipped constructor `{ctor}`: no such function"
                    );
                    continue;
                };
                let method = format!("{ctor}_owned");
                if f.variadic || rust_type(&f.ret) != raw || method_names.contains(method.as_str())
                {
                    let _ = writeln!(
                        self.out,
                        "// skipped constructor `{ctor}`: does not return a `{}`",
                        o.type_name
                    );
                    continue;
                }
                let w = ctor_wrap(&opts.wraps, ctor);
                let plan = match self.plan(f, 0, &w, "self") {
                    Ok(p) => p,
                    Err(why) => {
                        let _ = writeln!(self.out, "// `{ctor}`: annotations ignored: {why}");
                        match self.plan(f, 0, &Wrap::default(), "self") {
                            Ok(p) => p,
                            Err(_) => continue,
                        }
                    }
                };
                let optional = opts.optional.iter().any(|p| glob(p, ctor));
                let safe = w.safe || opts.safe.iter().any(|p| glob(p, ctor));
                let call = format!(
                    "self.{}({}){}",
                    ident(ctor),
                    plan.args.join(", "),
                    if optional { "?" } else { "" }
                );
                let setup = &plan.setup;
                let (qual, safety_doc) = if safe {
                    ("", String::new())
                } else {
                    (
                        "unsafe ",
                        format!(
                            "    ///\n    /// # Safety\n    ///\n    /// Same as calling `{ctor}`.\n"
                        ),
                    )
                };
                let _ = write!(
                    ctor_methods,
                    "    /// Calls `{ctor}` and takes ownership of the result (`None` if it is null).\n\
                     {safety_doc}    \
                     #[allow(clippy::too_many_arguments)]\n    \
                     pub {qual}fn {method}(&self{}) -> ::core::option::Option<{wrapper}<'_>> {{\n\
                     {setup}        \
                         // SAFETY: `{ctor}` returns a new handle owned by the caller.\n        \
                         unsafe {{ {wrapper}::from_raw(self, {call}) }}\n    \
                     }}\n\n",
                    plan.params
                );
            }
        }
        if !ctor_methods.is_empty() {
            let _ = write!(
                self.out,
                "\nimpl {lib} {{\n{}}}\n",
                ctor_methods.trim_end_matches('\n').to_owned() + "\n"
            );
        }
    }

    /// Emits RAII wrappers for C++ classes with a bound destructor and
    /// constructors: the object is allocated by Rust, constructed in place,
    /// never moved, and destroyed and freed when the wrapper is dropped.
    pub(super) fn objects(&mut self, header: &Header, opts: &Options) {
        let lib = ident(&opts.struct_name);
        let mut types: HashSet<String> = header
            .items
            .iter()
            .filter_map(|i| i.type_name().map(str::to_owned))
            .collect();
        types.extend(self.wrappers.iter().cloned());
        types.insert(opts.struct_name.clone());
        for item in &header.items {
            let Item::Record(r) = item else { continue };
            if r.opaque_layout.is_none() && r.body.is_none()
                || opts.owned.iter().any(|o| o.type_name == r.name)
            {
                continue;
            }
            let members = |kind| {
                header.items.iter().filter_map(move |i| match i {
                    Item::Function(f)
                        if f.member
                            .as_ref()
                            .is_some_and(|m| m.class == r.name && m.kind == kind)
                            && !opts.optional.iter().any(|p| glob(p, &f.name)) =>
                    {
                        Some(f)
                    }
                    _ => None,
                })
            };
            let Some(dtor) = members(MemberKind::Destructor).next() else {
                continue;
            };
            let ctors: Vec<&Function> = members(MemberKind::Constructor).collect();
            if ctors.is_empty() {
                continue;
            }
            let ty = ident(&r.name);
            let mut wrapper = camel_case(&r.name);
            while !types.insert(wrapper.clone()) {
                wrapper.push_str("Object");
            }
            self.wrappers.insert(wrapper.clone());
            let mut ctor_fns = String::new();
            let prefix = format!("{}_", r.name);
            for f in &ctors {
                let method = f.name.strip_prefix(&prefix).unwrap_or(&f.name);
                let w = ctor_wrap(&opts.wraps, &f.name);
                let plan = match self.plan(f, 1, &w, "lib") {
                    Ok(p) => p,
                    Err(why) => {
                        let _ =
                            writeln!(ctor_fns, "    // `{}`: annotations ignored: {why}", f.name);
                        match self.plan(f, 1, &Wrap::default(), "lib") {
                            Ok(p) => p,
                            Err(_) => continue,
                        }
                    }
                };
                let (params, setup) = (&plan.params, &plan.setup);
                let args: String = plan.args.iter().map(|a| format!(", {a}")).collect();
                let safe = w.safe
                    || opts
                        .safe
                        .iter()
                        .chain(&opts.safe_handle)
                        .any(|p| glob(p, &f.name));
                let (qual, safety_doc) = if safe {
                    ("", "")
                } else {
                    (
                        "unsafe ",
                        "    ///\n    /// # Safety\n    ///\n    /// Same as calling the constructor.\n",
                    )
                };
                let _ = writeln!(
                    ctor_fns,
                    "    /// Allocates and constructs an object with [`{0}`]({lib}::{0}).\n\
                     {safety_doc}    \
                     #[allow(clippy::too_many_arguments)]\n    \
                     pub {qual}fn {1}(lib: &'lib {lib}{params}) -> Self {{\n\
                     {setup}        \
                         let storage = ::dlsym::__private::ObjectStorage::<{ty}>::new();\n        \
                         // SAFETY: `storage` is uninitialized memory for one object; if the\n        \
                         // constructor unwinds, dropping `storage` frees it.\n        \
                         unsafe {{ lib.{0}(storage.as_ptr(){args}) }};\n        \
                         Self {{\n            \
                             raw: storage.into_raw(),\n            \
                             lib,\n        \
                         }}\n    \
                     }}\n",
                    ident(&f.name),
                    ident(method),
                );
            }
            let _ = writeln!(
                self.out,
                "\n/// An owned [`{ty}`] object: allocated by Rust, constructed in place, and\n\
                 /// destroyed with [`{dtor}`]({lib}::{dtor}) and freed when dropped.\n\
                 ///\n\
                 /// The object never moves (C++ objects may point to themselves), and it\n\
                 /// borrows the [`{lib}`] it came from, so it cannot outlive the library.\n\
                 pub struct {wrapper}<'lib> {{\n    \
                     raw: *mut {ty},\n    \
                     lib: &'lib {lib},\n\
                 }}\n\n\
                 impl<'lib> {wrapper}<'lib> {{\n\
                 {ctor_fns}    \
                     /// The object's address, valid while `self` lives.\n    \
                     pub fn as_ptr(&self) -> *const {ty} {{\n        \
                         self.raw\n    \
                     }}\n\n    \
                     /// The object's address, valid while `self` lives.\n    \
                     pub fn as_mut_ptr(&mut self) -> *mut {ty} {{\n        \
                         self.raw\n    \
                     }}\n\n    \
                     /// Returns the bindings the object came from.\n    \
                     pub fn library(&self) -> &'lib {lib} {{\n        \
                         self.lib\n    \
                     }}\n\
                 }}\n\n\
                 impl ::core::ops::Drop for {wrapper}<'_> {{\n    \
                     fn drop(&mut self) {{\n        \
                         // SAFETY: the object is live and destroyed exactly once.\n        \
                         unsafe {{ self.lib.{dtor}(self.raw) }};\n        \
                         // SAFETY: the storage came from `ObjectStorage::into_raw`.\n        \
                         unsafe {{ ::dlsym::__private::ObjectStorage::free(self.raw) }};\n    \
                     }}\n\
                 }}\n\n\
                 impl ::core::fmt::Debug for {wrapper}<'_> {{\n    \
                     fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {{\n        \
                         f.debug_tuple(\"{wrapper}\").field(&self.raw).finish()\n    \
                     }}\n\
                 }}",
                dtor = ident(&dtor.name),
            );
            let handle = Owned {
                type_name: r.name.clone(),
                free: dtor.name.clone(),
                constructors: ctors.iter().map(|f| f.name.clone()).collect(),
            };
            self.handle_methods(header, &handle, &wrapper, opts);
        }
    }

    /// Whether a parameter of type `ty` takes an `owned` handle: `Some(true)`
    /// for `const T *`, `Some(false)` for `T *` or a pointer typedef.
    pub(super) fn handle_param(&self, ty: &Type, type_name: &str) -> Option<bool> {
        match ty {
            Type::Pointer { pointee, is_const } if **pointee == Type::Named(type_name.into()) => {
                Some(*is_const)
            }
            Type::Named(n)
                if n == type_name && matches!(self.resolve(ty), Type::Pointer { .. }) =>
            {
                Some(false)
            }
            _ => None,
        }
    }

    /// Emits methods on an owned handle's wrapper for every function taking
    /// the handle as its first argument: `demo_handle_get(h)` becomes
    /// `h.get()` (the `{type}_` prefix is dropped when that leaves a free
    /// name), `gzwrite(f, ..)` becomes `f.gzwrite(..)`.
    fn handle_methods(&mut self, header: &Header, o: &Owned, wrapper: &str, opts: &Options) {
        const RESERVED: &[&str] = &[
            "from_raw",
            "as_raw",
            "into_raw",
            "as_ptr",
            "as_mut_ptr",
            "new",
            "library",
            "drop",
            "fmt",
        ];
        let candidates: Vec<(&Function, bool)> = header
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Function(f)
                    if !f.variadic && f.name != o.free && !o.constructors.contains(&f.name) =>
                {
                    let first = f.params.first()?;
                    Some((f, self.handle_param(&first.ty, &o.type_name)?))
                }
                _ => None,
            })
            .collect();
        let prefix = format!("{}_", o.type_name);
        let short: Vec<Option<&str>> = candidates
            .iter()
            .map(|(f, _)| {
                f.name
                    .strip_prefix(&prefix)
                    .filter(|s| !s.is_empty() && !s.starts_with(|c: char| c.is_ascii_digit()))
            })
            .collect();
        let mut used: HashSet<&str> = RESERVED.iter().copied().collect();
        let mut methods = String::new();
        for (i, (f, is_const)) in candidates.iter().enumerate() {
            // Short names that clash with another function's name (full or
            // short) or a wrapper method keep the full name.
            let name = match short[i] {
                Some(s)
                    if !used.contains(s)
                        && !candidates.iter().any(|(g, _)| g.name == s)
                        && short.iter().filter(|t| **t == Some(s)).count() == 1 =>
                {
                    s
                }
                _ => f.name.as_str(),
            };
            if !used.insert(name) {
                continue;
            }
            let w = Wrap::find(&opts.wraps, &f.name).unwrap_or_default();
            let plan = match self.plan(f, 1, &w, "self.lib") {
                Ok(p) => p,
                Err(why) => {
                    let _ = writeln!(methods, "    // `{name}`: annotations ignored: {why}");
                    match self.plan(f, 1, &Wrap::default(), "self.lib") {
                        Ok(p) => p,
                        Err(_) => continue,
                    }
                }
            };
            let optional = opts.optional.iter().any(|p| glob(p, &f.name));
            let ret = Self::wrapper_ret(&plan, optional);
            let call = format!(
                "self.lib.{}(self.raw{})",
                ident(&f.name),
                plan.args
                    .iter()
                    .map(|a| format!(", {a}"))
                    .collect::<String>()
            );
            let params = &plan.params;
            let receiver = if *is_const { "&self" } else { "&mut self" };
            let _ = writeln!(
                methods,
                "    /// Calls [`{0}`]({1}::{0}) on this handle.",
                ident(&f.name),
                ident(&opts.struct_name)
            );
            let raw_safe = opts.safe.iter().any(|p| glob(p, &f.name));
            if raw_safe || w.safe || opts.safe_handle.iter().any(|p| glob(p, &f.name)) {
                let body = Self::wrapper_body(&plan, &call, optional, !raw_safe);
                let _ = writeln!(
                    methods,
                    "    #[allow(clippy::too_many_arguments)]\n    \
                         pub fn {}({receiver}{params}){ret} {{\n{body}    }}\n",
                    ident(name)
                );
            } else {
                let body = Self::wrapper_body(&plan, &call, optional, true);
                let _ = writeln!(
                    methods,
                    "    ///\n    /// # Safety\n    ///\n    \
                         /// Same as calling `{0}` with the handle, which must not release it.\n    \
                         #[allow(clippy::too_many_arguments)]\n    \
                         pub unsafe fn {1}({receiver}{params}){ret} {{\n{body}    }}\n",
                    f.name,
                    ident(name)
                );
            }
        }
        if !methods.is_empty() {
            let _ = write!(
                self.out,
                "\nimpl {wrapper}<'_> {{\n{}}}\n",
                methods.trim_end_matches('\n').to_owned() + "\n"
            );
        }
    }
}

/// The parameter annotations of `name`'s wrap specs, for constructors
/// (whose return value is the new object).
fn ctor_wrap(wraps: &[Wrap], name: &str) -> Wrap {
    let mut w = Wrap::find(wraps, name).unwrap_or_default();
    w.ret = None;
    w.outs.clear();
    w
}
