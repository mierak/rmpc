use std::sync::Arc;

use anyhow::Result;
use mlua::{IntoLuaMulti, Lua, Table, Value};
use rmpc_mpd::mpd_client::{MpdClient, SaveMode};

use crate::async_client::AsyncClient;

pub fn init(lua: &Lua, mpd: &Table, client: &Arc<AsyncClient>) -> Result<()> {
    let c = Arc::clone(client);
    let list_playlists = lua.create_async_function(move |lua, ()| {
        let client = Arc::clone(&c);
        async move {
            match client.run(move |c| c.list_playlists()).await {
                Ok(playlists) => {
                    let result = lua.create_table()?;
                    for playlist in playlists {
                        let entry = lua.create_table()?;
                        entry.raw_set("name", playlist.name)?;
                        entry.raw_set("last_modified", playlist.last_modified)?;
                        result.raw_push(entry)?;
                    }
                    result.into_lua_multi(&lua)
                }
                Err(err) => {
                    tracing::error!(err = ?err, "Failed to list playlists");
                    (Value::Nil, Some(err.to_string())).into_lua_multi(&lua)
                }
            }
        }
    })?;

    let c = Arc::clone(client);
    let list_playlist = lua.create_async_function(move |lua, name: String| {
        let client = Arc::clone(&c);
        async move {
            match client.run(move |c| c.list_playlist(&name)).await {
                Ok(files) => files.0.into_lua_multi(&lua),
                Err(err) => {
                    tracing::error!(err = ?err, "Failed to list playlist");
                    (Value::Nil, Some(err.to_string())).into_lua_multi(&lua)
                }
            }
        }
    })?;

    let c = Arc::clone(client);
    let save_queue_as_playlist =
        lua.create_async_function(move |lua, (name, mode): (String, Option<String>)| {
            let client = Arc::clone(&c);
            async move {
                let mode = match mode.as_deref() {
                    None | Some("create") => None,
                    Some("append") => Some(SaveMode::Append),
                    Some("replace") => Some(SaveMode::Replace),
                    Some(other) => {
                        return (false, format!("Invalid save mode: {other}")).into_lua_multi(&lua);
                    }
                };
                match client.run(move |c| c.save_queue_as_playlist(&name, mode)).await {
                    Ok(()) => true.into_lua_multi(&lua),
                    Err(err) => {
                        tracing::error!(err = ?err, "Failed to save queue as playlist");
                        (false, err.to_string()).into_lua_multi(&lua)
                    }
                }
            }
        })?;

    let c = Arc::clone(client);
    let delete_playlist = lua.create_async_function(move |lua, name: String| {
        let client = Arc::clone(&c);
        async move {
            match client.run(move |c| c.delete_playlist(&name)).await {
                Ok(()) => true.into_lua_multi(&lua),
                Err(err) => {
                    tracing::error!(err = ?err, "Failed to delete playlist");
                    (false, err.to_string()).into_lua_multi(&lua)
                }
            }
        }
    })?;

    let c = Arc::clone(client);
    let rename_playlist =
        lua.create_async_function(move |lua, (name, new_name): (String, String)| {
            let client = Arc::clone(&c);
            async move {
                match client.run(move |c| c.rename_playlist(&name, &new_name)).await {
                    Ok(()) => true.into_lua_multi(&lua),
                    Err(err) => {
                        tracing::error!(err = ?err, "Failed to rename playlist");
                        (false, err.to_string()).into_lua_multi(&lua)
                    }
                }
            }
        })?;

    mpd.raw_set("list_playlists", list_playlists)?;
    mpd.raw_set("list_playlist", list_playlist)?;
    mpd.raw_set("save_queue_as_playlist", save_queue_as_playlist)?;
    mpd.raw_set("delete_playlist", delete_playlist)?;
    mpd.raw_set("rename_playlist", rename_playlist)?;

    Ok(())
}
