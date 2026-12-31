use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const FILE_DESCRIPTION: &str = "AF-Desktop Background Runtime Daemon";
const ORIGINAL_FILENAME: &str = "af-runtime.exe";
const INTERNAL_NAME: &str = "af-runtime";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../assets/af-desktop.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let Some((manifest_arch, sdk_arch)) = (match target_arch.as_str() {
        "x86_64" => Some(("amd64", "x64")),
        "x86" => Some(("x86", "x86")),
        "aarch64" => Some(("arm64", "arm64")),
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

    let manifest_path = out_dir.join(format!("{INTERNAL_NAME}.manifest"));
    let manifest_xml = build_manifest(manifest_arch, &file_version);
    fs::write(&manifest_path, manifest_xml).unwrap_or_else(|error| {
        panic!(
            "failed to write Windows manifest {}: {error}",
            manifest_path.display()
        )
    });

    let rc_path = out_dir.join(format!("{INTERNAL_NAME}.rc"));
    let rc_source = build_rc(
        &icon_path,
        &manifest_path,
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

    let res_path = out_dir.join(format!("{INTERNAL_NAME}.res"));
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

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn rc_escape_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    stripped.replace('\\', r"\\").replace('"', r#"\""#)
}

fn build_manifest(manifest_arch: &str, file_version: &str) -> String {
    let description = xml_escape(FILE_DESCRIPTION);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity
    version="{file_version}"
    processorArchitecture="{manifest_arch}"
    name="AmorFate.AF-Desktop.{INTERNAL_NAME}"
    type="win32" />
  <description>{description}</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
        type="win32"
        name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0"
        processorArchitecture="*"
        publicKeyToken="6595b64144ccf1df"
        language="*" />
    </dependentAssembly>
  </dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false" />
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}" />
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#
    )
}

fn build_rc(
    icon_path: &Path,
    manifest_path: &Path,
    version: (u16, u16, u16, u16),
    file_version: &str,
    product_version: &str,
) -> String {
    let icon = rc_escape_path(icon_path);
    let manifest = rc_escape_path(manifest_path);
    let (major, minor, patch, build) = version;
    format!(
        r#"#pragma code_page(65001)

1 ICON "{icon}"
1 24 "{manifest}"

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
            VALUE "CompanyName", "AmorFate"
            VALUE "FileDescription", "{FILE_DESCRIPTION}"
            VALUE "FileVersion", "{file_version}"
            VALUE "InternalName", "{INTERNAL_NAME}"
            VALUE "LegalCopyright", "Copyright (c) 2026 AmorFate"
            VALUE "OriginalFilename", "{ORIGINAL_FILENAME}"
            VALUE "ProductName", "AF-Desktop"
            VALUE "ProductVersion", "{product_version}"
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
    let mut searched = Vec::new();

    if let Some(path_env) = env::var_os("PATH") {
        for dir in env::split_paths(&path_env) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
        searched.push("PATH (rc.exe)".to_owned());
    }

    let arch_candidates: &[&str] = match sdk_arch {
        "x64" => &["x64", "x86"],
        "x86" => &["x86", "x64"],
        "arm64" => &["arm64", "x64", "x86"],
        _ => &["x64", "x86"],
    };

    if let Some(sdk_dir) = env::var_os("WindowsSdkDir") {
        let sdk_root = PathBuf::from(sdk_dir);
        let bin_dir = sdk_root.join("bin");
        if let Some(sdk_ver) = env::var_os("WindowsSDKVersion") {
            let ver = sdk_ver.to_string_lossy();
            let ver = ver.trim_end_matches(['\\', '/']);
            if !ver.is_empty() {
                for arch in arch_candidates {
                    let candidate = bin_dir.join(ver).join(arch).join("rc.exe");
                    if candidate.is_file() {
                        return candidate;
                    }
                    searched.push(candidate.display().to_string());
                }
            }
        }
        if let Some(found) = search_sdk_bin_dir(&bin_dir, arch_candidates, &mut searched) {
            return found;
        }
    }

    let mut kit_bins = Vec::new();
    for env_key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(base) = env::var_os(env_key) {
            let bin_dir = PathBuf::from(base)
                .join("Windows Kits")
                .join("10")
                .join("bin");
            if !kit_bins.contains(&bin_dir) {
                kit_bins.push(bin_dir);
            }
        }
    }
    let default_bin = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if !kit_bins.contains(&default_bin) {
        kit_bins.push(default_bin);
    }

    for bin_dir in kit_bins {
        if let Some(found) = search_sdk_bin_dir(&bin_dir, arch_candidates, &mut searched) {
            return found;
        }
    }

    panic!(
        "failed to locate Windows SDK rc.exe for target arch '{sdk_arch}'. Searched:\n  {}",
        searched.join("\n  ")
    );
}

fn search_sdk_bin_dir(
    bin_dir: &Path,
    arch_candidates: &[&str],
    searched: &mut Vec<String>,
) -> Option<PathBuf> {
    if !bin_dir.is_dir() {
        searched.push(bin_dir.display().to_string());
        return None;
    }

    let mut versions: Vec<(Vec<u32>, PathBuf)> = fs::read_dir(bin_dir)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let name = entry.file_name();
            let parsed = parse_sdk_version(&name.to_string_lossy())?;
            Some((parsed, path))
        })
        .collect();
    versions.sort_by(|a, b| b.0.cmp(&a.0));

    for (_, version_dir) in versions {
        for arch in arch_candidates {
            let candidate = version_dir.join(arch).join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
            searched.push(candidate.display().to_string());
        }
    }

    for arch in arch_candidates {
        let candidate = bin_dir.join(arch).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
        searched.push(candidate.display().to_string());
    }

    None
}

fn parse_sdk_version(name: &str) -> Option<Vec<u32>> {
    let parts: Option<Vec<u32>> = name
        .split('.')
        .map(|part| part.parse::<u32>().ok())
        .collect();
    parts.filter(|segments| !segments.is_empty())
}
