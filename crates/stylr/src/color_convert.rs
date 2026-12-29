//! CSS Color 4 color space matrix conversions, powerless-component detection, and hue interpolation.

use super::color_spaces::HueInterpolation;
use super::color_value::{ColorSpace, ComputedColor};

const LAB_K: f64 = 24_389.0 / 27.0;
const LAB_E: f64 = 216.0 / 24_389.0;
const D50: [f64; 3] = [0.964_295_676_43, 1.0, 0.825_104_602_51];

const D50_TO_D65: [[f64; 3]; 3] = [
    [0.955_473_421_49, -0.023_098_454_95, 0.063_259_243_20],
    [-0.028_369_709_33, 1.009_995_398_08, 0.021_041_441_19],
    [0.012_314_014_86, -0.020_507_649_30, 1.330_365_926_24],
];
const D65_TO_D50: [[f64; 3]; 3] = [
    [1.047_929_792_54, 0.022_946_870_60, -0.050_192_266_29],
    [0.029_627_808_77, 0.990_434_426_75, -0.017_073_799_06],
    [-0.009_243_040_65, 0.015_055_191_49, 0.751_874_281_43],
];
const SRGB_LIN_TO_XYZ65: [[f64; 3]; 3] = [
    [0.412_390_799_27, 0.357_584_339_38, 0.180_480_788_40],
    [0.212_639_005_87, 0.715_168_678_77, 0.072_192_315_36],
    [0.019_330_818_72, 0.119_194_779_79, 0.950_532_152_25],
];
/// Conversion matrix from CIE XYZ D65 to linear-light sRGB.
pub const XYZ65_TO_SRGB_LIN: [[f64; 3]; 3] = [
    [3.240_969_941_90, -1.537_383_177_57, -0.498_610_760_29],
    [-0.969_243_636_28, 1.875_967_501_51, 0.041_555_057_41],
    [0.055_630_079_70, -0.203_976_958_89, 1.056_971_514_24],
];
const P3_LIN_TO_XYZ65: [[f64; 3]; 3] = [
    [0.486_570_948_65, 0.265_667_693_17, 0.198_217_285_23],
    [0.228_974_564_07, 0.691_738_521_84, 0.079_286_914_09],
    [0.0, 0.045_113_381_86, 1.043_944_368_90],
];
const XYZ65_TO_P3_LIN: [[f64; 3]; 3] = [
    [2.493_496_911_94, -0.931_383_617_92, -0.402_710_784_45],
    [-0.829_488_969_56, 1.762_664_060_32, 0.023_624_685_84],
    [0.035_845_830_24, -0.076_172_389_27, 0.956_884_524_01],
];
const A98_LIN_TO_XYZ65: [[f64; 3]; 3] = [
    [0.576_669_042_91, 0.185_558_237_91, 0.188_228_646_23],
    [0.297_344_975_25, 0.627_363_566_26, 0.075_291_458_50],
    [0.027_031_361_39, 0.070_688_852_54, 0.991_337_536_84],
];
const PROPHOTO_LIN_TO_XYZ50: [[f64; 3]; 3] = [
    [0.797_760_489_67, 0.135_185_837_18, 0.031_349_349_58],
    [0.288_071_128_23, 0.711_843_217_81, 0.000_085_653_96],
    [0.0, 0.0, 0.825_104_602_51],
];
const REC2020_LIN_TO_XYZ65: [[f64; 3]; 3] = [
    [0.636_958_048_30, 0.144_616_903_59, 0.168_880_975_16],
    [0.262_700_212_01, 0.677_998_071_52, 0.059_301_716_47],
    [0.0, 0.028_072_693_05, 1.060_985_057_71],
];

