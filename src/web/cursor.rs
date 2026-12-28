//! A CSS pointer whose shape is known, so `spill.wgsl` can keep stars behind it from spilling light.
//!
//! Both the SVG given to the browser and the signed-distance polygon in WGSL come from [`VERTS`] and
//! [`STROKE_WIDTH`], with `stroke-linejoin="round"`. Because a round stroke extends outward by
//! `STROKE_WIDTH / 2` in Euclidean distance, the rendered silhouette matches `sd_polygon(p) <= STROKE_WIDTH / 2`.

/// Vertices of the arrow polygon, in CSS pixels relative to the hotspot at `(0, 0)`.
pub const VERTS: [[f32; 2]; 7] = [
    [0.0, 0.0],
    [0.0, 16.5],
    [4.2, 12.6],
    [7.1, 18.8],
    [9.6, 17.6],
    [6.8, 11.5],
    [12.0, 11.5],
];

/// Outline thickness of the SVG polygon, in CSS pixels.
pub const STROKE_WIDTH: f32 = 1.6;
/// Margin around `(0, 0)` inside the SVG canvas so the outline around the tip is never clipped.
const HOTSPOT: [u32; 2] = [2, 2];
/// CSS pixel size of the SVG cursor image (fits `VERTS + HOTSPOT + STROKE_WIDTH / 2`).
const CANVAS_PX: u32 = 24;

/// CSS `cursor` value for `#map`: a sharp SVG pointer with exact CSS pixel size and hotspot.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn css_value() -> String {
    let points = VERTS
        .iter()
        .map(|&[x, y]| format!("{:.1},{:.1}", x + HOTSPOT[0] as f32, y + HOTSPOT[1] as f32))
        .collect::<Vec<_>>()
        .join(" ");
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{CANVAS_PX}' height='{CANVAS_PX}' viewBox='0 0 {CANVAS_PX} {CANVAS_PX}'>\
         <polygon points='{points}' fill='#f0f3fa' stroke='#0c1018' stroke-width='{STROKE_WIDTH:.1}' stroke-linejoin='round'/>\
         </svg>"
    );
    let encoded: String = svg
        .bytes()
        .map(|b| match b {
            b'<' => "%3C".to_string(),
            b'>' => "%3E".to_string(),
            b'#' => "%23".to_string(),
            b' ' => "%20".to_string(),
            _ => (b as char).to_string(),
        })
        .collect();
    format!("url(\"data:image/svg+xml,{encoded}\") {} {}, default", HOTSPOT[0], HOTSPOT[1])
}

/// WGSL constants describing [`VERTS`] for `spill.wgsl`.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn wgsl_constants() -> String {
    let n = VERTS.len();
    let max_x = VERTS.iter().map(|v| v[0]).fold(0.0_f32, f32::max);
    let max_y = VERTS.iter().map(|v| v[1]).fold(0.0_f32, f32::max);
    let elems = VERTS
        .iter()
        .map(|&[x, y]| format!("vec2f({x:?}, {y:?})"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "const CURSOR_COUNT: u32 = {n}u;\n\
         const CURSOR_VERTS = array<vec2f, {n}>({elems});\n\
         const CURSOR_STROKE_HALF: f32 = {:?};\n\
         const CURSOR_MAX = vec2f({max_x:?}, {max_y:?});\n",
        STROKE_WIDTH * 0.5,
    )
}

