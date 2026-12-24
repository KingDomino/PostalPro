const PRODUCT_NAME: &str = "Postal Pro";
const FILE_DESCRIPTION: &str = "Postal Pro - PostalMate & PMTools Companion";
const ORIGINAL_FILENAME: &str = "PostalPro.exe";
const COMPANY_NAME: &str = "PostalAnnex+";

fn app_manifest(execution_level: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="1.0.0.0" processorArchitecture="*" name="PostalAnnex.PostalPro" type="win32"/>
  <description>Postal Pro - PostalMate &amp; PMTools Companion</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="{execution_level}" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>
"#
    )
}

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        compile_windows_resource();
    }
}

fn compile_windows_resource() {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let profile = std::env::var("PROFILE").unwrap_or_default();
    let icon_path = manifest_dir.join("assets").join("icon.ico");
    // Release builds embed `requireAdministrator` so PostalPro can automate elevated PMTools
    // without Windows UIPI blocking UI Automation; debug builds stay `asInvoker` so `cargo test`
    // can execute the binary test harness in a standard non-elevated shell.
    let execution_level = if profile == "release" {
        "requireAdministrator"
    } else {
        "asInvoker"
    };
    let manifest_path = out_dir.join("app.manifest");
    std::fs::write(&manifest_path, app_manifest(execution_level))
        .expect("failed to write app.manifest");

    // Cargo always sets these for build scripts.
    let version = env!("CARGO_PKG_VERSION");
    let major = env!("CARGO_PKG_VERSION_MAJOR");
    let minor = env!("CARGO_PKG_VERSION_MINOR");
    let patch = env!("CARGO_PKG_VERSION_PATCH");

    let escaped_icon = escape_rc_path(&icon_path);
    let escaped_manifest = escape_rc_path(&manifest_path);
    // On GNU/gnullvm, embed the UAC manifest via the resource script (`1 24`).
    // On MSVC, link.exe embeds its own manifest by default (which collides with `1 24`
    // as CVT1100), so we pass `/MANIFEST:EMBED` + `/MANIFESTINPUT:...` to the linker instead.
    let rc_manifest_line = if target_env == "gnu" {
        format!("1 24 \"{escaped_manifest}\"\n")
    } else {
        String::new()
    };

    let rc_contents = format!(
        r#"1 ICON "{escaped_icon}"
{rc_manifest_line}
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3f
FILEFLAGS 0x0
FILEOS 0x40004
FILETYPE 0x1
FILESUBTYPE 0x0
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "{COMPANY_NAME}\0"
      VALUE "FileDescription", "{FILE_DESCRIPTION}\0"
      VALUE "FileVersion", "{version}\0"
      VALUE "OriginalFilename", "{ORIGINAL_FILENAME}\0"
      VALUE "ProductName", "{PRODUCT_NAME}\0"
      VALUE "ProductVersion", "{version}\0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#
    );

    let rc_path = out_dir.join("app.rc");
    std::fs::write(&rc_path, rc_contents).expect("failed to write Windows .rc file");

    // Link ONLY into the `PostalPro` binary (not unit-test harnesses, which must stay
    // runnable without UAC elevation during `cargo test` and CI).
    if target_env == "gnu" {
        let Some(windres) = find_on_path("llvm-windres")
            .or_else(|| find_on_path("windres"))
            .or_else(|| find_on_path("x86_64-w64-mingw32-windres"))
        else {
            panic!("windres / llvm-windres not found on PATH; cannot embed requireAdministrator manifest");
        };
        let obj_path = out_dir.join("app_res.o");
        let status = Command::new(&windres)
            .current_dir(&out_dir)
            .arg("-i")
            .arg(&rc_path)
            .arg("-o")
            .arg(&obj_path)
            .arg("-O")
            .arg("coff")
            .status()
            .expect("failed to execute windres");
        assert!(status.success(), "windres failed with status: {status}");
        println!("cargo:rustc-link-arg-bin=PostalPro={}", obj_path.display());
    } else {
        // MSVC target (native Windows CI or cross-compile): compile .rc -> .res via rc.exe or llvm-rc.
        let res_path = out_dir.join("app.res");
        if let Some(rc_tool) = find_windows_sdk_rc().or_else(|| find_on_path("llvm-rc")) {
            let is_llvm_rc = rc_tool
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().contains("llvm-rc"));
            let mut cmd = Command::new(&rc_tool);
            cmd.current_dir(&out_dir);
            if is_llvm_rc {
                cmd.arg("/no-preprocess");
            } else {
                cmd.arg("/nologo");
            }
            cmd.arg("/fo").arg(&res_path).arg(&rc_path);
            let status = cmd.status().expect("failed to execute rc");
            assert!(status.success(), "rc failed with status: {status}");
            println!("cargo:rustc-link-arg-bin=PostalPro={}", res_path.display());
            println!("cargo:rustc-link-arg-bin=PostalPro=/MANIFEST:EMBED");
            println!("cargo:rustc-link-arg-bin=PostalPro=/MANIFESTUAC:NO");
            println!(
                "cargo:rustc-link-arg-bin=PostalPro=/MANIFESTINPUT:{}",
                manifest_path.display()
            );
        } else {
            // Fallback to winresource on Windows MSVC when rc.exe is discovered via SDK registry.
            #[cfg(target_os = "windows")]
            {
                let mut res = winresource::WindowsResource::new();
                res.set_icon("assets/icon.ico");
                res.set("ProductName", PRODUCT_NAME);
                res.set("FileDescription", FILE_DESCRIPTION);
                res.set("OriginalFilename", ORIGINAL_FILENAME);
                res.set("CompanyName", COMPANY_NAME);
                res.compile().expect("Failed to compile Windows resource");
                println!("cargo:rustc-link-arg-bin=PostalPro=/MANIFEST:EMBED");
                println!("cargo:rustc-link-arg-bin=PostalPro=/MANIFESTUAC:NO");
                println!(
                    "cargo:rustc-link-arg-bin=PostalPro=/MANIFESTINPUT:{}",
                    manifest_path.display()
                );
            }
            #[cfg(not(target_os = "windows"))]
            {
                println!(
                    "cargo:warning=rc / llvm-rc not found; skipping Windows resource embedding"
                );
            }
        }
    }

    fn escape_rc_path(path: &Path) -> String {
        path.to_string_lossy().replace('\\', "/")
    }

    fn find_on_path(bin: &str) -> Option<PathBuf> {
        let candidates: Vec<String> = if cfg!(windows) && !bin.ends_with(".exe") {
            vec![format!("{bin}.exe"), bin.to_string()]
        } else {
            vec![bin.to_string()]
        };
        for dir in std::env::split_paths(&std::env::var_os("PATH")?) {
            for name in &candidates {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    fn find_windows_sdk_rc() -> Option<PathBuf> {
        if let Some(rc) = find_on_path("rc") {
            return Some(rc);
        }
        // Standard Windows 10/11 SDK location on GitHub Actions `windows-latest` / `windows-11-arm`.
        let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
        let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("aarch64") => "arm64",
            Ok("x86") => "x86",
            _ => "x64",
        };
        let mut versions: Vec<PathBuf> = std::fs::read_dir(kits_bin)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        versions.sort();
        for dir in versions.into_iter().rev() {
            let candidate = dir.join(arch).join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }
}
