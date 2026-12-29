//! Single home for GPU texture uploads: filter choice, mipmap decision and the
//! reuse-vs-create branch. Callers only produce pixels and pick the cache slot.

use std::sync::Arc;

use bytes::Bytes;

use crate::config::TextureFilter;

/// Texture min side must be at least this multiple of the on-screen min side for mipmaps.
const MEANINGFUL_MINIFY_RATIO: f32 = 1.15;

/// Lower bound for `manga_mipmap_min_side` (0 -> 1); only 0-px axes fail it, and `large` bypasses.
const MIN_MIPMAP_SIDE_FLOOR: u32 = 1;

/// Ceiling for one decoded payload handed to the GPU: the `ColorImage` conversion copies the
/// whole payload again, so an oversized payload costs 2x its size before texture creation fails.
pub const MAX_UPLOAD_RGBA_BYTES: usize = 256 * 1024 * 1024;

/// `Some(reason)` when a payload must not reach [`upload`]: RGBA bytes over
/// `MAX_UPLOAD_RGBA_BYTES`, or either side over `max_texture_side` (clamped to >= 1).
pub fn oversized_payload_reason(
    size: (u32, u32),
    rgba_bytes: usize,
    max_texture_side: u32,
) -> Option<String> {
    if rgba_bytes > MAX_UPLOAD_RGBA_BYTES {
        return Some(format!(
            "rgba {} MiB exceeds the {} MiB upload ceiling",
            rgba_bytes / (1024 * 1024),
            MAX_UPLOAD_RGBA_BYTES / (1024 * 1024)
        ));
    }
    let side = max_texture_side.max(1);
    if size.0 > side || size.1 > side {
        return Some(format!(
            "{}x{} exceeds the {} px texture side",
            size.0, size.1, side
        ));
    }
    None
}

/// Rejects an empty tile list, zero-sized tiles, per-tile oversize/ceiling via
/// `oversized_payload_reason`, and aggregate RGBA bytes over `MAX_UPLOAD_RGBA_BYTES`.
pub fn oversized_tiled_payload_reason(
    tiles: &[crate::manga_loader::DecodedTile],
    total_rgba_bytes: usize,
    max_texture_side: u32,
) -> Option<String> {
    if tiles.is_empty() {
        return Some("tiled payload has no tiles".to_string());
    }
    if total_rgba_bytes > MAX_UPLOAD_RGBA_BYTES {
        return Some(format!(
            "rgba {} MiB exceeds the {} MiB upload ceiling",
            total_rgba_bytes / (1024 * 1024),
            MAX_UPLOAD_RGBA_BYTES / (1024 * 1024)
        ));
    }
    for (idx, tile) in tiles.iter().enumerate() {
        let size = (tile.width(), tile.height);
        if size.0 == 0 || size.1 == 0 {
            return Some(format!(
                "tile {} has empty dimensions {}x{}",
                idx, size.0, size.1
            ));
        }
        if let Some(reason) = oversized_payload_reason(size, tile.rgba_byte_len(), max_texture_side)
        {
            return Some(format!("tile {}: {}", idx, reason));
        }
    }
    None
}

