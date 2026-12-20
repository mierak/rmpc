use std::collections::HashSet;

use anyhow::Result;
use enum_map::{Enum, EnumMap, enum_map};
use itertools::Itertools;
use ratatui::{
    Frame,
    layout::Flex,
    prelude::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, Row, TableState},
};
use rmpc_mpd::{
    client::Client,
    commands::{IdleEvent, Song},
    mpd_client::{MpdClient, MpdCommand},
    proto_client::ProtoClient,
    queue_position::QueuePosition,
    single_or_range::SingleOrRange,
};

use super::Pane;
use crate::{
    MpdQueryResult,
    config::{
        keys::{
            CommonAction,
            GlobalAction,
            QueueActions,
            actions::{
                AddKind,
                AutoplayKind,
                CopyContent,
                CopyContentsKind,
                DeleteKind,
                RateKind,
                SaveKind,
                Sort,
                SortOpts,
            },
        },
        sort_mode::{SortMode, SortOptions},
        theme::{
            AlbumSeparator,
            properties::{Property, SongProperty},
        },
    },
    core::command::{create_env, run_external},
    ctx::{Ctx, LIKE_STICKER, RATING_STICKER},
    shared::{
        args,
        clipboard::Clipboard,
        events::AppEvent,
        ext::{btreeset_ranges::BTreeSetRanges, rect::RectExt},
        id::{self, Id},
        keys::ActionEvent,
        macros::{modal, status_error, status_info, status_warn},
        mouse_event::{MouseEvent, MouseEventKind, calculate_scrollbar_position},
        mpd_client_ext::{Enqueue, MpdClientExt},
        song_ext::SongsExt,
    },
    ui::{
        UiEvent,
        dirstack::{self, Dir, DirStackItem},
        input::InputResultEvent,
        modals::{
            confirm_modal::{Action, ConfirmModal},
            info_list_modal::{InfoListModal, SongCtx},
            input_modal::InputModal,
            menu::{
                add_to_playlist_or_show_modal,
                create_add_modal,
                create_copy_to_clipboard_modal,
                create_delete_modal,
                create_rating_modal,
                create_save_modal,
                delete_from_playlist_or_show_confirmation,
                modal::MenuModal,
            },
            select_modal::SelectModal,
        },
        panes::{SongJumpResult, queue_header::QueueHeaderPane},
        song_ext::SongExt as _,
        widgets::virtualized_table::VirtualizedTable,
    },
};

#[derive(Debug)]
pub struct QueuePane {
    queue: Dir<Song, TableState>,
    column_widths: Vec<Constraint>,
    column_formats: Vec<Property<SongProperty>>,
    areas: EnumMap<Areas, Rect>,
    should_center_cursor_on_current: bool,
    highlight_id: Id,
    highlight_enabled: bool,
    new_album_indices: HashSet<usize>,
}

#[derive(Debug, Enum)]
enum Areas {
    Table,
    Scrollbar,
    FilterArea,
}

const ADD_TO_PLAYLIST: &str = "add_to_playlist";
const ADD_TO_PLAYLIST_MULTIPLE: &str = "add_to_playlist_multiple";

impl QueuePane {
    pub fn new(ctx: &Ctx) -> Self {
        let (column_widths, column_formats) = Self::init(ctx);

        let mut s = Self {
            queue: Dir::new(ctx.queue.clone()),
            column_widths,
            column_formats,
            areas: enum_map! {
                _ => Rect::default(),
            },
            should_center_cursor_on_current: ctx.config.center_current_song_on_change,
            highlight_id: id::new(),
            highlight_enabled: true,
            new_album_indices: HashSet::new(),
        };

        s.recalculate_album_indices();
        s.highlight_timeout(ctx);

        s
    }

    pub fn init(ctx: &Ctx) -> (Vec<Constraint>, Vec<Property<SongProperty>>) {
        (
            ctx.config
                .theme
                .song_table_format
                .iter()
                // This 0 is fine - song_table_format should never have the Ratio constraint
                .map(|v| v.width.into_constraint(0))
                .collect_vec(),
            ctx.config.theme.song_table_format.iter().map(|v| v.prop.clone()).collect_vec(),
        )
    }

    fn recalculate_album_indices(&mut self) {
        self.new_album_indices = self
            .queue
            .items
            .as_slice()
            .to_album_ranges()
            .map(|range| range.end.saturating_sub(1))
            .collect();
    }

    fn highlight_timeout(&mut self, ctx: &Ctx) {
        if let Some(delay) = ctx.config.queue_disable_current_item_style_timeout_ms {
            self.highlight_enabled = true;
            ctx.scheduler.schedule_replace(self.highlight_id, delay, |(tx, _)| {
                tx.send(AppEvent::UiEvent(UiEvent::DisableQueueHighlight))?;
                Ok(())
            });
        }
    }

    fn enqueue_items(&self, all: bool) -> (Vec<Enqueue>, Option<usize>) {
        let hovered = self.queue.selected().map(|s| s.file.as_str());
        self.items(all).fold((Vec::new(), None), |mut acc, (idx, song)| {
            let path = song.file.clone();
            if hovered.as_ref().is_some_and(|hovered| hovered == &path) {
                acc.1 = Some(idx);
            }

            acc.0.push(Enqueue::File { path });

            acc
        })
    }

