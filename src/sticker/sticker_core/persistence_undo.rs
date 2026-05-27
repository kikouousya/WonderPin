use super::*;

impl StickerManager {
    pub(crate) fn snapshot_layout(&self) -> Layout {
        Layout {
            stickers: self.stickers.values().cloned().collect(),
            groups: self.groups.values().cloned().collect(),
            next_sticker_id: self.next_sticker_id,
            next_board_id: self.next_board_id,
            layout_visible: self.layout_visible,
        }
    }

    pub(crate) fn read_layout_file(layout_file: &Path) -> io::Result<Layout> {
        let payload = fs::read(layout_file)?;
        serde_json::from_slice(&payload).map_err(|err| io::Error::other(err.to_string()))
    }

    pub(crate) fn write_layout_file(layout_file: &Path, layout: &Layout) -> io::Result<()> {
        if let Some(parent) = layout_file.parent() {
            fs::create_dir_all(parent)?;
        }

        let payload = serde_json::to_vec_pretty(layout)
            .map_err(|err| io::Error::other(err.to_string()))?;
        fs::write(layout_file, payload)
    }

    pub fn save_layout(&self, layout_file: &Path) -> io::Result<()> {
        Self::write_layout_file(layout_file, &self.snapshot_layout())
    }

    pub fn load_layout(&mut self, layout_file: &Path) -> io::Result<()> {
        let layout = Self::read_layout_file(layout_file)?;

        self.stickers = layout.stickers.into_iter().map(|s| (s.id, s)).collect();
        self.groups = layout.groups.into_iter().map(|b| (b.id, b)).collect();
        self.next_sticker_id = layout.next_sticker_id;
        self.next_board_id = layout.next_board_id;
        self.layout_visible = layout.layout_visible;
        self.next_z_order = self
            .stickers
            .values()
            .map(|s| s.z_order)
            .max()
            .unwrap_or(0)
            + 1;
        self.selection.clear();
        self.rebuild_hidden_set();
        self.rebuild_minimize_hidden();

        // Ensure every group frame has z_order strictly below its children.
        // The saved layout may have stale z_order values.
        self.fix_board_frame_z_orders();

        self.undo_stack.clear();
        self.redo_stack.clear();
        self.pending_undo = None;

        self.mark_all_dirty();
        Ok(())
    }

    /// Reconstruct `minimize_hidden` from the current group data.
    /// Must be called after `load_layout` because `minimize_hidden` is not
    /// persisted in the `Layout` struct.
    pub(crate) fn rebuild_minimize_hidden(&mut self) {
        self.minimize_hidden.clear();
        for group in self.groups.values() {
            if group.minimized {
                for sid in &group.items {
                    self.minimize_hidden.insert(*sid);
                }
                if let Some(fid) = group.frame_sticker_id {
                    self.minimize_hidden.insert(fid);
                }
            }
        }
    }

    // ── Execute command ──

    pub fn execute_command(&mut self, command: StickerCommand) -> io::Result<()> {
        match command {
            StickerCommand::Hide => self.hide_selected(),
            StickerCommand::Solo => self.solo_selected(),
            StickerCommand::ShowAllHidden => self.show_all_hidden(),
            StickerCommand::DeleteToTrash(dir) => {
                let _ = self.delete_selected_to_trash(&dir)?;
            }
            StickerCommand::Group(name) => {
                let _ = self.group_selected(name);
            }
            StickerCommand::Ungroup(group_id) => self.ungroup(group_id),
            StickerCommand::Rotate(deg) => self.rotate_selected(deg),
            StickerCommand::Mirror => self.mirror_selected(),
            StickerCommand::SetOpacity(opacity) => self.set_selected_opacity(opacity),
            StickerCommand::MoveBy(delta) => self.move_selected(delta),
            StickerCommand::ScaleBy(factor) => self.scale_selected(factor),
            StickerCommand::ApplyFilter(filter) => self.apply_filter_selected(filter),
            StickerCommand::MoveFilesToFolder(folder) => {
                let _ = self.move_selected_files_to_folder(&folder)?;
            }
            StickerCommand::Lock => {
                let ids: Vec<_> = self.selection.iter().copied().collect();
                self.push_undo_snapshot(&ids, |this| {
                    for id in &ids {
                        if let Some(s) = this.stickers.get_mut(id) {
                            s.locked = true;
                        }
                        this.mark_dirty(*id);
                    }
                });
            }
            StickerCommand::Unlock => {
                let ids: Vec<_> = self.selection.iter().copied().collect();
                self.push_undo_snapshot(&ids, |this| {
                    for id in &ids {
                        if let Some(s) = this.stickers.get_mut(id) {
                            s.locked = false;
                        }
                        this.mark_dirty(*id);
                    }
                });
            }
        }
        Ok(())
    }

