use std::sync::Arc;

use anyhow::Result;
use rmpc_mpd::{
    commands::{IdleEvent, State},
    mpd_client::{AlbumArtOrder, MpdClient},
};
use tokio::{
    select,
    sync::{
        RwLock,
        mpsc::{UnboundedReceiver, UnboundedSender},
    },
    task::JoinHandle,
    time::MissedTickBehavior,
};
use tracing::{error, info, trace, warn};

use crate::{
    AppEvent,
    async_client::AsyncClient,
    ctx::Ctx,
    ext::SenderExt,
    inhibit::IdleInhibitor,
    lua::{
        lualib::mpd::types::Song,
        plugin::{self, LuaPlugin, PluginStore, PluginsEvent},
    },
    mpd_ext::MpdExt,
    mpris::Change,
};

#[allow(clippy::too_many_arguments)]
pub async fn init(
    client: Arc<AsyncClient>,
    ctx: Arc<RwLock<Ctx>>,
    mut app_ev_rx: UnboundedReceiver<AppEvent>,
    mut shutdown_rx: tokio::sync::broadcast::Receiver<()>,
    app_ev_tx: UnboundedSender<AppEvent>,
    mpris_tx: Option<UnboundedSender<Change>>,
    mut inhibitor: IdleInhibitor,
    plugin_store: PluginStore<LuaPlugin>,
) -> Result<()> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<PluginsEvent>();

    let plugin_handle =
        tokio::spawn(async move { plugin::init_plugin_loop(rx, plugin_store).await });
    tx.send_safe(PluginsEvent::Start);

    let mut poll_task = None;
    let initially_playing = ctx.read().await.status.state == State::Play;
    set_playing(initially_playing, &client, &app_ev_tx, &mut inhibitor, &mut poll_task).await;

    let mut change_buffer = Vec::new();

    loop {
        trace!("Waiting for events...");
        let ev = select! {
            ev = app_ev_rx.recv() => {
                if let Some(ev) = ev { ev } else {
                    warn!("Idle task ended because app event channel was closed");
                    break;
                }
            },
            _ = shutdown_rx.recv() => {
                info!("Shutdown signal received, stopping event loop");
                tx.send_safe(PluginsEvent::Shutdown);
                break;
            }
        };
        trace!(?ev, "Received event");

        match ev {
            AppEvent::StatusUpdate(new_status) => {
                let song = match client.run(|c| c.get_current_song()).await {
                    Ok(song) => song,
                    Err(err) => {
                        error!(err = ?err, "Failed to get current song");
                        continue;
                    }
                };
                let mut album_art_changed = false;
                let mut album_art = None;

                let ro_mpd_state = ctx.read().await;
                let ro_status = &ro_mpd_state.status;
                let ro_song = &ro_mpd_state.current_song;
                if ro_song != &song {
                    // A database update can rewrite metadata or last_modified
                    // of the entry that is currently playing (auto_update,
                    // manual update/rescan). That is not a song change: only
                    // a different queue entry or file is. Plugins otherwise
                    // see phantom song changes mid-song (double
                    // notifications, broken scrobbles), while MPRIS still
                    // wants the refreshed metadata.
                    let identity_changed = ro_song.as_ref().map(|s| (s.id, s.file.as_str()))
                        != song.as_ref().map(|s| (s.id, s.file.as_str()));

                    if identity_changed {
                        album_art = if let Some(s) = &song {
                            let uri = s.file.clone();
                            album_art_changed = true;
                            client
                                .run(move |c| c.find_album_art(&uri, AlbumArtOrder::EmbeddedFirst))
                                .await
                                .unwrap_or_else(|err| {
                                    error!(err = ?err, "Failed to get album art");
                                    None
                                })
                        } else {
                            None
                        };

                        tx.send_safe(PluginsEvent::SongChange {
                            old: ro_song.as_ref().map(Song::from),
                            new: song.as_ref().map(Song::from),
                        });
                    }

                    change_buffer.push(Change::Metadata);
                }

                if ro_status.volume != new_status.volume {
                    change_buffer.push(Change::Volume);
                }
                if ro_status.repeat != new_status.repeat || ro_status.single != new_status.single {
                    change_buffer.push(Change::LoopStatus);
                }
                if ro_status.random != new_status.random {
                    change_buffer.push(Change::Shuffle);
                }

                if ro_status.state != new_status.state {
                    tx.send_safe(PluginsEvent::StateChange {
                        old: ro_status.clone().into(),
                        new: new_status.clone().into(),
                    });

                    change_buffer.push(Change::PlaybackState);
                    set_playing(
                        new_status.state == State::Play,
                        &client,
                        &app_ev_tx,
                        &mut inhibitor,
                        &mut poll_task,
                    )
                    .await;
                }

                drop(ro_mpd_state);
                let mut state = ctx.write().await;
                state.status = new_status;
                state.current_song = song;
                if album_art_changed {
                    state.album_art = album_art;
                }

                for change in change_buffer.drain(..) {
                    if let Some(tx) = &mpris_tx {
                        tx.send_safe(change);
                    }
                }
            }
            AppEvent::Idle(events) => {
                for ev in events {
                    tx.send_safe(PluginsEvent::Idle { event: ev });
                    match ev {
                        IdleEvent::Player => {
                            let new_status = match client.run(|c| c.get_status()).await {
                                Ok(status) => status,
                                Err(err) => {
                                    error!(err = ?err, "Failed to get status after player event");
                                    continue;
                                }
                            };
                            app_ev_tx.send_safe(AppEvent::StatusUpdate(new_status));
                        }
                        IdleEvent::Options => {
                            let new_status = match client.run(|c| c.get_status()).await {
                                Ok(status) => status,
                                Err(err) => {
                                    error!(err = ?err, "Failed to get status after options event");
                                    continue;
                                }
                            };

                            let (old_repeat, old_single, old_random) = {
                                let mut state = ctx.write().await;
                                let old =
                                    (state.status.repeat, state.status.single, state.status.random);
                                state.status.repeat = new_status.repeat;
                                state.status.single = new_status.single;
                                state.status.random = new_status.random;
                                state.status.consume = new_status.consume;
                                state.status.xfade = new_status.xfade;
                                old
                            };

                            if let Some(tx) = &mpris_tx {
                                if old_repeat != new_status.repeat
                                    || old_single != new_status.single
                                {
                                    tx.send_safe(Change::LoopStatus);
                                }
                                if old_random != new_status.random {
                                    tx.send_safe(Change::Shuffle);
                                }
                            }
                        }
                        IdleEvent::Mixer => {
                            let new_status = match client.run(|c| c.get_status()).await {
                                Ok(status) => status,
                                Err(err) => {
                                    error!(err = ?err, "Failed to get status after mixer event");
                                    continue;
                                }
                            };
                            let old_volume = ctx.read().await.status.volume;
                            ctx.write().await.status.volume = new_status.volume;

                            if old_volume != new_status.volume
                                && let Some(tx) = &mpris_tx
                            {
                                tx.send_safe(Change::Volume);
                            }
                        }
                        IdleEvent::Playlist => {
                            refresh_queue(&client, &ctx, mpris_tx.as_ref()).await;
                        }
                        IdleEvent::Message => {
                            let messages = match client.run(|c| c.read_messages()).await {
                                Ok(messages) => messages.0,
                                Err(err) => {
                                    error!(err = ?err, "Failed to read messages");
                                    continue;
                                }
                            };
                            tx.send_safe(PluginsEvent::Messages { messages });
                        }
                        ev => {
                            trace!(?ev, "Event currently not supported");
                            client.skip_to_idle();
                        }
                    }
                }
            }
            AppEvent::Reconnected => {
                tx.send_safe(PluginsEvent::Reconnect);
                match client.run(|c| c.get_status()).await {
                    Ok(status) => app_ev_tx.send_safe(AppEvent::StatusUpdate(status)),
                    Err(err) => error!(err = ?err, "Failed to get status after reconnect"),
                }
                refresh_queue(&client, &ctx, mpris_tx.as_ref()).await;
            }
        }
    }

    set_playing(false, &client, &app_ev_tx, &mut inhibitor, &mut poll_task).await;

    trace!("Waiting for plugin loop to finish...");

    plugin_handle.await??;

    Ok(())
}

