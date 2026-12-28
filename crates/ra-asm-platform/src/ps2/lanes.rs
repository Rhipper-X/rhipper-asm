//! A row of a primitive's pixels, eight at a time, for what most primitives are: a frame buffer of
//! a word or half of one to a pixel, and not its own depth buffer. It does what `draw` does one by
//! one, a step for all eight before the next, on processors that have AVX2; the others draw every
//! pixel by itself.

use super::draw::{Shade, is_16};
use super::layout::{PSMCT24, PSMZ24};

/// Whether `shade`'s pixels may be drawn here.
pub(super) fn takes(shade: &Shade) -> bool {
    #[cfg(target_arch = "x86_64")]
    let able = std::arch::is_x86_feature_detected!("avx2");
    #[cfg(not(target_arch = "x86_64"))]
    let able = false;
    able && (matches!(shade.frame.2, 0 | PSMCT24 | 0x30 | PSMZ24) || is_16(shade.frame.2))
        && (shade.frame.0 != shade.depth.0 || !shade.reaches_depth())
}

#[cfg(target_arch = "x86_64")]
pub(super) use wide::run;

/// Never called: [`takes`] turns every primitive away.
#[cfg(not(target_arch = "x86_64"))]
pub(super) fn run<const TEXTURE: u8>(
    _: &super::draw::Draw,
    _: &super::draw::Memory,
    _: i32,
    _: std::ops::Range<i32>,
    _: &super::draw::Span,
) {
    unreachable!("no primitive is drawn eight pixels at a time here");
}

#[cfg(target_arch = "x86_64")]
mod wide {
    use std::arch::x86_64::*;
    use std::ops::Range;

    use super::super::draw::{Draw, Memory, Row, Span, Texels, Wrap, is_16};
    use super::super::gs::field;

    const N: usize = 8;

    /// Draws the pixels `across` of the row `y`, whose primitive [`super::takes`] said yes to.
    pub(in super::super) fn run<const TEXTURE: u8>(draw: &Draw, memory: &Memory, y: i32, across: Range<i32>, span: &Span) {
        // SAFETY: `takes` says yes only where the processor has what this is compiled for.
        unsafe { lanes::<TEXTURE>(draw, memory, y, across, span) }
    }

    /// Eight numbers of 64 bits, in two halves.
    type Doubles = [__m256d; 2];

    #[inline]
    #[target_feature(enable = "avx2")]
    fn ints(n: i32) -> __m256i {
        _mm256_set1_epi32(n)
    }

