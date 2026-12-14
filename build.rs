use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let assets_dir = manifest_dir.join("assets");
    let rc_path = assets_dir.join("app.rc");
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "msvc" {
        let res_out = out_dir.join("app.res");
        let status = Command::new("rc.exe")
            .args([
                "/nologo",
                "/fo",
                res_out.to_str().unwrap(),
                rc_path.to_str().unwrap(),
            ])
            .current_dir(&assets_dir)
            .status()
            .or_else(|_| {
                Command::new("llvm-rc")
                    .args([
                        "/FO",
                        res_out.to_str().unwrap(),
                        rc_path.to_str().unwrap(),
                    ])
                    .current_dir(&assets_dir)
                    .status()
            });
        if let Ok(s) = status {
            if s.success() {
                println!("cargo:rustc-link-arg-bins={}", res_out.display());
                return;
            }
        }
        panic!("Failed to compile assets/app.rc with rc.exe or llvm-rc");
    } else {
        let obj_out = out_dir.join("app_rc.o");
        for tool in ["x86_64-w64-mingw32-windres", "llvm-windres", "windres"] {
            let status = Command::new(tool)
                .args([
                    "--input",
                    rc_path.to_str().unwrap(),
                    "--output",
                    obj_out.to_str().unwrap(),
                    "--output-format=coff",
                ])
                .current_dir(&assets_dir)
                .status();
            if let Ok(s) = status {
                if s.success() {
                    println!("cargo:rustc-link-arg-bins={}", obj_out.display());
                    return;
                }
            }
        }
        panic!("Failed to compile assets/app.rc with windres");
    }
}
