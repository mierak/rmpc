use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context;
use crossbeam::channel::Sender;
use itertools::Itertools;
use rmpc_mpd::{
    commands::{IdleEvent, Song, State, Status, outputs::Outputs, stickers::Stickers},
    errors::{ErrorCode, MpdError, MpdFailureResponse},
    filter::{Filter, FilterKind, Tag},
    mpd_client::{AlbumArtOrder, MpdClient, MpdCommand},
    proto_client::ProtoClient,
    queue_position::QueuePosition,
    single_or_range::SingleOrRange,
};

use crate::{
    config::keys::actions::{AddOpts, AutoplayKind, Position},
    ctx::Ctx,
    shared::{
        events::AppEvent,
        ext::error::ErrorExt as _,
        macros::{status_error, status_info, status_warn},
    },
};

const ENQUEUE_CHUNK_SIZE: usize = 1000;

pub trait MpdClientExt {
    fn resolve_and_enqueue(
        ctx: &Ctx,
        items: Vec<Enqueue>,
        position: Position,
        autoplay: AutoplayKind,
        current_song_idx: Option<usize>,
        hovered_song_idx: Option<usize>,
    ) {
        let opts = AddOpts { autoplay, position, all: false, preserve_order: true };
        let replace = matches!(position, Position::Replace);
        let (autoplay_idx, position) = match opts.autoplay_idx_and_queue_position(
            &ctx.queue,
            current_song_idx,
            hovered_song_idx,
        ) {
            Ok(v) => v,
            Err(err) => {
                status_warn!("{}", err);
                return;
            }
        };

        ctx.command(move |tx, client| {
            client.enqueue_multiple(tx, items, autoplay_idx, position, replace)?;
            Ok(())
        });
    }
    fn play_position_safe(&mut self, queue_len: usize) -> Result<(), MpdError>;
    /// Items which do not exist in MPD are skipped and listed in a modal, in
    /// their original order.
    fn enqueue_multiple(
        &mut self,
        tx: &Sender<AppEvent>,
        items: Vec<Enqueue>,
        autoplay_idx: Option<usize>,
        position: Option<QueuePosition>,
        replace: bool,
    ) -> Result<(), MpdError>;
    fn delete_multiple(&mut self, items: Vec<MpdDelete>) -> Result<(), MpdError>;
    fn add_to_playlist_multiple(
        &mut self,
        playlist_name: &str,
        song_paths: Vec<String>,
    ) -> Result<(), MpdError>;
    fn list_partitioned_outputs(
        &mut self,
        current_partition: &str,
    ) -> Result<Vec<PartitionedOutput>, MpdError>;
    fn current_partition_outputs(&mut self) -> Result<Vec<PartitionedOutput>, MpdError>;
    fn create_playlist(&mut self, name: &str, items: Vec<String>) -> Result<(), MpdError>;
    fn next_keep_state(&mut self, keep: bool, state: State) -> Result<(), MpdError>;
    fn prev_keep_state(&mut self, keep: bool, state: State) -> Result<(), MpdError>;
    fn fetch_song_stickers(
        &mut self,
        song_uris: Vec<String>,
    ) -> Result<HashMap<String, HashMap<String, String>>, MpdError>;
    fn set_sticker_multiple(
        &mut self,
        key: &str,
        value: String,
        items: Vec<Enqueue>,
    ) -> Result<(), MpdError>;
    fn delete_sticker_multiple(&mut self, key: &str, items: Vec<Enqueue>) -> Result<(), MpdError>;
    fn add_downloaded_file_to_queue(
        &mut self,
        paths: PathBuf,
        cache_dir: Option<&Path>,
        position: Option<QueuePosition>,
    ) -> Result<(), MpdError>;
    fn find_album_art(
        &mut self,
        path: &str,
        order: AlbumArtOrder,
    ) -> Result<Option<Vec<u8>>, MpdError>;
    fn get_status_and_current_song(&mut self) -> Result<(Status, Option<Song>), MpdError>;
}

#[derive(Debug, Clone)]
pub enum MpdDelete {
    SongInPlaylist { playlist: Arc<str>, range: SingleOrRange },
    Playlist { name: String },
}

#[derive(Debug, Clone)]
pub enum Enqueue {
    File { path: String },
    Directory { path: String },
    Playlist { name: String },
    Find { filter: Vec<(Tag, FilterKind, String)> },
}

