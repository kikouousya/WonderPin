use super::*;

impl StickerManager {
    pub(crate) fn current_import_decision(&self) -> FolderImportDecision {
        FolderImportDecision {
            target: FolderImportTarget::CurrentLayout,
            mode: FolderImportMode::SeparateStickers,
            visible_limit: self.multi_paste_visible_limit,
            layout_preset: LayoutMode::Comprehensive,
            overlap_ratio: 0.0,
        }
    }

    /// Dynamic-programming-based rectangle packing layout.
    /// Places rectangles in a best-fit bottom-left approach, minimizing total area.
    /// Dynamic-programming layout: fill a target rectangle with images of proportional sizes.
    ///
    /// Requirements:
    /// - Preserve each image's aspect ratio.
    /// - All images should have roughly the same display area (weighted by group item count).
    /// - Fill the target rectangle as completely as possible.
    /// - If overlap > 0, extend each placed sticker by `overlap` pixels on each edge.
    ///
    /// `target_rect` is (x, y, w, h) in absolute screen coords. If None, uses a heuristic
    /// based on total area.
    pub fn arrange_stickers_dp_rect(
        &mut self,
        ids: &[StickerId],
        target_rect: Option<(f32, f32, f32, f32)>,
        overlap: f32,
    ) {
        if ids.is_empty() {
            return;
        }
        self.mark_all_dirty();

        use crate::sticker::sticker_core::layout_engine;


        // 1. Collect items with aspect ratios and weights.
        let mut items: Vec<layout_engine::LayoutItem> = Vec::new();
        for &id in ids {
            let Some(sticker) = self.stickers.get(&id) else { continue };
            let (native_w, native_h) = if let Some(crop) = &sticker.crop {
                (crop.w, crop.h)
            } else {
                (sticker.width, sticker.height)
            };
            if native_w < 0.01 || native_h < 0.01 { continue; }
            let aspect = (native_w / native_h).clamp(0.1, 10.0);
            let mut weight = if let Some(bid) = self.group_id_by_frame(id) {
                let count = self.groups.get(&bid).map(|b| b.items.len()).unwrap_or(1);
                (count as f32).max(1.0)
            } else {
                1.0
            };
            // Similar-area weighting: emphasize n-children subgroup area share.
            if weight > 1.0 {
                weight = 1.0 + (weight - 1.0) * self.layout_similar_area_weight.clamp(0.0, 2.0);
            }

            items.push(layout_engine::LayoutItem { id: id.0, aspect, weight });
        }
        if items.is_empty() {
            return;
        }

        // 2. Determine the target rectangle.
        let (origin_x, origin_y, container_w, container_h) = if let Some(r) = target_rect {
            (r.0, r.1, r.2.max(200.0), r.3.max(150.0))
        } else {
            let total_weight: f32 = items.iter().map(|it| it.weight).sum();
            let unit_area = 300.0 * 300.0_f32;
            let total_area = unit_area * total_weight;
            let side = total_area.sqrt() * 1.2;
            (0.0, 0.0, side, side)
        };

        // 3. Delegate layout computation to the layout engine (seamless mode).
        let opts = layout_engine::SeamlessOptions {
            spacing: self.layout_spacing.max(0.0),
            container_tolerance: self.layout_container_tolerance.clamp(0.0, 0.30),
            weight_iters: self.layout_weight_iters.max(1),
            aspect_probes: self.layout_aspect_probes.max(1),
            penalty_container_change: self.penalty_container_change,
            penalty_area_similarity: self.penalty_area_similarity,
            penalty_fill_gap: self.penalty_fill_gap,
        };
        let mut placed = match self.layout_mode {
            LayoutMode::Comprehensive=>{
                let (p, _cw, _ch) = layout_engine::comprehensive_layout(&items, container_w, container_h, opts);
                p
            } ,
            LayoutMode::Treemap => {
                let (p, _cw, _ch) = layout_engine::treemap_layout(
                    &items, container_w, container_h, opts,
                );
                p
            }
            LayoutMode::RowAdaptive => {
                layout_engine::dp_row_based_layout(&items, container_w, container_h, opts)
            }
            LayoutMode::Waterfall => {
                layout_engine::waterfall_layout(&items, container_w, container_h, opts)
            }
            LayoutMode::Grid => {
                layout_engine::grid_layout(&items, container_w, container_h, opts)
            },

            LayoutMode::ColumnAdaptive => {
                layout_engine::dp_column_based_layout(&items, container_w, container_h, opts)
            }
        };

        // 3.5. Clamp placed rects to container when a target_rect is given,
        //      so stickers never extend beyond the target window bounds.
        if target_rect.is_some() {
            let max_right = placed.iter().map(|p| p.x + p.w).fold(0.0_f32, f32::max);
            let max_bottom = placed.iter().map(|p| p.y + p.h).fold(0.0_f32, f32::max);
            if max_right > container_w * 1.001 || max_bottom > container_h * 1.001 {
                let sx = container_w / max_right.max(0.001);
                let sy = container_h / max_bottom.max(0.001);
                let scale = sx.min(sy).min(1.0);
                for p in &mut placed {
                    p.x *= scale;
                    p.y *= scale;
                    p.w *= scale;
                    p.h *= scale;
                }
            }
        }

        // 4. Apply overlap: compute overlap based on item sizes, not fixed pixels.
        let ol = if overlap > 0.001 && !placed.is_empty() {
            let avg_dim: f32 = placed.iter()
                .map(|p| (p.w + p.h) * 0.5)
                .sum::<f32>() / placed.len() as f32;
            (avg_dim * overlap).max(0.0)
        } else {
            0.0
        };

        // 5. Set sticker positions and scales.
        struct FrameMove {
            group_id: GroupId,
            old_x: f32,
            old_y: f32,
            old_w: f32,
            old_h: f32,
            new_x: f32,
            new_y: f32,
            new_w: f32,
            new_h: f32,
        }
        let mut frame_moves: Vec<FrameMove> = Vec::new();

        for p in &placed {
            let sid = StickerId(p.id);
            let is_board_frame = self.group_id_by_frame(sid).or_else(|| {
                self.stickers.get(&sid).and_then(|s| {
                    if let StickerSource::Group(bid) = &s.source { Some(*bid) } else { None }
                })
            });

            if let Some(sticker) = self.stickers.get_mut(&sid) {
                let (base_w, base_h) = if let Some(crop) = &sticker.crop {
                    (crop.w, crop.h)
                } else {
                    (sticker.width, sticker.height)
                };

                let target_w = p.w + ol * 2.0;
                let target_h = p.h + ol * 2.0;

                if let Some(bid) = is_board_frame {
                    // Group frame: record old bounds, set new position + size (scale stays 1.0).
                    let old_x = sticker.transform.x;
                    let old_y = sticker.transform.y;
                    let old_w = sticker.width;
                    let old_h = sticker.height;

                    sticker.transform.x = origin_x + p.x - ol;
                    sticker.transform.y = origin_y + p.y - ol;
                    sticker.width = target_w.max(80.0);
                    sticker.height = target_h.max(60.0);
                    sticker.natural_width = sticker.width;
                    sticker.natural_height = sticker.height;
                    sticker.transform.scale = 1.0;

                    frame_moves.push(FrameMove {
                        group_id: bid,
                        old_x, old_y, old_w, old_h,
                        new_x: sticker.transform.x,
                        new_y: sticker.transform.y,
                        new_w: sticker.width,
                        new_h: sticker.height,
                    });
                } else {
                    // Normal sticker: compute scale from native dims.
                    let scale_w = if base_w > 0.01 { target_w / base_w } else { 1.0 };
                    let scale_h = if base_h > 0.01 { target_h / base_h } else { 1.0 };
                    let new_scale = scale_w.min(scale_h).max(0.002);

                    sticker.transform.x = origin_x + p.x - ol;
                    sticker.transform.y = origin_y + p.y - ol;
                    sticker.transform.scale = new_scale;
                }
            }
        }

        // 9. Sync group children: translate + scale descendants to match the new frame bounds.
        for fm in &frame_moves {
            let scale_factor = if fm.old_w > 1.0 && fm.old_h > 1.0 {
                let sx = fm.new_w / fm.old_w;
                let sy = fm.new_h / fm.old_h;
                sx.min(sy)
            } else {
                1.0
            };
            let descendants = self.group_stickers_with_descendants(fm.group_id);
            let focus = Vec2 { x: fm.old_x + fm.old_w * 0.5, y: fm.old_y + fm.old_h * 0.5 };
            for sid in descendants {
                // Skip the frame sticker itself (already positioned).
                if self.group_id_by_frame(sid) == Some(fm.group_id) { continue; }
                if let Some(child) = self.stickers.get_mut(&sid) {
                    // Scale position relative to old frame center, then translate.
                    let rel_x = child.transform.x - focus.x;
                    let rel_y = child.transform.y - focus.y;
                    child.transform.x = fm.new_x + fm.new_w * 0.5 + rel_x * scale_factor;
                    child.transform.y = fm.new_y + fm.new_h * 0.5 + rel_y * scale_factor;
                    child.transform.scale = (child.transform.scale * scale_factor).max(0.002);
                }
            }
        }
    }

