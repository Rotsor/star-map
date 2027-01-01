use serde::{Deserialize, Serialize};
use std::f64::consts::{PI, TAU};

/// 3D unit vector on the celestial sphere (ICRS by default).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    #[inline]
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    #[inline]
    pub fn dot(self, o: Self) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    #[inline]
    pub fn cross(self, o: Self) -> Self {
        Self {
            x: self.y * o.z - self.z * o.y,
            y: self.z * o.x - self.x * o.z,
            z: self.x * o.y - self.y * o.x,
        }
    }

    #[inline]
    pub fn norm(self) -> f64 {
        self.dot(self).sqrt()
    }

    #[inline]
    pub fn normalize(self) -> Self {
        let n = self.norm();
        if n > 0.0 {
            Self::new(self.x / n, self.y / n, self.z / n)
        } else {
            Self::new(1.0, 0.0, 0.0)
        }
    }

    #[inline]
    pub fn scale(self, s: f64) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }

    #[inline]
    pub fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }

    #[inline]
    pub fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}

/// Convert (ra_deg, dec_deg) in ICRS to a 3D unit vector.
#[inline]
pub fn radec_deg_to_vec(ra_deg: f64, dec_deg: f64) -> Vec3 {
    radec_rad_to_vec(ra_deg.to_radians(), dec_deg.to_radians())
}

/// Convert (ra_rad, dec_rad) to a 3D unit vector.
#[inline]
pub fn radec_rad_to_vec(ra_rad: f64, dec_rad: f64) -> Vec3 {
    let cd = dec_rad.cos();
    Vec3::new(cd * ra_rad.cos(), cd * ra_rad.sin(), dec_rad.sin())
}

/// Convert a 3D unit vector to (ra_deg in [0, 360), dec_deg in [-90, 90]).
#[inline]
pub fn vec_to_radec_deg(v: Vec3) -> (f64, f64) {
    let (ra, dec) = vec_to_radec_rad(v);
    (ra.to_degrees(), dec.to_degrees())
}

/// Convert a 3D unit vector to (ra_rad in [0, 2pi), dec_rad in [-pi/2, pi/2]).
#[inline]
pub fn vec_to_radec_rad(v: Vec3) -> (f64, f64) {
    let vn = v.normalize();
    let mut ra = vn.y.atan2(vn.x);
    if ra < 0.0 {
        ra += TAU;
    }
    if ra >= TAU {
        ra = 0.0;
    }
    let dec = vn.z.clamp(-1.0, 1.0).asin();
    (ra, dec)
}

/// Standard Hipparcos ICRS -> Galactic rotation matrix.
const ICRS_TO_GAL: [[f64; 3]; 3] = [
    [-0.0548755604162154, -0.8734370902348850, -0.4838350155487132],
    [0.4941094278755837, -0.4448296299600112, 0.7469822444972189],
    [-0.8676661490190047, -0.1980763734312015, 0.4559837761750669],
];

/// Rotate an ICRS unit vector into Galactic Cartesian coordinates.
#[inline]
pub fn icrs_to_galactic(v: Vec3) -> Vec3 {
    Vec3::new(
        ICRS_TO_GAL[0][0] * v.x + ICRS_TO_GAL[0][1] * v.y + ICRS_TO_GAL[0][2] * v.z,
        ICRS_TO_GAL[1][0] * v.x + ICRS_TO_GAL[1][1] * v.y + ICRS_TO_GAL[1][2] * v.z,
        ICRS_TO_GAL[2][0] * v.x + ICRS_TO_GAL[2][1] * v.y + ICRS_TO_GAL[2][2] * v.z,
    )
}

/// Rotate a Galactic unit vector into ICRS Cartesian coordinates (transpose of ICRS_TO_GAL).
#[inline]
pub fn galactic_to_icrs(v: Vec3) -> Vec3 {
    Vec3::new(
        ICRS_TO_GAL[0][0] * v.x + ICRS_TO_GAL[1][0] * v.y + ICRS_TO_GAL[2][0] * v.z,
        ICRS_TO_GAL[0][1] * v.x + ICRS_TO_GAL[1][1] * v.y + ICRS_TO_GAL[2][1] * v.z,
        ICRS_TO_GAL[0][2] * v.x + ICRS_TO_GAL[1][2] * v.y + ICRS_TO_GAL[2][2] * v.z,
    )
}

