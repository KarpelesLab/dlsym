//! Force concrete by-value specializations to be instantiated in the same
//! clang translation unit used to lower them. Ordinary function declarations
//! can legally mention incomplete types, leaving no fields to inspect.

use std::fmt::Write;

use super::{Ctx, Cursor, UMBRELLA, clang};

const ALIAS: &str = "__dlsym_gen_template_";
const TRAITS: &str = "__dlsym_gen_traits_";

#[derive(Default)]
pub(super) struct Probes {
    // Canonical declaration USR and qualified C++ type spelling.
    types: Vec<(String, String)>,
    rounds: usize,
}

impl Probes {
    pub(super) fn extend(&mut self, umbrella: &str, ctx: &mut Ctx<'_, '_>) -> Option<String> {
        if ctx.template_requests.is_empty() {
            return None;
        }
        // Discovering a field can require a nested specialization. Bound
        // reparses even for recursively instantiated or incomplete types.
        if self.rounds >= 4 {
            ctx.warn("skipped deeply nested C++ template specializations".into());
            return None;
        }
        self.rounds += 1;
        self.types
            .extend(std::mem::take(&mut ctx.template_requests));
        let mut source = umbrella.to_owned();
        for (i, (_, ty)) in self.types.iter().enumerate() {
            let alias = format!("{ALIAS}{i}");
            let _ = writeln!(
                source,
                "typedef {ty} {alias};\n\
                 static const int {TRAITS}{i} = __is_standard_layout({alias}) && \
                 __is_trivially_copyable({alias}) && \
                 __is_trivially_constructible({alias}, const {alias}&) && \
                 __is_trivially_destructible({alias});"
            );
        }
        Some(source)
    }

    pub(super) fn read(&self, top: &[Cursor<'_>], ctx: &mut Ctx<'_, '_>) {
        if self.types.is_empty() {
            return;
        }
        let mut aliases = vec![None; self.types.len()];
        let mut traits = vec![false; self.types.len()];
        for &c in top {
            if !matches!(c.kind(), clang::TYPEDEF_DECL | clang::VAR_DECL)
                || c.location().file != UMBRELLA
            {
                continue;
            }
            let name = c.spelling();
            let index = |prefix| name.strip_prefix(prefix)?.parse::<usize>().ok();
            if let Some(i) = index(ALIAS)
                && c.kind() == clang::TYPEDEF_DECL
                && let Some(slot) = aliases.get_mut(i)
            {
                *slot = Some(c.typedef_underlying().canonical());
            }
            if let Some(i) = index(TRAITS)
                && c.kind() == clang::VAR_DECL
                && let Some(slot) = traits.get_mut(i)
            {
                *slot = matches!(c.evaluate(), Some(clang::Evaluated::Int(1)));
            }
        }
        for (i, (usr, name)) in self.types.iter().enumerate() {
            // In particular, never accept a malformed probe whose spelling
            // resolved to a different type after macro expansion.
            let verified = traits[i]
                && aliases[i].is_some_and(|ty| {
                    let decl = ty.declaration();
                    ty.kind() == clang::TYPE_RECORD
                        && decl.canonical().usr() == *usr
                        && (ctx.itanium || ty.is_pod())
                        && ty.size().is_some_and(|s| s > 0)
                        && ty.align().is_some()
                        && decl.definition().is_some()
                        && decl.specialized_template().is_some_and(|template| {
                            // Standard layout can include empty base classes.
                            // Do not silently omit them from the Rust ABI.
                            [decl, template].into_iter().all(|c| {
                                c.definition()
                                    .unwrap_or(c)
                                    .children()
                                    .iter()
                                    .all(|child| child.kind() != clang::CXX_BASE_SPECIFIER)
                            })
                        })
                });
            if !verified {
                ctx.warn(format!(
                    "cannot verify C-compatible template layout for `{name}`"
                ));
            }
            ctx.trivial.insert(usr.clone(), verified);
        }
    }
}