impl std::fmt::Display for Enqueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Enqueue::File { path } | Enqueue::Directory { path } => f.write_str(path),
            Enqueue::Playlist { name } => f.write_str(name),
            Enqueue::Find { filter } => {
                write!(f, "{}", filter.iter().map(|(_, _, value)| value).format(", "))
            }
        }
    }
}

fn show_missing_items_modal(tx: &Sender<AppEvent>, missing: &[Enqueue]) {
    if missing.is_empty() {
        return;
    }

    let max = 5;
    let mut message =
        vec!["These items were not found and were not added to the queue:".into(), "\n".into()];
    message.extend(missing.iter().take(max).map(|item| format!("  - {item}")));

    match missing.len().saturating_sub(max) {
        0 => {}
        1 => message.push("  ... and 1 other".into()),
        count => message.push(format!("  ... and {count} others")),
    }

    if let Err(err) =
        tx.send(AppEvent::InfoModal { message, title: None, size: None, replacement_id: None })
    {
        log::error!(error:? = err; "Failed to send info modal request");
    }
}

impl<T: MpdClient + MpdCommand + ProtoClient> MpdClientExt for T {
    fn play_position_safe(&mut self, queue_len: usize) -> Result<(), MpdError> {
        match self.play_pos(queue_len) {
            Ok(()) => {}
            Err(MpdError::Mpd(MpdFailureResponse { code: ErrorCode::Argument, .. })) => {
                // This can happen when multiple clients modify the queue at
                // the same time. But a more robust
                // solution would require refetching the whole
                // queue and searching for the added song. This should be
                // good enough.
                log::warn!("Failed to autoplay song");
            }
            Err(err) => return Err(err),
        }
        Ok(())
    }

    fn enqueue_multiple(
        &mut self,
        tx: &Sender<AppEvent>,
        mut items: Vec<Enqueue>,
        autoplay_idx: Option<usize>,
        position: Option<QueuePosition>,
        replace: bool,
    ) -> Result<(), MpdError> {
        if items.is_empty() {
            return Ok(());
        }
        let should_reverse = match position {
            Some(QueuePosition::RelativeAdd(_)) => true,
            Some(QueuePosition::RelativeSub(_)) => false,
            Some(QueuePosition::Absolute(_)) => true,
            None => false,
        };

        if should_reverse {
            items.reverse();
        }

        if replace {
            self.clear()?;
        }

        let items_len = items.len();
        let mut i = 0;
        let mut missing = Vec::new();
        while i < items_len {
            let chunk_end = (i + ENQUEUE_CHUNK_SIZE).min(items_len);
            self.send_start_cmd_list()?;
            for item in &items[i..chunk_end] {
                match item {
                    Enqueue::File { path } | Enqueue::Directory { path } => {
                        self.send_add(path, position)
                    }
                    Enqueue::Playlist { name } => self.send_load_playlist(name, position),
                    Enqueue::Find { filter } => self.send_find_add(
                        &filter
                            .iter()
                            .map(|(tag, kind, value)| {
                                Filter::new_with_kind(tag.clone(), value, kind.clone())
                            })
                            .collect_vec(),
                        position,
                    ),
                }?;
            }
            self.send_execute_cmd_list()?;
            match self.read_ok() {
                Ok(()) => i = chunk_end,
                Err(MpdError::Mpd(err)) if err.is_no_exist() => {
                    log::warn!(error:? = err; "Skipping item that could not be added to the queue");
                    i += err.command_list_index;
                    missing.push(items[i].clone());
                    i += 1;
                }
                err => err?,
            }
        }
        if missing.is_empty() {
            if items_len == 1 {
                status_info!("Added 1 item to the queue");
            } else {
                status_info!("Added {items_len} items to the queue");
            }
        } else {
            if items_len == 1 {
                status_info!("No items added to the queue, an error occurred");
            } else {
                status_info!(
                    "Added {} items to the queue, {} errors occurred",
                    items_len.saturating_sub(missing.len()),
                    missing.len()
                );
            }
        }

        if let Some(autoplay_idx) = autoplay_idx {
            self.play_position_safe(autoplay_idx)?;
        }

        if should_reverse {
            missing.reverse();
        }
        show_missing_items_modal(tx, &missing);

        Ok(())
    }

