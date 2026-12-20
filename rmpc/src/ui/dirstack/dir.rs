use std::{
    collections::BTreeSet,
    ops::{Bound, RangeBounds},
};

use log::error;
use ratatui::{text::Span, widgets::ListItem};

use super::{DirStackItem, state::DirState};
use crate::{
    config::{
        keys::CommonAction,
        theme::properties::{Property, SongProperty},
    },
    ctx::Ctx,
    shared::macros::status_warn,
    ui::{FILTER_PREFIX, dirstack::ScrollingState, input::BufferId},
};

#[derive(Debug)]
pub struct Dir<T, S>
where
    T: std::fmt::Debug + DirStackItem + Clone + Send,
    S: ScrollingState + std::fmt::Debug + Default,
{
    pub items: Vec<T>,
    pub state: DirState<S>,
    matched_item_count: usize,
    pub filter_buffer_id: BufferId,
    pub filter_active: bool,
}

impl<T, S> Default for Dir<T, S>
where
    T: std::fmt::Debug + DirStackItem + Clone + Send,
    S: ScrollingState + std::fmt::Debug + Default,
{
    fn default() -> Self {
        Self {
            items: Vec::default(),
            state: DirState::default(),
            matched_item_count: 0,
            filter_buffer_id: BufferId::new(),
            filter_active: false,
        }
    }
}