    fn items<'a>(&'a self, all: bool) -> Box<dyn Iterator<Item = (usize, &'a Song)> + 'a> {
        if all {
            Box::new(self.queue.items.iter().enumerate())
        } else if self.queue.marked().is_empty() {
            if let Some((idx, item)) = self.queue.selected_with_idx() {
                Box::new(std::iter::once((idx, item)))
            } else {
                Box::new(std::iter::empty::<(usize, &Song)>())
            }
        } else {
            Box::new(self.queue.marked().iter().map(|idx| (*idx, &self.queue.items[*idx])))
        }
    }

    fn open_context_menu(&mut self, ctx: &Ctx) {
        let selected_song = self.queue.selected().cloned();
        let selected_song_id = selected_song.as_ref().map(|s| s.id);

        let modal = MenuModal::new(ctx)
            .list_section(ctx, |mut section| {
                section.add_item("Play", move |ctx| {
                    if let Some(id) = selected_song_id {
                        ctx.command(move |_, client| {
                            client.play_id(id)?;
                            Ok(())
                        });
                    }
                    Ok(())
                });
                section.add_item("Show info", move |ctx| {
                    if let Some(song) = selected_song {
                        modal!(
                            ctx,
                            InfoListModal::builder()
                                .items(SongCtx(&song, ctx))
                                .title("Song info")
                                .column_widths(&[30, 70])
                                .build()
                        );
                    }
                    Ok(())
                });
                Some(section)
            })
            .list_section(ctx, |mut section| {
                let items = self.queue.items.iter().map(|song| song.file.clone()).collect_vec();
                section.add_item("Add queue to playlist", |ctx| {
                    let playlists = ctx.query_sync(move |client| {
                        Ok(client.list_playlists()?.into_iter().map(|p| p.name).collect_vec())
                    })?;

                    modal!(
                        ctx,
                        SelectModal::builder()
                            .ctx(ctx)
                            .options(playlists)
                            .confirm_label("Add")
                            .title("Select a playlist")
                            .on_confirm(move |ctx, selected, _idx| {
                                ctx.command(move |_, client| {
                                    client.add_to_playlist_multiple(&selected, items)?;
                                    Ok(())
                                });
                                Ok(())
                            })
                            .build()
                    );
                    Ok(())
                });
                section.add_item("Save queue as playlist", move |ctx| {
                    modal!(
                        ctx,
                        InputModal::new(ctx)
                            .title("Create new playlist")
                            .confirm_label("Save")
                            .input_label("Playlist name:")
                            .on_confirm(move |ctx, value| {
                                let value = value.to_owned();
                                ctx.command(move |_, client| {
                                    client.save_queue_as_playlist(&value, None)?;
                                    Ok(())
                                });
                                Ok(())
                            })
                    );
                    Ok(())
                });

                Some(section)
            })
            .list_section(ctx, |section| {
                let section = section
                    .item("Remove", move |ctx| {
                        if let Some(id) = selected_song_id {
                            ctx.command(move |_, client| {
                                client.delete_id(id)?;
                                Ok(())
                            });
                        }
                        Ok(())
                    })
                    .item("Clear queue", |ctx| {
                        ctx.command(|_, client| {
                            client.clear()?;
                            Ok(())
                        });
                        Ok(())
                    });
                Some(section)
            })
            .list_section(ctx, |section| {
                let section = section.item("Cancel", |_ctx| Ok(()));
                Some(section)
            })
            .build();

        modal!(ctx, modal);
    }

    fn sort(opts: SortOpts, ctx: &Ctx) -> Result<()> {
        let opts = SortOptions {
            mode: SortMode::Format(opts.tags),
            group_by_type: false,
            reverse: opts.descending,
            ignore_leading_the: false,
            fold_case: true,
        };

        let mut evald = ctx
            .queue
            .iter()
            .map(|song| (song.id, song))
            .sorted_by(|a, b| a.1.with_custom_sort(&opts).cmp(&b.1.with_custom_sort(&opts)))
            .collect_vec();

        if ctx.queue.iter().map(|song| (song.id, song)).zip(evald.iter()).all(|(a, b)| a.0 == b.0) {
            evald.reverse();
        }

        let swaps = QueueHeaderPane::calculate_swaps(evald.as_slice(), ctx)?;

        ctx.command(move |_, client| {
            client.send_start_cmd_list()?;
            for swap in swaps {
                client.send_swap_position(swap.0, swap.1)?;
            }
            client.send_execute_cmd_list()?;
            client.read_ok()?;
            Ok(())
        });

        Ok(())
    }
}

impl Pane for QueuePane {
    fn render(&mut self, frame: &mut Frame, area: Rect, ctx: &Ctx) -> anyhow::Result<()> {
        let Ctx { config, .. } = ctx;
        self.calculate_areas(area, ctx)?;

        let filter_text = self.queue.filter_text(self.areas[Areas::Table].width, ctx);

        let table_block = {
            let border_style = config.as_border_style();
            let mut b = Block::default().border_style(border_style);
            if self.areas[Areas::FilterArea].height == 0
                && let Some(ref title) = filter_text
            {
                b = b.title(title.clone());
            }
            b
        };

        self.queue.state.set_content_and_viewport_len(
            self.queue.len(),
            self.areas[Areas::Table].height as usize,
        );

        let widths = Layout::horizontal(self.column_widths.as_slice())
            .flex(Flex::Start)
            .spacing(1)
            .split(self.areas[Areas::Table]);

        let formats = &config.theme.song_table_format;

        let marker_symbol_len = config.theme.symbols.marker.chars().count();

        let current_song_id = ctx.current_song().map(|s| s.id);
        let marked = std::mem::take(self.queue.marked_mut());
        let filter = ctx.input.value(self.queue.filter_buffer_id);
        let selected_idx = self.queue.selected_idx();

        let table = VirtualizedTable::new(&self.queue.items)
            .column_widths(self.column_widths.clone())
            .map_fn(|idx, song| {
                let is_currently_playing_song = current_song_id.is_some_and(|v| v == song.id);
                let is_under_cursor = selected_idx.is_some_and(|i| i == idx);

                let is_marked = marked.contains(&idx);
                let matches_filter = is_currently_playing_song
                    || if self.queue.filter_active {
                        song.matches_formats(self.column_formats.as_slice(), &filter, ctx)
                    } else {
                        Default::default()
                    };

                let columns = (0..formats.len()).map(|i| {
                    let mut max_len: usize = widths[i].width.into();
                    // We have to subtract marker symbol length from max len in
                    // order to make space for the marker
                    // symbol in case we are in the first column of the table
                    // and the song is marked.
                    if is_marked && i == 0 {
                        max_len = max_len.saturating_sub(marker_symbol_len);
                    }
                    let format = &formats[i];

                    let mut line = if let Some(speed) = format.scroll_speed {
                        song.as_line_scrolling(
                            &format.prop,
                            max_len,
                            &config.theme.format_tag_separator,
                            config.theme.multiple_tag_resolution_strategy,
                            speed,
                            ctx,
                        )
                    } else {
                        song.as_line_ellipsized(
                            &format.prop,
                            max_len,
                            &config.theme.symbols,
                            &config.theme.format_tag_separator,
                            config.theme.multiple_tag_resolution_strategy,
                            ctx,
                        )
                    }
                    .unwrap_or_default()
                    .alignment(formats[i].alignment.into());

                    if is_marked && i == 0 {
                        let marker_style =
                            dirstack::marker_style(ctx, is_under_cursor, matches_filter);
                        let marker_span = Span::styled(&config.theme.symbols.marker, marker_style);

                        line.spans.splice(..0, std::iter::once(marker_span));
                    }

                    line
                });

                let mut row = QueueRow::default();
                if matches_filter {
                    row.cell_style = Some(config.theme.highlighted_item_style);
                }
                if is_under_cursor && self.highlight_enabled {
                    row.cursor_style = Some(config.theme.current_item_style);
                }

                let sep = ctx.config.theme.song_table_album_separator;
                if self.new_album_indices.contains(&idx)
                    && matches!(sep, AlbumSeparator::Underline)
                    && idx != self.queue.items.len().saturating_sub(1)
                {
                    row.underlined = true;
                }

                row.into_row(columns)
            });

        frame.render_widget(table_block, self.areas[Areas::Table]);
        frame.render_stateful_widget(table, self.areas[Areas::Table], &mut self.queue.state);

        let _ = std::mem::replace(self.queue.marked_mut(), marked);

        if let Some(scrollbar) = config.as_styled_scrollbar()
            && self.areas[Areas::Scrollbar].width > 0
        {
            frame.render_stateful_widget(
                scrollbar,
                self.areas[Areas::Scrollbar],
                self.queue.state.as_scrollbar_state_ref(),
            );
        }

        if let Some(filter_text) = filter_text
            && self.areas[Areas::FilterArea].height > 0
        {
            frame.render_widget(
                Line::from(filter_text).style(
                    config.theme.text_color.map(|c| Style::default().fg(c)).unwrap_or_default(),
                ),
                self.areas[Areas::FilterArea],
            );
        }

        Ok(())
    }

