//! Tall manga/webtoon vertical tiling math and off-thread RGBA strip slicing.

use std::ops::RangeInclusive;
use std::sync::Arc;

/// Height of each vertical strip tile in pixels (power of two, well within common GPU limits).
pub const MANGA_TILE_HEIGHT: u32 = 2048;

/// Height threshold (strictly greater) above which a tall aspect strip tiles even below max_texture_side.
pub const MANGA_TALL_TILE_MIN_HEIGHT: u32 = 4096;

/// Minimum `height / width` ratio required to trigger aspect-based vertical tiling.
pub const MANGA_TALL_ASPECT_RATIO: u32 = 2;

/// One horizontal RGBA strip tile produced off the UI thread.
#[derive(Clone)]
pub struct DecodedTile {
    pub y_start: u32,
    pub height: u32,
    pub color_image: Arc<egui::ColorImage>,
}

impl DecodedTile {
    pub fn width(&self) -> u32 {
        self.color_image.size[0] as u32
    }

    pub fn rgba_byte_len(&self) -> usize {
        self.color_image.pixels.len().saturating_mul(4)
    }
}

/// True when an image splits into vertical tile strips: too tall for `max_texture_side`, or
/// `height > MANGA_TALL_TILE_MIN_HEIGHT` with aspect >= `MANGA_TALL_ASPECT_RATIO`; zero dims never tile.
pub fn should_tile_vertically(width: u32, height: u32, max_texture_side: u32) -> bool {
    if width == 0 || height == 0 {
        return false;
    }

    let max_side = max_texture_side.max(1);
    height > max_side
        || (height > MANGA_TALL_TILE_MIN_HEIGHT
            && height >= width.saturating_mul(MANGA_TALL_ASPECT_RATIO))
}

/// Target `(width, height)` for a tall tiled image: caps only width (to
/// `target_width_side.min(max_texture_side)`; `0` = `max_texture_side`) so tall pages like
/// `800x20000` stay sharp across full width, then scales both sides down if the RGBA footprint
/// exceeds `max_total_bytes` (needs >= 4, else `(0, 0)`).
pub fn compute_tall_tiled_dimensions(
    width: u32,
    height: u32,
    target_width_side: u32,
    max_texture_side: u32,
    max_total_bytes: usize,
) -> (u32, u32) {
    if width == 0 || height == 0 || max_total_bytes < 4 {
        return (0, 0);
    }

    let max_side = max_texture_side.max(1);
    let width_cap = if target_width_side == 0 {
        max_side
    } else {
        target_width_side.min(max_side)
    };

    let (mut out_w, mut out_h) = if width > width_cap {
        let scale = width_cap as f64 / width as f64;
        (
            width_cap,
            ((height as f64) * scale)
                .round()
                .max(1.0)
                .min(u32::MAX as f64) as u32,
        )
    } else {
        (width, height)
    };

    let max_pixels = (max_total_bytes / 4) as u128;
    let current_pixels = (out_w as u128).saturating_mul(out_h as u128);
    if current_pixels > max_pixels {
        let scale = (max_pixels as f64 / current_pixels as f64).sqrt();
        out_w = ((out_w as f64) * scale).floor().max(1.0) as u32;
        let max_h_for_w = (max_pixels / (out_w as u128)).max(1).min(u32::MAX as u128) as u32;
        out_h = (((out_h as f64) * scale).floor().max(1.0) as u32).min(max_h_for_w);
        let max_w_for_h = (max_pixels / (out_h as u128)).max(1).min(u32::MAX as u128) as u32;
        out_w = out_w.min(max_w_for_h).max(1);
    }

    (out_w, out_h)
}

