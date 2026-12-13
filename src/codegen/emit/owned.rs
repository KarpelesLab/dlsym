//! Ownership wrappers for C handles and C++ objects.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use super::wrap::Plan;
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
            let ty = &o.type_name;
            if opts
                .owned
                .iter()
                .filter(|other| other.type_name == *ty)
                .count()
                > 1
            {
                self.warn(format!("skipped owned `{ty}`: multiple owner declarations"));
                continue;
            }
            let Some(free) = header.items.iter().find_map(|i| match i {
                Item::Function(f) if f.name == o.free => Some(f),
                _ => None,
            }) else {
                self.warn(format!("skipped owned `{ty}`: no function `{}`", o.free));
                continue;
            };
            if opts.optional.iter().any(|p| glob(p, &o.free)) {
                self.warn(format!(
                    "skipped owned `{ty}`: release function `{}` is optional",
                    o.free
                ));
                continue;
            }
            if free.variadic
                || !matches!(free.params.as_slice(), [p] if self.handle_param(&p.ty, ty).is_some())
            {
                self.warn(format!(
                    "skipped owned `{ty}`: `{}` must accept a single `{ty}` handle",
                    o.free
                ));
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
        let mut method_names: HashSet<String> = header
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Function(f) => Some(ident(&f.name)),
                Item::Var(v) => Some(ident(&v.name)),
                Item::MacroFn(m) => Some(ident(&m.name)),
                _ => None,
            })
            .collect();
        let lib = ident(&opts.struct_name);
        let mut ctor_methods = String::new();
        for o in &opts.owned {
            let Some(wrapper) = self.owned_wrappers.get(&o.type_name).cloned() else {
                continue;
            };
            // Only owners validated by `owned_names` get a wrapper.
            let free = functions[o.free.as_str()];
            let raw = rust_type(&free.params[0].ty);
            let release = |owner: &str| {
                let call = format!("{owner}.lib.{}({owner}.raw)", ident(&free.name));
                if opts.safe.iter().any(|p| glob(p, &free.name)) {
                    call
                } else {
                    format!("unsafe {{ {call} }}")
                }
            };
            let ret = match &free.ret {
                Type::Void => String::new(),
                ty => format!(" -> {}", rust_type(ty)),
            };
            let _ = writeln!(
                self.out,
                "\n/// An owned `{ty}` handle, released with `{free}` when dropped.\n\
                 ///\n\
                 /// It borrows the [`{lib}`] it came from, so it cannot outlive the library.\n\
                 /// Drop ignores the release result. Use [`Self::close`] to inspect it.\n\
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
                     /// Calls `{free}` once and returns its result. This consumes the owner\n    \
                     /// even on failure. For APIs that require a retry on failure, take\n    \
                     /// responsibility for the handle with [`Self::into_raw`] instead.\n    \
                     pub fn close(self){ret} {{\n        \
                         let this = ::core::mem::ManuallyDrop::new(self);\n        \
                         // SAFETY: the handle is live and Drop will not run.\n        \
                         {close_call}\n    \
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
                         // SAFETY: `self` owns the handle and attempts cleanup once.\n        \
                         let _ = {drop_call};\n    \
                     }}\n\
                 }}\n\n\
                 impl ::core::fmt::Debug for {wrapper}<'_> {{\n    \
                     fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {{\n        \
                         f.debug_tuple(\"{wrapper}\").field(&(self.raw as *const ::core::ffi::c_void)).finish()\n    \
                     }}\n\
                 }}",
                ty = o.type_name,
                free = o.free,
                close_call = release("this"),
                drop_call = release("self"),
            );
            self.handle_methods(header, o, &wrapper, opts);
            for ctor in &o.constructors {
                let Some(f) = functions.get(ctor.as_str()) else {
                    self.warn(format!("skipped constructor `{ctor}`: no such function"));
                    continue;
                };
                if rust_type(&f.ret) != raw {
                    self.warn(format!(
                        "skipped constructor `{ctor}`: does not return a `{}`",
                        o.type_name
                    ));
                    continue;
                }
                let Some((plan, safe)) = self.ctor_plan(f, 0, opts, "self") else {
                    continue;
                };
                let method = format!("{ctor}_owned");
                if !method_names.insert(method.clone()) {
                    self.warn(format!(
                        "skipped constructor `{ctor}`: `{method}` already exists"
                    ));
                    continue;
                }
                let mut call = format!("self.{}({})", ident(ctor), plan.args.join(", "));
                if opts.optional.iter().any(|p| glob(p, ctor)) {
                    call = plan.unwrap_optional(call);
                }
                let ret = plan.result_type(format!("::core::option::Option<{wrapper}<'_>>"));
                let result =
                    plan.success(format!("unsafe {{ {wrapper}::from_raw(self, {call}) }}"));
                let callback_doc = plan.callback_doc();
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
                     {safety_doc}{callback_doc}    \
                     #[allow(clippy::too_many_arguments)]\n    \
                     pub {qual}fn {method}(&self{}) -> {ret} {{\n\
                     {setup}        \
                         // SAFETY: `{ctor}` returns a new handle owned by the caller.\n        \
                         {result}\n    \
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

    /// Dynamic calls have no entry in library! and need no exported symbol.
    /// The signature includes the receiver so that both ordinary functions
    /// and adjustment thunks receive the original base-subobject address.
    fn virtual_methods(&mut self, header: &Header, opts: &Options) {
        let mut methods = String::new();
        for item in &header.items {
            let Item::VirtualMethod { function: f, slot } = item else {
                continue;
            };
            let name = ident(&f.name);
            if opts.safe.iter().any(|p| glob(p, &f.name)) {
                self.warn(format!(
                    "ignored safe annotation for virtual `{name}`: the receiver must be valid"
                ));
            }
            if opts.optional.iter().any(|p| glob(p, &f.name)) {
                self.warn(format!(
                    "ignored optional annotation for virtual `{name}`: no symbol is loaded"
                ));
            }
            let mut params = String::new();
            let mut args = Vec::new();
            let mut types = Vec::new();
            let mut used = HashSet::from([
                "__table".to_owned(),
                "__entry".to_owned(),
                "__method".to_owned(),
            ]);
            for (i, p) in f.params.iter().enumerate() {
                let ty = rust_type(&p.ty);
                let mut arg = p
                    .name
                    .as_deref()
                    .map(ident)
                    .unwrap_or_else(|| format!("arg{i}"));
                while !used.insert(arg.clone()) {
                    arg.push('_');
                }
                let _ = write!(params, ", {arg}: {ty}");
                args.push(arg);
                types.push(ty);
            }
            let args = args.join(", ");
            let ret = rust_type(&f.ret);
            let abi = f.abi.as_str();
            let signature = format!("unsafe extern \"{abi}\" fn({}) -> {ret}", types.join(", "));
            let _ = writeln!(
                methods,
                "    /// Calls virtual method `{name}` through vtable slot {slot}.\n    \
                 ///\n    \
                 /// # Safety\n    \
                 ///\n    \
                 /// `this` must point to a live, fully constructed receiver of the declared\n    \
                 /// type, or that base subobject of a derived instance. Its library must\n    \
                 /// remain loaded and use the same Itanium ABI with absolute vtable entries.\n    \
                 /// Uphold the selected implementation's argument and aliasing requirements.\n    \
                 #[allow(clippy::too_many_arguments)]\n    \
                 pub unsafe fn {name}(&self{params}) -> ::dlsym::Result<{ret}> {{\n        \
                     // SAFETY: the primary vptr is at offset zero, even for a packed class.\n        \
                     let __table = unsafe {{ this.cast::<*const {signature}>().read_unaligned() }};\n        \
                     // SAFETY: the receiver's vtable contains this signature at the declared slot.\n        \
                     let __entry = unsafe {{ __table.add({slot}).read() }};\n        \
                     // SAFETY: the implementation belongs to the live foreign library.\n        \
                     let __method = unsafe {{ ::dlsym::Bindings::library(self).wrap(__entry) }}?;\n        \
                     // SAFETY: the caller upholds the selected method's preconditions.\n        \
                     ::core::result::Result::Ok(unsafe {{ __method.call(({args},)) }})\n    \
                 }}\n"
            );
        }
        if !methods.is_empty() {
            let _ = writeln!(
                self.out,
                "\nimpl {} {{\n{methods}}}",
                ident(&opts.struct_name)
            );
        }
    }

    /// Emits RAII wrappers for C++ classes with a bound destructor and
    /// constructors: the object is allocated by Rust, constructed in place,
    /// never moved, and destroyed and freed when the wrapper is dropped.
    pub(super) fn objects(&mut self, header: &Header, opts: &Options) {
        self.virtual_methods(header, opts);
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
                let Some((plan, safe)) = self.ctor_plan(f, 1, opts, "lib") else {
                    continue;
                };
                let (params, setup) = (&plan.params, &plan.setup);
                let args: String = plan.args.iter().map(|a| format!(", {a}")).collect();
                let ret = plan.result_type("Self".into());
                let result = plan.success(
                    "Self {\n            raw: storage.into_raw(),\n            lib,\n        }"
                        .into(),
                );
                let callback_doc = plan.callback_doc();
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
                     {safety_doc}{callback_doc}    \
                     #[allow(clippy::too_many_arguments)]\n    \
                     pub {qual}fn {1}(lib: &'lib {lib}{params}) -> {ret} {{\n\
                     {setup}        \
                         let storage = ::dlsym::__private::ObjectStorage::<{ty}>::new();\n        \
                         // SAFETY: `storage` is uninitialized memory for one object; if the\n        \
                         // constructor unwinds, dropping `storage` frees it.\n        \
                         unsafe {{ lib.{0}(storage.as_ptr(){args}) }};\n        \
                         {result}\n    \
                     }}\n",
                    ident(&f.name),
                    ident(method),
                );
            }
            if ctor_fns.is_empty() {
                continue;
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
                         // SAFETY: the storage came from `ObjectStorage::into_raw`.\n        \
                         // Keep it guarded in case the destructor unwinds.\n        \
                         let _storage = unsafe {{ ::dlsym::__private::ObjectStorage::from_raw(self.raw) }};\n        \
                         // SAFETY: the object is live and destroyed exactly once.\n        \
                         unsafe {{ self.lib.{dtor}(self.raw) }};\n    \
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

    /// Constructors return the owner, so only parameter conversions apply.
    /// Discard a failed plan together with any promise about its safety.
    fn ctor_plan(
        &mut self,
        f: &Function,
        skip: usize,
        opts: &Options,
        lib: &str,
    ) -> Option<(Plan, bool)> {
        if f.variadic {
            self.warn(format!("skipped constructor `{}`: variadic", f.name));
            return None;
        }
        let w = Wrap::find(&opts.wraps, &f.name).unwrap_or_default();
        if w.ret.is_some() || !w.outs.is_empty() {
            self.warn(format!(
                "skipped constructor `{}`: out= and ret= are unsupported on constructors",
                f.name
            ));
            return None;
        }
        match self.plan(f, skip, &w, opts, lib) {
            Ok(plan) => {
                let safe = w.safe
                    || opts.safe.iter().any(|p| glob(p, &f.name))
                    || skip == 1 && opts.safe_handle.iter().any(|p| glob(p, &f.name));
                let safe = safe && !plan.callbacks;
                Some((plan, safe))
            }
            Err(why) => {
                self.warn(format!("skipped constructor `{}`: {why}", f.name));
                None
            }
        }
    }

    /// Whether a parameter of type `ty` takes an `owned` handle: `Some(true)`
    /// for `const T *`, `Some(false)` for `T *` or a pointer typedef.
    pub(super) fn handle_param(&self, ty: &Type, type_name: &str) -> Option<bool> {
        match ty {
            Type::Pointer { pointee, is_const }
                if matches!(&**pointee, Type::Named(n) if n == type_name)
                    && !matches!(self.resolve(pointee), Type::Pointer { .. }) =>
            {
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
        let candidates: Vec<(&Function, bool, bool)> = header
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Function(f) | Item::VirtualMethod { function: f, .. }
                    if !f.variadic && f.name != o.free && !o.constructors.contains(&f.name) =>
                {
                    let first = f.params.first()?;
                    Some((
                        f,
                        self.handle_param(&first.ty, &o.type_name)?,
                        matches!(i, Item::VirtualMethod { .. }),
                    ))
                }
                _ => None,
            })
            .collect();
        let prefix = format!("{}_", o.type_name);
        let short: Vec<Option<&str>> = candidates
            .iter()
            .map(|(f, ..)| {
                f.name
                    .strip_prefix(&prefix)
                    .filter(|s| !s.is_empty() && !s.starts_with(|c: char| c.is_ascii_digit()))
            })
            .collect();
        let mut used: HashSet<&str> = RESERVED.iter().copied().collect();
        if self.owned_wrappers.contains_key(&o.type_name) {
            used.insert("close");
        }
        let mut methods = String::new();
        for (i, &(f, is_const, virtual_method)) in candidates.iter().enumerate() {
            // Short names that clash with another function's name (full or
            // short) or a wrapper method keep the full name.
            let name = match short[i] {
                Some(s)
                    if !used.contains(s)
                        && !candidates.iter().any(|(g, ..)| g.name == s)
                        && short.iter().filter(|t| **t == Some(s)).count() == 1 =>
                {
                    s
                }
                _ => f.name.as_str(),
            };
            if !used.insert(name) {
                continue;
            }
            let wrap = Wrap::find(&opts.wraps, &f.name);
            if virtual_method && wrap.is_some() {
                self.warn(format!("skipped method `{wrapper}::{name}`: typed conversions on virtual calls are unsupported"));
                continue;
            }
            let w = wrap.unwrap_or_default();
            let plan = match self.plan(f, 1, &w, opts, "self.lib") {
                Ok(p) => p,
                Err(why) => {
                    self.warn(format!("skipped method `{wrapper}::{name}`: {why}"));
                    continue;
                }
            };
            let optional = !virtual_method && opts.optional.iter().any(|p| glob(p, &f.name));
            let ret = if virtual_method {
                format!(" -> ::dlsym::Result<{}>", rust_type(&f.ret))
            } else {
                Self::wrapper_ret(&plan, optional)
            };
            let call = format!(
                "self.lib.{}(self.raw{})",
                ident(&f.name),
                plan.args
                    .iter()
                    .map(|a| format!(", {a}"))
                    .collect::<String>()
            );
            let params = &plan.params;
            let receiver = if is_const { "&self" } else { "&mut self" };
            let _ = writeln!(
                methods,
                "    /// Calls [`{0}`]({1}::{0}) on this handle.",
                ident(&f.name),
                ident(&opts.struct_name)
            );
            let raw_safe = !virtual_method && opts.safe.iter().any(|p| glob(p, &f.name));
            let body = Self::wrapper_body(&plan, &call, optional, !raw_safe);
            if !plan.callbacks
                && (raw_safe || w.safe || opts.safe_handle.iter().any(|p| glob(p, &f.name)))
            {
                let _ = writeln!(
                    methods,
                    "    #[allow(clippy::too_many_arguments)]\n    \
                         pub fn {}({receiver}{params}){ret} {{\n{body}    }}\n",
                    ident(name)
                );
            } else {
                let callback_doc = plan.callback_doc();
                let _ = writeln!(
                    methods,
                    "    ///\n    /// # Safety\n    ///\n    \
                         /// Same as calling `{0}` with the handle, which must not release it.\n\
                         {callback_doc}    #[allow(clippy::too_many_arguments)]\n    \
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::emit::emit_with_warnings;
    use crate::codegen::ir::Param;

    #[test]
    fn constructor_names_and_shared_lengths() {
        let handle = Type::ptr(Type::Named("widget".into()));
        let param = |name: &str, ty| Param {
            name: Some(name.into()),
            ty,
        };
        let function = |name: &str, params, ret| {
            Item::Function(Function {
                name: name.into(),
                link_name: None,
                params,
                ret,
                variadic: false,
                abi: Default::default(),
                doc: None,
                member: None,
            })
        };
        let header = Header {
            items: vec![
                function("release", vec![param("w", handle.clone())], Type::Void),
                function(
                    "create",
                    vec![
                        param("lib", Type::const_ptr(Type::Int)),
                        param("storage", Type::const_ptr(Type::Int)),
                        param("ret", Type::USize),
                    ],
                    handle,
                ),
            ],
        };
        for (a, b) in [("lib", "storage"), ("storage", "lib")] {
            let opts = Options {
                owned: vec![Owned::new("widget", "release", ["create", "create"])],
                wraps: vec![Wrap::parse(&format!("create:slice={a}/ret,slice={b}/ret")).unwrap()],
                ..Options::default()
            };
            let (code, warnings) = emit_with_warnings(&header, &opts);
            assert_eq!(code.matches("fn create_owned(").count(), 1);
            assert!(
                warnings
                    .iter()
                    .any(|w| w.contains("`create_owned` already exists"))
            );
            // Both the typed wrapper and constructor check the lengths.
            let check = format!("assert_eq!({a}_.len(), {b}_.len(),");
            assert_eq!(code.matches(&check).count(), 2);
            assert!(
                code.contains("self.create(lib_.as_ptr().cast(), storage_.as_ptr().cast(), ret_)")
            );
        }
    }
}