    fn delete_multiple(&mut self, items: Vec<MpdDelete>) -> Result<(), MpdError> {
        let items_len = items.len();
        if items_len == 0 {
            return Ok(());
        }

        self.send_start_cmd_list()?;
        for item in items.into_iter().rev() {
            match item {
                MpdDelete::SongInPlaylist { playlist, range } => {
                    self.send_delete_from_playlist(&playlist, &range)?;
                }
                MpdDelete::Playlist { name } => {
                    self.send_delete_playlist(&name)?;
                }
            }
        }
        self.send_execute_cmd_list()?;
        self.read_ok()?;

        if items_len == 1 {
            status_info!("Deleted 1 item");
        } else {
            status_info!("Deleted {} items", items_len);
        }

        Ok(())
    }

    fn add_to_playlist_multiple(
        &mut self,
        playlist_name: &str,
        song_paths: Vec<String>,
    ) -> Result<(), MpdError> {
        let items_len = song_paths.len();
        if items_len == 0 {
            return Ok(());
        }

        self.send_start_cmd_list()?;
        for mut path in song_paths {
            if path.starts_with('/') {
                path.insert_str(0, "file://");
                self.add_to_playlist(playlist_name, &path, None)?;
            } else {
                self.send_add_to_playlist(playlist_name, &path, None)?;
            }
        }
        self.send_execute_cmd_list()?;
        self.read_ok()?;

        if items_len == 1 {
            status_info!("Added 1 song to playlist {}", playlist_name);
        } else {
            status_info!("Added {} songs to playlist {}", items_len, playlist_name);
        }

        Ok(())
    }

    fn list_partitioned_outputs(
        &mut self,
        current_partition: &str,
    ) -> Result<Vec<PartitionedOutput>, MpdError> {
        if current_partition == "default" {
            self.current_partition_outputs()
        } else {
            // MPD lists all outputs only on the default partition so we have to
            // switch to it, list the outputs and then switch back. We also have
            // to list outputs on the current partition to find out
            // which output is actually enabled on the current
            // partition.
            self.send_start_cmd_list_ok()?;
            self.send_switch_to_partition("default")?;
            self.send_outputs()?;
            self.send_switch_to_partition(current_partition)?;
            self.send_outputs()?;
            self.send_execute_cmd_list()?;

            self.read_ok()?; // switch to default
            let all_outputs = self.read_response::<Outputs>()?.0;
            self.read_ok()?; // switch to current
            let mut current_outputs = self.read_response::<Outputs>()?.0;
            self.read_ok()?; // OK for the whole command list

            let mut result = Vec::with_capacity(all_outputs.len());
            for output in all_outputs {
                if let Some(current) = current_outputs
                    .iter_mut()
                    .find(|o| o.name == output.name && o.plugin != "dummy")
                {
                    result.push(PartitionedOutput {
                        id: current.id,
                        name: std::mem::take(&mut current.name),
                        enabled: current.enabled,
                        plugin: std::mem::take(&mut current.plugin),
                        kind: PartitionedOutputKind::CurrentPartition,
                    });
                } else {
                    result.push(PartitionedOutput {
                        id: output.id,
                        name: output.name,
                        enabled: false,
                        plugin: output.plugin,
                        kind: PartitionedOutputKind::OtherPartition,
                    });
                }
            }

            Ok(result)
        }
    }

    // A plain outputs command reflects the partition the connection is on
    // and never switches partitions. Outputs moved to another partition
    // show up as the dummy plugin.
    fn current_partition_outputs(&mut self) -> Result<Vec<PartitionedOutput>, MpdError> {
        Ok(self
            .outputs()?
            .0
            .into_iter()
            .map(|output| PartitionedOutput {
                id: output.id,
                name: output.name,
                enabled: if output.plugin == "dummy" { false } else { output.enabled },
                kind: if output.plugin == "dummy" {
                    PartitionedOutputKind::OtherPartition
                } else {
                    PartitionedOutputKind::CurrentPartition
                },
                plugin: output.plugin,
            })
            .collect())
    }

    fn create_playlist(&mut self, name: &str, items: Vec<String>) -> Result<(), MpdError> {
        if items.is_empty() {
            return Ok(());
        }
        self.send_start_cmd_list()?;
        // MPD does not allow creating empty playlists. We work
        // around it here by saving the current queue and then
        // clearing the newly created playlist.
        self.send_save_queue_as_playlist(name, None)?;
        self.send_clear_playlist(name)?;
        for item in &items {
            self.send_add_to_playlist(name, item, None)?;
        }
        self.send_execute_cmd_list()?;
        self.read_ok()?;

        status_info!("Created playlist {name} with {} items", items.len());

        Ok(())
    }