/// Format RA in degrees as `HHh MMm SS.ss`.
pub fn format_ra_hms(ra_deg: f64) -> String {
    // Rounded before it is split, so that it never shows 60 seconds.
    let hundredths = (ra_deg.rem_euclid(360.0) * 24_000.0).round() as u64 % 8_640_000;
    let (h, m, s) = (hundredths / 360_000, hundredths / 6_000 % 60, hundredths % 6_000);
    format!("{:02}h {:02}m {:02}.{:02}s", h, m, s / 100, s % 100)
}

/// Format Dec in degrees as `+DD° MM' SS.s"`.
pub fn format_dec_dms(dec_deg: f64) -> String {
    let sign = if dec_deg < 0.0 { '-' } else { '+' };
    let tenths = (dec_deg.abs() * 36_000.0).round() as u64;
    let (d, m, s) = (tenths / 36_000, tenths / 600 % 60, tenths % 600);
    format!("{}{:02}° {:02}' {:02}.{}\"", sign, d, m, s / 10, s % 10)
}

/// Format an angular span (in degrees) human-readably (`°`, `'`, `"`).
pub fn format_angle(deg: f64) -> String {
    if deg >= 1.0 {
        format!("{:.2}°", deg)
    } else if deg * 60.0 >= 1.0 {
        format!("{:.2}'", deg * 60.0)
    } else {
        format!("{:.2}\"", deg * 3600.0)
    }
}

/// Parse user-entered RA (either decimal degrees like `83.82` or HMS like `05:35:17` / `5h 35m 17s`).
pub fn parse_ra_input(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Ok(v) = s.parse::<f64>() {
        return Some(v.rem_euclid(360.0));
    }
    let cleaned = s.replace(['h', 'H', 'm', 'M', 's', 'S', ':'], " ");
    let parts: Vec<f64> = cleaned
        .split_whitespace()
        .filter_map(|p| p.parse::<f64>().ok())
        .collect();
    if parts.is_empty() {
        return None;
    }
    let h = parts[0];
    let m = parts.get(1).copied().unwrap_or(0.0);
    let sec = parts.get(2).copied().unwrap_or(0.0);
    Some(((h + m / 60.0 + sec / 3600.0) * 15.0).rem_euclid(360.0))
}

/// Parse user-entered Dec (either decimal degrees like `-5.39` or DMS like `-05:23:28`).
pub fn parse_dec_input(s: &str) -> Option<f64> {
    let s = s.trim().replace('−', "-");
    if let Ok(v) = s.parse::<f64>() {
        return Some(v.clamp(-90.0, 90.0));
    }
    let sign = if s.starts_with('-') { -1.0 } else { 1.0 };
    let cleaned = s.trim_start_matches(['+', '-']).replace(['°', 'd', 'D', '\'', '"', ':'], " ");
    let parts: Vec<f64> = cleaned
        .split_whitespace()
        .filter_map(|p| p.parse::<f64>().ok())
        .collect();
    if parts.is_empty() {
        return None;
    }
    let d = parts[0].abs();
    let m = parts.get(1).copied().unwrap_or(0.0);
    let sec = parts.get(2).copied().unwrap_or(0.0);
    Some((sign * (d + m / 60.0 + sec / 3600.0)).clamp(-90.0, 90.0))
}

/// FITS / AVM TAN (Gnomonic) World Coordinate System for an astronomical image.
/// All pixel coordinates are referenced against `ref_width x ref_height` in FITS bottom-left coordinates.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TanWcs {
    pub ref_width: f64,
    pub ref_height: f64,
    /// FITS CRPIX1, CRPIX2 (bottom-left origin, y increases upward)
    pub crpix1: f64,
    pub crpix2: f64,
    /// ICRS CRVAL1 (RA deg), CRVAL2 (Dec deg)
    pub crval1_deg: f64,
    pub crval2_deg: f64,
    /// CD matrix in degrees per pixel: [CD1_1, CD1_2, CD2_1, CD2_2]
    pub cd: [f64; 4],
}

