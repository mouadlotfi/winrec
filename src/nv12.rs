/// Converts packed top-down BGRA (B,G,R,A) to NV12 (BT.601 limited range).
/// Width and height must be even and at least 2.
pub fn bgra_to_nv12(src: &[u8], width: usize, height: usize, dst: &mut Vec<u8>) {
    debug_assert!(width >= 2 && height >= 2 && width % 2 == 0 && height % 2 == 0);
    let y_size = width * height;
    let uv_size = y_size / 2;
    dst.resize(y_size + uv_size, 0);
    let src_stride = width * 4;
    let uv_stride = width; // bytes per chroma row (w/2 pairs)

    #[inline(always)]
    fn y_of(r: i32, g: i32, b: i32) -> u8 {
        (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(0, 255) as u8
    }

    for y in (0..height).step_by(2) {
        let row0 = &src[y * src_stride..(y + 1) * src_stride];
        let row1 = &src[(y + 1) * src_stride..(y + 2) * src_stride];
        let y0_out = y * width;
        let y1_out = (y + 1) * width;
        let uv_out = y_size + (y / 2) * uv_stride;

        for x in (0..width).step_by(2) {
            let i0 = x * 4;
            let i1 = (x + 1) * 4;
            let (b00, g00, r00) = (row0[i0] as i32, row0[i0 + 1] as i32, row0[i0 + 2] as i32);
            let (b01, g01, r01) = (row0[i1] as i32, row0[i1 + 1] as i32, row0[i1 + 2] as i32);
            let (b10, g10, r10) = (row1[i0] as i32, row1[i0 + 1] as i32, row1[i0 + 2] as i32);
            let (b11, g11, r11) = (row1[i1] as i32, row1[i1 + 1] as i32, row1[i1 + 2] as i32);

            dst[y0_out + x] = y_of(r00, g00, b00);
            dst[y0_out + x + 1] = y_of(r01, g01, b01);
            dst[y1_out + x] = y_of(r10, g10, b10);
            dst[y1_out + x + 1] = y_of(r11, g11, b11);

            let rs = r00 + r01 + r10 + r11;
            let gs = g00 + g01 + g10 + g11;
            let bs = b00 + b01 + b10 + b11;
            let u = ((-38 * rs - 74 * gs + 112 * bs + 512) >> 10) + 128;
            let v = ((112 * rs - 94 * gs - 18 * bs + 512) >> 10) + 128;
            let uv = uv_out + x; // x is even, so equals (x/2)*2
            dst[uv] = u.clamp(0, 255) as u8;
            dst[uv + 1] = v.clamp(0, 255) as u8;
        }
    }
}
