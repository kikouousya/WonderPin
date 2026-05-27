use super::*;

impl StickerManager {
    pub fn group_selected(&mut self, name: impl Into<String>) -> Option<GroupId> {
        // Ensure previous continuous operations are committed before structural edits.
        self.commit_undo_group();
        self.mark_all_dirty();
        if self.selection.is_empty() {
            return None;
        }

        let group_id = GroupId(self.next_board_id);
        self.next_board_id += 1;
        let theme_color = self.next_group_theme_color();

        // Detect common parent group: if all selected stickers belong to the
        // same parent group, the new sub-group should inherit that parent.
        let mut common_parent: Option<Option<GroupId>> = None;
        for id in &self.selection {
            let parent = self.stickers.get(id).and_then(|s| s.group_id);
            match common_parent {
                None => common_parent = Some(parent),
                Some(ref existing) if *existing == parent => {}
                _ => { common_parent = Some(None); break; }
            }
        }
        let parent_board_id = common_parent.flatten();

        let mut items = Vec::new();
        for id in self.selection.clone() {
            if let Some(sticker) = self.stickers.get_mut(&id) {
                if let Some(old_bid) = sticker.group_id {
                    if let Some(old_board) = self.groups.get_mut(&old_bid) {
                        old_board.items.retain(|sid| *sid != id);
                    }
                }
                sticker.group_id = Some(group_id);
                sticker.visible = false;
                self.hidden.insert(id);
                items.push(id);
            }
        }

        self.groups.insert(
            group_id,
            CanvasBoard {
                id: group_id,
                name: name.into(),
                items,
                frame_sticker_id: None,
                theme_color,
                background_opacity: 0.5,
                view_offset: Vec2 { x: 0.0, y: 0.0 },
                view_scale: 1.0,
                arrangement: GroupArrangement::default(),
                header_pinned: false,
                size_mode: GroupSizeMode::Adaptive,
                minimized: false,
                maximized: false,
                pre_maximize_rect: None,
                edge_resize_pending: false,
            },
        );

        self.refresh_board_frame(group_id);

        // If all selected stickers shared a common parent group, add the new
        // group's frame sticker into that parent group so the sub-group is
        // nested inside the original parent.
        if let Some(parent_bid) = parent_board_id {
            if let Some(frame_id) = self.groups.get(&group_id).and_then(|b| b.frame_sticker_id) {
                if let Some(frame) = self.stickers.get_mut(&frame_id) {
                    frame.group_id = Some(parent_bid);
                }
                if let Some(parent_board) = self.groups.get_mut(&parent_bid) {
                    if !parent_board.items.contains(&frame_id) {
                        parent_board.items.push(frame_id);
                    }
                }
                self.refresh_board_and_ancestors(parent_bid);
            }
        }

        self.undo_stack.push(UndoEntry::GroupCreated(group_id));
        self.redo_stack.clear();

        self.selection.clear();

        Some(group_id)
    }

    pub fn create_board(&mut self, name: impl Into<String>) -> GroupId {
        let group_id = GroupId(self.next_board_id);
        self.next_board_id += 1;
        let theme_color = self.next_group_theme_color();

        self.groups.insert(
            group_id,
            CanvasBoard {
                id: group_id,
                name: name.into(),
                items: Vec::new(),
                frame_sticker_id: None,
                theme_color,
                background_opacity: 0.5,
                view_offset: Vec2 { x: 0.0, y: 0.0 },
                view_scale: 1.0,
                arrangement: GroupArrangement::default(),
                header_pinned: false,
                size_mode: GroupSizeMode::Adaptive,
                minimized: false,
                maximized: false,
                pre_maximize_rect: None,
                edge_resize_pending: false,
            },
        );

        self.refresh_board_frame(group_id);

        group_id
    }

    pub fn ungroup(&mut self, group_id: GroupId) {
        // Ensure previous continuous operations are committed before structural edits.
        self.commit_undo_group();
        self.mark_all_dirty();
        if let Some(group) = self.groups.remove(&group_id) {
            let mut sticker_groups = Vec::new();
            let child_ids: Vec<StickerId> = group.items.clone();
            for id in &group.items {
                if let Some(sticker) = self.stickers.get_mut(id) {
                    sticker_groups.push((*id, sticker.group_id));
                    sticker.group_id = None;
                    sticker.visible = true;
                    self.hidden.remove(id);
                }
            }
            let frame_sticker = if let Some(frame_id) = group.frame_sticker_id {
                let removed = self.stickers.remove(&frame_id);
                self.hidden.remove(&frame_id);
                self.selection.remove(&frame_id);
                removed
            } else {
                None
            };
            // Auto-select all ungrouped children so the windows retain focus
            // and the user can immediately Ctrl+Z to undo.
            for id in &child_ids {
                if self.stickers.contains_key(id) {
                    self.selection.insert(*id);
                }
            }
            self.undo_stack.push(UndoEntry::GroupRemoved {
                group,
                frame_sticker,
                sticker_groups,
            });
            self.redo_stack.clear();
        }
    }

