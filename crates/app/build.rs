use std::{env, fs, io, path::PathBuf, process::Command};

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=assets/icons/typeditor.rc");
    println!("cargo:rerun-if-changed=assets/icons/typeditor.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }

    println!("cargo:rerun-if-env-changed=PATH");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR"));
    let arch = env::var("CARGO_CFG_TARGET_ARCH").expect("Cargo sets CARGO_CFG_TARGET_ARCH");
    let (mut compiler, resource) = match env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => {
            let rc = on_path("rc.exe").or_else(|| sdk_rc(&arch)).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "rc.exe not found on PATH or in the Windows 10 SDK",
                )
            })?;
            let output = out.join("typeditor.res");
            let mut cmd = Command::new(rc);
            cmd.args(["/nologo", "/fo"])
                .arg(&output)
                .arg("typeditor.rc");
            (cmd, output)
        }
        Ok("gnu") => {
            let prefix = if arch == "x86" { "i686" } else { &arch };
            let suffix = env::consts::EXE_SUFFIX;
            let Some(tool) = on_path(&format!("{prefix}-w64-mingw32-windres{suffix}"))
                .or_else(|| on_path(&format!("windres{suffix}")))
            else {
                println!("cargo:warning=windres not found, skipping the Windows application icon");
                return Ok(());
            };
            let output = out.join("typeditor.o");
            let mut cmd = Command::new(tool);
            cmd.args(["-O", "coff", "-i", "typeditor.rc", "-o"])
                .arg(&output);
            (cmd, output)
        }
        _ => return Ok(()),
    };

    // Both compilers resolve the ICON filename relative to their working directory.
    let status = compiler.current_dir("assets/icons").status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "{compiler:?} failed with {status}"
        )));
    }
    println!("cargo:rustc-link-arg-bin=typeditor={}", resource.display());
    Ok(())
}

fn on_path(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

fn sdk_rc(target_arch: &str) -> Option<PathBuf> {
    // A .res file is architecture-neutral. In a cross build rc.exe must
    // run on the host, even when the linked binary targets another CPU.
    let arch = match (env::consts::ARCH, target_arch) {
        ("aarch64", _) => "arm64",
        ("x86", _) | ("x86_64", "x86") => "x86",
        _ => "x64",
    };
    let root = env::var_os("ProgramFiles(x86)").unwrap_or_else(|| r"C:\Program Files (x86)".into());
    let bin = PathBuf::from(root).join("Windows Kits/10/bin");
    fs::read_dir(bin)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let version = entry
                .file_name()
                .to_str()?
                .split('.')
                .map(str::parse::<u32>)
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            let rc = entry.path().join(arch).join("rc.exe");
            rc.is_file().then_some((version, rc))
        })
        .max()
        .map(|(_, rc)| rc)
}
