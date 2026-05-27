use super::*;

impl StickerManager {
    pub fn new() -> Self {
        Self::default()
    }

    // ── Dirty tracking ──

    /// Mark a single sticker as needing sync.
    #[inline]
    pub fn mark_dirty(&mut self, id: StickerId) {
        if !self.dirty_all {
            self.dirty_ids.insert(id);
        }
    }

    /// Mark all stickers as needing sync (for bulk operations).
    /// Also marks z-order as dirty since bulk operations typically
    /// involve structural changes.
    #[inline]
    pub fn mark_all_dirty(&mut self) {
        self.dirty_all = true;
        self.dirty_ids.clear();
        self.z_dirty = true;
    }

    /// Mark z-order as needing a re-pass.
    #[inline]
    pub fn mark_z_dirty(&mut self) {
        self.z_dirty = true;
    }

    /// Clear dirty state after sync.
    #[inline]
    pub fn clear_dirty(&mut self) {
        self.dirty_all = false;
        self.dirty_ids.clear();
        self.z_dirty = false;
    }

    // ── Root management ──

    pub fn register_root(&mut self, path: impl Into<PathBuf>) {
        let p = path.into();
        let _ = fs::create_dir_all(&p);
        self.registered_roots.insert(p);
    }

    pub fn unregister_root(&mut self, path: &Path) {
        self.registered_roots.remove(path);
    }

    pub fn set_active_layout_root(&mut self, root: impl Into<PathBuf>) {
        let r = root.into();
        let _ = fs::create_dir_all(&r);
        self.active_layout_root = Some(r);
    }

    // ── Hotkeys ──

    pub fn register_hotkey(
        &mut self,
        action: impl Into<String>,
        key: impl Into<String>,
        scope: HotkeyScope,
    ) {
        self.hotkeys.bind(action, key, scope);
    }

    // ── Import ──

    pub fn import_clipboard(
        &mut self,
        payload: ClipboardPayload,
        decision: Option<FolderImportDecision>,
    ) -> io::Result<ImportOutcome> {
        match payload {
            ClipboardPayload::Paths(paths) => {
                let threshold = self.multi_paste_threshold;
                if paths.len() > threshold {
                    let mut dec = decision.unwrap_or(self.current_import_decision());
                    dec.visible_limit = self.multi_paste_visible_limit;
                    self.import_many_paths(paths, dec)
                } else {
                    self.import_paths(paths)
                }
            }
            ClipboardPayload::Folder(folder) => {
                let files = collect_folder_files(&folder)?;
                let mut dec = decision.unwrap_or(self.current_import_decision());
                dec.visible_limit = self.multi_paste_visible_limit;
                self.import_many_paths(files, dec)
            }
            ClipboardPayload::Text(text) => {
                let dims = estimate_text_dimensions(&text);
                Ok(ImportOutcome {
                    sticker_ids: vec![self.add_sticker(
                        StickerSource::Text(text),
                        StickerKind::Text,
                        dims.0,
                        dims.1,
                        true,
                    )],
                    group_id: None,
                })
            }
            ClipboardPayload::Html(html) => {
                // Try to extract image data from HTML first.
                let parsed = parse_html_content(&html);
                match parsed {
                    HtmlParseResult::ImageBuffers(buffers) => {
                        let mut ids = Vec::new();
                        for buf in buffers {
                            // Save HTML-extracted images to layout folder
                            let (source, kind) = match self.save_buffer_to_layout_folder(&buf, "png") {
                                Ok(path) => (StickerSource::File(path), StickerKind::Image),
                                Err(_) => (StickerSource::Buffer(buf), StickerKind::Buffer),
                            };
                            let id = self.add_sticker(
                                source,
                                kind,
                                640.0,
                                360.0,
                                true,
                            );
                            ids.push(id);
                        }
                        if ids.is_empty() {
                            // Fallback to text if no images were extracted.
                            let text = strip_html_tags(&html);
                            let dims = estimate_text_dimensions(&text);
                            ids.push(self.add_sticker(
                                StickerSource::Text(text),
                                StickerKind::Text,
                                dims.0,
                                dims.1,
                                true,
                            ));
                        }
                        Ok(ImportOutcome {
                            sticker_ids: ids,
                            group_id: None,
                        })
                    }
                    HtmlParseResult::ImageUrls(urls) => {
                        let mut ids = Vec::new();
                        for url in urls {
                            let id = self.add_sticker(
                                StickerSource::WebUrl(url),
                                StickerKind::Image,
                                512.0,
                                512.0,
                                true,
                            );
                            ids.push(id);
                        }
                        if ids.is_empty() {
                            let text = strip_html_tags(&html);
                            let dims = estimate_text_dimensions(&text);
                            ids.push(self.add_sticker(
                                StickerSource::Text(text),
                                StickerKind::Text,
                                dims.0,
                                dims.1,
                                true,
                            ));
                        }
                        Ok(ImportOutcome {
                            sticker_ids: ids,
                            group_id: None,
                        })
                    }
                    HtmlParseResult::TextOnly(text) => {
                        let dims = estimate_text_dimensions(&text);
                        Ok(ImportOutcome {
                            sticker_ids: vec![self.add_sticker(
                                StickerSource::Text(text),
                                StickerKind::Text,
                                dims.0,
                                dims.1,
                                true,
                            )],
                            group_id: None,
                        })
                    }
                }
            }
            ClipboardPayload::Buffer(buf) => {
                // If we have an active layout root, save buffer to disk
                let (source, kind) = match self.save_buffer_to_layout_folder(&buf, "png") {
                    Ok(path) => (StickerSource::File(path), StickerKind::Image),
                    Err(_) => (StickerSource::Buffer(buf), StickerKind::Buffer),
                };
                Ok(ImportOutcome {
                    sticker_ids: vec![self.add_sticker(
                        source,
                        kind,
                        640.0,
                        360.0,
                        true,
                    )],
                    group_id: None,
                })
            },
        }
    }

