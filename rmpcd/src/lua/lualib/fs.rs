use mlua::{IntoLuaMulti, Lua, Table, Value};
use tracing::error;

pub fn create(lua: &Lua) -> mlua::Result<Table> {
    let tbl = lua.create_table()?;

    let exists =
        lua.create_async_function(async |lua, path: String| {
            match tokio::fs::try_exists(&path).await {
                Ok(exists) => exists.into_lua_multi(&lua),
                Err(err) => {
                    error!(err = ?err, path, "Failed to check if file exists");
                    (false, err.to_string()).into_lua_multi(&lua)
                }
            }
        })?;

    let create_dir_all = lua.create_async_function(async |lua, path: String| {
        match tokio::fs::create_dir_all(&path).await {
            Ok(()) => true.into_lua_multi(&lua),
            Err(err) => {
                error!(err = ?err, path, "Failed to create directory");
                (false, err.to_string()).into_lua_multi(&lua)
            }
        }
    })?;

    let create_dir = lua.create_async_function(async |lua, path: String| {
        match tokio::fs::create_dir(&path).await {
            Ok(()) => true.into_lua_multi(&lua),
            Err(err) => {
                error!(err = ?err, path, "Failed to create directory");
                (false, err.to_string()).into_lua_multi(&lua)
            }
        }
    })?;

    let write =
        lua.create_async_function(async |lua, (path, contents): (String, mlua::String)| {
            let contents = contents.as_bytes().to_vec();
            match tokio::fs::write(&path, contents).await {
                Ok(()) => true.into_lua_multi(&lua),
                Err(err) => {
                    error!(err = ?err, path, "Failed to write file");
                    (false, err.to_string()).into_lua_multi(&lua)
                }
            }
        })?;

    let write_str =
        lua.create_async_function(async |lua, (path, contents): (String, String)| {
            match tokio::fs::write(&path, contents).await {
                Ok(()) => true.into_lua_multi(&lua),
                Err(err) => {
                    error!(err = ?err, path, "Failed to write file");
                    (false, err.to_string()).into_lua_multi(&lua)
                }
            }
        })?;

    let delete =
        lua.create_async_function(async |lua, path: String| {
            match tokio::fs::remove_file(&path).await {
                Ok(()) => true.into_lua_multi(&lua),
                Err(err) => {
                    error!(err = ?err, path, "Failed to delete file");
                    (false, err.to_string()).into_lua_multi(&lua)
                }
            }
        })?;

    let remove_dir = lua.create_async_function(async |lua, path: String| {
        match tokio::fs::remove_dir(&path).await {
            Ok(()) => true.into_lua_multi(&lua),
            Err(err) => {
                error!(err = ?err, path, "Failed to delete directory");
                (false, err.to_string()).into_lua_multi(&lua)
            }
        }
    })?;

    let remove_dir_all = lua.create_async_function(async |lua, path: String| {
        match tokio::fs::remove_dir_all(&path).await {
            Ok(()) => true.into_lua_multi(&lua),
            Err(err) => {
                error!(err = ?err, path, "Failed to delete directory");
                (false, err.to_string()).into_lua_multi(&lua)
            }
        }
    })?;

    let read =
        lua.create_async_function(async |lua, path: String| match tokio::fs::read(&path).await {
            Ok(contents) => lua.create_string(contents)?.into_lua_multi(&lua),
            Err(err) => {
                error!(err = ?err, path, "Failed to read file");
                (Value::Nil, err.to_string()).into_lua_multi(&lua)
            }
        })?;

    let read_str = lua.create_async_function(async |lua, path: String| {
        match tokio::fs::read_to_string(&path).await {
            Ok(contents) => contents.into_lua_multi(&lua),
            Err(err) => {
                error!(err = ?err, path, "Failed to read file");
                (Value::Nil, err.to_string()).into_lua_multi(&lua)
            }
        }
    })?;

    let list_dir =
        lua.create_async_function(async |lua, path: String| match entry_names(&path).await {
            Ok(names) => names.into_lua_multi(&lua),
            Err(err) => {
                error!(err = ?err, path, "Failed to list directory");
                (Value::Nil, err.to_string()).into_lua_multi(&lua)
            }
        })?;

    tbl.raw_set("exists", exists)?;
    tbl.raw_set("create_dir_all", create_dir_all)?;
    tbl.raw_set("create_dir", create_dir)?;
    tbl.raw_set("write", write)?;
    tbl.raw_set("write_str", write_str)?;
    tbl.raw_set("read", read)?;
    tbl.raw_set("read_str", read_str)?;
    tbl.raw_set("delete", delete)?;
    tbl.raw_set("remove_dir", remove_dir)?;
    tbl.raw_set("remove_dir_all", remove_dir_all)?;
    tbl.raw_set("list_dir", list_dir)?;

    Ok(tbl)
}

async fn entry_names(path: &str) -> std::io::Result<Vec<String>> {
    let mut entries = tokio::fs::read_dir(path).await?;
    let mut names = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    Ok(names)
}
