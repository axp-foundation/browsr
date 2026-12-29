//! 2D and 3D CSS transform matrix decomposition, interpolation, and accumulation.

pub(super) const IDENTITY_MAT4: [f64; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

#[derive(Clone, Copy)]
struct Decomp2d {
    translate: [f64; 2],
    scale: [f64; 2],
    angle: f64,
    skew_x: f64,
}

fn decompose_2d(m: [f64; 6]) -> Option<Decomp2d> {
    let [mut r0x, mut r0y, mut r1x, mut r1y, tx, ty] = m;
    if (r0x * r1y - r0y * r1x).abs() < 1e-12 {
        return None;
    }
    let mut sx = (r0x * r0x + r0y * r0y).sqrt();
    if sx > 1e-12 {
        r0x /= sx;
        r0y /= sx;
    }
    let mut skew = r0x * r1x + r0y * r1y;
    r1x -= r0x * skew;
    r1y -= r0y * skew;
    let sy = (r1x * r1x + r1y * r1y).sqrt();
    if sy > 1e-12 {
        r1x /= sy;
        r1y /= sy;
        skew /= sy;
    }
    if r0x * r1y - r0y * r1x < 0.0 {
        r0x = -r0x;
        r0y = -r0y;
        sx = -sx;
        skew = -skew;
    }
    let angle = r0y.atan2(r0x);
    Some(Decomp2d {
        translate: [tx, ty],
        scale: [sx, sy],
        angle,
        skew_x: skew,
    })
}

fn recompose_2d(d: Decomp2d) -> [f64; 6] {
    let (s, c) = d.angle.sin_cos();
    let (r0x, r0y) = (c, s);
    let (r1x, r1y) = (-s + c * d.skew_x, c + s * d.skew_x);
    [
        r0x * d.scale[0],
        r0y * d.scale[0],
        r1x * d.scale[1],
        r1y * d.scale[1],
        d.translate[0],
        d.translate[1],
    ]
}

pub(super) fn interpolate_matrix_2d(a: [f64; 6], b: [f64; 6], t: f64) -> [f64; 6] {
    let (Some(d0), Some(d1)) = (decompose_2d(a), decompose_2d(b)) else {
        return if t < 0.5 { a } else { b };
    };
    let mut ang1 = d1.angle;
    let diff = ang1 - d0.angle;
    if diff > std::f64::consts::PI {
        ang1 -= std::f64::consts::TAU;
    } else if diff < -std::f64::consts::PI {
        ang1 += std::f64::consts::TAU;
    }
    let lerp = |x: f64, y: f64| x + (y - x) * t;
    recompose_2d(Decomp2d {
        translate: [
            lerp(d0.translate[0], d1.translate[0]),
            lerp(d0.translate[1], d1.translate[1]),
        ],
        scale: [
            lerp(d0.scale[0], d1.scale[0]),
            lerp(d0.scale[1], d1.scale[1]),
        ],
        angle: lerp(d0.angle, ang1),
        skew_x: lerp(d0.skew_x, d1.skew_x),
    })
}

pub(super) fn accumulate_matrix_2d(a: [f64; 6], b: [f64; 6]) -> [f64; 6] {
    let (Some(d0), Some(d1)) = (decompose_2d(a), decompose_2d(b)) else {
        return b;
    };
    recompose_2d(Decomp2d {
        translate: [
            d0.translate[0] + d1.translate[0],
            d0.translate[1] + d1.translate[1],
        ],
        scale: [
            d0.scale[0] + d1.scale[0] - 1.0,
            d0.scale[1] + d1.scale[1] - 1.0,
        ],
        angle: d0.angle + d1.angle,
        skew_x: d0.skew_x + d1.skew_x,
    })
}

#[derive(Clone, Copy)]
struct Decomp3d {
    translate: [f64; 3],
    scale: [f64; 3],
    skew: [f64; 3],
    perspective: [f64; 4],
    quat: [f64; 4],
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn len3(a: [f64; 3]) -> f64 {
    dot3(a, a).sqrt()
}
fn scale3(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn combine3(a: [f64; 3], b: [f64; 3], sa: f64, sb: f64) -> [f64; 3] {
    [
        a[0] * sa + b[0] * sb,
        a[1] * sa + b[1] * sb,
        a[2] * sa + b[2] * sb,
    ]
}

fn decompose_3d(raw: [f64; 16]) -> Option<Decomp3d> {
    if raw[15].abs() < 1e-12 || !raw.iter().all(|v| v.is_finite()) {
        return None;
    }
    let m: [f64; 16] = std::array::from_fn(|i| raw[i] / raw[15]);
    let mut pm = m;
    (pm[3], pm[7], pm[11], pm[15]) = (0.0, 0.0, 0.0, 1.0);
    if mat4_det(pm).abs() < 1e-12 {
        return None;
    }
    let perspective = if m[3] != 0.0 || m[7] != 0.0 || m[11] != 0.0 {
        let rhs = [m[3], m[7], m[11], m[15]];
        let inv = mat4_inverse(pm)?;
        let ti = mat4_transpose(inv);
        std::array::from_fn(|r| {
            ti[r] * rhs[0] + ti[4 + r] * rhs[1] + ti[8 + r] * rhs[2] + ti[12 + r] * rhs[3]
        })
    } else {
        [0.0, 0.0, 0.0, 1.0]
    };
    let translate = [m[12], m[13], m[14]];
    let mut r0 = [m[0], m[1], m[2]];
    let mut r1 = [m[4], m[5], m[6]];
    let mut r2 = [m[8], m[9], m[10]];
    let mut sx = len3(r0);
    r0 = scale3(r0, if sx > 1e-12 { 1.0 / sx } else { 1.0 });
    let mut xy = dot3(r0, r1);
    r1 = combine3(r1, r0, 1.0, -xy);
    let mut sy = len3(r1);
    r1 = scale3(r1, if sy > 1e-12 { 1.0 / sy } else { 1.0 });
    if sy > 1e-12 {
        xy /= sy;
    }
    let mut xz = dot3(r0, r2);
    r2 = combine3(r2, r0, 1.0, -xz);
    let mut yz = dot3(r1, r2);
    r2 = combine3(r2, r1, 1.0, -yz);
    let mut sz = len3(r2);
    r2 = scale3(r2, if sz > 1e-12 { 1.0 / sz } else { 1.0 });
    if sz > 1e-12 {
        xz /= sz;
        yz /= sz;
    }
    if dot3(r0, cross3(r1, r2)) < 0.0 {
        sx = -sx;
        sy = -sy;
        sz = -sz;
        r0 = scale3(r0, -1.0);
        r1 = scale3(r1, -1.0);
        r2 = scale3(r2, -1.0);
    }
    let quat = basis_to_quat(r0, r1, r2);
    Some(Decomp3d {
        translate,
        scale: [sx, sy, sz],
        skew: [xy, xz, yz],
        perspective,
        quat,
    })
}

fn basis_to_quat(r0: [f64; 3], r1: [f64; 3], r2: [f64; 3]) -> [f64; 4] {
    let trace = r0[0] + r1[1] + r2[2];
    if trace > 0.0 {
        let s = 0.5 / (trace + 1.0).sqrt();
        [
            (r1[2] - r2[1]) * s,
            (r2[0] - r0[2]) * s,
            (r0[1] - r1[0]) * s,
            0.25 / s,
        ]
    } else if r0[0] > r1[1] && r0[0] > r2[2] {
        let s = 2.0 * (1.0 + r0[0] - r1[1] - r2[2]).sqrt();
        [
            0.25 * s,
            (r1[0] + r0[1]) / s,
            (r2[0] + r0[2]) / s,
            (r1[2] - r2[1]) / s,
        ]
    } else if r1[1] > r2[2] {
        let s = 2.0 * (1.0 + r1[1] - r0[0] - r2[2]).sqrt();
        [
            (r1[0] + r0[1]) / s,
            0.25 * s,
            (r2[1] + r1[2]) / s,
            (r2[0] - r0[2]) / s,
        ]
    } else {
        let s = 2.0 * (1.0 + r2[2] - r0[0] - r1[1]).sqrt();
        [
            (r2[0] + r0[2]) / s,
            (r2[1] + r1[2]) / s,
            0.25 * s,
            (r0[1] - r1[0]) / s,
        ]
    }
}

fn slerp_quat(q0: [f64; 4], mut q1: [f64; 4], t: f64) -> [f64; 4] {
    let mut dot: f64 = q0.iter().zip(q1.iter()).map(|(a, b)| a * b).sum();
    if dot < 0.0 {
        dot = -dot;
        q1 = q1.map(|v| -v);
    }
    let dot = dot.clamp(-1.0, 1.0);
    if 1.0 - dot < 1e-6 {
        return std::array::from_fn(|i| q0[i] + (q1[i] - q0[i]) * t);
    }
    let theta = dot.acos();
    let sin_t = theta.sin();
    let w0 = ((1.0 - t) * theta).sin() / sin_t;
    let w1 = (t * theta).sin() / sin_t;
    std::array::from_fn(|i| q0[i] * w0 + q1[i] * w1)
}

fn recompose_3d(d: Decomp3d) -> [f64; 16] {
    let mut m = IDENTITY_MAT4;
    (m[3], m[7], m[11], m[15]) = (
        d.perspective[0],
        d.perspective[1],
        d.perspective[2],
        d.perspective[3],
    );
    let mut tr = IDENTITY_MAT4;
    (tr[12], tr[13], tr[14]) = (d.translate[0], d.translate[1], d.translate[2]);
    m = mat4_mul(m, tr);
    let [x, y, z, w] = d.quat;
    let mut rot = IDENTITY_MAT4;
    rot[0] = 1.0 - 2.0 * (y * y + z * z);
    rot[1] = 2.0 * (x * y + z * w);
    rot[2] = 2.0 * (x * z - y * w);
    rot[4] = 2.0 * (x * y - z * w);
    rot[5] = 1.0 - 2.0 * (x * x + z * z);
    rot[6] = 2.0 * (y * z + x * w);
    rot[8] = 2.0 * (x * z + y * w);
    rot[9] = 2.0 * (y * z - x * w);
    rot[10] = 1.0 - 2.0 * (x * x + y * y);
    m = mat4_mul(m, rot);
    let mut skew = IDENTITY_MAT4;
    if d.skew[2] != 0.0 {
        skew[9] = d.skew[2];
        m = mat4_mul(m, skew);
    }
    if d.skew[1] != 0.0 {
        let mut s = IDENTITY_MAT4;
        s[8] = d.skew[1];
        m = mat4_mul(m, s);
    }
    if d.skew[0] != 0.0 {
        let mut s = IDENTITY_MAT4;
        s[4] = d.skew[0];
        m = mat4_mul(m, s);
    }
    let mut sc = IDENTITY_MAT4;
    (sc[0], sc[5], sc[10]) = (d.scale[0], d.scale[1], d.scale[2]);
    mat4_mul(m, sc)
}

pub(super) fn interpolate_matrix_3d(a: [f64; 16], b: [f64; 16], t: f64) -> [f64; 16] {
    let (Some(d0), Some(d1)) = (decompose_3d(a), decompose_3d(b)) else {
        return if t < 0.5 { a } else { b };
    };
    let lerp = |x: f64, y: f64| x + (y - x) * t;
    recompose_3d(Decomp3d {
        translate: std::array::from_fn(|i| lerp(d0.translate[i], d1.translate[i])),
        scale: std::array::from_fn(|i| lerp(d0.scale[i], d1.scale[i])),
        skew: std::array::from_fn(|i| lerp(d0.skew[i], d1.skew[i])),
        perspective: std::array::from_fn(|i| lerp(d0.perspective[i], d1.perspective[i])),
        quat: slerp_quat(d0.quat, d1.quat, t),
    })
}

pub(super) fn accumulate_matrix_3d(a: [f64; 16], b: [f64; 16]) -> [f64; 16] {
    let (Some(d0), Some(d1)) = (decompose_3d(a), decompose_3d(b)) else {
        return b;
    };
    let [ax, ay, az, aw] = d0.quat;
    let [bx, by, bz, bw] = d1.quat;
    let quat = [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ];
    recompose_3d(Decomp3d {
        translate: std::array::from_fn(|i| d0.translate[i] + d1.translate[i]),
        scale: std::array::from_fn(|i| d0.scale[i] + d1.scale[i] - 1.0),
        skew: std::array::from_fn(|i| d0.skew[i] + d1.skew[i]),
        perspective: [
            d0.perspective[0] + d1.perspective[0],
            d0.perspective[1] + d1.perspective[1],
            d0.perspective[2] + d1.perspective[2],
            d0.perspective[3] + d1.perspective[3] - 1.0,
        ],
        quat,
    })
}

fn mat4_mul(a: [f64; 16], b: [f64; 16]) -> [f64; 16] {
    std::array::from_fn(|i| {
        let (c, r) = (i / 4, i % 4);
        a[r] * b[c * 4]
            + a[4 + r] * b[c * 4 + 1]
            + a[8 + r] * b[c * 4 + 2]
            + a[12 + r] * b[c * 4 + 3]
    })
}
fn mat4_transpose(m: [f64; 16]) -> [f64; 16] {
    std::array::from_fn(|i| m[(i % 4) * 4 + (i / 4)])
}
fn mat4_det(m: [f64; 16]) -> f64 {
    (0..4)
        .map(|c| (if c % 2 == 0 { 1.0 } else { -1.0 }) * m[c * 4] * minor3(m, 0, c))
        .sum()
}
fn mat4_inverse(m: [f64; 16]) -> Option<[f64; 16]> {
    let det = mat4_det(m);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    Some(std::array::from_fn(|i| {
        (if (i / 4 + i % 4) % 2 == 0 { 1.0 } else { -1.0 }) * minor3(m, i / 4, i % 4) * inv
    }))
}
fn minor3(m: [f64; 16], sr: usize, sc: usize) -> f64 {
    let (mut s, mut k) = ([0.0; 9], 0);
    for c in (0..4).filter(|&c| c != sc) {
        for r in (0..4).filter(|&r| r != sr) {
            s[k] = m[c * 4 + r];
            k += 1;
        }
    }
    s[0] * (s[4] * s[8] - s[5] * s[7]) - s[3] * (s[1] * s[8] - s[2] * s[7])
        + s[6] * (s[1] * s[5] - s[2] * s[4])
}

fn clamp_non_neg_length(len: super::types::Length) -> super::types::Length {
    match len {
        super::types::Length::Px(px) => super::types::Length::Px(px.max(0.0)),
        super::types::Length::Percent(p) => super::types::Length::Percent(p.max(0.0)),
        other => other,
    }
}

fn is_zero_length(len: super::types::Length) -> bool {
    match len {
        super::types::Length::Px(px) => px.abs() <= 1e-6,
        super::types::Length::Percent(p) => p.abs() <= 1e-6,
        _ => false,
    }
}

fn expand_quad_len(vals: &[super::types::Length]) -> Option<[super::types::Length; 4]> {
    match vals {
        [a] => Some([*a, *a, *a, *a]),
        [a, b] => Some([*a, *b, *a, *b]),
        [a, b, c] => Some([*a, *b, *c, *b]),
        [a, b, c, d] => Some([*a, *b, *c, *d]),
        _ => None,
    }
}

fn parse_clip_lens(raw: &str) -> Option<Vec<super::types::Length>> {
    let ctx = super::units::LengthContext::default();
    let toks = super::flex_grid::split_top_level_whitespace(raw);
    if toks.is_empty() {
        return None;
    }
    toks.into_iter()
        .map(|tok| {
            let l = super::units::parse_length_percentage(tok, &ctx)?;
            (!matches!(l, super::types::Length::Auto)).then_some(l)
        })
        .collect()
}

fn split_at_pos(inner: &str) -> (&str, Option<&str>) {
    let lower = inner.to_ascii_lowercase();
    if let Some(idx) = lower.find(" at ") {
        (inner[..idx].trim(), Some(inner[idx + 4..].trim()))
    } else {
        (inner.trim(), None)
    }
}

pub(super) fn try_interp_clip_radial(name: &str, s0: &str, s1: &str, t: f32) -> Option<String> {
    let prefix_len = name.len() + 1;
    let i0 = s0.get(prefix_len..)?.strip_suffix(')')?;
    let i1 = s1.get(prefix_len..)?.strip_suffix(')')?;
    let (r0_raw, p0_opt) = split_at_pos(i0);
    let (r1_raw, p1_opt) = split_at_pos(i1);
    let r0 = parse_clip_lens(r0_raw)?;
    let r1 = parse_clip_lens(r1_raw)?;
    let expected = if name == "circle" { 1 } else { 2 };
    if r0.len() != expected || r1.len() != expected {
        return None;
    }
    let rad_out: Vec<String> = r0
        .into_iter()
        .zip(r1)
        .map(|(a, b)| {
            let m = clamp_non_neg_length(super::keyframes_interp::interpolate_length(a, b, t));
            super::keyframes_interp_ext::fmt_length_clean(m)
        })
        .collect();
    if p0_opt.is_none() && p1_opt.is_none() {
        return Some(format!("{name}({})", rad_out.join(" ")));
    }
    let pos0 = parse_clip_lens(p0_opt.unwrap_or("50% 50%"))?;
    let pos1 = parse_clip_lens(p1_opt.unwrap_or("50% 50%"))?;
    if pos0.len() != 2 || pos1.len() != 2 {
        return None;
    }
    let pos_out: Vec<String> = pos0
        .into_iter()
        .zip(pos1)
        .map(|(a, b)| {
            let m = super::keyframes_interp::interpolate_length(a, b, t);
            super::keyframes_interp_ext::fmt_length_clean(m)
        })
        .collect();
    Some(format!(
        "{name}({} at {})",
        rad_out.join(" "),
        pos_out.join(" ")
    ))
}

fn split_inset_round(inner: &str) -> (&str, Option<&str>) {
    let lower = inner.to_ascii_lowercase();
    if let Some(idx) = lower.find(" round ") {
        (inner[..idx].trim(), Some(inner[idx + 7..].trim()))
    } else {
        (inner.trim(), None)
    }
}

pub(super) fn try_interp_clip_inset(s0: &str, s1: &str, t: f32) -> Option<String> {
    let i0 = s0.get(6..)?.strip_suffix(')')?;
    let i1 = s1.get(6..)?.strip_suffix(')')?;
    let (e0_raw, r0_opt) = split_inset_round(i0);
    let (e1_raw, r1_opt) = split_inset_round(i1);
    let e0 = expand_quad_len(&parse_clip_lens(e0_raw)?)?;
    let e1 = expand_quad_len(&parse_clip_lens(e1_raw)?)?;
    let edges: Vec<String> = (0..4)
        .map(|i| {
            let m = super::keyframes_interp::interpolate_length(e0[i], e1[i], t);
            super::keyframes_interp_ext::fmt_length_clean(m)
        })
        .collect();
    if r0_opt.is_none() && r1_opt.is_none() {
        return Some(format!("inset({})", edges.join(" ")));
    }
    let r0_str = r0_opt.unwrap_or("0px");
    let r1_str = r1_opt.unwrap_or("0px");
    if r0_str.contains('/') || r1_str.contains('/') {
        return None;
    }
    let r0 = expand_quad_len(&parse_clip_lens(r0_str)?)?;
    let r1 = expand_quad_len(&parse_clip_lens(r1_str)?)?;
    let radii: Vec<super::types::Length> = (0..4)
        .map(|i| clamp_non_neg_length(super::keyframes_interp::interpolate_length(r0[i], r1[i], t)))
        .collect();
    if radii.iter().all(|&r| is_zero_length(r)) {
        return Some(format!("inset({})", edges.join(" ")));
    }
    let r_fmt: Vec<String> = radii
        .into_iter()
        .map(super::keyframes_interp_ext::fmt_length_clean)
        .collect();
    Some(format!(
        "inset({} round {})",
        edges.join(" "),
        r_fmt.join(" ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_shape_interp_clamps_negative_radii() {
        assert_eq!(
            try_interp_clip_radial(
                "circle",
                "circle(0px at 50% 50%)",
                "circle(26px at 50% 50%)",
                -0.01
            )
            .as_deref(),
            Some("circle(0px at 50% 50%)")
        );
        assert_eq!(
            try_interp_clip_radial("circle", "circle(10px)", "circle(30px)", 0.4).as_deref(),
            Some("circle(18px)")
        );
        assert_eq!(
            try_interp_clip_radial(
                "ellipse",
                "ellipse(26px 26px at 50% 50%)",
                "ellipse(0px 0px at 50% 50%)",
                1.01
            )
            .as_deref(),
            Some("ellipse(0px 0px at 50% 50%)")
        );
        assert_eq!(
            try_interp_clip_inset(
                "inset(10% 10% 10% 10% round 26px)",
                "inset(10% 10% 10% 10%)",
                1.01
            )
            .as_deref(),
            Some("inset(10% 10% 10% 10%)")
        );
    }
}