    fn calculate_areas(&mut self, area: Rect, ctx: &Ctx) -> Result<()> {
        let Ctx { config, .. } = ctx;

        let scrollbar_area_width: u16 = config.theme.scrollbar.is_some().into();

        let [table_area, scrollbar_area] = Layout::horizontal([
            Constraint::Percentage(100),
            Constraint::Length(scrollbar_area_width),
        ])
        .areas(area);

        let mut table_area = if self.queue.filter_active {
            self.areas[Areas::FilterArea] =
                Rect::new(table_area.x, table_area.y, table_area.width, 1);
            table_area.shrink_from_top(1)
        } else {
            self.areas[Areas::FilterArea] = Rect::default();
            table_area
        };

        // Create 1 column space between the table and the scrollbar
        table_area.width = table_area.width.saturating_sub(1);

        self.areas[Areas::Table] = table_area;
        self.areas[Areas::Scrollbar] = scrollbar_area;

        Ok(())
    }

    fn before_show(&mut self, ctx: &Ctx) -> Result<()> {
        self.queue.state.set_content_and_viewport_len(
            self.queue.len(),
            self.areas[Areas::Table].height as usize,
        );

        if self.should_center_cursor_on_current {
            let to_select = ctx.current_song_index().or(self.queue.selected_idx()).or(Some(0));
            self.queue.select_idx_opt(to_select, usize::MAX);
            self.should_center_cursor_on_current = false;
        } else {
            let to_select = self.queue.selected_idx().or(ctx.current_song_index()).or(Some(0));
            self.queue.select_idx_opt(to_select, usize::MAX);
        }

        self.highlight_timeout(ctx);

        Ok(())
    }

    fn jump_to_song(&mut self, song: &Song, ctx: &Ctx) -> Result<SongJumpResult> {
        let Some(idx) = self.queue.items.iter().position(|item| item.id == song.id) else {
            return Ok(SongJumpResult::NotFound);
        };
        let scrolloff =
            if self.queue.selected_idx() == Some(idx) { usize::MAX } else { ctx.config.scrolloff };
        self.queue.select_idx(idx, scrolloff);
        Ok(SongJumpResult::Found)
    }

    fn resize(&mut self, _area: Rect, ctx: &Ctx) -> Result<()> {
        self.queue.state.set_content_and_viewport_len(
            self.queue.len(),
            self.areas[Areas::Table].height as usize,
        );
        let to_select = self.queue.selected_idx().or(ctx.current_song_index()).or(Some(0));
        self.queue.select_idx_opt(to_select, ctx.config.scrolloff);
        ctx.render()?;
        Ok(())
    }

    fn on_event(&mut self, event: &mut UiEvent, is_visible: bool, ctx: &Ctx) -> Result<()> {
        match event {
            UiEvent::Database => {
                self.queue.filter_active = false;
                self.queue.items.clone_from(&ctx.queue);
                self.queue.unmark_all();
                self.recalculate_album_indices();
            }
            UiEvent::QueueChanged => {
                let marked_ids: HashSet<u32> =
                    self.queue.marked_items().map(|song| song.id).collect();
                self.queue.items.clone_from(&ctx.queue);
                *self.queue.marked_mut() = self
                    .queue
                    .items
                    .iter()
                    .positions(|song| marked_ids.contains(&song.id))
                    .collect();
                self.recalculate_album_indices();
            }
            UiEvent::SongChanged => {
                if let Some(idx) = ctx.current_song_index()
                    && ctx.config.select_current_song_on_change
                {
                    match (is_visible, ctx.config.center_current_song_on_change) {
                        (true, true) => {
                            self.queue.select_idx(idx, usize::MAX);
                        }
                        (false, true) => {
                            self.queue.select_idx(idx, usize::MAX);
                            self.should_center_cursor_on_current = true;
                        }
                        (true, false) | (false, false) => {
                            self.queue.select_idx(idx, ctx.config.scrolloff);
                        }
                    }

                    ctx.render()?;
                }
            }
            UiEvent::Reconnected => {
                self.queue.unmark_all();
                self.before_show(ctx)?;
                self.recalculate_album_indices();
            }
            UiEvent::ConfigChanged => {
                let (column_widths, column_formats) = Self::init(ctx);
                self.column_formats = column_formats;
                self.column_widths = column_widths;
            }
            UiEvent::DisableQueueHighlight => {
                self.highlight_enabled = false;
                ctx.render()?;
            }
            _ => {}
        }

        Ok(())
    }

