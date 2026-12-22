//! Tells the code which FFmpeg it is built against, and gives the Windows program its icon.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The bindings crate reports the versions.
    for v in ["7_0", "7_1", "8_0", "8_1", "9_0", "9_1"] {
        println!("cargo:rustc-check-cfg=cfg(ffmpeg_{v})");
        if std::env::var(format!("DEP_FFMPEG_FFMPEG_{v}")).is_ok_and(|x| x == "true") {
            println!("cargo:rustc-cfg=ffmpeg_{v}");
        }
    }
    let is = |k: &str, v: &str| std::env::var(format!("CARGO_CFG_TARGET_{k}")).is_ok_and(|x| x == v);
    if is("OS", "windows") && is("ENV", "msvc") {
        println!("cargo:rerun-if-changed=assets/icon/vlc-rust.ico");
        let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("vlc-rust.res");
        std::fs::write(&out, resources(&std::fs::read("assets/icon/vlc-rust.ico").unwrap(), env!("CARGO_PKG_VERSION"))).unwrap();
        println!("cargo:rustc-link-arg-bins={}", out.display());
    }
}

/// A compiled resource file, which the linker takes as it is: icon, version and manifest.
fn resources(ico: &[u8], version: &str) -> Vec<u8> {
    let mut out = vec![];
    entry(&mut out, 0, 0, &[]);
    let n = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut group = ico[..6].to_vec();
    for i in 0..n {
        let e = &ico[6 + i * 16..][..16];
        let at = |k: usize| u32::from_le_bytes(e[k..k + 4].try_into().unwrap()) as usize;
        entry(&mut out, 3, i as u16 + 1, &ico[at(12)..at(12) + at(8)]);
        group.extend(&e[..12]);
        group.extend((i as u16 + 1).to_le_bytes());
    }
    entry(&mut out, 14, 1, &group);
    entry(&mut out, 16, 1, &version_info(version));
    let manifest = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application></compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
    <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
  </windowsSettings></application>
</assembly>
"#;
    entry(&mut out, 24, 1, manifest.as_bytes());
    out
}

fn entry(out: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    for w in [0xFFFF, kind, 0xFFFF, name] {
        out.extend(w.to_le_bytes());
    }
    out.extend(0u32.to_le_bytes());
    // Moveable, pure, discardable; US English.
    out.extend(if kind == 0 { 0u16 } else { 0x1030 }.to_le_bytes());
    out.extend(if kind == 0 { 0u16 } else { 0x0409 }.to_le_bytes());
    out.extend([0u8; 8]);
    out.extend(data);
    pad(out);
}

fn pad(v: &mut Vec<u8>) {
    while !v.len().is_multiple_of(4) {
        v.push(0);
    }
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// A node of the version resource. `count` is what the format calls the length of the value.
fn node(key: &str, text: bool, count: usize, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut v = vec![0, 0];
    v.extend((count as u16).to_le_bytes());
    v.extend((text as u16).to_le_bytes());
    v.extend(wide(key));
    pad(&mut v);
    v.extend(value);
    for c in children {
        pad(&mut v);
        v.extend(c);
    }
    let n = (v.len() as u16).to_le_bytes();
    v[..2].copy_from_slice(&n);
    v
}

fn version_info(version: &str) -> Vec<u8> {
    let p: Vec<u32> = version.split('.').map(|x| x.parse().unwrap_or(0)).collect();
    let (hi, lo) = (p[0] << 16 | p[1], p[2] << 16);
    let fixed: Vec<u8> = [0xFEEF04BD, 0x10000, hi, lo, hi, lo, 0x3F, 0, 0x40004, 1, 0, 0, 0u32].iter().flat_map(|x| x.to_le_bytes()).collect();
    let texts = [("CompanyName", "sayem-commits"), ("FileDescription", "VLC Rust Edition"), ("FileVersion", version), ("InternalName", "vlc-rust"), ("OriginalFilename", "vlc-rust.exe"), ("ProductName", "VLC Rust Edition"), ("ProductVersion", version)];
    let table: Vec<Vec<u8>> = texts.iter().map(|(k, v)| node(k, true, v.encode_utf16().count() + 1, &wide(v), &[])).collect();
    let strings = node("StringFileInfo", true, 0, &[], &[node("040904B0", true, 0, &[], &table)]);
    let vars = node("VarFileInfo", true, 0, &[], &[node("Translation", false, 4, &[0x09, 0x04, 0xB0, 0x04], &[])]);
    node("VS_VERSION_INFO", false, fixed.len(), &fixed, &[strings, vars])
}
