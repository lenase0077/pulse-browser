//! Build script that embeds a procedural 32x32 Pulse Browser icon into
//! `pulse-browser.exe` on Windows using `rc.exe` (zero external crates).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let Some(rc_exe) = find_rc_exe() else {
        println!("cargo:warning=rc.exe not found; skipping embedded Windows EXE icon");
        return;
    };

    let Ok(out_dir) = env::var("OUT_DIR") else {
        return;
    };
    let out = PathBuf::from(out_dir);
    let ico_path = out.join("pulse.ico");
    let rc_path = out.join("pulse.rc");
    let res_path = out.join("pulse.res");

    let ico = build_pulse_ico();
    if fs::write(&ico_path, ico).is_err() {
        return;
    }
    if fs::write(&rc_path, "1 ICON \"pulse.ico\"\n").is_err() {
        return;
    }

    let status = Command::new(&rc_exe)
        .current_dir(&out)
        .args(["/nologo", "/fo", "pulse.res", "pulse.rc"])
        .status();
    if let Ok(st) = status
        && st.success()
        && res_path.exists()
    {
        println!(
            "cargo:rustc-link-arg-bin=pulse-browser={}",
            res_path.display()
        );
    }
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(st) = Command::new("rc.exe").arg("/?").output()
        && (st.status.success() || !st.stdout.is_empty() || !st.stderr.is_empty())
    {
        return Some(PathBuf::from("rc.exe"));
    }
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let entries = fs::read_dir(kits_bin).ok()?;
    let mut versions: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path().join("x64").join("rc.exe"))
        .filter(|p| p.exists())
        .collect();
    versions.sort();
    versions.pop()
}

/// Generates a valid 32x32 32-bit BGRA Windows `.ico` matching the in-app Pulse emblem.
fn build_pulse_ico() -> Vec<u8> {
    const SIZE: u32 = 32;
    let and_row_bytes = (SIZE / 8) as usize; // 4 bytes per row (32-bit aligned)
    let xor_bytes = (SIZE * SIZE * 4) as usize;
    let and_bytes = (SIZE as usize) * and_row_bytes;
    let dib_header_size = 40usize;
    let image_size = dib_header_size + xor_bytes + and_bytes;

    let mut out = Vec::with_capacity(22 + image_size);

    // ICONDIR header (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = icon
    out.extend_from_slice(&1u16.to_le_bytes()); // count = 1

    // ICONDIRENTRY (16 bytes)
    out.push(SIZE as u8); // width
    out.push(SIZE as u8); // height
    out.push(0); // color count
    out.push(0); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bit count
    out.extend_from_slice(&(image_size as u32).to_le_bytes()); // bytes in res
    out.extend_from_slice(&22u32.to_le_bytes()); // image offset

    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&(dib_header_size as u32).to_le_bytes());
    out.extend_from_slice(&(SIZE as i32).to_le_bytes());
    out.extend_from_slice(&((SIZE * 2) as i32).to_le_bytes()); // doubled height for XOR + AND masks
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bpp
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&((xor_bytes + and_bytes) as u32).to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes()); // XPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // YPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // ClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // ClrImportant

    // Bottom-up BGRA pixels (32x32)
    for y in (0..SIZE).rev() {
        for x in 0..SIZE {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let cx = (fx - 16.0).abs() - 10.0;
            let cy = (fy - 16.0).abs() - 10.0;
            let outer = (cx.max(0.0).hypot(cy.max(0.0))) + cx.max(cy).min(0.0) - 5.0;
            if outer > 0.5 {
                out.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let bg_alpha = (0.5 - outer).clamp(0.0, 1.0);
            let mut r = 15.0_f32;
            let mut g = 17.0_f32;
            let mut b = 21.0_f32;
            if outer > -1.3 {
                r = 58.0;
                g = 64.0;
                b = 76.0;
            }
            let d = (fx - 16.0).abs() + (fy - 16.0).abs();
            let ring = (d - 9.2).abs();
            if ring < 1.8 {
                let t = (1.0 - ring / 1.8).clamp(0.0, 1.0);
                r += (255.0 - r) * t;
                g += (77.0 - g) * t;
                b += (95.0 - b) * t;
            } else if d < 4.0 {
                let t = (1.0 - d / 4.0).clamp(0.0, 1.0);
                r += (255.0 - r) * t;
                g += (120.0 - g) * t;
                b += (132.0 - b) * t;
            }
            out.push(b.round().clamp(0.0, 255.0) as u8);
            out.push(g.round().clamp(0.0, 255.0) as u8);
            out.push(r.round().clamp(0.0, 255.0) as u8);
            out.push((bg_alpha * 255.0).round() as u8);
        }
    }

    // AND mask (all zeros since alpha channel carries transparency)
    out.resize(out.len() + and_bytes, 0);
    out
}