    fn next_keep_state(&mut self, keep: bool, state: State) -> Result<(), MpdError> {
        if !keep {
            return self.next();
        }

        match state {
            State::Play => self.next(),
            State::Stop => Ok(()),
            State::Pause => {
                self.send_start_cmd_list()?;
                self.send_next()?;
                self.send_pause()?;
                self.send_execute_cmd_list()?;
                self.read_ok()
            }
        }
    }

    fn prev_keep_state(&mut self, keep: bool, state: State) -> Result<(), MpdError> {
        if !keep {
            return self.prev();
        }

        match state {
            State::Play => self.prev(),
            State::Stop => Ok(()),
            State::Pause => {
                self.send_start_cmd_list()?;
                self.send_prev()?;
                self.send_pause()?;
                self.send_execute_cmd_list()?;
                self.read_ok()
            }
        }
    }

    fn fetch_song_stickers(
        &mut self,
        mut song_uris: Vec<String>,
    ) -> Result<HashMap<String, HashMap<String, String>>, MpdError> {
        if song_uris.is_empty() {
            return Ok(HashMap::new());
        }

        let mut list_ended_with_err = false;
        let mut i = 0;
        let mut result = HashMap::new();

        while i < song_uris.len() {
            self.send_start_cmd_list_ok()?;
            for uri in &song_uris[i..] {
                self.send_list_stickers(uri)?;
            }
            self.send_execute_cmd_list()?;

            for uri in &mut song_uris[i..] {
                let res: Result<Stickers, _> = self.read_response();
                match res {
                    Ok(stickers) => {
                        list_ended_with_err = false;
                        result.insert(std::mem::take(uri), stickers.0);
                        i += 1;
                    }
                    Err(error) => {
                        log::warn!(error:?, file = uri.as_str(); "Tried to find stickers but unexpected error occurred");
                        result.insert(std::mem::take(uri), HashMap::new());
                        list_ended_with_err = true;
                        i += 1;
                        break;
                    }
                }
            }
        }

        // In case the last sticker was fetched successfully we have to read an
        // OK as an ack for the whole command list
        if !list_ended_with_err {
            self.read_ok()?;
        }

        log::debug!(count = result.len(); "Fetched stickers for songs");
        Ok(result)
    }

    fn set_sticker_multiple(
        &mut self,
        key: &str,
        value: String,
        items: Vec<Enqueue>,
    ) -> Result<(), MpdError> {
        let mut uris = Vec::new();
        for item in items {
            match item {
                Enqueue::File { path } | Enqueue::Directory { path } => uris.push(path),
                Enqueue::Playlist { name } => {
                    let playlist = self.list_playlist(&name)?.0;
                    uris.extend(playlist);
                }
                Enqueue::Find { filter } => {
                    let songs = self.find(
                        &filter
                            .into_iter()
                            .map(|(tag, kind, value)| Filter::new_with_kind(tag, value, kind))
                            .collect_vec(),
                    )?;
                    uris.extend(songs.into_iter().map(|song| song.file));
                }
            }
        }

        self.send_start_cmd_list()?;
        for uri in uris {
            self.send_set_sticker(&uri, key, &value.clone())?;
        }
        self.send_execute_cmd_list()?;
        self.read_ok()?;

        Ok(())
    }

    fn delete_sticker_multiple(&mut self, key: &str, items: Vec<Enqueue>) -> Result<(), MpdError> {
        let mut uris = Vec::new();
        for item in items {
            match item {
                Enqueue::File { path } | Enqueue::Directory { path } => uris.push(path),
                Enqueue::Playlist { name } => {
                    let playlist = self.list_playlist(&name)?.0;
                    uris.extend(playlist);
                }
                Enqueue::Find { filter } => {
                    let songs = self.find(
                        &filter
                            .into_iter()
                            .map(|(tag, kind, value)| Filter::new_with_kind(tag, value, kind))
                            .collect_vec(),
                    )?;
                    uris.extend(songs.into_iter().map(|song| song.file));
                }
            }
        }

        for uri in uris {
            match self.delete_sticker(&uri, key) {
                Ok(()) => {}
                Err(MpdError::Mpd(MpdFailureResponse { code: ErrorCode::NoExist, .. })) => {}
                err @ Err(_) => err?,
            }
        }

        Ok(())
    }

