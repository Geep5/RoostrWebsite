//! Builds the Odin engine (glonOdin `native/`) as a static library for the
//! target.
//!
//! The browser build links nothing: it loads the site's `engine.wasm` at run
//! time (see `src/web.rs`).
//!
//! | Variable | Default | Meaning |
//! |---|---|---|
//! | `GLON_ODIN_DIR` | `<RoostrWebsite>/../glonOdin` | Engine sources |
//! | `ODIN` | `odin` | Compiler |
//! | `MACOSX_DEPLOYMENT_TARGET` | `14.0` | macOS minimum |
//! | `IPHONEOS_DEPLOYMENT_TARGET` | `17.0` | iOS minimum |

use std::env;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Exports the native ABI must provide.
const EXPORTS: [&str; 7] = [
    "core_abi_version",
    "core_init",
    "core_reserve",
    "core_execute",
    "core_response_pointer",
    "core_response_length",
    "core_reset",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for var in [
        "GLON_ODIN_DIR",
        "ODIN",
        "MACOSX_DEPLOYMENT_TARGET",
        "IPHONEOS_DEPLOYMENT_TARGET",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root = match env::var_os("GLON_ODIN_DIR") {
        Some(dir) => PathBuf::from(dir),
        // app/crates/roostr-engine, in RoostrWebsite, whose sibling is glonOdin.
        None => manifest_dir.join("../../../../glonOdin"),
    };
    let found = root.canonicalize();
    if env::var("CARGO_CFG_TARGET_FAMILY")
        .is_ok_and(|family| family.split(',').any(|f| f == "wasm"))
    {
        // Nothing to link; the browser smoke test still reads the fixtures.
        if let Ok(root) = found {
            println!("cargo:rustc-env=GLON_ODIN_ROOT={}", root.display());
        }
        return;
    }
    let root = found.unwrap_or_else(|_| {
        panic!(
            "roostr-engine: glonOdin sources not found at {}. Clone glonOdin beside RoostrWebsite or set GLON_ODIN_DIR.",
            root.display()
        )
    });

    for directory in ["abi", "core", "native"] {
        println!("cargo:rerun-if-changed={}", root.join(directory).display());
    }
    let compiler = env::var("ODIN").unwrap_or_else(|_| "odin".into());

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let library = out_dir.join("libglon.a");
    let mut args = vec![
        "build".to_string(),
        root.join("native").display().to_string(),
        "-build-mode:static".into(),
    ];
    args.extend(target_args());
    args.extend([
        "-o:speed".into(),
        "-no-entry-point".into(),
        format!("-out:{}", library.display()),
    ]);
    let status = Command::new(&compiler)
        .args(&args)
        .status()
        .unwrap_or_else(|error| missing_compiler(&compiler, &error));
    assert!(
        status.success(),
        "roostr-engine: `{compiler} {}` failed ({status})",
        args.join(" ")
    );
    check_exports(&library);

    // The parity tests read glonOdin's fixtures from the same tree.
    println!("cargo:rustc-env=GLON_ODIN_ROOT={}", root.display());
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=glon");
}

/// `odin build -target:…` flags for the Cargo target.
fn target_args() -> Vec<String> {
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let abi = env::var("CARGO_CFG_TARGET_ABI").unwrap_or_default();
    let odin_arch = match arch.as_str() {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        other => panic!("roostr-engine: no Odin target for architecture {other}"),
    };
    match os.as_str() {
        "macos" => vec![
            format!("-target:darwin_{odin_arch}"),
            format!(
                "-minimum-os-version:{}",
                env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "14.0".into())
            ),
        ],
        "ios" => vec![
            format!("-target:darwin_{odin_arch}"),
            if abi == "sim" || arch == "x86_64" {
                "-subtarget:iphonesimulator".into()
            } else {
                "-subtarget:iphone".into()
            },
            format!(
                "-minimum-os-version:{}",
                env::var("IPHONEOS_DEPLOYMENT_TARGET").unwrap_or_else(|_| "17.0".into())
            ),
        ],
        "linux" => vec![format!("-target:linux_{odin_arch}")],
        other => panic!("roostr-engine: no Odin target for OS {other}"),
    }
}

fn missing_compiler(compiler: &str, error: &std::io::Error) -> ! {
    if error.kind() == ErrorKind::NotFound {
        panic!(
            "roostr-engine: the Odin compiler `{compiler}` is not installed. The native engine is built from glonOdin with Odin (https://odin-lang.org/docs/install/); install it or set ODIN to its path."
        );
    }
    panic!("roostr-engine: cannot run `{compiler}`: {error}");
}

/// Fails the build early when the library lacks an ABI export
/// (`nm -g`); skipped when `nm` is unavailable.
fn check_exports(library: &Path) {
    let Ok(output) = Command::new("nm").arg("-g").arg(library).output() else {
        return;
    };
    if !output.status.success() {
        return;
    }
    let symbols = String::from_utf8_lossy(&output.stdout);
    for name in EXPORTS {
        let present = symbols.lines().any(|line| {
            line.contains(" T ")
                && (line.ends_with(&format!(" _{name}")) || line.ends_with(&format!(" {name}")))
        });
        assert!(
            present,
            "roostr-engine: {} lacks export {name}",
            library.display()
        );
    }
}