    // ── Undo / Redo ──

    /// Returns `true` when a continuous undo group is already in flight.
    pub fn has_pending_undo(&self) -> bool {
        self.pending_undo.is_some()
    }

    /// Begin a snapshot for a group of stickers before a continuous operation
    /// (drag, rotate, edge resize, etc.). If a pending group already exists for
    /// different sticker IDs, it is committed first so the previous operation is
    /// not lost.
    pub fn begin_undo_group(&mut self, ids: &[StickerId]) {
        if let Some(ref existing) = self.pending_undo {
            // Auto-commit the existing pending group if the tracked IDs differ
            // (e.g. user scrolled on sticker A, now scrolling on sticker B).
            let existing_ids: HashSet<StickerId> = existing.iter().map(|(id, _)| *id).collect();
            let new_ids: HashSet<StickerId> = ids.iter().copied().collect();
            if existing_ids == new_ids {
                return; // Same IDs — continue accumulating into the existing group.
            }
            // Different IDs — commit the previous group before starting a new one.
            self.commit_undo_group();
        }
        let snapshots = ids
            .iter()
            .filter_map(|id| self.stickers.get(id).map(|s| (*id, s.clone())))
            .collect();
        self.pending_undo = Some(snapshots);
    }

    /// Commit the pending undo group. Pushes a `StickerStates` entry if anything changed.
    pub fn commit_undo_group(&mut self) {
        let Some(old_states) = self.pending_undo.take() else {
            return;
        };
        let new_states: Vec<_> = old_states
            .iter()
            .filter_map(|(id, _)| self.stickers.get(id).map(|s| (*id, s.clone())))
            .collect();
        if old_states != new_states {
            self.undo_stack.push(UndoEntry::StickerStates {
                old_states,
                new_states,
            });
            self.redo_stack.clear();
        }
    }

    /// Snapshot sticker states, apply a one-shot operation, then push undo if changed.
    pub fn push_undo_snapshot(&mut self, ids: &[StickerId], f: impl FnOnce(&mut Self)) {
        let old_states: Vec<_> = ids
            .iter()
            .filter_map(|id| self.stickers.get(id).map(|s| (*id, s.clone())))
            .collect();
        f(self);
        let new_states: Vec<_> = old_states
            .iter()
            .filter_map(|(id, _)| self.stickers.get(id).map(|s| (*id, s.clone())))
            .collect();
        if old_states != new_states {
            self.undo_stack.push(UndoEntry::StickerStates {
                old_states,
                new_states,
            });
            self.redo_stack.clear();
        }
    }

    pub fn undo(&mut self) {
        self.commit_undo_group();
        let Some(entry) = self.undo_stack.pop() else {
            return;
        };
        self.apply_undo_entry(entry, true);
        self.mark_all_dirty();
    }

    pub fn redo(&mut self) {
        self.commit_undo_group();
        let Some(entry) = self.redo_stack.pop() else {
            return;
        };
        self.apply_undo_entry(entry, false);
        self.mark_all_dirty();
    }

