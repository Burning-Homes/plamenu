//! Deterministic, anonymous PNGs for accounts with no usable avatar.
//! The public URL is a pure function of the account ID. No account lookup,
//! media processing job, or stored file is needed to serve it.

use axum::extract::Path;
use axum::http::header;
use axum::response::{IntoResponse, Response};

use crate::error::ApiError;

pub(crate) const EDGE: u32 = 96;

pub(crate) fn path(id: i64) -> String {
    format!("/static/avatars/{id}/v1.png")
}

pub(crate) fn url(domain: &str, id: i64) -> String {
    format!("https://{domain}{}", path(id))
}

pub(crate) async fn placeholder(Path(id): Path<i64>) -> Result<Response, ApiError> {
    response(id, "public, max-age=31536000, immutable")
}

/// Proxy URLs may start serving a real avatar again at any time.
pub(crate) fn temporary(id: i64) -> Result<Response, ApiError> {
    response(id, "no-store")
}

fn response(id: i64, cache_control: &'static str) -> Result<Response, ApiError> {
    let bytes = render(id).map_err(|error| ApiError::Internal(Box::new(error)))?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, cache_control),
        ],
        bytes,
    )
        .into_response())
}

// Background, primary, accent, shadow. Keep strong contrast in small crops.
const COLORS: [[u32; 4]; 10] = [
    [0xff_ed_dc, 0xbc_38_35, 0xfb_79_44, 0x73_22_3a],
    [0xe5_f2_ff, 0x21_50_ac, 0x50_99_f2, 0x19_32_60],
    [0xde_f7_ed, 0x00_74_6e, 0x3d_c8_a5, 0x11_42_4c],
    [0xf3_ea_ff, 0x71_42_c1, 0xbd_86_f9, 0x3f_28_6d],
    [0xff_e6_f2, 0xb7_23_64_u32, 0xf4_6d_98, 0x70_18_44],
    [0xff_f4_cf, 0xba_52_0e, 0xf5_ab_1d, 0x75_31_1d],
    [0xee_f6_d9, 0x48_74_2b, 0x91_c0_4c, 0x1e_48_36],
    [0xe6_f6_fb, 0x12_68_8e, 0x29_be_db, 0x21_38_57],
    [0xec_ee_ff, 0x55_52_c6, 0x8e_91_fc, 0x24_26_55],
    [0xff_ea_e0, 0xce_37_4e, 0xff_95_84, 0x86_23_50],
];

/// One `SplitMix64` step disperses the shared timestamp and sequential low
/// bits of snowflake IDs. Use a fixed mixer so the design survives upgrades.
fn mix(id: i64) -> u64 {
    let mut x = id.cast_unsigned().wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn render(id: i64) -> Result<Vec<u8>, png::EncodingError> {
    const STRIDE: usize = EDGE as usize / 4;
    let mut seed = mix(id);
    let colors = COLORS[(seed >> 48) as usize % COLORS.len()];
    let palette = colors.map(|color| {
        let [_, red, green, blue] = color.to_be_bytes();
        [red, green, blue]
    });

    // Five mirrored cells across with a half-cell margin. Four 2-bit pixels
    // fit in one byte. Draw only 15 cells and repeat the packed rows.
    let mut painted = false;
    let mut pixels = [[0; STRIDE]; EDGE as usize];
    for y in 0..5 {
        let mut row = [0; STRIDE];
        for x in 0..3 {
            // An exceptionally sparse seed must still leave a visible mark.
            let index = if y == 2 && x == 2 && !painted {
                1
            } else {
                [0, 1, 0, 2, 0, 1, 3, 1][(seed & 7) as usize]
            };
            painted |= index != 0;
            seed >>= 3;
            for column in [x, 4 - x] {
                row[2 + column * 4..6 + column * 4].fill(index * 0x55);
            }
        }
        let start = 8 + y * 16;
        pixels[start..start + 16].fill(row);
    }

    let mut bytes = Vec::with_capacity(608);
    let mut encoder = png::Encoder::new(&mut bytes, EDGE, EDGE);
    encoder.set_color(png::ColorType::Indexed);
    encoder.set_depth(png::BitDepth::Two);
    encoder.set_palette(palette.as_flattened());
    encoder.set_compression(png::Compression::Fastest);
    // Subtracting the previous row turns repeated lines into runs of zeros.
    encoder.set_filter(png::Filter::Up);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels.as_flattened())?;
    writer.finish()?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirrored_pattern_is_stable_and_distinguishes_adjacent_ids() {
        let id = 117_435_865_435_275_264;
        let png = render(id).unwrap();
        assert_eq!(png, render(id).unwrap());
        let decode = |data: &[u8]| image::load_from_memory(data).unwrap().to_rgb8();
        let image = decode(&png);
        assert_eq!(image.dimensions(), (EDGE, EDGE));
        assert_ne!(image, decode(&render(id + 1).unwrap()));
        assert_eq!(image, image::imageops::flip_horizontal(&image));
        // Pin the versioned design without depending on encoder internals.
        assert_eq!(image.get_pixel(0, 0).0, [0xff, 0xea, 0xe0]);
        assert_eq!(image.get_pixel(48, 48).0, [0xce, 0x37, 0x4e]);
    }
}