    fn handle_mouse_event(&mut self, event: MouseEvent, ctx: &Ctx) -> Result<()> {
        let position = event.into();

        if let Some(scrollbar_area) = self.scrollbar_area()
            && ctx.config.theme.scrollbar.is_some()
            && matches!(event.kind, MouseEventKind::LeftClick | MouseEventKind::Drag { .. })
            && let Some(perc) = calculate_scrollbar_position(event, scrollbar_area)
        {
            self.queue.state.scroll_to(perc, ctx.config.scrolloff);
            ctx.render()?;
            return Ok(());
        }

        if !self.areas[Areas::Table].contains(position) {
            return Ok(());
        }

        match event.kind {
            MouseEventKind::LeftClick if self.areas[Areas::Table].contains(event.into()) => {
                let clicked_row: usize = event.y.saturating_sub(self.areas[Areas::Table].y).into();
                if let Some(idx) = self.queue.state.get_at_rendered_row(clicked_row) {
                    self.queue.select_idx(idx, ctx.config.scrolloff);

                    ctx.render()?;
                }
            }
            MouseEventKind::LeftClick => {}
            MouseEventKind::DoubleClick if self.areas[Areas::Table].contains(event.into()) => {
                let clicked_row: usize = event.y.saturating_sub(self.areas[Areas::Table].y).into();

                if let Some(song) = self
                    .queue
                    .state
                    .get_at_rendered_row(clicked_row)
                    .and_then(|idx| self.queue.items.get(idx))
                {
                    let id = song.id;
                    ctx.command(move |_, client| {
                        client.play_id(id)?;
                        Ok(())
                    });
                }
            }
            MouseEventKind::DoubleClick => {}
            MouseEventKind::MiddleClick if self.areas[Areas::Table].contains(event.into()) => {
                let clicked_row: usize = event.y.saturating_sub(self.areas[Areas::Table].y).into();

                if let Some(selected_song) = self
                    .queue
                    .state
                    .get_at_rendered_row(clicked_row)
                    .and_then(|idx| self.queue.items.get(idx))
                {
                    let id = selected_song.id;
                    ctx.command(move |_, client| {
                        client.delete_id(id)?;
                        Ok(())
                    });
                }
            }
            MouseEventKind::MiddleClick => {}
            MouseEventKind::ScrollDown if self.areas[Areas::Table].contains(event.into()) => {
                self.queue.scroll_down(ctx.config.scroll_amount, ctx.config.scrolloff);
                ctx.render()?;
            }
            MouseEventKind::ScrollDown => {}
            MouseEventKind::ScrollUp if self.areas[Areas::Table].contains(event.into()) => {
                self.queue.scroll_up(ctx.config.scroll_amount, ctx.config.scrolloff);
                ctx.render()?;
            }
            MouseEventKind::ScrollUp => {}
            MouseEventKind::RightClick if self.areas[Areas::Table].contains(event.into()) => {
                let clicked_row: usize = event.y.saturating_sub(self.areas[Areas::Table].y).into();
                if let Some(idx) = self.queue.state.get_at_rendered_row(clicked_row) {
                    self.queue.select_idx(idx, ctx.config.scrolloff);

                    ctx.render()?;
                }
                self.open_context_menu(ctx);
            }
            MouseEventKind::RightClick => {}
            MouseEventKind::Drag { .. } => {}
        }

        self.highlight_timeout(ctx);

        Ok(())
    }

    fn on_query_finished(
        &mut self,
        id: &'static str,
        data: MpdQueryResult,
        _is_visible: bool,
        ctx: &Ctx,
    ) -> Result<()> {
        match (id, data) {
            (ADD_TO_PLAYLIST, MpdQueryResult::AddToPlaylist { playlists, song_file }) => {
                modal!(
                    ctx,
                    SelectModal::builder()
                        .ctx(ctx)
                        .options(playlists)
                        .confirm_label("Add")
                        .title("Select a playlist")
                        .on_confirm(move |ctx, selected, _idx| {
                            let song_file = song_file.clone();
                            ctx.command(move |_, client| {
                                if song_file.starts_with('/') {
                                    client.add_to_playlist(
                                        &selected,
                                        &format!("file://{song_file}"),
                                        None,
                                    )?;
                                } else {
                                    client.add_to_playlist(&selected, &song_file, None)?;
                                }
                                status_info!("Song added to playlist {}", selected);
                                Ok(())
                            });
                            Ok(())
                        })
                        .build()
                );
            }
            (
                ADD_TO_PLAYLIST_MULTIPLE,
                MpdQueryResult::AddToPlaylistMultiple { playlists, song_files },
            ) => {
                modal!(
                    ctx,
                    SelectModal::builder()
                        .ctx(ctx)
                        .options(playlists)
                        .confirm_label("Add")
                        .title("Select a playlist")
                        .on_confirm(move |ctx, selected, _idx| {
                            ctx.command(move |_, client| {
                                let songs_len = song_files.len();
                                for song_file in song_files {
                                    if song_file.starts_with('/') {
                                        client.add_to_playlist(
                                            &selected,
                                            &format!("file://{song_file}"),
                                            None,
                                        )?;
                                    } else {
                                        client.add_to_playlist(&selected, &song_file, None)?;
                                    }
                                }
                                status_info!("{} songs added to playlist {}", songs_len, selected);
                                Ok(())
                            });
                            Ok(())
                        })
                        .build()
                );
            }
            _ => {}
        }
        Ok(())
    }

