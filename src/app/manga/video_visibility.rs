//! Preview-tracked visibility and hidden video pruning.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    pub(crate) fn video_resume_seek_needed(current: Option<Duration>, target: Duration) -> bool {
        let target_secs = target.as_secs_f64();
        if !target_secs.is_finite() || target_secs <= Self::VIDEO_RESUME_MIN_SECONDS {
            return false;
        }

        let Some(current_secs) = current
            .map(|position| position.as_secs_f64())
            .filter(|secs| secs.is_finite())
        else {
            return true;
        };

        (current_secs - target_secs).abs() > Self::VIDEO_RESUME_SEEK_EPSILON_SECONDS
    }

    pub(crate) fn manga_strip_focused_video_playing(&self) -> bool {
        if self.mode().is_solo() || self.mode().is_masonry() {
            return false;
        }

        let Some(focused_idx) = self.manga_focused_video_index else {
            return false;
        };

        self.manga_video_players
            .get(&focused_idx)
            .is_some_and(|player| player.is_playing())
    }

    /// Pause active manga video players (optionally excluding `exclude_index`) and record their
    /// exact resume positions while keeping their players and last-frame surfaces alive until they
    /// scroll out of view.
    fn pause_manga_video_players_and_record_resume(&mut self, exclude_index: Option<usize>) {
        let indices: Vec<usize> = self
            .manga_video_players
            .keys()
            .copied()
            .filter(|&idx| Some(idx) != exclude_index)
            .collect();
        for idx in indices {
            let record_position = self.manga_video_player_matches(idx);
            let mut position_to_record = None;
            if let Some(player) = self.manga_video_players.get_mut(&idx) {
                if record_position {
                    position_to_record = Self::latest_video_position_from_player(player);
                }
                if player.is_playing() {
                    player.pause_async();
                }
            }
            if let Some(position) = position_to_record {
                self.manga_record_video_preview_resume_secs(idx, position);
            }
        }
    }

    /// Update manga video playback based on current scroll position.
    /// Ensures only one video plays at a time (the focused one).
    ///
    /// Input policy, shared with animations: mouse scrolling/hovering triggers
    /// the focused tile's load/play instantly (no navigation-activity guard),
    /// while a physically held keyboard scroll key defers the trigger — spawn,
    /// resume seek and play — until the release frame.
    pub(crate) fn manga_update_video_focus(&mut self, ctx: &egui::Context) {
        self.manga_poll_video_control_errors();
        if self.mode().is_solo() || self.image_list.is_empty() {
            self.manga_video_pending_play_after_paint = None;
            self.clear_pending_manga_video_load_with_reason("solo_or_empty");
            return;
        }

        let keyboard_held = self.manga_keyboard_navigation_held(ctx);

        if !gstreamer_runtime_available() {
            if self.manga_focused_video_index.is_some() {
                for player in self.manga_video_players.values_mut() {
                    if player.is_playing() {
                        player.pause_async();
                    }
                }
            }
            self.manga_focused_video_index = None;
            self.manga_video_pending_play_after_paint = None;
            self.clear_pending_manga_video_load_with_reason("no_gst");
            self.video_playback_unavailable_reason =
                Some(Self::gstreamer_missing_video_error_text().to_string());
            return;
        }

        if self.mode().is_masonry() {
            self.prune_manga_video_failed(None);
        }

        let visible_indices_for_preview = self.manga_prune_hidden_video_preview_state();
        self.prune_manga_video_failed(visible_indices_for_preview.as_ref());

        // Masonry hover autoplay follows the cursor; strip follows the focused tile.
        let focused_idx = if self.mode().is_masonry() {
            if let Some(hovered_idx) = self.manga_hovered_media_index {
                hovered_idx
            } else {
                // Nothing hovered: pause whatever was playing, record exact resume positions,
                // and keep players + last-frame surfaces alive for instant resume on re-hover.
                if self.manga_focused_video_index.is_some() {
                    self.pause_manga_video_players_and_record_resume(None);
                    self.manga_focused_video_index = None;
                }
                self.manga_video_pending_play_after_paint = None;
                self.clear_pending_manga_video_load_with_reason("unhover");
                return;
            }
        } else {
            self.manga_get_focused_media_index()
        };

        // Check if the focused item is a video
        let focused_is_video = self
            .manga_loader
            .as_ref()
            .and_then(|loader| loader.get_media_type(focused_idx))
            .map_or(false, |mt| mt == MangaMediaType::Video);

        // Also check by file extension as a fallback. Skip videos already marked unloadable so
        // hovering/focusing a broken file does not loop-spawn failed players.
        let focused_is_video = !self.manga_media_is_unloadable(focused_idx)
            && (focused_is_video
                || self
                    .image_list
                    .get(focused_idx)
                    .is_some_and(|p| is_supported_video(p)));

        let muted_override = self.manga_video_user_muted;
        let volume_override = self.manga_video_user_volume;
        let muted = muted_override.unwrap_or(if self.config.video_muted_remember {
            self.config.state_muted
        } else {
            self.config.video_muted_by_default
        });
        let volume = volume_override.unwrap_or(if self.config.video_volume_remember {
            self.config.state_volume
        } else {
            self.config.video_default_volume
        });

        if focused_is_video {
            if self.manga_video_failed.contains_key(&focused_idx) {
                self.manga_focused_video_index = None;
                self.manga_video_pending_play_after_paint = None;
                self.clear_pending_manga_video_load_with_reason("failed_memo");
                return;
            }

            // Hover autoplay is gated: a tile the safety gate blocks starts no pipeline and
            // shows the X card instead. Tiles that already own a player are never gated, so a
            // running preview is not torn down mid-hover.
            if self.mode().is_masonry()
                && !self.manga_video_players.contains_key(&focused_idx)
                && self.masonry_video_playback_block(focused_idx).is_some()
            {
                self.pause_manga_video_players_and_record_resume(None);
                self.manga_focused_video_index = None;
                self.manga_video_pending_play_after_paint = None;
                self.clear_pending_manga_video_load_with_reason("safety_gate");
                return;
            }

            let focus_changed = self.manga_focused_video_index != Some(focused_idx);
            let resume_position = self.manga_resume_position_for_index(focused_idx);
            if self.manga_video_textures.contains_key(&focused_idx)
                || self.manga_video_gpu_surfaces.contains_key(&focused_idx)
            {
                self.touch_manga_video_texture(focused_idx);
            }
            if self.manga_video_players.contains_key(&focused_idx)
                && !self.manga_video_player_matches(focused_idx)
            {
                self.remove_manga_video_player(focused_idx);
                self.remove_manga_video_texture(focused_idx);
            }

            if focus_changed {
                self.pause_manga_video_players_and_record_resume(Some(focused_idx));
                if self.manga_video_pending_play_after_paint != Some(focused_idx) {
                    self.manga_video_pending_play_after_paint = None;
                }
            }

            let pending_play_after_paint =
                self.manga_video_pending_play_after_paint == Some(focused_idx);
            if pending_play_after_paint {
                self.manga_video_pending_play_after_paint = None;
            }

            let mut play_refused = false;
            if let Some(player) = self.manga_video_players.get_mut(&focused_idx) {
                if keyboard_held && (focus_changed || pending_play_after_paint) {
                    // Held-key hold: focus keeps churning while the key is down, so
                    // neither the resume seek nor play fires yet. The trigger is
                    // deferred through pending_play_after_paint to the release frame
                    // (focus stays latched below, so the seek/play run then).
                    self.manga_video_pending_play_after_paint = Some(focused_idx);
                } else if !keyboard_held {
                    if focus_changed || pending_play_after_paint {
                        let seeked =
                            Self::seek_video_player_to_resume_position(player, resume_position);
                        if crate::diag::enabled() {
                            let displayed_pts = player.displayed_position();
                            crate::diag::trace_lazy("hover-resume", || {
                                format!(
                                    "idx={focused_idx} resume_pos_ms={} displayed_pts_ms={} seeked={seeked}",
                                    resume_position.map_or_else(
                                        || "none".to_string(),
                                        |d| d.as_millis().to_string(),
                                    ),
                                    displayed_pts.map_or_else(
                                        || "none".to_string(),
                                        |d| d.as_millis().to_string(),
                                    ),
                                )
                            });
                        }
                    }

                    // Enqueues only; a failed state change surfaces via the control-error poll.
                    if (focus_changed || pending_play_after_paint) && !player.is_playing() {
                        let played_ok = player.play_async();
                        if pending_play_after_paint && crate::diag::enabled() {
                            let since_arrived_ms = self
                                .diag_hover_trace
                                .filter(|(idx, _, _, _)| *idx == focused_idx)
                                .map(|(_, arrived_at, _, _)| arrived_at.elapsed().as_millis());
                            let current_pts = player.displayed_position();
                            crate::diag::trace_lazy("hover-play", || {
                                format!(
                                "idx={focused_idx} since_arrived_ms={} played_ok={played_ok} current_pts_ms={}",
                                since_arrived_ms.map_or_else(
                                    || "none".to_string(),
                                    |ms| ms.to_string(),
                                ),
                                current_pts.map_or_else(
                                    || "none".to_string(),
                                    |d| d.as_millis().to_string(),
                                ),
                            )
                            });
                        }
                        if !played_ok {
                            if pending_play_after_paint {
                                self.manga_video_pending_play_after_paint = Some(focused_idx);
                            }
                            // Refused: keep focus unlatched so the next frame retries instead of
                            // leaving this tile unable to play.
                            play_refused = true;
                            if self.last_video_play_refused_log.map_or(true, |at| {
                                at.elapsed() >= Self::MANGA_VIDEO_PLAY_REFUSED_LOG_INTERVAL
                            }) {
                                self.last_video_play_refused_log = Some(Instant::now());
                                crate::diag::trace(
                                    "video-control",
                                    "manga video control queue refused play; retrying next frame",
                                );
                            }
                        }
                    }
                }
            }

            if let Some(player) = self.manga_video_players.get_mut(&focused_idx) {
                if focus_changed {
                    // Apply user's persisted mute/volume settings when switching focus.
                    Self::apply_video_audio_overrides(player, muted_override, volume_override);
                }

                if Self::manga_video_focus_should_latch(play_refused) {
                    self.manga_focused_video_index = Some(focused_idx);
                }
                if !self.manga_video_load_pending_for_index(focused_idx) {
                    self.clear_pending_manga_video_load_with_reason("focus_changed_resident");
                }

                // Evict video players that are far from view.
                self.manga_evict_distant_video_players(
                    focused_idx,
                    visible_indices_for_preview.as_ref(),
                );
                return;
            }

            self.manga_focused_video_index = Some(focused_idx);

            let Some(path) = self.image_list.get(focused_idx).cloned() else {
                self.manga_focused_video_index = None;
                self.clear_pending_manga_video_load_with_reason("missing_path");
                return;
            };

            // Stale gate: a coordinator/gst wedge can leave the request pending forever, so an
            // expired one is abandoned here and resubmitted in the same frame. The late result is
            // discarded by the request_id/index/path check in poll_pending_manga_video_load.
            if self
                .pending_manga_video_load
                .as_ref()
                .is_some_and(|pending| {
                    pending.index == focused_idx
                        && Self::manga_video_load_expired(pending.started_at, Instant::now())
                })
            {
                self.clear_pending_manga_video_load_with_reason("expired");
                self.perf_metrics.count(Metric::MangaVideoAsyncStale, 1);
                crate::diag::trace(
                    "video-control",
                    "stale manga focused video load expired; resubmitting",
                );
            }

            // Held-key hold applies to the spawn too (see the resident-player
            // branch above); mouse scrolling spawns instantly on focus.
            if !keyboard_held && !self.manga_video_load_pending_for_index(focused_idx) {
                // Ensure GStreamer is initialized before background startup work.
                self.gstreamer_initialized = true;
                self.start_async_manga_focused_video_load(
                    focused_idx,
                    path,
                    muted,
                    volume,
                    true,
                    false,
                );
            }

            return;
        } else {
            // Focused item is not a video - pause all active videos and record their exact
            // resume positions while keeping their players and last-frame surfaces alive until
            // they scroll out of the viewport.
            self.pause_manga_video_players_and_record_resume(None);
            self.manga_focused_video_index = None;
            self.manga_video_pending_play_after_paint = None;

            self.clear_pending_manga_video_load_with_reason("focus_non_video");
        }
    }
}
