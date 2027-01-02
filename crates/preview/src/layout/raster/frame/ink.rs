use std::sync::{LazyLock, OnceLock};

fn decode(srgb: f32) -> f32 {
    if srgb <= 0.04045 {
        srgb / 12.92
    } else {
        ((srgb + 0.055) / 1.055).powf(2.4)
    }
}

pub(super) static LINEAR: LazyLock<[f32; 256]> =
    LazyLock::new(|| std::array::from_fn(|i| decode(i as f32 / 255.)));

// The darkest adjacent sRGB midpoints are 1 / (255 * 12.92) apart
// in linear light. Each 1/4096 bin can contain at most one midpoint.
const INVERSE_BINS: usize = 4096;

struct Inverse {
    bins: [u8; INVERSE_BINS],
    midpoints: [f32; 256],
}

static SRGB: LazyLock<Inverse> = LazyLock::new(|| {
    let midpoints = std::array::from_fn(|i| {
        if i == 255 {
            f32::INFINITY
        } else {
            decode((i as f32 + 0.5) / 255.)
        }
    });
    let bins = std::array::from_fn(|i| {
        let lower = i as f32 / INVERSE_BINS as f32;
        midpoints.partition_point(|&mid| mid <= lower) as u8
    });
    Inverse { bins, midpoints }
});

impl Inverse {
    fn encode(&self, linear: f32) -> u8 {
        let index = ((linear * INVERSE_BINS as f32) as usize).min(INVERSE_BINS - 1);
        let lower = self.bins[index];
        lower + u8::from(linear >= self.midpoints[usize::from(lower)])
    }
}

fn mul_alpha(a: u8, b: u8) -> u8 {
    ((u16::from(a) * u16::from(b) + 127) / 255) as u8
}

// At and above 48 ppem all sizes use the untreated coverage table.
const QUARTER_PPEM_LIMIT: usize = 48 * 4;
static BLACK_ON_WHITE: [OnceLock<[u8; 256]>; QUARTER_PPEM_LIMIT + 1] =
    [const { OnceLock::new() }; QUARTER_PPEM_LIMIT + 1];
static LIGHT_ON_DARK: [OnceLock<[u8; 256]>; QUARTER_PPEM_LIMIT + 1] =
    [const { OnceLock::new() }; QUARTER_PPEM_LIMIT + 1];

fn stem_coverage(coverage: u8, strength: f32, dark_ink: bool) -> f32 {
    let coverage = f32::from(coverage) / 255.;
    let remaining = 1. - coverage;
    let squared = remaining * remaining;
    // A stronger shoulder on dark ink preserves contrast when a hairline
    // covers only a fraction of its best device row. Both curves preserve
    // empty and fully covered pixels and taper back to geometric coverage.
    let lifted = 1. - if dark_ink { squared * squared } else { squared };
    coverage + strength * (lifted - coverage)
}

pub(super) struct Ink {
    rgba: [u8; 4],
    linear: [f32; 3],
    stem_strength: f32,
    decode: &'static [f32; 256],
    encode: &'static Inverse,
    neutral: bool,
    dark_ink: bool,
    common: Option<(u8, &'static [u8; 256])>,
}

impl Ink {
    pub(super) fn new(rgba: [u8; 4], ppem: f32, lcd: bool) -> Self {
        let [r, g, b, _] = rgba;
        let ppem_bin = ((ppem * 4.).round() as usize).clamp(1, QUARTER_PPEM_LIMIT);
        let size = ppem_bin as f32 / QUARTER_PPEM_LIMIT as f32;
        // Dark ink on light paper needs more coverage to retain contrast
        // after encoding a linear-light mixture.
        let dark_ink = r == 0 && g == 0 && b == 0;
        let stem_strength = if dark_ink {
            1. - size * size
        } else {
            1. - size
        };
        let decode = &*LINEAR;
        let encode = &*SRGB;
        let common = match rgba {
            [0, 0, 0, 255] if lcd => Some((255, &BLACK_ON_WHITE[ppem_bin])),
            [237, 237, 237, 255] if lcd => Some((31, &LIGHT_ON_DARK[ppem_bin])),
            _ => None,
        };
        let common = common.map(|(bg, slot)| {
            let table = slot.get_or_init(|| {
                let backdrop = decode[usize::from(bg)];
                let delta = decode[usize::from(r)] - backdrop;
                std::array::from_fn(|c| {
                    encode
                        .encode(backdrop + delta * stem_coverage(c as u8, stem_strength, dark_ink))
                })
            });
            (bg, table)
        });
        Self {
            rgba,
            linear: [r, g, b].map(|c| decode[usize::from(c)]),
            stem_strength,
            decode,
            encode,
            neutral: r == g && g == b,
            dark_ink,
            common,
        }
    }