impl TanWcs {
    /// Construct a `TanWcs` from AVM `Scale` (s1, s2 in deg/px) and `Rotation` (deg).
    pub fn from_scale_rotation(
        ref_width: f64,
        ref_height: f64,
        crpix1: f64,
        crpix2: f64,
        crval1_deg: f64,
        crval2_deg: f64,
        scale_x_deg: f64,
        scale_y_deg: f64,
        rotation_deg: f64,
    ) -> Self {
        let r = rotation_deg.to_radians();
        let c = r.cos();
        let s = r.sin();
        Self {
            ref_width,
            ref_height,
            crpix1,
            crpix2,
            crval1_deg,
            crval2_deg,
            cd: [
                scale_x_deg * c,
                -scale_y_deg * s,
                scale_x_deg * s,
                scale_y_deg * c,
            ],
        }
    }

    #[inline]
    fn tangent_basis(&self) -> (Vec3, Vec3, Vec3) {
        let ra0 = self.crval1_deg.to_radians();
        let dec0 = self.crval2_deg.to_radians();
        let c0 = radec_rad_to_vec(ra0, dec0);
        let e0 = Vec3::new(-ra0.sin(), ra0.cos(), 0.0);
        let n0 = Vec3::new(-dec0.sin() * ra0.cos(), -dec0.sin() * ra0.sin(), dec0.cos());
        (c0, e0, n0)
    }

    /// Map normalized top-down image UV `(u in [0,1], v in [0,1])` -> ICRS unit vector.
    /// `u=0` is left, `u=1` is right; `v=0` is top, `v=1` is bottom.
    #[inline]
    pub fn uv_to_vec(&self, u: f64, v: f64) -> Vec3 {
        let x_fits = u * self.ref_width + 0.5;
        let y_fits = (1.0 - v) * self.ref_height + 0.5;
        let dx = x_fits - self.crpix1;
        let dy = y_fits - self.crpix2;
        let xi_rad = (self.cd[0] * dx + self.cd[1] * dy).to_radians();
        let eta_rad = (self.cd[2] * dx + self.cd[3] * dy).to_radians();
        let (c0, e0, n0) = self.tangent_basis();
        c0.add(e0.scale(xi_rad)).add(n0.scale(eta_rad)).normalize()
    }

    /// Map an ICRS unit vector -> normalized top-down image UV `(u, v)`.
    /// Returns `None` if behind the tangent hemisphere or singular matrix.
    pub fn vec_to_uv(&self, p: Vec3) -> Option<(f64, f64)> {
        let (c0, e0, n0) = self.tangent_basis();
        let z = p.dot(c0);
        if z <= 1e-6 {
            return None;
        }
        let xi_deg = (p.dot(e0) / z).to_degrees();
        let eta_deg = (p.dot(n0) / z).to_degrees();
        let det = self.cd[0] * self.cd[3] - self.cd[1] * self.cd[2];
        if det.abs() < 1e-30 {
            return None;
        }
        let dx = (self.cd[3] * xi_deg - self.cd[1] * eta_deg) / det;
        let dy = (-self.cd[2] * xi_deg + self.cd[0] * eta_deg) / det;
        let x_fits = dx + self.crpix1;
        let y_fits = dy + self.crpix2;
        let u = (x_fits - 0.5) / self.ref_width;
        let v = 1.0 - (y_fits - 0.5) / self.ref_height;
        Some((u, v))
    }

    /// Center of the image `(u=0.5, v=0.5)` in ICRS `(ra_deg, dec_deg)`.
    pub fn center_radec(&self) -> (f64, f64) {
        vec_to_radec_deg(self.uv_to_vec(0.5, 0.5))
    }

    /// Center unit vector.
    pub fn center_vec(&self) -> Vec3 {
        self.uv_to_vec(0.5, 0.5)
    }

    /// Approximate angular width and height of the image in degrees.
    pub fn angular_size_deg(&self) -> (f64, f64) {
        let px_scale_x = (self.cd[0].hypot(self.cd[2])).abs();
        let px_scale_y = (self.cd[1].hypot(self.cd[3])).abs();
        (self.ref_width * px_scale_x, self.ref_height * px_scale_y)
    }