    fn exit_visual(&mut self, ctx: &Ctx) -> Result<()> {
        self.queue.exit_visual();
        ctx.input.normal_mode();
        Ok(())
    }

    fn handle_visual_mode(&mut self, event: &mut ActionEvent, ctx: &mut Ctx) -> Result<()> {
        if let Some(action) = event.claim_common() {
            if !self.queue.navigate(action, ctx.config.scrolloff, ctx.config.wrap_navigation) {
                match action {
                    CommonAction::ToggleVisual | CommonAction::Close => {
                        self.queue.exit_visual();
                        ctx.input.normal_mode();
                    }
                    CommonAction::AddOptions { kind: AddKind::Action(options) } => {
                        self.queue.exit_visual();
                        ctx.input.normal_mode();
                        let (enqueue, _hovered_song_idx) = self.enqueue_items(options.all);

                        if !enqueue.is_empty() {
                            Client::resolve_and_enqueue(
                                ctx,
                                enqueue,
                                options.position,
                                AutoplayKind::None,
                                None,
                                None,
                            );
                            self.queue.marked_mut().clear();
                        }
                    }
                    CommonAction::AddOptions { kind: AddKind::Modal(items) } => {
                        self.queue.exit_visual();
                        ctx.input.normal_mode();
                        let opts = items
                            .iter()
                            .map(|(label, opts)| {
                                let mut opts = *opts;
                                opts.autoplay = AutoplayKind::None;
                                let (enqueue, hovered_song_idx) = self.enqueue_items(opts.all);
                                (label.clone(), opts, (enqueue, hovered_song_idx))
                            })
                            .collect_vec();

                        modal!(ctx, create_add_modal(opts, ctx));
                        self.queue.marked_mut().clear();
                    }
                    CommonAction::JumpToCurrent { .. } => {
                        event.abandon();
                    }
                    _ => {}
                }
            }
            ctx.render()?;
        }
        if let Some(action) = event.claim_queue() {
            match action {
                QueueActions::Delete if !self.queue.marked().is_empty() => {
                    for range in self.queue.marked().ranges().rev() {
                        ctx.command(move |_, client| {
                            client.delete_from_queue(range.into())?;
                            Ok(())
                        });
                    }
                    self.queue.marked_mut().clear();
                    status_info!("Marked songs removed from queue");
                }
                QueueActions::Shuffle if !self.queue.marked().is_empty() => {
                    for range in self.queue.marked().ranges().rev() {
                        ctx.command(move |_, client| {
                            client.shuffle(Some(range.into()))?;
                            Ok(())
                        });
                    }
                    status_info!("Shuffled selected songs");
                }
                _ => {}
            }
            ctx.render()?;
        }

        Ok(())
    }

    fn handle_insert_mode(&mut self, kind: InputResultEvent, ctx: &mut Ctx) -> Result<()> {
        match kind {
            InputResultEvent::Push => {
                self.queue.recalculate_matched_items(self.column_formats.as_slice(), ctx);
                self.queue.jump_first_matching(self.column_formats.as_slice(), ctx);
            }
            InputResultEvent::Pop => {
                self.queue.recalculate_matched_items(self.column_formats.as_slice(), ctx);
            }
            InputResultEvent::Confirm => {}
            InputResultEvent::Cancel => {
                self.queue.set_filter_active(false);
                ctx.input.clear_buffer(self.queue.filter_buffer_id);
            }
            InputResultEvent::NoChange => {}
        }

        self.highlight_timeout(ctx);
        ctx.render()?;
        Ok(())
    }