async fn refresh_queue(
    client: &Arc<AsyncClient>,
    ctx: &Arc<RwLock<Ctx>>,
    mpris_tx: Option<&UnboundedSender<Change>>,
) {
    match client.run(|c| c.playlist_info()).await {
        Ok(queue) => {
            ctx.write().await.queue = queue.unwrap_or_default();
            if let Some(tx) = mpris_tx {
                tx.send_safe(Change::Queue);
            }
        }
        Err(err) => error!(err = ?err, "Failed to get queue"),
    }
}

async fn set_playing(
    playing: bool,
    client: &Arc<AsyncClient>,
    tx: &UnboundedSender<AppEvent>,
    inhibitor: &mut IdleInhibitor,
    poll_task: &mut Option<JoinHandle<()>>,
) {
    if let Some(task) = poll_task.take() {
        task.abort();
    }
    if playing {
        *poll_task = Some(start_update_loop(client.clone(), tx.clone()));
    }
    inhibitor.set(playing).await;
}

pub fn start_update_loop(
    client: Arc<AsyncClient>,
    tx: UnboundedSender<AppEvent>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            trace!("Tick: checking status...");

            match client.run(|c| c.get_status()).await {
                Ok(s) => tx.send_safe(AppEvent::StatusUpdate(s.clone())),
                Err(err) => error!(err = ?err, "Failed to get status in tick"),
            }
        }
    })
}
