use std::collections::{HashMap, HashSet};

use anyhow::Result;
use enum_map::EnumMap;
use itertools::Itertools;
use ratatui::{prelude::Rect, widgets::ListState};
use rmpc_mpd::{client::Client, commands::Song, mpd_client::MpdClient};

use crate::{
    MpdQueryResult,
    config::keys::{
        CommonAction,
        GlobalAction,
        actions::{
            AddKind,
            AutoplayKind,
            CopyContent,
            CopyContentsKind,
            DeleteKind,
            Position,
            RateKind,
            SaveKind,
        },
    },
    ctx::{Ctx, LIKE_STICKER, RATING_STICKER},
    shared::{
        args,
        clipboard::Clipboard,
        keys::ActionEvent,
        macros::{modal, status_info, status_warn},
        mouse_event::{MouseEvent, MouseEventKind, calculate_scrollbar_position},
        mpd_client_ext::{Enqueue, MpdClientExt, MpdDelete},
        mpd_query::EXTERNAL_COMMAND,
    },
    ui::{
        dirstack::{DirStack, DirStackItem, Path, WalkDirStackItem},
        input::InputResultEvent,
        modals::{
            confirm_modal::{Action, ConfirmModal},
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
        panes::{Pane, SongJumpResult},
        widgets::browser::BrowserArea,
    },
};

#[derive(Debug, Clone, Copy)]
pub enum MoveDirection {
    Up,
    Down,
}

#[allow(unused)]
pub(in crate::ui) trait BrowserPane<T>: Pane
where
    T: DirStackItem + std::fmt::Debug + Clone + Send + Sync + 'static,
{
    fn stack(&self) -> &DirStack<T, ListState>;
    fn stack_mut(&mut self) -> &mut DirStack<T, ListState>;

    fn get_song_path(&mut self, song: &Song, ctx: &Ctx) -> Result<Option<Path>> {
        Ok(None)
    }

    fn jump_to_song(&mut self, song: &Song, ctx: &Ctx) -> Result<SongJumpResult> {
        let found = self.get_song_path(song, ctx)?.is_some_and(|path| {
            let stack = self.stack_mut();
            let already_selected = stack
                .current()
                .selected()
                .is_some_and(|item| stack.path().join(item.as_path()) == path);
            let scrolloff = if already_selected { usize::MAX } else { ctx.config.scrolloff };
            stack.select_path(&path, scrolloff)
        });
        self.fetch_data_internal(ctx)?;
        Ok(if found { SongJumpResult::Found } else { SongJumpResult::NotFound })
    }

    fn browser_areas(&self) -> EnumMap<BrowserArea, Rect>;
    fn scrollbar_area(&self) -> Option<Rect> {
        let areas = self.browser_areas();
        let scrollbar = areas[BrowserArea::Scrollbar];
        if scrollbar.width > 0 { Some(scrollbar) } else { None }
    }
    fn open(&mut self, autoplay: bool, ctx: &Ctx) -> Result<()> {
        let Some(selected) = self.stack().current().selected() else {
            log::error!("Failed to move deeper inside dir. Current value is None");
            return Ok(());
        };

        if selected.is_file() {
            let (items, hovered_song_idx) = self.enqueue(
                self.stack()
                    .current()
                    .items
                    .iter()
                    // Only add songs here in case the directory contains combination of
                    // directories, playlists and songs to be able to use autoplay from the
                    // hovered song properly.
                    .filter(|item| item.is_file()),
            );
            if !items.is_empty() {
                let (position, autoplay) = if autoplay {
                    (Position::Replace, AutoplayKind::Hovered)
                } else {
                    (Position::EndOfQueue, AutoplayKind::None)
                };

                Client::resolve_and_enqueue(ctx, items, position, autoplay, None, hovered_song_idx);
            }
        } else {
            self.stack_mut().enter();
            ctx.render()?;
        }

        Ok(())
    }
    fn list_songs_in_item(
        &self,
        item: T,
    ) -> impl FnOnce(&mut Client<'_>) -> Result<Vec<Song>> + Send + Sync + Clone + 'static;

    fn list_songs_in_items(
        &self,
        all: bool,
    ) -> impl FnOnce(&mut Client<'_>) -> Result<Vec<Song>> + Send + Sync + Clone + 'static {
        let list_songs_fns =
            self.items(all).map(|(_, item)| self.list_songs_in_item(item.to_owned())).collect_vec();
        |client| {
            let song_paths: Vec<_> = list_songs_fns
                .into_iter()
                .map(|cb| -> Result<_> { cb(client) })
                .collect::<Result<Vec<Vec<_>>>>()?
                .into_iter()
                .flatten()
                .collect();

            Ok(song_paths)
        }
    }
    fn fetch_data(&self, selected: &T, ctx: &Ctx) -> Result<()>;
    fn fetch_data_internal(&mut self, ctx: &Ctx) -> Result<()> {
        // Only attempt to fetch for empty directories
        if self.stack().next_dir_items().is_none_or(|d| d.is_empty())
            && let Some(selected) = self.stack().current().selected()
            && !selected.is_file()
        {
            self.fetch_data(selected, ctx)
        } else {
            Ok(())
        }
    }
    fn enqueue<'a>(&self, items: impl Iterator<Item = &'a T>) -> (Vec<Enqueue>, Option<usize>) {
        let path = self.stack().path();
        let hovered = self.stack().current().selected();
        let (items, idx) = items
            .flat_map(|item| item.walk(self.stack(), path.clone()))
            .enumerate()
            .fold((Vec::new(), None), |mut acc, (idx, item)| {
                let filename = item.as_path().to_owned();
                if let Some(hovered) = hovered
                    && hovered.is_file()
                    && hovered.as_path() == filename
                {
                    acc.1 = Some(idx);
                }
                acc.0.push(Enqueue::File { path: filename });

                acc
            });

        (items, idx)
    }
    // Panes that enqueue directories override this to expand them into their
    // songs, ordered the way the pane displays them. Others pass through.
    fn resolve_enqueue(&self, items: Vec<Enqueue>, _ctx: &Ctx) -> Result<Vec<Enqueue>> {
        Ok(items)
    }
    fn show_info(&self, item: &T, ctx: &Ctx) -> Result<()> {
        Ok(())
    }

    fn initial_playlist_name(&self, all: bool, ctx: &Ctx) -> Option<String> {
        if all {
            return self.stack().previous()?.selected().map(|dir| dir.format(&[], "", ctx));
        }

        if !self.stack().current().marked().is_empty() {
            None
        } else if let Some(selected) = self.stack().current().selected()
            && !selected.is_file()
        {
            Some(selected.format(&[], "", ctx))
        } else {
            None
        }
    }

    fn delete<'a>(&self, item: impl Iterator<Item = (usize, &'a T)>) -> Vec<MpdDelete> {
        Vec::new()
    }

    fn can_rename(&self, item: &T) -> bool {
        false
    }
    fn rename(item: &T, ctx: &Ctx) -> Result<()> {
        Ok(())
    }
    fn move_selected(&mut self, direction: MoveDirection, ctx: &Ctx) -> Result<()> {
        Ok(())
    }

    fn exit_visual(&mut self, ctx: &Ctx) -> Result<()> {
        self.stack_mut().exit_visual();
        ctx.input.normal_mode();
        Ok(())
    }

    fn handle_visual_mode(&mut self, event: &mut ActionEvent, ctx: &mut Ctx) -> Result<()> {
        if let Some(action) = event.claim_common()
            && !self.stack_mut().navigate(action, ctx.config.scrolloff, ctx.config.wrap_navigation)
        {
            match action {
                CommonAction::ToggleVisual | CommonAction::Close => {
                    self.stack_mut().exit_visual();
                    ctx.input.normal_mode();
                }
                CommonAction::AddOptions { kind: AddKind::Action(options) } => {
                    self.stack_mut().exit_visual();
                    ctx.input.normal_mode();
                    let (enqueue, hovered_idx) = self.enqueue_items(options.all);
                    let enqueue = if options.preserve_order {
                        self.resolve_enqueue(enqueue, ctx)?
                    } else {
                        enqueue
                    };
                    if !enqueue.is_empty() {
                        let queue_len = ctx.queue.len();
                        let current_song_idx = ctx.current_song_index();

                        Client::resolve_and_enqueue(
                            ctx,
                            enqueue,
                            options.position,
                            options.autoplay,
                            current_song_idx,
                            hovered_idx,
                        );
                    }
                }
                CommonAction::AddOptions { kind: AddKind::Modal(items) } => {
                    self.stack_mut().exit_visual();
                    ctx.input.normal_mode();
                    // Options that share `all` and `preserve_order` resolve to
                    // the same items, so resolve once per combination instead
                    // of once per option.
                    let mut resolved: HashMap<(bool, bool), (Vec<Enqueue>, Option<usize>)> =
                        HashMap::new();
                    let mut opts = Vec::with_capacity(items.len());
                    for (label, options) in items {
                        let key = (options.all, options.preserve_order);
                        let enqueue = if let Some(enqueue) = resolved.get(&key) {
                            enqueue.clone()
                        } else {
                            let (enqueue, hovered_idx) = self.enqueue_items(options.all);
                            let enqueue = if options.preserve_order {
                                self.resolve_enqueue(enqueue, ctx)?
                            } else {
                                enqueue
                            };
                            let enqueue = (enqueue, hovered_idx);
                            resolved.insert(key, enqueue.clone());
                            enqueue
                        };
                        opts.push((label.clone(), *options, enqueue));
                    }

                    modal!(ctx, create_add_modal(opts, ctx));
                }
                _ => {}
            }
        }
        ctx.render()?;
        Ok(())
    }

    fn handle_insert_mode(&mut self, kind: InputResultEvent, ctx: &mut Ctx) -> Result<()> {
        let song_format = ctx.config.theme.browser_song_format.0.as_slice();
        let config = &ctx.config;
        match kind {
            InputResultEvent::Push => {
                self.stack_mut().current_mut().jump_first_matching(song_format, ctx);
                self.stack_mut().current_mut().recalculate_matched_items(song_format, ctx);
                self.fetch_data_internal(ctx);
            }
            InputResultEvent::Pop => {
                self.stack_mut().current_mut().recalculate_matched_items(song_format, ctx);
            }
            InputResultEvent::Confirm => {}
            InputResultEvent::NoChange => {}
            InputResultEvent::Cancel => {
                self.stack_mut().current_mut().set_filter_active(false);
                ctx.input.clear_buffer(self.stack().current().filter_buffer_id);
                self.fetch_data_internal(ctx);
            }
        }
        ctx.render()?;
        Ok(())
    }

    fn handle_global_action(&mut self, event: &mut ActionEvent, ctx: &Ctx) -> Result<()> {
        let Some(action) = event.claim_global() else {
            return Ok(());
        };

        let config = &ctx.config;
        match &action {
            GlobalAction::ExternalCommand { command, prompt, .. } => {
                let list_songs = self.list_songs_in_items(false);
                let command = std::sync::Arc::clone(command);
                if *prompt {
                    let command = command.clone();
                    modal!(
                        ctx,
                        InputModal::new(ctx).title("Enter arguments").on_confirm(|ctx, value| {
                            let args = args::split_command_line(value)?;
                            ctx.query().id(EXTERNAL_COMMAND).query(move |client| {
                                let songs = (list_songs)(client)?;
                                Ok(MpdQueryResult::ExternalCommand(command, args, true, songs))
                            });
                            Ok(())
                        },)
                    );
                } else {
                    ctx.query().id(EXTERNAL_COMMAND).query(move |client| {
                        let songs = (list_songs)(client)?;
                        Ok(MpdQueryResult::ExternalCommand(command, Vec::new(), false, songs))
                    });
                }
            }
            _ => {
                event.abandon();
            }
        }

        Ok(())
    }

    /// checks if a mouse click is on the scrollbar area and also handles
    /// scrollbar interactions
    fn handle_scrollbar_interaction(&mut self, event: MouseEvent, ctx: &Ctx) -> Result<bool> {
        let areas = self.browser_areas();
        let Some(scrollbar_area) = self.scrollbar_area() else {
            return Ok(false);
        };

        if !matches!(event.kind, MouseEventKind::LeftClick | MouseEventKind::Drag { .. }) {
            return Ok(false);
        }

        if let Some(perc) = calculate_scrollbar_position(event, scrollbar_area) {
            let current = self.stack_mut().current_mut().selected_with_idx().map(|(i, _)| i);
            self.stack_mut().current_mut().scroll_to(perc, ctx.config.scrolloff);
            if current != self.stack().current().selected_with_idx().map(|(i, _)| i) {
                self.fetch_data_internal(ctx);
            }
            ctx.render()?;
            return Ok(true);
        }

        Ok(false)
    }

    fn handle_mouse_action(&mut self, event: MouseEvent, ctx: &Ctx) -> Result<()> {
        if self.handle_scrollbar_interaction(event, ctx)? {
            return Ok(());
        }

        let areas = self.browser_areas();
        let prev_area = areas[BrowserArea::Previous];
        let current_area = areas[BrowserArea::Current];
        let preview_area = areas[BrowserArea::Preview];

        let position = event.into();
        match event.kind {
            MouseEventKind::LeftClick | MouseEventKind::DoubleClick
                if prev_area.contains(position) =>
            {
                let clicked_row: usize = event.y.saturating_sub(prev_area.y).into();
                if let Some(prev_stack) = self.stack_mut().previous_mut() {
                    if let Some(idx_to_select) = prev_stack.state.get_at_rendered_row(clicked_row) {
                        prev_stack.select_idx(idx_to_select, ctx.config.scrolloff);
                    }
                    self.stack_mut().leave();
                    self.fetch_data_internal(ctx);
                }
            }
            MouseEventKind::DoubleClick if current_area.contains(position) => {
                let clicked_row: usize = event.y.saturating_sub(current_area.y).into();

                if let Some(idx_to_select) =
                    self.stack().current().state.get_at_rendered_row(clicked_row)
                {
                    self.open(false, ctx)?;
                    self.fetch_data_internal(ctx);
                }
            }
            MouseEventKind::MiddleClick if current_area.contains(position) => {
                let clicked_row: usize = event.y.saturating_sub(current_area.y).into();

                if let Some(idx_to_select) =
                    self.stack().current().state.get_at_rendered_row(clicked_row)
                {
                    self.stack_mut().current_mut().select_idx(idx_to_select, ctx.config.scrolloff);
                    if let Some(item) = self.stack().current().selected() {
                        let (items, _) = self.enqueue(std::iter::once(item));
                        let items = self.resolve_enqueue(items, ctx)?;
                        if !items.is_empty() {
                            ctx.command(move |tx, client| {
                                client.enqueue_multiple(tx, items, None, None, false)?;
                                Ok(())
                            });
                        }
                    }

                    self.fetch_data_internal(ctx);
                }
            }
            MouseEventKind::LeftClick if current_area.contains(position) => {
                let clicked_row: usize = event.y.saturating_sub(current_area.y).into();

                if let Some(idx_to_select) =
                    self.stack().current().state.get_at_rendered_row(clicked_row)
                {
                    self.stack_mut().current_mut().select_idx(idx_to_select, ctx.config.scrolloff);
                    self.fetch_data_internal(ctx);
                }
            }
            MouseEventKind::LeftClick | MouseEventKind::DoubleClick
                if preview_area.contains(position) =>
            {
                let clicked_row: usize = event.y.saturating_sub(preview_area.y).into();
                // Offset does not need to be accounted for since it is always
                // scrolled all the way to the top when going
                // deeper
                let idx_to_select = self.stack().next_dir_items().and_then(|preview| {
                    if clicked_row < preview.len() { Some(clicked_row) } else { None }
                });

                self.open(false, ctx)?;
                self.stack_mut().current_mut().select_idx(idx_to_select.unwrap_or_default(), 0);

                self.fetch_data_internal(ctx);
            }
            MouseEventKind::ScrollUp if current_area.contains(position) => {
                self.stack_mut()
                    .current_mut()
                    .scroll_up(ctx.config.scroll_amount, ctx.config.scrolloff);
                self.fetch_data_internal(ctx);
                ctx.render()?;
            }
            MouseEventKind::ScrollDown if current_area.contains(position) => {
                self.stack_mut()
                    .current_mut()
                    .scroll_down(ctx.config.scroll_amount, ctx.config.scrolloff);
                self.fetch_data_internal(ctx);
                ctx.render()?;
            }
            MouseEventKind::RightClick => {
                let clicked_row: usize = event.y.saturating_sub(current_area.y).into();

                if let Some(idx_to_select) =
                    self.stack().current().state.get_at_rendered_row(clicked_row)
                {
                    self.stack_mut().current_mut().select_idx(idx_to_select, ctx.config.scrolloff);
                    self.fetch_data_internal(ctx);
                }

                self.open_context_menu(ctx)?;
            }
            MouseEventKind::Drag { .. } => {}
            _ => {}
        }

        Ok(())
    }

    fn handle_common_action(&mut self, event: &mut ActionEvent, ctx: &Ctx) -> Result<()> {
        let Some(action) = event.claim_common() else {
            return Ok(());
        };
        let config = &ctx.config;

        if self.stack_mut().current_mut().navigate(action, config.scrolloff, config.wrap_navigation)
        {
            self.fetch_data_internal(ctx);
            ctx.render()?;
            return Ok(());
        }

        match action.to_owned() {
            // navigation handled by Dir::navigate
            CommonAction::Up
            | CommonAction::Down
            | CommonAction::UpHalf
            | CommonAction::DownHalf
            | CommonAction::PageUp
            | CommonAction::PageDown
            | CommonAction::Top
            | CommonAction::Bottom => {}
            CommonAction::MoveUp => {
                self.move_selected(MoveDirection::Up, ctx);
            }
            CommonAction::MoveDown => {
                self.move_selected(MoveDirection::Down, ctx);
            }
            CommonAction::ScrollFocusedToTop => {
                self.stack_mut().current_mut().scroll_focused_to_top(ctx.config.scrolloff);
                self.fetch_data_internal(ctx);
                ctx.render()?;
            }
            CommonAction::ScrollFocusedToMiddle => {
                self.stack_mut().current_mut().scroll_focused_to_middle(ctx.config.scrolloff);
                self.fetch_data_internal(ctx);
                ctx.render()?;
            }
            CommonAction::ScrollFocusedToBottom => {
                self.stack_mut().current_mut().scroll_focused_to_bottom(ctx.config.scrolloff);
                self.fetch_data_internal(ctx);
                ctx.render()?;
            }
            CommonAction::Right => {
                self.open(false, ctx)?;
                self.fetch_data_internal(ctx);
                ctx.render()?;
            }
            CommonAction::Left => {
                self.stack_mut().leave();
                self.fetch_data_internal(ctx);
                ctx.render()?;
            }
            CommonAction::EnterSearch => {
                ctx.input.insert_mode(self.stack().current().filter_buffer_id);
                ctx.input.clear_buffer(self.stack().current().filter_buffer_id);
                self.stack_mut().current_mut().set_filter_active(true);
                ctx.render()?;
            }
            CommonAction::NextResult => {
                self.stack_mut()
                    .current_mut()
                    .jump_next_matching(ctx.config.theme.browser_song_format.0.as_slice(), ctx);
                self.fetch_data_internal(ctx);
                ctx.render()?;
            }
            CommonAction::PreviousResult => {
                self.stack_mut()
                    .current_mut()
                    .jump_previous_matching(ctx.config.theme.browser_song_format.0.as_slice(), ctx);
                self.fetch_data_internal(ctx);
                ctx.render()?;
            }
            CommonAction::InvertSelection => {
                self.stack_mut().current_mut().invert_marked();

                ctx.render()?;
            }
            CommonAction::Select => {
                self.stack_mut().current_mut().toggle_mark_selected();
                self.stack_mut()
                    .current_mut()
                    .next(ctx.config.scrolloff, ctx.config.wrap_navigation);
                self.fetch_data_internal(ctx);
                ctx.render()?;
            }
            CommonAction::ToggleVisual => {
                if !self.stack_mut().visual_is_active() {
                    self.stack_mut().enter_visual();
                    ctx.input.visual_mode();
                }
            }
            CommonAction::CopyToClipboard { kind: CopyContentsKind::Content(content) } => {
                let items = self.items(content.all);
                let format = match &content.content {
                    CopyContent::DisplayedValue => {
                        ctx.config.theme.browser_song_format.0.as_slice()
                    }
                    CopyContent::Metadata(props) => props,
                };

                let content = items.map(|(_, item)| item.format(format, "", ctx)).join("\n");

                Clipboard::from(content).write_with_status();
            }
            CommonAction::CopyToClipboard { kind: CopyContentsKind::Modal(opts) } => {
                let items = self.items(false).map(|(_, b)| b.clone()).collect_vec();
                let all_items = if opts.iter().any(|opt| opt.1.all) {
                    self.items(true).map(|(_, b)| b.clone()).collect_vec()
                } else {
                    Vec::new()
                };

                let modal = create_copy_to_clipboard_modal(
                    &opts,
                    ctx.config.theme.browser_song_format.0.clone(),
                    items,
                    all_items,
                    "",
                    "",
                    ctx,
                );

                modal!(ctx, modal);
            }
            CommonAction::Close if !self.stack().current().marked().is_empty() => {
                self.stack_mut().current_mut().marked_mut().clear();
                ctx.render()?;
            }
            CommonAction::Delete => {
                let items = self.delete_items(false);
                if !items.is_empty() {
                    let len = items.len();
                    modal!(
                        ctx,
                        ConfirmModal::builder()
                            .ctx(ctx)
                            .message(vec![
                                format!("Are you sure you want to delete {} items?", len),
                                "This action cannot be undone.".into()
                            ])
                            .action(Action::Single {
                                confirm_label: Some("Delete"),
                                cancel_label: None,
                                on_confirm: Box::new(move |ctx| {
                                    ctx.command(move |_, client| {
                                        client.delete_multiple(items)?;
                                        Ok(())
                                    });
                                    status_info!("Deleted {} items", len);
                                    Ok(())
                                }),
                            })
                            .size((45, 6))
                            .build()
                    );
                    self.stack_mut().current_mut().marked_mut().clear();
                }
            }
            CommonAction::Rename => {
                if let Some(item) = self.stack().current().selected() {
                    Self::rename(item, ctx);
                }
            }
            CommonAction::FocusInput => {}
            CommonAction::Close => {}
            CommonAction::Confirm if self.stack().current().marked().is_empty() => {
                self.open(true, ctx)?;
                self.fetch_data_internal(ctx)?;
                ctx.render()?;
            }
            CommonAction::ShowInfo => {
                if let Some(item) = self.stack().current().selected() {
                    self.show_info(item, ctx);
                }
            }
            CommonAction::Confirm => {}
            CommonAction::PaneDown => {}
            CommonAction::PaneUp => {}
            CommonAction::PaneRight => {}
            CommonAction::PaneLeft => {}
            CommonAction::AddOptions { kind: AddKind::Action(options) } => {
                let (enqueue, hovered_idx) = self.enqueue_items(options.all);
                let enqueue = if options.preserve_order {
                    self.resolve_enqueue(enqueue, ctx)?
                } else {
                    enqueue
                };
                if !enqueue.is_empty() {
                    let queue_len = ctx.queue.len();
                    let current_song_idx = ctx.current_song_index();

                    Client::resolve_and_enqueue(
                        ctx,
                        enqueue,
                        options.position,
                        options.autoplay,
                        current_song_idx,
                        hovered_idx,
                    );
                }
            }
            CommonAction::AddOptions { kind: AddKind::Modal(items) } => {
                // Options that share `all` and `preserve_order` resolve to the
                // same items, so resolve once per combination instead of once
                // per option.
                let mut resolved: HashMap<(bool, bool), (Vec<Enqueue>, Option<usize>)> =
                    HashMap::new();
                let mut opts = Vec::with_capacity(items.len());
                for (label, options) in items {
                    let key = (options.all, options.preserve_order);
                    let enqueue = if let Some(enqueue) = resolved.get(&key) {
                        enqueue.clone()
                    } else {
                        let (enqueue, hovered_idx) = self.enqueue_items(options.all);
                        let enqueue = if options.preserve_order {
                            self.resolve_enqueue(enqueue, ctx)?
                        } else {
                            enqueue
                        };
                        let enqueue = (enqueue, hovered_idx);
                        resolved.insert(key, enqueue.clone());
                        enqueue
                    };
                    opts.push((label, options, enqueue));
                }

                modal!(ctx, create_add_modal(opts, ctx));
            }
            CommonAction::ContextMenu => {
                self.open_context_menu(ctx)?;
            }
            CommonAction::Rate {
                kind: RateKind::Value(value),
                current: false,
                min_rating: _,
                max_rating: _,
            } => {
                let items = self.enqueue(self.items(false).map(|(_, i)| i)).0;
                ctx.command(move |_, client| {
                    client.set_sticker_multiple(RATING_STICKER, value.to_string(), items)?;
                    Ok(())
                });
            }
            CommonAction::Rate {
                kind: RateKind::ClearRating(),
                current: false,
                min_rating: _,
                max_rating: _,
            } => {
                let items = self.enqueue(self.items(false).map(|(_, i)| i)).0;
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
                let items = self.enqueue(self.items(false).map(|(_, i)| i)).0;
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
                let items = self.enqueue(self.items(false).map(|(_, i)| i)).0;
                ctx.command(move |_, client| {
                    client.set_sticker_multiple(LIKE_STICKER, "2".to_string(), items)?;
                    Ok(())
                });
            }
            CommonAction::Rate { kind: RateKind::Neutral(), current: false, .. } => {
                let items = self.enqueue(self.items(false).map(|(_, i)| i)).0;
                ctx.command(move |_, client| {
                    client.set_sticker_multiple(LIKE_STICKER, "1".to_string(), items)?;
                    Ok(())
                });
            }
            CommonAction::Rate { kind: RateKind::Dislike(), current: false, .. } => {
                let items = self.enqueue(self.items(false).map(|(_, i)| i)).0;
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
                let list_songs = self.list_songs_in_items(all);
                let all_songs: Vec<_> = ctx.query_sync(move |client| {
                    Ok(list_songs(client)?.into_iter().map(|s| s.file).collect())
                })?;

                if all_songs.is_empty() {
                    status_warn!("No songs selected to save");
                    return Ok(());
                }

                add_to_playlist_or_show_modal(name, all_songs, duplicates_strategy, ctx);
            }
            CommonAction::Save {
                kind: SaveKind::Modal { all, duplicates_strategy },
                current: false,
            } => {
                let list_songs = self.list_songs_in_items(all);
                let song_paths: Vec<_> = ctx.query_sync(move |client| {
                    Ok(list_songs(client)?.into_iter().map(|s| s.file).collect())
                })?;

                if song_paths.is_empty() {
                    status_warn!("No songs selected to save");
                    return Ok(());
                }

                let modal = create_save_modal(
                    song_paths,
                    self.initial_playlist_name(all, ctx),
                    duplicates_strategy,
                    ctx,
                )?;
                modal!(ctx, modal);
            }
            CommonAction::DeleteFromPlaylist {
                kind: DeleteKind::Playlist { name, all, confirmation },
            } => {
                let list_songs = self.list_songs_in_items(all);
                let song_paths: HashSet<_> = ctx.query_sync(move |client| {
                    Ok(list_songs(client)?.into_iter().map(|s| s.file).collect())
                })?;

                if song_paths.is_empty() {
                    status_warn!("No songs selected to delete");
                    return Ok(());
                }

                delete_from_playlist_or_show_confirmation(name, &song_paths, confirmation, ctx)?;
            }
            CommonAction::DeleteFromPlaylist { kind: DeleteKind::Modal { all, confirmation } } => {
                let list_songs = self.list_songs_in_items(all);
                let song_paths: HashSet<_> = ctx.query_sync(move |client| {
                    Ok(list_songs(client)?.into_iter().map(|s| s.file).collect())
                })?;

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

        Ok(())
    }

    fn items<'a>(&'a self, all: bool) -> Box<dyn Iterator<Item = (usize, &'a T)> + 'a> {
        if all {
            Box::new(self.stack().current().items.iter().enumerate())
        } else if self.stack().current().marked().is_empty() {
            if let Some((idx, item)) = self.stack().current().selected_with_idx() {
                Box::new(std::iter::once((idx, item)))
            } else {
                Box::new(std::iter::empty::<(usize, &T)>())
            }
        } else {
            Box::new(
                self.stack()
                    .current()
                    .marked()
                    .iter()
                    .map(|idx| (*idx, &self.stack().current().items[*idx])),
            )
        }
    }

    fn delete_items(&self, all: bool) -> Vec<MpdDelete> {
        self.delete(self.items(all))
    }

    /// If `all` is true, returns `Enqueue` for all items in the current stack
    /// dir. Otherwise returns `Enqueue` for the currently hovered item if no
    /// items are marked or a list of `Enqueue` for all marked items.
    fn enqueue_items(&self, all: bool) -> (Vec<Enqueue>, Option<usize>) {
        self.enqueue(self.items(all).map(|(_, item)| item))
    }

    fn open_context_menu(&mut self, ctx: &Ctx) -> Result<()> {
        let list_songs_in_items = self
            .items(false)
            .map(|(_, item)| self.list_songs_in_item(item.to_owned()))
            .collect_vec();
        let (current_items, _) = self.enqueue_items(false);
        let current_items = self.resolve_enqueue(current_items, ctx)?;

        let modal = MenuModal::new(ctx)
            .list_section(ctx, |mut section| {
                if !current_items.is_empty() {
                    let cloned_items = current_items.clone();
                    section.add_item("Add to queue", move |ctx| {
                        ctx.command(move |tx, client| {
                            client.enqueue_multiple(tx, cloned_items, None, None, false)?;
                            Ok(())
                        });
                        Ok(())
                    });
                    let cloned_items = current_items.clone();
                    section.add_item("Replace queue", move |ctx| {
                        ctx.command(move |tx, client| {
                            client.enqueue_multiple(tx, cloned_items, None, None, true)?;
                            Ok(())
                        });
                        Ok(())
                    });
                }

                let songs_in_items_clone = list_songs_in_items.clone();
                let initial_playlist_name = self.initial_playlist_name(false, ctx);
                section.add_item("Create playlist", move |ctx| {
                    modal!(
                        ctx,
                        InputModal::new(ctx)
                            .title("Create new playlist")
                            .confirm_label("Save")
                            .input_label("Playlist name:")
                            .initial_value(initial_playlist_name.unwrap_or_default())
                            .on_confirm(move |ctx, value| {
                                let value = value.to_owned();
                                ctx.command(move |_, client| {
                                    let items: Vec<_> = songs_in_items_clone
                                        .into_iter()
                                        .map(|cb| -> Result<_> { cb(client) })
                                        .collect::<Result<Vec<Vec<_>>>>()?
                                        .into_iter()
                                        .flatten()
                                        .collect();
                                    client.create_playlist(
                                        &value,
                                        items.into_iter().map(|s| s.file).collect(),
                                    )?;

                                    Ok(())
                                });
                                Ok(())
                            })
                    );
                    Ok(())
                });

                section.add_item("Add to playlist", move |ctx| {
                    let (items, playlists) = ctx.query_sync(move |client| {
                        let items: Vec<_> = list_songs_in_items
                            .into_iter()
                            .map(|cb| -> Result<_> { cb(client) })
                            .collect::<Result<Vec<Vec<_>>>>()?
                            .into_iter()
                            .flatten()
                            .collect();
                        let playlists = client.list_playlists()?;
                        Ok((items, playlists.into_iter().map(|p| p.name).collect_vec()))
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
                                    client.add_to_playlist_multiple(
                                        &selected,
                                        items.into_iter().map(|s| s.file).collect_vec(),
                                    )?;
                                    Ok(())
                                });
                                Ok(())
                            })
                            .build()
                    );
                    Ok(())
                });

                Some(section)
            })
            .list_section(ctx, |mut section| {
                let current_item = self.stack().current().selected().cloned();
                if let Some(item) = current_item {
                    let is_renameable =
                        self.stack().current().selected().is_some_and(|item| self.can_rename(item));
                    if is_renameable {
                        section.add_item("Rename", move |ctx| {
                            Self::rename(&item, ctx)?;
                            Ok(())
                        });
                    }
                }

                if section.items.is_empty() { None } else { Some(section) }
            })
            .list_section(ctx, |mut section| {
                // TODO Deletion cannot be currently done as we need to clear
                // the marked items after the deletion occurs
                // but do not have access to the pane's state in the
                // callback. An event should be dispatched upon deletion to
                // clear the items or better yet, the marked
                // items need to be refactored directly into the
                // `DirStackItem` directly.

                // if !to_delete.is_empty() {
                //     section.add_item("Delete", move |ctx| {
                //         if !to_delete.is_empty() {
                //             ctx.command(move |client| {
                //                 client.delete_multiple(to_delete)?;
                //                 Ok(())
                //             });
                //         }
                //         Ok(())
                //     });
                // }
                //
                // if !all_to_delete.is_empty() {
                //     section.add_item("Delete all", move |ctx| {
                //         if !all_to_delete.is_empty() {
                //             ctx.command(move |client| {
                //                 client.delete_multiple(all_to_delete)?;
                //                 Ok(())
                //             });
                //         }
                //         Ok(())
                //     });
                // }

                if section.items.is_empty() { None } else { Some(section) }
            })
            .list_section(ctx, |section| {
                let section = section.item("Cancel", |_ctx| Ok(()));
                Some(section)
            })
            .build();

        modal!(ctx, modal);
        Ok(())
    }
}

