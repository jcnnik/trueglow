//! The case view: a stylized side view into the PC that shows which part lights up, and how.
//! Effects are previews of the hardware ones; they run at a similar pace but not in sync with the LEDs.

use super::*;
use egui::emath::GuiRounding as _;

/// How an effect moves. OpenRGB only gives names, so `of` sorts them by what they look like.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Motion {
    Still,
    Breathe,
    Blink,
    Cycle,
    Wave,
    Chase,
    Flicker,
}

impl Motion {
    pub fn of(mode: &sdk::Mode) -> Motion {
        match mode.name.as_str() {
            "Breathing" => Motion::Breathe,
            "Flashing" | "Strobe" | "Flash" => Motion::Blink,
            "Spectrum Cycle" | "Color Cycle" | "Neon" => Motion::Cycle,
            "Rainbow" | "Rainbow Wave" | "Wave" | "Water" | "Spring" => Motion::Wave,
            "Chase" | "Chase Fade" | "Scan" | "Stack" | "Cram" => Motion::Chase,
            "Random Flicker" | "Random" | "Music" => Motion::Flicker,
            _ if mode.takes_color() => Motion::Breathe,
            _ => Motion::Wave,
        }
    }
}

/// What the case view shows for one device type.
#[derive(Clone, Copy, PartialEq)]
pub struct Light {
    pub look: Look,
    /// Brightness from 0 to 1.
    pub level: f32,
    pub motion: Motion,
    pub speed: u8,
    pub reverse: bool,
}

impl Light {
    pub fn moves(&self) -> bool {
        self.look != Look::Off && self.motion != Motion::Still
    }

    /// Effect cycles per second. Blinking runs two flashes per cycle, so it stays at 2 Hz or below.
    fn rate(&self) -> f32 {
        0.12 + 0.88 * self.speed.min(100) as f32 / 100.0
    }

    /// Color and brightness (0 to 1) of LED `i` of `n` after `t` effect cycles.
    fn led(&self, i: usize, n: usize, t: f32) -> (Color32, f32) {
        let i = if self.reverse { n - 1 - i } else { i };
        let x = i as f32 / n as f32;
        let hue = |h: f32| match self.look {
            Look::Color(c) => c,
            _ => Color32::from(Hsva::new(h.rem_euclid(1.0), 0.9, 1.0, 1.0)),
        };
        match self.motion {
            _ if self.look == Look::Off => (Color32::BLACK, 0.0),
            Motion::Still => (hue(x), 1.0),
            Motion::Breathe => (hue(t * 0.25), 0.5 - 0.5 * (t * std::f32::consts::TAU).cos()),
            Motion::Blink => (hue(t * 0.25), if (t * 2.0).fract() < 0.5 { 1.0 } else { 0.0 }),
            Motion::Cycle => (hue(t * 0.5), 1.0),
            Motion::Wave => (hue(x - t), 1.0),
            Motion::Chase => {
                let behind = (t.fract() * n as f32 - i as f32).rem_euclid(n as f32);
                (hue(t * 0.25), (1.0 - behind / 3.5).max(0.0))
            }
            Motion::Flicker => {
                let step = (t * 5.0).floor();
                let noise = |k: f32| ((i as f32 * 12.99 + step * 78.23 + k).sin() * 43758.55).rem_euclid(1.0);
                (hue(noise(0.0)), 0.15 + 0.85 * noise(3.7))
            }
        }
    }
}

const LED_OFF: Color32 = Color32::from_rgb(0x2A, 0x2A, 0x2E);

fn scale(c: Color32, k: f32) -> [u8; 3] {
    [c.r(), c.g(), c.b()].map(|v| (v as f32 * k.clamp(0.0, 1.0)) as u8)
}

/// A soft round light: position, radius, color and strength in the middle.
type Glow = (Pos2, f32, Color32, f32);