    pub fn ungroup_selected(&mut self) {
        let group_ids: HashSet<GroupId> = self
            .selection
            .iter()
            .filter_map(|id| self.stickers.get(id).and_then(|s| s.group_id))
            .collect();
        for bid in group_ids {
            self.ungroup(bid);
        }
    }

    pub fn toggle_board_header_pin(&mut self, group_id: GroupId) {
        if let Some(group) = self.groups.get(&group_id) {
            let old_board = group.clone();
            let mut new_board = old_board.clone();
            new_board.header_pinned = !new_board.header_pinned;
            self.groups.insert(group_id, new_board.clone());
            self.undo_stack.push(UndoEntry::GroupStates {
                old_boards: vec![old_board],
                new_boards: vec![new_board],
                old_stickers: Vec::new(),
                new_stickers: Vec::new(),
            });
            self.redo_stack.clear();
        }
    }

    pub fn set_board_size_mode(&mut self, group_id: GroupId, mode: GroupSizeMode) {
        if let Some(group) = self.groups.get_mut(&group_id) {
            group.size_mode = mode;
        }
    }

    pub fn toggle_board_size_mode(&mut self, group_id: GroupId) {
        if let Some(group) = self.groups.get(&group_id) {
            let old_board = group.clone();
            let mut new_board = old_board.clone();
            new_board.size_mode = match new_board.size_mode {
                GroupSizeMode::Adaptive => GroupSizeMode::Fixed,
                GroupSizeMode::Fixed => GroupSizeMode::Adaptive,
            };
            self.groups.insert(group_id, new_board.clone());
            self.undo_stack.push(UndoEntry::GroupStates {
                old_boards: vec![old_board],
                new_boards: vec![new_board],
                old_stickers: Vec::new(),
                new_stickers: Vec::new(),
            });
            self.redo_stack.clear();
        }
    }

    pub fn rename_board(&mut self, group_id: GroupId, new_name: String) {
        if let Some(group) = self.groups.get(&group_id) {
            let old_board = group.clone();
            let mut new_board = old_board.clone();
            new_board.name = new_name;
            self.groups.insert(group_id, new_board.clone());
            self.undo_stack.push(UndoEntry::GroupStates {
                old_boards: vec![old_board],
                new_boards: vec![new_board],
                old_stickers: Vec::new(),
                new_stickers: Vec::new(),
            });
            self.redo_stack.clear();
        }
        self.refresh_board_frame(group_id);
    }

    pub fn toggle_board_minimize(&mut self, group_id: GroupId) {
        self.commit_undo_group();
        self.mark_all_dirty();
        let Some(group) = self.groups.get(&group_id) else { return };

        // Snapshot boards + stickers before toggle for undo.
        let mut affected_group_ids = HashSet::new();
        let mut affected_sticker_ids = HashSet::new();
        self.collect_board_subtree(group_id, &mut affected_group_ids, &mut affected_sticker_ids);
        let old_boards: Vec<CanvasBoard> = affected_group_ids.iter()
            .filter_map(|id| self.groups.get(id).cloned())
            .collect();
        let old_stickers: Vec<Sticker> = affected_sticker_ids.iter()
            .filter_map(|id| self.stickers.get(id).cloned())
            .collect();

        let group = self.groups.get_mut(&group_id).unwrap();
        group.minimized = !group.minimized;
        let minimized = group.minimized;
        let items = group.items.clone();
        let frame_id = group.frame_sticker_id;

        if minimized {
            // Hide all children (including nested grandchildren)
            self.hide_board_children_recursive(&items);
        } else {
            // Restore children visibility and clear minimize_hidden tracking.
            self.show_board_children_recursive(&items);
            // Remove all items from minimize_hidden for this group and descendants.
            self.clear_minimize_hidden_recursive(&items);
        }

        if let Some(fid) = frame_id
            && let Some(frame) = self.stickers.get_mut(&fid)
        {
            frame.visible = !minimized;
            if minimized {
                self.hidden.insert(fid);
                self.minimize_hidden.insert(fid);
            } else {
                self.hidden.remove(&fid);
                self.minimize_hidden.remove(&fid);
            }
        }

        self.refresh_board_frame(group_id);

        // Push undo entry for the minimize toggle.
        let new_boards: Vec<CanvasBoard> = affected_group_ids.iter()
            .filter_map(|id| self.groups.get(id).cloned())
            .collect();
        let new_stickers: Vec<Sticker> = affected_sticker_ids.iter()
            .filter_map(|id| self.stickers.get(id).cloned())
            .collect();
        if old_boards != new_boards || old_stickers != new_stickers {
            self.undo_stack.push(UndoEntry::GroupStates {
                old_boards,
                new_boards,
                old_stickers,
                new_stickers,
            });
            self.redo_stack.clear();
        }
    }