    /// Apply an astrometric zero-point correction `(d_ra_cos_dec_arcsec, d_dec_arcsec)`
    /// (e.g. calibrated against ESA Gaia DR3 to align pre-Gaia press-release AVM headers).
    pub fn with_sky_offset_arcsec(&self, d_ra_cos_dec_arcsec: f64, d_dec_arcsec: f64) -> Self {
        let mut out = *self;
        let cos_dec = self.crval2_deg.to_radians().cos().abs().max(1e-6);
        out.crval1_deg =
            (self.crval1_deg + (d_ra_cos_dec_arcsec / 3600.0) / cos_dec).rem_euclid(360.0);
        out.crval2_deg = (self.crval2_deg + d_dec_arcsec / 3600.0).clamp(-89.9999, 89.9999);
        out
    }

    /// Native pixel scale in arcseconds per pixel.
    pub fn pixel_scale_arcsec(&self) -> f64 {
        let sx = self.cd[0].hypot(self.cd[2]);
        let sy = self.cd[1].hypot(self.cd[3]);
        0.5 * (sx + sy) * 3600.0
    }

    /// Bounding radius in radians from image center to farthest corner.
    pub fn bounding_radius_rad(&self) -> f64 {
        let c = self.center_vec();
        let corners = [
            self.uv_to_vec(0.0, 0.0),
            self.uv_to_vec(1.0, 0.0),
            self.uv_to_vec(1.0, 1.0),
            self.uv_to_vec(0.0, 1.0),
        ];
        corners
            .iter()
            .map(|p| c.dot(*p).clamp(-1.0, 1.0).acos())
            .fold(0.0_f64, f64::max)
    }
}

/// Extract embedded AVM (Astronomy Visualization Metadata) XMP WCS directly from JPEG file bytes.
pub fn parse_avm_wcs_from_bytes(bytes: &[u8]) -> Option<TanWcs> {
    // XMP packets live in the first ~128 KB of a JPEG
    let scan_len = bytes.len().min(256 * 1024);
    let text = String::from_utf8_lossy(&bytes[..scan_len]);
    let start = text.find("<x:xmpmeta")?;
    let end = text[start..].find("</x:xmpmeta>")?;
    let xmp = &text[start..start + end + "</x:xmpmeta>".len()];

    let extract_seq = |tag: &str| -> Option<Vec<f64>> {
        let open = format!("<avm:{}>", tag);
        let close = format!("</avm:{}>", tag);
        let s = xmp.find(&open)? + open.len();
        let e = xmp[s..].find(&close)?;
        let body = &xmp[s..s + e];
        let mut vals = Vec::new();
        let mut rest = body;
        while let Some(li_s) = rest.find("<rdf:li>") {
            let after = &rest[li_s + "<rdf:li>".len()..];
            if let Some(li_e) = after.find("</rdf:li>") {
                if let Ok(v) = after[..li_e].trim().parse::<f64>() {
                    vals.push(v);
                }
                rest = &after[li_e + "</rdf:li>".len()..];
            } else {
                break;
            }
        }
        if vals.is_empty() {
            None
        } else {
            Some(vals)
        }
    };

    let extract_scalar = |tag: &str| -> Option<f64> {
        // 1. Element form: <avm:Spatial.Rotation>-82.34</avm:Spatial.Rotation> (STScI)
        let open = format!("<avm:{}>", tag);
        let close = format!("</avm:{}>", tag);
        if let Some(s_idx) = xmp.find(&open) {
            let s = s_idx + open.len();
            if let Some(e) = xmp[s..].find(&close) {
                if let Ok(v) = xmp[s..s + e].trim().parse::<f64>() {
                    return Some(v);
                }
            }
        }
        // 2. Attribute form: avm:Spatial.Rotation="34.98" or '...' (ESA/Hubble & ESA/Webb)
        for quote in ['"', '\''] {
            let attr = format!("avm:{}={}", tag, quote);
            if let Some(s_idx) = xmp.find(&attr) {
                let s = s_idx + attr.len();
                if let Some(e) = xmp[s..].find(quote) {
                    if let Ok(v) = xmp[s..s + e].trim().parse::<f64>() {
                        return Some(v);
                    }
                }
            }
        }
        None
    };

    let dim = extract_seq("Spatial.ReferenceDimension")?;
    let pix = extract_seq("Spatial.ReferencePixel")?;
    let val = extract_seq("Spatial.ReferenceValue")?;
    if dim.len() < 2 || pix.len() < 2 || val.len() < 2 {
        return None;
    }

    if let Some(cd) = extract_seq("Spatial.CDMatrix") {
        if cd.len() >= 4 {
            return Some(TanWcs {
                ref_width: dim[0],
                ref_height: dim[1],
                crpix1: pix[0],
                crpix2: pix[1],
                crval1_deg: val[0],
                crval2_deg: val[1],
                cd: [cd[0], cd[1], cd[2], cd[3]],
            });
        }
    }

    let scale = extract_seq("Spatial.Scale")?;
    let rot = extract_scalar("Spatial.Rotation").unwrap_or(0.0);
    if scale.len() >= 2 {
        return Some(TanWcs::from_scale_rotation(
            dim[0], dim[1], pix[0], pix[1], val[0], val[1], scale[0], scale[1], rot,
        ));
    }

    None
}

