//! Reusable sets of ownership and wrapper annotations.
//!
//! Select the matching library's headers and library names as usual. The
//! equivalent CLI option is `--profile sqlite`, `--profile zlib` or
//! `--profile curl`. Profiles add no `safe` declarations. Their wrappers
//! retain the foreign API's preconditions, including initialization,
//! threading, callback lifetime and cleanup requirements.
//!
//! ```no_run
//! use dlsym::codegen::{Builder, profile::Profile};
//!
//! let generated = Builder::new()
//!     .header("sqlite3.h")
//!     .library_name("libsqlite3.so.0")
//!     .profile(Profile::Sqlite)
//!     .generate()?;
//! # Ok::<(), dlsym::codegen::parse::Error>(())
//! ```

use std::str::FromStr;

use super::{Builder, emit, ir};

/// Built-in defaults for a library's C API.
///
/// Profiles can be combined. Explicit [`Builder::owned`] declarations
/// replace the default for that handle type, and any matching
/// [`Builder::wrap`] pattern replaces the default for that function.
/// Neither declaration order nor repeating a profile changes the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Profile {
    /// SQLite 3 (`sqlite` or `sqlite3`). Own databases with `sqlite3_close`,
    /// wrap `sqlite3_open`, `sqlite3_open_v2` and `sqlite3_exec`, and borrow
    /// static strings returned by version, source ID and error code queries.
    /// Finalize statements and other dependencies before closing a database.
    Sqlite,
    /// zlib (`zlib`). Own `gzFile` handles returned by `gzopen`, use slices
    /// for `gzread` and `gzwrite`, and borrow the `zlibVersion` string.
    /// Writes retain zlib's byte count, including zero on error.
    Zlib,
    /// libcurl (`curl` or `libcurl`). Own easy handles from `curl_easy_init`,
    /// turn `curl_easy_perform` errors into `Result`, and borrow the
    /// `curl_easy_strerror` string. Manage global initialization separately.
    Curl,
}

impl FromStr for Profile {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "sqlite" | "sqlite3" => Ok(Self::Sqlite),
            "zlib" => Ok(Self::Zlib),
            "curl" | "libcurl" => Ok(Self::Curl),
            _ => Err(format!(
                "unknown profile {name:?}, expected sqlite, zlib or curl"
            )),
        }
    }
}

impl Profile {
    /// Fill in missing annotations on existing low-level emitter options.
    /// Apply after any custom owner and wrapper declarations.
    pub fn apply(self, opts: &mut emit::Options) {
        self.apply_if(opts, |_| true);
    }

    // A target may expose only part of a library, e.g. after `--allow`.
    // Unmatched explicit annotations should still produce diagnostics.
    pub(super) fn apply_present(self, header: &ir::Header, opts: &mut emit::Options) {
        self.apply_if(opts, |name| {
            header
                .items
                .iter()
                .any(|item| matches!(item, ir::Item::Function(f) if f.name == name))
        });
    }

    fn apply_if(self, opts: &mut emit::Options, present: impl Fn(&str) -> bool) {
        let (owner, wraps): (_, &[&str]) = match self {
            Self::Sqlite => (
                "sqlite3=sqlite3_close",
                &[
                    "sqlite3_open:str=filename,out=ppDb,ret=nonzero",
                    "sqlite3_open_v2:str=filename,str?=zVfs,out=ppDb,ret=nonzero",
                    "sqlite3_exec:str=sql,ret=nonzero",
                    "sqlite3_libversion:ret=static-str",
                    "sqlite3_sourceid:ret=static-str",
                    "sqlite3_errstr:ret=static-str",
                ],
            ),
            Self::Zlib => (
                "gzFile=gzclose,gzopen",
                &[
                    "gzopen:str",
                    "gzread:slice=buf/len,ret=negative",
                    "gzwrite:slice=buf/len",
                    "zlibVersion:ret=static-str",
                ],
            ),
            Self::Curl => (
                "CURL=curl_easy_cleanup,curl_easy_init",
                &[
                    "curl_easy_perform:ret=nonzero",
                    "curl_easy_strerror:ret=static-str",
                ],
            ),
        };
        let owner = emit::Owned::parse(owner).expect("valid built-in owner");
        let mut needs_owner = present(&owner.free) || owner.constructors.iter().any(|c| present(c));
        for spec in wraps {
            let wrap = emit::Wrap::parse(spec).expect("valid built-in wrapper");
            if !present(&wrap.pattern) {
                continue;
            }
            // An out-handle also requires a checked release function. Keep
            // that check even if the release was filtered out of the header.
            needs_owner |= !wrap.outs.is_empty();
            if !opts
                .wraps
                .iter()
                .any(|w| emit::glob(&w.pattern, &wrap.pattern))
            {
                opts.wraps.push(wrap);
            }
        }
        if needs_owner && !opts.owned.iter().any(|o| o.type_name == owner.type_name) {
            opts.owned.push(owner);
        }
    }
}

impl Builder {
    /// Add a reusable [`Profile`] of annotation defaults. Explicit
    /// [`owned`](Self::owned) and [`wrap`](Self::wrap) overrides take
    /// precedence even when supplied after this call.
    pub fn profile(mut self, profile: Profile) -> Self {
        if !self.profiles.contains(&profile) {
            self.profiles.push(profile);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_idempotent_and_preserve_explicit_annotations() {
        let mut options = emit::Options::default();
        let owner = emit::Owned::parse("sqlite3=sqlite3_close_v2").unwrap();
        let wrap = emit::Wrap::parse("gz*:str").unwrap();
        options.owned.push(owner.clone());
        options.wraps.push(wrap.clone());
        for name in ["sqlite", "zlib", "curl", "sqlite3", "zlib", "libcurl"] {
            name.parse::<Profile>().unwrap().apply(&mut options);
        }
        assert_eq!(options.owned.len(), 3);
        assert_eq!(options.owned[0], owner);
        assert_eq!(options.wraps[0], wrap);
        assert!(!options.wraps.iter().any(|w| w.pattern == "gzwrite"));
        assert_eq!(options.wraps.len(), 10);
        assert!(options.safe.is_empty() && options.safe_handle.is_empty());
        assert!(options.wraps.iter().all(|w| !w.safe));
        assert!("typo".parse::<Profile>().unwrap_err().contains("typo"));
    }
}
