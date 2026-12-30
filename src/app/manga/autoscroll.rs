//! Manga freehand autoscroll indicator painting and the strip-item open binding check.
//! Autoscroll motion/anchor state is driven from the draw/scroll paths; this file only paints
//! the indicator and answers whether right-click opens the hovered strip item.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Paint the freehand autoscroll marker at `anchor` (egui points): 18 px filled disc, ring,
    /// 4.5 px center dot and +/-7 px crosshair in fixed greys. When `pointer_pos` is > 2 px away,
    /// draw a direction arrow capped at 44 px from the anchor (8 px head, +/-5 px wings), stroked
    /// with the configured arrow RGB/alpha; the fill disc uses `manga_autoscroll_circle_fill_alpha`.
    pub(crate) fn paint_manga_autoscroll_indicator(
        &self,
        painter: &egui::Painter,
        anchor: egui::Pos2,
        pointer_pos: Option<egui::Pos2>,
    ) {
        let fill_alpha = self.config.manga_autoscroll_circle_fill_alpha;
        let [arrow_r, arrow_g, arrow_b] = self.config.manga_autoscroll_arrow_rgb;
        let arrow_alpha = self.config.manga_autoscroll_arrow_alpha;

        painter.circle_filled(
            anchor,
            18.0,
            egui::Color32::from_rgba_unmultiplied(35, 35, 35, fill_alpha),
        );
        painter.circle_stroke(
            anchor,
            18.0,
            egui::Stroke::new(
                1.6_f32,
                egui::Color32::from_rgba_unmultiplied(210, 210, 210, 190),
            ),
        );
        painter.circle_filled(
            anchor,
            4.5,
            egui::Color32::from_rgba_unmultiplied(245, 245, 245, 205),
        );
        painter.line_segment(
            [
                egui::pos2(anchor.x - 7.0, anchor.y),
                egui::pos2(anchor.x + 7.0, anchor.y),
            ],
            egui::Stroke::new(
                1.2_f32,
                egui::Color32::from_rgba_unmultiplied(210, 210, 210, 180),
            ),
        );
        painter.line_segment(
            [
                egui::pos2(anchor.x, anchor.y - 7.0),
                egui::pos2(anchor.x, anchor.y + 7.0),
            ],
            egui::Stroke::new(
                1.2_f32,
                egui::Color32::from_rgba_unmultiplied(210, 210, 210, 180),
            ),
        );

        if let Some(cursor) = pointer_pos {
            let delta = cursor - anchor;
            let len = delta.length();
            if len > 2.0 {
                let direction = delta / len;
                let tip = anchor + direction * len.min(44.0);
                let perp = egui::vec2(-direction.y, direction.x);
                let stroke = egui::Stroke::new(
                    2.0_f32,
                    egui::Color32::from_rgba_unmultiplied(arrow_r, arrow_g, arrow_b, arrow_alpha),
                );

                painter.line_segment([anchor, tip], stroke);

                let head_a = tip - direction * 8.0 + perp * 5.0;
                let head_b = tip - direction * 8.0 - perp * 5.0;
                painter.line_segment([tip, head_a], stroke);
                painter.line_segment([tip, head_b], stroke);
            }
        }
    }

    /// True when the layout's goto-file action is bound to right mouse. Callers gate their
    /// generic secondary-click handling on this so right-click serves only the goto-file open.
    pub(crate) fn strip_item_open_uses_right_click(&self) -> bool {
        self.config.action_uses_binding(
            self.manga_layout_goto_file_action(),
            &InputBinding::MouseRight,
        )
    }
}