/// Sky projection mode for the interactive viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Projection {
    Stereographic,
    Gnomonic,
    Orthographic,
}

impl Projection {
    pub const ALL: [Projection; 3] = [
        Projection::Stereographic,
        Projection::Gnomonic,
        Projection::Orthographic,
    ];

    pub fn label(self) -> &'static str {
        crate::i18n::t(match self {
            Projection::Stereographic => "Stereographic (Conformal)",
            Projection::Gnomonic => "Gnomonic / TAN (Flat)",
            Projection::Orthographic => "Orthographic (3D Globe)",
        })
    }
}

/// Double-precision celestial camera supporting 360,000x+ continuous zoom.
#[derive(Debug, Clone)]
pub struct SkyCamera {
    /// View center Right Ascension in degrees [0, 360)
    pub ra_deg: f64,
    /// View center Declination in degrees [-90, 90]
    pub dec_deg: f64,
    /// Vertical field of view in degrees (from 180° down to 0.0005°)
    pub fov_deg: f64,
    /// Roll angle in degrees (0 = North up, East left)
    pub roll_deg: f64,
    pub projection: Projection,
}

impl Default for SkyCamera {
    fn default() -> Self {
        Self {
            // Start looking at the Galactic Center / Southern Milky Way overview
            ra_deg: 266.4168,
            dec_deg: -29.0078,
            fov_deg: 90.0,
            roll_deg: 0.0,
            projection: Projection::Stereographic,
        }
    }
}

/// Cached camera basis for fast per-frame projection of thousands of mesh vertices.
#[derive(Debug, Clone, Copy)]
pub struct CameraView {
    pub center: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub projection: Projection,
    pub fov_deg: f64,
    pub scale: f64,
    /// Display DPI scale factor (`egui::Context::pixels_per_point`) so tile LOD picks
    /// true physical screen pixels rather than scaled logical points.
    pub pixels_per_point: f64,
    pub cx: f64,
    pub cy: f64,
    pub width: f64,
    pub height: f64,
}

impl SkyCamera {
    pub const MIN_FOV_DEG: f64 = 0.0004; // ~1.4 arcseconds vertical FOV!
    pub const MAX_FOV_DEG: f64 = 175.0;

    pub fn clamp(&mut self) {
        self.ra_deg = self.ra_deg.rem_euclid(360.0);
        self.dec_deg = self.dec_deg.clamp(-89.9999, 89.9999);
        self.fov_deg = self.fov_deg.clamp(Self::MIN_FOV_DEG, Self::MAX_FOV_DEG);
    }