    /// Toggle maximize: fill the given screen rect, or restore the saved size.
    pub fn toggle_board_maximize(&mut self, group_id: GroupId, screen_rect: (i32, i32, i32, i32)) {
        self.commit_undo_group();
        self.mark_all_dirty();
        let Some(group) = self.groups.get(&group_id) else { return };
        let frame_id = match group.frame_sticker_id {
            Some(id) => id,
            None => return,
        };

        // Snapshot for undo.
        let mut affected_group_ids = HashSet::new();
        let mut affected_sticker_ids = HashSet::new();
        self.collect_board_subtree(group_id, &mut affected_group_ids, &mut affected_sticker_ids);
        let old_boards: Vec<CanvasBoard> = affected_group_ids.iter()
            .filter_map(|id| self.groups.get(id).cloned())
            .collect();
        let old_stickers: Vec<Sticker> = affected_sticker_ids.iter()
            .filter_map(|id| self.stickers.get(id).cloned())
            .collect();

        let was_maximized = group.maximized;

        if was_maximized {
            // Restore saved rect and scale children back.
            if let Some([ox, oy, ow, oh]) = group.pre_maximize_rect {
                if let Some(frame) = self.stickers.get(&frame_id) {
                    let old_cx = frame.transform.x + frame.width * 0.5;
                    let old_cy = frame.transform.y + frame.height * 0.5;
                    let sx = if frame.width > 1.0 { ow / frame.width } else { 1.0 };
                    let sy = if frame.height > 1.0 { oh / frame.height } else { 1.0 };
                    let scale_factor = sx.min(sy);
                    let new_cx = ox + ow * 0.5;
                    let new_cy = oy + oh * 0.5;

                    // Scale and reposition children around center.
                    let items = self.groups.get(&group_id).map(|g| g.items.clone()).unwrap_or_default();
                    let descendants = self.group_stickers_with_descendants(group_id);
                    for sid in descendants {
                        if self.group_id_by_frame(sid) == Some(group_id) { continue; }
                        if let Some(s) = self.stickers.get_mut(&sid) {
                            let rel_x = s.transform.x - old_cx;
                            let rel_y = s.transform.y - old_cy;
                            s.transform.x = new_cx + rel_x * scale_factor;
                            s.transform.y = new_cy + rel_y * scale_factor;
                            s.transform.scale = (s.transform.scale * scale_factor).max(0.002);
                        }
                    }

                    if let Some(frame) = self.stickers.get_mut(&frame_id) {
                        frame.transform.x = ox;
                        frame.transform.y = oy;
                        frame.width = ow;
                        frame.height = oh;
                    }
                }
            }
            if let Some(group) = self.groups.get_mut(&group_id) {
                group.maximized = false;
                group.pre_maximize_rect = None;
            }
        } else {
            // Save current rect and maximize.
            let (sx, sy, sw, sh) = screen_rect;
            if let Some(frame) = self.stickers.get(&frame_id) {
                let saved = [frame.transform.x, frame.transform.y, frame.width, frame.height];
                let old_cx = frame.transform.x + frame.width * 0.5;
                let old_cy = frame.transform.y + frame.height * 0.5;
                let scale_x = if frame.width > 1.0 { sw as f32 / frame.width } else { 1.0 };
                let scale_y = if frame.height > 1.0 { sh as f32 / frame.height } else { 1.0 };
                let scale_factor = scale_x.min(scale_y);
                let new_cx = sx as f32 + sw as f32 * 0.5;
                let new_cy = sy as f32 + sh as f32 * 0.5;

                if let Some(group) = self.groups.get_mut(&group_id) {
                    group.maximized = true;
                    group.pre_maximize_rect = Some(saved);
                }

                // Scale and reposition children around center.
                let descendants = self.group_stickers_with_descendants(group_id);
                for sid in descendants {
                    if self.group_id_by_frame(sid) == Some(group_id) { continue; }
                    if let Some(s) = self.stickers.get_mut(&sid) {
                        let rel_x = s.transform.x - old_cx;
                        let rel_y = s.transform.y - old_cy;
                        s.transform.x = new_cx + rel_x * scale_factor;
                        s.transform.y = new_cy + rel_y * scale_factor;
                        s.transform.scale = (s.transform.scale * scale_factor).max(0.002);
                    }
                }

                if let Some(frame) = self.stickers.get_mut(&frame_id) {
                    frame.transform.x = sx as f32;
                    frame.transform.y = sy as f32;
                    frame.width = sw as f32;
                    frame.height = sh as f32;
                }
            }
        }

        self.refresh_board_frame(group_id);

        // Push undo entry.
        let new_boards: Vec<CanvasBoard> = affected_group_ids.iter()
            .filter_map(|id| self.groups.get(id).cloned())
            .collect();
        let new_stickers: Vec<Sticker> = affected_sticker_ids.iter()
            .filter_map(|id| self.stickers.get(id).cloned())
            .collect();
        if old_boards != new_boards || old_stickers != new_stickers {
            self.undo_stack.push(UndoEntry::GroupStates {
                old_boards,
                new_boards,
                old_stickers,
                new_stickers,
            });
            self.redo_stack.clear();
        }
    }