    fn add_downloaded_file_to_queue(
        &mut self,
        path: PathBuf,
        cache_dir: Option<&Path>,
        position: Option<QueuePosition>,
    ) -> Result<(), MpdError> {
        let result = self.add(
            path.as_os_str().to_str().ok_or_else(|| {
                MpdError::Generic(format!("Path '{}' is not valid UTF-8", path.display()))
            })?,
            position,
        );
        match result {
            Ok(()) => {}
            Err(MpdError::Mpd(err)) if err.is_no_exist() => {
                let Some(cache_dir) = cache_dir else {
                    // This should not happen, the download should only happen
                    // when cache_dir is defined in the
                    // first place.
                    log::error!(err:?; "MPD reported error when adding files from yt-dlp cache dir, but cache_dir is not configured");
                    return Err(MpdError::Mpd(err))?;
                };
                let Some(cfg) = &self.config() else {
                    // This should not happen either, music_directory is
                    // required for MPD to work and rmpc
                    // needs socket connection to use yt-dpl so it
                    // should always have permission to access the config.
                    log::error!(err:?; "MPD reported error when adding files from yt-dlp cache dir, but cannot get music_directory from MPD");
                    return Err(MpdError::Mpd(err))?;
                };
                let music_directory = &cfg.music_directory;

                log::warn!(cache_dir:?, music_directory:?; "MPD reported noexist error when adding files from yt-dlp cache dir. Will try again after issuing database update.");

                let Ok(update_dir) = cache_dir.strip_prefix(music_directory) else {
                    // Rethrow the original error. The cache_dir is not inside
                    // the music_directory so there is no
                    // reason to try to issue update to mpd.
                    return Err(MpdError::Mpd(err))?;
                };

                log::trace!("Issuing database update");
                let job_id = self
                    .update(Some(
                        update_dir
                            .to_str() // MPD protocol is always utf-8, this should be safe
                            .context("update dir is not valid utf-8")?,
                    ))?
                    .job_id;

                // Wait for update to finish
                loop {
                    log::trace!("Entering idle, waiting for update event");
                    self.idle(Some(IdleEvent::Update))?;
                    let Status { updating_db, .. } = self.get_status()?;
                    log::trace!("Update event received");
                    match updating_db {
                        Some(current_id) if current_id > job_id => {
                            break;
                        }
                        Some(_id) => {}
                        None => break,
                    }
                }

                log::debug!("Trying to add the downloaded files again");
                self.add(
                    path.as_os_str().to_str().ok_or_else(|| {
                        MpdError::Generic(format!("Path '{}' is not valid UTF-8", path.display()))
                    })?,
                    position,
                )?;
            }
            original @ Err(_) => original?,
        }

        Ok(())
    }

    fn find_album_art(
        &mut self,
        path: &str,
        order: AlbumArtOrder,
    ) -> Result<Option<Vec<u8>>, MpdError> {
        // path is already escaped in albumart() and read_picture()
        let first_result = match order {
            AlbumArtOrder::FileFirst | AlbumArtOrder::FileOnly => self.albumart(path),
            AlbumArtOrder::EmbeddedFirst | AlbumArtOrder::EmbeddedOnly => self.read_picture(path),
        };
        match first_result {
            Ok(Some(v)) => Ok(Some(v)),
            Ok(None) | Err(MpdError::Mpd(MpdFailureResponse { code: ErrorCode::NoExist, .. })) => {
                let second_result = match order {
                    AlbumArtOrder::FileFirst => self.read_picture(path),
                    AlbumArtOrder::EmbeddedFirst => self.albumart(path),
                    AlbumArtOrder::EmbeddedOnly | AlbumArtOrder::FileOnly => {
                        log::debug!(
                            "No album art found and no secondary method configured, falling back to placeholder image"
                        );
                        Ok(None)
                    }
                };
                match second_result {
                    Ok(Some(p)) => Ok(Some(p)),
                    Ok(None) => {
                        log::debug!("No album art found, falling back to placeholder image");
                        Ok(None)
                    }
                    Err(MpdError::Mpd(MpdFailureResponse { code: ErrorCode::NoExist, .. })) => {
                        log::debug!("No album art found, falling back to placeholder image");
                        Ok(None)
                    }
                    Err(e) => {
                        status_error!(error:? = e; "Failed to read picture. {}", e.to_status());
                        Ok(None)
                    }
                }
            }
            Err(e) => {
                status_error!(error:? = e; "Failed to read picture. {}", e.to_status());
                Ok(None)
            }
        }
    }

