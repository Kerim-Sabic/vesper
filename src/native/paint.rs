use eframe::egui::{self, *};

pub const WHITE: Color32 = Color32::from_rgb(251, 250, 255);
pub const MINT: Color32 = Color32::from_rgb(117, 235, 197);
pub const LILAC: Color32 = Color32::from_rgb(201, 186, 255);
pub const DEEP: Color32 = Color32::from_rgb(28, 22, 51);
pub const RED: Color32 = Color32::from_rgb(237, 84, 107);
pub fn col(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}
#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: Color32,
    pub panel: Color32,
    pub line: Color32,
    pub well: Color32,
    pub text: Color32,
    pub sub: Color32,
    pub accent: Color32,
    pub primary: Color32,
    pub on: Color32,
}
pub fn theme(dark: bool) -> Theme {
    if dark {
        Theme {
            bg: col(0x101016),
            panel: col(0x1a1a23),
            line: col(0x313141),
            well: col(0x252530),
            text: WHITE,
            sub: col(0xaaaabb),
            accent: LILAC,
            primary: LILAC,
            on: DEEP,
        }
    } else {
        Theme {
            bg: col(0xf2f1f9),
            panel: Color32::WHITE,
            line: col(0xdddce7),
            well: col(0xe7e6f0),
            text: col(0x191929),
            sub: col(0x5d5b71),
            accent: col(0x6444b2),
            primary: col(0x6546bc),
            on: Color32::WHITE,
        }
    }
}
pub fn apply(ctx: &Context, dark: bool) {
    let t = theme(dark);
    let mut v = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.window_fill = t.panel;
    v.panel_fill = t.bg;
    v.extreme_bg_color = t.well;
    v.faint_bg_color = t.well;
    v.selection.bg_fill = col(0x7862b4);
    v.override_text_color = Some(t.text);
    v.widgets.inactive.bg_fill = t.well;
    v.window_stroke = Stroke::new(1., t.line);
    v.window_corner_radius = CornerRadius::same(18);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.animation_time = 0.17;
        s.spacing.item_spacing = vec2(9., 9.);
        s.spacing.button_padding = vec2(12., 7.);
        s.spacing.interact_size = vec2(26., 30.);
        s.text_styles
            .insert(TextStyle::Body, FontId::proportional(15.));
        s.text_styles.insert(TextStyle::Button, medium(14.));
        s.text_styles.insert(TextStyle::Heading, heavy(22.));
    });
}
pub fn fonts(ctx: &Context) {
    let mut defs = FontDefinitions::default();
    let normal = FontFamily::Proportional;
    for (name, file, family) in [
        ("text", "segoeui.ttf", normal.clone()),
        ("medium", "seguisb.ttf", FontFamily::Name("medium".into())),
        ("heavy", "segoeuib.ttf", FontFamily::Name("heavy".into())),
    ] {
        let mut list = defs.families[&normal].clone();
        if let Ok(data) = std::fs::read(
            std::path::PathBuf::from(
                std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()),
            )
            .join("Fonts")
            .join(file),
        ) {
            defs.font_data
                .insert(name.into(), std::sync::Arc::new(FontData::from_owned(data)));
            list.insert(0, name.to_string());
        }
        defs.families.insert(family, list);
    }
    ctx.set_fonts(defs);
}
pub fn medium(n: f32) -> FontId {
    FontId::new(n, FontFamily::Name("medium".into()))
}
pub fn heavy(n: f32) -> FontId {
    FontId::new(n, FontFamily::Name("heavy".into()))
}
pub fn rc(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}
pub fn text(ui: &Ui, at: Pos2, align: Align2, s: &str, font: FontId, ink: Color32) {
    ui.painter().text(at, align, s, font, ink);
}
pub fn boxy(ui: &Ui, r: Rect, radius: u8, c: Color32, line: Color32) {
    ui.painter()
        .rect(r, radius, c, Stroke::new(1., line), StrokeKind::Inside);
}
pub fn logo(p: &Painter, o: Pos2, scale: f32, color: Color32) {
    let poly = |pts: &[(f32, f32)], c| {
        p.add(Shape::convex_polygon(
            pts.iter().map(|(x, y)| o + vec2(*x, *y) * scale).collect(),
            c,
            Stroke::NONE,
        ));
    };
    poly(&[(0., 5.), (8., 7.), (19., 23.), (12., 23.)], color);
    poly(
        &[(12., 23.), (24., 7.), (31., 5.), (19., 23.)],
        col(0x9173ff),
    );
    for (x, y) in [(1., 1.), (1., -1.), (-1., -1.), (-1., 1.)] {
        poly(
            &[(16., 0.), (16. + 2. * x, 5.), (16., 5.)].map(|(a, b)| (a, 5. + (b - 5.) * y)),
            color,
        );
        poly(&[(16. + 5. * x, 5.), (16., 5. - 2. * y), (16., 5.)], color);
    }
}
pub fn icon(p: &Painter, o: Pos2, kind: &str, c: Color32, s: f32) {
    let v = |x: f32, y: f32| o + vec2(x, y) * (s / 20.);
    let pen = Stroke::new(1.6, c);
    let line = |a, b| {
        p.line_segment([a, b], pen);
    };
    let poly = |a: &[(f32, f32)]| {
        p.add(Shape::line(a.iter().map(|(x, y)| v(*x, *y)).collect(), pen));
    };
    let rect = |x, y, w, h, r: u8| {
        p.rect_stroke(
            Rect::from_two_pos(v(x, y), v(w, h)),
            r,
            pen,
            StrokeKind::Middle,
        );
    };
    let circle = |x, y, r| {
        p.circle_stroke(v(x, y), r * s / 20., pen);
    };
    match kind {
        "add" => {
            line(v(0., -7.), v(0., 7.));
            line(v(-7., 0.), v(7., 0.));
        }
        "next" => {
            line(v(-8., 0.), v(7., 0.));
            poly(&[(1., -6.), (7., 0.), (1., 6.)]);
        }
        "join" => {
            poly(&[(2., -8.), (8., -8.), (8., 8.), (2., 8.)]);
            line(v(-9., 0.), v(2., 0.));
            poly(&[(-3., -5.), (2., 0.), (-3., 5.)]);
        }
        "copy" => {
            rect(-3., -3., 8., 9., 2);
            poly(&[(-6., 4.), (-8., 4.), (-8., -8.), (3., -8.), (3., -6.)]);
        }
        "gear" => {
            circle(0., 0., 3.);
            circle(0., 0., 7.);
            for n in 0..8 {
                let a = Vec2::angled(n as f32 * std::f32::consts::FRAC_PI_4);
                p.line_segment([o + a * s * 0.33, o + a * s * 0.47], Stroke::new(2.7, c));
            }
        }
        "sun" => {
            circle(0., 0., 4.);
            for n in 0..8 {
                let a = Vec2::angled(n as f32 * std::f32::consts::FRAC_PI_4);
                line(o + a * s * 0.34, o + a * s * 0.47);
            }
        }
        "chat" => {
            rect(-8., -7., 8., 6., 4);
            poly(&[(-1., 6.), (-5., 9.), (-5., 6.)]);
            line(v(-4., -2.), v(4., -2.));
            line(v(-4., 1.5), v(1., 1.5));
        }
        "users" | "invite" => {
            circle(-3., -4., 3.4);
            poly(&[
                (-9., 7.),
                (-9., 5.),
                (-6., 2.),
                (0., 2.),
                (3., 5.),
                (3., 7.),
            ]);
            line(v(3., -1.), v(10., -1.));
            line(v(6.5, -4.5), v(6.5, 2.5));
        }
        "mic" | "mute" => {
            rect(-3., -9., 3., 3., 3);
            poly(&[
                (-6., -1.),
                (-6., 2.),
                (-4., 5.),
                (0., 6.),
                (4., 5.),
                (6., 2.),
                (6., -1.),
            ]);
            line(v(0., 6.), v(0., 9.));
        }
        "cam" | "off" => {
            rect(-9., -6., 3., 6., 3);
            poly(&[(3., -2.), (9., -5.), (9., 5.), (3., 2.)]);
        }
        "screen" => {
            rect(-9., -7., 9., 5., 2);
            line(v(0., 5.), v(0., 8.));
            line(v(-5., 8.), v(5., 8.));
            poly(&[(-4., 0.), (0., -4.), (4., 0.)]);
            line(v(0., -4.), v(0., 3.));
        }
        "float" => {
            rect(-9., -7., 9., 7., 3);
            p.rect_filled(Rect::from_two_pos(v(0., -1.), v(7., 5.)), 1, c);
        }
        "layout" => {
            rect(-9., -7., 9., 7., 3);
            line(v(2., -7.), v(2., 7.));
            line(v(2., 0.), v(9., 0.));
        }
        "lock" => {
            rect(-6., -1., 6., 8., 2);
            poly(&[
                (-4., -1.),
                (-4., -5.),
                (-2., -8.),
                (2., -8.),
                (4., -5.),
                (4., -1.),
            ]);
            line(v(0., 2.), v(0., 5.));
        }
        "check" => poly(&[(-7., 0.), (-2., 5.), (8., -6.)]),
        "close" => {
            line(v(-6., -6.), v(6., 6.));
            line(v(6., -6.), v(-6., 6.));
        }
        "end" => {
            poly(&[
                (-9., 2.),
                (-9., 5.),
                (-5., 5.),
                (-4., 1.),
                (4., 1.),
                (5., 5.),
                (9., 5.),
                (9., 2.),
                (7., -1.),
                (3., -3.),
                (-3., -3.),
                (-7., -1.),
                (-9., 2.),
            ]);
        }
        "moon" => {
            poly(&[
                (0., -8.),
                (-5., -6.),
                (-8., -2.),
                (-8., 2.),
                (-5., 6.),
                (-1., 8.),
                (4., 7.),
                (8., 2.),
                (4., 3.),
                (0., 1.),
                (-2., -3.),
                (0., -8.),
            ]);
        }
        "image" => {
            rect(-8., -8., 8., 8., 3);
            circle(-3., -3., 1.7);
            poly(&[(-8., 5.), (-4., 1.), (0., 4.), (4., 0.), (8., 4.)]);
        }
        "pin" => {
            rect(-8., -6., 8., 6., 2);
            line(v(-8., -1.), v(8., -1.));
        }
        _ => {}
    }
    if matches!(kind, "mute" | "off") {
        line(v(-8., -8.), v(8., 8.));
    }
}
pub fn button(
    ui: &mut Ui,
    id: &str,
    r: Rect,
    kind: &str,
    label: &str,
    fill: Color32,
    ink: Color32,
) -> Response {
    let response = ui
        .interact(r, ui.id().with(id), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.13);
    let r = if response.is_pointer_button_down_on() {
        r.shrink(1.5)
    } else {
        r.translate(vec2(0., -hover))
    };
    let radius = if r.width() <= r.height() + 1. {
        r.height() as u8 / 2
    } else {
        13
    };
    let p = ui.painter();
    p.rect_filled(r, radius, fill);
    p.rect_filled(r, radius, ink.gamma_multiply(0.08 * hover));
    if response.has_focus() {
        p.rect_stroke(
            r.expand(2.),
            radius,
            Stroke::new(1.4, LILAC),
            StrokeKind::Outside,
        );
    }
    let galley = p.layout_no_wrap(
        label.into(),
        medium(if r.height() >= 44. { 15. } else { 14. }),
        ink,
    );
    let offset = if kind.is_empty() {
        0.
    } else if label.is_empty() {
        20.
    } else {
        27.
    };
    let left = r.center().x - (galley.size().x + offset) / 2.;
    if !kind.is_empty() {
        icon(
            p,
            pos2(left + 10., r.center().y),
            kind,
            ink,
            if r.height() <= 34. { 16. } else { 19. },
        );
    }
    if !label.is_empty() {
        p.galley(
            pos2(left + offset, r.center().y - galley.size().y * 0.5),
            galley,
            ink,
        );
    }
    response
}
pub fn texture(ctx: &Context, name: &str, w: u32, h: u32, rgba: &[u8]) -> TextureHandle {
    ctx.load_texture(
        name,
        ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba),
        TextureOptions::LINEAR,
    )
}
pub fn room(ctx: &Context, index: usize) -> TextureHandle {
    let data: &[u8] = match index {
        1 => include_bytes!("../../web/orbit.png"),
        2 => include_bytes!("../../web/sundown.png"),
        _ => include_bytes!("../../web/lookout.png"),
    };
    let img = image::load_from_memory(data).expect("Room art").to_rgba8();
    texture(ctx, "room", img.width(), img.height(), &img)
}
pub fn picture(ui: &Ui, r: Rect, image: &TextureHandle, cover: bool, radius: u8) {
    let mut uv = Rect::from_min_max(Pos2::ZERO, pos2(1., 1.));
    let size = image.size_vec2();
    let rect = if cover {
        let factor = r.width() / size.x;
        let k = factor.max(r.height() / size.y);
        uv = Rect::from_center_size(pos2(0.5, 0.5), r.size() / (size * k));
        r
    } else {
        Rect::from_center_size(
            r.center(),
            size * (r.width() / size.x).min(r.height() / size.y),
        )
    };
    Image::new(image)
        .uv(uv)
        .corner_radius(radius)
        .paint_at(ui, rect);
}
pub fn shade(ui: &Ui, r: Rect) {
    let mut mesh = egui::Mesh::default();
    for (y, a) in [(0., 75), (0.24, 5), (0.49, 18), (0.8, 167), (1., 242)] {
        for x in [0., 1.] {
            let color = Color32::from_rgba_unmultiplied(7, 7, 21, a);
            mesh.colored_vertex(r.min + r.size() * vec2(x, y), color);
        }
    }
    for i in [0, 2, 4, 6] {
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 1, i + 2, i + 3);
    }
    ui.painter().add(Shape::mesh(mesh));
}
