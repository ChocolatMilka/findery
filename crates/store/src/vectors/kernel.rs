//! The arithmetic of a vector search: one byte per dimension to find the
//! candidates, the full `f32` vectors to rank them.
//!
//! INTENT: public so that `findery-bench` times the code that ships, rather
//! than a copy free to drift from it.

/// Largest magnitude of a code. Symmetric on purpose: `-128` is never written,
/// so a vector and its opposite quantize to opposite codes.
const MAX_CODE: f32 = 127.0;

/// Writes `vector` into `codes`, one signed byte per dimension, and returns the
/// scale that turns a code back into a coordinate of the **unit** vector.
///
/// INTENT: the scale is per vector, so a single outlying coordinate costs
/// precision to its own row and to no other. A vector with no direction — null,
/// or holding a `NaN` or an infinity — gets a zero scale, hence a zero score.
pub fn quantize(vector: &[f32], codes: &mut [i8]) -> f32 {
    debug_assert_eq!(vector.len(), codes.len());
    let norm = norm(vector);
    if !norm.is_normal() {
        codes.fill(0);
        return 0.0;
    }

    let peak = vector.iter().fold(0.0f32, |peak, x| peak.max(x.abs()));
    let step = peak / MAX_CODE;
    for (code, x) in codes.iter_mut().zip(vector) {
        *code = (x / step).round() as i8;
    }
    step / norm
}

/// Dot product of two rows of codes.
///
/// INTENT: integer addition is associative, so LLVM vectorizes this fold on its
/// own — no hand-unrolled accumulators, unlike a sum of `f32`. An `i32` holds
/// the sum up to 133,000 dimensions.
pub fn dot(a: &[i8], b: &[i8]) -> i32 {
    debug_assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(x, y)| i32::from(*x) * i32::from(*y))
        .sum()
}

/// Exact cosine similarity; zero for a vector with no direction, or for two
/// widths that cannot be compared.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let norms = norm(a) * norm(b);
    if a.len() != b.len() || !norms.is_normal() {
        return 0.0;
    }
    let product: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    product / norms
}

fn norm(v: &[f32]) -> f32 {
    v.iter().map(|x| x * x).sum::<f32>().sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wave(step: f32) -> Vec<f32> {
        (0..1029).map(|i| (i as f32 * step).sin()).collect()
    }

    #[test]
    fn a_quantized_score_lands_next_to_the_exact_cosine() {
        let (a, b) = (wave(0.37), wave(0.36));
        let (mut a_codes, mut b_codes) = (vec![0; a.len()], vec![0; b.len()]);
        let a_scale = quantize(&a, &mut a_codes);
        let b_scale = quantize(&b, &mut b_codes);

        let approximate = dot(&a_codes, &b_codes) as f32 * a_scale * b_scale;
        assert!((approximate - cosine(&a, &b)).abs() < 5e-3);
    }

    #[test]
    fn the_extreme_codes_do_not_overflow() {
        let (low, high) = (vec![-127i8; 4096], vec![127i8; 4096]);
        assert_eq!(dot(&low, &high), -127 * 127 * 4096);
    }

    #[test]
    fn a_vector_with_no_direction_scores_zero_rather_than_nan() {
        for broken in [0.0, f32::NAN, f32::INFINITY] {
            let mut codes = [1i8; 2];
            assert_eq!(quantize(&[broken, 0.0], &mut codes), 0.0);
            assert_eq!(codes, [0; 2]);
            assert_eq!(cosine(&[broken, 0.0], &[1.0, 0.0]), 0.0);
        }
    }

    #[test]
    fn cosine_ignores_the_length_of_the_vectors() {
        assert!((cosine(&[2.0, 0.0], &[3.0, 4.0]) - 0.6).abs() < 1e-6);
    }

    #[test]
    fn two_widths_are_never_compared() {
        assert_eq!(cosine(&[1.0], &[1.0, 0.0]), 0.0);
    }
}
