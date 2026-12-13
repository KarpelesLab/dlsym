//! Per-target input selection. Each translation unit is parsed independently.

use std::path::PathBuf;

use super::{Builder, Generated, emit, parse};

/// Settings for one Rust target triple in [`Builder::target`].
///
/// Target headers and library names replace their respective common lists
/// when specified. Extra include directories and Clang arguments are appended.
/// A bare triple uses all the common settings.
///
/// ```no_run
/// use dlsym::codegen::{Builder, Target};
/// let generated = Builder::new()
///     .header("api.h")
///     .target(Target::new("x86_64-unknown-linux-gnu").library_name("libapi.so"))
///     .target(Target::new("aarch64-apple-darwin")
///         .header("mac/api.h").sysroot("MacOSX.sdk").library_name("libapi.dylib"))
///     .generate()?;
/// # Ok::<(), dlsym::codegen::parse::Error>(())
/// ```
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Target {
    /// Rust target triple.
    pub triple: String,
    /// Replacement input headers.
    pub headers: Vec<PathBuf>,
    /// Additional header selection directories.
    pub header_dirs: Vec<PathBuf>,
    /// Clang sysroot for this target.
    pub sysroot: Option<PathBuf>,
    /// Extra Clang options such as `-I` and `-D`.
    pub clang_args: Vec<String>,
    /// Replacement candidates for `open_default`.
    pub library_names: Vec<String>,
}

impl<S: Into<String>> From<S> for Target {
    fn from(triple: S) -> Self {
        Self::new(triple)
    }
}

impl Target {
    /// Create a target with the builder's common settings.
    pub fn new(triple: impl Into<String>) -> Self {
        Self {
            triple: triple.into(),
            headers: Vec::new(),
            header_dirs: Vec::new(),
            sysroot: None,
            clang_args: Vec::new(),
            library_names: Vec::new(),
        }
    }

    /// Add an input header specific to this target.
    pub fn header(mut self, path: impl Into<PathBuf>) -> Self {
        self.headers.push(path.into());
        self
    }

    /// Include declarations from this directory for this target.
    pub fn header_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.header_dirs.push(path.into());
        self
    }

    /// Supply the target SDK or sysroot for Clang.
    pub fn sysroot(mut self, path: impl Into<PathBuf>) -> Self {
        self.sysroot = Some(path.into());
        self
    }

    /// Add a Clang argument specific to this target.
    pub fn clang_arg(mut self, arg: impl Into<String>) -> Self {
        self.clang_args.push(arg.into());
        self
    }

    /// Add a library name specific to this target.
    pub fn library_name(mut self, name: impl Into<String>) -> Self {
        self.library_names.push(name.into());
        self
    }

    fn parse(&self, builder: &Builder) -> Result<(parse::Parsed, emit::Options), parse::Error> {
        let mut input = builder.parse.clone();
        let mut output = builder.emit.clone();
        input.target = Some(self.triple.clone());
        if !self.headers.is_empty() {
            input.headers.clone_from(&self.headers);
        }
        if input.headers.is_empty() {
            return Err(parse::Error::Parse(format!(
                "missing header for {}",
                self.triple
            )));
        }
        input.header_dirs.extend_from_slice(&self.header_dirs);
        if let Some(root) = &self.sysroot {
            // -isysroot also prevents auto-discovery of the host SDK on macOS.
            input.clang_args.push("-isysroot".into());
            input.clang_args.push(root.display().to_string());
            input
                .clang_args
                .push(format!("--sysroot={}", root.display()));
        }
        input.clang_args.extend_from_slice(&self.clang_args);
        if !self.library_names.is_empty() {
            output.library_names.clone_from(&self.library_names);
        }
        let parsed = parse::parse(&input).map_err(|e| match e {
            parse::Error::LibClang(_) => e,
            parse::Error::Diagnostics(lines) => parse::Error::Diagnostics(
                lines
                    .into_iter()
                    .map(|l| format!("[{}] {l}", self.triple))
                    .collect(),
            ),
            parse::Error::Parse(msg) => parse::Error::Parse(format!("[{}] {msg}", self.triple)),
        })?;
        Ok((parsed, output))
    }
}

pub(super) fn generate(builder: &Builder) -> Result<Generated, parse::Error> {
    let mut units = Vec::new();
    if builder.targets.is_empty() {
        units.push((parse::parse(&builder.parse)?, builder.emit.clone()));
    } else {
        for target in &builder.targets {
            units.push(target.parse(builder)?);
        }
    }
    // Resolve a potential type/struct collision once across the union of all
    // declarations. This keeps the public name stable across configurations.
    let mut name = builder.emit.struct_name.clone();
    while units.iter().any(|(parsed, _)| {
        parsed
            .header
            .items
            .iter()
            .any(|item| item.type_name() == Some(&name))
    }) {
        name.push_str("Lib");
    }
    for (parsed, opts) in &mut units {
        opts.struct_name.clone_from(&name);
        for profile in &builder.profiles {
            profile.apply_present(&parsed.header, opts);
        }
    }
    if units.len() == 1 {
        let (parsed, opts) = units.pop().unwrap();
        return Ok(parsed.generate(opts, builder.probe));
    }
    emit::multi::generate(units, builder.probe)
}