    /// Import stickers and add them to a specific group.
    pub fn import_clipboard_to_board(
        &mut self,
        payload: ClipboardPayload,
        group_id: GroupId,
        decision: Option<FolderImportDecision>,
    ) -> io::Result<ImportOutcome> {
        let outcome = self.import_clipboard(payload, decision)?;
        for &sid in &outcome.sticker_ids {
            self.add_sticker_to_board_via_drag(sid, group_id);
        }
        // Arrange the NEWLY imported stickers within empty space of
        // the group, preserving existing children's positions.
        // Uses the empty-space heuristic with center-50% fallback.
        if outcome.sticker_ids.len() > 1 {
            self.arrange_new_stickers_in_board(&outcome.sticker_ids, group_id);
        } else {
            self.refresh_board_and_ancestors(group_id);
        }
        Ok(ImportOutcome {
            sticker_ids: outcome.sticker_ids,
            group_id: Some(group_id),
        })
    }

    /// Get the first selected group's ID (the group whose frame is selected).
    pub fn first_selected_board(&self) -> Option<GroupId> {
        for &sid in &self.selection {
            if let Some(bid) = self.group_id_by_frame(sid) {
                return Some(bid);
            }
        }
        // Also check if a selected sticker is inside a group.
        for &sid in &self.selection {
            if let Some(sticker) = self.stickers.get(&sid) {
                if let Some(gid) = sticker.group_id {
                    return Some(gid);
                }
            }
        }
        None
    }

    /// Show all unposted stickers, optionally arranging them into a new group.
    pub fn show_unposted(&mut self, create_board: bool) -> Option<GroupId> {
        let unposted: Vec<StickerId> = self.unposted.drain().collect();
        if unposted.is_empty() {
            return None;
        }

        for &id in &unposted {
            self.hidden.remove(&id);
            if let Some(sticker) = self.stickers.get_mut(&id) {
                sticker.visible = true;
            }
        }

        if create_board && unposted.len() > 1 {
            self.selection = unposted.iter().copied().collect();
            let group_id = self.group_selected("Unposted");
            if let Some(bid) = group_id {
                self.arrange_stickers_dp(&unposted);
            }
            group_id
        } else {
                  None
        }
    }

