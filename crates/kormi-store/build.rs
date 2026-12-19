//! Embeds the application icon (`RT_GROUP_ICON`) and Windows version metadata into the
//! executable.
//!
//! - GNU toolchains: writes the `.rc` file into `OUT_DIR` and runs `windres` directly. (This
//!   crate's `winresource` wrapper passes `-I<manifest dir>` as one argument, which the MinGW
//!   preprocessor splits on spaces, so a workspace under a path with spaces fails with it.)
//! - MSVC toolchains: delegates to `winresource` (`rc.exe`).
//! - When the target is not Windows, or no resource compiler is available at all, the build still
//!   succeeds: a cargo warning is emitted and the executable has no embedded resource (the runtime
//!   window icon in `main.rs` is independent of this).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const ICON_REL: &str = "../../packaging/icons/icon.ico";
const VERSION_RC: &str = r#"#pragma code_page(65001)
1 VERSIONINFO
FILEVERSION 0, 1, 1, 0
PRODUCTVERSION 0, 1, 1, 0
FILEOS 0x40004
FILETYPE 0x1
FILESUBTYPE 0x0
FILEFLAGSMASK 0x3f
FILEFLAGS 0x0
{
BLOCK "StringFileInfo"
{
BLOCK "000004b0"
{
VALUE "CompanyName", "Kormi Store contributors"
VALUE "FileDescription", "Kormi Store"
VALUE "FileVersion", "0.1.1"
VALUE "InternalName", "kormi-store"
VALUE "LegalCopyright", "GPL-3.0-or-later"
VALUE "OriginalFilename", "kormi-store.exe"
VALUE "ProductName", "Kormi Store"
VALUE "ProductVersion", "0.1.1"
}
}
BLOCK "VarFileInfo" {
VALUE "Translation", 0x0, 0x04b0
}
}
1 ICON "../../packaging/icons/icon.ico"
"#;

fn tool_available(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

fn find_windres() -> Option<String> {
    if let Ok(configured) = std::env::var("WINDRES")
        && !configured.trim().is_empty()
        && tool_available(&configured)
    {
        return Some(configured);
    }
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let prefixed = match arch.as_str() {
        "x86_64" => Some("x86_64-w64-mingw32-windres"),
        "x86" => Some("i686-w64-mingw32-windres"),
        _ => None,
    };
    for tool in [Some("windres"), prefixed].into_iter().flatten() {
        if tool_available(tool) {
            return Some(tool.to_string());
        }
    }
    None
}

fn compile_gnu(out_dir: &Path, windres: &str) -> Result<(), String> {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").map_err(|e| e.to_string())?);
    let rc = out_dir.join("kormi_res.rc");
    let obj = out_dir.join("kormi_res.o");
    std::fs::write(&rc, VERSION_RC).map_err(|e| format!("writing {}: {e}", rc.display()))?;
    let target = match std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default().as_str() {
        "x86_64" => "pe-x86-64",
        "x86" => "pe-i386",
        _ => "pe-x86-64",
    };
    // The icon path in the .rc is relative to the crate root (no spaces); the .rc/.o live in
    // OUT_DIR (absolute paths are passed as separate arguments so spaces in the workspace path
    // are handled by the OS argument quoting).
    let output = Command::new(windres)
        .current_dir(&manifest_dir)
        .arg("--target")
        .arg(target)
        .arg("-O")
        .arg("coff")
        .arg("-i")
        .arg(&rc)
        .arg("-o")
        .arg(&obj)
        .output()
        .map_err(|e| format!("running {windres}: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "{windres} failed ({}): {}",
            output.status,
            stderr.trim().chars().take(400).collect::<String>()
        ));
    }
    println!("cargo:rustc-link-arg={}", obj.display());
    Ok(())
}

fn compile_msvc() -> Result<(), String> {
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ICON_REL);
    res.set("FileDescription", "Kormi Store");
    res.set("ProductName", "Kormi Store");
    res.set("OriginalFilename", "kormi-store.exe");
    res.set("InternalName", "kormi-store");
    res.set("CompanyName", "Kormi Store contributors");
    res.set("LegalCopyright", "GPL-3.0-or-later");
    res.set("FileVersion", "0.1.1");
    res.set("ProductVersion", "0.1.1");
    const VERSION: u64 = (0u64 << 48) | (1u64 << 32) | (1u64 << 16);
    res.set_version_info(winresource::VersionInfo::FILEVERSION, VERSION);
    res.set_version_info(winresource::VersionInfo::PRODUCTVERSION, VERSION);
    res.compile().map_err(|e| e.to_string())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON_REL}");
    println!("cargo:rerun-if-changed=../../packaging/icons/icon.png");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_else(|_| ".".to_string()));
    if !Path::new(ICON_REL).exists() {
        println!("cargo:warning={ICON_REL} not found; building without the embedded icon and version info");
        return;
    }

    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let result = if target_env == "msvc" {
        compile_msvc()
    } else if let Some(windres) = find_windres() {
        compile_gnu(&out_dir, &windres)
    } else {
        Err("no Windows resource compiler (windres) found".to_string())
    };
    if let Err(e) = result {
        println!("cargo:warning=embedding the Windows icon/version resource failed ({e}); continuing without it");
    }
}
