use std::collections::HashSet;
use std::io;

use crate::sticker::sticker_core::{GroupAlignment, GroupId, StickerManager};
use crate::sticker::sticker_view::StickerViewManager;

/// Group view is now implemented as a sticker-view variant.
///
/// Instead of owning a separate rendering stack, an opened group exposes its
/// member stickers directly through the shared sticker windows so all pointer
/// interactions stay consistent with normal stickers.
pub struct GroupViewManager {
    opened_boards: HashSet<GroupId>,
    /// Stickers auto-revealed while an opened group is being represented by
    /// sticker_view windows. They should be hidden again when that group closes.
    auto_revealed: HashSet<crate::sticker_core::StickerId>,
}

impl GroupViewManager {
    pub fn new() -> Self {
        Self {
            opened_boards: HashSet::new(),
            auto_revealed: HashSet::new(),
        }
    }

    pub fn open_board(&mut self, group_id: GroupId, manager: &mut StickerManager) {
        if manager.groups.contains_key(&group_id) {
            self.opened_boards.insert(group_id);

            if let Some(group) = manager.groups.get(&group_id) {
                for sid in &group.items {
                    if let Some(sticker) = manager.stickers.get_mut(sid) {
                        if !sticker.visible {
                            sticker.visible = true;
                            manager.hidden.remove(sid);
                            self.auto_revealed.insert(*sid);
                        }
                    }
                }
            }
        }
    }

    pub fn close_board(&mut self, group_id: GroupId) {
        self.opened_boards.remove(&group_id);
    }

    pub fn create_empty_board(
        &mut self,
        manager: &mut StickerManager,
        name: &str,
    ) -> io::Result<GroupId> {
        let group_id = manager.create_board(name.to_string());
        self.opened_boards.insert(group_id);
        Ok(group_id)
    }

    /// Keep opened group state in sync and expose group items via sticker_view.
    pub fn pump(&mut self, manager: &mut StickerManager, view: &mut StickerViewManager) {
        // Remove stale group handles.
        self.opened_boards
            .retain(|bid| manager.groups.contains_key(bid));

        // Opened group items are represented by normal sticker windows so they
        // inherit the exact same rendering and pointer behavior as sticker_view.
        let mut changed = false;

        // Reveal group members that are currently hidden because of grouping.
        // We only auto-reveal hidden members and track them so we can safely
        // re-hide on group close without touching unrelated visibility changes.
        for bid in self.opened_boards.iter().copied().collect::<Vec<_>>() {
            let Some(group) = manager.groups.get(&bid) else {
                continue;
            };
            // Don't auto-reveal children of minimized groups.
            if group.minimized {
                continue;
            }
            // Don't auto-reveal children of groups whose frame is hidden
            // (e.g. parent group is minimized).
            if let Some(frame_id) = group.frame_sticker_id {
                if let Some(frame) = manager.stickers.get(&frame_id) {
                    if !frame.visible {
                        continue;
                    }
                }
            }
            let items = group.items.clone();
            for sid in items {
                if let Some(sticker) = manager.stickers.get_mut(&sid) {
                    if !sticker.visible && !manager.minimize_hidden.contains(&sid) {
                        sticker.visible = true;
                        manager.hidden.remove(&sid);
                        self.auto_revealed.insert(sid);
                        changed = true;
                    }
                }
            }
        }

        // Reconcile auto-revealed stickers when group membership changes,
        // group closes, or sticker is manually made hidden again.
        for sid in self.auto_revealed.clone() {
            let Some(sticker) = manager.stickers.get_mut(&sid) else {
                self.auto_revealed.remove(&sid);
                continue;
            };

            match sticker.group_id {
                Some(bid) if self.opened_boards.contains(&bid) => {
                    // If user hid it manually while group is still open, stop
                    // treating it as an auto-revealed sticker.
                    if !sticker.visible {
                        self.auto_revealed.remove(&sid);
                    }
                }
                Some(_) => {
                    sticker.visible = false;
                    manager.hidden.insert(sid);
                    self.auto_revealed.remove(&sid);
                    changed = true;
                }
                None => {
                    // Ungrouped stickers should remain as-is.
                    self.auto_revealed.remove(&sid);
                }
            }
        }

        if changed {
            let _ = view.sync_with_manager(manager);
        }
    }

    pub fn show_hidden_stickers(&mut self, manager: &mut StickerManager) {
        let mut to_show = Vec::new();
        for bid in &self.opened_boards {
            if let Some(group) = manager.groups.get(bid) {
                for sid in &group.items {
                    if manager.hidden.contains(sid) {
                        to_show.push(*sid);
                    }
                }
            }
        }

        for sid in to_show {
            if let Some(sticker) = manager.stickers.get_mut(&sid) {
                sticker.visible = true;
                manager.hidden.remove(&sid);
            }
        }
    }



    pub fn align_board(
        &mut self,
        group_id: GroupId,
        alignment: GroupAlignment,
        manager: &mut StickerManager,
    ) {
        manager.align_board(group_id, alignment);
    }

    pub fn normalize_board(&mut self, group_id: GroupId, manager: &mut StickerManager) {
        manager.normalize_board(group_id);
    }

    /// After loading a layout from disk, re-populate `opened_boards` for
    /// every group that has at least one visible child.  This ensures
    /// `pump()` keeps those groups' items revealed correctly.
    pub fn restore_opened_boards(&mut self, manager: &StickerManager) {
        for (bid, group) in &manager.groups {
            let any_visible = group.items.iter().any(|sid| {
                manager.stickers.get(sid).map_or(false, |s| s.visible)
            });
            if any_visible {
                self.opened_boards.insert(*bid);
            }
        }
    }
}
