//! RGBA first-frame payload shared by video thumbnails and cached image frames.

use std::sync::Arc;

#[derive(Clone)]
pub struct FirstFrame {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub original_width: u32,
    pub original_height: u32,
    /// Pre-converted egui `ColorImage` built off the UI thread for zero-copy upload.
    pub color_image: Option<Arc<egui::ColorImage>>,
}

impl FirstFrame {
    pub fn new(
        pixels: Vec<u8>,
        width: u32,
        height: u32,
        original_width: u32,
        original_height: u32,
    ) -> Self {
        let expected_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4));
        let color_image =
            if width > 0 && height > 0 && expected_len.is_some_and(|len| pixels.len() == len) {
                Some(crate::texture_upload::rgba_slice_to_color_image(
                    width, height, &pixels,
                ))
            } else {
                None
            };
        Self {
            pixels,
            width,
            height,
            original_width,
            original_height,
            color_image,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FirstFrame;

    #[test]
    fn new_keeps_every_field() {
        let frame = FirstFrame::new(vec![0; 4], 2, 2, 10, 10);
        assert_eq!(frame.pixels.len(), 4);
        assert_eq!((frame.width, frame.height), (2, 2));
        assert_eq!((frame.original_width, frame.original_height), (10, 10));
    }
}