/// Set or clear our custom CSS cursor on `<canvas id="map">`.
///
/// `eframe` writes its `CursorIcon` onto `document.body.style.cursor`, so setting `cursor` on the
/// child `#map` overrides it without fighting `eframe`, and removing it falls straight back to
/// `eframe`'s native cursors (resize handles, links, text inputs).
#[cfg(target_arch = "wasm32")]
pub fn set_custom_cursor(active: bool) {
    use wasm_bindgen::JsCast as _;
    let Some(document) = web_sys::window().and_then(|w| w.document()) else { return };
    let Some(canvas) = document.get_element_by_id("map").and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
    else {
        return;
    };
    let style = canvas.style();
    if active {
        let _ = style.set_property("cursor", &css_value());
    } else {
        let _ = style.remove_property("cursor");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CPU mirror of `cursor_at` in `spill.wgsl` (signed distance in CSS pixels, <= 0 inside silhouette).
    fn signed_distance(p: [f32; 2]) -> f32 {
        let n = VERTS.len();
        let mut d = (p[0] - VERTS[0][0]).powi(2) + (p[1] - VERTS[0][1]).powi(2);
        let mut s = 1.0_f32;
        let mut j = n - 1;
        for i in 0..n {
            let a = VERTS[j];
            let b = VERTS[i];
            let e = [a[0] - b[0], a[1] - b[1]];
            let w = [p[0] - b[0], p[1] - b[1]];
            let t = ((w[0] * e[0] + w[1] * e[1]) / (e[0] * e[0] + e[1] * e[1])).clamp(0.0, 1.0);
            let q = [w[0] - e[0] * t, w[1] - e[1] * t];
            d = d.min(q[0] * q[0] + q[1] * q[1]);
            let c = [p[1] >= b[1], p[1] < a[1], e[0] * w[1] > e[1] * w[0]];
            if c.iter().all(|&x| x) || c.iter().all(|&x| !x) {
                s = -s;
            }
            j = i;
        }
        s * d.sqrt() - STROKE_WIDTH * 0.5
    }

    #[test]
    fn polygon_covers_arrow_and_leaves_notch_open() {
        // Hotspot tip is covered by the rounded stroke cap.
        assert!(signed_distance([0.0, 0.0]) < -0.5);
        // Body of the arrow and stem are inside.
        assert!(signed_distance([3.0, 8.0]) < -2.0);
        assert!(signed_distance([7.2, 15.5]) < -0.5);
        // Concave cutout between left wing and stem is outside.
        assert!(signed_distance([4.0, 16.5]) > 0.2);
        // Far outside is positive.
        assert!(signed_distance([-3.0, 5.0]) > 2.0);
        assert!(signed_distance([13.0, 5.0]) > 2.0);
    }

    #[test]
    fn svg_fits_canvas_and_encodes_safely() {
        let half = STROKE_WIDTH * 0.5;
        for &[x, y] in &VERTS {
            assert!(x + HOTSPOT[0] as f32 - half >= 0.0);
            assert!(y + HOTSPOT[1] as f32 - half >= 0.0);
            assert!(x + HOTSPOT[0] as f32 + half <= CANVAS_PX as f32);
            assert!(y + HOTSPOT[1] as f32 + half <= CANVAS_PX as f32);
        }
        let css = css_value();
        assert!(css.starts_with("url(\"data:image/svg+xml,"));
        assert!(css.ends_with(") 2 2, default"));
        assert!(!css.contains('#'));
        assert!(wgsl_constants().contains("CURSOR_VERTS"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn spill_and_show_wgsl_compile() {
        use crate::night_sky::{spill_weights, FADE_POWER, MAX_SPILL, MIN_ROOM, SPILL_FINEST, SPILL_SMOOTH};
        let instance = wgpu::Instance::default();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            return;
        };
        let (device, _) = pollster::block_on(adapter.request_device(&Default::default(), None)).unwrap();
        let tone = [&format!("const FADE_POWER = {FADE_POWER:?};\n"), include_str!("tone.wgsl")].concat();
        let [w0, w1, w2, w3] = spill_weights();
        let vec4 = |name: &str, [a, b, c, d]: [f32; 4]| format!("const {name} = vec4f({a:?}, {b:?}, {c:?}, {d:?});\n");
        let spill_constants = format!(
            "const MAX_SPILL = {MAX_SPILL:?};\n\
             const MIN_ROOM = {MIN_ROOM:?};\n\
             const SPILL_WEIGHTS = array<f32, 4>({w0:?}, {w1:?}, {w2:?}, {w3:?});\n"
        ) + &vec4("SPILL_SMOOTH", SPILL_SMOOTH)
            + &vec4("SPILL_FINEST", SPILL_FINEST)
            + &wgsl_constants();
        device.push_error_scope(wgpu::ErrorFilter::Validation);
        let _show = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("show"),
            source: wgpu::ShaderSource::Wgsl([tone.as_str(), include_str!("show.wgsl")].concat().into()),
        });
        let _spill = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spill"),
            source: wgpu::ShaderSource::Wgsl(
                [spill_constants.as_str(), tone.as_str(), include_str!("spill.wgsl")].concat().into(),
            ),
        });
        let err = pollster::block_on(device.pop_error_scope());
        assert!(err.is_none(), "WGSL validation error: {err:?}");
    }
}