    /// Update the text content of a Text sticker (used after double-click edit).
    pub fn update_text_content(&mut self, id: StickerId, new_text: String) {
        if let Some(sticker) = self.stickers.get_mut(&id) {
            if matches!(sticker.source, StickerSource::Text(_) | StickerSource::Html(_)) {
                let old = sticker.clone();
                sticker.source = StickerSource::Text(new_text.clone());
                let dims = estimate_text_dimensions(&new_text);
                sticker.width = dims.0;
                sticker.height = dims.1;
                sticker.natural_width = dims.0;
                sticker.natural_height = dims.1;
                self.undo_stack.push(UndoEntry::StickerStates {
                    old_states: vec![(id, old)],
                    new_states: vec![(id, sticker.clone())],
                });
                self.redo_stack.clear();
            }
        }
    }

    pub fn import_external_drag_paths(&mut self, paths: Vec<PathBuf>) -> io::Result<ImportOutcome> {
        self.import_paths(paths)
    }

    pub fn import_external_drag_web_url(&mut self, url: &str) -> ImportOutcome {
        let id = self.add_sticker(
            StickerSource::WebUrl(url.to_string()),
            StickerKind::Image,
            512.0,
            512.0,
            true,
        );
        ImportOutcome {
            sticker_ids: vec![id],
            group_id: None,
        }
    }

    // ── Selection ──

    pub fn box_select(&mut self, rect: Rect) -> Vec<StickerId> {
        self.selection.clear();
        let mut selected = Vec::new();
        for (id, sticker) in &self.stickers {
            if sticker.visible && !sticker.locked && rect.intersects(&sticker.rect()) {
                self.selection.insert(*id);
                selected.push(*id);
            }
        }
        selected
    }

    /// Box-select top-level stickers and group frames.
    /// When `additive` is true, the current selection is preserved and new items
    /// are added on top (supports click-select + box-select or multi-box-select).
    pub fn box_select_top_level(&mut self, rect: Rect, additive: bool) -> Vec<StickerId> {
        if !additive {
            self.selection.clear();
        }
        let mut selected = Vec::new();
        for (id, sticker) in &self.stickers {
            if sticker.group_id.is_none()
                && sticker.visible
                && !sticker.locked
                && rect.intersects(&sticker.rect())
            {
                self.selection.insert(*id);
                selected.push(*id);
            }
        }
        selected
    }

    /// Box-select only the direct children of a specific group (not grandchildren
    /// in nested sub-groups).
    /// When `additive` is true, the current selection is preserved.
    pub fn box_select_board_children(&mut self, group_id: GroupId, rect: Rect, additive: bool) -> Vec<StickerId> {
        if !additive {
            self.selection.clear();
        }
        let mut selected = Vec::new();
        let Some(group) = self.groups.get(&group_id) else {
            return selected;
        };
        let items: Vec<StickerId> = group.items.clone();
        for sid in items {
            if let Some(sticker) = self.stickers.get(&sid) {
                if sticker.visible && !sticker.locked && rect.intersects(&sticker.rect()) {
                    self.selection.insert(sid);
                    selected.push(sid);
                }
            }
        }
        selected
    }

    pub fn toggle_select(&mut self, id: StickerId) {
        if !self.selection.insert(id) {
            self.selection.remove(&id);
        }
    }

    pub fn select_all_visible(&mut self) {
        self.selection.clear();
        for (id, sticker) in &self.stickers {
            if sticker.visible && !sticker.locked {
                self.selection.insert(*id);
            }
        }
    }

    // ── Movement ──

    pub fn move_selected(&mut self, delta: Vec2) {
        // Collect group frame ids in selection – their descendants move implicitly.
        let selected: Vec<StickerId> = self.selection.iter().copied().collect();
        let mut covered: HashSet<StickerId> = HashSet::new();
        for &id in &selected {
            if let Some(gid) = self.group_id_by_frame(id) {
                covered.extend(self.group_descendants(gid));
            }
        }
        for &id in &selected {
            if covered.contains(&id) {
                continue; // will be moved as part of a selected group frame
            }
            if self.stickers.get(&id).map_or(false, |s| s.locked) {
                continue;
            }
            if self.group_id_by_frame(id).is_some() {
                self.move_sticker_with_descendants(id, delta);
            } else {
                if let Some(sticker) = self.stickers.get_mut(&id) {
                    sticker.transform.x += delta.x;
                    sticker.transform.y += delta.y;
                    self.mark_dirty(id);
                }
            }
        }
    }

