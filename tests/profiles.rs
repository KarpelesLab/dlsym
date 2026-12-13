//! Exercise the public profile APIs with portable, self-contained declarations.

#![cfg(feature = "codegen")]

use std::path::Path;
use std::process::Command;

use dlsym::codegen::{Builder, parse, profile::Profile};

const HEADER: &str = r#"
    typedef struct sqlite3 sqlite3;
    int sqlite3_open(const char *filename, sqlite3 **ppDb);
    int sqlite3_close(sqlite3 *db);
    int sqlite3_close_v2(sqlite3 *db);
    const char *sqlite3_libversion(void);

    typedef struct gzFile_s *gzFile;
    gzFile gzopen(const char *path, const char *mode);
    int gzread(gzFile file, void *buf, unsigned len);
    int gzwrite(gzFile file, const void *buf, unsigned len);
    int gzclose(gzFile file);

    typedef void CURL;
    typedef enum { CURLE_OK = 0 } CURLcode;
    CURL *curl_easy_init(void);
    CURLcode curl_easy_perform(CURL *curl);
    void curl_easy_cleanup(CURL *curl);
    const char *curl_easy_strerror(CURLcode error);
"#;

#[test]
fn profiles_compose_and_explicit_options_take_precedence() {
    let header = Path::new(env!("CARGO_TARGET_TMPDIR")).join("profiles.h");
    std::fs::write(&header, HEADER).unwrap();
    let builder = Builder::new()
        .header(&header)
        .owned("sqlite3", "sqlite3_close_v2", [] as [&str; 0])
        .profile(Profile::Sqlite)
        .profile(Profile::Curl)
        .profile(Profile::Zlib)
        .profile(Profile::Zlib)
        .wrap("gzread:slice=buf/len");
    let generated = match builder.generate() {
        Err(parse::Error::LibClang(e))
            if !std::env::var("DLSYM_REQUIRE_E2E").is_ok_and(|s| !s.is_empty() && s != "0") =>
        {
            eprintln!("skipping annotation profile test: {e}");
            return;
        }
        result => result.unwrap(),
    };
    assert!(generated.warnings.is_empty(), "{:?}", generated.warnings);

    let output = Command::new(env!("CARGO_BIN_EXE_dlsym-gen"))
        .arg(&header)
        .args(["--profile", "sqlite3", "--profile", "libcurl"])
        .args(["--wrap", "gzread:slice=buf/len", "--profile", "zlib"])
        .args(["--owned", "sqlite3=sqlite3_close_v2"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let cli = String::from_utf8(output.stdout).unwrap();

    for code in [&generated.code, &cli] {
        for needle in [
            "pub unsafe fn sqlite3_open_rs(&self, filename: &::core::ffi::CStr)",
            "Result<Sqlite3<'_>, ::core::ffi::c_int>",
            "this.lib.sqlite3_close_v2(this.raw)",
            "pub unsafe fn sqlite3_libversion_rs(",
            "pub unsafe fn gzopen_owned(",
            "pub unsafe fn gzread(&mut self, buf: &mut [u8]) -> ::core::ffi::c_int",
            "pub unsafe fn gzwrite(&mut self, buf: &[u8])",
            "pub unsafe fn curl_easy_init_owned(",
            "pub unsafe fn curl_easy_perform(&mut self) -> ::core::result::Result<(), CURLcode>",
            "pub unsafe fn curl_easy_strerror_rs(",
        ] {
            assert!(code.contains(needle), "missing {needle:?}");
        }
        assert!(!code.contains("this.lib.sqlite3_close(this.raw)"));
    }

    let filtered = Builder::new()
        .header(header)
        .profile(Profile::Sqlite)
        .profile(Profile::Zlib)
        .allow("sqlite3_open")
        .generate()
        .unwrap();
    assert!(!filtered.code.contains("fn sqlite3_open_rs("));
    assert!(
        filtered
            .warnings
            .iter()
            .any(|w| w.contains("sqlite3_close"))
    );
    assert!(!filtered.warnings.iter().any(|w| w.contains("gzopen")));
}