/// Slice a tight unmultiplied RGBA buffer (`width * height * 4` bytes) into contiguous
/// `DecodedTile` strips of up to `tile_height` rows, converting each to `egui::ColorImage` on
/// the calling worker thread. Empty on zero dims, size overflow or length mismatch.
pub fn slice_rgba_into_vertical_tiles(
    width: u32,
    height: u32,
    rgba: &[u8],
    tile_height: u32,
) -> Vec<DecodedTile> {
    if width == 0 || height == 0 || tile_height == 0 {
        return Vec::new();
    }

    let Some(row_bytes) = (width as usize).checked_mul(4) else {
        return Vec::new();
    };
    let Some(expected_len) = row_bytes.checked_mul(height as usize) else {
        return Vec::new();
    };
    if rgba.len() != expected_len {
        return Vec::new();
    }

    let tile_count = (height as usize).div_ceil(tile_height as usize);
    let mut tiles = Vec::with_capacity(tile_count);
    let mut y_start = 0u32;

    while y_start < height {
        let strip_h = (height - y_start).min(tile_height);
        let byte_start = (y_start as usize) * row_bytes;
        let byte_end = byte_start + (strip_h as usize) * row_bytes;
        let color_image = crate::texture_upload::rgba_slice_to_color_image(
            width,
            strip_h,
            &rgba[byte_start..byte_end],
        );
        tiles.push(DecodedTile {
            y_start,
            height: strip_h,
            color_image,
        });
        y_start += strip_h;
    }

    tiles
}

/// Inclusive vertical tile range intersecting `[viewport_top, viewport_bottom]`, expanded by
/// `margin_tiles` tiles each side (clamped `[0, tile_count - 1]`). `image_rect_*`/`viewport_*`
/// are screen-space points; `total_image_height`/`tile_height` are pixels. `None` on degenerate
/// or non-finite input, or when the image misses the viewport.
pub fn visible_tile_range(
    image_rect_top: f32,
    image_rect_height: f32,
    viewport_top: f32,
    viewport_bottom: f32,
    total_image_height: u32,
    tile_height: u32,
    margin_tiles: usize,
) -> Option<RangeInclusive<usize>> {
    if total_image_height == 0
        || tile_height == 0
        || !image_rect_top.is_finite()
        || !image_rect_height.is_finite()
        || image_rect_height <= 0.0
        || !viewport_top.is_finite()
        || !viewport_bottom.is_finite()
        || viewport_bottom <= viewport_top
    {
        return None;
    }

    let image_rect_bottom = image_rect_top + image_rect_height;
    let vis_top = viewport_top.max(image_rect_top);
    let vis_bottom = viewport_bottom.min(image_rect_bottom);
    if vis_bottom <= vis_top {
        return None;
    }

    let tile_count = (total_image_height as usize).div_ceil(tile_height as usize);
    let px_per_pt = (total_image_height as f64) / (image_rect_height as f64);

    let img_y0 = ((vis_top as f64 - image_rect_top as f64) * px_per_pt)
        .floor()
        .clamp(0.0, (total_image_height - 1) as f64) as u32;
    let img_y1 = ((vis_bottom as f64 - image_rect_top as f64) * px_per_pt)
        .clamp(0.0, total_image_height as f64);
    let last_px = (img_y1.ceil() as u32)
        .saturating_sub(1)
        .max(img_y0)
        .min(total_image_height - 1);

    let first_tile = (img_y0 / tile_height) as usize;
    let last_tile = (last_px / tile_height) as usize;

    let start = first_tile.saturating_sub(margin_tiles);
    let end = last_tile.saturating_add(margin_tiles).min(tile_count - 1);
    Some(start..=end)
}

