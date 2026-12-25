use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/dimkit.ico");
    println!("cargo:rerun-if-changed=assets/tray-sun.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let res_path = out_dir.join("dimkit_app.res");

    let status = Command::new("rc.exe")
        .args([
            "/nologo",
            "/fo",
            res_path.to_str().expect("valid utf-8"),
            "assets/app.rc",
        ])
        .status();

    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg-bins={}", res_path.display());
        }
        Ok(s) => {
            println!("cargo:warning=rc.exe exited with status {s}; icon/metadata skipped");
        }
        Err(e) => {
            println!("cargo:warning=rc.exe not found ({e}); icon/metadata skipped");
        }
    }
}
