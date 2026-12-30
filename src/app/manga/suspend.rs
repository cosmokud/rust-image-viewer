//! Video position helper for solo<->manga resume recording.

#![allow(unused_imports)]

use crate::app::*;
use crate::prelude::*;

impl ImageViewer {
    /// Freshest known playback position, in precedence order: latest decoded frame's PTS (if
    /// any), else `displayed_position()` (last presented frame PTS, falling back to pipeline
    /// position), else a direct `position()` query (redundant with the previous fallback, kept
    /// as belt-and-braces). Used when recording resume positions on mode transitions.
    pub(crate) fn latest_video_position_from_player(player: &mut VideoPlayer) -> Option<Duration> {
        player
            .get_frame()
            .and_then(|frame| frame.pts)
            .or_else(|| player.displayed_position())
            .or_else(|| player.position())
    }
}