    pub(crate) fn hide_board_children_recursive(&mut self, items: &[StickerId]) {
        for sid in items {
            if let Some(sticker) = self.stickers.get_mut(sid) {
                sticker.visible = false;
                self.hidden.insert(*sid);
                self.minimize_hidden.insert(*sid);
            }
            // If child is a group frame, hide its children too.
            // Extract data before recursive mutable borrow.
            let child_info = self.stickers.get(sid).and_then(|s| {
                if let StickerSource::Group(child_bid) = &s.source {
                    self.groups.get(child_bid).map(|b| {
                        (b.items.clone(), b.frame_sticker_id)
                    })
                } else {
                    None
                }
            });
            if let Some((child_items, frame_id)) = child_info {
                self.hide_board_children_recursive(&child_items);
                if let Some(frame_id) = frame_id {
                    if let Some(frame) = self.stickers.get_mut(&frame_id) {
                        frame.visible = false;
                    }
                    self.hidden.insert(frame_id);
                    self.minimize_hidden.insert(frame_id);
                }
            }
        }
    }

    pub(crate) fn show_board_children_recursive(&mut self, items: &[StickerId]) {
        for sid in items {
            if let Some(sticker) = self.stickers.get_mut(sid) {
                sticker.visible = true;
                self.hidden.remove(sid);
            }
            // If child is a group frame, show its children too.
            // Extract data before recursive mutable borrow.
            let child_info = self.stickers.get(sid).and_then(|s| {
                if let StickerSource::Group(child_bid) = &s.source {
                    self.groups.get(child_bid).map(|b| {
                        (b.items.clone(), b.minimized, b.frame_sticker_id)
                    })
                } else {
                    None
                }
            });
            if let Some((child_items, minimized, frame_id)) = child_info {
                if !minimized {
                    self.show_board_children_recursive(&child_items);
                }
                if !minimized {
                    if let Some(frame_id) = frame_id {
                        if let Some(frame) = self.stickers.get_mut(&frame_id) {
                            frame.visible = true;
                        }
                        self.hidden.remove(&frame_id);
                    }
                }
            }
        }
    }

    pub(crate) fn clear_minimize_hidden_recursive(&mut self, items: &[StickerId]) {
        for sid in items {
            self.minimize_hidden.remove(sid);
            // Extract data before recursive mutable borrow.
            let child_info = self.stickers.get(sid).and_then(|s| {
                if let StickerSource::Group(child_bid) = &s.source {
                    self.groups.get(child_bid).map(|b| {
                        (b.items.clone(), b.frame_sticker_id)
                    })
                } else {
                    None
                }
            });
            if let Some((child_items, frame_id)) = child_info {
                self.clear_minimize_hidden_recursive(&child_items);
                if let Some(frame_id) = frame_id {
                    self.minimize_hidden.remove(&frame_id);
                }
            }
        }
    }

    /// Close a group: ungroup and destroy the group and all its children.
    pub fn close_board(&mut self, group_id: GroupId) {
        // Ensure previous continuous operations are committed before structural edits.
        self.commit_undo_group();
        self.mark_all_dirty();
        if !self.groups.contains_key(&group_id) {
            return;
        }

        let mut group_ids = HashSet::new();
        let mut sticker_ids = HashSet::new();
        self.collect_board_subtree(group_id, &mut group_ids, &mut sticker_ids);

        let old_boards: Vec<CanvasBoard> = group_ids
            .iter()
            .filter_map(|id| self.groups.get(id).cloned())
            .collect();
        let old_stickers: Vec<Sticker> = sticker_ids
            .iter()
            .filter_map(|id| self.stickers.get(id).cloned())
            .collect();

        for bid in &group_ids {
            self.groups.remove(bid);
        }
        for sid in &sticker_ids {
            self.stickers.remove(sid);
            self.hidden.remove(sid);
            self.selection.remove(sid);
            self.minimize_hidden.remove(sid);
        }

        for group in self.groups.values_mut() {
            group.items.retain(|sid| self.stickers.contains_key(sid));
            if let Some(fid) = group.frame_sticker_id
                && !self.stickers.contains_key(&fid)
            {
                group.frame_sticker_id = None;
            }
        }

        self.undo_stack.push(UndoEntry::GroupStates {
            old_boards,
            new_boards: Vec::new(),
            old_stickers,
            new_stickers: Vec::new(),
        });
        self.redo_stack.clear();
    }

