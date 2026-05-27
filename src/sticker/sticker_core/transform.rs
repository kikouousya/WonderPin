use super::*;

impl StickerManager {
    fn sticker_visual_rotation_deg(sticker: &Sticker) -> i32 {
        (sticker.transform.rotation_deg + sticker.view_rotation_deg).rem_euclid(360)
    }

    /// Effective number of screen pixels per source-image pixel for in-window
    /// pointer math. The renderer pre-scales rotated content with the same
    /// axis-aligned fit factor as the unrotated path (no rotation cover-fill),
    /// so the per-pixel screen scale is simply `transform.scale` at any
    /// angle. Keeping the math angle-agnostic avoids the focus-drift and
    /// zoom-freeze bugs that any cover-fill mismatch produces.
    fn effective_screen_scale_for(transform_scale: f32, _crop_w: f32, _crop_h: f32, _rot_deg: i32) -> f32 {
        transform_scale.max(f32::EPSILON)
    }

    fn unique_target_path(target_dir: &Path, preferred_name: &str) -> PathBuf {
        let candidate = target_dir.join(preferred_name);
        if !candidate.exists() {
            return candidate;
        }

        let preferred = Path::new(preferred_name);
        let stem = preferred
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("sticker");
        let ext = preferred.extension().and_then(|value| value.to_str());

        for index in 1.. {
            let file_name = match ext {
                Some(ext) if !ext.is_empty() => format!("{stem}-{index}.{ext}"),
                _ => format!("{stem}-{index}"),
            };
            let candidate = target_dir.join(file_name);
            if !candidate.exists() {
                return candidate;
            }
        }

        unreachable!()
    }

    pub fn hide_selected(&mut self) {
        self.mark_all_dirty();
        let ids: Vec<_> = self.selection.iter().copied().collect();
        let old_states: Vec<_> = ids
            .iter()
            .filter_map(|id| self.stickers.get(id).map(|s| (*id, s.clone())))
            .collect();
        for id in ids.iter().copied() {
            self.hide_sticker(id);
        }
        let new_states: Vec<_> = old_states
            .iter()
            .filter_map(|(id, _)| self.stickers.get(id).map(|s| (*id, s.clone())))
            .collect();
        if old_states != new_states {
            self.undo_stack.push(UndoEntry::StickerStates { old_states, new_states });
            self.redo_stack.clear();
        }
    }

    pub fn hide_sticker(&mut self, id: StickerId) {
        if let Some(sticker) = self.stickers.get_mut(&id) {
            sticker.visible = false;
            self.hidden.insert(id);
        }
        // If this sticker is a group frame, hide all children of that group recursively.
        // Use manual-hide variant that does NOT touch minimize_hidden, so that
        // "show all hidden" can correctly restore them.
        if let Some(sticker) = self.stickers.get(&id) {
            if let StickerSource::Group(group_id) = &sticker.source {
                let group_id = *group_id;
                if let Some(group) = self.groups.get(&group_id) {
                    let items = group.items.clone();
                    let frame_id = group.frame_sticker_id;
                    self.manual_hide_board_children_recursive(&items);
                    if let Some(fid) = frame_id {
                        if fid != id {
                            if let Some(frame) = self.stickers.get_mut(&fid) {
                                frame.visible = false;
                            }
                            self.hidden.insert(fid);
                        }
                    }
                }
            }
        }
    }

