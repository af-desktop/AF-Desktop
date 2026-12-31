use std::{path::Path, process::Command};

fn git(args: &[&str]) -> Option<String> {
    let result = Command::new("git").args(args).output().ok()?;
    result
        .status
        .success()
        .then(|| String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

fn main() {
    println!("cargo:rerun-if-env-changed=AF_BUILD_VERSION");
    for name in ["HEAD", "packed-refs"] {
        if let Some(path) = git(&["rev-parse", "--git-path", name])
            && Path::new(&path).exists()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"])
        && let Some(path) = git(&["rev-parse", "--git-path", &reference])
        && Path::new(&path).exists()
    {
        println!("cargo:rerun-if-changed={path}");
    }
    if std::env::var_os("AF_BUILD_VERSION").is_none()
        && let Some(revision) = git(&["rev-parse", "--short=12", "HEAD"])
    {
        println!(
            "cargo:rustc-env=AF_BUILD_VERSION={}+{revision}",
            env!("CARGO_PKG_VERSION")
        );
    }
}
