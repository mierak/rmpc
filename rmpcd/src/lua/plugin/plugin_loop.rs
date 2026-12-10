use std::time::Duration;

use anyhow::Result;
use rmpc_mpd::commands::IdleEvent;
use tokio::{sync::mpsc::UnboundedReceiver, time::Instant};

use crate::{
    ext::SenderExt,
    lua::{
        lualib::mpd::types::{Song, Status},
        plugin::{LuaPlugin, PluginStore, lua_plugin::PluginEvent, triggers::Triggers},
    },
};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(derive_more::Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum PluginsEvent {
    SongChange {
        #[debug(skip)]
        old: Option<Song>,
        #[debug(skip)]
        new: Option<Song>,
    },
    StateChange {
        #[debug(skip)]
        old: Status,
        #[debug(skip)]
        new: Status,
    },
    Messages {
        #[debug(skip)]
        messages: Vec<(String, Vec<String>)>,
    },
    Idle {
        event: IdleEvent,
    },
    Reconnect,
    Start,
    Shutdown,
}

pub async fn init(
    mut rx: UnboundedReceiver<PluginsEvent>,
    store: PluginStore<LuaPlugin>,
) -> Result<()> {
    loop {
        tracing::trace!("Waiting for plugin events...");
        let Some(ev) = rx.recv().await else {
            tracing::warn!("Plugin task ended");
            break;
        };
        tracing::trace!("Received plugin event: {:?}", ev);

        match &ev {
            PluginsEvent::SongChange { old, new } => {
                for plugin in store.iter_with(Triggers::SongChange) {
                    plugin
                        .tx
                        .send_safe(PluginEvent::SongChange { old: old.clone(), new: new.clone() });
                }
            }
            PluginsEvent::StateChange { old, new } => {
                for plugin in store.iter_with(Triggers::StateChange) {
                    plugin
                        .tx
                        .send_safe(PluginEvent::StateChange { old: old.clone(), new: new.clone() });
                }
            }
            PluginsEvent::Messages { messages } => {
                for plugin in store.iter_with(Triggers::Message) {
                    let iter = messages
                        .iter()
                        .filter(|(channel, _)| plugin.subscribed_channels.contains(channel));

                    for (channel, messages) in iter {
                        for message in messages {
                            plugin.tx.send_safe(PluginEvent::Message {
                                channel: channel.clone(),
                                message: message.clone(),
                            });
                        }
                    }
                }
            }
            PluginsEvent::Idle { event } => {
                for plugin in store.iter_with(Triggers::Idle) {
                    plugin.tx.send_safe(PluginEvent::Idle { event: *event });
                }
            }
            PluginsEvent::Reconnect => {
                for plugin in store.iter_with(Triggers::Reconnect) {
                    plugin.tx.send_safe(PluginEvent::Reconnect);
                }
            }
            PluginsEvent::Start => {
                for plugin in store.iter_with(Triggers::Start) {
                    plugin.tx.send_safe(PluginEvent::Start);
                }
            }
            PluginsEvent::Shutdown => {
                for plugin in store.all() {
                    plugin.tx.send_safe(PluginEvent::Shutdown);
                }

                // Remove all plugins from the registry and join them
                let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
                for mut plugin in store.into_iter() {
                    tracing::trace!(name = ?plugin.name, "Shutting down plugin");
                    match tokio::time::timeout_at(deadline, &mut plugin.handle).await {
                        Ok(Ok(())) => {
                            tracing::trace!(name = ?plugin.name, "Plugin task shutdown successfully");
                        }
                        Ok(Err(err)) => {
                            tracing::error!(err = ?err, name = ?plugin.name, "Failed to join plugin task");
                        }
                        Err(_) => {
                            tracing::warn!(name = ?plugin.name, "Plugin did not shut down in time, aborting it");
                            plugin.handle.abort();
                        }
                    }
                }

                tracing::trace!("All plugins shut down, exiting plugin loop");
                break;
            }
        }
    }

    Ok(())
}