/// Draws all lights as one mesh over `area`. The alpha of 0 makes it additive, so lights mix like real ones.
/// One mesh per light would be simpler, but egui dithers every mesh, and dozens on top of each other
/// add up to a visible pattern.
fn draw_glow(p: &egui::Painter, area: Rect, lights: &[Glow]) {
    const CELL: f32 = 5.0;
    if lights.iter().all(|l| l.3 <= 0.0) {
        return;
    }
    let (nx, ny) = ((area.width() / CELL).ceil() as u32, (area.height() / CELL).ceil() as u32);
    let mut mesh = Mesh::default();
    mesh.reserve_vertices(((nx + 1) * (ny + 1)) as usize);
    for y in 0..=ny {
        for x in 0..=nx {
            let at = area.min + area.size() * Vec2::new(x as f32 / nx as f32, y as f32 / ny as f32);
            let mut sum = [0.0_f32; 3];
            for &(pos, radius, c, strength) in lights {
                let d2 = at.distance_sq(pos) / (radius * radius);
                if d2 < 1.0 {
                    let k = strength * (1.0 - d2.sqrt()).powi(2);
                    for (s, v) in sum.iter_mut().zip([c.r(), c.g(), c.b()]) {
                        *s += v as f32 * k;
                    }
                }
            }
            // Bright spots approach full light softly instead of clipping, which keeps their hue.
            let top = sum[0].max(sum[1]).max(sum[2]);
            let k = if top > 0.0 { 200.0 * (1.0 - (-top / 200.0).exp()) / top } else { 0.0 };
            let [r, g, b] = sum.map(|v| (v * k).round() as u8);
            mesh.colored_vertex(at, Color32::from_rgba_premultiplied(r, g, b, 0));
            if x < nx && y < ny {
                let i = y * (nx + 1) + x;
                mesh.add_triangle(i, i + 1, i + nx + 1);
                mesh.add_triangle(i + 1, i + nx + 2, i + nx + 1);
            }
        }
    }
    p.add(mesh);
}