    pub fn build_view(&self, rect: egui::Rect, pixels_per_point: f32) -> CameraView {
        let ra0 = self.ra_deg.to_radians();
        let dec0 = self.dec_deg.to_radians();
        let roll = self.roll_deg.to_radians();

        let center = radec_rad_to_vec(ra0, dec0);
        let east = Vec3::new(-ra0.sin(), ra0.cos(), 0.0);
        let north = Vec3::new(-dec0.sin() * ra0.cos(), -dec0.sin() * ra0.sin(), dec0.cos());

        // Astronomical sky convention: at roll=0, West (-east) is right, North (+north) is up.
        let right = east.scale(-roll.cos()).sub(north.scale(roll.sin()));
        let up = east.scale(-roll.sin()).add(north.scale(roll.cos()));

        let width = rect.width() as f64;
        let height = rect.height() as f64;
        let half_h = (height * 0.5).max(1.0);
        let fov_rad = self.fov_deg.to_radians();

        let scale = match self.projection {
            Projection::Stereographic => half_h / (2.0 * (fov_rad * 0.25).tan()),
            Projection::Gnomonic => {
                let half_fov = (fov_rad * 0.5).min(78.0_f64.to_radians());
                half_h / half_fov.tan()
            }
            Projection::Orthographic => {
                let half_fov = (fov_rad * 0.5).min(89.5_f64.to_radians());
                half_h / half_fov.sin()
            }
        };

        CameraView {
            center,
            right,
            up,
            projection: self.projection,
            fov_deg: self.fov_deg,
            scale,
            pixels_per_point: (pixels_per_point as f64).max(1.0),
            cx: rect.center().x as f64,
            cy: rect.center().y as f64,
            width,
            height,
        }
    }

    /// Pan the camera by screen pixel delta `(dx, dy)` smoothly at any zoom level.
    pub fn pan_by_pixels(&mut self, dx: f64, dy: f64, rect: egui::Rect) {
        let view = self.build_view(rect, 1.0);
        // Pick the sky point currently under (cx - dx, cy - dy) and make it the new center!
        if let Some(new_center) = view.unproject(view.cx - dx, view.cy - dy) {
            let (ra, dec) = vec_to_radec_deg(new_center);
            self.ra_deg = ra;
            self.dec_deg = dec;
            self.clamp();
        }
    }

    /// Zoom toward/away from a specific screen pixel `(mx, my)` so the star under the cursor stays fixed.
    pub fn zoom_at_pixel(&mut self, zoom_factor: f64, mx: f64, my: f64, rect: egui::Rect) {
        let view_before = self.build_view(rect, 1.0);
        let anchor_sky = view_before.unproject(mx, my);

        self.fov_deg = (self.fov_deg * zoom_factor).clamp(Self::MIN_FOV_DEG, Self::MAX_FOV_DEG);

        if let Some(anchor) = anchor_sky {
            let view_after = self.build_view(rect, 1.0);
            if let Some(after_at_mouse) = view_after.unproject(mx, my) {
                // Rotate center by the small angular difference between `after_at_mouse` and `anchor`
                let axis = after_at_mouse.cross(anchor);
                let sin_a = axis.norm();
                let cos_a = after_at_mouse.dot(anchor).clamp(-1.0, 1.0);
                if sin_a > 1e-12 {
                    let k = axis.scale(1.0 / sin_a);
                    let angle = sin_a.atan2(cos_a);
                    let c = view_after.center;
                    // Rodrigues rotation of `c` around `k` by `angle`
                    let rotated = c
                        .scale(angle.cos())
                        .add(k.cross(c).scale(angle.sin()))
                        .add(k.scale(k.dot(c) * (1.0 - angle.cos())));
                    let (ra, dec) = vec_to_radec_deg(rotated);
                    self.ra_deg = ra;
                    self.dec_deg = dec;
                    self.clamp();
                }
            }
        }
    }
}

impl CameraView {
    /// Project an ICRS unit vector to screen coordinates `(sx, sy)`.
    /// Returns `None` if behind the projection horizon.
    #[inline]
    pub fn project(&self, p: Vec3) -> Option<(f64, f64)> {
        let x = p.dot(self.right);
        let y = p.dot(self.up);
        let z = p.dot(self.center);

        let (px, py) = match self.projection {
            Projection::Stereographic => {
                if z <= -0.96 {
                    return None;
                }
                let k = 2.0 / (1.0 + z);
                (k * x, k * y)
            }
            Projection::Gnomonic => {
                if z <= 0.08 {
                    return None;
                }
                (x / z, y / z)
            }
            Projection::Orthographic => {
                if z <= 0.0 {
                    return None;
                }
                (x, y)
            }
        };

        Some((self.cx + px * self.scale, self.cy - py * self.scale))
    }