#[allow(dead_code)]
impl<T, S> Dir<T, S>
where
    T: std::fmt::Debug + DirStackItem + Clone + Send,
    S: ScrollingState + std::fmt::Debug + Default,
{
    pub fn new(root: Vec<T>) -> Self {
        let mut result = Self {
            items: Vec::new(),
            state: DirState::default(),
            matched_item_count: 0,
            filter_buffer_id: BufferId::new(),
            filter_active: false,
        };

        if !root.is_empty() {
            result.state.select(Some(0), 0);
            result.state.set_content_len(Some(root.len()));
            result.items = root;
        }

        result
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn new_with_state(items: Vec<T>, state: DirState<S>) -> Self {
        Self {
            items,
            state,
            matched_item_count: 0,
            filter_buffer_id: BufferId::new(),
            filter_active: false,
        }
    }

    pub fn set_filter_active(&mut self, active: bool) {
        self.filter_active = active;
    }

    pub fn filter(&self, ctx: &Ctx) -> String {
        ctx.input.value(self.filter_buffer_id)
    }

    pub fn filter_text<'a>(&self, available_width: u16, ctx: &Ctx) -> Option<Vec<Span<'a>>> {
        self.filter_active.then(|| {
            ctx.input.as_spans_prefixed(
                self.filter_buffer_id,
                FILTER_PREFIX,
                available_width,
                ctx.config.as_border_style(),
                ctx.input.is_active(self.filter_buffer_id),
            )
        })
    }

    pub fn recalculate_matched_items(&mut self, song_format: &[Property<SongProperty>], ctx: &Ctx) {
        let filter = ctx.input.value(self.filter_buffer_id);
        self.matched_item_count = if self.filter_active {
            self.items.iter().filter(|item| item.matches(song_format, ctx, &filter)).count()
        } else {
            0
        };
    }

    pub fn to_list_items_range<'a>(
        &self,
        range: impl RangeBounds<usize>,
        song_format: &[Property<SongProperty>],
        ctx: &Ctx,
    ) -> Vec<ListItem<'a>> {
        let mut already_matched: u32 = 0;
        let current_item_idx = self.selected_idx();

        let start = match range.start_bound() {
            Bound::Included(&start) => start,
            Bound::Excluded(start) => start + 1,
            Bound::Unbounded => 0,
        };

        let end = match range.end_bound() {
            Bound::Included(end) => end + 1,
            Bound::Excluded(&end) => end,
            Bound::Unbounded => self.items.len(),
        };

        let filter = ctx.input.value(self.filter_buffer_id);
        self.items
            .iter()
            .enumerate()
            .skip(start)
            .take(end.saturating_sub(start))
            .map(|(i, item)| {
                let matches = if self.filter_active {
                    item.matches(song_format, ctx, &filter)
                } else {
                    false
                };
                let is_current = current_item_idx.is_some_and(|idx| i == idx);
                if matches {
                    already_matched = already_matched.saturating_add(1);
                }
                let content = if matches && is_current {
                    Some(format!(" [{already_matched}/{}]", self.matched_item_count))
                } else {
                    None
                };
                item.to_list_item(
                    song_format,
                    ctx,
                    self.marked().contains(&i),
                    current_item_idx.is_some_and(|idx| idx == i),
                    matches,
                    content,
                )
            })
            .collect()
    }

    pub fn to_list_items<'a>(
        &self,
        song_format: &[Property<SongProperty>],
        ctx: &Ctx,
    ) -> Vec<ListItem<'a>> {
        self.to_list_items_range(.., song_format, ctx)
    }

    pub fn selected(&self) -> Option<&T> {
        if let Some(sel) = self.state.get_selected() { self.items.get(sel) } else { None }
    }

    pub fn selected_mut(&mut self) -> Option<&mut T> {
        if let Some(sel) = self.state.get_selected() { self.items.get_mut(sel) } else { None }
    }

    pub fn selected_with_idx(&self) -> Option<(usize, &T)> {
        if let Some(sel) = self.state.get_selected() {
            self.items.get(sel).map(|v| (sel, v))
        } else {
            None
        }
    }

    pub fn selected_idx(&self) -> Option<usize> {
        self.state.get_selected()
    }

    pub fn marked_items(&self) -> impl Iterator<Item = &T> {
        self.state.marked.iter().filter_map(|idx| self.items.get(*idx))
    }

    pub fn marked(&self) -> &BTreeSet<usize> {
        &self.state.marked
    }

    pub fn marked_mut(&mut self) -> &mut BTreeSet<usize> {
        &mut self.state.marked
    }

    pub fn unmark_all(&mut self) {
        self.state.unmark_all();
    }

    pub fn invert_marked(&mut self) {
        self.state.invert_marked();
    }

    pub fn enter_visual(&mut self) {
        if let Some(sel) = self.state.get_selected() {
            self.state.enter_visual(sel);
        }
    }

    pub fn visual_is_active(&mut self) -> bool {
        return self.state.visual_is_active();
    }

    pub fn exit_visual(&mut self) {
        self.state.exit_visual();
    }

    pub fn toggle_mark_selected(&mut self) -> bool {
        if let Some(sel) = self.state.get_selected() { self.state.toggle_mark(sel) } else { false }
    }

    pub fn mark_selected(&mut self) -> bool {
        if let Some(sel) = self.state.get_selected() { self.state.mark(sel) } else { false }
    }

    pub fn unmark_selected(&mut self) -> bool {
        if let Some(sel) = self.state.get_selected() { self.state.unmark(sel) } else { false }
    }

    pub fn remove(&mut self, idx: usize) {
        if idx < self.items.len() {
            self.items.remove(idx);
        }
        self.state.remove(idx);
    }

    pub fn remove_all_marked(&mut self) {
        for i in 0..self.items.len() {
            if self.state.marked.contains(&i) {
                self.items.remove(i);
                self.state.remove(i);
            }
        }
    }

    pub fn next(&mut self, scrolloff: usize, wrap: bool) {
        self.state.next(scrolloff, wrap);
    }

    pub fn prev(&mut self, scrolloff: usize, wrap: bool) {
        self.state.prev(scrolloff, wrap);
    }

    pub fn select_idx_opt(&mut self, idx: Option<usize>, scrolloff: usize) {
        self.state.select(idx, scrolloff);
    }

    pub fn select_idx(&mut self, idx: usize, scrolloff: usize) {
        self.state.select(Some(idx), scrolloff);
    }

    pub fn next_half_viewport(&mut self, scrolloff: usize) {
        self.state.next_half_viewport(scrolloff);
    }

    pub fn prev_half_viewport(&mut self, scrolloff: usize) {
        self.state.prev_half_viewport(scrolloff);
    }

    pub fn next_viewport(&mut self, scrolloff: usize) {
        self.state.next_viewport(scrolloff);
    }

    pub fn prev_viewport(&mut self, scrolloff: usize) {
        self.state.prev_viewport(scrolloff);
    }

    pub fn scroll_to(&mut self, perc: f64, scrolloff: usize) {
        self.state.scroll_to(perc, scrolloff);
    }

    pub fn scroll_down(&mut self, amount: usize, scrolloff: usize) {
        self.state.scroll_down(amount, scrolloff);
    }

    pub fn scroll_up(&mut self, amount: usize, scrolloff: usize) {
        self.state.scroll_up(amount, scrolloff);
    }

    pub fn scroll_focused_to_top(&mut self, scrolloff: usize) {
        self.state.scroll_focused_to_top(scrolloff);
    }

    pub fn scroll_focused_to_middle(&mut self, scrolloff: usize) {
        self.state.scroll_focused_to_middle(scrolloff);
    }

    pub fn scroll_focused_to_bottom(&mut self, scrolloff: usize) {
        self.state.scroll_focused_to_bottom(scrolloff);
    }

    pub fn last(&mut self) {
        self.state.last();
    }

    pub fn first(&mut self) {
        self.state.first();
    }

    pub fn jump_next_matching(&mut self, song_format: &[Property<SongProperty>], ctx: &Ctx) {
        if !self.filter_active {
            status_warn!("No filter set");
            return;
        }

        let Some(selected) = self.state.get_selected() else {
            error!(state:? = self.state; "No song selected");
            return;
        };

        let length = self.items.len();
        let filter = ctx.input.value(self.filter_buffer_id);
        for i in selected + 1..length + selected {
            let i = i % length;
            if self.items[i].matches(song_format, ctx, &filter) {
                self.state.select(Some(i), ctx.config.scrolloff);
                break;
            }
        }
    }

    pub fn jump_previous_matching(&mut self, song_format: &[Property<SongProperty>], ctx: &Ctx) {
        if !self.filter_active {
            status_warn!("No filter set");
            return;
        }
        let Some(selected) = self.state.get_selected() else {
            error!(state:? = self.state; "No song selected");
            return;
        };

        let length = self.items.len();
        let filter = ctx.input.value(self.filter_buffer_id);
        for i in (0..length).rev() {
            let i = (i + selected) % length;
            if self.items[i].matches(song_format, ctx, &filter) {
                self.state.select(Some(i), ctx.config.scrolloff);
                break;
            }
        }
    }

    pub fn jump_first_matching(&mut self, song_format: &[Property<SongProperty>], ctx: &Ctx) {
        if !self.filter_active {
            status_warn!("No filter set");
            return;
        }

        let filter = ctx.input.value(self.filter_buffer_id);
        self.items
            .iter()
            .enumerate()
            .find(|(_, item)| item.matches(song_format, ctx, &filter))
            .inspect(|(idx, _)| self.state.select(Some(*idx), ctx.config.scrolloff));
    }

    pub fn navigate(&mut self, action: &CommonAction, scrolloff: usize, wrap: bool) -> bool {
        if !matches!(
            action,
            CommonAction::Up
                | CommonAction::Down
                | CommonAction::UpHalf
                | CommonAction::DownHalf
                | CommonAction::PageUp
                | CommonAction::PageDown
                | CommonAction::Top
                | CommonAction::Bottom
        ) {
            return false;
        }

        if self.is_empty() {
            return true; // valid navigation action, but nothing to do
        }

        match action {
            CommonAction::Up => self.prev(scrolloff, wrap),
            CommonAction::Down => self.next(scrolloff, wrap),
            CommonAction::UpHalf => self.prev_half_viewport(scrolloff),
            CommonAction::DownHalf => self.next_half_viewport(scrolloff),
            CommonAction::PageUp => self.prev_viewport(scrolloff),
            CommonAction::PageDown => self.next_viewport(scrolloff),
            CommonAction::Top => self.first(),
            CommonAction::Bottom => self.last(),
            _ => unreachable!(),
        }
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {

    use ratatui::widgets::ListState;
    use rstest::rstest;

    use super::{Dir, DirState};
    use crate::{ctx::Ctx, tests::fixtures::ctx, ui::input::BufferId};

    fn create_subject() -> Dir<String, ListState> {
        let mut res = Dir {
            items: vec!["a", "b", "c", "d", "f"].into_iter().map(ToOwned::to_owned).collect(),
            state: DirState::default(),
            matched_item_count: 0,
            filter_buffer_id: BufferId::new(),
            filter_active: false,
        };
        res.state.set_content_and_viewport_len(res.items.len(), res.items.len());
        res
    }

    mod selected {
        use super::create_subject;

        #[test]
        fn returns_none() {
            let mut subject = create_subject();
            subject.state.select(None, 0);

            let result = subject.selected();

            assert_eq!(result, None);
        }

        #[test]
        fn returns_item() {
            let mut subject = create_subject();
            subject.state.select(Some(2), 0);

            let result = subject.selected();

            assert_eq!(result.unwrap(), "c");
        }
    }

    mod selected_with_idx {
        use super::create_subject;

        #[test]
        fn returns_none() {
            let mut subject = create_subject();
            subject.state.select(None, 0);

            let result = subject.selected_with_idx();

            assert_eq!(result, None);
        }

        #[test]
        fn returns_item() {
            let mut subject = create_subject();
            subject.state.select(Some(2), 0);

            let result = subject.selected_with_idx();

            assert_eq!(result.unwrap(), (2, &"c".to_owned()));
        }
    }

    mod toggle_mark_selected {
        use std::collections::BTreeSet;

        use super::create_subject;

        #[test]
        fn toggles_marks() {
            let mut subject = create_subject();
            subject.state.mark(2);
            subject.state.mark(1);
            subject.state.unmark(3);

            subject.state.select(Some(2), 0);
            subject.toggle_mark_selected();
            subject.state.select(Some(3), 0);
            subject.toggle_mark_selected();

            assert_eq!(subject.marked(), &BTreeSet::from([1, 3]));
        }
    }

    mod mark_selected {
        use std::collections::BTreeSet;

        use super::create_subject;

        #[test]
        fn does_nothing_when_none_selected() {
            let mut subject = create_subject();

            subject.mark_selected();

            assert_eq!(subject.marked(), &BTreeSet::from([]));
        }

        #[test]
        fn marks_selected() {
            let mut subject = create_subject();
            subject.state.mark(2);
            subject.state.select(Some(3), 0);

            subject.mark_selected();

            assert_eq!(subject.marked(), &BTreeSet::from([2, 3]));
        }
    }

    mod unmark_selected {
        use std::collections::BTreeSet;

        use super::create_subject;

        #[test]
        fn does_nothing_when_none_selected() {
            let mut subject = create_subject();
            subject.state.mark(3);

            subject.unmark_selected();

            assert_eq!(subject.marked(), &BTreeSet::from([3]));
        }

        #[test]
        fn unmarks_selected() {
            let mut subject = create_subject();
            subject.state.mark(2);
            subject.state.mark(3);
            subject.state.select(Some(2), 0);

            subject.unmark_selected();

            assert_eq!(subject.marked(), &BTreeSet::from([3]));
        }
    }

    mod remove {
        use std::collections::BTreeSet;

        use crate::ui::dirstack::dir::tests::create_subject;

        #[test]
        fn does_nothing_when_outside_range() {
            let mut subject = create_subject();
            subject.state.mark(2);
            subject.state.mark(3);

            subject.remove(5);

            assert_eq!(subject.marked(), &BTreeSet::from([2, 3]));
        }

        #[test]
        fn removes_item() {
            let mut subject = create_subject();
            subject.state.mark(2);
            subject.state.mark(4);

            subject.remove(2);

            assert_eq!(subject.marked(), &BTreeSet::from([3]));
        }
    }

    mod jump_next_matching {
        use super::*;

        #[rstest]
        fn jumps_by_half_viewport(ctx: Ctx) {
            let mut val: Dir<String, ListState> = Dir {
                items: vec!["aa", "ab", "c", "ad"].into_iter().map(ToOwned::to_owned).collect(),
                ..Default::default()
            };
            val.state.set_content_and_viewport_len(val.items.len(), 2);
            val.state.select(Some(0), 0);

            val.set_filter_active(true);
            ctx.input.set_buffer("a".to_string(), val.filter_buffer_id);

            val.jump_next_matching(&[], &ctx);
            assert_eq!(val.state.get_selected(), Some(1));

            val.jump_next_matching(&[], &ctx);
            assert_eq!(val.state.get_selected(), Some(3));
        }
    }

    mod jump_previous_matching {
        use super::*;

        #[rstest]
        fn jumps_by_half_viewport(ctx: Ctx) {
            let mut val: Dir<String, ListState> = Dir {
                items: vec!["aa", "ab", "c", "ad", "padding"]
                    .into_iter()
                    .map(ToOwned::to_owned)
                    .collect(),
                ..Default::default()
            };
            val.state.set_content_and_viewport_len(val.items.len(), 2);
            val.state.select(Some(4), 0);

            val.set_filter_active(true);
            ctx.input.set_buffer("a".to_string(), val.filter_buffer_id);

            val.jump_previous_matching(&[], &ctx);
            assert_eq!(val.state.get_selected(), Some(3));

            val.jump_previous_matching(&[], &ctx);
            assert_eq!(val.state.get_selected(), Some(1));
        }
    }
}