    fn over_opaque(&self, channel: usize, backdrop: u8, coverage: f32) -> u8 {
        let backdrop = self.decode[usize::from(backdrop)];
        self.encode
            .encode(backdrop + (self.linear[channel] - backdrop) * coverage)
    }

    pub(super) fn lcd(&self, pixel: &mut [u8; 4], coverage: [u8; 3], clip: u8) {
        let [r, g, b] = coverage;
        if r | g | b == 0 || clip == 0 {
            return;
        }
        let mean = ((u16::from(r) + u16::from(g) + u16::from(b) + 1) / 3) as u8;
        if pixel[3] != 255 || clip != 255 || self.rgba[3] != 255 {
            self.gray(pixel, mean, clip);
            return;
        }
        if r & g & b == 255 {
            *pixel = self.rgba;
            return;
        }

        // Limit each channel to four 8-bit sRGB steps around the neutral
        // result, guaranteeing an eight-step spread on an achromatic edge.
        const CHANNEL_DELTA: u8 = 4;
        if let Some((bg, table)) = self.common
            && *pixel == [bg, bg, bg, 255]
        {
            let center = table[usize::from(mean)];
            let lower = center.saturating_sub(CHANNEL_DELTA);
            let upper = center.saturating_add(CHANNEL_DELTA);
            for (dst, cov) in pixel.iter_mut().zip(coverage) {
                *dst = table[usize::from(cov)].clamp(lower, upper);
            }
            return;
        }
        let mean_coverage = stem_coverage(mean, self.stem_strength, self.dark_ink);
        let centers = if self.neutral && pixel[0] == pixel[1] && pixel[1] == pixel[2] {
            [self.over_opaque(0, pixel[0], mean_coverage); 3]
        } else {
            std::array::from_fn(|channel| self.over_opaque(channel, pixel[channel], mean_coverage))
        };
        for (channel, (dst, (cov, center))) in pixel
            .iter_mut()
            .zip(coverage.into_iter().zip(centers))
            .enumerate()
        {
            *dst = if cov == mean {
                center
            } else {
                self.over_opaque(
                    channel,
                    *dst,
                    stem_coverage(cov, self.stem_strength, self.dark_ink),
                )
                .clamp(
                    center.saturating_sub(CHANNEL_DELTA),
                    center.saturating_add(CHANNEL_DELTA),
                )
            };
        }
    }

