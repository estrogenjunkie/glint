// Copyright (c) 2017-2022, The rav1e contributors. All rights reserved
//
// This source code is subject to the terms of the BSD 2 Clause License and
// the Alliance for Open Media Patent License 1.0. If the BSD 2 Clause License
// was not distributed with this source code in the LICENSE file, you can
// obtain it at www.aomedia.org/license/software. If the Alliance for Open
// Media Patent License 1.0 was not distributed with this source code in the
// PATENTS file, you can obtain it at www.aomedia.org/license/patent.

//! Cut down from rav1e's: the assembly is not assembled here (that takes NASM) but linked from
//! prebuilt/, for 64-bit Intel and AMD Windows, the only target it was assembled for. Elsewhere
//! rav1e is built without it.

use std::env;

fn main() {
  built::write_built_file().expect("Failed to acquire build-time information");
  println!("cargo:rerun-if-changed=build.rs");

  if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64")
    && env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
  {
    let dir = "prebuilt/x86_64-windows";
    println!("cargo:rerun-if-changed={dir}");
    let mut objects: Vec<_> = std::fs::read_dir(dir)
      .expect("the assembled objects")
      .map(|entry| entry.expect("the assembled objects").path())
      .filter(|path| path.extension().is_some_and(|e| e == "obj"))
      .collect();
    objects.sort();
    assert!(!objects.is_empty(), "no objects in {dir}");
    println!("cargo:rustc-cfg=nasm_x86_64");
    // the toolchain's own librarian (lib.exe or ar) puts them in one library
    cc::Build::new().objects(objects).compile("rav1easm");
  }

  println!("cargo:rustc-env=PROFILE={}", env::var("PROFILE").unwrap());
  if let Ok(value) = env::var("CARGO_CFG_TARGET_FEATURE") {
    println!("cargo:rustc-env=CARGO_CFG_TARGET_FEATURE={value}");
  }
  println!(
    "cargo:rustc-env=CARGO_ENCODED_RUSTFLAGS={}",
    env::var("CARGO_ENCODED_RUSTFLAGS").unwrap()
  );
}