    fn get_status_and_current_song(&mut self) -> Result<(Status, Option<Song>), MpdError> {
        self.send_start_cmd_list_ok()?;
        self.send_get_status()?;
        self.send_get_current_song()?;
        self.send_execute_cmd_list()?;

        let status = self.read_response()?;
        let current_song = self.read_opt_response()?;
        self.read_ok()?;

        Ok((status, current_song))
    }
}

/// Output where ID is only defined when the output is on the current
/// partition.
#[derive(Debug)]
pub struct PartitionedOutput {
    pub id: u32,
    pub name: String,
    pub enabled: bool,
    pub plugin: String,
    pub kind: PartitionedOutputKind,
}

impl PartitionedOutput {
    pub fn is_on_current_partition(&self) -> bool {
        matches!(self.kind, PartitionedOutputKind::CurrentPartition)
    }
}

#[derive(Debug, Clone, Copy)]
pub enum PartitionedOutputKind {
    OtherPartition,
    CurrentPartition,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use rmpc_mpd::commands::Song;
    use rstest::{fixture, rstest};

    use crate::{
        config::keys::actions::{AddOpts, AutoplayKind, Position},
        ctx::Ctx,
        tests::fixtures::ctx,
    };

    mod enqueue_multiple {
        use std::{
            collections::HashMap,
            io::{BufRead, BufReader, Write},
            net::TcpListener,
        };

        use crossbeam::channel::Receiver;
        use rmpc_mpd::{address::MpdAddress, client::Client, queue_position::QueuePosition};

        use super::*;
        use crate::shared::{
            events::AppEvent,
            mpd_client_ext::{Enqueue, MpdClientExt, show_missing_items_modal},
        };

        fn shown_items(rx: &Receiver<AppEvent>) -> Option<Vec<String>> {
            rx.try_recv().ok().map(|event| match event {
                AppEvent::InfoModal { message, .. } => message[2..].to_vec(),
                event => panic!("unexpected event: {event:?}"),
            })
        }

        /// Enqueues `songs` on a fake MPD on which songs named "missing*" do
        /// not exist. Returns the lines of the missing songs in the modal and
        /// the added songs in the order in which they were sent.
        fn enqueue(
            songs: &[&str],
            position: Option<QueuePosition>,
        ) -> (Option<Vec<String>>, Vec<String>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = MpdAddress::IpAndPort(listener.local_addr().unwrap().to_string());
            let server = std::thread::spawn(move || {
                let mut stream = listener.accept().unwrap().0;
                stream.write_all(b"OK MPD 0.24.0\n").unwrap();
                let mut added = Vec::new();
                let mut list = None;
                for line in BufReader::new(stream.try_clone().unwrap()).lines() {
                    let line = line.unwrap();
                    if line == "command_list_begin" {
                        list = Some(Vec::new());
                    } else if line == "command_list_end" {
                        let songs: Vec<String> = list.take().unwrap();
                        let missing = songs.iter().position(|song| song.starts_with("missing"));
                        added.extend_from_slice(&songs[..missing.unwrap_or(songs.len())]);
                        match missing {
                            Some(idx) => writeln!(stream, "ACK [50@{idx}] {{add}} No such song"),
                            None => writeln!(stream, "OK"),
                        }
                        .unwrap();
                    } else if let Some(list) = &mut list {
                        list.push(line.split('"').nth(1).unwrap().to_owned());
                    } else {
                        writeln!(stream, "OK").unwrap();
                    }
                }
                added
            });

            let mut client = Client::init(addr, None, "", None, false, false).unwrap();
            let items =
                songs.iter().map(|song| Enqueue::File { path: (*song).to_owned() }).collect();
            let (tx, rx) = crossbeam::channel::unbounded();
            client.enqueue_multiple(&tx, items, None, position, false).unwrap();
            drop(client);
            (shown_items(&rx), server.join().unwrap())
        }