    fn handle_action(&mut self, event: &mut ActionEvent, ctx: &mut Ctx) -> Result<()> {
        if let Some(action) = event.claim_queue() {
            match action {
                QueueActions::Delete if !self.queue.marked().is_empty() => {
                    for range in self.queue.marked().ranges().rev() {
                        ctx.command(move |_, client| {
                            client.delete_from_queue(range.into())?;
                            Ok(())
                        });
                    }
                    self.queue.marked_mut().clear();
                    status_info!("Marked songs removed from queue");
                    ctx.render()?;
                }
                QueueActions::Delete => {
                    if let Some((idx, _)) = self.queue.selected_with_idx() {
                        ctx.command(move |_, client| {
                            client.delete_from_queue(SingleOrRange::single(idx))?;
                            Ok(())
                        });
                    } else {
                        status_error!("No song selected");
                    }
                }
                QueueActions::DeleteAll => {
                    modal!(
                        ctx,
                        ConfirmModal::builder()
                            .ctx(ctx)
                            .message(vec![
                                "Are you sure you want to clear the queue?",
                                "This action cannot be undone."
                            ])
                            .action(Action::Single {
                                on_confirm: Box::new(|ctx| {
                                    ctx.command(|_, client| Ok(client.clear()?));
                                    Ok(())
                                }),
                                confirm_label: Some("Clear"),
                                cancel_label: None,
                            })
                            .size((45, 6))
                            .build()
                    );
                }
                QueueActions::Play => {
                    if let Some(selected_song) = self.queue.selected() {
                        let id = selected_song.id;
                        ctx.command(move |_, client| {
                            client.play_id(id)?;
                            Ok(())
                        });
                    }
                }
                QueueActions::SelectAlbum => {
                    if let Some(selected_idx) = self.queue.selected_idx() {
                        let mut album_ranges = self.queue.items.as_slice().to_album_ranges();

                        if let Some(range) = album_ranges.find(|r| r.contains(&selected_idx)) {
                            for idx in range {
                                self.queue.state.toggle_mark(idx);
                            }
                            ctx.render()?;
                        }
                    }
                }

                QueueActions::Shuffle if !self.queue.marked().is_empty() => {
                    for range in self.queue.marked().ranges().rev() {
                        ctx.command(move |_, client| {
                            client.shuffle(Some(range.into()))?;
                            Ok(())
                        });
                    }
                    status_info!("Shuffled selected songs");
                }
                QueueActions::Shuffle => {
                    ctx.command(move |_, client| {
                        client.shuffle(None)?;
                        Ok(())
                    });
                    status_info!("Shuffled the queue");
                }
                QueueActions::SortByColumn(idx) => {
                    QueueHeaderPane::sort_by_column(self.column_formats.as_slice(), *idx, ctx)?;
                    ctx.render()?;
                }
                QueueActions::Sort { kind: Sort::Modal(opts) } => {
                    let modal = MenuModal::new(ctx)
                        .select_section(ctx, |mut sect| {
                            for opt in opts {
                                sect.add_item(opt.0.clone(), opt.0.clone());

                                let opts = opts.clone();
                                sect.action(move |ctx, value| {
                                    let Some((_, opts)) = opts.iter().find(|opt| opt.0 == value)
                                    else {
                                        // shouldn't happen since the options
                                        // are generated from
                                        // the same list, but just in case
                                        status_error!("Invalid option selected");
                                        return Ok(());
                                    };

                                    Self::sort(opts.clone(), ctx)
                                });
                            }

                            Some(sect)
                        })
                        .list_section(ctx, |section| Some(section.item("Cancel", |_ctx| Ok(()))))
                        .build();

                    modal!(ctx, modal);
                }
                QueueActions::Sort { kind: Sort::Tags(opts) } => {
                    Self::sort(opts.clone(), ctx)?;
                    ctx.render()?;
                }
                QueueActions::Unused => {}
            }
        } else if let Some(action) = event.claim_common().map(|v| v.to_owned()) {
            if self.queue.navigate(&action, ctx.config.scrolloff, ctx.config.wrap_navigation) {
                ctx.render()?;
            } else {
                match action {
                    // navigation handled by Dir::navigate
                    CommonAction::Up
                    | CommonAction::Down
                    | CommonAction::UpHalf
                    | CommonAction::DownHalf
                    | CommonAction::PageUp
                    | CommonAction::PageDown
                    | CommonAction::Top
                    | CommonAction::Bottom => {}
                    CommonAction::MoveUp if !self.queue.marked().is_empty() => {
                        if self.queue.is_empty() {
                            return Ok(());
                        }

                        if let Some(0) = self.queue.marked().first() {
                            return Ok(());
                        }

                        let ranges = self.queue.marked().ranges().collect_vec();
                        for range in ranges {
                            for idx in range.clone() {
                                let new_idx = idx.saturating_sub(1);
                                self.queue.items.swap(idx, new_idx);
                            }

                            let new_start_idx = range.start().saturating_sub(1);
                            ctx.app_event_sender
                                .send(AppEvent::IgnoreIdleEvent(IdleEvent::Playlist))?;
                            ctx.command(move |tx, client| {
                                let result = client.move_in_queue(
                                    range.into(),
                                    QueuePosition::Absolute(new_start_idx),
                                );
                                tx.send(AppEvent::UnIgnoreIdleEvent(IdleEvent::Playlist))?;
                                Ok(result?)
                            });
                        }

                        if let Some(start) = self.queue.marked().first() {
                            let new_idx = start.saturating_sub(1);
                            self.queue.select_idx(new_idx, ctx.config.scrolloff);
                        }

                        let mut new_marked =
                            self.queue.marked().iter().map(|i| i.saturating_sub(1)).collect();
                        std::mem::swap(self.queue.marked_mut(), &mut new_marked);

                        ctx.render()?;
                        return Ok(());
                    }
                    CommonAction::MoveDown if !self.queue.marked().is_empty() => {
                        if self.queue.is_empty() {
                            return Ok(());
                        }

                        if let Some(last_idx) = self.queue.marked().last()
                            && *last_idx == self.queue.len() - 1
                        {
                            return Ok(());
                        }

                        let ranges = self.queue.marked().ranges().rev().collect_vec();
                        for range in ranges {
                            for idx in range.clone().rev() {
                                let new_idx = idx.saturating_add(1);
                                self.queue.items.swap(idx, new_idx);
                            }

                            let new_start_idx = range.start().saturating_add(1);
                            ctx.app_event_sender
                                .send(AppEvent::IgnoreIdleEvent(IdleEvent::Playlist))?;
                            ctx.command(move |tx, client| {
                                let result = client.move_in_queue(
                                    range.into(),
                                    QueuePosition::Absolute(new_start_idx),
                                );
                                tx.send(AppEvent::UnIgnoreIdleEvent(IdleEvent::Playlist))?;
                                Ok(result?)
                            });
                        }

                        if let Some(start) = self.queue.marked().last() {
                            let new_idx = start.saturating_add(1);
                            self.queue.select_idx(new_idx, ctx.config.scrolloff);
                        }

                        let mut new_marked =
                            self.queue.marked().iter().map(|i| i.saturating_add(1)).collect();
                        std::mem::swap(self.queue.marked_mut(), &mut new_marked);

                        ctx.render()?;
                        return Ok(());
                    }
                    CommonAction::MoveUp => {
                        if self.queue.is_empty() {
                            return Ok(());
                        }

                        let Some(idx) = self.queue.selected_idx() else {
                            return Ok(());
                        };

                        if idx == 0 {
                            return Ok(());
                        }

                        let new_idx = idx.saturating_sub(1);
                        ctx.app_event_sender
                            .send(AppEvent::IgnoreIdleEvent(IdleEvent::Playlist))?;
                        ctx.command(move |tx, client| {
                            let result = client.move_in_queue(
                                SingleOrRange::single(idx),
                                QueuePosition::Absolute(new_idx),
                            );
                            tx.send(AppEvent::UnIgnoreIdleEvent(IdleEvent::Playlist))?;
                            Ok(result?)
                        });
                        self.queue.select_idx(new_idx, ctx.config.scrolloff);
                        self.queue.items.swap(idx, new_idx);

                        ctx.render()?;
                    }
                    CommonAction::MoveDown => {
                        if self.queue.is_empty() {
                            return Ok(());
                        }

                        let Some(idx) = self.queue.selected_idx() else {
                            return Ok(());
                        };

                        let new_idx = (idx + 1).min(self.queue.len() - 1);
                        ctx.app_event_sender
                            .send(AppEvent::IgnoreIdleEvent(IdleEvent::Playlist))?;
                        ctx.command(move |tx, client| {
                            let result = client.move_in_queue(
                                SingleOrRange::single(idx),
                                QueuePosition::Absolute(new_idx),
                            );
                            tx.send(AppEvent::UnIgnoreIdleEvent(IdleEvent::Playlist))?;
                            Ok(result?)
                        });
                        self.queue.select_idx(new_idx, ctx.config.scrolloff);
                        self.queue.items.swap(idx, new_idx);

                        ctx.render()?;
                    }
                    CommonAction::ScrollFocusedToTop => {
                        if !self.queue.is_empty() {
                            self.queue.scroll_focused_to_top(ctx.config.scrolloff);
                        }

                        ctx.render()?;
                    }
                    CommonAction::ScrollFocusedToMiddle => {
                        if !self.queue.is_empty() {
                            self.queue.scroll_focused_to_middle(ctx.config.scrolloff);
                        }

                        ctx.render()?;
                    }
                    CommonAction::ScrollFocusedToBottom => {
                        if !self.queue.is_empty() {
                            self.queue.scroll_focused_to_bottom(ctx.config.scrolloff);
                        }

                        ctx.render()?;
                    }
                    CommonAction::Right => {}
                    CommonAction::Left => {}
                    CommonAction::EnterSearch => {
                        ctx.input.insert_mode(self.queue.filter_buffer_id);
                        ctx.input.clear_buffer(self.queue.filter_buffer_id);
                        self.queue.set_filter_active(true);

                        ctx.render()?;
                    }
                    CommonAction::NextResult => {
                        self.queue.jump_next_matching(self.column_formats.as_slice(), ctx);

                        ctx.render()?;
                    }
                    CommonAction::PreviousResult => {
                        self.queue.jump_previous_matching(self.column_formats.as_slice(), ctx);

                        ctx.render()?;
                    }
                    CommonAction::Select => {
                        if self.queue.selected().is_some() {
                            self.queue.toggle_mark_selected();
                            self.queue.next(ctx.config.scrolloff, ctx.config.wrap_navigation);

                            ctx.render()?;
                        }
                    }
                    CommonAction::InvertSelection => {
                        self.queue.invert_marked();
                        ctx.render()?;
                    }
                    CommonAction::ToggleVisual => {
                        if !self.queue.visual_is_active() {
                            self.queue.enter_visual();
                            ctx.input.visual_mode();
                        }
                    }
                    CommonAction::CopyToClipboard { kind: CopyContentsKind::Content(content) } => {
                        let items = self.items(content.all);
                        let (sep, format) = match &content.content {
                            CopyContent::DisplayedValue => (" ", &self.column_formats),
                            CopyContent::Metadata(props) => ("", props),
                        };

                        let content = items
                            .map(|(_, song)| <Song as DirStackItem>::format(song, format, sep, ctx))
                            .join("\n");

                        Clipboard::from(content).write_with_status();
                    }
                    CommonAction::CopyToClipboard { kind: CopyContentsKind::Modal(opts) } => {
                        let column_formats = self.column_formats.clone();

                        let items = self.items(false).map(|(_, b)| b.clone()).collect_vec();
                        let all_items = if opts.iter().any(|opt| opt.1.all) {
                            self.items(true).map(|(_, b)| b.clone()).collect_vec()
                        } else {
                            Vec::new()
                        };

                        let modal = create_copy_to_clipboard_modal(
                            &opts,
                            column_formats,
                            items,
                            all_items,
                            " ",
                            "",
                            ctx,
                        );

                        modal!(ctx, modal);
                    }
                    CommonAction::Close if !self.queue.marked().is_empty() => {
                        self.queue.marked_mut().clear();
                        ctx.render()?;
                    }
                    CommonAction::AddOptions { kind: AddKind::Action(options) } => {
                        let (enqueue, _hovered_song_idx) = self.enqueue_items(options.all);

                        if !enqueue.is_empty() {
                            Client::resolve_and_enqueue(
                                ctx,
                                enqueue,
                                options.position,
                                AutoplayKind::None,
                                None,
                                None,
                            );
                            self.queue.marked_mut().clear();
                        }
                    }
                    CommonAction::AddOptions { kind: AddKind::Modal(items) } => {
                        let opts = items
                            .into_iter()
                            .map(|(label, mut opts)| {
                                opts.autoplay = AutoplayKind::None;
                                let (enqueue, hovered_song_idx) = self.enqueue_items(opts.all);
                                (label, opts, (enqueue, hovered_song_idx))
                            })
                            .collect_vec();

                        modal!(ctx, create_add_modal(opts, ctx));
                        self.queue.marked_mut().clear();
                    }
                    CommonAction::ShowInfo => {
                        if let Some(selected_song) = self.queue.selected() {
                            modal!(
                                ctx,
                                InfoListModal::builder()
                                    .items(SongCtx(selected_song, ctx))
                                    .title("Song info")
                                    .column_widths(&[30, 70])
                                    .build()
                            );
                        } else {
                            status_error!("No song selected");
                        }
                    }
                    CommonAction::Delete => {}
                    CommonAction::Rename => {}
                    CommonAction::Close => {}
                    CommonAction::FocusInput => {}
                    CommonAction::Confirm => {} // queue has its own binding for
                    // play
                    CommonAction::PaneDown => {}
                    CommonAction::PaneUp => {}
                    CommonAction::PaneRight => {}
                    CommonAction::PaneLeft => {}
                    CommonAction::ContextMenu => {
                        self.open_context_menu(ctx);
                    }
                    CommonAction::Rate {
                        kind: RateKind::Value(value),
                        current: false,
                        min_rating: _,
                        max_rating: _,
                    } => {
                        let items = self.enqueue_items(false).0;
                        ctx.command(move |_, client| {
                            client.set_sticker_multiple(
                                RATING_STICKER,
                                value.to_string(),
                                items,
                            )?;
                            Ok(())
                        });
                    }
                    CommonAction::Rate {
                        kind: RateKind::ClearRating(),
                        current: false,
                        min_rating: _,
                        max_rating: _,
                    } => {
                        let items = self.enqueue_items(false).0;
                        ctx.command(move |_, client| {
                            client.delete_sticker_multiple(RATING_STICKER, items)?;
                            Ok(())
                        });
                    }
                    CommonAction::Rate {
                        kind: RateKind::Modal { values, custom, like },
                        current: false,
                        min_rating,
                        max_rating,
                    } => {
                        let items = self.enqueue_items(false).0;
                        modal!(
                            ctx,
                            create_rating_modal(
                                items,
                                values.as_slice(),
                                min_rating,
                                max_rating,
                                custom,
                                like,
                                ctx
                            )
                        );
                    }
                    CommonAction::Rate { kind: RateKind::Like(), current: false, .. } => {
                        let items = self.enqueue_items(false).0;
                        ctx.command(move |_, client| {
                            client.set_sticker_multiple(LIKE_STICKER, "2".to_string(), items)?;
                            Ok(())
                        });
                    }
                    CommonAction::Rate { kind: RateKind::Neutral(), current: false, .. } => {
                        let items = self.enqueue_items(false).0;
                        ctx.command(move |_, client| {
                            client.set_sticker_multiple(LIKE_STICKER, "1".to_string(), items)?;
                            Ok(())
                        });
                    }
                    CommonAction::Rate { kind: RateKind::Dislike(), current: false, .. } => {
                        let items = self.enqueue_items(false).0;
                        ctx.command(move |_, client| {
                            client.set_sticker_multiple(LIKE_STICKER, "0".to_string(), items)?;
                            Ok(())
                        });
                    }
                    CommonAction::Rate { kind: _, current: true, min_rating: _, max_rating: _ } => {
                        event.abandon();
                    }
                    CommonAction::Save { kind: _, current: true } => {
                        event.abandon();
                    }
                    CommonAction::Save {
                        kind: SaveKind::Playlist { name, all, duplicates_strategy },
                        current: false,
                    } => {
                        let song_paths: Vec<String> =
                            self.items(all).map(|(_, song)| song.file.clone()).collect();
                        if song_paths.is_empty() {
                            status_warn!("No songs selected to save");
                            return Ok(());
                        }

                        add_to_playlist_or_show_modal(name, song_paths, duplicates_strategy, ctx);
                    }
                    CommonAction::Save {
                        kind: SaveKind::Modal { all, duplicates_strategy },
                        current: false,
                    } => {
                        let song_paths: Vec<String> =
                            self.items(all).map(|(_, song)| song.file.clone()).collect();
                        if song_paths.is_empty() {
                            status_warn!("No songs selected to save");
                            return Ok(());
                        }
                        let modal = create_save_modal(song_paths, None, duplicates_strategy, ctx)?;
                        modal!(ctx, modal);
                    }
                    CommonAction::DeleteFromPlaylist {
                        kind: DeleteKind::Playlist { name, all, confirmation },
                    } => {
                        let song_paths: HashSet<String> =
                            self.items(all).map(|(_, song)| song.file.clone()).collect();
                        if song_paths.is_empty() {
                            status_warn!("No songs selected to delete");
                            return Ok(());
                        }

                        delete_from_playlist_or_show_confirmation(
                            name,
                            &song_paths,
                            confirmation,
                            ctx,
                        )?;
                    }
                    CommonAction::DeleteFromPlaylist {
                        kind: DeleteKind::Modal { all, confirmation },
                    } => {
                        let song_paths: HashSet<String> =
                            self.items(all).map(|(_, song)| song.file.clone()).collect();
                        if song_paths.is_empty() {
                            status_warn!("No songs selected to delete");
                            return Ok(());
                        }

                        let modal = create_delete_modal(song_paths, confirmation, ctx)?;
                        modal!(ctx, modal);
                    }
                    CommonAction::JumpToCurrent { .. } => {
                        event.abandon();
                    }
                }
            }
        } else if let Some(action) = event.claim_global() {
            match action {
                GlobalAction::ExternalCommand { command, prompt, .. } => {
                    let songs =
                        create_env(ctx, self.items(false).map(|(_, song)| song.file.as_str()));
                    if *prompt {
                        let command = command.clone();
                        modal!(
                            ctx,
                            InputModal::new(ctx).title("Enter arguments").on_confirm(
                                move |_ctx, value| {
                                    let args = args::split_command_line(value)?;
                                    run_external(command, args, true, songs);
                                    Ok(())
                                },
                            )
                        );
                    } else {
                        run_external(command.clone(), Vec::new(), false, songs);
                    }
                }
                _ => {
                    event.abandon();
                }
            }
        }

        self.highlight_enabled = true;

        self.highlight_timeout(ctx);

        Ok(())
    }
}

