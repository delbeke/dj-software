//! A small in-place FFT for the analysers. Nothing here runs on the audio
//! callback.

/// In-place radix-2 FFT. `re.len()` is a power of two.
pub(crate) fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut size = 2;
    while size <= n {
        let angle = -std::f64::consts::TAU / size as f64;
        let (step_sin, step_cos) = angle.sin_cos();
        for start in (0..n).step_by(size) {
            let (mut w_re, mut w_im) = (1.0, 0.0);
            for offset in 0..size / 2 {
                let a = start + offset;
                let b = a + size / 2;
                let t_re = re[b] * w_re - im[b] * w_im;
                let t_im = re[b] * w_im + im[b] * w_re;
                re[b] = re[a] - t_re;
                im[b] = im[a] - t_im;
                re[a] += t_re;
                im[a] += t_im;
                let next = w_re * step_cos - w_im * step_sin;
                w_im = w_re * step_sin + w_im * step_cos;
                w_re = next;
            }
        }
        size <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fft_finds_a_bin() {
        let mut re: Vec<f64> = (0..64)
            .map(|index| (std::f64::consts::TAU * 5.0 * index as f64 / 64.0).cos())
            .collect();
        let mut im = vec![0.0; 64];
        fft(&mut re, &mut im);
        assert!((re[5] - 32.0).abs() < 1e-9 && (re[59] - 32.0).abs() < 1e-9);
        assert!(re[4].abs() < 1e-9 && im[5].abs() < 1e-9);
    }
}