        #[rstest]
        #[case(None, &["a", "b", "c"])]
        #[case(Some(QueuePosition::RelativeSub(0)), &["a", "b", "c"])]
        #[case(Some(QueuePosition::RelativeAdd(0)), &["c", "b", "a"])]
        #[case(Some(QueuePosition::Absolute(0)), &["c", "b", "a"])]
        fn shows_missing_items_in_original_order(
            #[case] position: Option<QueuePosition>,
            #[case] expected_added: &[&str],
        ) {
            let songs = ["a", "missing1", "missing2", "b", "c", "missing3"];

            let (missing, added) = enqueue(&songs, position);

            assert_eq!(missing.unwrap(), ["  - missing1", "  - missing2", "  - missing3"]);
            assert_eq!(added, expected_added);
        }

        #[test]
        fn shows_nothing_when_all_items_exist() {
            let (missing, added) = enqueue(&["a", "b"], None);

            assert_eq!(missing, None);
            assert_eq!(added, ["a", "b"]);
        }

        #[rstest]
        #[case(0, None)]
        #[case(1, Some(vec!["  - 1"]))]
        #[case(5, Some(vec!["  - 1", "  - 2", "  - 3", "  - 4", "  - 5"]))]
        #[case(6, Some(vec!["  - 1", "  - 2", "  - 3", "  - 4", "  - 5", "  ... and 1 other"]))]
        #[case(8, Some(vec!["  - 1", "  - 2", "  - 3", "  - 4", "  - 5", "  ... and 3 others"]))]
        fn missing_items_modal(#[case] count: usize, #[case] expected: Option<Vec<&str>>) {
            let (tx, rx) = crossbeam::channel::unbounded();
            let missing =
                (1..=count).map(|i| Enqueue::File { path: i.to_string() }).collect::<Vec<_>>();

            show_missing_items_modal(&tx, &missing);

            assert_eq!(
                shown_items(&rx),
                expected.map(|v| v.into_iter().map(String::from).collect())
            );
        }

        #[fixture]
        fn ctx_with_queue(mut ctx: Ctx) -> Ctx {
            let albums = ["a", "b", "b", "b", "c", "c", "d", "e", "e", "f"];
            for i in 0..10 {
                ctx.queue.push(Song {
                    id: i,
                    file: format!("song{i}"),
                    metadata: HashMap::from([(
                        "album".to_owned(),
                        albums[i as usize].to_owned().into(),
                    )]),
                    ..Default::default()
                });
            }
            ctx
        }

