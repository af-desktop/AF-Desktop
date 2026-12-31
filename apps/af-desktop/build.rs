use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const FILE_DESCRIPTION: &str = "AF-Desktop";
const ORIGINAL_FILENAME: &str = "AF-Desktop.exe";
const INTERNAL_NAME: &str = "AF-Desktop";

// gpui-pre (via af-settings -> gpui-kit) already embeds RT_MANIFEST ID 1 with PerMonitorV2 DPI,
// Common-Controls v6, SegmentHeap, and asInvoker; only the brand icon and VERSIONINFO are added here.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/af-desktop.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let Some(sdk_arch) = (match target_arch.as_str() {
        "x86_64" => Some("x64"),
        "x86" => Some("x86"),
        "aarch64" => Some("arm64"),
        _ => None,
    }) else {
        return;
    };

    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is not set"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is not set"));
    let pkg_version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION is not set");
    let (major, minor, patch, build) = parse_version(&pkg_version);
    let file_version = format!("{major}.{minor}.{patch}.{build}");

    let icon_path = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crate manifest directory has no workspace root parent")
        .join("assets")
        .join("af-desktop.ico");
    assert!(
        icon_path.is_file(),
        "Windows icon asset not found at {}",
        icon_path.display()
    );

    let rc_path = out_dir.join("af-desktop.rc");
    let rc_source = build_rc(
        &icon_path,
        (major, minor, patch, build),
        &file_version,
        &pkg_version,
    );
    fs::write(&rc_path, rc_source).unwrap_or_else(|error| {
        panic!(
            "failed to write Windows resource script {}: {error}",
            rc_path.display()
        )
    });

    let res_path = out_dir.join("af-desktop.res");
    let rc_exe = find_rc_exe(sdk_arch);
    let output = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/c65001")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .output()
        .unwrap_or_else(|error| panic!("failed to run {}: {error}", rc_exe.display()));
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!(
            "{} failed with status {}\nstdout:\n{stdout}\nstderr:\n{stderr}",
            rc_exe.display(),
            output.status
        );
    }
    assert!(
        res_path.is_file(),
        "rc.exe succeeded but output resource file is missing: {}",
        res_path.display()
    );

    println!("cargo:rustc-link-arg-bins={}", res_path.display());
}

fn parse_version(version: &str) -> (u16, u16, u16, u16) {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts = core.split('.').map(|part| part.parse::<u16>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    (major, minor, patch, 0)
}

fn rc_escape_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    stripped.replace('\\', r"\\").replace('"', r#"\""#)
}

fn build_rc(
    icon_path: &Path,
    version: (u16, u16, u16, u16),
    file_version: &str,
    product_version: &str,
) -> String {
    let icon = rc_escape_path(icon_path);
    let (major, minor, patch, build) = version;
    format!(
        r#"#pragma code_page(65001)

1 ICON "{icon}"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},{build}
PRODUCTVERSION {major},{minor},{patch},{build}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "AmorFate\0"
            VALUE "FileDescription", "{FILE_DESCRIPTION}\0"
            VALUE "FileVersion", "{file_version}\0"
            VALUE "InternalName", "{INTERNAL_NAME}\0"
            VALUE "LegalCopyright", "Copyright (c) 2026 AmorFate\0"
            VALUE "OriginalFilename", "{ORIGINAL_FILENAME}\0"
            VALUE "ProductName", "AF-Desktop\0"
            VALUE "ProductVersion", "{product_version}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    )
}

fn find_rc_exe(sdk_arch: &str) -> PathBuf {
    if let Some(rc) = find_in_path("rc.exe") {
        return rc;
    }

    if let (Some(sdk_dir), Some(sdk_ver)) = (
        env::var_os("WindowsSdkDir"),
        env::var_os("WindowsSDKVersion"),
    ) {
        let ver = sdk_ver.to_string_lossy();
        let trimmed = ver.trim_matches(['\\', '/']);
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(&sdk_dir)
                .join("bin")
                .join(trimmed)
                .join(sdk_arch)
                .join("rc.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
    }

    let mut roots = Vec::new();
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(base) = env::var_os(var) {
            roots.push(
                PathBuf::from(base)
                    .join("Windows Kits")
                    .join("10")
                    .join("bin"),
            );
        }
    }
    roots.push(PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin"));

    let mut versioned_candidates: Vec<(Vec<u32>, PathBuf)> = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let parts: Vec<u32> = name
                .split('.')
                .filter_map(|p| p.parse::<u32>().ok())
                .collect();
            if parts.len() < 3 {
                continue;
            }
            let rc = path.join(sdk_arch).join("rc.exe");
            if rc.is_file() {
                versioned_candidates.push((parts, rc));
            }
        }
        let unversioned = root.join(sdk_arch).join("rc.exe");
        if unversioned.is_file() {
            versioned_candidates.push((vec![0], unversioned));
        }
    }

    versioned_candidates.sort_by(|a, b| b.0.cmp(&a.0));
    if let Some((_, best)) = versioned_candidates.into_iter().next() {
        return best;
    }

    panic!(
        "Windows SDK rc.exe not found for arch '{sdk_arch}'. Ensure the Windows 10/11 SDK is installed or rc.exe is on PATH."
    );
}

fn find_in_path(exe_name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
