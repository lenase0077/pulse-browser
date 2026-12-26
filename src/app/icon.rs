use winit::window::Icon;

/// Procedurally builds a 32x32 RGBA window/taskbar icon matching the Pulse
/// black-steel + crimson diamond emblem (zero external crates or assets).
pub(super) fn build_pulse_window_icon() -> Option<Icon> {
    const SIZE: u32 = 32;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let idx = ((y * SIZE + x) * 4) as usize;
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            // Rounded square background SDF.
            let cx = (fx - 16.0).abs() - 10.0;
            let cy = (fy - 16.0).abs() - 10.0;
            let outer = (cx.max(0.0).hypot(cy.max(0.0))) + cx.max(cy).min(0.0) - 5.0;
            if outer > 0.5 {
                continue;
            }
            let bg_alpha = (0.5 - outer).clamp(0.0, 1.0);
            let mut r = 15.0_f32;
            let mut g = 17.0_f32;
            let mut b = 21.0_f32;
            // Subtle steel rim.
            if outer > -1.3 {
                r = 58.0;
                g = 64.0;
                b = 76.0;
            }
            // Crimson diamond ring.
            let d = (fx - 16.0).abs() + (fy - 16.0).abs();
            let ring = (d - 9.2).abs();
            if ring < 1.8 {
                let t = (1.0 - ring / 1.8).clamp(0.0, 1.0);
                r = r + (255.0 - r) * t;
                g = g + (77.0 - g) * t;
                b = b + (95.0 - b) * t;
            } else if d < 4.0 {
                // Bright inner pulse core.
                let t = (1.0 - d / 4.0).clamp(0.0, 1.0);
                r = r + (255.0 - r) * t;
                g = g + (120.0 - g) * t;
                b = b + (132.0 - b) * t;
            }
            rgba[idx] = r.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = (bg_alpha * 255.0).round() as u8;
        }
    }
    Icon::from_rgba(rgba, SIZE, SIZE).ok()
}
