use std::{env, fs, path::PathBuf};

#[cfg(windows)]
fn windows_resources() {
    use std::process::Command;
    println!("cargo:rerun-if-changed=design/vesper.rc");
    println!("cargo:rerun-if-changed=design/vesper.ico");
    println!("cargo:rerun-if-env-changed=RC");
    let res = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("vesper.res");
    let cmd = env::var_os("RC")
        .map(PathBuf::from)
        .or_else(|| {
            let kits = PathBuf::from(env::var_os("ProgramFiles(x86)")?).join("Windows Kits/10/bin");
            fs::read_dir(kits)
                .ok()?
                .filter_map(Result::ok)
                .map(|e| e.path().join("x64/rc.exe"))
                .filter(|p| p.is_file())
                .max()
        })
        .unwrap_or_else(|| "rc.exe".into());
    let status = Command::new(cmd)
        .args(["/nologo", "/fo"])
        .arg(&res)
        .arg("design/vesper.rc")
        .status();
    if matches!(status,Ok(s) if s.success()) {
        println!("cargo:rustc-link-arg-bin=vesper={}", res.display());
    } else {
        println!(
            "cargo:warning=Windows resource compiler unavailable. Skipping the application icon."
        );
    }
}
fn main() {
    #[cfg(windows)]
    if env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows" {
        windows_resources();
    }
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("web");
    println!("cargo:rerun-if-changed=web");
    let mut table = String::from("match path {\n");
    for item in fs::read_dir(root).unwrap() {
        let path = item.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        let mime = match path.extension().and_then(|s| s.to_str()) {
            Some("html") => "text/html; charset=utf-8",
            Some("css") => "text/css; charset=utf-8",
            Some("js") => "text/javascript; charset=utf-8",
            Some("wasm") => "application/wasm",
            Some("png") => "image/png",
            Some("svg") => "image/svg+xml",
            Some("woff2") => "font/woff2",
            _ => continue,
        };
        table += &format!("\"/{name}\" => Some(({mime:?},include_bytes!({path:?}).as_slice())),\n");
    }
    table += "_=>None,}";
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("web.rs"),
        table,
    )
    .unwrap();
}