    pub fn add_sticker_to_board(&mut self, sticker_id: StickerId, group_id: GroupId) {
        self.mark_all_dirty();
        if let Some(sticker) = self.stickers.get_mut(&sticker_id) {
            // Remove from old group if any
            if let Some(old_bid) = sticker.group_id {
                if let Some(old_board) = self.groups.get_mut(&old_bid) {
                    old_board.items.retain(|id| *id != sticker_id);
                }
            }
            sticker.group_id = Some(group_id);
            sticker.visible = false;
            self.hidden.insert(sticker_id);
        }
        if let Some(group) = self.groups.get_mut(&group_id) {
            if !group.items.contains(&sticker_id) {
                group.items.push(sticker_id);
            }
        }
        self.refresh_board_frame(group_id);
    }

    pub fn add_sticker_to_board_via_drag(&mut self, sticker_id: StickerId, group_id: GroupId) {
        self.commit_undo_group();
        self.mark_all_dirty();

        // Gather affected groups and stickers for undo snapshot.
        let old_board_id = self.stickers.get(&sticker_id).and_then(|s| s.group_id);
        let mut affected_group_ids: Vec<GroupId> = vec![group_id];
        if let Some(ob) = old_board_id { if ob != group_id { affected_group_ids.push(ob); } }
        let old_boards: Vec<CanvasBoard> = affected_group_ids.iter()
            .filter_map(|id| self.groups.get(id).cloned()).collect();
        let old_sticker = self.stickers.get(&sticker_id).cloned();

        let mut old_board: Option<GroupId> = None;
        if let Some(sticker) = self.stickers.get_mut(&sticker_id) {
            if let Some(old_bid) = sticker.group_id {
                if let Some(old_board_ref) = self.groups.get_mut(&old_bid) {
                    old_board_ref.items.retain(|id| *id != sticker_id);
                }
                old_board = Some(old_bid);
            }
            sticker.group_id = Some(group_id);
            sticker.visible = true;
            self.hidden.remove(&sticker_id);
        }

        if let Some(group) = self.groups.get_mut(&group_id)
            && !group.items.contains(&sticker_id)
        {
            group.items.push(sticker_id);
        }

        self.refresh_board_and_ancestors(group_id);
        if let Some(old_bid) = old_board
            && old_bid != group_id
        {
            self.refresh_board_and_ancestors(old_bid);
        }

        // Push undo entry.
        let new_boards: Vec<CanvasBoard> = affected_group_ids.iter()
            .filter_map(|id| self.groups.get(id).cloned()).collect();
        let new_sticker = self.stickers.get(&sticker_id).cloned();
        let old_stickers: Vec<Sticker> = old_sticker.into_iter().collect();
        let new_stickers: Vec<Sticker> = new_sticker.into_iter().collect();
        if old_boards != new_boards || old_stickers != new_stickers {
            self.undo_stack.push(UndoEntry::GroupStates {
                old_boards, new_boards, old_stickers, new_stickers,
            });
            self.redo_stack.clear();
        }
    }

    pub fn remove_sticker_from_board(&mut self, sticker_id: StickerId) {
        self.commit_undo_group();
        self.mark_all_dirty();

        // Snapshot affected groups + sticker for undo.
        let affected_board_id = self.stickers.get(&sticker_id).and_then(|s| s.group_id);
        let old_boards: Vec<CanvasBoard> = affected_board_id.iter()
            .filter_map(|id| self.groups.get(id).cloned()).collect();
        let old_sticker = self.stickers.get(&sticker_id).cloned();

        let mut affected_board = None;
        if let Some(sticker) = self.stickers.get_mut(&sticker_id) {
            if let Some(bid) = sticker.group_id.take() {
                if let Some(group) = self.groups.get_mut(&bid) {
                    group.items.retain(|id| *id != sticker_id);
                }
                affected_board = Some(bid);
            }
            sticker.visible = true;
            self.hidden.remove(&sticker_id);
        }
        if let Some(bid) = affected_board {
            self.refresh_board_frame(bid);
            self.destroy_empty_boards();
        }

        // Push undo entry.
        let new_boards: Vec<CanvasBoard> = affected_board_id.iter()
            .filter_map(|id| self.groups.get(id).cloned()).collect();
        let new_sticker = self.stickers.get(&sticker_id).cloned();
        let old_stickers: Vec<Sticker> = old_sticker.into_iter().collect();
        let new_stickers: Vec<Sticker> = new_sticker.into_iter().collect();
        if old_boards != new_boards || old_stickers != new_stickers {
            self.undo_stack.push(UndoEntry::GroupStates {
                old_boards, new_boards, old_stickers, new_stickers,
            });
            self.redo_stack.clear();
        }
    }

