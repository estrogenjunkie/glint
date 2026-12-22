//! Build step: bakes res/glint.rc (the app icon, manifest, version info) into glint.exe. The manifest is what
//! makes Glint sharp on high-DPI screens (per-monitor v2) and gives it the modern (v6) common
//! controls, which the grey hint in the search bar needs.
//!
//! Two toolchains are supported:
//! - MSVC (what rustup installs on Windows by default): Microsoft's rc.exe from the Windows SDK,
//!   which the Visual Studio Build Tools put on the machine. If rc.exe can't be found, the manifest
//!   is still embedded by the linker; only the icon and version info are left out (with a warning).
//! - GNU / MinGW (cross-building from Linux): windres.
//!
//! A missing resource compiler never stops the build: Glint runs without its icon too.
//!
//! The version lives only in Cargo.toml. res/glint.rc and res/glint.manifest are templates: this
//! step fills in the version (and where the icon and manifest are) and compiles the filled-in copies
//! it writes to OUT_DIR. The copies are written on every target, so the tests can read them.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=res/glint.rc");
    println!("cargo:rerun-if-changed=res/glint.manifest");
    println!("cargo:rerun-if-changed=res/logo/glint.ico");
    println!("cargo:rerun-if-env-changed=RC");
    println!("cargo:rerun-if-env-changed=WINDRES");

    let out = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    let res = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR")).join("res");
    fill_templates(&res, &out);

    // Only Windows builds get resources.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        msvc(&out);
    } else {
        gnu(&out);
    }
}

/// Writes OUT_DIR/glint.rc and OUT_DIR/glint.manifest: the templates in res/ with Cargo.toml's
/// version filled in. Windows wants four plain numbers: MAJOR.MINOR.PATCH and the beta build
/// ("1.0.12-beta.2" is 1,0,12,2), or 0 for a version without one.
fn fill_templates(res: &Path, out: &Path) {
    let version = env::var("CARGO_PKG_VERSION").expect("cargo sets CARGO_PKG_VERSION");
    let part = |name: &str| env::var(name).expect("cargo sets the version parts");
    let build = env::var("CARGO_PKG_VERSION_PRE")
        .ok()
        .and_then(|pre| pre.rsplit('.').next().and_then(|n| n.parse::<u16>().ok()))
        .unwrap_or(0);
    let numbers = [part("CARGO_PKG_VERSION_MAJOR"), part("CARGO_PKG_VERSION_MINOR"), part("CARGO_PKG_VERSION_PATCH"), build.to_string()];
    // Forward slashes: both resource compilers take them, and they need no escaping in an .rc string.
    let slashes = |p: PathBuf| p.display().to_string().replace('\\', "/");
    let fill = |name: &str, pairs: &[(&str, String)]| {
        let mut text = std::fs::read_to_string(res.join(name)).unwrap_or_else(|e| panic!("res/{name}: {e}"));
        for (key, value) in pairs {
            assert!(text.contains(key), "res/{name} has no {key}");
            text = text.replace(key, value);
        }
        assert!(!text.contains("@VERSION") && !text.contains("@ICON@") && !text.contains("@MANIFEST@"), "res/{name}: a @...@ was left unfilled");
        std::fs::write(out.join(name), text).unwrap_or_else(|e| panic!("writing {name} to OUT_DIR: {e}"));
    };
    fill("glint.manifest", &[("@VERSION_4@", numbers.join("."))]);
    fill(
        "glint.rc",
        &[
            ("@VERSION_RC@", numbers.join(",")),
            ("@VERSION@", version),
            ("@ICON@", slashes(res.join("logo").join("glint.ico"))),
            ("@MANIFEST@", slashes(out.join("glint.manifest"))),
        ],
    );
}

/// MinGW: windres turns the .rc into an object file the linker takes like any other.
fn gnu(out: &Path) {
    let obj = out.join("glint_res.o");
    // On a Linux host the MinGW tool is prefixed; on Windows with MinGW it's plain `windres`.
    let windres = env::var("WINDRES").unwrap_or_else(|_| if cfg!(windows) { "windres".into() } else { "x86_64-w64-mingw32-windres".into() });
    let ok = Command::new(&windres)
        .current_dir(out)
        .args(["--input", "glint.rc", "--output-format=coff", "--output"])
        .arg(&obj)
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        println!("cargo:rustc-link-arg-bins={}", obj.display());
    } else {
        println!("cargo:warning=Could not run {windres}: glint.exe is built without its icon and manifest.");
    }
}

/// MSVC: rc.exe makes a .res file, which link.exe takes directly.
fn msvc(out: &Path) {
    let res_file = out.join("glint.res");
    for rc in rc_candidates() {
        let ran = Command::new(&rc).current_dir(out).args(["/nologo", "/fo"]).arg(&res_file).arg("glint.rc").status();
        match ran {
            Ok(s) if s.success() => {
                println!("cargo:rustc-link-arg-bins={}", res_file.display());
                return;
            }
            Ok(_) => println!("cargo:warning={} could not compile glint.rc (from res/glint.rc)", rc.display()),
            Err(_) => {} // not there; try the next one
        }
    }
    // No resource compiler: the linker can still embed the manifest, which matters most.
    println!("cargo:warning=rc.exe (Windows SDK) not found: glint.exe gets its manifest but no icon. Install the Windows SDK, or set RC to rc.exe's path.");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", out.join("glint.manifest").display());
}

/// Where rc.exe may be: $RC, the PATH (a Developer Command Prompt), then the newest Windows 10/11
/// SDK in its usual place.
fn rc_candidates() -> Vec<PathBuf> {
    let mut list = Vec::new();
    if let Ok(rc) = env::var("RC") {
        list.push(PathBuf::from(rc));
    }
    list.push(PathBuf::from("rc.exe"));
    let arch = if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64") { "arm64" } else { "x64" };
    for root in ["ProgramFiles(x86)", "ProgramFiles"].iter().filter_map(|v| env::var(v).ok()) {
        let bin = Path::new(&root).join("Windows Kits").join("10").join("bin");
        // One folder per SDK version ("10.0.22621.0"); newest first.
        let mut versions: Vec<PathBuf> = std::fs::read_dir(&bin)
            .map(|dir| dir.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.join(arch).join("rc.exe").is_file()).collect())
            .unwrap_or_default();
        versions.sort_by_key(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            name.split('.').map(|part| part.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>()
        });
        list.extend(versions.into_iter().rev().map(|p| p.join(arch).join("rc.exe")));
        list.push(bin.join(arch).join("rc.exe")); // older SDKs
    }
    list
}
