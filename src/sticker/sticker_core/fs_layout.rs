use super::*;

impl StickerManager {
    /// Handle a single filesystem event (file created/modified/deleted/renamed).
    pub fn handle_fs_event(&mut self, event: FsEvent) {
        self.mark_all_dirty();
        match event {
            FsEvent::Created(path) => {
                if is_supported_file(&path) {
                    // Check if this file is already tracked to avoid duplicates.
                    let already_exists = self.stickers.values().any(|s| {
                        if let StickerSource::File(p) = &s.source {
                            p == &path
                        } else {
                            false
                        }
                    });
                    if !already_exists {
                        let kind = guess_kind_from_path(&path);
                        let _ = self.add_sticker(
                            StickerSource::File(path),
                            kind,
                            512.0,
                            512.0,
                            self.layout_visible,
                        );
                    }
                }
            }
            FsEvent::Modified(path) => {
                // Find sticker with this source and mark for reload
                for sticker in self.stickers.values_mut() {
                    if let StickerSource::File(p) = &sticker.source {
                        if p == &path {
                            // Mark width/height as 0 to trigger reload in view
                            // The view manager will detect this and reload the image
                            break;
                        }
                    }
                }
            }
            FsEvent::Deleted(path) => {
                let to_remove: Vec<StickerId> = self
                    .stickers
                    .iter()
                    .filter(|(_, s)| match &s.source {
                        StickerSource::File(p) => p == &path,
                        _ => false,
                    })
                    .map(|(id, _)| *id)
                    .collect();

                for id in to_remove {
                    self.stickers.remove(&id);
                    self.selection.remove(&id);
                    self.hidden.remove(&id);
                    for group in self.groups.values_mut() {
                        group.items.retain(|bid| *bid != id);
                    }
                }
            }
            FsEvent::Renamed { from, to } => {
                for sticker in self.stickers.values_mut() {
                    if let StickerSource::File(p) = &sticker.source {
                        if p == &from {
                            sticker.source = StickerSource::File(to.clone());
                            sticker.name = to
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("sticker")
                                .to_string();
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Handle a batch of filesystem events (e.g. multiple files created at once).
    /// If more than one file was created, groups them into a group named "新文件"
    /// and arranges via DP layout.
    /// Returns (created_sticker_ids, optional_new_group_id).
    pub fn handle_fs_events_batch(&mut self, events: Vec<FsEvent>) -> (Vec<StickerId>, Option<GroupId>) {
        let mut created_ids = Vec::new();

        for event in events {
            match &event {
                FsEvent::Created(path) if is_supported_file(path) => {
                    let already_exists = self.stickers.values().any(|s| {
                        if let StickerSource::File(p) = &s.source {
                            p == path
                        } else {
                            false
                        }
                    });
                    if !already_exists {
                        let kind = guess_kind_from_path(path);
                        let id = self.add_sticker_no_undo(
                            StickerSource::File(path.clone()),
                            kind,
                            512.0,
                            512.0,
                            self.layout_visible,
                        );
                        created_ids.push(id);
                    }
                }
                _ => {
                    self.handle_fs_event(event);
                }
            }
        }

        // Record the batch as a single atomic undo entry.
        if !created_ids.is_empty() {
            let entries: Vec<UndoEntry> = created_ids.iter().map(|id| UndoEntry::StickerAdded(*id)).collect();
            self.undo_stack.push(UndoEntry::MultiOp(entries));
            self.redo_stack.clear();
        }

        // If multiple files were added, group them
        let group_id = if created_ids.len() > 1 {
            self.selection = created_ids.iter().copied().collect();
            let gid = self.group_selected("新文件");
            if let Some(group_id) = gid {
                self.arrange_board_dp(group_id);
            }
            gid
        } else {
            None
        };

        (created_ids, group_id)
    }

    /// Save a buffer (e.g. clipboard image) as a file in the active layout folder.
    /// Returns the path of the saved file.
    pub fn save_buffer_to_layout_folder(&self, data: &[u8], extension: &str) -> io::Result<PathBuf> {
        let root = self
            .active_layout_root
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no active layout root"))?;
        fs::create_dir_all(root)?;

        // Generate unique filename based on timestamp
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let filename = format!("sticker-{}.{}", timestamp, extension);
        let path = root.join(&filename);

        // Avoid overwriting existing files
        if path.exists() {
            let filename = format!("sticker-{}-{}.{}", timestamp, self.next_sticker_id, extension);
            let path = root.join(&filename);
            fs::write(&path, data)?;
            return Ok(path);
        }

        fs::write(&path, data)?;
        Ok(path)
    }

    /// Count the number of image/sticker files in a directory (non-recursive).
    pub fn count_sticker_files_in_dir(dir: &Path) -> usize {
        if !dir.is_dir() {
            return 0;
        }
        fs::read_dir(dir)
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok())
                    .filter(|e| {
                        let path = e.path();
                        path.is_file() && is_supported_file(&path)
                    })
                    .count()
            })
            .unwrap_or(0)
    }

    /// Count total stickers tracked for a given layout folder.
    /// This counts stickers whose source is a File under the given directory.
    pub fn count_stickers_for_folder(&self, folder: &Path) -> usize {
        self.stickers
            .values()
            .filter(|s| {
                if let StickerSource::File(p) = &s.source {
                    p.starts_with(folder)
                } else {
                    false
                }
            })
            .count()
    }

    pub fn handle_external_file_update(&mut self, path: &Path) {
        self.handle_fs_event(FsEvent::Modified(path.to_path_buf()));
    }



    pub fn align_board(&mut self, group_id: GroupId, alignment: GroupAlignment) {
        self.mark_all_dirty();
        let Some(group) = self.groups.get_mut(&group_id) else {
            return;
        };
        group.arrangement.alignment = alignment;
        let items = group.items.clone();
        self.align_stickers(&items, alignment);
    }

    pub fn normalize_board(&mut self, group_id: GroupId) {
        self.mark_all_dirty();
        let Some(group) = self.groups.get(&group_id) else {
            return;
        };
        let items = group.items.clone();
        if items.is_empty() {
            return;
        }

        // Find average scale
        let avg_scale: f32 = items
            .iter()
            .filter_map(|id| self.stickers.get(id))
            .map(|s| s.transform.scale)
            .sum::<f32>()
            / items.len() as f32;

        for id in &items {
            if let Some(sticker) = self.stickers.get_mut(id) {
                sticker.transform.scale = avg_scale;
            }
        }
    }

    pub(crate) fn align_stickers(&mut self, ids: &[StickerId], alignment: GroupAlignment) {
        if ids.is_empty() {
            return;
        }

        let rects: Vec<(StickerId, Rect)> = ids
            .iter()
            .filter_map(|id| self.stickers.get(id).map(|s| (*id, s.rect())))
            .collect();

        if rects.is_empty() {
            return;
        }

        match alignment {
            GroupAlignment::Left => {
                let min_x = rects.iter().map(|(_, r)| r.x).fold(f32::MAX, f32::min);
                for (id, _) in &rects {
                    if let Some(s) = self.stickers.get_mut(id) {
                        s.transform.x = min_x;
                    }
                }
            }
            GroupAlignment::Right => {
                let max_right = rects
                    .iter()
                    .map(|(_, r)| r.x + r.w)
                    .fold(f32::MIN, f32::max);
                for (id, r) in &rects {
                    if let Some(s) = self.stickers.get_mut(id) {
                        s.transform.x = max_right - r.w;
                    }
                }
            }
            GroupAlignment::Top => {
                let min_y = rects.iter().map(|(_, r)| r.y).fold(f32::MAX, f32::min);
                for (id, _) in &rects {
                    if let Some(s) = self.stickers.get_mut(id) {
                        s.transform.y = min_y;
                    }
                }
            }
            GroupAlignment::Bottom => {
                let max_bottom = rects
                    .iter()
                    .map(|(_, r)| r.y + r.h)
                    .fold(f32::MIN, f32::max);
                for (id, r) in &rects {
                    if let Some(s) = self.stickers.get_mut(id) {
                        s.transform.y = max_bottom - r.h;
                    }
                }
            }
            GroupAlignment::CenterH => {
                let avg_cx: f32 = rects.iter().map(|(_, r)| r.center().x).sum::<f32>()
                    / rects.len() as f32;
                for (id, r) in &rects {
                    if let Some(s) = self.stickers.get_mut(id) {
                        s.transform.x = avg_cx - r.w * 0.5;
                    }
                }
            }
            GroupAlignment::CenterV => {
                let avg_cy: f32 = rects.iter().map(|(_, r)| r.center().y).sum::<f32>()
                    / rects.len() as f32;
                for (id, r) in &rects {
                    if let Some(s) = self.stickers.get_mut(id) {
                        s.transform.y = avg_cy - r.h * 0.5;
                    }
                }
            }
            GroupAlignment::None => {}
        }
    }

    // ── Persistence ──

}


