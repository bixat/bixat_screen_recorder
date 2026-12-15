//! CPU downscaling of BGRA frames (Windows scales captured frames before
//! encoding; Linux lets GStreamer do it).

/// Scales a BGRA image (`src_stride` bytes per row) to `dst_w`×`dst_h`,
/// tightly packed. Each output pixel is the average of the source pixels it
/// covers (box filter), which also handles a same-size copy.
pub(crate) fn scale_bgra(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    src_stride: usize,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    let (sw, sh, dw, dh) = (
        src_w as usize,
        src_h as usize,
        dst_w as usize,
        dst_h as usize,
    );
    let mut out = vec![0u8; dw * dh * 4];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return out;
    }
    // Source column range [x0, x1) for each output column.
    let cols: Vec<(usize, usize)> = (0..dw)
        .map(|x| {
            let x0 = x * sw / dw;
            let x1 = ((x + 1) * sw / dw).max(x0 + 1).min(sw);
            (x0, x1)
        })
        .collect();
    if sw == dw && sh == dh {
        for y in 0..dh {
            let row = &src[y * src_stride..y * src_stride + sw * 4];
            out[y * dw * 4..(y + 1) * dw * 4].copy_from_slice(row);
        }
        return out;
    }
    for y in 0..dh {
        let y0 = y * sh / dh;
        let y1 = ((y + 1) * sh / dh).max(y0 + 1).min(sh);
        for (x, &(x0, x1)) in cols.iter().enumerate() {
            let mut sum = [0u32; 4];
            for sy in y0..y1 {
                let row = &src[sy * src_stride..];
                for sx in x0..x1 {
                    let p = &row[sx * 4..sx * 4 + 4];
                    for c in 0..4 {
                        sum[c] += u32::from(p[c]);
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            let o = (y * dw + x) * 4;
            for c in 0..4 {
                out[o + c] = ((sum[c] + n / 2) / n) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(b: u8, g: u8, r: u8) -> [u8; 4] {
        [b, g, r, 255]
    }

    #[test]
    fn same_size_copy_drops_row_padding() {
        // 2×2 image with 4 bytes of padding per row.
        let mut src = Vec::new();
        src.extend(px(1, 2, 3));
        src.extend(px(4, 5, 6));
        src.extend([9; 4]);
        src.extend(px(7, 8, 9));
        src.extend(px(10, 11, 12));
        src.extend([9; 4]);
        let out = scale_bgra(&src, 2, 2, 12, 2, 2);
        let expected: Vec<u8> = [px(1, 2, 3), px(4, 5, 6), px(7, 8, 9), px(10, 11, 12)].concat();
        assert_eq!(out, expected);
    }

    #[test]
    fn halving_averages_blocks() {
        // 2×2 → 1×1: the average of the four pixels.
        let src: Vec<u8> = [px(0, 0, 0), px(100, 0, 0), px(0, 100, 0), px(100, 100, 200)].concat();
        assert_eq!(scale_bgra(&src, 2, 2, 8, 1, 1), px(50, 50, 50).to_vec());
    }

    #[test]
    fn crops_odd_source_by_mapping_whole_area() {
        // 3×1 → 2×1 keeps the output size.
        let src: Vec<u8> = [px(0, 0, 0), px(90, 90, 90), px(180, 180, 180)].concat();
        let out = scale_bgra(&src, 3, 1, 12, 2, 1);
        assert_eq!(out.len(), 8);
        assert!(out[0] < out[4]);
    }
}