impl QueuePane {
    fn scrollbar_area(&self) -> Option<Rect> {
        let area = self.areas[Areas::Scrollbar];
        if area.width > 0 { Some(area) } else { None }
    }
}

#[derive(Default)]
struct QueueRow {
    cell_style: Option<Style>,
    cursor_style: Option<Style>,
    underlined: bool,
}

impl QueueRow {
    fn into_row<'a>(self, cells: impl Iterator<Item = Line<'a>>) -> Row<'a> {
        let mut row_style = Style::default();

        if let Some(style) = self.cell_style {
            row_style = row_style.patch(style);
        }

        if let Some(cursor) = self.cursor_style {
            row_style = row_style.patch(cursor);
        }

        if self.underlined {
            row_style = row_style.underlined();
        }

        let row = Row::new(
            cells
                .map(|mut line| {
                    if let Some(style) = self.cell_style {
                        line.style = line.style.patch(style);
                        for span in &mut line.spans {
                            span.style = span.style.patch(style);
                        }
                    }
                    if let Some(cursor) = self.cursor_style {
                        line.style = line.style.patch(cursor);
                        for span in &mut line.spans {
                            span.style = span.style.patch(cursor);
                        }
                    }
                    line
                })
                .collect::<Vec<_>>(),
        );

        row.style(row_style)
    }
}