    /// Project to `egui::Pos2` (f32) after double-precision math.
    #[inline]
    pub fn project_pos2(&self, p: Vec3) -> Option<egui::Pos2> {
        let (sx, sy) = self.project(p)?;
        if !sx.is_finite() || !sy.is_finite() {
            return None;
        }
        // Guard against extreme off-screen stereographic explosion near the antipode (z -> -1),
        // while NEVER rejecting any front-hemisphere point (|px|, |py| <= 2.0 -> |dx| <= 2*scale)
        // at ultra-deep arcsecond zoom!
        let limit = (self.width.max(self.height) * 32.0).max(self.scale * 4.0);
        if (sx - self.cx).abs() > limit || (sy - self.cy).abs() > limit {
            return None;
        }
        Some(egui::pos2(sx as f32, sy as f32))
    }

    /// Unproject screen pixel `(sx, sy)` to an ICRS unit vector.
    pub fn unproject(&self, sx: f64, sy: f64) -> Option<Vec3> {
        let px = (sx - self.cx) / self.scale;
        let py = -(sy - self.cy) / self.scale;

        let (x, y, z) = match self.projection {
            Projection::Stereographic => {
                let r2 = px * px + py * py;
                let denom = 4.0 + r2;
                (4.0 * px / denom, 4.0 * py / denom, (4.0 - r2) / denom)
            }
            Projection::Gnomonic => {
                let inv = 1.0 / (1.0 + px * px + py * py).sqrt();
                (px * inv, py * inv, inv)
            }
            Projection::Orthographic => {
                let r2 = px * px + py * py;
                if r2 > 1.0 {
                    return None;
                }
                (px, py, (1.0 - r2).sqrt())
            }
        };

        Some(
            self.right
                .scale(x)
                .add(self.up.scale(y))
                .add(self.center.scale(z))
                .normalize(),
        )
    }

    /// Angular degrees per logical screen point at the center of the viewport.
    #[inline]
    pub fn deg_per_pixel(&self) -> f64 {
        // At center, small angle dtheta -> proj_unit = dtheta (all 3 projections!)
        (1.0 / self.scale).to_degrees()
    }

    /// Angular degrees per true physical display pixel at the center of the viewport.
    #[inline]
    pub fn deg_per_physical_pixel(&self) -> f64 {
        self.deg_per_pixel() / self.pixels_per_point
    }

    /// Arcseconds per true physical display pixel at the center of the viewport.
    #[inline]
    pub fn arcsec_per_physical_pixel(&self) -> f64 {
        self.deg_per_physical_pixel() * 3600.0
    }

    /// Approximate bounding angular radius (in radians) covering the viewport diagonal.
    pub fn bounding_radius_rad(&self) -> f64 {
        let half_diag_px = 0.5 * self.width.hypot(self.height);
        let max_proj = half_diag_px / self.scale;
        let r = match self.projection {
            Projection::Stereographic => 2.0 * (max_proj * 0.5).atan(),
            Projection::Gnomonic => max_proj.atan(),
            Projection::Orthographic => max_proj.min(1.0).asin(),
        };
        (r * 1.15).min(PI)
    }
}

/// Smooth animated camera fly-to transition.
#[derive(Debug, Clone)]
pub struct CameraAnimation {
    pub start_vec: Vec3,
    pub end_vec: Vec3,
    pub start_log_fov: f64,
    pub end_log_fov: f64,
    pub start_roll: f64,
    pub end_roll: f64,
    pub start_time: f64,
    pub duration: f64,
}