/// Draws the case with every LED lit the way its device is set up. `focus` dims every other device,
/// a changed device gets an outline for a moment. Returns the device type under the pointer and
/// whether it was clicked.
pub fn rig(ui: &mut Ui, size: Vec2, lit: [(i32, Light); 3], focus: Option<i32>, dual_chamber: bool) -> Option<(i32, bool)> {
    let (area, resp) = ui.allocate_exact_size(size, Sense::click());
    let ctx = ui.ctx().clone();
    let p = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));

    // Layout in millimeters: a 440 x 400 case with the rear on the left and an ATX board (244 x 305).
    let s = (area.width() / 440.0).min(area.height() / 400.0);
    let origin = area.center() - Vec2::new(220.0, 200.0) * s;
    let rects = |o: Pos2| move |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(o + Vec2::new(x, y) * s, Vec2::new(w, h) * s);
    let r = rects(origin);
    let grey = |v: u8| Color32::from_rgb(v, v, v + 2);
    let part = |rect: Rect, fill: Color32| {
        p.rect(rect, CornerRadius::same(2), fill, Stroke::new(1.0_f32, LINE2.gamma_multiply(0.8)), StrokeKind::Inside);
    };
    let lines = |o: Pos2| {
        let p = p.clone();
        move |x0: f32, y0: f32, x1: f32, y1: f32, c: Color32| {
            p.line_segment([o + Vec2::new(x0, y0) * s, o + Vec2::new(x1, y1) * s], Stroke::new(1.0_f32, c));
        }
    };
    let line = lines(origin);

    // Case, power supply cover and fans. The fans stay dark because Trueglow does not control them.
    p.rect(r(0.0, 0.0, 440.0, 400.0), CornerRadius::same(8), grey(0x0C), Stroke::new(1.0_f32, LINE2), StrokeKind::Inside);
    // In a dual-chamber case the power supply sits behind the board, so there are fans at the bottom instead of a
    // cover and a radiator at the top. The board moves down a little.
    let down = if dual_chamber { 30.0 } else { 0.0 };
    if dual_chamber {
        part(r(60.0, 10.0, 336.0, 22.0), grey(0x14));
        for i in 1..42 {
            line(60.0 + i as f32 * 8.0, 13.0, 60.0 + i as f32 * 8.0, 29.0, grey(0x1E));
        }
        for i in 0..3 {
            let x = 64.0 + i as f32 * 110.0;
            part(r(x, 366.0, 106.0, 24.0), grey(0x14));
            for k in 1..8 {
                let at = x + 106.0 * k as f32 / 8.0;
                line(at - 4.0, 371.0, at + 4.0, 385.0, grey(0x20));
            }
            p.rect_filled(r(x + 41.0, 373.0, 24.0, 10.0), CornerRadius::same(2), grey(0x1E));
        }
    } else {
        part(r(8.0, 328.0, 424.0, 64.0), grey(0x13));
        for i in 0..9 {
            let x = 300.0 + i as f32 * 12.0;
            line(x, 344.0, x, 376.0, grey(0x22));
        }
    }
    for (x, y, h) in [(12.0, 24.0, 118.0), (404.0, 14.0, 98.0), (404.0, 116.0, 98.0), (404.0, 218.0, 98.0)] {
        let y = y + down;
        part(r(x, y, 24.0, h), grey(0x14));
        for i in 1..8 {
            let at = y + h * i as f32 / 8.0;
            line(x + 5.0, at - 4.0, x + 19.0, at + 4.0, grey(0x20));
        }
        p.rect_filled(r(x + 7.0, y + h / 2.0 - 12.0, 10.0, 24.0), CornerRadius::same(2), grey(0x1E));
    }

    // Motherboard and everything on it.
    let on_board = origin + Vec2::new(0.0, down) * s;
    let (r, line) = (rects(on_board), lines(on_board));
    let board = r(46.0, 14.0, 244.0, 305.0);
    part(board, grey(0x15));
    for i in 0..6 {
        let d = i as f32 * 5.0;
        line(172.0, 64.0 + d, 206.0, 58.0 + d, grey(0x1F)); // CPU to memory
        line(120.0 + d, 122.0, 120.0 + d, 240.0, grey(0x1F)); // CPU to the lower slots
        line(120.0 + d, 240.0, 214.0, 258.0 + d, grey(0x1F)); // and on to the chipset
    }
    part(r(46.0, 14.0, 44.0, 112.0), grey(0x1D)); // rear I/O cover
    part(r(102.0, 20.0, 84.0, 18.0), grey(0x1E)); // VRM heatsinks
    part(r(94.0, 46.0, 15.0, 78.0), grey(0x1E));
    for i in 1..9 {
        line(102.0 + i as f32 * 9.3, 22.0, 102.0 + i as f32 * 9.3, 36.0, grey(0x2A));
        line(96.0, 46.0 + i as f32 * 8.7, 107.0, 46.0 + i as f32 * 8.7, grey(0x2A));
    }
    part(r(118.0, 50.0, 72.0, 72.0), grey(0x1C)); // CPU cooler
    let cpu = r(154.0, 86.0, 0.0, 0.0).min;
    p.circle(cpu, 28.0 * s, grey(0x22), Stroke::new(1.0_f32, grey(0x30)));
    p.circle(cpu, 19.0 * s, grey(0x1A), Stroke::new(1.0_f32, grey(0x2A)));
    part(r(276.0, 88.0, 10.0, 52.0), grey(0x1F)); // power connector
    part(r(118.0, 236.0, 84.0, 20.0), grey(0x1C)); // M.2 cover
    part(r(118.0, 290.0, 84.0, 8.0), grey(0x1C)); // lower slot
    part(r(214.0, 246.0, 58.0, 54.0), grey(0x1E)); // chipset heatsink
    for i in 0..4 {
        let d = i as f32 * 11.0;
        line(222.0 + d, 292.0, 240.0 + d, 254.0, grey(0x2A));
    }
    part(r(52.0, 252.0, 44.0, 58.0), grey(0x1D)); // audio cover, lit by the "PCH" zone
    let board_led = r(101.0, 252.0, 5.0, 58.0);

    // Four memory slots, sticks in the second and fourth.
    for x in [214.0, 225.0, 236.0, 247.0] {
        part(r(x + 2.0, 24.0, 5.0, 137.0), grey(0x11));
    }
    let sticks = [r(225.0, 26.0, 9.0, 133.0), r(247.0, 26.0, 9.0, 133.0)];
    for stick in sticks {
        part(stick, grey(0x20));
    }

    // Graphics card, seen from its long edge.
    let gpu = r(46.0, 166.0, 326.0, 60.0);
    part(r(38.0, 160.0, 8.0, 72.0), grey(0x26)); // slot bracket
    part(gpu, grey(0x1B));
    part(r(46.0, 166.0, 326.0, 6.0), grey(0x25)); // backplate
    for x in [62.0, 166.0, 270.0] {
        part(r(x, 200.0, 88.0, 22.0), grey(0x14)); // openings above the card's fans
        for i in 1..8 {
            line(x + i as f32 * 11.0, 203.0, x + i as f32 * 11.0 - 5.0, 219.0, grey(0x23));
        }
    }
    part(r(286.0, 176.0, 34.0, 12.0), grey(0x10)); // power socket
    let gpu_led = r(62.0, 181.0, 200.0, 6.0);

    // LEDs: strip, device, LEDs on it, lights drawn for it (one long bar can be a single LED), glow.
    let strip = |stick: Rect| stick.shrink2(Vec2::new(2.2, 4.0) * s);
    let strips = [
        (board_led, TYPE_MOTHERBOARD, 6, 6, 0.09),
        (strip(sticks[0]), TYPE_DRAM, 8, 8, 0.055),
        (strip(sticks[1]), TYPE_DRAM, 8, 8, 0.055),
        (gpu_led, TYPE_GPU, 1, 10, 0.08),
    ];
    let mut light: Vec<Glow> = Vec::new();
    let mut cores = Vec::new();
    for (kind, l) in lit {
        let id = egui::Id::new(("rig", kind));
        // Fixed ids, so colors and dimming also fade when switching between pages.
        let mut l = l;
        if let Look::Color(c) = l.look {
            let ch = |i: u8, v: u8| ctx.animate_value_with_time(id.with(i), v as f32, 0.2).round() as u8;
            l.look = Look::Color(Color32::from_rgb(ch(0, c.r()), ch(1, c.g()), ch(2, c.b())));
        }
        let power = ctx.animate_bool_with_time(id.with("on"), l.look != Look::Off, 0.25);
        let bright = ctx.animate_value_with_time(id.with("bright"), l.level, 0.2);
        let shown = 1.0 - 0.75 * ctx.animate_bool_with_time(id.with("dim"), focus.is_some_and(|f| f != kind), 0.25);
        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        let t = ctx.data_mut(|d| {
            let t = d.get_temp_mut_or(id.with("phase"), 0.0_f32);
            *t = (*t + dt * l.rate()).rem_euclid(1000.0);
            *t
        });
        for (rect, _, leds, n, strength) in strips.into_iter().filter(|x| x.1 == kind) {
            // Start on a whole pixel, so equal strips look equal.
            let rect = rect.translate(rect.min.round_to_pixels(ui.pixels_per_point()) - rect.min);
            let vertical = rect.height() > rect.width();
            for i in 0..n {
                let (a, b) = (i as f32 / n as f32, (i + 1) as f32 / n as f32);
                let piece = if vertical {
                    Rect::from_x_y_ranges(rect.x_range(), rect.top() + rect.height() * a..=rect.top() + rect.height() * b)
                } else {
                    Rect::from_x_y_ranges(rect.left() + rect.width() * a..=rect.left() + rect.width() * b, rect.y_range())
                };
                let (c, level) = l.led(i * leds / n, leds, t);
                let level = level * power * shown * bright;
                light.push((piece.center(), 95.0 * s, c, strength * level));
                light.push((piece.center(), 20.0 * s, c, 1.5 * strength * level));
                cores.push((piece, vertical, leds > 1, c, level));
            }
        }
    }
    draw_glow(&p, area, &light);
    for (piece, vertical, gap, c, level) in cores {
        let gap = if gap { 0.8 * s } else { 0.0 };
        let piece = piece.shrink2(if vertical { Vec2::new(0.0, gap) } else { Vec2::new(gap, 0.0) });
        p.rect_filled(piece, CornerRadius::ZERO, LED_OFF.lerp_to_gamma(c, level));
        // A brighter middle makes the strip look lit instead of painted. Black stays black.
        let [r, g, b] = scale(c, 1.0);
        let hot = c.lerp_to_gamma(Color32::WHITE, 0.55 * r.max(g).max(b) as f32 / 255.0);
        let core = piece.shrink2(if vertical { Vec2::new(piece.width() * 0.3, 0.0) } else { Vec2::new(0.0, piece.height() * 0.3) });
        p.rect_filled(core, CornerRadius::ZERO, hot.gamma_multiply(level));
    }

    // The outline marks the device under the pointer and, for a moment, the one that just changed.
    let ram = sticks[0].union(sticks[1]);
    let parts = [(TYPE_DRAM, ram), (TYPE_GPU, gpu), (TYPE_MOTHERBOARD, board)];
    let hovered = resp.hover_pos().and_then(|pos| parts.into_iter().find(|(_, rect)| rect.expand(3.0).contains(pos)));
    let now = ctx.input(|i| i.time);
    for (kind, l) in lit {
        let id = egui::Id::new(("rig-change", kind));
        let (last, at) = ctx.data_mut(|d| *d.get_temp_mut_or(id, (l, f64::NEG_INFINITY)));
        let at = if last == l { at } else { now };
        ctx.data_mut(|d| d.insert_temp(id, (l, at)));
        let fresh = (1.0 - (now - at) as f32 / 0.9).max(0.0);
        if fresh > 0.0 {
            ctx.request_repaint();
        }
        let alpha = if hovered.is_some_and(|(k, _)| k == kind) { 1.0 } else { fresh };
        if let Some((_, rect)) = parts.iter().find(|(k, _)| *k == kind).filter(|_| alpha > 0.0) {
            p.rect_stroke(rect.expand(3.0), CornerRadius::same(4), Stroke::new(1.0_f32, NAV_TEXT.gamma_multiply(alpha)), StrokeKind::Outside);
        }
    }
    let (kind, _) = hovered?;
    let clicked = resp.clicked();
    let name = KINDS.iter().find(|(k, _)| *k == kind).map_or("", |(_, n)| *n);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(name);
    Some((kind, clicked))
}

