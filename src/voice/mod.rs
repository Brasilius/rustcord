pub mod audio;
pub mod devices;
pub mod opus;
pub mod protocol;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::{mpsc, watch};

use crate::model::{AppEvent, VoiceServerInfo};
use crate::voice::protocol::{
    ActiveAudioDevices, AudioLevels, VoiceSessionConfig, run_voice_session,
};

/// Coordinates Discord Voice Gateway handshake (combining `VOICE_STATE_UPDATE`
/// session_id + `VOICE_SERVER_UPDATE` endpoint/token) and active audio controls.
pub struct VoiceCoordinator {
    pending_guild_id: Option<String>,
    pending_channel_id: Option<String>,
    pending_channel_name: Option<String>,
    pending_user_id: Option<String>,
    pending_session_id: Option<String>,
    pending_server: Option<VoiceServerInfo>,
    active_task: Option<tokio::task::JoinHandle<()>>,
    muted: Arc<AtomicBool>,
    deafened: Arc<AtomicBool>,
    device_tx: watch::Sender<ActiveAudioDevices>,
    levels_tx: watch::Sender<AudioLevels>,
}

impl VoiceCoordinator {
    pub fn new(
        initial_input_id: String,
        initial_output_id: String,
        initial_input_volume_pct: u16,
        initial_output_volume_pct: u16,
    ) -> Self {
        let (device_tx, _) = watch::channel(ActiveAudioDevices {
            input_id: initial_input_id,
            output_id: initial_output_id,
        });
        let (levels_tx, _) = watch::channel(AudioLevels {
            input_volume_pct: initial_input_volume_pct.min(200),
            output_volume_pct: initial_output_volume_pct.min(200),
        });
        Self {
            pending_guild_id: None,
            pending_channel_id: None,
            pending_channel_name: None,
            pending_user_id: None,
            pending_session_id: None,
            pending_server: None,
            active_task: None,
            muted: Arc::new(AtomicBool::new(false)),
            deafened: Arc::new(AtomicBool::new(false)),
            device_tx,
            levels_tx,
        }
    }

    pub fn begin_join(
        &mut self,
        user_id: String,
        guild_id: String,
        channel_id: String,
        channel_name: String,
    ) {
        self.disconnect();
        self.pending_user_id = Some(user_id);
        self.pending_guild_id = Some(guild_id);
        self.pending_channel_id = Some(channel_id);
        self.pending_channel_name = Some(channel_name);
    }

    pub fn on_own_session_id(
        &mut self,
        session_id: String,
        event_tx: &mpsc::UnboundedSender<AppEvent>,
    ) {
        self.pending_session_id = Some(session_id);
        self.maybe_start_session(event_tx);
    }

    pub fn on_voice_server_update(
        &mut self,
        info: VoiceServerInfo,
        event_tx: &mpsc::UnboundedSender<AppEvent>,
    ) {
        if self.pending_guild_id.as_deref() == Some(info.guild_id.as_str()) {
            self.pending_server = Some(info);
            self.maybe_start_session(event_tx);
        }
    }

    fn maybe_start_session(&mut self, event_tx: &mpsc::UnboundedSender<AppEvent>) {
        let (Some(user_id), Some(guild_id), Some(channel_id), Some(channel_name), Some(session_id), Some(server)) = (
            self.pending_user_id.clone(),
            self.pending_guild_id.clone(),
            self.pending_channel_id.clone(),
            self.pending_channel_name.clone(),
            self.pending_session_id.clone(),
            self.pending_server.take(),
        ) else {
            return;
        };

        if let Some(h) = self.active_task.take() {
            h.abort();
        }

        let cfg = VoiceSessionConfig {
            guild_id,
            channel_id,
            channel_name,
            user_id,
            session_id,
            token: server.token,
            endpoint: server.endpoint,
        };
        let muted = Arc::clone(&self.muted);
        let deafened = Arc::clone(&self.deafened);
        let device_rx = self.device_tx.subscribe();
        let levels_rx = self.levels_tx.subscribe();
        let tx = event_tx.clone();

        self.active_task = Some(tokio::spawn(async move {
            run_voice_session(cfg, muted, deafened, device_rx, levels_rx, tx).await;
        }));
    }

    pub fn disconnect(&mut self) {
        if let Some(h) = self.active_task.take() {
            h.abort();
        }
        self.pending_guild_id = None;
        self.pending_channel_id = None;
        self.pending_channel_name = None;
        self.pending_server = None;
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn set_deafened(&self, deafened: bool) {
        self.deafened.store(deafened, Ordering::Relaxed);
    }

    pub fn set_devices(&self, input_id: String, output_id: String) {
        let _ = self.device_tx.send(ActiveAudioDevices {
            input_id,
            output_id,
        });
    }

    pub fn set_levels(&self, input_volume_pct: u16, output_volume_pct: u16) {
        let _ = self.levels_tx.send(AudioLevels {
            input_volume_pct: input_volume_pct.min(200),
            output_volume_pct: output_volume_pct.min(200),
        });
    }
}
