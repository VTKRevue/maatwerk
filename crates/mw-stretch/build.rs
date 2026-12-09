//! Builds the pinned Bungee (MPL-2.0) plus our C++ shim (`shim/mw_bungee.cpp`) into static libraries.
//!
//! Sources: `$MW_BUNGEE_SRC`, else `$MW_DEPS/bungee-v<version>`, materialised by `third_party/bungee/fetch.sh`.
//! The tree must carry the `.mw-pin` stamp written by `fetch.sh`, and the commit and tree hash recorded in the
//! stamp must equal those in `third_party/bungee/pin.env`; otherwise the build stops with a message pointing at
//! `fetch.sh`. This compares the stamp only; the tree itself is not re-hashed here. `fetch.sh` verifies the hash
//! when it materialises the tree and leaves it read-only, so edits need a deliberate `chmod` (re-run `fetch.sh`
//! to re-verify an existing tree).
//!
//! Platform: everything branches on the *target* (`CARGO_CFG_TARGET_*`, not `cfg!`, which describes the host that
//! runs this script) and on the compiler family `cc` finds:
//! - CPU level (x86-64 only): `-march=x86-64-v3` when the Rust target features include AVX2 and FMA (Linux:
//!   `.cargo/config.toml`), else `-march=x86-64-v2`; MSVC: `/arch:AVX2` or nothing. GCC/Clang flags (`-march`,
//!   `-fwrapv`, `-ffast-math -fno-finite-math-only`) only for GCC/Clang, as in Bungee's CMakeLists.txt; MSVC-like
//!   compilers get `/permissive- /EHsc` (`cc` adds `/std:c++20` and `/O2`).
//! - `BUNGEE_VISIBILITY` = default visibility on ELF; empty elsewhere (static library: nothing to export).
//!
//! Runtime on linux-gnu, all static (DESIGN.md §13; the ldd gate in `scripts/gate.sh` enforces it):
//! - `cpp_link_stdlib(None)`, then GCC 13's `libstdc++.a` by name (`static:-bundle=stdc++`): rustc links with
//!   `-nodefaultlibs`, so `-static-libstdc++` on the link line would have no effect.
//! - Rust's std links `-lgcc_s` itself. A link dir in `OUT_DIR` holds `libgcc_s.a` → GCC's `libgcc_eh.a`; it is
//!   emitted before every other search path of this crate, so `-lgcc_s` resolves to the static unwinder whatever
//!   `RUSTFLAGS` or `.cargo/config.toml` say. Cargo passes it to every binary that links this crate.
//!
//! Other targets keep `cc`'s default C++ runtime (MSVC: the CRT, static with `+crt-static`; MinGW: libstdc++).
//!
//! `MW_STRETCH_SKIP_NATIVE=1` compiles no C/C++ at all (only for `cargo check` of a target whose compiler is not
//! installed; it prints the flags it would use).
//!
//! Rebuilds: only when this file, the shim, the pin or the stamp change (or the compiler/flag env vars that `cc`
//! tracks). Editing Rust code never recompiles C++.
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn read_kv(path: &Path) -> HashMap<String, String> {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect()
}