/// Convert `c` into `target` color space while carrying forward powerless components.
pub fn convert_with_powerless(
    c: ComputedColor,
    target: ColorSpace,
) -> ([Option<f64>; 3], [bool; 3]) {
    if c.space == target {
        return (c.channels, [false; 3]);
    }
    let [r, g, b] = c.to_srgb_f64();
    match target {
        ColorSpace::Hsl => {
            let (h, s, l) = srgb_to_hsl(r, g, b);
            let s_pct = s * 100.0;
            if s_pct <= 0.001 + 1e-6 {
                ([None, Some(0.0), Some(l * 100.0)], [true, false, false])
            } else {
                (
                    [h, Some(s_pct), Some(l * 100.0)],
                    [h.is_none(), false, false],
                )
            }
        }
        ColorSpace::Hwb => {
            let (h, _, _) = srgb_to_hsl(r, g, b);
            let w = r.min(g).min(b) * 100.0;
            let bl = (1.0 - r.max(g).max(b)) * 100.0;
            if w + bl >= 99.999 {
                let norm = w + bl;
                (
                    [None, Some(w * 100.0 / norm), Some(bl * 100.0 / norm)],
                    [true, false, false],
                )
            } else {
                ([h, Some(w), Some(bl)], [h.is_none(), false, false])
            }
        }
        ColorSpace::Lab => (
            xyz65_to_lab(to_xyz65(c.space, c.channels.map(|x| x.unwrap_or(0.0)))).map(Some),
            [false; 3],
        ),
        ColorSpace::Oklab => (
            xyz65_to_oklab(to_xyz65(c.space, c.channels.map(|x| x.unwrap_or(0.0)))).map(Some),
            [false; 3],
        ),
        ColorSpace::Lch => {
            let [l, a, bv] = xyz65_to_lab(to_xyz65(c.space, c.channels.map(|x| x.unwrap_or(0.0))));
            let ch = a.hypot(bv);
            if ch <= 0.0015 {
                ([Some(l), Some(0.0), None], [false, false, true])
            } else {
                (
                    [
                        Some(l),
                        Some(ch),
                        Some(bv.atan2(a).to_degrees().rem_euclid(360.0)),
                    ],
                    [false; 3],
                )
            }
        }
        ColorSpace::Oklch => {
            let [l, a, bv] =
                xyz65_to_oklab(to_xyz65(c.space, c.channels.map(|x| x.unwrap_or(0.0))));
            let ch = a.hypot(bv);
            if ch <= 0.000_004 {
                ([Some(l), Some(0.0), None], [false, false, true])
            } else {
                (
                    [
                        Some(l),
                        Some(ch),
                        Some(bv.atan2(a).to_degrees().rem_euclid(360.0)),
                    ],
                    [false; 3],
                )
            }
        }
        _ => {
            let xyz65 = to_xyz65(c.space, c.channels.map(|x| x.unwrap_or(0.0)));
            (from_xyz65(target, xyz65).map(Some), [false; 3])
        }
    }
}

/// Convert coordinates `v` from `space` into CIE XYZ D65.
pub fn to_xyz65(space: ColorSpace, v: [f64; 3]) -> [f64; 3] {
    match space {
        ColorSpace::Srgb => mul3(&SRGB_LIN_TO_XYZ65, v.map(srgb_to_lin)),
        ColorSpace::SrgbLinear => mul3(&SRGB_LIN_TO_XYZ65, v),
        ColorSpace::DisplayP3 => mul3(&P3_LIN_TO_XYZ65, v.map(srgb_to_lin)),
        ColorSpace::DisplayP3Linear => mul3(&P3_LIN_TO_XYZ65, v),
        ColorSpace::A98Rgb => mul3(&A98_LIN_TO_XYZ65, v.map(a98_to_lin)),
        ColorSpace::ProphotoRgb => mul3(
            &D50_TO_D65,
            mul3(&PROPHOTO_LIN_TO_XYZ50, v.map(prophoto_to_lin)),
        ),
        ColorSpace::Rec2020 => mul3(&REC2020_LIN_TO_XYZ65, v.map(rec2020_to_lin)),
        ColorSpace::XyzD50 => mul3(&D50_TO_D65, v),
        ColorSpace::XyzD65 => v,
        ColorSpace::Lab => mul3(&D50_TO_D65, lab_to_xyz50(v)),
        ColorSpace::Lch => {
            let r = v[2].to_radians();
            mul3(
                &D50_TO_D65,
                lab_to_xyz50([v[0], v[1] * r.cos(), v[1] * r.sin()]),
            )
        }
        ColorSpace::Oklab => oklab_to_xyz65(v),
        ColorSpace::Oklch => {
            let r = v[2].to_radians();
            oklab_to_xyz65([v[0], v[1] * r.cos(), v[1] * r.sin()])
        }
        ColorSpace::Hsl => mul3(
            &SRGB_LIN_TO_XYZ65,
            hsl_to_srgb(v[0], v[1] / 100.0, v[2] / 100.0).map(srgb_to_lin),
        ),
        ColorSpace::Hwb => mul3(
            &SRGB_LIN_TO_XYZ65,
            hwb_to_srgb(v[0], v[1] / 100.0, v[2] / 100.0).map(srgb_to_lin),
        ),
    }
}