impl CameraAnimation {
    pub fn new(
        from: &SkyCamera,
        target_ra_deg: f64,
        target_dec_deg: f64,
        target_fov_deg: f64,
        now: f64,
        duration: f64,
    ) -> Self {
        Self {
            start_vec: radec_deg_to_vec(from.ra_deg, from.dec_deg),
            end_vec: radec_deg_to_vec(target_ra_deg, target_dec_deg),
            start_log_fov: from.fov_deg.ln(),
            end_log_fov: target_fov_deg.clamp(SkyCamera::MIN_FOV_DEG, SkyCamera::MAX_FOV_DEG).ln(),
            start_roll: from.roll_deg,
            end_roll: 0.0,
            start_time: now,
            duration: duration.max(0.05),
        }
    }

    /// Step the animation, updating `camera`. Returns `true` while still running.
    pub fn apply(&self, camera: &mut SkyCamera, now: f64) -> bool {
        let raw_t = ((now - self.start_time) / self.duration).clamp(0.0, 1.0);
        // Smooth cubic ease-in-out
        let t = if raw_t < 0.5 {
            4.0 * raw_t * raw_t * raw_t
        } else {
            1.0 - (-2.0 * raw_t + 2.0).powi(3) / 2.0
        };

        // Spherical linear interpolation (SLERP) on the celestial sphere
        let dot = self.start_vec.dot(self.end_vec).clamp(-1.0, 1.0);
        let omega = dot.acos();
        let interp = if omega < 1e-6 {
            self.start_vec
                .scale(1.0 - t)
                .add(self.end_vec.scale(t))
                .normalize()
        } else {
            let sin_o = omega.sin();
            self.start_vec
                .scale(((1.0 - t) * omega).sin() / sin_o)
                .add(self.end_vec.scale((t * omega).sin() / sin_o))
                .normalize()
        };

        let (ra, dec) = vec_to_radec_deg(interp);
        camera.ra_deg = ra;
        camera.dec_deg = dec;

        // Slight zoom-out arc during long slews across the sky for cinematic feel
        let arc_boost = if omega > 0.15 {
            (omega.min(1.5) * 0.6) * (t * PI).sin()
        } else {
            0.0
        };
        let log_fov = self.start_log_fov * (1.0 - t) + self.end_log_fov * t + arc_boost;
        camera.fov_deg = log_fov.exp().clamp(SkyCamera::MIN_FOV_DEG, SkyCamera::MAX_FOV_DEG);
        camera.roll_deg = self.start_roll * (1.0 - t) + self.end_roll * t;
        camera.clamp();

        raw_t < 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_never_show_60_seconds() {
        assert_eq!(format_dec_dms(6.999_999_9), "+07° 00' 00.0\"");
        assert_eq!(format_dec_dms(-5.39), "-05° 23' 24.0\"");
        assert_eq!(format_ra_hms(83.82), "05h 35m 16.80s");
        assert_eq!(format_ra_hms(359.999_999_9), "00h 00m 00.00s");
    }

    #[test]
    fn test_tan_wcs_roundtrip_and_galactic_center() {
        let gc = TanWcs {
            ref_width: 97501.0,
            ref_height: 107819.0,
            crpix1: 91817.0,
            crpix2: 95802.0,
            crval1_deg: 269.012781144,
            crval2_deg: -28.4497401326,
            cd: [
                1.507574706920e-05,
                2.657750600817e-05,
                2.657750600817e-05,
                -1.507574706920e-05,
            ],
        };
        let v = gc.uv_to_vec(0.37, 0.62);
        let (u2, v2) = gc.vec_to_uv(v).unwrap();
        assert!((u2 - 0.37).abs() < 1e-9);
        assert!((v2 - 0.62).abs() < 1e-9);

        let (ra, dec) = gc.center_radec();
        assert!((ra - 267.0).abs() < 1.0);
        assert!((dec - (-29.0)).abs() < 0.5);
    }

    #[test]
    fn test_galactic_icrs_roundtrip() {
        let gc_icrs = galactic_to_icrs(Vec3::new(1.0, 0.0, 0.0));
        let (ra, dec) = vec_to_radec_deg(gc_icrs);
        assert!((ra - 266.405).abs() < 0.05);
        assert!((dec - (-28.936)).abs() < 0.05);
        let back = icrs_to_galactic(gc_icrs);
        assert!((back.x - 1.0).abs() < 1e-12);
    }
}