#[cfg(test)]
mod scrollbar_tests {
    use ratatui::layout::Rect;

    use crate::shared::mouse_event::{MouseEvent, MouseEventKind, calculate_scrollbar_position};

    #[test]
    fn test_calculate_scrollbar_index_with_new_function() {
        let scrollbar_area = Rect::new(29, 1, 1, 8);

        // Click at the top of the scrollbar (should go to first item)
        let event = MouseEvent { kind: MouseEventKind::LeftClick, x: 29, y: 1 };
        assert_eq!(calculate_scrollbar_position(event, scrollbar_area), Some(0.0));

        // Click at the bottom of the scrollbar (should go to last item)
        let event = MouseEvent { kind: MouseEventKind::LeftClick, x: 29, y: 8 };
        assert_eq!(calculate_scrollbar_position(event, scrollbar_area), Some(1.0));

        // Click in the middle
        let event = MouseEvent { kind: MouseEventKind::LeftClick, x: 29, y: 4 };
        assert_eq!(calculate_scrollbar_position(event, scrollbar_area), Some(3.0 / 7.0));
    }

    #[test]
    fn test_mouse_event_in_scrollbar_area() {
        let scrollbar_area = Rect::new(29, 1, 1, 8);

        let inside_event = MouseEvent { kind: MouseEventKind::LeftClick, x: 29, y: 3 };
        assert!(scrollbar_area.contains(inside_event.into()));

        let outside_event = MouseEvent { kind: MouseEventKind::LeftClick, x: 28, y: 3 };
        assert!(!scrollbar_area.contains(outside_event.into()));
    }

