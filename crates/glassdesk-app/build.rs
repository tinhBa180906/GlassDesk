//! Build script embedding the Windows application icon and `PerMonitorV2` manifest.

use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    println!("cargo:rerun-if-changed=../../assets/app.ico");
    println!("cargo:rerun-if-changed=../../assets/app.manifest");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winres::WindowsResource::new();
        res.set_icon("../../assets/app.ico");
        res.set_manifest_file("../../assets/app.manifest");

        if let Err(err) = res.compile() {
            eprintln!("error: failed to compile Windows resources: {err}");
            return ExitCode::FAILURE;
        }
    }

    ExitCode::SUCCESS
}
