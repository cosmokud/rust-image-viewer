//! Solo next/prev/first/last navigation (incl. pending initial-scan replay) and video stepping.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl SoloPendingNavigation {
    /// Preload bias: Steps > 0 / First -> Forward, Steps < 0 / Last -> Backward, Steps(0) -> None.
    pub(crate) fn momentum(self) -> Option<SoloPreloadMomentum> {
        match self {
            SoloPendingNavigation::Steps(steps) if steps > 0 => Some(SoloPreloadMomentum::Forward),
            SoloPendingNavigation::Steps(steps) if steps < 0 => Some(SoloPreloadMomentum::Backward),
            SoloPendingNavigation::First => Some(SoloPreloadMomentum::Forward),
            SoloPendingNavigation::Last => Some(SoloPreloadMomentum::Backward),
            SoloPendingNavigation::Steps(_) => None,
        }
    }

    /// Steps wrap modulo len via rem_euclid after clamping `resolved_index` to len-1; First/Last map to ends; empty -> 0.
    pub(crate) fn resolve(self, resolved_index: usize, len: usize) -> usize {
        if len == 0 {
            return 0;
        }
        match self {
            SoloPendingNavigation::Steps(steps) => {
                let len = len as isize;
                let base = resolved_index.min(len.saturating_sub(1) as usize) as isize;
                (base + (steps as isize).rem_euclid(len)).rem_euclid(len) as usize
            }
            SoloPendingNavigation::First => 0,
            SoloPendingNavigation::Last => len.saturating_sub(1),
        }
    }
}

impl ImageViewer {
    /// Queues next/prev/first/last while the initial startup scan is pending and the list has one
    /// entry (solo, InitialLoad, len <= 1); `poll_pending_media_directory_scan` replays it on the
    /// resolved list. Steps combine via saturating_add, anything else replaces; sets momentum now.
    pub(crate) fn queue_solo_navigation_for_pending_directory(
        &mut self,
        navigation: SoloPendingNavigation,
    ) -> bool {
        if !self.mode().is_solo()
            || self.pending_media_directory_scan.is_none()
            || self.pending_media_directory_scan_kind
                != Some(PendingMediaDirectoryScanKind::InitialLoad)
            || self.image_list.len() > 1
        {
            return false;
        }

        self.pending_solo_navigation = Some(match (self.pending_solo_navigation, navigation) {
            (Some(SoloPendingNavigation::Steps(previous)), SoloPendingNavigation::Steps(steps)) => {
                SoloPendingNavigation::Steps(previous.saturating_add(steps))
            }
            (_, navigation) => navigation,
        });
        if let Some(momentum) = self
            .pending_solo_navigation
            .and_then(SoloPendingNavigation::momentum)
        {
            self.set_solo_preload_momentum(momentum);
        }
        true
    }

    /// Nearest video candidate forward/backward (wrapping, current excluded); None if len <= 1 or none; probes animated WebP/PNG.
    pub(crate) fn adjacent_video_index(&self, forward: bool) -> Option<usize> {
        let len = self.image_list.len();
        if len <= 1 {
            return None;
        }

        for step in 1..len {
            let candidate = if forward {
                (self.current_index + step) % len
            } else {
                (self.current_index + len - (step % len)) % len
            };

            if self
                .image_list
                .get(candidate)
                .is_some_and(|path| Self::is_video_navigation_candidate_path(path.as_path()))
            {
                return Some(candidate);
            }
        }

        None
    }

    pub(crate) fn navigate_video_file(&mut self, forward: bool) {
        let Some(target_index) = self.adjacent_video_index(forward) else {
            return;
        };

        self.navigate_video_file_to_index(target_index);
    }

    /// Jumps only if `target_index` is still a video candidate: strip moves index/scroll/preload;
    /// solo saves view state, moves index and loads retaining the visible media.
    pub(crate) fn navigate_video_file_to_index(&mut self, target_index: usize) {
        if !self
            .image_list
            .get(target_index)
            .is_some_and(|path| Self::is_video_navigation_candidate_path(path.as_path()))
        {
            return;
        }

        if self.mode().is_strip() {
            self.stop_manga_wheel_scroll();
            self.set_current_index_clamped(target_index);
            let scroll_to = self.manga_get_scroll_offset_for_index(target_index);
            self.manga_scroll_target = scroll_to;
            self.manga_update_preload_queue();
            return;
        }

        self.save_current_fullscreen_view_state();
        self.set_current_index_clamped(target_index);
        let path = self.image_list[self.current_index].clone();
        self.load_image_retaining_visible_media(&path);
    }

    /// Solo previous (wraps 0 -> last): queues during the initial scan, sets Backward momentum,
    /// saves fullscreen view state (no-op unless fullscreen solo + config flag) and loads; strip scrolls.
    pub(crate) fn prev_image(&mut self) {
        if self.image_list.is_empty() {
            return;
        }

        if self.mode().is_strip() {
            self.stop_manga_wheel_scroll();
            let prev_index = if self.current_index == 0 {
                self.image_list.len() - 1
            } else {
                self.current_index - 1
            };
            self.set_current_index_clamped(prev_index);
            let scroll_to = self.manga_get_scroll_offset_for_index(prev_index);
            self.manga_scroll_target = scroll_to;
            self.manga_update_preload_queue();
            return;
        }

        if self.queue_solo_navigation_for_pending_directory(SoloPendingNavigation::Steps(-1)) {
            return;
        }
        if self.image_list.len() <= 1 {
            return;
        }

        self.save_current_fullscreen_view_state();
        self.set_solo_preload_momentum(SoloPreloadMomentum::Backward);

        self.set_current_index_clamped(if self.current_index == 0 {
            self.image_list.len() - 1
        } else {
            self.current_index - 1
        });
        let path = self.image_list[self.current_index].clone();
        self.load_image_retaining_visible_media(&path);
    }

    /// Solo first (same queue/save guards as `prev_image`, loads index 0 unless already there); strip jumps to start.
    pub(crate) fn first_image(&mut self) {
        if self.image_list.is_empty() {
            return;
        }

        if self.mode().is_strip() {
            self.manga_go_to_start();
            return;
        }

        if self.queue_solo_navigation_for_pending_directory(SoloPendingNavigation::First) {
            return;
        }
        if self.image_list.len() <= 1 || self.current_index == 0 {
            return;
        }

        self.save_current_fullscreen_view_state();

        self.set_current_index_clamped(0);
        let path = self.image_list[self.current_index].clone();
        self.load_image_retaining_visible_media(&path);
    }

    /// Solo last (same guards as `first_image`, loads len-1 unless already there); strip jumps to end.
    pub(crate) fn last_image(&mut self) {
        if self.image_list.is_empty() {
            return;
        }

        if self.mode().is_strip() {
            self.manga_go_to_end();
            return;
        }

        if self.queue_solo_navigation_for_pending_directory(SoloPendingNavigation::Last) {
            return;
        }
        let last_index = self.image_list.len() - 1;
        if self.image_list.len() <= 1 || self.current_index == last_index {
            return;
        }

        self.save_current_fullscreen_view_state();

        self.set_current_index_clamped(last_index);
        let path = self.image_list[self.current_index].clone();
        self.load_image_retaining_visible_media(&path);
    }

    pub(crate) fn valid_layout_bounds(size: egui::Vec2) -> Option<egui::Vec2> {
        (size.x.is_finite() && size.y.is_finite() && size.x > 0.0 && size.y > 0.0).then_some(size)
    }
}