    pub(crate) fn arrange_stickers_dp(&mut self, ids: &[StickerId]) {
        self.arrange_stickers_dp_rect(ids, None, 0.0);
    }

    /// Find the largest axis-aligned empty rectangle within `container` that is not
    /// overlapped by any of the `obstacle` rects.
    ///
    /// Uses a sweep-line approach: collect all unique x- and y-coordinates from the
    /// container edges and obstacle edges, forming a grid of candidate cells.  Then
    /// for each pair of (x_start, x_end), sweep y-cells top-to-bottom keeping track
    /// of the tallest unobstructed column, using the "largest rectangle in histogram"
    /// technique (simplified: greedy column merging).
    ///
    /// Returns `None` if the container is degenerate.
    pub(crate) fn largest_empty_rect(
        container: (f32, f32, f32, f32), // (x, y, w, h)
        obstacles: &[(f32, f32, f32, f32)],
    ) -> Option<(f32, f32, f32, f32)> {
        let (cx, cy, cw, ch) = container;
        if cw <= 0.0 || ch <= 0.0 {
            return None;
        }
        let cx2 = cx + cw;
        let cy2 = cy + ch;

        // Collect all unique x and y coordinates within the container.
        let mut xs: Vec<f32> = vec![cx, cx2];
        let mut ys: Vec<f32> = vec![cy, cy2];
        for &(ox, oy, ow, oh) in obstacles {
            let edges_x = [ox, ox + ow];
            let edges_y = [oy, oy + oh];
            for &ex in &edges_x {
                if ex > cx && ex < cx2 { xs.push(ex); }
            }
            for &ey in &edges_y {
                if ey > cy && ey < cy2 { ys.push(ey); }
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        xs.dedup();
        ys.sort_by(|a, b| a.partial_cmp(b).unwrap());
        ys.dedup();

        let nx = xs.len();
        let ny = ys.len();
        if nx < 2 || ny < 2 {
            return None;
        }

        // Build a grid: blocked[iy][ix] = true if cell (ix,iy) is covered by an obstacle.
        let ncx = nx - 1;
        let ncy = ny - 1;
        let mut blocked = vec![vec![false; ncx]; ncy];
        for &(ox, oy, ow, oh) in obstacles {
            let ox2 = ox + ow;
            let oy2 = oy + oh;
            for iy in 0..ncy {
                let cell_y_mid = (ys[iy] + ys[iy + 1]) * 0.5;
                if cell_y_mid <= oy || cell_y_mid >= oy2 { continue; }
                for ix in 0..ncx {
                    let cell_x_mid = (xs[ix] + xs[ix + 1]) * 0.5;
                    if cell_x_mid > ox && cell_x_mid < ox2 {
                        blocked[iy][ix] = true;
                    }
                }
            }
        }

        // "Largest rectangle in histogram" over the grid rows.
        // height[ix] = number of consecutive unblocked cells above (including current row).
        let mut height = vec![0u32; ncx];
        let mut best_area = 0.0_f32;
        let mut best_rect: Option<(f32, f32, f32, f32)> = None;

        for iy in 0..ncy {
            // Update heights.
            for ix in 0..ncx {
                if blocked[iy][ix] {
                    height[ix] = 0;
                } else {
                    height[ix] += 1;
                }
            }

            // Use a stack-based largest-rectangle-in-histogram on pixel coords.
            // Convert height[ix] back to actual y-pixels: the rect extends from
            // ys[iy + 1 - height[ix]] to ys[iy + 1].
            let mut stack: Vec<usize> = Vec::new(); // stack of ix indices
            for ix in 0..=ncx {
                while !stack.is_empty()
                    && (ix == ncx || height[ix] < height[*stack.last().unwrap()])
                {
                    let top = stack.pop().unwrap();
                    let h_cells = height[top];
                    let left = if let Some(&l) = stack.last() { l + 1 } else { 0 };
                    let right = ix; // exclusive

                    let rect_x1 = xs[left];
                    let rect_x2 = xs[right];
                    let rect_y1 = ys[iy + 1 - h_cells as usize];
                    let rect_y2 = ys[iy + 1];
                    let area = (rect_x2 - rect_x1) * (rect_y2 - rect_y1);
                    if area > best_area {
                        best_area = area;
                        best_rect = Some((rect_x1, rect_y1, rect_x2 - rect_x1, rect_y2 - rect_y1));
                    }
                }
                stack.push(ix);
            }
        }

        best_rect
    }

    /// Determines the effective layout target rect and which sticker IDs to arrange,
    /// applying the "30% empty space" heuristic:
    ///
    /// Within `full_range`, if there is a contiguous empty rectangle (not covered by
    /// non-layout stickers at the same level) that is �?0% of `full_range` area,
    /// use that rectangle as the target.  Otherwise fall back to `full_range` and
    /// include all same-level siblings in the layout.
    ///
    /// `layout_ids` �?the stickers we *want* to arrange.
    /// `group_id`   �?if Some, scope is that group; otherwise scope is top-level.
    ///
    /// Returns (effective_rect, effective_ids, has_empty_rect).
    pub(crate) fn compute_layout_range(
        &self,
        full_range: (f32, f32, f32, f32),
        layout_ids: &[StickerId],
        group_id: Option<GroupId>,
    ) -> ((f32, f32, f32, f32), Vec<StickerId>, bool) {
        let layout_set: std::collections::HashSet<StickerId> =
            layout_ids.iter().copied().collect();

        // Collect obstacle rects: visible same-level stickers that are NOT in the layout set.
        let mut obstacles: Vec<(f32, f32, f32, f32)> = Vec::new();
        let same_level_ids: Vec<StickerId> = if let Some(bid) = group_id {
            self.groups.get(&bid).map(|b| b.items.clone()).unwrap_or_default()
        } else {
            self.stickers.iter()
                .filter(|(_, s)| s.visible && s.group_id.is_none())
                .map(|(id, _)| *id)
                .collect()
        };

        let mut other_siblings: Vec<StickerId> = Vec::new();
        for &sid in &same_level_ids {
            if layout_set.contains(&sid) { continue; }
            let Some(s) = self.stickers.get(&sid) else { continue };
            if !s.visible { continue; }
            let r = s.rect();
            // Clip to container.
            let (cx, cy, cw, ch) = full_range;
            let ix1 = r.x.max(cx);
            let iy1 = r.y.max(cy);
            let ix2 = (r.x + r.w).min(cx + cw);
            let iy2 = (r.y + r.h).min(cy + ch);
            if ix2 > ix1 && iy2 > iy1 {
                obstacles.push((ix1, iy1, ix2 - ix1, iy2 - iy1));
            }
            other_siblings.push(sid);
        }

        let container_area = full_range.2 * full_range.3;
        if container_area <= 0.0 {
            return (full_range, layout_ids.to_vec(), false);
        }

        // If there are no obstacles, use the full range as-is.
        if obstacles.is_empty() {
            return (full_range, layout_ids.to_vec(), false);
        }

        // Find largest empty rect.
        if let Some(empty_rect) = Self::largest_empty_rect(full_range, &obstacles) {
            let empty_area = empty_rect.2 * empty_rect.3;
            if empty_area >= container_area * 0.05 {
                // Use the empty rect as the layout range, keep only the requested layout_ids.
                return (empty_rect, layout_ids.to_vec(), true);
            }
        }

        // Empty rect < 30%: use the full range and include all same-level siblings.
        let mut all_ids: Vec<StickerId> = layout_ids.to_vec();
        for sid in other_siblings {
            if !layout_set.contains(&sid) {
                all_ids.push(sid);
            }
        }
        (full_range, all_ids, false)
    }

    /// Arrange the current selection using DP layout within a given screen rect.
    /// If a group frame is selected, arranges its contents within the group.
    /// Otherwise arranges selected stickers within the given screen rect.
    ///
    /// Applies the "30% empty space" heuristic to choose the layout target rect:
    /// if there is a large enough empty area within the range, use it;
    /// otherwise re-layout all same-level siblings.
    pub fn arrange_selected_dp(&mut self, screen_rect: (f32, f32, f32, f32)) {
        let selection: Vec<StickerId> = self.selection.iter().copied().collect();
        if selection.is_empty() { return; }

        // Only arrange inside a group when EXACTLY one item is selected
        // and it is either a group frame or all selected belong to the same group.
        if selection.len() == 1 {
            let sid = selection[0];
            if let Some(bid) = self.group_id_by_frame(sid) {
                let affected_ids = self.group_stickers_with_descendants(bid);
                self.push_undo_snapshot(&affected_ids, |this| {
                    this.arrange_board_dp(bid);
                });
                return;
            }
        }

        // If all selected stickers are children of the same group, arrange that group.
        let group_ids: std::collections::HashSet<GroupId> = selection.iter()
            .filter_map(|sid| self.stickers.get(sid).and_then(|s| s.group_id))
            .collect();
        if group_ids.len() == 1
            && selection.iter().all(|sid| {
                self.stickers.get(sid).and_then(|s| s.group_id).is_some()
            })
        {
            let bid = *group_ids.iter().next().unwrap();
            let affected_ids = self.group_stickers_with_descendants(bid);
            self.push_undo_snapshot(&affected_ids, |this| {
                this.arrange_board_dp(bid);
            });
            return;
        }

        // Multi-select (may include group frames): arrange them as layout objects.
        let (target_rect, effective_ids, _) = self.compute_layout_range(screen_rect, &selection, None);
        let mut undo_ids: std::collections::HashSet<StickerId> = effective_ids.iter().copied().collect();
        for sid in &effective_ids {
            if let Some(group_id) = self.group_id_by_frame(*sid) {
                for child_id in self.group_descendants(group_id) {
                    undo_ids.insert(child_id);
                }
            }
        }
        let mut undo_ids: Vec<StickerId> = undo_ids.into_iter().collect();
        undo_ids.sort_by_key(|id| id.0);

        let overlap = self.layout_overlap_ratio;
        self.push_undo_snapshot(&undo_ids, |this| {
            this.arrange_stickers_dp_rect(&effective_ids, Some(target_rect), overlap);
        });
    }

    /// Arrange newly-pasted/dropped stickers within a screen rect, applying the
    /// empty-space heuristic to avoid covering existing stickers when possible.
    /// When no sufficient empty space is found, uses the center 50% of the screen
    /// rect as the fallback target (only the new stickers, without rearranging
    /// existing siblings).
    pub fn arrange_new_stickers_on_screen(
        &mut self,
        ids: &[StickerId],
        screen_rect: (f32, f32, f32, f32),
    ) {
        if ids.is_empty() { return; }
        let (target_rect, effective_ids, has_empty_rect) = self.compute_layout_range(screen_rect, ids, None);
        if has_empty_rect {
            let overlap = self.layout_overlap_ratio;
            self.arrange_stickers_dp_rect(&effective_ids, Some(target_rect), overlap);
        } else {
            // 无法获取到足够的空位: 以屏幕中间 50% 范围为目标, 仅布局新贴图
            let (sx, sy, sw, sh) = screen_rect;
            let center_rect = (
                sx + sw * 0.25,
                sy + sh * 0.25,
                sw * 0.5,
                sh * 0.5,
            );
            self.arrange_stickers_dp_rect(ids, Some(center_rect), self.layout_overlap_ratio);
        }
    }

    /// Arrange newly-imported stickers within a group, applying the empty-space
    /// heuristic. When no sufficient empty space is found, uses the center 50%
    /// of the group's frame as the fallback target.
    pub fn arrange_new_stickers_in_board(
        &mut self,
        ids: &[StickerId],
        group_id: GroupId,
    ) {
        if ids.is_empty() { return; }
        let Some(group) = self.groups.get(&group_id).cloned() else { return; };
        let Some(fid) = group.frame_sticker_id else { return; };
        let Some(frame) = self.stickers.get(&fid) else { return; };
        let frame_rect = (
            frame.transform.x,
            frame.transform.y,
            frame.width.max(200.0),
            frame.height.max(150.0),
        );
        let overlap = if group.arrangement.overlap_ratio > 0.001 {
            group.arrangement.overlap_ratio
        } else {
            self.layout_overlap_ratio
        };

        let (target_rect, effective_ids, has_empty_rect) =
            self.compute_layout_range(frame_rect, ids, Some(group_id));
        if has_empty_rect {
            self.arrange_stickers_dp_rect(&effective_ids, Some(target_rect), overlap);
        } else {
            // 无法获取到足够的空位: 以组中间 50% 范围为目标, 仅布局新贴图
            let (fx, fy, fw, fh) = frame_rect;
            let center_rect = (
                fx + fw * 0.25,
                fy + fh * 0.25,
                fw * 0.5,
                fh * 0.5,
            );
            self.arrange_stickers_dp_rect(ids, Some(center_rect), overlap);
        }
        self.refresh_board_and_ancestors(group_id);
    }

    /// Select all siblings if inside a group, otherwise select all visible top-level stickers.
    pub fn select_all_contextual(&mut self) {
        // Check if any selected sticker is inside a group.
        let group_id = self.selection.iter()
            .filter_map(|sid| self.stickers.get(sid).and_then(|s| s.group_id))
            .next();
        if let Some(bid) = group_id {
            // Select all items in the same group (siblings), not nested children.
            if let Some(group) = self.groups.get(&bid) {
                self.selection.clear();
                for &item_id in &group.items {
                    if let Some(s) = self.stickers.get(&item_id) {
                        if s.visible && !s.locked {
                            self.selection.insert(item_id);
                        }
                    }
                }
            }
        } else {
            // Select all top-level visible stickers (no group_id).
            self.selection.clear();
            for (id, sticker) in &self.stickers {
                if sticker.visible && !sticker.locked && sticker.group_id.is_none() {
                    self.selection.insert(*id);
                }
            }
        }
    }

    /// Arrange stickers within a group using DP packing, filling the group's frame rect.
    /// The group frame size is kept unchanged
    pub fn arrange_board_dp(&mut self, group_id: GroupId) {
        let Some(group) = self.groups.get(&group_id).cloned() else { return };
        let ids: Vec<StickerId> = group.items.clone();
        // Use the group's own overlap if set, otherwise fall back to the global setting.
        let overlap = if group.arrangement.overlap_ratio > 0.001 {
            group.arrangement.overlap_ratio
        } else {
            self.layout_overlap_ratio
        };
        // Use the group frame's current bounds as the target rectangle.
        let target = group.frame_sticker_id.and_then(|fid| {
            self.stickers.get(&fid).map(|f| {
                (f.transform.x, f.transform.y, f.width.max(200.0), f.height.max(150.0))
            })
        });
        if let Some(target_rect) = target {
            self.arrange_stickers_dp_rect(&ids, Some(target_rect), overlap);
            // Keep group range/frame synchronized with the final children layout.
            self.refresh_board_frame(group_id);
        } else {
            self.arrange_stickers_dp_rect(&ids, None, overlap);
            // Only refresh frame when there was no frame to begin with.
            self.refresh_board_frame(group_id);
        }
    }

    /// Ensure every group frame's z_order is strictly below its children.
    /// Called after loading a layout to fix potentially stale saved values.
    pub(crate) fn fix_board_frame_z_orders(&mut self) {
        self.mark_all_dirty();
        self.mark_z_dirty();
        let group_ids: Vec<GroupId> = self.groups.keys().copied().collect();
        for bid in group_ids {
            let Some(group) = self.groups.get(&bid) else { continue };
            let Some(frame_id) = group.frame_sticker_id else { continue };
            let min_child_z = group
                .items
                .iter()
                .filter_map(|sid| self.stickers.get(sid).map(|s| s.z_order))
                .min();
            if let Some(min_z) = min_child_z {
                if let Some(frame) = self.stickers.get_mut(&frame_id) {
                    if frame.z_order >= min_z {
                        frame.z_order = min_z - 1;
                    }
                }
            }
        }
    }

    pub(crate) fn refresh_board_frame(&mut self, group_id: GroupId) {
        // Restore Adaptive mode if a Shift+edge resize was pending.
        if let Some(group) = self.groups.get_mut(&group_id) {
            if group.edge_resize_pending {
                group.size_mode = GroupSizeMode::Adaptive;
                group.edge_resize_pending = false;
            }
        }

        let Some(group) = self.groups.get(&group_id).cloned() else {
            return;
        };

        let frame_bounds = if group.size_mode == GroupSizeMode::Fixed || group.maximized {
            if let Some(frame_id) = group.frame_sticker_id {
                if let Some(frame) = self.stickers.get(&frame_id) {
                    Rect {
                        x: frame.transform.x,
                        y: frame.transform.y,
                        w: frame.width,
                        h: frame.height,
                    }
                } else if let Some(bounds) = self.compute_items_bounds(&group.items) {
                    let pad = 16.0;
                    Rect {
                        x: bounds.x - pad,
                        y: bounds.y - pad,
                        w: bounds.w + pad * 2.0,
                        h: bounds.h + pad * 2.0,
                    }
                } else {
                    Rect {
                        x: 200.0,
                        y: 160.0,
                        w: 420.0,
                        h: 300.0,
                    }
                }
            } else if let Some(bounds) = self.compute_items_bounds(&group.items) {
                let pad = 16.0;
                Rect {
                    x: bounds.x - pad,
                    y: bounds.y - pad,
                    w: bounds.w + pad * 2.0,
                    h: bounds.h + pad * 2.0,
                }
            } else {
                Rect {
                    x: 200.0,
                    y: 160.0,
                    w: 420.0,
                    h: 300.0,
                }
            }
        } else if let Some(bounds) = self.compute_items_bounds(&group.items) {
            let pad = 16.0;
            Rect {
                x: bounds.x - pad,
                y: bounds.y - pad,
                w: bounds.w + pad * 2.0,
                h: bounds.h + pad * 2.0,
            }
        } else {
            Rect {
                x: 200.0,
                y: 160.0,
                w: 420.0,
                h: 300.0,
            }
        };

        let frame_id = if let Some(id) = group.frame_sticker_id {
            id
        } else {
            let id = self.spawn_board_frame_sticker(group_id, &group.name, frame_bounds);
            if let Some(group_mut) = self.groups.get_mut(&group_id) {
                group_mut.frame_sticker_id = Some(id);
            }
            id
        };

        // Compute min child z_order before taking mutable borrow on frame.
        let min_child_z = group.items.iter()
            .filter_map(|sid| self.stickers.get(sid).map(|s| s.z_order))
            .min();

        // Determine parent group (if this frame is nested inside another group).
        let parent_group = self.groups.iter()
            .find_map(|(bid, b)| b.items.contains(&frame_id).then_some(*bid));

        if let Some(frame) = self.stickers.get_mut(&frame_id) {
            frame.name = format!("group:{}", group.name);
            frame.transform.x = frame_bounds.x;
            frame.transform.y = frame_bounds.y;
            frame.transform.scale = 1.0;
            frame.transform.rotation_deg = 0;
            frame.width = frame_bounds.w.max(120.0);
            frame.height = frame_bounds.h.max(100.0);
            frame.natural_width = frame.width;
            frame.natural_height = frame.height;
            frame.visible = !group.minimized;
            frame.opacity = 1.0;
            frame.group_id = parent_group;
            frame.crop = None;
            frame.mirrored = false;
            frame.mirrored_vertical = false;
            frame.locked = false;
            frame.theme_color = Some(group.theme_color);

            // Keep frame z_order always below all children so the background
            // renders beneath them.
            let min_z = min_child_z.unwrap_or(frame.z_order + 1);
            // Always force frame below children (not just when >=).
            frame.z_order = min_z - 1;
        }
        self.mark_dirty(frame_id);
        if group.minimized {
            self.hidden.insert(frame_id);
        } else {
            self.hidden.remove(&frame_id);
        }

        for sid in &group.items {
            if let Some(child) = self.stickers.get_mut(sid) {
                if !matches!(child.source, StickerSource::Group(_)) {
                    child.theme_color = Some(group.theme_color);
                }
            }
        }
    }

    pub(crate) fn spawn_board_frame_sticker(&mut self, group_id: GroupId, group_name: &str, bounds: Rect) -> StickerId {
        let id = StickerId(self.next_sticker_id);
        self.next_sticker_id += 1;

        let z = self
            .stickers
            .values()
            .filter(|s| s.group_id == Some(group_id))
            .map(|s| s.z_order)
            .min()
            .unwrap_or(self.next_z_order)
            - 1;

        self.stickers.insert(
            id,
            Sticker {
                id,
                name: format!("group:{}", group_name),
                kind: StickerKind::Group,
                source: StickerSource::Group(group_id),
                transform: Transform2D {
                    x: bounds.x,
                    y: bounds.y,
                    scale: 1.0,
                    rotation_deg: 0,
                },
                width: bounds.w.max(120.0),
                height: bounds.h.max(100.0),
                natural_width: bounds.w.max(120.0),
                natural_height: bounds.h.max(100.0),
                opacity: 1.0,
                mirrored: false,
                mirrored_vertical: false,
                visible: true,
                ignore_transparent_click: true,
                thumbnail: None,
                crop: None,
                view_rotation_deg: 0,
                group_id: None,
                filters: Vec::new(),
                theme_color: self.groups.get(&group_id).map(|b| b.theme_color),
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
        id
    }

    pub(crate) fn compute_items_bounds(&self, items: &[StickerId]) -> Option<Rect> {
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        let mut found = false;

        for sid in items {
            if let Some(sticker) = self.stickers.get(sid) {
                let r = sticker.rect();
                min_x = min_x.min(r.x);
                min_y = min_y.min(r.y);
                max_x = max_x.max(r.x + r.w);
                max_y = max_y.max(r.y + r.h);
                found = true;
            }
        }

        if !found {
            return None;
        }

        Some(Rect {
            x: min_x,
            y: min_y,
            w: (max_x - min_x).max(1.0),
            h: (max_y - min_y).max(1.0),
        })
    }

    // ── Detail inspect mode ──

    /// Toggle detail inspect mode for a sticker.
    /// When entering: save current state, enlarge window by `win_factor`× and view by `view_factor`×.
    /// When leaving: restore the saved state.
    pub fn toggle_detail_inspect(
        &mut self,
        id: StickerId,
        win_factor: f32,
        view_factor: f32,
        focus: Option<Vec2>,
    ) {
        // Compute group-relative offset before taking a mutable borrow on the sticker.
        let group_rel = self.compute_group_relative_offset(id);

        let sticker = match self.stickers.get_mut(&id) {
            Some(s) => s,
            None => return,
        };

        if let Some(saved) = sticker.detail_inspect_saved.take() {
            // Leaving inspect mode — restore saved state, but PRESERVE any
            // in-window zoom (`crop` size + uniform `scale`) the user
            // performed while inspecting. We do this by undoing only the
            // entry's transform multipliers (`applied_scale_factor` /
            // `applied_crop_factor`) instead of overwriting with the snapshot.
            let inv_scale = if saved.applied_scale_factor.abs() > f32::EPSILON {
                1.0 / saved.applied_scale_factor
            } else {
                1.0
            };
            let inv_crop = if saved.applied_crop_factor.abs() > f32::EPSILON {
                1.0 / saved.applied_crop_factor
            } else {
                1.0
            };

            // Undo the entry's scale boost; user's in-window zoom delta
            // remains baked into the resulting scale.
            sticker.transform.scale = (sticker.transform.scale * inv_scale).max(0.002);
            // Undo the entry's crop shrink, keeping its centre.
            if let Some(cur) = sticker.crop.as_mut() {
                let cx = cur.x + cur.w * 0.5;
                let cy = cur.y + cur.h * 0.5;
                cur.w = (cur.w / inv_crop).max(1.0);
                cur.h = (cur.h / inv_crop).max(1.0);
                cur.x = cx - cur.w * 0.5;
                cur.y = cy - cur.h * 0.5;
            }
            // Rotation/dimensions are restored straight from the snapshot;
            // these are not modified by in-window zoom/pan.
            sticker.view_rotation_deg = saved.view_rotation_deg;
            sticker.width = saved.width;
            sticker.height = saved.height;

            if let Some(gr) = &saved.group_rel {
                // Restore to group-relative position (group may have moved while
                // we were inspecting).
                if let Some(current_bounds) = self.compute_group_bounds_for_sticker(id) {
                    let sticker = self.stickers.get_mut(&id).unwrap();
                    sticker.transform.x = current_bounds.x + gr.rel_x / gr.group_w * current_bounds.w;
                    sticker.transform.y = current_bounds.y + gr.rel_y / gr.group_h * current_bounds.h;
                    sticker.transform.rotation_deg = saved.transform.rotation_deg;
                } else {
                    let sticker = self.stickers.get_mut(&id).unwrap();
                    sticker.transform.x = saved.transform.x;
                    sticker.transform.y = saved.transform.y;
                    sticker.transform.rotation_deg = saved.transform.rotation_deg;
                }
            } else {
                sticker.transform.x = saved.transform.x;
                sticker.transform.y = saved.transform.y;
                sticker.transform.rotation_deg = saved.transform.rotation_deg;
            }
        } else {
            // Entering inspect mode — save state and enlarge.
            let saved_scale = sticker.transform.scale;
            let saved = DetailInspectSnapshot {
                transform: sticker.transform.clone(),
                crop: sticker.crop.clone(),
                view_rotation_deg: sticker.view_rotation_deg,
                width: sticker.width,
                height: sticker.height,
                group_rel,
                applied_scale_factor: win_factor * view_factor,
                applied_crop_factor: view_factor,
            };
            sticker.detail_inspect_saved = Some(saved);
            let _ = saved_scale; // (kept for potential future use)

            // Compute current center before any changes.
            let (dw, dh) = sticker.display_size();
            let cx = sticker.transform.x + dw * 0.5;
            let cy = sticker.transform.y + dh * 0.5;

            // Map optional screen focus point to image coordinates before changes.
            let focus_img = focus.map(|p| sticker.screen_point_to_image(p.x, p.y));

            // Apply view zoom via crop: shrink the visible region to 1/view_factor
            // of the original, centered.
            let base_w = sticker.crop.as_ref().map(|c| c.w).unwrap_or(sticker.width);
            let base_h = sticker.crop.as_ref().map(|c| c.h).unwrap_or(sticker.height);
            let base_x = sticker.crop.as_ref().map(|c| c.x).unwrap_or(0.0);
            let base_y = sticker.crop.as_ref().map(|c| c.y).unwrap_or(0.0);

            let new_cw = base_w / view_factor;
            let new_ch = base_h / view_factor;
            let (new_cx, new_cy) = if let Some((fx, fy)) = focus_img {
                let mut cx = fx - new_cw * 0.5;
                let mut cy = fy - new_ch * 0.5;
                let max_x = base_x + (base_w - new_cw).max(0.0);
                let max_y = base_y + (base_h - new_ch).max(0.0);
                cx = cx.clamp(base_x, max_x);
                cy = cy.clamp(base_y, max_y);
                (cx, cy)
            } else {
                (
                    base_x + (base_w - new_cw) * 0.5,
                    base_y + (base_h - new_ch) * 0.5,
                )
            };
            sticker.crop = Some(Rect {
                x: new_cx,
                y: new_cy,
                w: new_cw,
                h: new_ch,
            });

            // Enlarge the window by win_factor.
            // Since display_size = crop.w * scale, and crop was divided by view_factor,
            // we need scale *= win_factor * view_factor to get the desired window size.
            sticker.transform.scale *= win_factor * view_factor;

            // Position after all changes.
            if let (Some(focus_screen), Some((fx, fy))) = (focus, focus_img) {
                // Keep the focused image point under the cursor after entering inspect mode.
                sticker.transform.x = focus_screen.x - (fx - new_cx) * sticker.transform.scale;
                sticker.transform.y = focus_screen.y - (fy - new_cy) * sticker.transform.scale;
            } else {
                // Fallback to center-preserving behavior.
                let (new_dw, new_dh) = sticker.display_size();
                sticker.transform.x = cx - new_dw * 0.5;
                sticker.transform.y = cy - new_dh * 0.5;
            }
        }
    }

    /// Check if a sticker is currently in detail inspect mode.
    pub fn is_detail_inspect(&self, id: StickerId) -> bool {
        self.stickers
            .get(&id)
            .map(|s| s.detail_inspect_saved.is_some())
            .unwrap_or(false)
    }

    // ── Group enlarge mode ──

    /// Toggle group-enlarge mode for a sticker.
    /// When entering: record the sticker's relative position within its group,
    /// then enlarge it to fill the group bounds (centered, maintaining aspect ratio).
    /// When leaving: restore the sticker to its saved group-relative position.
    /// If the sticker is not in a group, this is a no-op.
    pub fn toggle_group_enlarge(&mut self, id: StickerId) {
        let sticker = match self.stickers.get(&id) {
            Some(s) => s,
            None => return,
        };

        if sticker.group_enlarge_saved.is_some() {
            // Leaving group-enlarge mode — restore.
            self.restore_group_enlarge(id);
        } else {
            // Entering group-enlarge mode.
            self.enter_group_enlarge(id);
        }
    }

    fn enter_group_enlarge(&mut self, id: StickerId) {
        let sticker = match self.stickers.get(&id) {
            Some(s) => s,
            None => return,
        };

        let group_id = match sticker.group_id {
            Some(gid) => gid,
            None => return, // not in a group — no-op
        };

        // Compute group bounds from sibling items (excluding self to get "other items" bounds,
        // but we actually want the full group bounds including self).
        let group = match self.groups.get(&group_id) {
            Some(g) => g,
            None => return,
        };
        let group_bounds = match self.compute_items_bounds(&group.items) {
            Some(b) => b,
            None => return,
        };

        let sticker = self.stickers.get(&id).unwrap();

        // Save current state with group-relative offset.
        let rel_x = sticker.transform.x - group_bounds.x;
        let rel_y = sticker.transform.y - group_bounds.y;

        let saved = GroupEnlargeSnapshot {
            transform: sticker.transform.clone(),
            width: sticker.width,
            height: sticker.height,
            crop: sticker.crop.clone(),
            view_rotation_deg: sticker.view_rotation_deg,
            rel_x,
            rel_y,
            group_w: group_bounds.w,
            group_h: group_bounds.h,
            applied_scale_factor: 1.0, // filled in below after we know fit_w/dw
        };

        let sticker = self.stickers.get_mut(&id).unwrap();
        sticker.group_enlarge_saved = Some(saved);

        // Compute the maximum size that fits within group bounds while
        // preserving the sticker's aspect ratio, then center it.
        let (dw, dh) = sticker.display_size();
        if dw <= 0.0 || dh <= 0.0 {
            return;
        }
        let aspect = dw / dh;
        let (fit_w, fit_h) = if group_bounds.w / group_bounds.h > aspect {
            // Group is wider than sticker aspect — height-limited.
            (group_bounds.h * aspect, group_bounds.h)
        } else {
            // Group is taller — width-limited.
            (group_bounds.w, group_bounds.w / aspect)
        };

        // Scale factor to go from current display size to fit size.
        let scale_mul = (fit_w / dw).max(f32::EPSILON);
        let new_scale = sticker.transform.scale * scale_mul;
        sticker.transform.scale = new_scale;
        if let Some(saved_mut) = sticker.group_enlarge_saved.as_mut() {
            saved_mut.applied_scale_factor = scale_mul;
        }

        // Center within group bounds.
        let (new_dw, new_dh) = sticker.display_size();
        sticker.transform.x = group_bounds.x + (group_bounds.w - new_dw) * 0.5;
        sticker.transform.y = group_bounds.y + (group_bounds.h - new_dh) * 0.5;
    }

    fn restore_group_enlarge(&mut self, id: StickerId) {
        let sticker = match self.stickers.get_mut(&id) {
            Some(s) => s,
            None => return,
        };

        let saved = match sticker.group_enlarge_saved.take() {
            Some(s) => s,
            None => return,
        };

        // Restore intrinsic dimensions (these aren't affected by in-window zoom).
        sticker.width = saved.width;
        sticker.height = saved.height;
        sticker.view_rotation_deg = saved.view_rotation_deg;
        sticker.transform.rotation_deg = saved.transform.rotation_deg;

        // Undo only the entry's scale boost, preserving any in-window zoom
        // delta the user applied during group-enlarge.
        let inv = if saved.applied_scale_factor.abs() > f32::EPSILON {
            1.0 / saved.applied_scale_factor
        } else {
            1.0
        };
        sticker.transform.scale = (sticker.transform.scale * inv).max(0.002);
        // Crop is unchanged by enter_group_enlarge, so leave the user's
        // current crop intact (it already reflects any in-window pan/zoom).
        if sticker.crop.is_none() {
            sticker.crop = saved.crop;
        }

        // Try to restore to group-relative position using current group bounds.
        let group_id = sticker.group_id;
        if let Some(gid) = group_id {
            if let Some(group) = self.groups.get(&gid) {
                if let Some(current_bounds) = self.compute_items_bounds(&group.items) {
                    let sticker = self.stickers.get_mut(&id).unwrap();
                    // Proportionally map the saved relative offset to the (potentially changed) group bounds.
                    sticker.transform.x = current_bounds.x + saved.rel_x / saved.group_w * current_bounds.w;
                    sticker.transform.y = current_bounds.y + saved.rel_y / saved.group_h * current_bounds.h;
                    return;
                }
            }
        }

        // Fallback: restore absolute position.
        let sticker = self.stickers.get_mut(&id).unwrap();
        sticker.transform.x = saved.transform.x;
        sticker.transform.y = saved.transform.y;
    }

    /// Check if a sticker is currently in group-enlarge mode.
    pub fn is_group_enlarged(&self, id: StickerId) -> bool {
        self.stickers
            .get(&id)
            .map(|s| s.group_enlarge_saved.is_some())
            .unwrap_or(false)
    }

    // ── Helpers ──

    /// Compute the relative offset of a sticker within its group.
    /// Returns `None` if the sticker is not in a group.
    fn compute_group_relative_offset(&self, id: StickerId) -> Option<GroupRelativeOffset> {
        let sticker = self.stickers.get(&id)?;
        let group_id = sticker.group_id?;
        let group = self.groups.get(&group_id)?;
        let bounds = self.compute_items_bounds(&group.items)?;
        if bounds.w <= 0.0 || bounds.h <= 0.0 {
            return None;
        }
        Some(GroupRelativeOffset {
            rel_x: sticker.transform.x - bounds.x,
            rel_y: sticker.transform.y - bounds.y,
            group_w: bounds.w,
            group_h: bounds.h,
        })
    }

    /// Compute the current group bounds for the group that contains the given sticker.
    /// Returns `None` if the sticker is not in a group, or the group is empty.
    fn compute_group_bounds_for_sticker(&self, id: StickerId) -> Option<Rect> {
        let sticker = self.stickers.get(&id)?;
        let group_id = sticker.group_id?;
        let group = self.groups.get(&group_id)?;
        self.compute_items_bounds(&group.items)
    }
}