/// Convert CIE XYZ D65 coordinates into `space`.
pub fn from_xyz65(space: ColorSpace, xyz65: [f64; 3]) -> [f64; 3] {
    match space {
        ColorSpace::Srgb => mul3(&XYZ65_TO_SRGB_LIN, xyz65).map(lin_to_srgb),
        ColorSpace::SrgbLinear => mul3(&XYZ65_TO_SRGB_LIN, xyz65),
        ColorSpace::DisplayP3 => mul3(&XYZ65_TO_P3_LIN, xyz65).map(lin_to_srgb),
        ColorSpace::DisplayP3Linear => mul3(&XYZ65_TO_P3_LIN, xyz65),
        ColorSpace::XyzD50 => mul3(&D65_TO_D50, xyz65),
        ColorSpace::XyzD65 => xyz65,
        _ => mul3(&XYZ65_TO_SRGB_LIN, xyz65).map(lin_to_srgb),
    }
}

/// Decode a gamma-encoded sRGB channel into linear-light sRGB.
pub fn srgb_to_lin(c: f64) -> f64 {
    let a = c.abs();
    if a <= 0.04045 {
        c / 12.92
    } else {
        c.signum() * ((a + 0.055) / 1.055).powf(2.4)
    }
}

/// Encode a linear-light sRGB channel into gamma-encoded sRGB.
pub fn lin_to_srgb(c: f64) -> f64 {
    let a = c.abs();
    if a <= 0.003_130_8 {
        12.92 * c
    } else {
        c.signum() * (1.055 * a.powf(1.0 / 2.4) - 0.055)
    }
}

fn a98_to_lin(c: f64) -> f64 {
    c.signum() * c.abs().powf(563.0 / 256.0)
}

fn prophoto_to_lin(c: f64) -> f64 {
    let a = c.abs();
    if a <= 1.0 / 32.0 {
        c / 16.0
    } else {
        c.signum() * a.powf(1.8)
    }
}

fn rec2020_to_lin(c: f64) -> f64 {
    let (alpha, beta, a) = (1.099_296_826_809_44, 0.018_053_968_510_807, c.abs());
    if a < beta * 4.5 {
        c / 4.5
    } else {
        c.signum() * ((a + alpha - 1.0) / alpha).powf(1.0 / 0.45)
    }
}

fn lab_to_xyz50([l, a, b]: [f64; 3]) -> [f64; 3] {
    let f1 = (l + 16.0) / 116.0;
    let fi = |t: f64| {
        if t * t * t > LAB_E {
            t * t * t
        } else {
            (116.0 * t - 16.0) / LAB_K
        }
    };
    let y = if l > LAB_K * LAB_E {
        f1.powi(3)
    } else {
        l / LAB_K
    };
    [
        fi(a / 500.0 + f1) * D50[0],
        y * D50[1],
        fi(f1 - b / 200.0) * D50[2],
    ]
}