/// The same LEDs without the case, as a small still picture for a scene.
pub fn scene_lights(p: &egui::Painter, area: Rect, lit: &[(i32, Light); 3]) {
    let s = area.height() / 64.0;
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(area.center() + Vec2::new(x, y) * s, Vec2::new(w, h) * s);
    let strips = [
        (at(-40.0, -4.0, 2.0, 20.0), TYPE_MOTHERBOARD, 6),
        (at(10.0, -22.0, 3.0, 34.0), TYPE_DRAM, 8),
        (at(19.0, -22.0, 3.0, 34.0), TYPE_DRAM, 8),
        (at(-26.0, 20.0, 66.0, 2.0), TYPE_GPU, 12),
    ];
    let mut light: Vec<Glow> = Vec::new();
    let mut cores = Vec::new();
    for (rect, kind, n) in strips {
        let Some((_, l)) = lit.iter().find(|(k, _)| *k == kind) else { continue };
        let vertical = rect.height() > rect.width();
        for i in 0..n {
            let (a, b) = (i as f32 / n as f32, (i + 1) as f32 / n as f32);
            let piece = if vertical {
                Rect::from_x_y_ranges(rect.x_range(), rect.top() + rect.height() * a..=rect.top() + rect.height() * b)
            } else {
                Rect::from_x_y_ranges(rect.left() + rect.width() * a..=rect.left() + rect.width() * b, rect.y_range())
            };
            let (c, level) = l.led(i, n, 0.4);
            let level = level * l.level;
            light.push((piece.center(), 36.0 * s, c, 0.085 * level));
            cores.push((piece, c, level));
        }
    }
    draw_glow(p, area, &light);
    for (piece, c, level) in cores {
        p.rect_filled(piece, CornerRadius::ZERO, LED_OFF.lerp_to_gamma(c, level));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED_LIGHT: Look = Look::Color(Color32::from_rgb(255, 0, 0));

    fn light(look: Look, motion: Motion, reverse: bool) -> Light {
        Light { look, level: 1.0, motion, speed: 50, reverse }
    }

    #[test]
    fn previews_follow_the_effect() {
        let red = Color32::from_rgb(255, 0, 0);
        assert_eq!(light(RED_LIGHT, Motion::Still, false).led(3, 8, 9.9), (red, 1.0));
        let breathe = light(RED_LIGHT, Motion::Breathe, false);
        assert!(breathe.led(0, 8, 0.0).1 < 0.01 && breathe.led(0, 8, 0.5).1 > 0.99);
        let cycle = light(Look::Spectrum, Motion::Cycle, false);
        assert_eq!(cycle.led(0, 8, 0.3), cycle.led(7, 8, 0.3)); // all LEDs together
        let wave = |rev| light(Look::Spectrum, Motion::Wave, rev);
        assert_ne!(wave(false).led(0, 8, 0.3), wave(false).led(4, 8, 0.3)); // a gradient along the strip
        assert_eq!(wave(false).led(1, 8, 0.3), wave(true).led(6, 8, 0.3)); // mirrored when reversed
        assert_eq!(light(Look::Off, Motion::Wave, false).led(0, 1, 0.3).1, 0.0);
    }

    #[test]
    fn every_hardware_effect_moves_in_the_preview() {
        for d in sdk::mock::reference_devices() {
            for m in d.modes.iter().filter(|m| m.is_effect()) {
                let look = if m.takes_color() { RED_LIGHT } else { Look::Spectrum };
                let l = light(look, Motion::of(m), false);
                let frames: Vec<_> = (0..20).map(|k| l.led(0, 8, k as f32 * 0.07)).collect();
                assert!(l.moves() && frames.iter().any(|f| *f != frames[0]), "{}", m.name);
            }
        }
    }
}