    /// Destroy any group that has no children (items list is empty).
    pub fn destroy_empty_boards(&mut self) {
        let empty: Vec<GroupId> = self.groups.iter()
            .filter(|(_, b)| b.items.is_empty())
            .map(|(bid, _)| *bid)
            .collect();
        for bid in empty {
            if let Some(group) = self.groups.remove(&bid) {
                if let Some(frame_id) = group.frame_sticker_id {
                    self.stickers.remove(&frame_id);
                    self.hidden.remove(&frame_id);
                    self.selection.remove(&frame_id);
                }
            }
        }
    }

    pub fn move_board_frame_and_items(&mut self, frame_sticker_id: StickerId, delta: Vec2) -> bool {
        let Some(group_id) = self.group_id_by_frame(frame_sticker_id) else {
            return false;
        };

        self.move_sticker_with_descendants(frame_sticker_id, delta);
        self.refresh_board_and_ancestors(group_id);

        true
    }

    /// Like `move_board_frame_and_items` but skips refreshing ancestor groups.
    /// Used during active drag of a nested group so the parent doesn't resize
    /// and the user can drag the sub-group out of the parent.
    pub fn move_board_frame_and_items_drag(&mut self, frame_sticker_id: StickerId, delta: Vec2) -> bool {
        let Some(group_id) = self.group_id_by_frame(frame_sticker_id) else {
            return false;
        };

        self.move_sticker_with_descendants(frame_sticker_id, delta);
        // Only refresh the group itself, not ancestors.
        self.refresh_board_frame(group_id);

        true
    }

    pub fn group_id_by_frame(&self, frame_sticker_id: StickerId) -> Option<GroupId> {
        self.groups
            .iter()
            .find_map(|(bid, group)| (group.frame_sticker_id == Some(frame_sticker_id)).then_some(*bid))
    }

    pub fn sanitize_selection_hierarchy(&mut self) {
        let selected_frames: Vec<GroupId> = self
            .selection
            .iter()
            .filter_map(|sid| self.group_id_by_frame(*sid))
            .collect();
        if selected_frames.is_empty() {
            return;
        }

        let mut remove = HashSet::new();
        for bid in selected_frames {
            let descendants = self.group_descendants(bid);
            for sid in descendants {
                if self.selection.contains(&sid)
                    && self.group_id_by_frame(sid).is_none()
                {
                    remove.insert(sid);
                }
            }
        }

        for sid in remove {
            self.selection.remove(&sid);
        }
    }

    pub fn scale_board_frame_and_descendants_at(&mut self, frame_sticker_id: StickerId, factor: f32, focus: Vec2) -> bool {
        let Some(group_id) = self.group_id_by_frame(frame_sticker_id) else {
            return false;
        };

        // Auto-exit maximize mode when interactively scaling a maximized group.
        if let Some(group) = self.groups.get_mut(&group_id) {
            if group.maximized {
                group.maximized = false;
                group.pre_maximize_rect = None;
            }
        }

        let ids = self.group_stickers_with_descendants(group_id);
        for sid in ids {
            self.scale_sticker_at(sid, factor, focus);
        }
        self.refresh_board_and_ancestors(group_id);
        true
    }

    /// Shift+drag on group frame empty area: move only children, keep frame position.
    pub fn move_board_children_only(&mut self, frame_sticker_id: StickerId, delta: Vec2) -> bool {
        let Some(group_id) = self.group_id_by_frame(frame_sticker_id) else {
            return false;
        };
        let Some(group) = self.groups.get(&group_id) else {
            return false;
        };
        let items: Vec<StickerId> = group.items.clone();
        for sid in &items {
            if let Some(s) = self.stickers.get_mut(sid) {
                s.transform.x += delta.x;
                s.transform.y += delta.y;
                self.mark_dirty(*sid);
            }
            // Recursively move nested group frames + their children
            if let Some(Sticker { source: StickerSource::Group(child_bid), .. }) = self.stickers.get(sid) {
                let child_bid = *child_bid;
                let child_ids = self.group_stickers_with_descendants(child_bid);
                for cid in child_ids {
                    if cid != *sid {
                        if let Some(cs) = self.stickers.get_mut(&cid) {
                            cs.transform.x += delta.x;
                            cs.transform.y += delta.y;
                            self.mark_dirty(cid);
                        }
                    }
                }
            }
        }
        // Do NOT refresh frame �?the frame stays fixed while children pan.
        true
    }