    /// Clear the undo/redo stacks (e.g. after a layout switch).
    pub fn clear_undo_redo(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.pending_undo = None;
    }

    /// Return a human-readable summary of the undo and redo stacks for debugging.
    /// Each element is `(label, is_undo_stack)` where `is_undo_stack=true` means it
    /// comes from the undo stack and `false` means it is on the redo stack.
    /// Items are ordered from oldest to newest within each stack.
    pub fn undo_history_summary(&self) -> (Vec<String>, Vec<String>) {
        fn describe(entry: &UndoEntry) -> String {
            match entry {
                UndoEntry::StickerAdded(id) => format!("Add sticker #{}", id.0),
                UndoEntry::StickerRemoved(s) => format!("Remove #{} ({})", s.id.0, s.name),
                UndoEntry::StickerTransform { id, old, new } => {
                    let mut changes = Vec::new();
                    if (old.x - new.x).abs() > 0.5 || (old.y - new.y).abs() > 0.5 {
                        changes.push(format!("pos({:.0},{:.0})→({:.0},{:.0})", old.x, old.y, new.x, new.y));
                    }
                    if (old.scale - new.scale).abs() > 0.001 {
                        changes.push(format!("scale {:.2}→{:.2}", old.scale, new.scale));
                    }
                    if old.rotation_deg != new.rotation_deg {
                        changes.push(format!("rot {}°→{}°", old.rotation_deg, new.rotation_deg));
                    }
                    format!("Transform #{} [{}]", id.0, changes.join(", "))
                }
                UndoEntry::StickerOpacity { id, old, new } => {
                    format!("Opacity #{} {:.0}%→{:.0}%", id.0, old * 100.0, new * 100.0)
                }
                UndoEntry::GroupCreated(gid) => format!("Create group #{}", gid.0),
                UndoEntry::GroupRemoved { group, .. } => {
                    format!("Remove group #{} ({})", group.id.0, group.name)
                }
                UndoEntry::GroupStates { old_boards, old_stickers, .. } => {
                    format!(
                        "Group states ({}g, {}s)",
                        old_boards.len(),
                        old_stickers.len()
                    )
                }
                UndoEntry::StickerStates { old_states, new_states } => {
                    describe_sticker_states(old_states, new_states)
                }
                UndoEntry::MultiOp(entries) => {
                    let inner: Vec<String> = entries.iter().map(describe).collect();
                    format!("Multi({}) [{}]", entries.len(), inner.join("; "))
                }
            }
        }
        let undo: Vec<String> = self.undo_stack.iter().map(describe).collect();
        let redo: Vec<String> = self.redo_stack.iter().map(describe).collect();
        (undo, redo)
    }
}

/// Describe what changed between old and new sticker states in a `StickerStates` entry.
fn describe_sticker_states(
    old_states: &[(StickerId, Sticker)],
    new_states: &[(StickerId, Sticker)],
) -> String {
    use std::collections::HashMap;
    let old_map: HashMap<StickerId, &Sticker> = old_states.iter().map(|(id, s)| (*id, s)).collect();
    let new_map: HashMap<StickerId, &Sticker> = new_states.iter().map(|(id, s)| (*id, s)).collect();

    let mut parts: Vec<String> = Vec::new();

    for (id, old) in &old_map {
        if let Some(new) = new_map.get(id) {
            let changes = diff_sticker(old, new);
            if !changes.is_empty() {
                parts.push(format!("#{} {} [{}]", id.0, old.name, changes.join(", ")));
            }
        } else {
            parts.push(format!("#{} {} removed", id.0, old.name));
        }
    }
    for (id, new) in &new_map {
        if !old_map.contains_key(id) {
            parts.push(format!("#{} {} added", id.0, new.name));
        }
    }

    if parts.is_empty() {
        let ids: Vec<String> = old_states.iter().map(|(id, _)| format!("#{}", id.0)).collect();
        return format!("States ({}) no diff", ids.join(","));
    }
    if parts.len() == 1 {
        return parts.into_iter().next().unwrap();
    }
    format!("States({}): {}", old_states.len(), parts.join("; "))
}