    pub(super) fn gray(&self, pixel: &mut [u8; 4], coverage: u8, clip: u8) {
        let alpha = mul_alpha(mul_alpha(self.rgba[3], coverage), clip);
        if alpha == 0 {
            return;
        }
        if alpha == 255 {
            *pixel = self.rgba;
            return;
        }
        let backdrop_alpha = pixel[3];
        if backdrop_alpha == 0 {
            let [r, g, b, _] = self.rgba;
            *pixel = [
                mul_alpha(r, alpha),
                mul_alpha(g, alpha),
                mul_alpha(b, alpha),
                alpha,
            ];
            return;
        }
        if backdrop_alpha == 255 {
            let weight = f32::from(alpha) / 255.;
            if self.neutral && pixel[0] == pixel[1] && pixel[1] == pixel[2] {
                let gray = self.over_opaque(0, pixel[0], weight);
                pixel[..3].fill(gray);
            } else {
                for (channel, dst) in pixel[..3].iter_mut().enumerate() {
                    *dst = self.over_opaque(channel, *dst, weight);
                }
            }
            return;
        }

        let remaining = 255 - alpha;
        let out_alpha = alpha + mul_alpha(remaining, backdrop_alpha);
        let backdrop_weight = f32::from(remaining) * f32::from(backdrop_alpha) / 255.;
        let weight = f32::from(alpha) / (f32::from(alpha) + backdrop_weight);
        for (channel, dst) in pixel[..3].iter_mut().enumerate() {
            // Recover sRGB before decoding. The pixmap stores premultiplied
            // sRGB bytes, so decoding those bytes directly would darken it.
            let straight =
                (u16::from(*dst) * 255 + u16::from(backdrop_alpha) / 2) / u16::from(backdrop_alpha);
            let srgb = self.over_opaque(channel, straight as u8, weight);
            *dst = mul_alpha(srgb, out_alpha);
        }
        pixel[3] = out_alpha;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_rounds_across_every_srgb_midpoint_including_the_toe() {
        for (i, &value) in LINEAR.iter().enumerate() {
            assert_eq!(SRGB.encode(value), i as u8);
        }
        for (i, &midpoint) in SRGB.midpoints[..255].iter().enumerate() {
            assert_eq!(SRGB.encode(midpoint.next_down()), i as u8);
            assert_eq!(SRGB.encode(midpoint), i as u8 + 1);
        }
        let mut black = [0, 0, 0, 255];
        Ink::new([255; 4], 48., false).gray(&mut black, 128, 255);
        assert_eq!(black, [188, 188, 188, 255]);
        let mut white = [255; 4];
        Ink::new([0, 0, 0, 255], 48., true).lcd(&mut white, [127; 3], 255);
        assert_eq!(white, [188, 188, 188, 255]);
    }

    #[test]
    fn dark_paper_midpoint_matches_independent_linear_light_reference() {
        let foreground = [237, 237, 237, 255];
        let background = [31, 31, 31, 255];
        let coverage = 128;
        let weight = f64::from(coverage) / 255.;
        // The neutral samples all fall in the nonlinear portion of sRGB.
        let decode = |channel: f64| ((channel / 255. + 0.055) / 1.055).powf(2.4);
        let predicted = weight * decode(f64::from(foreground[0]))
            + (1. - weight) * decode(f64::from(background[0]));
        let expected = (255. * (1.055 * predicted.powf(1. / 2.4) - 0.055)).round() as u8;
        assert_eq!(expected, 176);

        for ppem in [48., 96.] {
            let lcd = Ink::new(foreground, ppem, true);
            assert!(matches!(lcd.common, Some((31, _))));
            let mut lcd_pixel = background;
            let mut gray_pixel = background;
            lcd.lcd(&mut lcd_pixel, [coverage; 3], 255);
            Ink::new(foreground, ppem, false).gray(&mut gray_pixel, coverage, 255);

            for (path, pixel) in [("RGB LUT", lcd_pixel), ("general gray", gray_pixel)] {
                assert_eq!(pixel, [expected, expected, expected, 255], "{path}");
                let channel = f64::from(pixel[0]);
                let actual = decode(channel);
                assert!((decode(channel - 0.5)..decode(channel + 0.5)).contains(&predicted));
                eprintln!(
                    "DarkPaper {path} at {ppem} ppem: sRGB {}, predicted luminance {predicted:.8}, actual luminance {actual:.8}",
                    pixel[0],
                );
            }
        }
    }

    #[test]
    fn partial_coverage_and_clip_compose_premultiplied_alpha() {
        let ink = Ink::new([255, 0, 0, 128], 12., false);
        let mut pixel = [0, 0, 0, 0];
        ink.gray(&mut pixel, 128, 128);
        assert_eq!(pixel, [32, 0, 0, 32]);

        let mut pixel = [0, 0, 128, 128];
        ink.gray(&mut pixel, 128, 128);
        assert_eq!(pixel, [73, 0, 129, 144]);
        assert!(pixel[..3].iter().all(|&channel| channel <= pixel[3]));
        ink.gray(&mut pixel, 255, 0);
        assert_eq!(pixel, [73, 0, 129, 144]);

        let ink = Ink::new([255; 4], 12., true);
        let mut transparent = [0; 4];
        ink.lcd(&mut transparent, [0, 64, 224], 255);
        assert_eq!(transparent, [96; 4]);
        let mut clipped = [0, 0, 0, 255];
        ink.lcd(&mut clipped, [0, 64, 224], 128);
        assert_eq!(clipped, [120, 120, 120, 255]);
    }

    #[test]
    fn stem_darkening_tapers_and_neutral_edges_have_bounded_chroma() {
        let small = Ink::new([0, 0, 0, 255], 12., true);
        assert!(stem_coverage(128, small.stem_strength, small.dark_ink) > 0.85);
        for ppem in [48., 96.] {
            assert_eq!(Ink::new(small.rgba, ppem, true).stem_strength, 0.);
        }
        for (foreground, background) in [(0, 255), (255, 31)] {
            let ink = Ink::new([foreground, foreground, foreground, 255], 12., true);
            for coverage in [[5, 80, 157], [249, 166, 95]] {
                let mut pixel = [background, background, background, 255];
                ink.lcd(&mut pixel, coverage, 255);
                let low = *pixel[..3].iter().min().unwrap();
                let high = *pixel[..3].iter().max().unwrap();
                assert!((1..=8).contains(&(high - low)), "{pixel:?}");
                assert_eq!(pixel[3], 255);
            }
        }
    }

    #[test]
    fn common_paper_lookup_matches_the_general_blend() {
        for (fg, bg) in [(0, 255), (237, 31)] {
            for ppem in [1., 16.125, 47.75, 48., 96.] {
                let color = [fg, fg, fg, 255];
                let fast = Ink::new(color, ppem, true);
                let general = Ink::new(color, ppem, false);
                for g in 0..=255u8 {
                    let coverage = [g.saturating_sub(30), g, g.saturating_add(30)];
                    let mut cached = [bg, bg, bg, 255];
                    let mut calculated = cached;
                    fast.lcd(&mut cached, coverage, 255);
                    general.lcd(&mut calculated, coverage, 255);
                    assert_eq!(cached, calculated);
                }
            }
        }
    }
}
