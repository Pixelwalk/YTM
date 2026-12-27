use mpris_server::zbus::{self, fdo};
use mpris_server::{
    LoopStatus, Metadata, PlaybackRate, PlaybackStatus, PlayerInterface, Property, RootInterface,
    Server, Time, TrackId, Volume,
};
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

use crate::app::{APP_ID, APP_TITLE};
use crate::media::{PlayerCommand, PlayerState};

const TRACK_ID_PATH: &str = "/io/github/pixelwalk/ytm/Track";

struct YtmMpris {
    state_rx: watch::Receiver<PlayerState>,
    cmd_tx: mpsc::UnboundedSender<PlayerCommand>,
}

impl YtmMpris {
    fn current_state(&self) -> PlayerState {
        self.state_rx.borrow().clone()
    }

    fn send(&self, cmd: PlayerCommand) {
        if self.cmd_tx.send(cmd).is_err() {
            debug!(?cmd, "Command channel closed; ignoring MPRIS action");
        }
    }
}

fn to_playback_status(state: &PlayerState) -> PlaybackStatus {
    if state.is_playing {
        PlaybackStatus::Playing
    } else if state.title.is_some() || state.artist.is_some() {
        PlaybackStatus::Paused
    } else {
        PlaybackStatus::Stopped
    }
}

fn to_metadata(state: &PlayerState) -> Metadata {
    let mut builder = Metadata::builder();

    if state.title.is_some() || state.artist.is_some() {
        if let Ok(track_id) = TrackId::try_from(TRACK_ID_PATH) {
            builder = builder.trackid(track_id);
        }
    }

    if let Some(title) = &state.title {
        builder = builder.title(title.as_str());
    }
    if let Some(artist) = &state.artist {
        builder = builder.artist([artist.as_str()]);
    }
    if let Some(album) = &state.album {
        builder = builder.album(album.as_str());
    }
    if let Some(art_url) = &state.artwork_url {
        builder = builder.art_url(art_url.as_str());
    }
    if let Some(duration_ms) = state.duration_ms {
        builder = builder.length(Time::from_millis(duration_ms as i64));
    }

    builder.build()
}

impl RootInterface for YtmMpris {
    async fn raise(&self) -> fdo::Result<()> {
        self.send(PlayerCommand::ShowWindow);
        Ok(())
    }

    async fn quit(&self) -> fdo::Result<()> {
        self.send(PlayerCommand::Quit);
        Ok(())
    }

    async fn can_quit(&self) -> fdo::Result<bool> {
        Ok(true)
    }

    async fn fullscreen(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn set_fullscreen(&self, _fullscreen: bool) -> zbus::Result<()> {
        Ok(())
    }

    async fn can_set_fullscreen(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn can_raise(&self) -> fdo::Result<bool> {
        Ok(true)
    }

    async fn has_track_list(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn identity(&self) -> fdo::Result<String> {
        Ok(APP_TITLE.to_string())
    }

    async fn desktop_entry(&self) -> fdo::Result<String> {
        Ok(APP_ID.to_string())
    }

    async fn supported_uri_schemes(&self) -> fdo::Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn supported_mime_types(&self) -> fdo::Result<Vec<String>> {
        Ok(Vec::new())
    }
}

impl PlayerInterface for YtmMpris {
    async fn next(&self) -> fdo::Result<()> {
        self.send(PlayerCommand::NextTrack);
        Ok(())
    }

    async fn previous(&self) -> fdo::Result<()> {
        self.send(PlayerCommand::PrevTrack);
        Ok(())
    }

    async fn pause(&self) -> fdo::Result<()> {
        if self.current_state().is_playing {
            self.send(PlayerCommand::TogglePlayPause);
        }
        Ok(())
    }

    async fn play_pause(&self) -> fdo::Result<()> {
        self.send(PlayerCommand::TogglePlayPause);
        Ok(())
    }

    async fn stop(&self) -> fdo::Result<()> {
        if self.current_state().is_playing {
            self.send(PlayerCommand::TogglePlayPause);
        }
        Ok(())
    }

    async fn play(&self) -> fdo::Result<()> {
        if !self.current_state().is_playing {
            self.send(PlayerCommand::TogglePlayPause);
        }
        Ok(())
    }

    async fn seek(&self, offset: Time) -> fdo::Result<()> {
        let state = self.current_state();
        let current_ms = state.position_ms.unwrap_or(0) as i64;
        let target_ms = (current_ms + offset.as_millis()).max(0);
        let clamped_ms = match state.duration_ms {
            Some(dur) if dur > 0 => target_ms.min(dur as i64),
            _ => target_ms,
        };
        self.send(PlayerCommand::Seek(clamped_ms as u64));
        Ok(())
    }

    async fn set_position(&self, _track_id: TrackId, position: Time) -> fdo::Result<()> {
        let state = self.current_state();
        let target_ms = position.as_millis().max(0);
        let clamped_ms = match state.duration_ms {
            Some(dur) if dur > 0 => target_ms.min(dur as i64),
            _ => target_ms,
        };
        self.send(PlayerCommand::Seek(clamped_ms as u64));
        Ok(())
    }

    async fn open_uri(&self, _uri: String) -> fdo::Result<()> {
        Ok(())
    }

    async fn playback_status(&self) -> fdo::Result<PlaybackStatus> {
        Ok(to_playback_status(&self.current_state()))
    }

    async fn loop_status(&self) -> fdo::Result<LoopStatus> {
        Ok(LoopStatus::None)
    }

    async fn set_loop_status(&self, _loop_status: LoopStatus) -> zbus::Result<()> {
        Ok(())
    }

    async fn rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(1.0)
    }

    async fn set_rate(&self, _rate: PlaybackRate) -> zbus::Result<()> {
        Ok(())
    }

    async fn shuffle(&self) -> fdo::Result<bool> {
        Ok(false)
    }

    async fn set_shuffle(&self, _shuffle: bool) -> zbus::Result<()> {
        Ok(())
    }

    async fn metadata(&self) -> fdo::Result<Metadata> {
        Ok(to_metadata(&self.current_state()))
    }

    async fn volume(&self) -> fdo::Result<Volume> {
        Ok(1.0)
    }

    async fn set_volume(&self, _volume: Volume) -> zbus::Result<()> {
        Ok(())
    }

    async fn position(&self) -> fdo::Result<Time> {
        let pos_ms = self.current_state().position_ms.unwrap_or(0) as i64;
        Ok(Time::from_millis(pos_ms))
    }

    async fn minimum_rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(1.0)
    }

    async fn maximum_rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(1.0)
    }