        #[rstest]
        fn first_after_current_album(ctx_with_queue: Ctx) {
            let position = Position::AfterCurrentAlbum;
            let autoplay = AutoplayKind::First;
            let current_song_idx = Some(4);
            let hovered = None;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::Absolute(6)));
            assert_eq!(autoplay_idx, Some(6));
        }

        #[rstest]
        fn hovered_after_current_album(ctx_with_queue: Ctx) {
            let position = Position::AfterCurrentAlbum;
            let current_song_idx = Some(4);
            let hovered = Some(1);
            let autoplay = AutoplayKind::Hovered;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::Absolute(6)));
            assert_eq!(autoplay_idx, Some(7));
        }

        #[rstest]
        fn none_after_current_album(ctx_with_queue: Ctx) {
            let position = Position::AfterCurrentAlbum;
            let current_song_idx = Some(4);
            let hovered = Some(1);
            let autoplay = AutoplayKind::None;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::Absolute(6)));
            assert_eq!(autoplay_idx, None);
        }

        #[rstest]
        fn first_after_current_album_when_at_the_end_of_queue(ctx_with_queue: Ctx) {
            let position = Position::AfterCurrentAlbum;
            let autoplay = AutoplayKind::First;
            let current_song_idx = Some(9);
            let hovered = None;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::Absolute(10)));
            assert_eq!(autoplay_idx, Some(10));
        }

        #[rstest]
        fn first_before_current_album(ctx_with_queue: Ctx) {
            let position = Position::BeforeCurrentAlbum;
            let autoplay = AutoplayKind::First;
            let current_song_idx = Some(5);
            let hovered = None;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::Absolute(4)));
            assert_eq!(autoplay_idx, Some(4));
        }

        #[rstest]
        fn hovered_before_current_album(ctx_with_queue: Ctx) {
            let position = Position::BeforeCurrentAlbum;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::Hovered;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::Absolute(4)));
            assert_eq!(autoplay_idx, Some(5));
        }

        #[rstest]
        fn none_before_current_album(ctx_with_queue: Ctx) {
            let position = Position::BeforeCurrentAlbum;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::None;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::Absolute(4)));
            assert_eq!(autoplay_idx, None);
        }

        #[rstest]
        fn first_after_current_song(ctx_with_queue: Ctx) {
            let position = Position::AfterCurrentSong;
            let autoplay = AutoplayKind::First;
            let current_song_idx = Some(5);
            let hovered = None;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::RelativeAdd(0)));
            assert_eq!(autoplay_idx, Some(6));
        }

        #[rstest]
        fn hovered_after_current_song(ctx_with_queue: Ctx) {
            let position = Position::AfterCurrentSong;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::Hovered;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::RelativeAdd(0)));
            assert_eq!(autoplay_idx, Some(7));
        }

        #[rstest]
        fn none_after_current_song(ctx_with_queue: Ctx) {
            let position = Position::AfterCurrentSong;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::None;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::RelativeAdd(0)));
            assert_eq!(autoplay_idx, None);
        }

        #[rstest]
        fn first_start_of_queue(ctx_with_queue: Ctx) {
            let position = Position::StartOfQueue;
            let current_song_idx = Some(5);
            let hovered = None;
            let autoplay = AutoplayKind::First;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::Absolute(0)));
            assert_eq!(autoplay_idx, Some(0));
        }

        #[rstest]
        fn hovered_start_of_queue(ctx_with_queue: Ctx) {
            let position = Position::StartOfQueue;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::Hovered;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::Absolute(0)));
            assert_eq!(autoplay_idx, Some(1));
        }

        #[rstest]
        fn none_start_of_queue(ctx_with_queue: Ctx) {
            let position = Position::StartOfQueue;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::None;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::Absolute(0)));
            assert_eq!(autoplay_idx, None);
        }

        #[rstest]
        fn first_replace(ctx_with_queue: Ctx) {
            let position = Position::Replace;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::First;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, None);
            assert_eq!(autoplay_idx, Some(0));
        }

        #[rstest]
        fn hovered_replace(ctx_with_queue: Ctx) {
            let position = Position::Replace;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::Hovered;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, None);
            assert_eq!(autoplay_idx, Some(1));
        }

        #[rstest]
        fn none_replace(ctx_with_queue: Ctx) {
            let position = Position::Replace;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::None;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, None);
            assert_eq!(autoplay_idx, None);
        }

        #[rstest]
        fn first_before_current_song(ctx_with_queue: Ctx) {
            let position = Position::BeforeCurrentSong;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::First;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::RelativeSub(0)));
            assert_eq!(autoplay_idx, Some(5));
        }

        #[rstest]
        fn hovered_before_current_song(ctx_with_queue: Ctx) {
            let position = Position::BeforeCurrentSong;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::Hovered;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::RelativeSub(0)));
            assert_eq!(autoplay_idx, Some(6));
        }

        #[rstest]
        fn none_before_current_song(ctx_with_queue: Ctx) {
            let position = Position::BeforeCurrentSong;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::None;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, Some(QueuePosition::RelativeSub(0)));
            assert_eq!(autoplay_idx, None);
        }

        #[rstest]
        fn first_end_of_queue(ctx_with_queue: Ctx) {
            let position = Position::EndOfQueue;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::First;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, None);
            assert_eq!(autoplay_idx, Some(10));
        }

        #[rstest]
        fn hovered_end_of_queue(ctx_with_queue: Ctx) {
            let position = Position::EndOfQueue;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::Hovered;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, None);
            assert_eq!(autoplay_idx, Some(11));
        }

        #[rstest]
        fn none_end_of_queue(ctx_with_queue: Ctx) {
            let position = Position::EndOfQueue;
            let current_song_idx = Some(5);
            let hovered = Some(1);
            let autoplay = AutoplayKind::None;
            let opts = AddOpts { autoplay, position, all: false, preserve_order: true };

            let (autoplay_idx, queue_position) = opts
                .autoplay_idx_and_queue_position(&ctx_with_queue.queue, current_song_idx, hovered)
                .unwrap();

            assert_eq!(queue_position, None);
            assert_eq!(autoplay_idx, None);
        }
    }
}
