// The Trueglow logo, drawn in code: a ring of red, green and blue arcs around a white dot,
// on a dark rounded tile. Used by build.rs (exe icon) and the app (window icon, sidebar).
// No dependencies, so build.rs can `include!` this file.

/// Renders the logo as straight (non-premultiplied) RGBA, `size` x `size` pixels.
/// `tile` draws the dark rounded background used for app icons.
pub fn render(size: u32, tile: bool) -> Vec<u8> {
    const SS: u32 = 4; // supersampling per axis
    let small = size <= 20;
    // Thicker ring and no dot at tiny sizes, as in the design's 16 px variant.
    let (width, dot) = if small { (9.0, 0.0) } else if size <= 40 { (7.0, 7.0) } else { (6.0, 7.0) };
    let scale = if tile { 76.0 / 112.0 } else { 1.0 }; // logo inside the tile, as in the design
    let mut out = vec![0u8; (size * size * 4) as usize];
    for py in 0..size {
        for px in 0..size {
            let mut acc = [0.0f32; 4]; // premultiplied
            for sy in 0..SS {
                for sx in 0..SS {
                    // Sample position in the 64-unit design space.
                    let x = (px as f32 + (sx as f32 + 0.5) / SS as f32) / size as f32 * 64.0;
                    let y = (py as f32 + (sy as f32 + 0.5) / SS as f32) / size as f32 * 64.0;
                    let c = sample(x, y, tile, scale, width, dot, 64.0 / size as f32);
                    let a = c[3] as f32 / 255.0;
                    for i in 0..3 {
                        acc[i] += c[i] as f32 * a;
                    }
                    acc[3] += a;
                }
            }
            let n = (SS * SS) as f32;
            let a = acc[3] / n;
            let i = ((py * size + px) * 4) as usize;
            if a > 0.0 {
                for k in 0..3 {
                    out[i + k] = (acc[k] / n / a).round().clamp(0.0, 255.0) as u8;
                }
            }
            out[i + 3] = (a * 255.0).round() as u8;
        }
    }
    out
}

/// Color at one point of the 64x64 design space; alpha 0 is empty.
fn sample(x: f32, y: f32, tile: bool, scale: f32, width: f32, dot: f32, px: f32) -> [u8; 4] {
    let mut c = [0, 0, 0, 0];
    if tile {
        let d = rounded_rect(x, y, 15.0);
        if d < 0.0 {
            // 1 px border, but never thinner than one pixel at small sizes.
            c = if d > -px.max(0.6) { [0x2E, 0x2E, 0x32, 255] } else { [0x11, 0x11, 0x13, 255] };
        }
    }
    // Map into the logo's own 64-unit space.
    let (lx, ly) = (32.0 + (x - 32.0) / scale, 32.0 + (y - 32.0) / scale);
    let arcs: [(f32, [u8; 4]); 3] = [(-80.0, [0xFF, 0x6B, 0x6B, 255]), (40.0, [0x64, 0xDB, 0x8B, 255]), (160.0, [0x6B, 0x9B, 0xFF, 255])];
    for (start, color) in arcs {
        if arc_dist(lx, ly, start, 85.9, 22.0) < width / 2.0 {
            c = color;
        }
    }
    if dot > 0.0 && ((lx - 32.0).powi(2) + (ly - 32.0).powi(2)).sqrt() < dot {
        c = [0xF5, 0xF5, 0xF7, 255];
    }
    c
}

/// Signed distance to a 64x64 rounded square with corner radius `r`.
fn rounded_rect(x: f32, y: f32, r: f32) -> f32 {
    let qx = (x - 32.0).abs() - (32.0 - r);
    let qy = (y - 32.0).abs() - (32.0 - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - r
}

/// Distance from a point to the center line of an arc around (32, 32), angles in degrees,
/// clockwise on screen from 3 o'clock (like SVG). Ends are round caps.
fn arc_dist(x: f32, y: f32, start: f32, len: f32, r: f32) -> f32 {
    let (dx, dy) = (x - 32.0, y - 32.0);
    let ang = dy.atan2(dx).to_degrees();
    let rel = (ang - start).rem_euclid(360.0);
    if rel <= len {
        return ((dx * dx + dy * dy).sqrt() - r).abs();
    }
    let end = |a: f32| {
        let t = a.to_radians();
        ((x - 32.0 - r * t.cos()).powi(2) + (y - 32.0 - r * t.sin()).powi(2)).sqrt()
    };
    end(start).min(end(start + len))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(img: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [img[i], img[i + 1], img[i + 2], img[i + 3]]
    }

    #[test]
    fn draws_ring_dot_and_tile() {
        let s = 64;
        let img = render(s, true);
        assert_eq!(img.len(), (s * s * 4) as usize);
        assert_eq!(px(&img, s, 32, 32), [0xF5, 0xF5, 0xF7, 255], "white center dot");
        assert_eq!(px(&img, s, 0, 0)[3], 0, "rounded corner is transparent");
        assert_eq!(px(&img, s, 10, 32)[3], 255, "tile is opaque");
        // Green arc spans 40..126 degrees: straight below the center (90 degrees).
        let below = px(&img, s, 32, 32 + 15);
        assert!(below[1] > below[0] && below[1] > below[2], "green below center: {below:?}");
    }
}