fn xyz65_to_lab(xyz65: [f64; 3]) -> [f64; 3] {
    let d50 = mul3(&D65_TO_D50, xyz65);
    let f = |t: f64| {
        if t > LAB_E {
            t.cbrt()
        } else {
            (LAB_K * t + 16.0) / 116.0
        }
    };
    let [fx, fy, fz] = [0, 1, 2].map(|i| f(d50[i] / D50[i]));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

fn oklab_to_xyz65([l_in, a, b]: [f64; 3]) -> [f64; 3] {
    let l = (l_in + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let m = (l_in - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let s = (l_in - 0.089_484_177_5 * a - 1.291_485_548_0 * b).powi(3);
    let lin_srgb = [
        4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
        -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
        -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701_0 * s,
    ];
    mul3(&SRGB_LIN_TO_XYZ65, lin_srgb)
}

fn xyz65_to_oklab(xyz65: [f64; 3]) -> [f64; 3] {
    let [lr, lg, lb] = mul3(&XYZ65_TO_SRGB_LIN, xyz65);
    let l = (0.412_221_470_8 * lr + 0.536_332_536_3 * lg + 0.051_445_992_9 * lb).cbrt();
    let m = (0.211_903_498_2 * lr + 0.680_699_545_1 * lg + 0.107_396_956_6 * lb).cbrt();
    let s = (0.088_302_461_9 * lr + 0.281_718_837_6 * lg + 0.629_978_700_5 * lb).cbrt();
    [
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    ]
}

/// Convert cylindrical HSL (`h` in degrees, `s`/`l` in `0.0..=1.0`) to sRGB.
pub fn hsl_to_srgb(h: f64, s: f64, l: f64) -> [f64; 3] {
    let a = s * l.min(1.0 - l);
    [0.0, 8.0, 4.0].map(|n| {
        let k = (n + h / 30.0).rem_euclid(12.0);
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    })
}

fn srgb_to_hsl(r: f64, g: f64, b: f64) -> (Option<f64>, f64, f64) {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (d, l) = (max - min, 0.5 * (max + min));
    if d <= 1e-6 {
        return (None, 0.0, l);
    }
    let s = if l > 0.0 && l < 1.0 {
        (max - l) / l.min(1.0 - l)
    } else {
        0.0
    };
    let h = if (max - r).abs() <= 1e-9 {
        ((g - b) / d).rem_euclid(6.0)
    } else if (max - g).abs() <= 1e-9 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (Some((h * 60.0).rem_euclid(360.0)), s, l)
}

/// Convert cylindrical HWB (`h` in degrees, `w`/`b` in `0.0..=1.0`) to sRGB.
pub fn hwb_to_srgb(h: f64, w: f64, b: f64) -> [f64; 3] {
    if w + b >= 1.0 {
        [w / (w + b); 3]
    } else {
        hsl_to_srgb(h, 1.0, 0.5).map(|v| v * (1.0 - w - b) + w)
    }
}

/// Multiply a `3x3` matrix by a 3-element vector.
pub fn mul3(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

/// Interpolate two hue angles in degrees using the specified CSS Color 4 hue method.
pub fn interp_hue(h1: f64, h2: f64, w1: f64, w2: f64, method: HueInterpolation) -> f64 {
    let (mut a, mut b) = (h1.rem_euclid(360.0), h2.rem_euclid(360.0));
    let d = b - a;
    match method {
        HueInterpolation::Shorter if d > 180.0 => a += 360.0,
        HueInterpolation::Shorter if d < -180.0 => b += 360.0,
        HueInterpolation::Longer if d > 0.0 && d < 180.0 => a += 360.0,
        HueInterpolation::Longer if d > -180.0 && d <= 0.0 => b += 360.0,
        HueInterpolation::Increasing if b < a => b += 360.0,
        HueInterpolation::Decreasing if a < b => a += 360.0,
        _ => {}
    }
    (a * w1 + b * w2).rem_euclid(360.0)
}

/// Convert sRGB channels (`0.0..=1.0`) to Björn Ottosson OKLab `[L, a, b]`.
#[must_use]
pub fn srgb_to_oklab(r: f64, g: f64, b: f64) -> [f64; 3] {
    let [lr, lg, lb] = [r, g, b].map(srgb_to_lin);
    let l = (0.412_221_470_8 * lr + 0.536_332_536_3 * lg + 0.051_445_992_9 * lb).cbrt();
    let m = (0.211_903_498_2 * lr + 0.680_699_545_1 * lg + 0.107_396_956_6 * lb).cbrt();
    let s = (0.088_302_461_9 * lr + 0.281_718_837_6 * lg + 0.629_978_700_5 * lb).cbrt();
    [
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    ]
}

/// Convert OKLab coordinates into gamma-encoded sRGB channels.
pub fn oklab_to_srgb(l_in: f64, a_ch: f64, b_ch: f64) -> [f64; 3] {
    let l = (l_in + 0.396_337_777_4 * a_ch + 0.215_803_757_3 * b_ch).powi(3);
    let m = (l_in - 0.105_561_345_8 * a_ch - 0.063_854_172_8 * b_ch).powi(3);
    let s = (l_in - 0.089_484_177_5 * a_ch - 1.291_485_548_0 * b_ch).powi(3);
    [
        4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
        -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
        -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701_0 * s,
    ]
    .map(lin_to_srgb)
}

/// Convert OKLab (`L` in `0..=1`, `alpha` in `0..=1`) to RGBA bytes.
#[must_use]
pub fn oklab_to_srgb_u8(l: f64, a_ch: f64, b_ch: f64, alpha: f64) -> [u8; 4] {
    super::color_spaces::to_u8(oklab_to_srgb(l, a_ch, b_ch), alpha)
}