    /// Shift+scroll on group frame empty area: scale only children at focus, keep frame fixed.
    pub fn scale_board_children_at(&mut self, frame_sticker_id: StickerId, factor: f32, focus: Vec2) -> bool {
        let Some(group_id) = self.group_id_by_frame(frame_sticker_id) else {
            return false;
        };
        let Some(group) = self.groups.get(&group_id) else {
            return false;
        };
        let items: Vec<StickerId> = group.items.clone();
        for sid in &items {
            self.scale_sticker_at(*sid, factor, focus);
            // Recursively scale nested group frames + their children
            if let Some(Sticker { source: StickerSource::Group(child_bid), .. }) = self.stickers.get(sid) {
                let child_bid = *child_bid;
                let child_ids = self.group_stickers_with_descendants(child_bid);
                for cid in child_ids {
                    if cid != *sid {
                        self.scale_sticker_at(cid, factor, focus);
                    }
                }
            }
        }
        self.refresh_board_and_ancestors(group_id);
        true
    }

    /// Shift+edge drag on group frame: resize the frame sticker only (no children).
    /// Children stay put; only the group window boundary changes.
    /// Temporarily switches to Fixed mode so adaptive auto-wrap doesn't undo the resize.
    /// The group returns to Adaptive on the next non-edge operation (e.g. arrange, move).
    pub fn edge_resize_board_frame_only(&mut self, frame_sticker_id: StickerId, edge: Edge, dx: f32, dy: f32) {
        self.mark_dirty(frame_sticker_id);
        let Some(group_id) = self.group_id_by_frame(frame_sticker_id) else {
            return;
        };
        // Temporarily suppress adaptive auto-wrap during edge resize.
        if let Some(group) = self.groups.get_mut(&group_id) {
            if group.size_mode == GroupSizeMode::Adaptive {
                group.edge_resize_pending = true;
            }
            group.size_mode = GroupSizeMode::Fixed;
        }
        let Some(frame) = self.stickers.get_mut(&frame_sticker_id) else {
            return;
        };

        let (dw, dh) = match edge {
            Edge::Right       => ( dx,  0.0),
            Edge::Left        => (-dx,  0.0),
            Edge::Bottom      => ( 0.0, dy),
            Edge::Top         => ( 0.0,-dy),
            Edge::BottomRight => ( dx,  dy),
            Edge::TopLeft     => (-dx, -dy),
            Edge::TopRight    => ( dx, -dy),
            Edge::BottomLeft  => (-dx,  dy),
        };

        let old_w = frame.width;
        let old_h = frame.height;
        frame.width = (frame.width + dw).max(80.0);
        frame.height = (frame.height + dh).max(60.0);
        frame.natural_width = frame.width;
        frame.natural_height = frame.height;

        if matches!(edge, Edge::Left | Edge::TopLeft | Edge::BottomLeft) {
            frame.transform.x -= frame.width - old_w;
        }
        if matches!(edge, Edge::Top | Edge::TopLeft | Edge::TopRight) {
            frame.transform.y -= frame.height - old_h;
        }
    }

    pub fn rotate_board_frame_and_descendants(&mut self, frame_sticker_id: StickerId, delta_deg: i32) -> bool {
        self.mark_all_dirty();
        let Some(group_id) = self.group_id_by_frame(frame_sticker_id) else {
            return false;
        };

        let ids = self.group_stickers_with_descendants(group_id);
        for sid in ids {
            if let Some(s) = self.stickers.get_mut(&sid) {
                s.rotate(delta_deg);
            }
        }
        self.refresh_board_and_ancestors(group_id);
        true
    }

    pub fn opacity_board_frame_and_descendants(&mut self, frame_sticker_id: StickerId, delta: f32) -> bool {
        self.mark_all_dirty();
        let Some(group_id) = self.group_id_by_frame(frame_sticker_id) else {
            return false;
        };

        let ids = self.group_stickers_with_descendants(group_id);
        for sid in ids {
            if let Some(s) = self.stickers.get_mut(&sid) {
                s.opacity = (s.opacity + delta).clamp(0.05, 1.0);
            }
        }
        true
    }

    pub fn refresh_frames_for_stickers(&mut self, ids: &[StickerId]) {
        let mut bids = HashSet::new();
        for sid in ids {
            if let Some(sticker) = self.stickers.get(sid) {
                if let Some(gid) = sticker.group_id {
                    bids.insert(gid);
                }
                if let StickerSource::Group(bid) = sticker.source {
                    bids.insert(bid);
                }
            }
        }

        for bid in bids {
            self.refresh_board_and_ancestors(bid);
        }
    }