fn diff_sticker(old: &Sticker, new: &Sticker) -> Vec<String> {
    let mut changes = Vec::new();
    let ot = &old.transform;
    let nt = &new.transform;
    if (ot.x - nt.x).abs() > 0.5 || (ot.y - nt.y).abs() > 0.5 {
        changes.push(format!("pos({:.0},{:.0})→({:.0},{:.0})", ot.x, ot.y, nt.x, nt.y));
    }
    if (ot.scale - nt.scale).abs() > 0.001 {
        changes.push(format!("scale {:.2}→{:.2}", ot.scale, nt.scale));
    }
    if ot.rotation_deg != nt.rotation_deg {
        changes.push(format!("rot {}°→{}°", ot.rotation_deg, nt.rotation_deg));
    }
    if (old.opacity - new.opacity).abs() > 0.001 {
        changes.push(format!("opacity {:.0}%→{:.0}%", old.opacity * 100.0, new.opacity * 100.0));
    }
    if old.visible != new.visible {
        changes.push(format!("visible {}→{}", old.visible, new.visible));
    }
    if old.locked != new.locked {
        changes.push(format!("locked {}→{}", old.locked, new.locked));
    }
    if old.mirrored != new.mirrored {
        changes.push("mirrored".into());
    }
    if old.mirrored_vertical != new.mirrored_vertical {
        changes.push("mirrored_vertical".into());
    }
    if old.group_id != new.group_id {
        changes.push(format!("group {:?}→{:?}", old.group_id, new.group_id));
    }
    if (old.width - new.width).abs() > 0.5 || (old.height - new.height).abs() > 0.5 {
        changes.push(format!("size {:.0}x{:.0}→{:.0}x{:.0}", old.width, old.height, new.width, new.height));
    }
    if old.crop != new.crop {
        changes.push("crop".into());
    }
    if old.filters != new.filters {
        changes.push("filters".into());
    }
    if old.z_order != new.z_order {
        changes.push(format!("z {}→{}", old.z_order, new.z_order));
    }
    if old.always_on_top != new.always_on_top {
        changes.push(format!("topmost {}→{}", old.always_on_top, new.always_on_top));
    }
    changes
}

impl StickerManager {
    pub(crate) fn apply_undo_entry(&mut self, entry: UndoEntry, is_undo: bool) {
        let inverse = self.apply_undo_entry_inner(entry, is_undo);
        if is_undo {
            self.redo_stack.push(inverse);
        } else {
            self.undo_stack.push(inverse);
        }
    }