fn fail(msg: &str) -> ! {
    // A panic in build.rs prints the message prominently; keep it actionable.
    panic!("\n\nmw-stretch: {msg}\n\n");
}

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let pin_path = manifest.join("../../third_party/bungee/pin.env");
    let fetch = manifest.join("../../third_party/bungee/fetch.sh");
    let pin = read_kv(&pin_path);
    let version = pin
        .get("BUNGEE_VERSION")
        .expect("pin.env: BUNGEE_VERSION")
        .clone();
    let want_hash = pin
        .get("BUNGEE_TREE_SHA256")
        .expect("pin.env: BUNGEE_TREE_SHA256")
        .clone();
    let want_commit = pin.get("BUNGEE_COMMIT").expect("pin.env: BUNGEE_COMMIT").clone();

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=shim");
    println!("cargo:rerun-if-changed={}", pin_path.display());
    println!("cargo:rerun-if-env-changed=MW_BUNGEE_SRC");
    println!("cargo:rerun-if-env-changed=MW_DEPS");
    println!("cargo:rerun-if-env-changed=MW_STRETCH_SKIP_NATIVE");

    let src = match (env::var_os("MW_BUNGEE_SRC"), env::var_os("MW_DEPS")) {
        (Some(s), _) => PathBuf::from(s),
        (None, Some(d)) => PathBuf::from(d).join(format!("bungee-v{version}")),
        (None, None) => fail(&format!(
            "neither MW_BUNGEE_SRC nor MW_DEPS is set. Source scripts/env.sh, then run {}",
            fetch.display()
        )),
    };
    let stamp_path = src.join(".mw-pin");
    if !stamp_path.is_file() {
        fail(&format!(
            "pinned Bungee sources not found at {} (no .mw-pin stamp).\nRun: {}\n(or set MW_BUNGEE_SRC to a tree made by it)",
            src.display(),
            fetch.display()
        ));
    }
    println!("cargo:rerun-if-changed={}", stamp_path.display());
    let stamp = read_kv(&stamp_path);
    if stamp.get("BUNGEE_TREE_SHA256") != Some(&want_hash) || stamp.get("BUNGEE_COMMIT") != Some(&want_commit)
    {
        fail(&format!(
            "Bungee sources at {} do not match third_party/bungee/pin.env (stamp {:?}, pin {want_commit} / {want_hash}).\n\
             Remove that directory and run: {}",
            src.display(),
            stamp,
            fetch.display()
        ));
    }

    // The target, not the host (see the module docs).
    let cfg = |k: &str| env::var(format!("CARGO_CFG_TARGET_{k}")).unwrap_or_default();
    let (os, target_env, arch) = (cfg("OS"), cfg("ENV"), cfg("ARCH"));
    let features = cfg("FEATURE");
    let v3 = ["avx2", "fma"]
        .iter()
        .all(|f| features.split(',').any(|x| x == *f));
    let linux_gnu = os == "linux" && target_env == "gnu";
    let elf = !matches!(os.as_str(), "windows" | "macos" | "ios");
    let msvc = cc::Build::new().cpp(true).get_compiler().is_like_msvc();

    // Flags shared by all C/C++ code: the CPU level of the Rust code, and the compiler family's dialect.
    let mut common: Vec<&str> = match (arch == "x86_64", msvc, v3) {
        (false, ..) | (true, true, false) => vec![],
        (true, false, true) => vec!["-march=x86-64-v3"],
        (true, false, false) => vec!["-march=x86-64-v2"],
        (true, true, true) => vec!["/arch:AVX2"],
    };
    if msvc {
        common.extend(["/permissive-", "/EHsc"]);
    }
    // GCC/Clang-only flags, after the common ones.
    let with = |gnu: &[&'static str]| -> Vec<&'static str> {
        let mut v = common.clone();
        if !msvc {
            v.extend(gnu);
        }
        v
    };
    // Type-checking another target without its C++ compiler (`cargo check --target x86_64-pc-windows-msvc`):
    // compile nothing; linking would then fail.
    if env::var_os("MW_STRETCH_SKIP_NATIVE").is_some() {
        println!(
            "cargo:warning=MW_STRETCH_SKIP_NATIVE: Bungee not compiled ({os}-{target_env}, msvc {msvc}, elf {elf}, \
             flags {:?})",
            with(&["-fwrapv"])
        );
        return;
    }
    let build = || {
        let mut b = cc::Build::new();
        if linux_gnu {
            b.cpp_link_stdlib(None);
        }
        if msvc {
            // M_PI and friends (pffft, Bungee): MSVC's <math.h> only has them on request.
            b.define("_USE_MATH_DEFINES", None);
        }
        b
    };

    // Compile order = link order (cc emits `rustc-link-lib` per compile): shim → Bungee → pffft → libstdc++, so each
    // static library precedes the ones it depends on (GNU ld resolves left to right).
    // Our shim: warnings on.
    build()
        .cpp(true)
        .std("c++20")
        .opt_level(3)
        .debug(false)
        .flags(with(&[]))
        .include(&src)
        .include(manifest.join("shim"))
        .warnings(true)
        .extra_warnings(true)
        .file(manifest.join("shim/mw_bungee.cpp"))
        .compile("mw_bungee_shim");
    // Bungee (C++20) with the definitions from its CMakeLists.txt (Release: no self test, no Eigen malloc check).
    let mut bungee = build();
    bungee
        .cpp(true)
        .std("c++20")
        .opt_level(3)
        .debug(false)
        .flags(with(&["-fwrapv"]))
        .include(&src)
        .include(src.join("submodules/eigen"))
        .include(src.join("submodules/pffft"))
        .define(
            "BUNGEE_VISIBILITY",
            if elf {
                "__attribute__((visibility(\"default\")))"
            } else {
                ""
            },
        )
        .define("BUNGEE_SELF_TEST", "0")
        .define("eigen_assert", "BUNGEE_ASSERT1")
        .define("EIGEN_DONT_PARALLELIZE", "1")
        .define("BUNGEE_VERSION", format!("\"{version}\"").as_str())
        .warnings(false);
    let mut sources: Vec<PathBuf> = fs::read_dir(src.join("src"))
        .unwrap_or_else(|e| fail(&format!("cannot list {}/src: {e}", src.display())))
        .map(|e| e.expect("read_dir entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "cpp"))
        .collect();
    sources.sort();
    bungee.files(&sources).compile("mw_bungee_core");

    // PFFFT (C), with the flags from Bungee's CMakeLists.txt.
    build()
        .file(src.join("submodules/pffft/pffft.c"))
        .file(src.join("submodules/pffft/fftpack.c"))
        .opt_level(3)
        .debug(false)
        .flags(with(&["-ffast-math", "-fno-finite-math-only"]))
        .warnings(false)
        .compile("mw_pffft");

    if linux_gnu {
        link_static_runtime();
    }
}

/// linux-gnu: GCC's C++ runtime and unwinder, statically (see the module docs). The `libgcc_s.a` dir must come
/// before GCC's lib dir (which has libgcc_s.so): GNU ld takes the first directory that has either.
fn link_static_runtime() {
    let cxx = cc::Build::new().cpp(true).get_compiler();
    let gcc_file = |name: &str| -> PathBuf {
        let out = std::process::Command::new(cxx.path())
            .arg(format!("-print-file-name={name}"))
            .output()
            .unwrap_or_else(|e| fail(&format!("cannot run {}: {e}", cxx.path().display())));
        let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        if !path.is_absolute() || !path.is_file() {
            fail(&format!(
                "{} has no static {name} (got {path:?})",
                cxx.path().display()
            ));
        }
        path
    };
    let libgcc_eh = gcc_file("libgcc_eh.a");
    let libstdcxx = gcc_file("libstdc++.a");
    let static_libgcc = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("static-libgcc");
    fs::create_dir_all(&static_libgcc)
        .unwrap_or_else(|e| fail(&format!("cannot create {}: {e}", static_libgcc.display())));
    let link = static_libgcc.join("libgcc_s.a");
    match fs::remove_file(&link) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => fail(&format!("cannot replace {}: {e}", link.display())),
    }
    // A copy where the build host has no symlinks.
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&libgcc_eh, &link);
    #[cfg(not(unix))]
    let made = fs::copy(&libgcc_eh, &link).map(|_| ());
    made.unwrap_or_else(|e| fail(&format!("cannot link {}: {e}", link.display())));
    println!("cargo:rustc-link-search=native={}", static_libgcc.display());
    println!(
        "cargo:rustc-link-search=native={}",
        libstdcxx.parent().expect("libstdc++.a dir").display()
    );
    println!("cargo:rustc-link-lib=static:-bundle=stdc++");
}