    pub fn set_group_theme_options(&mut self, palette: Vec<u32>, cycle_enabled: bool) {
        if !palette.is_empty() {
            self.group_theme_palette = palette.into_iter().map(|c| c & 0x00FF_FFFF).collect();
            if self.next_group_theme_index >= self.group_theme_palette.len() {
                self.next_group_theme_index = 0;
            }
        }
        self.group_theme_cycle_enabled = cycle_enabled;
    }

    pub fn set_board_theme_color(&mut self, group_id: GroupId, color: u32) {
        if let Some(group) = self.groups.get_mut(&group_id) {
            group.theme_color = color & 0x00FF_FFFF;
        }
        self.refresh_board_and_ancestors(group_id);
    }

    pub fn cycle_board_theme(&mut self, group_id: GroupId, step: i32) {
        let len = self.group_theme_palette.len();
        if len == 0 {
            return;
        }
        let Some(current) = self.groups.get(&group_id).map(|b| b.theme_color) else {
            return;
        };
        let idx = self
            .group_theme_palette
            .iter()
            .position(|c| *c == current)
            .unwrap_or(0) as i32;
        let nidx = (idx + step).rem_euclid(len as i32) as usize;
        self.set_board_theme_color(group_id, self.group_theme_palette[nidx]);
    }

    pub(crate) fn move_sticker_with_descendants(&mut self, sticker_id: StickerId, delta: Vec2) {
        if let Some(sticker) = self.stickers.get_mut(&sticker_id) {
            sticker.transform.x += delta.x;
            sticker.transform.y += delta.y;
            self.mark_dirty(sticker_id);
        }

        let Some(group_id) = self.group_id_by_frame(sticker_id) else {
            return;
        };
        let items = self
            .groups
            .get(&group_id)
            .map(|b| b.items.clone())
            .unwrap_or_default();
        for sid in items {
            self.move_sticker_with_descendants(sid, delta);
        }
    }

    pub(crate) fn group_stickers_with_descendants(&self, group_id: GroupId) -> Vec<StickerId> {
        let mut set = HashSet::new();
        self.collect_board_stickers_recursive(group_id, &mut set);
        let mut out: Vec<_> = set.into_iter().collect();
        out.sort_by_key(|id| id.0);
        out
    }

    pub(crate) fn collect_board_stickers_recursive(&self, group_id: GroupId, out: &mut HashSet<StickerId>) {
        let Some(group) = self.groups.get(&group_id) else {
            return;
        };

        if let Some(fid) = group.frame_sticker_id {
            out.insert(fid);
        }
        for sid in &group.items {
            out.insert(*sid);
            if let Some(Sticker {
                source: StickerSource::Group(child_bid),
                ..
            }) = self.stickers.get(sid)
            {
                self.collect_board_stickers_recursive(*child_bid, out);
            }
        }
    }

    pub(crate) fn group_descendants(&self, group_id: GroupId) -> HashSet<StickerId> {
        let mut out = HashSet::new();
        if let Some(group) = self.groups.get(&group_id) {
            for sid in &group.items {
                out.insert(*sid);
                if let Some(Sticker {
                    source: StickerSource::Group(child_bid),
                    ..
                }) = self.stickers.get(sid)
                {
                    out.extend(self.group_descendants(*child_bid));
                }
            }
        }
        out
    }

    /// Collect all sticker IDs that would be affected by moving a group frame
    /// (the frame itself + all descendants).
    pub fn affected_ids_for_frame(&self, frame_sticker_id: StickerId) -> Vec<StickerId> {
        let mut ids = vec![frame_sticker_id];
        if let Some(group_id) = self.group_id_by_frame(frame_sticker_id) {
            ids.extend(self.group_descendants(group_id));
        }
        ids
    }

    pub(crate) fn refresh_board_and_ancestors(&mut self, mut group_id: GroupId) {
        loop {
            self.refresh_board_frame(group_id);
            let Some(frame_id) = self
                .groups
                .get(&group_id)
                .and_then(|b| b.frame_sticker_id)
            else {
                break;
            };
            let Some(parent_id) = self
                .stickers
                .get(&frame_id)
                .and_then(|s| s.group_id)
            else {
                break;
            };
            group_id = parent_id;
        }
    }

    pub(crate) fn next_group_theme_color(&mut self) -> u32 {
        if self.group_theme_palette.is_empty() {
            return default_board_theme_color();
        }
        let idx = self.next_group_theme_index.min(self.group_theme_palette.len() - 1);
        let color = self.group_theme_palette[idx] & 0x00FF_FFFF;
        if self.group_theme_cycle_enabled {
            self.next_group_theme_index = (idx + 1) % self.group_theme_palette.len();
        }
        color
    }

}