/// What the pixels are. Selects filter source, mipmap gate, minify check and vetoes via `rule()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadKind {
    StaticImage,
    AnimatedFrame,
    VideoFrame,
    VideoThumbnail,
    /// Manga video first-frame thumbnail; manga navigation vetoes its mipmaps.
    MangaVideoThumbnail,
    /// Cached single-frame thumbnail (no display-size hint available).
    StaticThumbnail,
    MangaPage,
    MangaAnimatedFrame,
    Placeholder(PlaceholderKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceholderKind {
    StaticImage,
    Video,
    AnimatedImage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FilterSource {
    Static,
    Animated,
    Video,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MipmapGate {
    StaticImages,
    VideoThumbnails,
    Never,
}

/// Per-kind policy combination. A new `UploadKind` arm must decide all five.
#[derive(Clone, Copy, Debug)]
struct KindRule {
    filter: FilterSource,
    gate: MipmapGate,
    meaningful_minify: bool,
    navigation_veto: bool,
    frame_budget_veto: bool,
}

impl UploadKind {
    /// True when the mipmap decision reads the on-screen size, so a caller must gather it.
    pub fn uses_display_min_side(self) -> bool {
        self.rule().meaningful_minify
    }

    fn rule(self) -> KindRule {
        let (filter, gate, meaningful_minify, navigation_veto, frame_budget_veto) = match self {
            Self::StaticImage => (
                FilterSource::Static,
                MipmapGate::StaticImages,
                true,
                false,
                false,
            ),
            // Animated frames are re-uploaded every frame; mipmap rebuilds are wasted there.
            Self::AnimatedFrame => (
                FilterSource::Animated,
                MipmapGate::Never,
                false,
                false,
                false,
            ),
            // Live video frames change continuously, same reason.
            Self::VideoFrame => (FilterSource::Video, MipmapGate::Never, false, false, false),
            Self::VideoThumbnail => (
                FilterSource::Video,
                MipmapGate::VideoThumbnails,
                true,
                false,
                false,
            ),
            Self::MangaVideoThumbnail => (
                FilterSource::Video,
                MipmapGate::VideoThumbnails,
                true,
                true,
                false,
            ),
            Self::StaticThumbnail => (
                FilterSource::Static,
                MipmapGate::StaticImages,
                false,
                false,
                false,
            ),
            // Manga pages block mipmaps while manga navigation (scroll/pan/wheel) is active.
            Self::MangaPage => (
                FilterSource::Static,
                MipmapGate::StaticImages,
                true,
                true,
                false,
            ),
            Self::MangaAnimatedFrame => (
                FilterSource::Animated,
                MipmapGate::Never,
                false,
                false,
                false,
            ),
            // Placeholder static/video uploads are vetoed while the frame budget is tight or
            // preview work is deferred; animated placeholders skip that veto.
            Self::Placeholder(PlaceholderKind::StaticImage) => (
                FilterSource::Static,
                MipmapGate::StaticImages,
                false,
                false,
                true,
            ),
            Self::Placeholder(PlaceholderKind::Video) => (
                FilterSource::Video,
                MipmapGate::VideoThumbnails,
                false,
                false,
                true,
            ),
            Self::Placeholder(PlaceholderKind::AnimatedImage) => (
                FilterSource::Animated,
                MipmapGate::Never,
                false,
                false,
                false,
            ),
        };

        KindRule {
            filter,
            gate,
            meaningful_minify,
            navigation_veto,
            frame_budget_veto,
        }
    }
}

/// Policy inputs gathered from config + app state. Plain values, no `&self`.
#[derive(Clone, Copy, Debug)]
pub struct PolicyInputs {
    pub static_filter: TextureFilter,
    pub animated_filter: TextureFilter,
    pub video_filter: TextureFilter,
    /// Static-image mipmap master switch (must already be gated on hardware acceleration).
    pub mipmap_static: bool,
    /// Video-thumbnail mipmap master switch (must already be gated on hardware acceleration).
    pub mipmap_video_thumbnails: bool,
    pub mipmap_min_side: u32,
    pub display_min_side: f32,
    pub navigation_active: bool,
    pub frame_budget_tight: bool,
}

impl PolicyInputs {
    pub fn policy(&self, kind: UploadKind) -> UploadPolicy {
        let rule = kind.rule();
        UploadPolicy {
            filter: match rule.filter {
                FilterSource::Static => self.static_filter,
                FilterSource::Animated => self.animated_filter,
                FilterSource::Video => self.video_filter,
            },
            mipmap_allowed: match rule.gate {
                MipmapGate::StaticImages => self.mipmap_static,
                MipmapGate::VideoThumbnails => self.mipmap_video_thumbnails,
                MipmapGate::Never => false,
            },
            mipmap_min_side: self.mipmap_min_side,
            // 0.0 => kind skips the minification-ratio check; wants_mipmap then always
            // passes it because the texture is never smaller than zero pixels.
            display_min_side: if rule.meaningful_minify {
                self.display_min_side
            } else {
                0.0
            },
            navigation_active: self.navigation_active && rule.navigation_veto,
            frame_budget_tight: self.frame_budget_tight && rule.frame_budget_veto,
        }
    }
}

/// Every input the mipmap/filter decision needs, resolved for one kind.
#[derive(Clone, Copy, Debug)]
pub struct UploadPolicy {
    pub filter: TextureFilter,
    pub mipmap_allowed: bool,
    pub mipmap_min_side: u32,
    pub display_min_side: f32,
    pub navigation_active: bool,
    pub frame_budget_tight: bool,
}

/// Pixels for an upload. `ColorImage` is the zero-copy UI-thread path (pre-built off-thread).
pub enum PixelSource<'a> {
    ColorImage(&'a Arc<egui::ColorImage>),
    Rgba(&'a [u8]),
    /// Fast video path whose caller guarantees every alpha byte is 255; length mismatch falls
    /// back to `from_rgba_unmultiplied`.
    OpaqueBytes(&'a Bytes),
}

const _: () = assert!(std::mem::size_of::<egui::Color32>() == 4);
const _: () = assert!(std::mem::align_of::<egui::Color32>() == 4);

/// Fast block-wise scan verifying every pixel has `alpha == 255`.
#[inline]
pub(crate) fn is_all_opaque_rgba(rgba: &[u8]) -> bool {
    if rgba.len() % 4 != 0 {
        return false;
    }

    for block in rgba.chunks(4096) {
        let mut acc = 0xFFu8;
        let mut chunks = block.chunks_exact(32);
        for c in &mut chunks {
            acc &= c[3] & c[7] & c[11] & c[15] & c[19] & c[23] & c[27] & c[31];
        }
        for c in chunks.remainder().chunks_exact(4) {
            acc &= c[3];
        }
        if acc != 0xFF {
            return false;
        }
    }

    true
}

/// Copies already-opaque `[r, g, b, 255]` bytes into an aligned `Vec<egui::Color32>`.
/// `Color32` (egui 0.37) is `#[repr(C)] #[repr(align(4))]` over `[u8; 4]`, so a `Vec<u8>`'s
/// align-1 allocation cannot be reinterpreted via `from_raw_parts`; one memcpy into a fresh
/// `Vec` avoids per-pixel loops and keeps deallocation sound.
fn opaque_rgba_to_color_vec(rgba: &[u8]) -> Vec<egui::Color32> {
    debug_assert_eq!(rgba.len() % 4, 0);
    let pixel_count = rgba.len() / 4;
    let mut out = Vec::<egui::Color32>::with_capacity(pixel_count);
    if pixel_count > 0 {
        // SAFETY: `pixel_count == rgba.len() / 4`, so `pixel_count * 4 <= rgba.len()` is
        // readable and callers pass a multiple of 4 (`debug_assert!`). `out` is a fresh
        // alloc with capacity for `pixel_count` `Color32`s (size 4, align 4), cannot alias
        // `rgba`, is aligned for the byte copy, and `set_len` marks those elements initialized.
        unsafe {
            std::ptr::copy_nonoverlapping(
                rgba.as_ptr(),
                out.as_mut_ptr() as *mut u8,
                pixel_count * 4,
            );
            out.set_len(pixel_count);
        }
    }
    out
}

/// Converts unmultiplied RGBA bytes into a `ColorImage` for worker-thread preparation.
/// Opaque inputs (`a == 255` everywhere) take one memcpy; inputs with any `a < 255` go
/// through `Color32::from_rgba_unmultiplied`. Zero dims, overflow, or `rgba.len() != w*h*4`
/// return an empty `[0, 0]` image.
pub fn rgba_slice_to_color_image(width: u32, height: u32, rgba: &[u8]) -> Arc<egui::ColorImage> {
    let w = width as usize;
    let h = height as usize;
    let Some(expected_len) = w.checked_mul(h).and_then(|px| px.checked_mul(4)) else {
        return Arc::new(egui::ColorImage::new([0, 0], Vec::new()));
    };
    if w == 0 || h == 0 || rgba.len() != expected_len {
        return Arc::new(egui::ColorImage::new([0, 0], Vec::new()));
    }

    let pixels = if is_all_opaque_rgba(rgba) {
        opaque_rgba_to_color_vec(rgba)
    } else {
        let mut out = Vec::with_capacity(w * h);
        for px in rgba.chunks_exact(4) {
            out.push(egui::Color32::from_rgba_unmultiplied(
                px[0], px[1], px[2], px[3],
            ));
        }
        out
    };

    Arc::new(egui::ColorImage::new([w, h], pixels))
}

/// Owned-`Vec` wrapper for `rgba_slice_to_color_image`, used on worker threads.
pub fn rgba_vec_to_color_image(width: u32, height: u32, pixels: Vec<u8>) -> Arc<egui::ColorImage> {
    rgba_slice_to_color_image(width, height, &pixels)
}

pub struct UploadResult {
    pub handle: egui::TextureHandle,
    pub mipmap_enabled: bool,
    /// True only when `upload`'s create path saw `TextureId::default()` (`Managed(0)`, the
    /// font-atlas id). In egui 0.37 `load_texture` always allocates a fresh `Managed(n)` after
    /// the font texture and never returns `Managed(0)`, so this is currently always false;
    /// the `Some(slot)` path also reports false. Callers read it as "frame cannot be shown".
    pub used_placeholder: bool,
}

/// Uploads into `slot` when present (`TextureHandle::set`), else creates via
/// `ctx.load_texture`; `mipmap_enabled` comes from `wants_mipmap`.
pub fn upload(
    ctx: &egui::Context,
    name: &str,
    slot: Option<&mut egui::TextureHandle>,
    pixels: PixelSource<'_>,
    size: (u32, u32),
    policy: &UploadPolicy,
) -> UploadResult {
    let mipmap_enabled = wants_mipmap(policy, size);
    let options = policy.filter.to_egui_options_with_mipmap(mipmap_enabled);
    let image = image_data(pixels, size);

    match slot {
        Some(texture) => {
            texture.set(image, options);
            UploadResult {
                handle: egui::TextureHandle::clone(&*texture),
                mipmap_enabled,
                used_placeholder: false,
            }
        }
        None => {
            let handle = ctx.load_texture(name, image, options);
            // `TextureId::default()` is `Managed(0)`, the font atlas; egui 0.37 `load_texture`
            // allocates a fresh id after it, so this comparison currently never matches.
            let used_placeholder = handle.id() == egui::TextureId::default();
            UploadResult {
                handle,
                mipmap_enabled,
                used_placeholder,
            }
        }
    }
}

/// Uploads one frame: when `max_side == 0` or `size` fits and `pre_built` matches `size`,
/// uses the zero-copy `PixelSource::ColorImage`; otherwise calls `downscale_rgba_if_needed`
/// and uploads `Rgba`. Returns the result and the uploaded `(w, h)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_frame_with_limit(
    ctx: &egui::Context,
    name: &str,
    slot: Option<&mut egui::TextureHandle>,
    pre_built: Option<&Arc<egui::ColorImage>>,
    rgba_pixels: &[u8],
    size: (u32, u32),
    max_side: u32,
    filter: image::imageops::FilterType,
    policy: &UploadPolicy,
) -> (UploadResult, (u32, u32)) {
    let fits_limit = max_side == 0 || (size.0 <= max_side && size.1 <= max_side);
    if fits_limit {
        if let Some(color_img) = pre_built.filter(|img| {
            img.size == [size.0 as usize, size.1 as usize]
                && img.pixels.len() == (size.0 as usize).saturating_mul(size.1 as usize)
        }) {
            let res = upload(
                ctx,
                name,
                slot,
                PixelSource::ColorImage(color_img),
                size,
                policy,
            );
            return (res, size);
        }
    }

    let (w, h, pixels) = crate::image_resize::downscale_rgba_if_needed(
        size.0,
        size.1,
        rgba_pixels,
        max_side,
        filter,
    );
    let res = upload(
        ctx,
        name,
        slot,
        PixelSource::Rgba(pixels.as_ref()),
        (w, h),
        policy,
    );
    (res, (w, h))
}

impl UploadPolicy {
    /// True when size and display hints justify the mipmap build cost.
    pub fn mipmap_enabled(&self, size: (u32, u32)) -> bool {
        wants_mipmap(self, size)
    }

    /// True when mipmaps are off only because of the temporary navigation/budget vetoes
    /// (clearing both would enable them at this size).
    pub fn mipmap_deferred(&self, size: (u32, u32)) -> bool {
        if self.mipmap_enabled(size) {
            return false;
        }
        let mut settled = *self;
        settled.navigation_active = false;
        settled.frame_budget_tight = false;
        settled.mipmap_enabled(size)
    }
}

fn wants_mipmap(policy: &UploadPolicy, size: (u32, u32)) -> bool {
    if !policy.mipmap_allowed {
        return false;
    }
    let min_side = size.0.min(size.1);
    // Long side > 512 bypasses only the min-side floor (a fitted multi-megapixel RAW is
    // minified on most screens, and a thin panorama must keep its chain despite a short
    // side). `mipmap_allowed`, nav/budget vetoes and the display-ratio check below still apply.
    let large = size.0.max(size.1) > 512;
    if min_side < policy.mipmap_min_side.max(MIN_MIPMAP_SIDE_FLOOR) && !large {
        return false;
    }
    if policy.navigation_active || policy.frame_budget_tight {
        return false;
    }

    (min_side as f32) >= policy.display_min_side * MEANINGFUL_MINIFY_RATIO
}

fn image_data(pixels: PixelSource<'_>, size: (u32, u32)) -> egui::ImageData {
    match pixels {
        PixelSource::ColorImage(image) => egui::ImageData::Color(Arc::clone(image)),
        PixelSource::Rgba(rgba) => {
            let expected_len = (size.0 as usize)
                .saturating_mul(size.1 as usize)
                .saturating_mul(4);
            if size.0 > 0 && size.1 > 0 && rgba.len() == expected_len {
                egui::ImageData::Color(rgba_slice_to_color_image(size.0, size.1, rgba))
            } else {
                egui::ImageData::Color(Arc::new(egui::ColorImage::from_rgba_unmultiplied(
                    [size.0 as usize, size.1 as usize],
                    rgba,
                )))
            }
        }
        PixelSource::OpaqueBytes(bytes) => {
            let dims = [size.0 as usize, size.1 as usize];
            let image = match try_color_image_from_opaque_rgba_bytes(dims, bytes) {
                Ok(color_image) => color_image,
                Err(rgba) => egui::ColorImage::from_rgba_unmultiplied(dims, rgba),
            };
            egui::ImageData::Color(Arc::new(image))
        }
    }
}

fn try_color_image_from_opaque_rgba_bytes<'a>(
    size: [usize; 2],
    pixels: &'a [u8],
) -> Result<egui::ColorImage, &'a [u8]> {
    let Some(expected_len) = size[0]
        .checked_mul(size[1])
        .and_then(|px| px.checked_mul(4))
    else {
        return Err(pixels);
    };
    if expected_len != pixels.len() {
        return Err(pixels);
    }

    // Video frames negotiated as RGBA are opaque; copy directly into aligned Color32 storage
    // without running egui's per-pixel alpha premultiplication loop.
    Ok(egui::ColorImage::new(
        size,
        opaque_rgba_to_color_vec(pixels),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs() -> PolicyInputs {
        PolicyInputs {
            static_filter: TextureFilter::Linear,
            animated_filter: TextureFilter::Linear,
            video_filter: TextureFilter::Linear,
            mipmap_static: true,
            mipmap_video_thumbnails: true,
            mipmap_min_side: 128,
            display_min_side: 100.0,
            navigation_active: false,
            frame_budget_tight: false,
        }
    }

    fn policy(kind: UploadKind) -> UploadPolicy {
        inputs().policy(kind)
    }

    fn all_kinds() -> Vec<UploadKind> {
        vec![
            UploadKind::StaticImage,
            UploadKind::AnimatedFrame,
            UploadKind::VideoFrame,
            UploadKind::VideoThumbnail,
            UploadKind::MangaVideoThumbnail,
            UploadKind::StaticThumbnail,
            UploadKind::MangaPage,
            UploadKind::MangaAnimatedFrame,
            UploadKind::Placeholder(PlaceholderKind::StaticImage),
            UploadKind::Placeholder(PlaceholderKind::Video),
            UploadKind::Placeholder(PlaceholderKind::AnimatedImage),
        ]
    }

    #[test]
    fn mipmap_refused_when_mipmap_allowed_is_false() {
        let mut p = policy(UploadKind::StaticImage);
        p.mipmap_allowed = false;
        assert!(!wants_mipmap(&p, (4096, 4096)));
        assert!(!wants_mipmap(&p, (1, 1)));
    }

    #[test]
    fn mipmap_refused_below_min_side() {
        let p = policy(UploadKind::StaticImage);
        // Small on both axes and under the side floor: no mipmaps.
        assert!(!wants_mipmap(&p, (127, 127)));
        assert!(wants_mipmap(&p, (128, 4096)));
        assert!(wants_mipmap(&p, (4096, 4096)));
        // A long side over 512 earns mipmaps even when the short side is under the floor:
        // fitted panoramas minify on one axis and need the chain for hardware trilinear.
        assert!(wants_mipmap(&p, (127, 4096)));
        assert!(wants_mipmap(&p, (4096, 127)));
    }

    #[test]
    fn mipmap_requires_meaningful_minification() {
        let mut p = policy(UploadKind::MangaPage);
        // Drop the side floor so only the 1.15 display ratio decides.
        p.mipmap_min_side = 1;
        p.display_min_side = 100.0;

        assert!(!wants_mipmap(&p, (114, 114)));
        assert!(wants_mipmap(&p, (115, 115)));
        assert!(wants_mipmap(&p, (4096, 4096)));
    }

    #[test]
    fn navigation_veto_refuses_mipmaps() {
        let mut p = policy(UploadKind::MangaPage);
        p.navigation_active = false;
        assert!(wants_mipmap(&p, (4096, 4096)));

        p.navigation_active = true;
        assert!(!wants_mipmap(&p, (4096, 4096)));
    }

    #[test]
    fn frame_budget_veto_refuses_mipmaps() {
        let kind = UploadKind::Placeholder(PlaceholderKind::StaticImage);
        let mut p = policy(kind);
        p.frame_budget_tight = false;
        assert!(wants_mipmap(&p, (4096, 4096)));

        p.frame_budget_tight = true;
        assert!(!wants_mipmap(&p, (4096, 4096)));
    }

    #[test]
    fn animated_kinds_resolve_to_the_animated_filter() {
        let mut i = inputs();
        i.static_filter = TextureFilter::Nearest;
        i.video_filter = TextureFilter::Nearest;
        i.animated_filter = TextureFilter::Linear;

        for kind in [UploadKind::AnimatedFrame, UploadKind::MangaAnimatedFrame] {
            let p = i.policy(kind);
            assert_eq!(p.filter, TextureFilter::Linear);
            assert!(!p.mipmap_allowed);
        }
        assert_eq!(
            i.policy(UploadKind::Placeholder(PlaceholderKind::AnimatedImage))
                .filter,
            TextureFilter::Linear
        );
    }

    #[test]
    fn video_kinds_resolve_to_the_video_filter() {
        let mut i = inputs();
        i.static_filter = TextureFilter::Nearest;
        i.animated_filter = TextureFilter::Nearest;
        i.video_filter = TextureFilter::Linear;

        for kind in [
            UploadKind::VideoFrame,
            UploadKind::VideoThumbnail,
            UploadKind::MangaVideoThumbnail,
            UploadKind::Placeholder(PlaceholderKind::Video),
        ] {
            assert_eq!(i.policy(kind).filter, TextureFilter::Linear);
        }
        assert!(!i.policy(UploadKind::VideoFrame).mipmap_allowed);
        assert!(i.policy(UploadKind::VideoThumbnail).mipmap_allowed);
    }

    #[test]
    fn static_kinds_resolve_to_the_static_filter() {
        let mut i = inputs();
        i.animated_filter = TextureFilter::Nearest;
        i.video_filter = TextureFilter::Nearest;
        i.static_filter = TextureFilter::Linear;

        for kind in [
            UploadKind::StaticImage,
            UploadKind::StaticThumbnail,
            UploadKind::MangaPage,
            UploadKind::Placeholder(PlaceholderKind::StaticImage),
        ] {
            assert_eq!(i.policy(kind).filter, TextureFilter::Linear);
        }
    }

    /// One row per kind asserting mipmap gate, minification check and both vetoes (filters
    /// are covered by the per-source tests above).
    #[test]
    fn upload_kind_policy_table_is_complete() {
        // Both veto inputs are live so a kind that does not consult them stays false.
        let mut i = inputs();
        i.navigation_active = true;
        i.frame_budget_tight = true;
        let expected: Vec<(UploadKind, bool, bool, bool, bool)> = vec![
            // kind, mipmap_allowed, minify applies to display_min_side, nav bites, budget bites
            (UploadKind::StaticImage, true, true, false, false),
            (UploadKind::AnimatedFrame, false, false, false, false),
            (UploadKind::VideoFrame, false, false, false, false),
            (UploadKind::VideoThumbnail, true, true, false, false),
            (UploadKind::MangaVideoThumbnail, true, true, true, false),
            (UploadKind::StaticThumbnail, true, false, false, false),
            (UploadKind::MangaPage, true, true, true, false),
            (UploadKind::MangaAnimatedFrame, false, false, false, false),
            (
                UploadKind::Placeholder(PlaceholderKind::StaticImage),
                true,
                false,
                false,
                true,
            ),
            (
                UploadKind::Placeholder(PlaceholderKind::Video),
                true,
                false,
                false,
                true,
            ),
            (
                UploadKind::Placeholder(PlaceholderKind::AnimatedImage),
                false,
                false,
                false,
                false,
            ),
        ];

        assert_eq!(expected.len(), all_kinds().len());
        for (kind, mipmap_allowed, minify, nav, budget) in expected {
            let p = i.policy(kind);
            assert_eq!(p.mipmap_allowed, mipmap_allowed, "{kind:?} mipmap");
            assert_eq!(
                p.display_min_side != 0.0,
                minify,
                "{kind:?} minification check"
            );
            assert_eq!(p.navigation_active, nav, "{kind:?} navigation veto");
            assert_eq!(p.frame_budget_tight, budget, "{kind:?} budget veto");
        }
    }

    #[test]
    fn oversized_payload_is_skipped_before_color_image() {
        // Byte ceiling: a 20000x20000 RGBA payload (1.6 GB) must be refused before any ColorImage copy.
        let reason = oversized_payload_reason((20_000, 20_000), 1_600_000_000, 16_384)
            .expect("oversized payload must be refused");
        assert!(
            reason.contains("upload ceiling"),
            "unexpected reason: {reason}"
        );

        // Side ceiling: also refuses a small payload whose dims exceed the GPU limit.
        let reason = oversized_payload_reason((8192, 64), 64 * 8192, 4096)
            .expect("over-side payload must be refused");
        assert!(
            reason.contains("texture side"),
            "unexpected reason: {reason}"
        );

        // A legitimate full-size page still passes.
        assert_eq!(
            oversized_payload_reason((4096, 4096), 4096 * 4096 * 4, 8192),
            None
        );
    }

    #[test]
    fn rgba_vec_to_color_image_opaque_matches_egui() {
        let mut rgba = Vec::with_capacity(64 * 64 * 4);
        for i in 0..(64 * 64) {
            rgba.push((i & 0xff) as u8);
            rgba.push(((i * 3) & 0xff) as u8);
            rgba.push(((i * 7) & 0xff) as u8);
            rgba.push(255);
        }
        let expected = egui::ColorImage::from_rgba_unmultiplied([64, 64], &rgba);
        let actual = rgba_vec_to_color_image(64, 64, rgba);
        assert_eq!(actual.size, expected.size);
        assert_eq!(actual.pixels, expected.pixels);
    }

    #[test]
    fn rgba_vec_to_color_image_alpha_premultiplies_like_egui() {
        let mut rgba = Vec::new();
        for a in [0u8, 1, 64, 127, 128, 254, 255] {
            for r in [0u8, 37, 128, 255] {
                rgba.extend_from_slice(&[r, r.wrapping_add(50), 255 - r, a]);
            }
        }
        // 7 alpha levels x 4 red levels = 28 pixels.
        assert_eq!(rgba.len(), 28 * 4);
        let expected = egui::ColorImage::from_rgba_unmultiplied([4, 7], &rgba);
        let actual = rgba_vec_to_color_image(4, 7, rgba);
        assert_eq!(actual.size, expected.size);
        assert_eq!(actual.pixels, expected.pixels);
    }

    #[test]
    fn rgba_vec_to_color_image_empty_or_mismatched_returns_default() {
        let empty = rgba_vec_to_color_image(0, 0, Vec::new());
        assert!(empty.pixels.is_empty());

        let mismatched = rgba_vec_to_color_image(2, 2, vec![255; 8]);
        assert!(mismatched.pixels.is_empty());
    }

    #[test]
    fn mipmap_deferred_tracks_only_temporary_gating() {
        let mut policy = inputs();
        policy.display_min_side = 500.0;
        policy.navigation_active = true;
        let nav_policy = policy.policy(UploadKind::MangaPage);
        assert!(!nav_policy.mipmap_enabled((1000, 1000)));
        assert!(nav_policy.mipmap_deferred((1000, 1000)));

        // Not deferred when mipmaps would stay disabled at rest (not minified enough or disallowed).
        assert!(!nav_policy.mipmap_deferred((520, 520)));
        policy.mipmap_static = false;
        assert!(!policy
            .policy(UploadKind::MangaPage)
            .mipmap_deferred((1000, 1000)));

        // Not deferred once settled (mipmaps are enabled directly).
        policy.mipmap_static = true;
        policy.navigation_active = false;
        let settled_policy = policy.policy(UploadKind::MangaPage);
        assert!(settled_policy.mipmap_enabled((1000, 1000)));
        assert!(!settled_policy.mipmap_deferred((1000, 1000)));
    }

    #[test]
    fn pixel_source_color_image_passes_same_arc_without_copy() {
        let arc = rgba_vec_to_color_image(2, 2, vec![255; 16]);
        let data = image_data(PixelSource::ColorImage(&arc), (2, 2));
        match data {
            egui::ImageData::Color(passed) => assert!(Arc::ptr_eq(&arc, &passed)),
        }
    }

    #[test]
    fn oversized_tiled_payload_validates_each_tile_against_max_texture_side() {
        let tile = |w: u32, h: u32| crate::manga_loader::DecodedTile {
            y_start: 0,
            height: h,
            color_image: rgba_vec_to_color_image(w, h, vec![255; (w * h * 4) as usize]),
        };

        // Total height 10_000 > max_texture_side 4096, but each tile <= 2048 so it passes.
        let tiles = vec![
            tile(64, 2048),
            tile(64, 2048),
            tile(64, 2048),
            tile(64, 2048),
            tile(64, 1808),
        ];
        let total_bytes: usize = tiles.iter().map(|t| t.rgba_byte_len()).sum();
        assert_eq!(
            oversized_tiled_payload_reason(&tiles, total_bytes, 4096),
            None
        );

        // A tile exceeding max_texture_side is refused.
        let bad_tiles = vec![tile(64, 2048), tile(64, 4097)];
        let bad_bytes: usize = bad_tiles.iter().map(|t| t.rgba_byte_len()).sum();
        let reason = oversized_tiled_payload_reason(&bad_tiles, bad_bytes, 4096)
            .expect("tile exceeding max_texture_side must be rejected");
        assert!(reason.contains("texture side"));

        // Aggregate exceeding MAX_UPLOAD_RGBA_BYTES is refused.
        let ceiling_reason =
            oversized_tiled_payload_reason(&tiles, MAX_UPLOAD_RGBA_BYTES + 4, 8192)
                .expect("aggregate over upload ceiling must be rejected");
        assert!(ceiling_reason.contains("upload ceiling"));
    }

    #[test]
    fn texture_options_use_clamp_to_edge() {
        for filter in [TextureFilter::Nearest, TextureFilter::Linear] {
            for mipmap in [false, true] {
                assert_eq!(
                    filter.to_egui_options_with_mipmap(mipmap).wrap_mode,
                    egui::TextureWrapMode::ClampToEdge
                );
            }
        }
    }

    #[test]
    fn opaque_bytes_converts_safely_in_debug_builds() {
        let bytes = Bytes::from(vec![10u8, 20, 30, 255, 40, 50, 60, 255]);
        let img = try_color_image_from_opaque_rgba_bytes([2, 1], &bytes)
            .expect("opaque bytes must convert cleanly");
        assert_eq!(
            img.pixels,
            vec![
                egui::Color32::from_rgb(10, 20, 30),
                egui::Color32::from_rgb(40, 50, 60),
            ]
        );
    }
}