    /// Recursively hide group children for manual hide (H key / context menu).
    /// Unlike `hide_board_children_recursive`, does NOT add to `minimize_hidden`,
    /// so `show_all_hidden` can restore them.
    pub(crate) fn manual_hide_board_children_recursive(&mut self, items: &[StickerId]) {
        for sid in items {
            if let Some(sticker) = self.stickers.get_mut(sid) {
                sticker.visible = false;
                self.hidden.insert(*sid);
            }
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
                self.manual_hide_board_children_recursive(&child_items);
                if let Some(frame_id) = frame_id {
                    if let Some(frame) = self.stickers.get_mut(&frame_id) {
                        frame.visible = false;
                    }
                    self.hidden.insert(frame_id);
                }
            }
        }
    }

    pub fn solo_selected(&mut self) {
        self.mark_all_dirty();

        // Snapshot all stickers for undo (solo affects all sticker visibility).
        let all_ids: Vec<StickerId> = self.stickers.keys().copied().collect();
        let old_states: Vec<_> = all_ids.iter()
            .filter_map(|id| self.stickers.get(id).map(|s| (*id, s.clone())))
            .collect();

        if let Some(snapshot) = self.solo_visibility_snapshot.take() {
            for (id, sticker) in &mut self.stickers {
                let was_visible = snapshot.get(id).copied().unwrap_or(sticker.visible);
                sticker.visible = was_visible;
            }
            self.rebuild_hidden_set();

            // Push undo entry for solo restore.
            let new_states: Vec<_> = all_ids.iter()
                .filter_map(|id| self.stickers.get(id).map(|s| (*id, s.clone())))
                .collect();
            if old_states != new_states {
                self.undo_stack.push(UndoEntry::StickerStates { old_states, new_states });
                self.redo_stack.clear();
            }
            return;
        }

        let selected = self.selection.clone();
        if selected.is_empty() {
            return;
        }

        let mut snapshot = HashMap::with_capacity(self.stickers.len());
        for (id, sticker) in &self.stickers {
            snapshot.insert(*id, sticker.visible);
        }

        for (id, sticker) in &mut self.stickers {
            sticker.visible = selected.contains(id);
        }

        self.solo_visibility_snapshot = Some(snapshot);
        self.rebuild_hidden_set();

        // Push undo entry for solo activate.
        let new_states: Vec<_> = all_ids.iter()
            .filter_map(|id| self.stickers.get(id).map(|s| (*id, s.clone())))
            .collect();
        if old_states != new_states {
            self.undo_stack.push(UndoEntry::StickerStates { old_states, new_states });
            self.redo_stack.clear();
        }
    }

    pub fn show_all_hidden(&mut self) {
        self.mark_all_dirty();
        // Keep stickers hidden by group minimization; only show manually hidden ones.
        let keep: HashSet<StickerId> = self.minimize_hidden.clone();
        let to_show: Vec<StickerId> = self.hidden.iter()
            .filter(|id| !keep.contains(id))
            .copied()
            .collect();
        let old_states: Vec<_> = to_show
            .iter()
            .filter_map(|id| self.stickers.get(id).map(|s| (*id, s.clone())))
            .collect();
        for id in to_show {
            self.hidden.remove(&id);
            if let Some(sticker) = self.stickers.get_mut(&id) {
                sticker.visible = true;
            }
        }
        let new_states: Vec<_> = old_states
            .iter()
            .filter_map(|(id, _)| self.stickers.get(id).map(|s| (*id, s.clone())))
            .collect();
        if old_states != new_states {
            self.undo_stack.push(UndoEntry::StickerStates { old_states, new_states });
            self.redo_stack.clear();
        }
        self.solo_visibility_snapshot = None;
    }

    pub fn toggle_all_visibility(&mut self) {
        self.mark_all_dirty();
        self.solo_visibility_snapshot = None;
        self.layout_visible = !self.layout_visible;
        if self.layout_visible {
            for (id, sticker) in self.stickers.iter_mut() {
                if !self.minimize_hidden.contains(id) {
                    sticker.visible = true;
                }
            }
            self.hidden.retain(|id| self.minimize_hidden.contains(id));
        } else {
            for sticker in self.stickers.values_mut() {
                sticker.visible = false;
            }
            self.hidden = self.stickers.keys().copied().collect();
        }
    }

    pub(crate) fn rebuild_hidden_set(&mut self) {
        self.hidden.clear();
        for (id, sticker) in &self.stickers {
            if !sticker.visible {
                self.hidden.insert(*id);
            }
        }
    }

    // ── Edge operations ──

    pub fn edge_resize_sticker(
        &mut self,
        id: StickerId,
        edge: Edge,
        dx: f32,
        dy: f32,
        preserve_aspect: bool,
    ) {
        self.mark_dirty(id);
        let Some(sticker) = self.stickers.get_mut(&id) else {
            return;
        };
        if sticker.locked {
            return;
        }

        if dx.abs() < f32::EPSILON && dy.abs() < f32::EPSILON {
            return;
        }

        let (dw, dh) = match edge {
            Edge::Right => (dx, 0.0),
            Edge::Bottom => (0.0, dy),
            Edge::Left => (-dx, 0.0),
            Edge::Top => (0.0, -dy),
            Edge::BottomRight => (dx, dy),
            Edge::TopLeft => (-dx, -dy),
            Edge::TopRight => (dx, -dy),
            Edge::BottomLeft => (-dx, dy),
        };

        let (base_w, base_h) = if let Some(crop) = &sticker.crop {
            (crop.w.max(1.0), crop.h.max(1.0))
        } else {
            (sticker.width.max(1.0), sticker.height.max(1.0))
        };

        let cur_w = (base_w * sticker.transform.scale).max(1.0);
        let cur_h = (base_h * sticker.transform.scale).max(1.0);
        let mut new_w = (cur_w + dw).max(32.0);
        let mut new_h = (cur_h + dh).max(32.0);

        if preserve_aspect {
            let sx = if cur_w > 0.0 { new_w / cur_w } else { 1.0 };
            let sy = if cur_h > 0.0 { new_h / cur_h } else { 1.0 };
            // For single-axis edges only one of dw/dh is non-zero, so use
            // only the changed axis; otherwise the unchanged axis (ratio 1.0)
            // prevents the factor from ever going below 1.0 (= cannot shrink).
            let factor = if dw.abs() > f32::EPSILON && dh.abs() > f32::EPSILON {
                sx.max(sy)
            } else if dw.abs() > f32::EPSILON {
                sx
            } else {
                sy
            }.clamp(0.002, 20.0);
            sticker.transform.scale = (sticker.transform.scale * factor).clamp(0.002, 20.0);

            new_w = base_w * sticker.transform.scale;
            new_h = base_h * sticker.transform.scale;
        } else if let Some(crop) = &sticker.crop {
            // When a crop is active, free resize scales the view of the crop region
            // (makes the window bigger/smaller around the same source pixels),
            // which is visually distinct from EdgeCrop that reveals new source pixels.
            let base_cw = crop.w.max(1.0);
            let base_ch = crop.h.max(1.0);
            // Derive new scale from whichever axis changed (or max for corners).
            let new_scale = if dw.abs() > f32::EPSILON && dh.abs() > f32::EPSILON {
                (new_w / base_cw).max(new_h / base_ch)
            } else if dw.abs() > f32::EPSILON {
                new_w / base_cw
            } else {
                new_h / base_ch
            }.clamp(0.002, 20.0);
            sticker.transform.scale = new_scale;
            new_w = base_cw * new_scale;
            new_h = base_ch * new_scale;
        } else {
            // Free resize: change intrinsic width/height at current scale (deform/stretch).
            sticker.width = (new_w / sticker.transform.scale).max(1.0);
            sticker.height = (new_h / sticker.transform.scale).max(1.0);
            sticker.natural_width = sticker.natural_width.max(sticker.width);
            sticker.natural_height = sticker.natural_height.max(sticker.height);
        }

        if matches!(edge, Edge::Left | Edge::TopLeft | Edge::BottomLeft) {
            sticker.transform.x += cur_w - new_w;
        }
        if matches!(edge, Edge::Top | Edge::TopLeft | Edge::TopRight) {
            sticker.transform.y += cur_h - new_h;
        }
    }

    /// Zoom the image content within a fixed on-screen window size.
    /// `factor > 1.0` zooms in (tighter crop, larger image appearance), `< 1.0` zooms out.
    /// The window position and size on screen remain unchanged; only what portion of the
    /// source image is visible changes.
    pub fn zoom_sticker_in_window(&mut self, id: StickerId, factor: f32, focus: Vec2) {
        self.mark_dirty(id);
        let Some(sticker) = self.stickers.get_mut(&id) else { return; };
        if sticker.locked || factor <= 0.0 { return; }

        let old_scale = sticker.transform.scale;
        let old_crop = sticker.crop.clone().unwrap_or(Rect {
            x: 0.0,
            y: 0.0,
            w: sticker.width,
            h: sticker.height,
        });

        // Display size must remain constant (window does not resize)
        let disp_w = old_crop.w * old_scale;
        let disp_h = old_crop.h * old_scale;

        // New crop size: zooming in shows fewer source pixels in the same window
        let new_cw = (old_crop.w / factor).max(16.0);
        let new_ch = (old_crop.h / factor).max(16.0);

        // Derive uniform scale that preserves display size (use geometric mean of axes)
        let sx = disp_w / new_cw;
        let sy = disp_h / new_ch;
        let new_scale = (sx * sy).sqrt().clamp(0.002, 20.0);

        // Recompute crop dims exactly from clamped scale
        let final_cw = (disp_w / new_scale).max(16.0);
        let final_ch = (disp_h / new_scale).max(16.0);

        // Focus in image-space coordinates (account for rotation around the
        // canvas centre — the canvas itself is axis-aligned, only the image
        // pixels inside it are rotated). Note that when the renderer rotates
        // the image it also pre-scales it by a "cover" factor so the rotated
        // rectangle fully covers the viewport, so the effective on-screen
        // scale is `transform.scale * cover` rather than `transform.scale`.
        let rot_deg = Self::sticker_visual_rotation_deg(sticker);
        let theta = -(rot_deg as f32).to_radians();
        let cos_t = theta.cos();
        let sin_t = theta.sin();
        let cx = sticker.transform.x + disp_w * 0.5;
        let cy = sticker.transform.y + disp_h * 0.5;
        let rel_x = focus.x - cx;
        let rel_y = focus.y - cy;
        let old_eff = Self::effective_screen_scale_for(old_scale, old_crop.w, old_crop.h, rot_deg);
        let new_eff = Self::effective_screen_scale_for(new_scale, final_cw, final_ch, rot_deg);
        let local_x = (rel_x * cos_t - rel_y * sin_t) / old_eff + (old_crop.w * 0.5);
        let local_y = (rel_x * sin_t + rel_y * cos_t) / old_eff + (old_crop.h * 0.5);
        let focus_img_x = local_x + old_crop.x;
        let focus_img_y = local_y + old_crop.y;

        // New crop origin keeps the focus point at the same screen position.
        let new_local_x = (rel_x * cos_t - rel_y * sin_t) / new_eff + (final_cw * 0.5);
        let new_local_y = (rel_x * sin_t + rel_y * cos_t) / new_eff + (final_ch * 0.5);
        let new_cx = focus_img_x - new_local_x;
        let new_cy = focus_img_y - new_local_y;

        sticker.crop = Some(Rect { x: new_cx, y: new_cy, w: final_cw, h: final_ch });
        sticker.transform.scale = new_scale;
    }

    /// Pan the image inside a fixed window by adjusting the crop origin.
    /// `dx`/`dy` are screen-space deltas (positive = image moves in that direction).
    /// If no crop exists, a full-image crop is created so subsequent zoom/pan works correctly.
    pub fn pan_sticker_in_window(&mut self, id: StickerId, dx: f32, dy: f32) {
        self.mark_dirty(id);
        let Some(sticker) = self.stickers.get_mut(&id) else { return; };
        if sticker.locked { return; }

        // Convert screen delta to image space; dragging right means image moves right
        // so we show more of the left side → crop.x decreases.
        // When the sticker is rotated, counter-rotate the screen delta to map
        // correctly into image coordinates. Use the *effective* on-screen scale
        // which accounts for the renderer's rotation cover-fill upscaling.
        let rot_deg = Self::sticker_visual_rotation_deg(sticker);
        let (cw, ch) = if let Some(crop) = &sticker.crop {
            (crop.w, crop.h)
        } else {
            (sticker.width, sticker.height)
        };
        let eff_scale = Self::effective_screen_scale_for(
            sticker.transform.scale,
            cw,
            ch,
            rot_deg,
        );
        let inv_scale = 1.0 / eff_scale.max(f32::EPSILON);
        let theta = -(rot_deg as f32).to_radians();
        let cos_t = theta.cos();
        let sin_t = theta.sin();
        let img_dx = (dx * cos_t - dy * sin_t) * inv_scale;
        let img_dy = (dx * sin_t + dy * cos_t) * inv_scale;
        let crop = sticker.crop.get_or_insert(Rect {
            x: 0.0, y: 0.0,
            w: sticker.width,
            h: sticker.height,
        });
        crop.x -= img_dx;
        crop.y -= img_dy;
    }

    pub fn rotate_sticker_in_window(&mut self, id: StickerId, delta_deg: i32) {
        if delta_deg == 0 {
            return;
        }
        self.mark_dirty(id);
        let Some(sticker) = self.stickers.get_mut(&id) else { return; };
        if sticker.locked {
            return;
        }
        sticker.view_rotation_deg = (sticker.view_rotation_deg + delta_deg).rem_euclid(360);
    }

    /// Shift+edge drag: keep window size/position unchanged, adjust crop to zoom
    /// the view content. Dragging an edge outward zooms in (shows fewer source
    /// pixels), dragging inward zooms out.
    pub fn edge_zoom_in_window(&mut self, id: StickerId, edge: Edge, dx: f32, dy: f32) {
        self.mark_dirty(id);
        let Some(sticker) = self.stickers.get_mut(&id) else { return; };
        if sticker.locked { return; }

        let crop = sticker.crop.get_or_insert(Rect {
            x: 0.0, y: 0.0,
            w: sticker.width,
            h: sticker.height,
        });

        // Compute how much the edge moved in the resize direction.
        // Positive = edge moved outward = zoom in (show less source).
        let edge_delta = match edge {
            Edge::Right => dx,
            Edge::Bottom => dy,
            Edge::Left => -dx,
            Edge::Top => -dy,
            Edge::BottomRight => dx.max(dy),
            Edge::TopLeft => (-dx).max(-dy),
            Edge::TopRight => dx.max(-dy),
            Edge::BottomLeft => (-dx).max(dy),
        };

        // Convert edge delta to a zoom factor
        let disp_w = crop.w * sticker.transform.scale;
        let disp_h = crop.h * sticker.transform.scale;
        let ref_size = disp_w.max(disp_h).max(32.0);
        let factor = 1.0 + edge_delta / ref_size;
        if factor <= 0.0 { return; }

        // Zooming in shrinks crop, zooming out grows crop
        let new_cw = (crop.w / factor).max(16.0);
        let new_ch = (crop.h / factor).max(16.0);

        // Adjust scale so window size stays the same
        let new_scale_w = disp_w / new_cw;
        let new_scale_h = disp_h / new_ch;
        let new_scale = ((new_scale_w + new_scale_h) * 0.5).clamp(0.002, 20.0);

        // Keep center of view stable
        let old_cx = crop.x + crop.w * 0.5;
        let old_cy = crop.y + crop.h * 0.5;
        let final_cw = disp_w / new_scale;
        let final_ch = disp_h / new_scale;

        crop.x = old_cx - final_cw * 0.5;
        crop.y = old_cy - final_ch * 0.5;
        crop.w = final_cw;
        crop.h = final_ch;
        sticker.transform.scale = new_scale;
    }

    /// Right-click edge drag: freely resize the window while keeping the image
    /// fitted (scale changes uniformly so the image fills the changed window).
    pub fn edge_resize_free(&mut self, id: StickerId, edge: Edge, dx: f32, dy: f32) {
        self.mark_dirty(id);
        let Some(sticker) = self.stickers.get_mut(&id) else { return; };
        if sticker.locked { return; }

        let (dw, dh) = match edge {
            Edge::Right => (dx, 0.0),
            Edge::Bottom => (0.0, dy),
            Edge::Left => (-dx, 0.0),
            Edge::Top => (0.0, -dy),
            Edge::BottomRight => (dx, dy),
            Edge::TopLeft => (-dx, -dy),
            Edge::TopRight => (dx, -dy),
            Edge::BottomLeft => (-dx, dy),
        };

        let (base_w, base_h) = if let Some(crop) = &sticker.crop {
            (crop.w.max(1.0), crop.h.max(1.0))
        } else {
            (sticker.width.max(1.0), sticker.height.max(1.0))
        };

        let cur_w = (base_w * sticker.transform.scale).max(1.0);
        let cur_h = (base_h * sticker.transform.scale).max(1.0);
        let new_w = (cur_w + dw).max(32.0);
        let new_h = (cur_h + dh).max(32.0);

        // Use the larger axis ratio so the image always fills the window
        let ratio = (new_w / cur_w).max(new_h / cur_h).clamp(0.002, 20.0);
        sticker.transform.scale = (sticker.transform.scale * ratio).clamp(0.002, 20.0);

        let final_w = base_w * sticker.transform.scale;
        let final_h = base_h * sticker.transform.scale;

        if matches!(edge, Edge::Left | Edge::TopLeft | Edge::BottomLeft) {
            sticker.transform.x += cur_w - final_w;
        }
        if matches!(edge, Edge::Top | Edge::TopLeft | Edge::TopRight) {
            sticker.transform.y += cur_h - final_h;
        }
    }

    pub fn edge_crop_sticker(&mut self, id: StickerId, edge: Edge, dx: f32, dy: f32) {
        self.mark_dirty(id);
        let Some(sticker) = self.stickers.get_mut(&id) else {
            return;
        };
        if sticker.locked {
            return;
        }

        let crop = sticker.crop.get_or_insert(Rect {
            x: 0.0,
            y: 0.0,
            w: sticker.width,
            h: sticker.height,
        });

        let scale = sticker.transform.scale;
        let inv_scale = 1.0 / scale;
        let idx = dx * inv_scale;
        let idy = dy * inv_scale;

        // Remember old crop dimensions to compute position compensation.
        let old_cw = crop.w;
        let old_ch = crop.h;

        match edge {
            Edge::Right => crop.w = (crop.w + idx).max(16.0),
            Edge::Bottom => crop.h = (crop.h + idy).max(16.0),
            Edge::Left => {
                let new_x = (crop.x + idx).min(crop.x + crop.w - 16.0);
                crop.w -= new_x - crop.x;
                crop.x = new_x;
            }
            Edge::Top => {
                let new_y = (crop.y + idy).min(crop.y + crop.h - 16.0);
                crop.h -= new_y - crop.y;
                crop.y = new_y;
            }
            Edge::TopLeft => {
                let new_x = (crop.x + idx).min(crop.x + crop.w - 16.0);
                crop.w -= new_x - crop.x;
                crop.x = new_x;
                let new_y = (crop.y + idy).min(crop.y + crop.h - 16.0);
                crop.h -= new_y - crop.y;
                crop.y = new_y;
            }
            Edge::TopRight => {
                crop.w = (crop.w + idx).max(16.0);
                let new_y = (crop.y + idy).min(crop.y + crop.h - 16.0);
                crop.h -= new_y - crop.y;
                crop.y = new_y;
            }
            Edge::BottomLeft => {
                let new_x = (crop.x + idx).min(crop.x + crop.w - 16.0);
                crop.w -= new_x - crop.x;
                crop.x = new_x;
                crop.h = (crop.h + idy).max(16.0);
            }
            Edge::BottomRight => {
                crop.w = (crop.w + idx).max(16.0);
                crop.h = (crop.h + idy).max(16.0);
            }
        }

        // Compensate window position for left/top edge drags so the opposite
        // edge stays anchored on screen.
        let new_cw = crop.w;
        let new_ch = crop.h;
        if matches!(edge, Edge::Left | Edge::TopLeft | Edge::BottomLeft) {
            sticker.transform.x -= (new_cw - old_cw) * scale;
        }
        if matches!(edge, Edge::Top | Edge::TopLeft | Edge::TopRight) {
            sticker.transform.y -= (new_ch - old_ch) * scale;
        }
    }

    // ── Properties ──

    pub fn crop_sticker(&mut self, id: StickerId, crop: Rect) {
        self.mark_dirty(id);
        if let Some(sticker) = self.stickers.get_mut(&id) {
            sticker.crop = Some(crop);
        }
    }

    pub fn set_thumbnail(&mut self, id: StickerId, thumbnail: Rect) {
        if let Some(sticker) = self.stickers.get_mut(&id) {
            sticker.thumbnail = Some(thumbnail);
            self.mark_dirty(id);
        }
    }

    pub fn set_ignore_transparent_click(&mut self, id: StickerId, ignore: bool) {
        if let Some(sticker) = self.stickers.get_mut(&id) {
            sticker.ignore_transparent_click = ignore;
            self.mark_dirty(id);
        }
    }

    /// Toggle thumbnail mode for a sticker.
    /// When entering: save current zoom/crop state, crop to a region around the cursor.
    /// When leaving: restore the saved zoom/crop state **and position**.
    pub fn toggle_thumbnail_mode(
        &mut self,
        id: StickerId,
        thumb_rect: Rect,
    ) {
        self.mark_dirty(id);

        let sticker = match self.stickers.get_mut(&id) {
            Some(s) => s,
            None => return,
        };

        if let Some(saved) = sticker.thumbnail_saved.take() {
            // Leaving thumbnail mode — restore saved zoom/crop state and position.
            sticker.transform.x = saved.transform.x;
            sticker.transform.y = saved.transform.y;
            sticker.transform.scale = saved.transform.scale;
            sticker.crop = saved.crop;
            sticker.view_rotation_deg = saved.view_rotation_deg;
            sticker.width = saved.width;
            sticker.height = saved.height;
        } else {
            // Entering thumbnail mode — save state and crop to cursor region.
            let saved = ThumbnailSnapshot {
                transform: sticker.transform.clone(),
                crop: sticker.crop.clone(),
                view_rotation_deg: sticker.view_rotation_deg,
                width: sticker.width,
                height: sticker.height,
            };
            sticker.thumbnail_saved = Some(saved);

            let scale = sticker.transform.scale;
            // Convert window-relative rect to image coordinates.
            let img_x = thumb_rect.x / scale + sticker.crop.as_ref().map_or(0.0, |c| c.x);
            let img_y = thumb_rect.y / scale + sticker.crop.as_ref().map_or(0.0, |c| c.y);
            let img_w = thumb_rect.w / scale;
            let img_h = thumb_rect.h / scale;
            let nat_w = sticker.natural_width;
            let nat_h = sticker.natural_height;
            let crop_x = img_x.clamp(0.0, nat_w);
            let crop_y = img_y.clamp(0.0, nat_h);
            let crop_w = img_w.min((nat_w - crop_x).max(0.0));
            let crop_h = img_h.min((nat_h - crop_y).max(0.0));

            sticker.crop = Some(Rect {
                x: crop_x,
                y: crop_y,
                w: crop_w,
                h: crop_h,
            });
            sticker.width = crop_w;
            sticker.height = crop_h;
            sticker.transform.x += thumb_rect.x;
            sticker.transform.y += thumb_rect.y;
            // Keep the same scale so the thumbnail appears at the expected pixel size.
        }
    }

    pub fn apply_filter_selected(&mut self, filter: StickerFilter) {
        self.mark_all_dirty();
        let ids: Vec<_> = self.selection.iter().copied().collect();
        self.push_undo_snapshot(&ids, |this| {
            for id in &ids {
                if let Some(sticker) = this.stickers.get_mut(id) {
                    if let Some(pos) = sticker.filters.iter().position(|f| *f == filter) {
                        sticker.filters.remove(pos);
                    } else {
                        sticker.filters.push(filter);
                    }
                }
            }
        });
    }

    // ── Z-order ──

    pub fn bring_to_front(&mut self, id: StickerId) {
        self.mark_dirty(id);
        self.mark_z_dirty();
        self.push_undo_snapshot(&[id], |this| {
            if let Some(sticker) = this.stickers.get_mut(&id) {
                sticker.z_order = this.next_z_order;
                this.next_z_order += 1;
            }
        });
    }

    /// Bring a sticker (or whole group tree) to the front when the user
    /// clicks or starts interacting with it.  For group frames this promotes
    /// the frame *and* all descendants, keeping the frame below children.
    ///
    /// For child stickers inside a group, this also raises the parent group
    /// (and all its descendants) above sibling groups, then ensures the
    /// interacted child has the highest z-order within the group.
    pub fn bring_interactive_to_front(&mut self, id: StickerId) {
        self.mark_z_dirty();
        // If the sticker is a group frame, bring the entire group tree.
        if let Some(bid) = self.group_id_by_frame(id) {
            let mut ids = self.group_stickers_with_descendants(bid);
            // Sort children by current z_order so relative order is preserved.
            ids.sort_by_key(|sid| {
                self.stickers.get(sid).map_or(0, |s| s.z_order)
            });
            for sid in &ids {
                self.mark_dirty(*sid);
            }
            for sid in ids {
                if let Some(s) = self.stickers.get_mut(&sid) {
                    s.z_order = self.next_z_order;
                    self.next_z_order += 1;
                }
            }
            return;
        }

        // If this sticker belongs to a group, raise the entire parent group
        // tree first (so the parent group occludes sibling groups), then
        // bump this child to the top within the group.
        let parent_group = self.stickers.get(&id).and_then(|s| s.group_id);
        if let Some(bid) = parent_group {
            // Find the frame sticker for the parent group.
            let frame_id = self.groups.get(&bid).and_then(|g| g.frame_sticker_id);
            if let Some(fid) = frame_id {
                // Raise the entire parent group tree (frame + all descendants).
                let mut ids = self.group_stickers_with_descendants(bid);
                ids.sort_by_key(|sid| {
                    self.stickers.get(sid).map_or(0, |s| s.z_order)
                });
                for sid in &ids {
                    self.mark_dirty(*sid);
                }
                for sid in &ids {
                    if let Some(s) = self.stickers.get_mut(sid) {
                        s.z_order = self.next_z_order;
                        self.next_z_order += 1;
                    }
                }
                // Now ensure the interacted child is above all siblings.
                // It was already assigned a z_order in the loop; bump it again.
                self.mark_dirty(id);
                if let Some(s) = self.stickers.get_mut(&id) {
                    s.z_order = self.next_z_order;
                    self.next_z_order += 1;
                }
                // Keep frame below children: reassign frame z to just below min child.
                let _ = fid; // frame_id already positioned at start of group tree
                return;
            }
        }

        // Regular sticker (not in a group) — just raise it.
        self.mark_dirty(id);
        if let Some(sticker) = self.stickers.get_mut(&id) {
            sticker.z_order = self.next_z_order;
            self.next_z_order += 1;
        }
    }

    pub fn send_to_back(&mut self, id: StickerId) {
        self.mark_dirty(id);
        self.mark_z_dirty();
        self.push_undo_snapshot(&[id], |this| {
            let min_z = this
                .stickers
                .values()
                .map(|s| s.z_order)
                .min()
                .unwrap_or(0);
            if let Some(sticker) = this.stickers.get_mut(&id) {
                sticker.z_order = min_z - 1;
            }
        });
    }

    pub fn is_always_on_top(&self, id: StickerId) -> Option<bool> {
        self.stickers.get(&id).map(|s| s.always_on_top)
    }

    pub fn set_always_on_top(&mut self, id: StickerId, always_on_top: bool) {
        self.mark_dirty(id);
        self.mark_z_dirty();
        self.push_undo_snapshot(&[id], |this| {
            if let Some(sticker) = this.stickers.get_mut(&id) {
                sticker.always_on_top = always_on_top;
            }
        });
    }

    pub fn set_board_and_descendants_always_on_top(
        &mut self,
        group_id: GroupId,
        always_on_top: bool,
    ) {
        self.mark_all_dirty();
        self.mark_z_dirty();
        let ids: Vec<StickerId> = self.group_stickers_with_descendants(group_id);
        self.push_undo_snapshot(&ids, |this| {
            for sid in &ids {
                if let Some(sticker) = this.stickers.get_mut(sid) {
                    sticker.always_on_top = always_on_top;
                }
            }
        });
    }

    // ── File operations ──

    pub fn move_selected_files_to_folder(&mut self, folder: &Path) -> io::Result<Vec<PathBuf>> {
        let source_root = self.active_layout_root.clone();
        if source_root.as_deref() == Some(folder) {
            return Ok(Vec::new());
        }

        fs::create_dir_all(folder)?;
        let mut moved_paths = Vec::new();

        // Expand selection so selecting a group frame moves all descendants,
        // while still supporting partial moves inside a group.
        let mut target_ids: HashSet<StickerId> = self.selection.iter().copied().collect();
        for sid in self.selection.iter().copied().collect::<Vec<_>>() {
            if let Some(group_id) = self.group_id_by_frame(sid) {
                target_ids.extend(self.group_descendants(group_id));
            }
        }
        let mut target_ids: Vec<StickerId> = target_ids.into_iter().collect();
        target_ids.sort_by_key(|id| id.0);

        if target_ids.is_empty() {
            return Ok(Vec::new());
        }

        let mut moved_stickers = HashMap::new();
        for id in &target_ids {
            if let Some(sticker) = self.stickers.get(id) {
                moved_stickers.insert(*id, sticker.clone());
            }
        }

        let mut moved_group_ids = HashSet::new();
        for id in &target_ids {
            if let Some(Sticker {
                source: StickerSource::Group(group_id),
                ..
            }) = self.stickers.get(id)
            {
                moved_group_ids.insert(*group_id);
            }
        }

        let mut moved_groups = HashMap::new();
        for group_id in &moved_group_ids {
            if let Some(group) = self.groups.get(group_id) {
                moved_groups.insert(*group_id, group.clone());
            }
        }

        for sticker in moved_stickers.values_mut() {
            let StickerSource::File(source_path) = &sticker.source else {
                continue;
            };
            let should_move_file = source_root
                .as_ref()
                .is_some_and(|root| source_path.starts_with(root));
            if !should_move_file {
                continue;
            }
            if !source_path.exists() {
                continue;
            }

            let preferred_name = source_path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("sticker.bin");
            let target_path = Self::unique_target_path(folder, preferred_name);

            match fs::rename(source_path, &target_path) {
                Ok(_) => {}
                Err(_) => {
                    fs::copy(source_path, &target_path)?;
                    fs::remove_file(source_path)?;
                }
            }

            sticker.source = StickerSource::File(target_path.clone());
            moved_paths.push(target_path);
        }

        let target_layout_file = folder.join(".default.layoutdata");
        let mut target_layout = if target_layout_file.exists() {
            Self::read_layout_file(&target_layout_file)?
        } else {
            Layout {
                stickers: Vec::new(),
                groups: Vec::new(),
                next_sticker_id: 1,
                next_board_id: 1,
                layout_visible: true,
            }
        };

        let target_layout_max_sticker = target_layout
            .stickers
            .iter()
            .map(|sticker| sticker.id.0)
            .max()
            .unwrap_or(0);
        let target_layout_max_group = target_layout
            .groups
            .iter()
            .map(|group| group.id.0)
            .max()
            .unwrap_or(0);
        let mut next_sticker_id = target_layout
            .next_sticker_id
            .max(target_layout_max_sticker.saturating_add(1));
        let mut next_group_id = target_layout
            .next_board_id
            .max(target_layout_max_group.saturating_add(1));

        let mut sticker_id_map = HashMap::new();
        for old_id in &target_ids {
            sticker_id_map.insert(*old_id, StickerId(next_sticker_id));
            next_sticker_id += 1;
        }

        let mut group_ids: Vec<GroupId> = moved_group_ids.into_iter().collect();
        group_ids.sort_by_key(|id| id.0);
        let mut group_id_map = HashMap::new();
        for old_id in &group_ids {
            group_id_map.insert(*old_id, GroupId(next_group_id));
            next_group_id += 1;
        }

        let moved_id_set: HashSet<StickerId> = target_ids.iter().copied().collect();

        let mut remapped_groups = Vec::new();
        for old_group_id in &group_ids {
            let Some(group) = moved_groups.get(old_group_id) else {
                continue;
            };
            let Some(new_group_id) = group_id_map.get(old_group_id).copied() else {
                continue;
            };

            let mut remapped = group.clone();
            remapped.id = new_group_id;
            remapped.items = group
                .items
                .iter()
                .filter(|sid| moved_id_set.contains(sid))
                .filter_map(|sid| sticker_id_map.get(sid).copied())
                .collect();
            remapped.frame_sticker_id = group
                .frame_sticker_id
                .and_then(|sid| sticker_id_map.get(&sid).copied());
            remapped_groups.push(remapped);
        }

        let mut remapped_stickers: Vec<Sticker> = target_ids
            .iter()
            .filter_map(|old_id| moved_stickers.get(old_id))
            .cloned()
            .collect();
        remapped_stickers.sort_by_key(|sticker| (sticker.z_order, sticker.id.0));

        let mut target_z = target_layout
            .stickers
            .iter()
            .map(|sticker| sticker.z_order)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        for sticker in &mut remapped_stickers {
            let old_id = sticker.id;
            sticker.id = sticker_id_map[&old_id];
            sticker.group_id = sticker
                .group_id
                .and_then(|group_id| group_id_map.get(&group_id).copied());
            if let StickerSource::Group(group_id) = sticker.source.clone()
                && let Some(remapped_group_id) = group_id_map.get(&group_id).copied()
            {
                sticker.source = StickerSource::Group(remapped_group_id);
            }
            sticker.z_order = target_z;
            target_z = target_z.saturating_add(1);
        }

        target_layout.stickers.extend(remapped_stickers);
        target_layout.groups.extend(remapped_groups);
        target_layout.next_sticker_id = next_sticker_id;
        target_layout.next_board_id = next_group_id;
        Self::write_layout_file(&target_layout_file, &target_layout)?;

        let affected_groups: HashSet<GroupId> = target_ids
            .iter()
            .filter_map(|id| self.stickers.get(id).and_then(|sticker| sticker.group_id))
            .collect();

        // Collect moved group IDs before removing stickers, so we can
        // explicitly remove these groups from the source manager.
        let moved_gid_set: HashSet<GroupId> = target_ids
            .iter()
            .filter_map(|id| {
                self.stickers.get(id).and_then(|s| match &s.source {
                    StickerSource::Group(gid) => Some(*gid),
                    _ => None,
                })
            })
            .collect();

        for id in &target_ids {
            self.stickers.remove(id);
            self.selection.remove(id);
            self.hidden.remove(id);
        }
        // Explicitly remove the moved groups from the source manager.
        for gid in &moved_gid_set {
            self.groups.remove(gid);
        }
        for group in self.groups.values_mut() {
            group.items.retain(|sid| !moved_id_set.contains(sid));
        }
        for group_id in affected_groups {
            if !moved_gid_set.contains(&group_id) {
                if self.groups.contains_key(&group_id) {
                    self.refresh_board_and_ancestors(group_id);
                }
            }
        }
        self.destroy_empty_boards();
        self.mark_all_dirty();

        if let Some(source_root) = source_root {
            let source_layout_file = source_root.join(".default.layoutdata");
            self.save_layout(&source_layout_file)?;
        }

        Ok(moved_paths)
    }

    /// Copy selected stickers to another layout folder.
    /// Similar to move, but the current layout is not modified.
    /// The sticker files are copied (not moved) and their data is written
    /// into the target folder's .layoutdata.
    pub fn copy_selected_to_folder(&self, folder: &Path) -> io::Result<Vec<PathBuf>> {
        fs::create_dir_all(folder)?;
        let mut copied_paths = Vec::new();

        // Expand selection to include group descendants.
        let mut target_ids: HashSet<StickerId> = self.selection.iter().copied().collect();
        for sid in self.selection.iter().copied().collect::<Vec<_>>() {
            if let Some(group_id) = self.group_id_by_frame(sid) {
                target_ids.extend(self.group_descendants(group_id));
            }
        }
        let mut target_ids: Vec<StickerId> = target_ids.into_iter().collect();
        target_ids.sort_by_key(|id| id.0);

        if target_ids.is_empty() {
            return Ok(Vec::new());
        }

        let mut copied_stickers = HashMap::new();
        for id in &target_ids {
            if let Some(sticker) = self.stickers.get(id) {
                copied_stickers.insert(*id, sticker.clone());
            }
        }

        let mut moved_group_ids = HashSet::new();
        for id in &target_ids {
            if let Some(Sticker { source: StickerSource::Group(group_id), .. }) = self.stickers.get(id) {
                moved_group_ids.insert(*group_id);
            }
        }
        let mut copied_groups = HashMap::new();
        for group_id in &moved_group_ids {
            if let Some(group) = self.groups.get(group_id) {
                copied_groups.insert(*group_id, group.clone());
            }
        }

        // Copy files (not move) to target folder.
        for sticker in copied_stickers.values_mut() {
            let StickerSource::File(source_path) = &sticker.source else { continue; };
            if !source_path.exists() { continue; }

            let preferred_name = source_path
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or("sticker.bin");
            let target_path = Self::unique_target_path(folder, preferred_name);
            fs::copy(source_path, &target_path)?;
            sticker.source = StickerSource::File(target_path.clone());
            copied_paths.push(target_path);
        }

        // Build target layout with remapped IDs (same logic as move).
        let target_layout_file = folder.join(".default.layoutdata");
        let mut target_layout = if target_layout_file.exists() {
            Self::read_layout_file(&target_layout_file)?
        } else {
            Layout { stickers: Vec::new(), groups: Vec::new(), next_sticker_id: 1, next_board_id: 1, layout_visible: true }
        };

        let max_sid = target_layout.stickers.iter().map(|s| s.id.0).max().unwrap_or(0);
        let max_gid = target_layout.groups.iter().map(|g| g.id.0).max().unwrap_or(0);
        let mut next_sid = target_layout.next_sticker_id.max(max_sid.saturating_add(1));
        let mut next_gid = target_layout.next_board_id.max(max_gid.saturating_add(1));

        let mut sid_map = HashMap::new();
        for old_id in &target_ids {
            sid_map.insert(*old_id, StickerId(next_sid));
            next_sid += 1;
        }
        let mut group_ids: Vec<GroupId> = moved_group_ids.into_iter().collect();
        group_ids.sort_by_key(|id| id.0);
        let mut gid_map = HashMap::new();
        for old_id in &group_ids {
            gid_map.insert(*old_id, GroupId(next_gid));
            next_gid += 1;
        }

        let id_set: HashSet<StickerId> = target_ids.iter().copied().collect();
        for old_gid in &group_ids {
            let Some(group) = copied_groups.get(old_gid) else { continue; };
            let Some(new_gid) = gid_map.get(old_gid).copied() else { continue; };
            let mut remapped = group.clone();
            remapped.id = new_gid;
            remapped.items = group.items.iter()
                .filter(|sid| id_set.contains(sid))
                .filter_map(|sid| sid_map.get(sid).copied())
                .collect();
            remapped.frame_sticker_id = group.frame_sticker_id
                .and_then(|sid| sid_map.get(&sid).copied());
            target_layout.groups.push(remapped);
        }

        let mut remapped_stickers: Vec<Sticker> = target_ids.iter()
            .filter_map(|old_id| copied_stickers.get(old_id))
            .cloned()
            .collect();
        remapped_stickers.sort_by_key(|s| (s.z_order, s.id.0));
        let mut target_z = target_layout.stickers.iter()
            .map(|s| s.z_order).max().unwrap_or(0).saturating_add(1);
        for sticker in &mut remapped_stickers {
            let old_id = sticker.id;
            sticker.id = sid_map[&old_id];
            sticker.group_id = sticker.group_id.and_then(|gid| gid_map.get(&gid).copied());
            if let StickerSource::Group(gid) = sticker.source.clone() {
                if let Some(new_gid) = gid_map.get(&gid).copied() {
                    sticker.source = StickerSource::Group(new_gid);
                }
            }
            sticker.z_order = target_z;
            target_z = target_z.saturating_add(1);
        }

        target_layout.stickers.extend(remapped_stickers);
        target_layout.next_sticker_id = next_sid;
        target_layout.next_board_id = next_gid;
        Self::write_layout_file(&target_layout_file, &target_layout)?;

        Ok(copied_paths)
    }

    /// Export selected stickers' source files to an arbitrary directory.
    /// Only copies the files; no layout data is written or modified.
    pub fn export_selected_to(&self, folder: &Path) -> io::Result<Vec<PathBuf>> {
        fs::create_dir_all(folder)?;
        let mut exported = Vec::new();

        // Expand selection to include group descendants.
        let mut target_ids: HashSet<StickerId> = self.selection.iter().copied().collect();
        for sid in self.selection.iter().copied().collect::<Vec<_>>() {
            if let Some(group_id) = self.group_id_by_frame(sid) {
                target_ids.extend(self.group_descendants(group_id));
            }
        }

        for id in &target_ids {
            let Some(sticker) = self.stickers.get(id) else { continue; };
            let StickerSource::File(source_path) = &sticker.source else { continue; };
            if !source_path.exists() { continue; }

            let preferred_name = source_path
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or("sticker.bin");
            let target_path = Self::unique_target_path(folder, preferred_name);
            fs::copy(source_path, &target_path)?;
            exported.push(target_path);
        }

        Ok(exported)
    }

    /// Collect file paths for the selected stickers (and descendants of selected groups).
    pub fn collect_selected_paths(&self) -> Vec<PathBuf> {
        let mut target_ids: HashSet<StickerId> = self.selection.iter().copied().collect();
        for sid in self.selection.iter().copied().collect::<Vec<_>>() {
            if let Some(group_id) = self.group_id_by_frame(sid) {
                target_ids.extend(self.group_descendants(group_id));
            }
        }
        let mut paths = Vec::new();
        for id in &target_ids {
            if let Some(sticker) = self.stickers.get(id) {
                if let StickerSource::File(p) = &sticker.source {
                    paths.push(p.clone());
                }
            }
        }
        paths.sort();
        paths.dedup();
        paths
    }

    pub fn delete_selected_to_trash(&mut self, trash_dir: &Path) -> io::Result<Vec<StickerId>> {
        self.mark_all_dirty();
        fs::create_dir_all(trash_dir)?;
        let mut removed = Vec::new();
        let mut undo_entries = Vec::new();

        // Determine if we should move source files (only for current layout folder)
        let layout_root = self.active_layout_root.clone();

        for id in self.selection.clone() {
            if let Some(sticker) = self.stickers.remove(&id) {
                // Save sticker metadata JSON to trash
                let trash_file = trash_dir.join(format!("sticker-{}.json", id.0));
                let payload = serde_json::to_vec_pretty(&sticker)
                    .map_err(|err| io::Error::other(err.to_string()))?;
                fs::write(&trash_file, payload)?;

                // Move the actual source file to .trash if it's in the current layout folder
                if let StickerSource::File(ref src_path) = sticker.source {
                    if let Some(ref root) = layout_root {
                        if src_path.starts_with(root) {
                            if let Some(file_name) = src_path.file_name() {
                                let trash_src = trash_dir.join(file_name);
                                // Avoid overwriting existing trash files
                                if !trash_src.exists() {
                                    let _ = fs::rename(src_path, &trash_src);
                                } else {
                                    let unique_name = format!("{}-{}", id.0,
                                        file_name.to_string_lossy());
                                    let _ = fs::rename(src_path, trash_dir.join(unique_name));
                                }
                            }
                        }
                    }
                }

                undo_entries.push(UndoEntry::StickerRemoved(sticker));
                removed.push(id);
                self.hidden.remove(&id);
            }
        }

        for group in self.groups.values_mut() {
            group.items.retain(|id| !removed.contains(id));
        }

        self.selection.clear();
        // Wrap batch delete as a single atomic undo entry.
        if undo_entries.len() == 1 {
            self.undo_stack.push(undo_entries.into_iter().next().unwrap());
        } else if !undo_entries.is_empty() {
            self.undo_stack.push(UndoEntry::MultiOp(undo_entries));
        }
        self.redo_stack.clear();
        self.destroy_empty_boards();
        Ok(removed)
    }

    pub fn destroy_all_stickers(&mut self) {
        self.mark_all_dirty();
        self.stickers.clear();
        self.groups.clear();
        self.selection.clear();
        self.hidden.clear();
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.next_z_order = 1;
    }

    // ── FS events ──

}