    pub(crate) fn apply_undo_entry_inner(&mut self, entry: UndoEntry, is_undo: bool) -> UndoEntry {
        match entry {
            UndoEntry::StickerAdded(id) => {
                // Undo add = remove
                if let Some(sticker) = self.stickers.remove(&id) {
                    self.selection.remove(&id);
                    self.hidden.remove(&id);
                    for group in self.groups.values_mut() {
                        group.items.retain(|bid| *bid != id);
                    }
                    UndoEntry::StickerRemoved(sticker)
                } else {
                    UndoEntry::MultiOp(vec![])
                }
            }
            UndoEntry::StickerRemoved(sticker) => {
                // Undo remove = re-add; also restore source file from trash if applicable
                let id = sticker.id;
                if let StickerSource::File(ref src_path) = sticker.source {
                    if !src_path.exists() {
                        // Try to restore from .trash in the active layout folder
                        if let Some(ref root) = self.active_layout_root {
                            let trash_dir = root.join(".trash");
                            if let Some(file_name) = src_path.file_name() {
                                let trash_src = trash_dir.join(file_name);
                                if trash_src.exists() {
                                    let _ = fs::rename(&trash_src, src_path);
                                } else {
                                    // Check with id-prefixed name
                                    let unique_name = format!("{}-{}", id.0,
                                        file_name.to_string_lossy());
                                    let trash_src2 = trash_dir.join(&unique_name);
                                    if trash_src2.exists() {
                                        let _ = fs::rename(&trash_src2, src_path);
                                    }
                                }
                            }
                        }
                    }
                }
                self.stickers.insert(id, sticker);
                UndoEntry::StickerAdded(id)
            }
            UndoEntry::StickerTransform { id, old, new } => {
                if let Some(s) = self.stickers.get_mut(&id) {
                    s.transform = if is_undo { old.clone() } else { new.clone() };
                }
                UndoEntry::StickerTransform {
                    id,
                    old: new,
                    new: old,
                }
            }
            UndoEntry::StickerOpacity { id, old, new } => {
                if let Some(s) = self.stickers.get_mut(&id) {
                    s.opacity = if is_undo { old } else { new };
                }
                UndoEntry::StickerOpacity {
                    id,
                    old: new,
                    new: old,
                }
            }
            UndoEntry::GroupCreated(group_id) => {
                // Undo group = ungroup
                if let Some(group) = self.groups.remove(&group_id) {
                    let mut sticker_groups = Vec::new();
                    for id in &group.items {
                        if let Some(s) = self.stickers.get_mut(id) {
                            sticker_groups.push((*id, s.group_id));
                            s.group_id = None;
                            s.visible = true;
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
                    UndoEntry::GroupRemoved {
                        group,
                        frame_sticker,
                        sticker_groups,
                    }
                } else {
                    UndoEntry::MultiOp(vec![])
                }
            }
            UndoEntry::GroupRemoved {
                group,
                frame_sticker,
                sticker_groups,
            } => {
                // Undo ungroup = re-group
                let group_id = group.id;
                let minimized = group.minimized;
                for (id, group) in &sticker_groups {
                    if let Some(s) = self.stickers.get_mut(id) {
                        s.group_id = *group;
                        if minimized {
                            // Group was minimized when ungrouped �?restore
                            // children as hidden.
                            s.visible = false;
                            self.hidden.insert(*id);
                        }
                        // If the group was NOT minimized the children were
                        // visible before the ungroup, so leave them visible.
                        // GroupViewManager.pump() will pick them up on the
                        // next cycle.
                    }
                }
                // Restore the frame sticker before re-inserting the group so
                // that refresh_board_frame can find and update it.
                if let Some(fs) = frame_sticker {
                    self.stickers.insert(fs.id, fs);
                }
                self.groups.insert(group_id, group);
                self.refresh_board_frame(group_id);
                UndoEntry::GroupCreated(group_id)
            }
            UndoEntry::GroupStates {
                old_boards,
                new_boards,
                old_stickers,
                new_stickers,
            } => {
                let target_boards = if is_undo { &old_boards } else { &new_boards };
                let target_stickers = if is_undo { &old_stickers } else { &new_stickers };

                let mut group_ids = HashSet::new();
                for b in &old_boards {
                    group_ids.insert(b.id);
                }
                for b in &new_boards {
                    group_ids.insert(b.id);
                }

                let mut sticker_ids = HashSet::new();
                for s in &old_stickers {
                    sticker_ids.insert(s.id);
                }
                for s in &new_stickers {
                    sticker_ids.insert(s.id);
                }

                for bid in &group_ids {
                    self.groups.remove(bid);
                }
                for sid in &sticker_ids {
                    self.stickers.remove(sid);
                    self.hidden.remove(sid);
                    self.selection.remove(sid);
                    self.minimize_hidden.remove(sid);
                }

                for b in target_boards {
                    self.groups.insert(b.id, b.clone());
                }
                for s in target_stickers {
                    self.stickers.insert(s.id, s.clone());
                }

                for group in self.groups.values_mut() {
                    group.items.retain(|sid| self.stickers.contains_key(sid));
                    if let Some(fid) = group.frame_sticker_id
                        && !self.stickers.contains_key(&fid)
                    {
                        group.frame_sticker_id = None;
                    }
                }

                self.rebuild_hidden_set();
                self.rebuild_minimize_hidden();

                UndoEntry::GroupStates {
                    old_boards: new_boards,
                    new_boards: old_boards,
                    old_stickers: new_stickers,
                    new_stickers: old_stickers,
                }
            }
            UndoEntry::MultiOp(entries) => {
                let mut inverses = Vec::new();
                let ops: Vec<_> = if is_undo {
                    entries.into_iter().rev().collect()
                } else {
                    entries
                };
                for e in ops {
                    let inv = self.apply_undo_entry_inner(e, is_undo);
                    inverses.push(inv);
                }
                UndoEntry::MultiOp(inverses)
            }
            UndoEntry::StickerStates {
                old_states,
                new_states,
            } => {
                let target = if is_undo { &old_states } else { &new_states };
                for (id, sticker) in target {
                    self.stickers.insert(*id, sticker.clone());
                }
                self.rebuild_hidden_set();
                UndoEntry::StickerStates {
                    old_states: new_states,
                    new_states: old_states,
                }
            }
        }
    }

    // ── Private ──

    pub(crate) fn import_paths(&mut self, paths: Vec<PathBuf>) -> io::Result<ImportOutcome> {
        // Expand directories into their supported files; skip non-existent.
        let mut expanded: Vec<PathBuf> = Vec::new();
        for path in paths {
            if !path.exists() { continue; }
            if path.is_dir() {
                if let Ok(files) = collect_folder_files(&path) {
                    expanded.extend(files);
                }
            } else {
                expanded.push(path);
            }
        }

        let ids: Vec<_> = expanded
            .into_iter()
            .map(|path| {
                let kind = guess_kind_from_path(&path);
                self.add_sticker_no_undo(StickerSource::File(path), kind, 512.0, 512.0, true)
            })
            .collect();

        // Record the batch as a single atomic undo entry.
        if !ids.is_empty() {
            let entries: Vec<UndoEntry> = ids.iter().map(|id| UndoEntry::StickerAdded(*id)).collect();
            self.undo_stack.push(UndoEntry::MultiOp(entries));
            self.redo_stack.clear();
        }

        Ok(ImportOutcome {
            sticker_ids: ids,
            group_id: None,
        })
    }

    pub(crate) fn collect_board_subtree(
        &self,
        group_id: GroupId,
        group_ids: &mut HashSet<GroupId>,
        sticker_ids: &mut HashSet<StickerId>,
    ) {
        if !group_ids.insert(group_id) {
            return;
        }
        let Some(group) = self.groups.get(&group_id) else {
            return;
        };

        if let Some(frame_id) = group.frame_sticker_id {
            sticker_ids.insert(frame_id);
        }

        for sid in &group.items {
            if !sticker_ids.insert(*sid) {
                continue;
            }
            if let Some(Sticker {
                source: StickerSource::Group(child_bid),
                ..
            }) = self.stickers.get(sid)
            {
                self.collect_board_subtree(*child_bid, group_ids, sticker_ids);
            }
        }
    }

    pub(crate) fn import_many_paths(
        &mut self,
        paths: Vec<PathBuf>,
        decision: FolderImportDecision,
    ) -> io::Result<ImportOutcome> {
        if matches!(decision.target, FolderImportTarget::NewLayout) {
            if let Some(root) = &self.active_layout_root {
                let file = root.join(format!("layout-{}.layoutdata", self.next_board_id));
                self.save_layout(&file)?;
            }
        }

        let mut created = Vec::new();
        let limit = decision.visible_limit.max(1);

        for (index, path) in paths.into_iter().enumerate() {
            if !path.exists() || !is_supported_file(&path) {
                continue;
            }

            let id = self.add_sticker_no_undo(
                StickerSource::File(path),
                StickerKind::Image,
                512.0,
                512.0,
                index < limit,
            );
            if index >= limit {
                self.hidden.insert(id);
                self.unposted.insert(id);
            }
            created.push(id);
        }

        // Record the batch as a single atomic undo entry.
        if !created.is_empty() {
            let entries: Vec<UndoEntry> = created.iter().map(|id| UndoEntry::StickerAdded(*id)).collect();
            self.undo_stack.push(UndoEntry::MultiOp(entries));
            self.redo_stack.clear();
        }

        // Use DP-based packing for visible stickers.
        let visible_ids: Vec<StickerId> = created.iter().copied().take(limit).collect();
        self.arrange_stickers_dp(&visible_ids);

        if matches!(decision.mode, FolderImportMode::OneBoard) {
            self.selection = created.iter().copied().collect();
            let group_id = self.group_selected("Imported Folder Group");
            Ok(ImportOutcome {
                sticker_ids: created,
                group_id,
            })
        } else {
            Ok(ImportOutcome {
                sticker_ids: created,
                group_id: None,
            })
        }
    }

    pub(crate) fn add_sticker(
        &mut self,
        source: StickerSource,
        kind: StickerKind,
        width: f32,
        height: f32,
        visible: bool,
    ) -> StickerId {
        let id = self.add_sticker_no_undo(source, kind, width, height, visible);
        self.undo_stack.push(UndoEntry::StickerAdded(id));
        self.redo_stack.clear();
        self.mark_dirty(id);
        id
    }

    /// Add a sticker without pushing an individual undo entry.
    /// Used by batch import paths where a single MultiOp wraps all additions.
    pub(crate) fn add_sticker_no_undo(
        &mut self,
        source: StickerSource,
        kind: StickerKind,
        width: f32,
        height: f32,
        visible: bool,
    ) -> StickerId {
        let id = StickerId(self.next_sticker_id);
        self.next_sticker_id += 1;

        let name = match &source {
            StickerSource::File(path) => path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("sticker")
                .to_string(),
            StickerSource::Folder(path) => format!("folder:{}", path.display()),
            StickerSource::Text(_) => "text-sticker".to_string(),
            StickerSource::Html(_) => "html-sticker".to_string(),
            StickerSource::Buffer(_) => "buffer-sticker".to_string(),
            StickerSource::WebUrl(url) => format!("web:{}", &url[..url.len().min(40)]),
            StickerSource::Group(group_id) => format!("group-{}", group_id.0),
        };

        let z = self.next_z_order;
        self.next_z_order += 1;

        let (resolved_w, resolved_h, resolved_kind) =
            infer_sticker_geometry_and_kind(&source, kind, width, height);

        self.stickers.insert(
            id,
            Sticker {
                id,
                name,
                kind: resolved_kind,
                source,
                transform: Transform2D {
                    x: 0.0,
                    y: 0.0,
                    scale: 1.0,
                    rotation_deg: 0,
                },
                width: resolved_w,
                height: resolved_h,
                natural_width: resolved_w,
                natural_height: resolved_h,
                opacity: 1.0,
                mirrored: false,
                mirrored_vertical: false,
                visible,
                ignore_transparent_click: true,
                thumbnail: None,
                crop: None,
                view_rotation_deg: 0,
                group_id: None,
                filters: Vec::new(),
                theme_color: None,
                z_order: z,
                always_on_top: true,
                locked: false,
                font_scale: 1.0,
                wanderer_meta: None,
                detail_inspect_saved: None,
                thumbnail_saved: None,
                group_enlarge_saved: None,
            },
        );

        self.mark_dirty(id);
        id
    }

    pub(crate) fn default_import_decision() -> FolderImportDecision {
        FolderImportDecision {
            target: FolderImportTarget::CurrentLayout,
            mode: FolderImportMode::SeparateStickers,
            visible_limit: DEFAULT_MULTI_PASTE_VISIBLE_LIMIT,
            layout_preset: LayoutMode::Comprehensive,
            overlap_ratio: 0.0,
        }
    }
}