/// Tile range to keep resident in GPU memory: `viewport_top/bottom` padded by
/// `viewport_padding` viewport heights each side (negative clamped to 0), then `visible_tile_range`.
/// Outside the range (or `None`) GPU handles can drop; CPU sources stay for re-upload.
pub fn eviction_keep_tile_range(
    image_rect_top: f32,
    image_rect_height: f32,
    viewport_top: f32,
    viewport_bottom: f32,
    total_image_height: u32,
    tile_height: u32,
    viewport_padding: f32,
    margin_tiles: usize,
) -> Option<RangeInclusive<usize>> {
    if !viewport_top.is_finite()
        || !viewport_bottom.is_finite()
        || viewport_bottom <= viewport_top
        || !viewport_padding.is_finite()
    {
        return None;
    }

    let pad = (viewport_bottom - viewport_top) * viewport_padding.max(0.0);
    visible_tile_range(
        image_rect_top,
        image_rect_height,
        viewport_top - pad,
        viewport_bottom + pad,
        total_image_height,
        tile_height,
        margin_tiles,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_tile_vertically_respects_height_and_aspect_boundaries() {
        assert!(!should_tile_vertically(0, 5000, 8192));
        assert!(!should_tile_vertically(800, 0, 8192));

        // Exact min height without exceeding max_texture_side stays single-texture.
        assert!(!should_tile_vertically(800, 4096, 8192));
        // Exceeding 4096 with >= 2:1 aspect triggers tiling even below max_texture_side.
        assert!(should_tile_vertically(800, 4097, 8192));
        assert!(should_tile_vertically(2048, 4097, 8192));
        // Just shy of 2:1 aspect below max_texture_side does not tile.
        assert!(!should_tile_vertically(2049, 4097, 8192));
        assert!(!should_tile_vertically(5000, 8192, 8192));
        // Exceeding max_texture_side always tiles regardless of aspect ratio.
        assert!(should_tile_vertically(5000, 8193, 8192));
    }

    #[test]
    fn compute_tall_tiled_dimensions_preserves_width_and_clamps_byte_budget() {
        let max_bytes = crate::texture_upload::MAX_UPLOAD_RGBA_BYTES;

        // 800x20000 webtoon stays full 800x20000 instead of shrinking to 164x4096.
        assert_eq!(
            compute_tall_tiled_dimensions(800, 20_000, 1024, 4096, max_bytes),
            (800, 20_000)
        );
        assert_eq!(
            compute_tall_tiled_dimensions(800, 20_000, 4096, 8192, max_bytes),
            (800, 20_000)
        );

        // Width exceeding target_width_side scales width + height proportionally.
        assert_eq!(
            compute_tall_tiled_dimensions(2400, 20_000, 1200, 8192, max_bytes),
            (1200, 10_000)
        );

        // Huge dimensions exceeding 256 MiB are clamped proportionally inside byte budget.
        let (clamped_w, clamped_h) =
            compute_tall_tiled_dimensions(4000, 40_000, 8192, 8192, max_bytes);
        assert!(clamped_w < 4000 && clamped_h < 40_000);
        let rgba_bytes = (clamped_w as usize) * (clamped_h as usize) * 4;
        assert!(rgba_bytes <= max_bytes);
        let ratio = clamped_h as f64 / clamped_w as f64;
        assert!((ratio - 10.0).abs() < 0.05);

        // Extreme narrow budget still clamps cleanly within max_total_bytes.
        let (tiny_w, tiny_h) = compute_tall_tiled_dimensions(800, 20_000, 1024, 8192, 1_000_000);
        assert!((tiny_w as usize) * (tiny_h as usize) * 4 <= 1_000_000);
        assert!(tiny_w >= 1 && tiny_h >= 1);
    }

    #[test]
    fn slice_rgba_into_vertical_tiles_preserves_exact_rows_and_total_height() {
        let width = 4u32;
        let height = 5000u32;
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let r = (y & 0xff) as u8;
                let g = ((y >> 8) & 0xff) as u8;
                let b = (x * 40) as u8;
                let a = if y == 2500 && x == 1 { 128 } else { 255 };
                rgba.extend_from_slice(&[r, g, b, a]);
            }
        }

        let tiles = slice_rgba_into_vertical_tiles(width, height, &rgba, MANGA_TILE_HEIGHT);
        assert_eq!(tiles.len(), 3);
        assert_eq!(
            tiles
                .iter()
                .map(|t| (t.y_start, t.height))
                .collect::<Vec<_>>(),
            vec![(0, 2048), (2048, 2048), (4096, 904)]
        );
        assert_eq!(tiles.iter().map(|t| t.height).sum::<u32>(), height);

        for tile in &tiles {
            assert_eq!(
                tile.color_image.size,
                [width as usize, tile.height as usize]
            );
            for local_y in 0..tile.height {
                let global_y = tile.y_start + local_y;
                for x in 0..width {
                    let pixel_idx = ((global_y * width + x) * 4) as usize;
                    let expected = egui::Color32::from_rgba_unmultiplied(
                        rgba[pixel_idx],
                        rgba[pixel_idx + 1],
                        rgba[pixel_idx + 2],
                        rgba[pixel_idx + 3],
                    );
                    let actual = tile.color_image.pixels[(local_y * width + x) as usize];
                    assert_eq!(actual, expected, "mismatch at ({x}, {global_y})");
                }
            }
        }
    }

    #[test]
    fn visible_tile_range_tracks_scroll_clipping_and_eviction() {
        let total_h = 20_000u32;
        let tile_h = MANGA_TILE_HEIGHT; // 2048 -> 10 tiles (0..=9)
        let vp_top = 0.0f32;
        let vp_bottom = 1080.0f32;

        // Top of image aligned with top of viewport: tile 0 visible (margin 0 -> 0..=0, margin 1 -> 0..=1).
        assert_eq!(
            visible_tile_range(0.0, 20_000.0, vp_top, vp_bottom, total_h, tile_h, 0),
            Some(0..=0)
        );
        assert_eq!(
            visible_tile_range(0.0, 20_000.0, vp_top, vp_bottom, total_h, tile_h, 1),
            Some(0..=1)
        );

        // Exact tile boundary (0..2048) only touches tile 0 when margin is 0.
        assert_eq!(
            visible_tile_range(0.0, 20_000.0, 0.0, 2048.0, total_h, tile_h, 0),
            Some(0..=0)
        );
        assert_eq!(
            visible_tile_range(0.0, 20_000.0, 0.0, 2048.5, total_h, tile_h, 0),
            Some(0..=1)
        );

        // Scrolled to middle (y=6000..7080): tile 2 (4096..6144) and tile 3 (6144..8192).
        assert_eq!(
            visible_tile_range(-6000.0, 20_000.0, vp_top, vp_bottom, total_h, tile_h, 0),
            Some(2..=3)
        );
        assert_eq!(
            visible_tile_range(-6000.0, 20_000.0, vp_top, vp_bottom, total_h, tile_h, 1),
            Some(1..=4)
        );

        // Scaled: 20,000 px into 10,000 pt (2 px/pt); viewport 0..1080 covers px 2000..4160 -> tiles 0..=2.
        assert_eq!(
            visible_tile_range(-1000.0, 10_000.0, vp_top, vp_bottom, total_h, tile_h, 0),
            Some(0..=2)
        );

        // Completely above or below viewport returns None.
        assert_eq!(
            visible_tile_range(-20_500.0, 20_000.0, vp_top, vp_bottom, total_h, tile_h, 1),
            None
        );
        assert_eq!(
            visible_tile_range(1200.0, 20_000.0, vp_top, vp_bottom, total_h, tile_h, 1),
            None
        );

        // Eviction keep range pads viewport by 2x its height: [-2160, 3240]. At
        // image_rect_top=0 that covers image y 0..3240 -> tiles 0..=1 (+1 margin -> 0..=2); 3..=9 evicted.
        let keep_at_top =
            eviction_keep_tile_range(0.0, 20_000.0, vp_top, vp_bottom, total_h, tile_h, 2.0, 1)
                .expect("top keep range");
        assert_eq!(keep_at_top, 0..=2);
        assert!(!keep_at_top.contains(&3));
        assert!(!keep_at_top.contains(&9));

        // Page > 2 viewport heights above the viewport (rect top -23_000, bottom -3000): None -> evict all.
        assert_eq!(
            eviction_keep_tile_range(
                -23_000.0, 20_000.0, vp_top, vp_bottom, total_h, tile_h, 2.0, 1
            ),
            None
        );
    }

    #[test]
    fn load_single_image_tiles_tall_strip_and_keeps_grid_single_texture() {
        let dir = crate::image_loader::tests::unique_temp_dir("riv_tall_tiling");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("tall_webtoon.png");

        let img = image::RgbaImage::from_fn(64, 5000, |x, y| {
            image::Rgba([
                (x & 0xff) as u8,
                (y & 0xff) as u8,
                ((y >> 8) & 0xff) as u8,
                255,
            ])
        });
        img.save(&path).expect("save tall png");

        let strip_req = crate::manga_loader::LoadRequest {
            metadata_options: crate::image_metadata::MetadataOptions::default(),
            generation: 0,
            index: 0,
            path: path.clone(),
            max_texture_side: 4096,
            target_texture_side: 1024,
            downscale_filter: image::imageops::FilterType::Triangle,
            gif_filter: image::imageops::FilterType::Triangle,
            queued_at: std::time::Instant::now(),
            allow_vertical_tiling: true,
        };
        let generation = std::sync::atomic::AtomicUsize::new(0);
        let strip_decoded =
            crate::manga_loader::MangaLoader::load_single_image(&strip_req, &generation)
                .expect("tall strip decode must succeed");
        assert!(strip_decoded.color_image.is_none());
        let tiles = strip_decoded.tiles.as_ref().expect("strip must be tiled");
        assert_eq!(
            tiles.iter().map(|t| t.height).collect::<Vec<_>>(),
            vec![2048, 2048, 904]
        );
        assert_eq!((strip_decoded.width, strip_decoded.height), (64, 5000));
        assert!(!strip_decoded.is_empty());
        assert_eq!(strip_decoded.memory_bytes(), 64 * 5000 * 4);

        let grid_req = crate::manga_loader::LoadRequest {
            metadata_options: crate::image_metadata::MetadataOptions::default(),
            allow_vertical_tiling: false,
            ..strip_req
        };
        let grid_decoded =
            crate::manga_loader::MangaLoader::load_single_image(&grid_req, &generation)
                .expect("grid thumbnail decode must succeed");
        assert!(grid_decoded.tiles.is_none());
        assert!(grid_decoded.color_image.is_some());
        assert_eq!(grid_decoded.height, 1024);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manga_texture_cache_handles_tiled_entries_cleanly() {
        let mut cache = crate::manga_loader::MangaTextureCache::new(8);
        let path = std::path::PathBuf::from("tall_page.png");
        let color_a =
            crate::texture_upload::rgba_slice_to_color_image(4, 2048, &vec![255; 4 * 2048 * 4]);
        let color_b =
            crate::texture_upload::rgba_slice_to_color_image(4, 1000, &vec![200; 4 * 1000 * 4]);
        let tiled = crate::manga_loader::TiledMangaTexture {
            tile_height: 2048,
            slots: vec![
                crate::manga_loader::MangaTileSlot {
                    y_start: 0,
                    height: 2048,
                    source: color_a,
                    gpu: None,
                },
                crate::manga_loader::MangaTileSlot {
                    y_start: 2048,
                    height: 1000,
                    source: color_b,
                    gpu: None,
                },
            ],
        };

        let evicted = cache.insert_tiled(
            3,
            path.clone(),
            tiled,
            4,
            3048,
            crate::manga_loader::MangaMediaType::StaticImage,
        );
        assert!(evicted.is_empty());
        assert!(cache.contains_for_path(3, &path));
        assert_eq!(
            cache.peek_texture_dimensions_for_path(3, &path),
            Some((4, 3048))
        );
        assert_eq!(
            cache.get_entry_dimensions_for_path(3, &path),
            Some((4, 3048, true))
        );
        assert!(cache.get_texture_info_for_path(3, &path).is_none());
        assert_eq!(
            cache.peek_tiled_dimensions_for_path(3, &path),
            Some((4, 3048, 2048))
        );
        assert_eq!(cache.tiled_indices(), vec![3]);
        assert_eq!(cache.evict_tiled_gpu_handles_except(3, Some(0..=0)), 0);
    }
}