    // ── Scaling ──

    pub fn scale_selected(&mut self, factor: f32) {
        let ids: Vec<_> = self.selection.iter().copied().collect();
        self.push_undo_snapshot(&ids, |this| {
            for id in &ids {
                if let Some(sticker) = this.stickers.get_mut(id) {
                    if !sticker.locked {
                        sticker.transform.scale =
                            (sticker.transform.scale * factor).clamp(0.002, 20.0);
                        this.mark_dirty(*id);
                    }
                }
            }
        });
    }

    /// Scale selected stickers around a focus point (mouse position).
    /// Group frame stickers scale their descendants too.
    pub fn scale_selected_at(&mut self, factor: f32, focus: Vec2) {
        let selected: Vec<StickerId> = self.selection.iter().copied().collect();
        // Collect descendants of selected group frames to avoid double-scaling.
        let mut covered: HashSet<StickerId> = HashSet::new();
        for &id in &selected {
            if let Some(gid) = self.group_id_by_frame(id) {
                covered.extend(self.group_descendants(gid));
            }
        }
        for &id in &selected {
            if covered.contains(&id) {
                continue;
            }
            if self.stickers.get(&id).map_or(false, |s| s.locked) {
                continue;
            }
            if let Some(gid) = self.group_id_by_frame(id) {
                // Scale group frame + all descendants, then refresh.
                let ids = self.group_stickers_with_descendants(gid);
                for sid in ids {
                    self.scale_sticker_at(sid, factor, focus);
                }
                self.refresh_board_and_ancestors(gid);
            } else {
                self.scale_sticker_at(id, factor, focus);
            }
        }
    }

    /// Scale a single sticker around a focus point
    pub fn scale_sticker_at(&mut self, id: StickerId, factor: f32, focus: Vec2) {
        if let Some(sticker) = self.stickers.get_mut(&id) {
            if sticker.locked {
                return;
            }
            let old_scale = sticker.transform.scale;
            let new_scale = (old_scale * factor).clamp(0.002, 20.0);
            let actual_factor = new_scale / old_scale;
            sticker.transform.x = focus.x - (focus.x - sticker.transform.x) * actual_factor;
            sticker.transform.y = focus.y - (focus.y - sticker.transform.y) * actual_factor;
            sticker.transform.scale = new_scale;
            self.mark_dirty(id);
        }
    }

    // ── Opacity ──

    pub fn set_selected_opacity(&mut self, opacity: f32) {
        let opacity = opacity.clamp(0.0, 1.0);
        let ids: Vec<_> = self.selection.iter().copied().collect();
        self.push_undo_snapshot(&ids, |this| {
            for id in &ids {
                if let Some(sticker) = this.stickers.get_mut(id) {
                    sticker.opacity = opacity;
                    this.mark_dirty(*id);
                }
            }
        });
    }

    // ── Mirror/Rotate ──

    pub fn mirror_selected(&mut self) {
        let ids: Vec<_> = self.selection.iter().copied().collect();
        self.push_undo_snapshot(&ids, |this| {
            for id in &ids {
                if let Some(sticker) = this.stickers.get_mut(id) {
                    sticker.mirrored = !sticker.mirrored;
                    this.mark_dirty(*id);
                }
            }
        });
    }

    pub fn rotate_selected(&mut self, deg: i32) {
        let ids: Vec<_> = self.selection.iter().copied().collect();
        self.push_undo_snapshot(&ids, |this| {
            for id in &ids {
                if let Some(sticker) = this.stickers.get_mut(id) {
                    sticker.rotate(deg);
                    this.mark_dirty(*id);
                }
            }
        });
    }

    // ── Grouping ──

}


