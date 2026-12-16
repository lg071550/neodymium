use std::env;
use std::path::PathBuf;
use std::process::Command;

#[cfg(windows)]
fn find_msvc_bin() -> Option<PathBuf> {
    let vswhere = PathBuf::from(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe");
    let out = Command::new(vswhere)
        .args([
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ])
        .output()
        .ok()?;
    let base = String::from_utf8(out.stdout).ok()?.trim().to_string();
    if base.is_empty() {
        return None;
    }
    let msvc_root = PathBuf::from(base).join(r"VC\Tools\MSVC");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(msvc_root)
        .ok()?
        .filter_map(|e| e.ok().map(|x| x.path()))
        .collect();
    versions.sort();
    let latest = versions.pop()?;
    let bin = latest.join(r"bin\Hostx64\x64");
    bin.join("cl.exe").exists().then_some(bin)
}

fn main() {
    println!("cargo:rerun-if-changed=src/cuda/bn254_groth16.cu");
    println!("cargo:rerun-if-env-changed=ND_CUDA_ARCH");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let cubin_path = out_dir.join("bn254_groth16.cubin");
    let cu_path = PathBuf::from("src/cuda/bn254_groth16.cu");

    let arch = env::var("ND_CUDA_ARCH").unwrap_or_else(|_| "sm_86".into());
    let mut cmd = Command::new("nvcc");
    cmd.args(["--cubin", "-O3", &format!("-arch={arch}")]);
    #[cfg(windows)]
    {
        cmd.arg("-allow-unsupported-compiler");
        if let Some(bin) = find_msvc_bin() {
            cmd.arg("-ccbin").arg(bin);
        }
    }
    cmd.arg("-o").arg(&cubin_path).arg(&cu_path);

    match cmd.output() {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let err = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stderr),
                String::from_utf8_lossy(&out.stdout)
            );
            let first = err
                .lines()
                .find(|l| l.contains("error") || l.contains("fatal"))
                .or_else(|| err.lines().find(|l| !l.trim().is_empty()))
                .unwrap_or("unknown nvcc error");
            println!("cargo:warning=nvcc failed ({first}); building nd-settle without CUDA GPU acceleration");
            std::fs::write(&cubin_path, b"").expect("write empty cubin stub");
        }
        Err(_) => {
            println!("cargo:warning=nvcc not found; building nd-settle without CUDA GPU acceleration");
            std::fs::write(&cubin_path, b"").expect("write empty cubin stub");
        }
    }
}