    /// `from` and `each` for every one of `at`.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn along(at: Doubles, from: f64, each: f64) -> Doubles {
        let (from, each) = (_mm256_set1_pd(from), _mm256_set1_pd(each));
        [_mm256_add_pd(from, _mm256_mul_pd(at[0], each)), _mm256_add_pd(from, _mm256_mul_pd(at[1], each))]
    }

    /// The largest whole numbers not above `at`, as `floor` has them.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn floors(at: Doubles) -> __m256i {
        let (low, high) = (_mm256_set1_pd(f64::from(i32::MIN)), _mm256_set1_pd(f64::from(i32::MAX)));
        let half = |at| _mm256_cvttpd_epi32(_mm256_floor_pd(_mm256_min_pd(_mm256_max_pd(at, low), high)));
        _mm256_set_m128i(half(at[1]), half(at[0]))
    }

    /// The whole parts of depths, as `as u32` makes them.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn depths(at: Doubles) -> __m256i {
        // Past 2^52 a number's lowest bits are its ones.
        let (most, ones) = (_mm256_set1_pd(f64::from(u32::MAX)), _mm256_set1_pd(4_503_599_627_370_496.0));
        let half = |at| {
            let held = _mm256_min_pd(_mm256_max_pd(at, _mm256_setzero_pd()), most);
            _mm256_castpd_ps(_mm256_add_pd(_mm256_floor_pd(held), ones))
        };
        _mm256_permute4x64_epi64::<0xd8>(_mm256_castps_si256(_mm256_shuffle_ps::<0x88>(half(at[0]), half(at[1]))))
    }

    /// The texels the coordinates are of, as `Wrap::of` has it.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn wrapped(wrap: Wrap, at: __m256i) -> __m256i {
        let at = _mm256_or_si256(_mm256_and_si256(at, ints(wrap.and)), ints(wrap.or));
        _mm256_min_epi32(_mm256_max_epi32(at, ints(wrap.low)), ints(wrap.high))
    }

    /// The eight texels at `x` and `y`, which [`wrapped`] made of wraps `lanes` checked.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn fetched(texels: &Texels, x: __m256i, y: __m256i) -> __m256i {
        let at = _mm256_add_epi32(_mm256_mullo_epi32(y, ints(texels.across as i32)), x);
        // SAFETY: the texels are as many as the wraps reach, and nobody decodes while others draw.
        unsafe { _mm256_i32gather_epi32::<4>(texels.colours.as_ptr().cast(), at) }
    }

    /// The part `c` of each colour.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn part(of: __m256i, c: i32) -> __m256i {
        _mm256_and_si256(_mm256_srl_epi32(of, _mm_cvtsi32_si128(8 * c)), ints(0xff))
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn parts(of: __m256i) -> [__m256i; 4] {
        [part(of, 0), part(of, 1), part(of, 2), part(of, 3)]
    }

    /// As `nearest` and, for a `TEXTURE` of 2, `smooth`.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn sampled<const TEXTURE: u8>(texels: &Texels, wrap: [Wrap; 2], [u, v]: [Doubles; 2]) -> __m256i {
        if TEXTURE != 2 {
            return fetched(texels, wrapped(wrap[0], floors(u)), wrapped(wrap[1], floors(v)));
        }
        // Sixteenths of a texel, whose middles are where the colours are whole.
        let sixteen = _mm256_set1_pd(16.0);
        let fine = |at: Doubles| _mm256_sub_epi32(floors([_mm256_mul_pd(at[0], sixteen), _mm256_mul_pd(at[1], sixteen)]), ints(8));
        let (u, v) = (fine(u), fine(v));
        let next = |at| _mm256_add_epi32(_mm256_srai_epi32::<4>(at), ints(1));
        let (left, right) = (wrapped(wrap[0], _mm256_srai_epi32::<4>(u)), wrapped(wrap[0], next(u)));
        let (top, bottom) = (wrapped(wrap[1], _mm256_srai_epi32::<4>(v)), wrapped(wrap[1], next(v)));
        let (fu, fv) = (_mm256_and_si256(u, ints(15)), _mm256_and_si256(v, ints(15)));
        let (gu, gv) = (_mm256_sub_epi32(ints(16), fu), _mm256_sub_epi32(ints(16), fv));
        // Two colours to a word, sixteen bits each: the shares are 256 in all, so none is too large.
        let few = ints(0xff_00ff);
        let (mut even, mut odd) = (_mm256_setzero_si256(), _mm256_setzero_si256());
        for (x, y, across, down) in [(left, top, gu, gv), (right, top, fu, gv), (left, bottom, gu, fv), (right, bottom, fu, fv)] {
            let share = _mm256_mullo_epi16(across, down);
            let share = _mm256_or_si256(share, _mm256_slli_epi32::<16>(share));
            let texel = fetched(texels, x, y);
            even = _mm256_add_epi16(even, _mm256_mullo_epi16(_mm256_and_si256(texel, few), share));
            odd = _mm256_add_epi16(odd, _mm256_mullo_epi16(_mm256_and_si256(_mm256_srli_epi32::<8>(texel), few), share));
        }
        _mm256_or_si256(_mm256_and_si256(_mm256_srli_epi32::<8>(even), few), _mm256_andnot_si256(few, odd))
    }

    /// The words of eight pixels in a row, the first of them at the byte `at`: a column of the
    /// formats of a word has two lines of eight, a pair of one and a pair of the other in turn.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn held(memory: &Memory, at: usize) -> __m256i {
        let column: *mut __m256i = memory.column(at).cast();
        // SAFETY: a column is two times eight words, which only this thread draws to.
        let (a, b) = unsafe { (_mm256_loadu_si256(column), _mm256_loadu_si256(column.add(1))) };
        let line = if at & 8 == 0 { _mm256_unpacklo_epi64(a, b) } else { _mm256_unpackhi_epi64(a, b) };
        _mm256_permute4x64_epi64::<0xd8>(line)
    }

    /// Stores the bits of `mask` in the words [`held`] reads.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn hold(memory: &Memory, at: usize, value: __m256i, mask: __m256i) {
        let column: *mut __m256i = memory.column(at).cast();
        let none = _mm256_setzero_si256();
        let spread = |of| {
            let of = _mm256_permute4x64_epi64::<0xd8>(of);
            if at & 8 == 0 {
                [_mm256_unpacklo_epi64(of, none), _mm256_unpackhi_epi64(of, none)]
            } else {
                [_mm256_unpacklo_epi64(none, of), _mm256_unpackhi_epi64(none, of)]
            }
        };
        let (value, mask) = (spread(_mm256_and_si256(value, mask)), spread(mask));
        for n in 0..2 {
            // SAFETY: as in `held`.
            unsafe {
                let there = _mm256_loadu_si256(column.add(n));
                _mm256_storeu_si256(column.add(n), _mm256_or_si256(_mm256_andnot_si256(mask[n], there), value[n]));
            }
        }
    }

    /// The eight pixels from `x` on of a row, `narrow` ones of 16 bits: those are in the words
    /// pixels of 32 have, eight in the lower halves and the next eight in the upper ones.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn read(memory: &Memory, row: &Row, narrow: bool, x: usize) -> __m256i {
        let at = row.place(x);
        let words = held(memory, at);
        let words = if narrow { _mm256_srl_epi32(words, _mm_cvtsi32_si128(8 * (at & 2) as i32)) } else { words };
        _mm256_and_si256(words, ints(row.mask.cast_signed()))
    }

    /// Stores the bits of `mask` in the pixels [`read`] reads.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn write(memory: &Memory, row: &Row, narrow: bool, x: usize, value: __m256i, mask: __m256i) {
        let at = row.place(x);
        let mask = _mm256_and_si256(mask, ints(row.mask.cast_signed()));
        if narrow {
            let up = _mm_cvtsi32_si128(8 * (at & 2) as i32);
            hold(memory, at, _mm256_sll_epi32(value, up), _mm256_sll_epi32(mask, up));
        } else {
            hold(memory, at, value, mask);
        }
    }

    /// As `widened` has the pixels of 16 bits.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn wide(raw: __m256i) -> __m256i {
        let low = _mm256_or_si256(
            _mm256_slli_epi32::<3>(_mm256_and_si256(raw, ints(0x1f))),
            _mm256_slli_epi32::<6>(_mm256_and_si256(raw, ints(0x3e0))),
        );
        let high = _mm256_or_si256(
            _mm256_slli_epi32::<9>(_mm256_and_si256(raw, ints(0x7c00))),
            _mm256_slli_epi32::<16>(_mm256_and_si256(raw, ints(0x8000))),
        );
        _mm256_or_si256(low, high)
    }

    /// As `narrowed` has them.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn narrowed(value: __m256i) -> __m256i {
        let low = _mm256_or_si256(
            _mm256_and_si256(_mm256_srli_epi32::<3>(value), ints(0x1f)),
            _mm256_and_si256(_mm256_srli_epi32::<6>(value), ints(0x3e0)),
        );
        let high = _mm256_or_si256(
            _mm256_and_si256(_mm256_srli_epi32::<9>(value), ints(0x7c00)),
            _mm256_and_si256(_mm256_srli_epi32::<16>(value), ints(0x8000)),
        );
        _mm256_or_si256(low, high)
    }

    #[target_feature(enable = "avx2")]
    #[allow(clippy::too_many_lines)]
    fn lanes<const TEXTURE: u8>(draw: &Draw, memory: &Memory, y: i32, across: Range<i32>, span: &Span) {
        let shade = &draw.shade;
        let (frame, depth) = (Row::new(shade.frame, y), Row::new(shade.depth, y));
        let test = shade.test;
        let depth_how = if shade.tests_depth() { field(test, 17, 2) } else { 1 };
        if depth_how == 0 {
            return;
        }
        let texels = if TEXTURE == 0 { None } else { draw.texels.as_ref() };
        if let Some(texels) = texels {
            let [wide, high] = shade.wrap;
            assert!(wide.low >= 0 && high.low >= 0 && wide.extent() <= texels.across);
            assert!(high.extent() * texels.across <= texels.colours.len());
        }
        let write_z = shade.tests_depth() && !shade.keep_depth;
        let how = if test & 1 != 0 { field(test, 1, 3) } else { 1 };
        let (reference, failed) = (ints(field(test, 4, 8) as i32), field(test, 12, 2));
        let perspective = !shade.fixed_uv && draw.kind != 6 && draw.kind > 2;
        let flat = [0, 1, 2, 3].map(|c: usize| ints(span.rgba[c] as i32));
        let picks = [0, 2, 4, 6].map(|low| field(shade.alpha, low, 2).min(2) as usize);
        let fixed = ints(field(shade.alpha, 32, 8) as i32);
        let set_alpha = ints(if shade.set_alpha { i32::MIN } else { 0 });
        let (all, none, most) = (ints(-1), _mm256_setzero_si256(), ints(255));
        let steps = _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7);
        let (narrow, narrow_depth) = (is_16(shade.frame.2), is_16(shade.depth.2));
        // The test of the alpha that is there, and what passes it.
        let (date, wanted) = (test & 1 << 14 != 0, ints(if test & 1 << 15 != 0 { -1 } else { 0 }));

        // Eights as the memory has them: the first and the last may be partly outside.
        for x in (across.start as usize & !(N - 1)..across.end as usize).step_by(N) {
            let n = _mm256_add_epi32(ints(x as i32 - across.start), steps);
            let n64 = [_mm256_cvtepi32_pd(_mm256_castsi256_si128(n)), _mm256_cvtepi32_pd(_mm256_extracti128_si256::<1>(n))];
            let line = |from: f32, each: f32| {
                let at = _mm256_mul_ps(_mm256_cvtepi32_ps(n), _mm256_set1_ps(each));
                _mm256_cvttps_epi32(_mm256_add_ps(_mm256_set1_ps(from), at))
            };
            let mut live = _mm256_and_si256(_mm256_cmpgt_epi32(n, all), _mm256_cmpgt_epi32(ints(across.end - across.start), n));
            let mut z = none;
            if depth_how > 1 || write_z {
                z = if span.d_z == 0.0 { ints((span.z as u32).cast_signed()) } else { depths(along(n64, span.z, span.d_z)) };
                z = _mm256_and_si256(z, ints(depth.mask.cast_signed()));
            }
            if depth_how > 1 {
                let there = read(memory, &depth, narrow_depth, x);
                let larger = _mm256_max_epu32(z, there);
                live = if depth_how == 2 {
                    _mm256_and_si256(live, _mm256_cmpeq_epi32(larger, z))
                } else {
                    _mm256_andnot_si256(_mm256_cmpeq_epi32(larger, there), live)
                };
                if _mm256_testz_si256(live, live) != 0 {
                    continue;
                }
            }

            let rgba = if shade.gouraud { [0, 1, 2, 3].map(|c: usize| line(span.rgba[c], span.d_rgba[c])) } else { flat };
            let mut colour = rgba;
            if let Some(texels) = texels {
                let mut at = [along(n64, span.stq[0], span.d_stq[0]), along(n64, span.stq[1], span.d_stq[1])];
                if perspective {
                    let q = along(n64, span.stq[2], span.d_stq[2]).map(|q| _mm256_div_pd(_mm256_set1_pd(1.0), q));
                    at = at.map(|at| [_mm256_mul_pd(at[0], q[0]), _mm256_mul_pd(at[1], q[1])]);
                }
                // As `shaded`.
                let texel = parts(sampled::<TEXTURE>(texels, shade.wrap, at));
                let modulated = |c: usize| _mm256_srai_epi32::<7>(_mm256_mullo_epi32(texel[c], rgba[c]));
                let least = |of| _mm256_min_epi32(of, most);
                let lit = |c: usize| match shade.function {
                    0 => least(modulated(c)),
                    1 => texel[c],
                    _ => least(_mm256_add_epi32(modulated(c), rgba[3])),
                };
                let alpha = match shade.function {
                    _ if !shade.texture_alpha => least(rgba[3]),
                    0 => least(modulated(3)),
                    2 => least(_mm256_add_epi32(texel[3], rgba[3])),
                    _ => texel[3],
                };
                colour = [lit(0), lit(1), lit(2), alpha];
            }
            if shade.fog {
                let fog = line(span.fog, span.d_fog);
                let rest = _mm256_sub_epi32(ints(256), fog);
                for c in 0..3 {
                    let far = _mm256_mullo_epi32(ints(shade.fog_colour[c]), rest);
                    colour[c] = _mm256_srai_epi32::<8>(_mm256_add_epi32(_mm256_mullo_epi32(colour[c], fog), far));
                }
            }

            let mut keep = ints(shade.mask.cast_signed());
            let (mut deep, mut lit) = (if write_z { all } else { none }, all);
            if how != 1 {
                let alpha = colour[3];
                let not = |of| _mm256_andnot_si256(of, all);
                let pass = match how {
                    0 => none,
                    2 => _mm256_cmpgt_epi32(reference, alpha),
                    3 => not(_mm256_cmpgt_epi32(alpha, reference)),
                    4 => _mm256_cmpeq_epi32(alpha, reference),
                    5 => not(_mm256_cmpgt_epi32(reference, alpha)),
                    6 => _mm256_cmpgt_epi32(alpha, reference),
                    _ => not(_mm256_cmpeq_epi32(alpha, reference)),
                };
                match failed {
                    0 => {
                        live = _mm256_and_si256(live, pass);
                        if _mm256_testz_si256(live, live) != 0 {
                            continue;
                        }
                    }
                    1 => deep = _mm256_and_si256(deep, pass),
                    2 => lit = pass,
                    _ => {
                        deep = _mm256_and_si256(deep, pass);
                        keep = _mm256_or_si256(keep, _mm256_andnot_si256(pass, ints(0xff00_0000_u32.cast_signed())));
                    }
                }
            }

            let mut there = none;
            if shade.blend || date {
                there = read(memory, &frame, narrow, x);
                if narrow {
                    there = wide(there);
                } else if frame.mask != u32::MAX {
                    there = _mm256_or_si256(there, ints(i32::MIN));
                }
            }
            if date {
                live = _mm256_and_si256(live, _mm256_cmpeq_epi32(_mm256_srai_epi32::<31>(there), wanted));
                if _mm256_testz_si256(live, live) != 0 {
                    continue;
                }
            }
            if shade.blend {
                let behind = parts(there);
                let sources = [colour, behind, [none; 4]];
                let (a, b, d) = (sources[picks[0]], sources[picks[1]], sources[picks[3]]);
                let factor = [colour[3], behind[3], fixed][picks[2]];
                let mixed = |c: usize| {
                    let mixed = _mm256_srai_epi32::<7>(_mm256_mullo_epi32(_mm256_sub_epi32(a[c], b[c]), factor));
                    let mixed = _mm256_add_epi32(mixed, d[c]);
                    // Without the clamp the lowest byte is what is left.
                    if shade.clamp { mixed } else { _mm256_and_si256(mixed, most) }
                };
                let mut out = [mixed(0), mixed(1), mixed(2), colour[3]];
                if shade.pabe {
                    // Only where the source's alpha has its top bit.
                    let top = _mm256_srai_epi32::<31>(_mm256_slli_epi32::<24>(colour[3]));
                    for c in 0..3 {
                        out[c] = _mm256_blendv_epi8(colour[c], out[c], top);
                    }
                }
                colour = out;
            }
            let byte = |c: usize| _mm256_min_epi32(_mm256_max_epi32(colour[c], none), most);
            let low = _mm256_or_si256(byte(0), _mm256_slli_epi32::<8>(byte(1)));
            let high = _mm256_or_si256(_mm256_slli_epi32::<16>(byte(2)), _mm256_slli_epi32::<24>(byte(3)));
            let out = _mm256_or_si256(_mm256_or_si256(low, high), set_alpha);

            // What each pixel changes of its word: nothing where it is not drawn.
            let changed = _mm256_andnot_si256(keep, all);
            let (out, changed) = if narrow { (narrowed(out), narrowed(changed)) } else { (out, changed) };
            let changed = _mm256_and_si256(changed, _mm256_and_si256(live, lit));
            let deep = _mm256_and_si256(live, deep);
            if _mm256_testz_si256(deep, deep) == 0 {
                write(memory, &depth, narrow_depth, x, z, deep);
            }
            write(memory, &frame, narrow, x, out, changed);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicU32;

    use super::super::draw::{Draw, Memory, Texels, Vertex, Wrap};
    use super::*;
    use crate::raster::Rect;

    #[test]
    fn eight_at_a_time_draw_what_one_at_a_time_do() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) % below
        };
        let texels =
            Texels { colours: Arc::new((0..64 * 64u32).map(|n| AtomicU32::new(n.wrapping_mul(0x9e37_79b9))).collect()), across: 64 };
        let mut taken = 0;
        for round in 0..3000 {
            let mut bit = || next(2) == 1;
            let (gouraud, textured, blend, fixed_uv, smooth) = (bit(), bit(), bit(), bit(), bit());
            let (fog, keep_depth, texture_alpha, clamp, set_alpha) = (bit(), bit(), bit(), bit(), bit());
            let wrap = [0, 1].map(|_| Wrap::new(next(4), 64, next(64), next(64)));
            let shade = Shade {
                gouraud,
                textured,
                blend,
                fixed_uv,
                scissor: Rect::new(0, 0, 100, 20),
                frame: (0, 128, [0, 1, 2, 0x0a][next(4) as usize]),
                mask: [0, 0xff00_0000, 0x0f0f_0f0f][next(3) as usize],
                depth: (0x8000, 128, [0x30, 0x31, 0x32, 0x3a][next(4) as usize]),
                keep_depth,
                fog,
                fog_colour: [10, 200, 90],
                smooth,
                wrap,
                pabe: next(2) == 1,
                texture: (64, 64),
                function: next(4),
                texture_alpha,
                test: next(1 << 19),
                alpha: next(256) | next(256) << 32,
                clamp,
                set_alpha,
            };
            let mut vertex = || Vertex {
                x: next(1600) as i32,
                y: next(320) as i32,
                z: next(3000) as u32,
                rgba: [0; 4].map(|_| next(256) as i32),
                uv: [next(100) as f32 * 0.7, next(100) as f32 * 1.3],
                stq: [next(100) as f32 / 40.0, next(100) as f32 / 40.0, 0.5 + next(100) as f32 / 50.0],
                fog: next(256) as i32,
            };
            let v = [vertex(), vertex(), vertex()];
            let mut draw = Draw::new(if round % 3 == 0 { 6 } else { 3 }, v, shade);
            draw.texels = textured.then(|| texels.clone());
            if draw.is_empty() {
                continue;
            }
            taken += 1;
            let [one, eight] = [true, false].map(|alone| {
                let memory = Memory::new();
                for at in (0..0x10000).step_by(4) {
                    memory.set_word(at, (at as u32).wrapping_mul(0x0101_4567) >> if at < 0x8000 { 0 } else { 20 }, u32::MAX);
                }
                let mut draw = draw.clone();
                draw.alone |= alone;
                draw.band(&memory, Rect::new(0, 0, 200, 200));
                (0..0x10000).step_by(4).map(|at| memory.word(at)).collect::<Vec<u32>>()
            });
            let wrong = one.iter().zip(&eight).position(|(a, b)| a != b);
            assert!(wrong.is_none(), "round {round}: word {wrong:x?} of {:?}", (draw.kind, v, draw.shade.test, draw.shade.alpha));
        }
        assert!(taken > 2000);
    }
}