    async fn can_go_next(&self) -> fdo::Result<bool> {
        Ok(true)
    }

    async fn can_go_previous(&self) -> fdo::Result<bool> {
        Ok(true)
    }

    async fn can_play(&self) -> fdo::Result<bool> {
        Ok(true)
    }

    async fn can_pause(&self) -> fdo::Result<bool> {
        Ok(true)
    }

    async fn can_seek(&self) -> fdo::Result<bool> {
        Ok(self.current_state().duration_ms.is_some_and(|d| d > 0))
    }

    async fn can_control(&self) -> fdo::Result<bool> {
        Ok(true)
    }
}

/// Start the MPRIS2 D-Bus server under `org.mpris.MediaPlayer2.io.github.pixelwalk.ytm`
/// and emit `PropertiesChanged` updates until `shutdown_rx` signals `true`.
pub async fn run(
    mut state_rx: watch::Receiver<PlayerState>,
    cmd_tx: mpsc::UnboundedSender<PlayerCommand>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let player = YtmMpris {
        state_rx: state_rx.clone(),
        cmd_tx,
    };

    let server = match Server::new(APP_ID, player).await {
        Ok(server) => {
            info!(
                bus_name = format!("org.mpris.MediaPlayer2.{APP_ID}"),
                "Registered MPRIS2 server"
            );
            server
        }
        Err(err) => {
            warn!(error = %err, "Failed to register MPRIS2 server");
            return;
        }
    };

    let mut last_status = to_playback_status(&state_rx.borrow());
    let mut last_meta = to_metadata(&state_rx.borrow());
    let mut last_has_track = {
        let s = state_rx.borrow();
        s.title.is_some() || s.artist.is_some()
    };
    let mut last_can_seek = state_rx.borrow().duration_ms.is_some_and(|d| d > 0);

    loop {
        tokio::select! {
            changed = state_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let state = state_rx.borrow().clone();
                let status = to_playback_status(&state);
                let meta = to_metadata(&state);
                let has_track = state.title.is_some() || state.artist.is_some();
                let can_seek = state.duration_ms.is_some_and(|d| d > 0);

                let mut props = Vec::new();
                if status != last_status {
                    last_status = status;
                    props.push(Property::PlaybackStatus(status));
                }
                if meta != last_meta {
                    last_meta = meta.clone();
                    props.push(Property::Metadata(meta));
                }
                if has_track != last_has_track {
                    last_has_track = has_track;
                    props.push(Property::CanPlay(true));
                    props.push(Property::CanPause(true));
                    props.push(Property::CanGoNext(true));
                    props.push(Property::CanGoPrevious(true));
                }
                if can_seek != last_can_seek {
                    last_can_seek = can_seek;
                    props.push(Property::CanSeek(can_seek));
                }

                if !props.is_empty() {
                    if let Err(err) = server.properties_changed(props).await {
                        debug!(error = %err, "Failed to emit MPRIS2 PropertiesChanged");
                    }
                }
            }
            shutdown = shutdown_rx.changed() => {
                if shutdown.is_err() || *shutdown_rx.borrow() {
                    debug!("Shutting down MPRIS2 server");
                    break;
                }
            }
        }
    }

    drop(server);
    info!("MPRIS2 server stopped");
}