    #[test]
    fn test_scrollbar_drag_events() {
        let scrollbar_area = Rect::new(29, 1, 1, 8);
        let drag_start = ratatui::layout::Position { x: 29, y: 1 };
        let drag_event = MouseEvent {
            kind: MouseEventKind::Drag { drag_start_position: drag_start },
            x: 29,
            y: 5,
        };
        assert!(scrollbar_area.contains(drag_event.into()));
        assert!(matches!(drag_event.kind, MouseEventKind::Drag { .. }));
    }

    #[test]
    fn test_scrollbar_bottom_click_exact() {
        let scrollbar_area = Rect::new(29, 1, 1, 10);

        // Click at the bottom of the scrollbar
        let event = MouseEvent { kind: MouseEventKind::LeftClick, x: 29, y: 10 };
        assert_eq!(calculate_scrollbar_position(event, scrollbar_area), Some(1.0));

        // Click beyond the bottom of the scrollbar
        let event = MouseEvent { kind: MouseEventKind::LeftClick, x: 29, y: 15 };
        assert_eq!(calculate_scrollbar_position(event, scrollbar_area), None);
    }

    #[test]
    fn test_scrollbar_position_ratio_calculation() {
        let scrollbar_area = Rect::new(29, 1, 1, 10);

        let test_cases: Vec<(_, f64)> = vec![
            (1, 0.0),       // Top
            (3, 2.0 / 9.0), // ~20% position
            (5, 4.0 / 9.0), // ~40% position
            (6, 5.0 / 9.0), // ~50% position
            (8, 7.0 / 9.0), // ~70% position
            (10, 1.0),      // Bottom
        ];

        for (click_y, expected_target) in test_cases {
            let event = MouseEvent { kind: MouseEventKind::LeftClick, x: 29, y: click_y };
            let result = calculate_scrollbar_position(event, scrollbar_area);
            assert!(result.is_some());
            assert!(
                (result.expect("scrollbar calculation should return a value") - expected_target)
                    .abs()
                    < 0.0001
            );
        }
    }
}
