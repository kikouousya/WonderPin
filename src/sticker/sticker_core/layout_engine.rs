// File: src/sticker/layout_engine.rs

/// Layout engine for arranging rectangular items within a container.
///
/// Algorithm: Aspect-Aware Treemap with weight-proportional strip thickness
/// and aspect-aware item redistribution.
///
/// Phase 1 – Greedy strip building: items are greedily assigned to strips
///   to minimize aspect-ratio distortion.
/// Phase 2 – Sequential layout: each strip's thickness is proportional to
///   its total weight (guaranteeing the container is perfectly filled).
///   Within each strip, item lengths are distributed by native aspect ratio
///   rather than by weight, giving cells whose aspect ratios are uniformly
///   distorted by a single factor K ≈ 1.
/// Phase 3 – Same-direction redistribution: consecutive strips that advance
///   in the same direction have their thicknesses partially shifted towards
///   the ideal aspect-derived thickness while keeping the group's total
///   thickness constant. This further reduces per-cell distortion.

/// Input item for layout computation.
#[derive(Debug, Clone)]
pub struct LayoutItem {
    pub id: u64,
    /// Native width / native height (clamped to 0.1..10.0).
    pub aspect: f32,
    /// Relative weight (area share). Groups use item-count, normal stickers use 1.0.
    pub weight: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct SeamlessOptions {
    pub spacing: f32,
    pub container_tolerance: f32,
    pub weight_iters: usize,
    pub aspect_probes: usize,
    /// Penalty multiplier for container/group range deviation (default 2.0).
    pub penalty_container_change: f32,
    /// Penalty multiplier for area-similarity distortion (default 3.0).
    pub penalty_area_similarity: f32,
    /// Penalty multiplier for unfilled gaps inside the container (default 5.0).
    pub penalty_fill_gap: f32,
}

impl Default for SeamlessOptions {
    fn default() -> Self {
        Self {
            spacing: 0.0,
            container_tolerance: 0.10,
            weight_iters: 2,
            aspect_probes: 4,
            penalty_container_change: 2.0,
            penalty_area_similarity: 3.0,
            penalty_fill_gap: 5.0,
        }
    }
}

/// Output: a placed rectangle.
#[derive(Debug, Clone)]
pub struct PlacedRect {
    pub id: u64,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone)]
struct TreeMapNode {
    id: u64,
    rect_x: f32,
    rect_y: f32,
    rect_w: f32,
    rect_h: f32,
}

/// A strip of items sliced from the remaining container.
#[derive(Debug, Clone)]
struct Strip {
    items: Vec<LayoutItem>,
    is_horizontal_advance: bool,
    /// Weight-proportional thickness (set during build).
    weight_thickness: f32,
}

// ---------------------------------------------------------------------------
// Treemap-based layout (original algorithm)
// ---------------------------------------------------------------------------

/// Compute a space-filling layout for `items` within a container of
/// `(container_w, container_h)`. Returns placed rectangles with positions
/// relative to (0, 0); the caller adds the container origin.
///
/// `spacing` is the gap between items.
pub fn compute_layout(
    items: &[LayoutItem],
    container_w: f32,
    container_h: f32,
    spacing: f32,
) -> Vec<PlacedRect> {
    compute_layout_with_iters(items, container_w, container_h, spacing, 2)
}

fn compute_layout_with_iters(
    items: &[LayoutItem],
    container_w: f32,
    container_h: f32,
    spacing: f32,
    weight_iters: usize,
) -> Vec<PlacedRect> {
    if items.is_empty() || container_w <= 0.0 || container_h <= 0.0 {
        return Vec::new();
    }

    if items.len() == 1 {
        let it = &items[0];
        let usable_w = container_w - spacing;
        let usable_h = container_h - spacing;
        if usable_w <= 0.0 || usable_h <= 0.0 {
            return Vec::new();
        }
        let (w, h) = fit_aspect(it.aspect, usable_w, usable_h);
        return vec![PlacedRect {
            id: it.id,
            x: spacing * 0.5 + (usable_w - w) * 0.5,
            y: spacing * 0.5 + (usable_h - h) * 0.5,
            w,
            h,
        }];
    }

    let mut pool = items.to_vec();
    pool.sort_by(|a, b| {
        b.weight
            .partial_cmp(&a.weight)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut strips = build_strips(&mut pool, container_w, container_h);

    for _ in 0..weight_iters.max(1) {
        redistribute_thicknesses(&mut strips, container_w, container_h);
    }

    let result_nodes = layout_strips(&strips, container_w, container_h);

    let mut placed = Vec::with_capacity(result_nodes.len());
    let half_space = spacing * 0.5;

    for node in &result_nodes {
        let iw = (node.rect_w - spacing).max(1.0);
        let ih = (node.rect_h - spacing).max(1.0);
        let aspect = items.iter().find(|it| it.id == node.id).unwrap().aspect;
        let (fw, fh) = fit_aspect_tolerant(aspect, iw, ih, 0.01);
        placed.push(PlacedRect {
            id: node.id,
            x: node.rect_x + half_space + (iw - fw) * 0.5,
            y: node.rect_y + half_space + (ih - fh) * 0.5,
            w: fw,
            h: fh,
        });
    }

    placed
}


/// Compute layout with probe-based container shrink search.
pub fn treemap_layout(
    items: &[LayoutItem],
    container_w: f32,
    container_h: f32,
    opts: SeamlessOptions,
) -> (Vec<PlacedRect>, f32, f32) {
    if items.is_empty() || container_w <= 0.0 || container_h <= 0.0 {
        return (Vec::new(), container_w.max(0.0), container_h.max(0.0));
    }

    let tol = opts.container_tolerance.clamp(0.0, 0.30);
    let probes = opts.aspect_probes.max(1);
    let mut best = Vec::new();
    let mut best_w = container_w;
    let mut best_h = container_h;
    let mut best_cost = f32::MAX;

    let total_weight: f32 = items.iter().map(|it| it.weight).sum();
    let total_container_area = container_w * container_h;

    for width_pattern in 0..probes {
        for height_pattern in 0..probes {
            let width_scale = if probes <= 1 {
                1.0
            } else {
                1.0 - tol * (width_pattern as f32 / (probes - 1) as f32)
            };
            let height_scale = if probes <= 1 {
                1.0
            } else {
                1.0 - tol * (height_pattern as f32 / (probes - 1) as f32)
            };
            let probe_w = (container_w * width_scale).max(1.0);
            let probe_h = (container_h * height_scale).max(1.0);
            let placed =
                compute_layout_with_iters(items, probe_w, probe_h, opts.spacing, opts.weight_iters);

            let mut aspect_distortion = 0.0_f32;
            let mut area_change = 0.0_f32;
            for p in &placed {
                let item = items.iter().find(|it| it.id == p.id).unwrap();
                let placed_aspect = p.w / p.h.max(0.001);
                let ratio = placed_aspect / item.aspect.max(0.001);
                aspect_distortion += (ratio.ln()).abs();
                let ideal_area = total_container_area * (item.weight / total_weight.max(0.001));
                let actual_area = p.w * p.h;
                area_change += ((actual_area - ideal_area) / ideal_area.max(0.001)).abs();
            }

            let cost = aspect_distortion * 10.0 + area_change;

            if cost < best_cost {
                best_cost = cost;
                best = placed;
                best_w = probe_w;
                best_h = probe_h;
            }
        }
    }

    (best, best_w, best_h)
}

// ---------------------------------------------------------------------------
// Phase 1: Greedy strip building
// ---------------------------------------------------------------------------

fn build_strips(
    remaining: &mut Vec<LayoutItem>,
    container_w: f32,
    container_h: f32,
) -> Vec<Strip> {
    let mut strips = Vec::new();
    let mut cur_w = container_w;
    let mut cur_h = container_h;

    while !remaining.is_empty() {
        if cur_w <= 0.001 || cur_h <= 0.001 {
            let is_hz = cur_w > cur_h;
            strips.push(Strip {
                items: remaining.drain(..).collect(),
                is_horizontal_advance: is_hz,
                weight_thickness: if is_hz { cur_w } else { cur_h },
            });
            break;
        }

        let is_hz = cur_w > cur_h;
        let strip_len = if is_hz { cur_h } else { cur_w };

        let rem_weight: f32 = remaining.iter().map(|it| it.weight).sum();
        let area_scale = (cur_w * cur_h) / rem_weight.max(0.001);

        let mut row: Vec<LayoutItem> = Vec::new();
        let mut row_weight = 0.0;
        let mut best_error = f32::INFINITY;

        loop {
            let mut best_idx = None;
            let mut min_err = f32::INFINITY;

            for (i, item) in remaining.iter().enumerate() {
                let new_weight = row_weight + item.weight;
                let strip_area = new_weight * area_scale;
                let thickness = strip_area / strip_len.max(0.001);
                if thickness < 0.001 {
                    continue;
                }

                let ideal_total: f32 = row
                    .iter()
                    .chain(std::iter::once(item))
                    .map(|it| {
                        let base = if is_hz {
                            thickness / it.aspect.max(0.001)
                        } else {
                            thickness * it.aspect
                        };
                        base * it.weight
                    })
                    .sum();
                let scale = strip_len / ideal_total.max(0.001);
                let err = scale.max(1.0 / scale);

                if err < min_err {
                    min_err = err;
                    best_idx = Some(i);
                }
            }

            if let Some(idx) = best_idx {
                if row.is_empty() || min_err <= best_error * 1.05 {
                    best_error = min_err;
                    let item = remaining.remove(idx);
                    row_weight += item.weight;
                    row.push(item);
                } else {
                    break;
                }
            } else {
                break;
            }
        }

        let thickness = row_weight * area_scale / strip_len.max(0.001);
        if is_hz {
            cur_w = (cur_w - thickness).max(0.0);
        } else {
            cur_h = (cur_h - thickness).max(0.0);
        }

        strips.push(Strip {
            items: row,
            is_horizontal_advance: is_hz,
            weight_thickness: thickness,
        });
    }

    strips
}

// ---------------------------------------------------------------------------
// Phase 2.5: Redistribute thicknesses among same-direction consecutive strips
// ---------------------------------------------------------------------------

fn redistribute_thicknesses(strips: &mut [Strip], container_w: f32, container_h: f32) {
    let n = strips.len();
    if n <= 1 {
        return;
    }

    let mut strip_lens: Vec<f32> = Vec::with_capacity(n);
    {
        let mut sw = container_w;
        let mut sh = container_h;
        for s in strips.iter() {
            let sl = if s.is_horizontal_advance { sh } else { sw };
            strip_lens.push(sl);
            if s.is_horizontal_advance {
                sw = (sw - s.weight_thickness).max(0.0);
            } else {
                sh = (sh - s.weight_thickness).max(0.0);
            }
        }
    }

    let mut i = 0;
    while i < n {
        let dir = strips[i].is_horizontal_advance;
        let run_start = i;
        while i < n && strips[i].is_horizontal_advance == dir {
            i += 1;
        }
        let run_end = i;
        let run_len = run_end - run_start;
        if run_len <= 1 {
            continue;
        }

        let run_total_t: f32 = strips[run_start..run_end]
            .iter()
            .map(|s| s.weight_thickness)
            .sum();

        if run_total_t <= 0.001 {
            continue;
        }

        let strip_len = strip_lens[run_start];

        let ideals: Vec<f32> = strips[run_start..run_end]
            .iter()
            .map(|s| ideal_thickness_for(&s.items, dir, strip_len))
            .collect();
        let ideal_sum: f32 = ideals.iter().sum();

        if ideal_sum <= 0.001 {
            continue;
        }

        let normalized: Vec<f32> = ideals
            .iter()
            .map(|&t| t / ideal_sum * run_total_t)
            .collect();

        let blend = 0.7;
        for (j, s) in strips[run_start..run_end].iter_mut().enumerate() {
            s.weight_thickness = s.weight_thickness * (1.0 - blend) + normalized[j] * blend;
        }

        let new_sum: f32 = strips[run_start..run_end]
            .iter()
            .map(|s| s.weight_thickness)
            .sum();
        if new_sum > 0.001 {
            let correction = run_total_t / new_sum;
            for s in &mut strips[run_start..run_end] {
                s.weight_thickness *= correction;
            }
        }
    }
}

fn ideal_thickness_for(items: &[LayoutItem], is_horizontal: bool, strip_len: f32) -> f32 {
    if items.is_empty() || strip_len <= 0.001 {
        return 0.0;
    }
    let sum: f32 = items
        .iter()
        .map(|it| {
            if is_horizontal {
                it.weight / it.aspect.max(0.001)
            } else {
                it.weight * it.aspect
            }
        })
        .sum();
    if sum > 0.001 {
        strip_len / sum
    } else {
        strip_len
    }
}

// ---------------------------------------------------------------------------
// Phase 3: Sequential layout
// ---------------------------------------------------------------------------

fn layout_strips(strips: &[Strip], container_w: f32, container_h: f32) -> Vec<TreeMapNode> {
    let mut nodes = Vec::new();
    let mut cur_x = 0.0_f32;
    let mut cur_y = 0.0_f32;
    let mut cur_w = container_w;
    let mut cur_h = container_h;

    for (si, strip) in strips.iter().enumerate() {
        if strip.items.is_empty() || cur_w <= 0.001 || cur_h <= 0.001 {
            for item in &strip.items {
                nodes.push(TreeMapNode {
                    id: item.id,
                    rect_x: cur_x,
                    rect_y: cur_y,
                    rect_w: 1.0,
                    rect_h: 1.0,
                });
            }
            continue;
        }

        let strip_len = if strip.is_horizontal_advance {
            cur_h
        } else {
            cur_w
        };

        let is_last = si == strips.len() - 1;
        let t = if is_last {
            if strip.is_horizontal_advance {
                cur_w
            } else {
                cur_h
            }
        } else {
            strip.weight_thickness
        };

        let ideal_lens: Vec<f32> = strip
            .items
            .iter()
            .map(|item| {
                let base = if strip.is_horizontal_advance {
                    t / item.aspect.max(0.001)
                } else {
                    t * item.aspect
                };
                base * item.weight
            })
            .collect();
        let ideal_sum: f32 = ideal_lens.iter().sum();
        let len_scale = if ideal_sum > 0.001 {
            strip_len / ideal_sum
        } else {
            1.0
        };

        let mut offset = 0.0;
        for (idx, item) in strip.items.iter().enumerate() {
            let item_len = ideal_lens[idx] * len_scale;
            if strip.is_horizontal_advance {
                nodes.push(TreeMapNode {
                    id: item.id,
                    rect_x: cur_x,
                    rect_y: cur_y + offset,
                    rect_w: t,
                    rect_h: item_len,
                });
            } else {
                nodes.push(TreeMapNode {
                    id: item.id,
                    rect_x: cur_x + offset,
                    rect_y: cur_y,
                    rect_w: item_len,
                    rect_h: t,
                });
            }
            offset += item_len;
        }

        if strip.is_horizontal_advance {
            cur_x += t;
            cur_w = (cur_w - t).max(0.0);
        } else {
            cur_y += t;
            cur_h = (cur_h - t).max(0.0);
        }
    }

    nodes
}

/// Fit an aspect ratio into a box, preserving ratio (contain mode).
fn fit_aspect(aspect: f32, max_w: f32, max_h: f32) -> (f32, f32) {
    let w1 = max_w;
    let h1 = max_w / aspect;
    if h1 <= max_h {
        (w1, h1)
    } else {
        let h2 = max_h;
        let w2 = max_h * aspect;
        (w2, h2)
    }
}

/// Fit an aspect ratio into a box, allowing up to `tolerance` (0.0–1.0)
/// aspect-ratio distortion to better fill the cell.
fn fit_aspect_tolerant(aspect: f32, max_w: f32, max_h: f32, tolerance: f32) -> (f32, f32) {
    let cell_aspect = max_w / max_h.max(0.001);
    let lo = aspect / (1.0 + tolerance);
    let hi = aspect * (1.0 + tolerance);
    let effective = cell_aspect.clamp(lo, hi);
    fit_aspect(effective, max_w, max_h)
}

// ===========================================================================
// DP ROW BASED
// ===========================================================================

pub fn dp_row_based_layout(
    items: &[LayoutItem],
    container_w: f32,
    container_h: f32,
    options: SeamlessOptions,
) -> Vec<PlacedRect> {
    if items.is_empty() {
        return vec![];
    }

    let total_weight: f32 = items.iter().map(|item| item.weight).sum();
    let target_total_area = container_w * container_h;

    // Generate multiple ordering sequences for heuristic search
    let mut sequences: Vec<Vec<&LayoutItem>> = Vec::new();
    let base_seq: Vec<&LayoutItem> = items.iter().collect();

    sequences.push(base_seq.clone());

    let mut seq_weight_desc = base_seq.clone();
    seq_weight_desc.sort_by(|a, b| b.weight.partial_cmp(&a.weight).unwrap());
    sequences.push(seq_weight_desc);

    let mut seq_ideal_height = base_seq.clone();
    seq_ideal_height.sort_by(|a, b| {
        let h_a = (a.weight / a.aspect).sqrt();
        let h_b = (b.weight / b.aspect).sqrt();
        h_b.partial_cmp(&h_a).unwrap()
    });
    sequences.push(seq_ideal_height);

    for i in 0..options.weight_iters.saturating_sub(3) {
        let mut seq_rand = base_seq.clone();
        seq_rand.sort_by_cached_key(|item| {
            let mut hash = item.id.wrapping_mul(0x517cc1b727220a95);
            hash ^= hash >> 32;
            hash.wrapping_add(i as u64 * 0x71b1858986640f33)
        });
        sequences.push(seq_rand);
    }

    let mut best_layout = None;
    let mut best_cost = f32::MAX;

    let min_h = container_h * (1.0 - options.container_tolerance);
    let max_h = container_h * (1.0 + options.container_tolerance);

    for seq in &sequences {
        let target_areas: Vec<f32> = seq
            .iter()
            .map(|item| target_total_area * (item.weight / total_weight))
            .collect();

        let probes = options.aspect_probes.max(1);
        for i in 0..probes {
            let t = if probes == 1 {
                0.5
            } else {
                i as f32 / (probes - 1) as f32
            };
            let width_multiplier =
                1.0 - options.container_tolerance + (2.0 * options.container_tolerance * t);
            let test_w = container_w * width_multiplier;

            let (rows, actual_h, dp_error) =
                solve_dp_rows(seq, test_w, options.spacing, &target_areas);

            let mut h_penalty = 0.0;
            if actual_h < min_h {
                h_penalty = (min_h - actual_h).powi(2) * 1000.0;
            } else if actual_h > max_h {
                h_penalty = (actual_h - max_h).powi(2) * 1500.0;
            }

            let total_cost = dp_error + h_penalty;

            if total_cost < best_cost {
                best_cost = total_cost;
                best_layout = Some((seq.clone(), rows, test_w));
            }
        }
    }

    let (best_seq, best_rows, best_w) = best_layout.unwrap();
    let mut result = Vec::with_capacity(items.len());
    let mut current_y = 0.0;

    for row_indices in best_rows {
        let num_items = row_indices.len() as f32;
        let gaps = (num_items - 1.0) * options.spacing;
        let sum_aspect: f32 = row_indices.iter().map(|&idx| best_seq[idx].aspect).sum();

        let row_h = (best_w - gaps) / sum_aspect;

        let mut current_x = 0.0;
        for &idx in &row_indices {
            let item = best_seq[idx];
            let w = row_h * item.aspect;

            result.push(PlacedRect {
                id: item.id,
                x: current_x,
                y: current_y,
                w,
                h: row_h,
            });

            current_x += w + options.spacing;
        }
        current_y += row_h + options.spacing;
    }

    result
}

/// Row DP: find optimal line-break strategy to minimize area error
fn solve_dp_rows(
    items: &[&LayoutItem],
    test_w: f32,
    spacing: f32,
    target_areas: &[f32],
) -> (Vec<Vec<usize>>, f32, f32) {
    let n = items.len();
    let mut dp = vec![f32::MAX; n + 1];
    let mut parent = vec![0; n + 1];
    dp[0] = 0.0;

    for i in 1..=n {
        for j in 0..i {
            let num_items = (i - j) as f32;
            let gaps = (num_items - 1.0) * spacing;

            if gaps >= test_w {
                continue;
            }

            let sum_aspect: f32 = items[j..i].iter().map(|item| item.aspect).sum();
            let h = (test_w - gaps) / sum_aspect;

            let mut cost_inc = 0.0;
            for k in j..i {
                let actual_area = h * h * items[k].aspect;
                let target = target_areas[k].max(0.001);
                let ratio = actual_area / target;
                let ratio_err = (ratio.ln()).abs();
                cost_inc += ratio_err;
            }

            let cost = dp[j] + cost_inc;
            if cost < dp[i] {
                dp[i] = cost;
                parent[i] = j;
            }
        }
    }

    let mut rows = Vec::new();
    let mut curr = n;
    while curr > 0 {
        let p = parent[curr];
        let mut row = Vec::new();
        for k in p..curr {
            row.push(k);
        }
        rows.push(row);
        curr = p;
    }
    rows.reverse();

    let mut actual_h = 0.0;
    for (idx, row) in rows.iter().enumerate() {
        let num_items = row.len() as f32;
        let gaps = (num_items - 1.0) * spacing;
        let sum_aspect: f32 = row.iter().map(|&k| items[k].aspect).sum();
        let h = (test_w - gaps) / sum_aspect;
        actual_h += h;
        if idx < rows.len() - 1 {
            actual_h += spacing;
        }
    }

    (rows, actual_h, dp[n])
}

// ===========================================================================
// DP COLUMN BASED
// ===========================================================================

/// Column-based DP layout: items flow into columns (vertical strips).
/// Each column has a fixed width; items within a column are stacked vertically
/// with their widths equal to the column width, heights determined by aspect ratio.
///
/// This is the transpose of the row-based DP:
///   - Row DP: items in a row share the same height, widths = height × aspect
///   - Column DP: items in a column share the same width, heights = width / aspect
///
/// The DP finds optimal "column-break" positions to minimize area distortion.
pub fn dp_column_based_layout(
    items: &[LayoutItem],
    container_w: f32,
    container_h: f32,
    options: SeamlessOptions,
) -> Vec<PlacedRect> {
    if items.is_empty() {
        return vec![];
    }

    let total_weight: f32 = items.iter().map(|item| item.weight).sum();
    let target_total_area = container_w * container_h;

    // Generate multiple ordering sequences for heuristic search
    let mut sequences: Vec<Vec<&LayoutItem>> = Vec::new();
    let base_seq: Vec<&LayoutItem> = items.iter().collect();

    sequences.push(base_seq.clone());

    let mut seq_weight_desc = base_seq.clone();
    seq_weight_desc.sort_by(|a, b| b.weight.partial_cmp(&a.weight).unwrap());
    sequences.push(seq_weight_desc);

    // Sort by ideal width descending (good for column layout)
    let mut seq_ideal_width = base_seq.clone();
    seq_ideal_width.sort_by(|a, b| {
        let w_a = (a.weight * a.aspect).sqrt();
        let w_b = (b.weight * b.aspect).sqrt();
        w_b.partial_cmp(&w_a).unwrap()
    });
    sequences.push(seq_ideal_width);

    // Sort by inverse aspect (tall items first — they pack columns better)
    let mut seq_tall_first = base_seq.clone();
    seq_tall_first.sort_by(|a, b| {
        a.aspect.partial_cmp(&b.aspect).unwrap() // ascending aspect = tallest first
    });
    sequences.push(seq_tall_first);

    for i in 0..options.weight_iters.saturating_sub(4) {
        let mut seq_rand = base_seq.clone();
        seq_rand.sort_by_cached_key(|item| {
            let mut hash = item.id.wrapping_mul(0x9e3779b97f4a7c15);
            hash ^= hash >> 32;
            hash.wrapping_add(i as u64 * 0x6a09e667f3bcc908)
        });
        sequences.push(seq_rand);
    }

    let mut best_layout = None;
    let mut best_cost = f32::MAX;

    let min_w = container_w * (1.0 - options.container_tolerance);
    let max_w = container_w * (1.0 + options.container_tolerance);

    for seq in &sequences {
        let target_areas: Vec<f32> = seq
            .iter()
            .map(|item| target_total_area * (item.weight / total_weight))
            .collect();

        let probes = options.aspect_probes.max(1);
        for i in 0..probes {
            let t = if probes == 1 {
                0.5
            } else {
                i as f32 / (probes - 1) as f32
            };
            let height_multiplier =
                1.0 - options.container_tolerance + (2.0 * options.container_tolerance * t);
            let test_h = container_h * height_multiplier;

            let (cols, actual_w, dp_error) =
                solve_dp_cols(seq, test_h, options.spacing, &target_areas);

            let mut w_penalty = 0.0;
            if actual_w < min_w {
                w_penalty = (min_w - actual_w).powi(2) * 1000.0;
            } else if actual_w > max_w {
                w_penalty = (actual_w - max_w).powi(2) * 1500.0;
            }

            let total_cost = dp_error + w_penalty;

            if total_cost < best_cost {
                best_cost = total_cost;
                best_layout = Some((seq.clone(), cols, test_h));
            }
        }
    }

    let (best_seq, best_cols, best_h) = best_layout.unwrap();
    let mut result = Vec::with_capacity(items.len());
    let mut current_x = 0.0;

    for col_indices in best_cols {
        let num_items = col_indices.len() as f32;
        let gaps = (num_items - 1.0) * options.spacing;
        // Sum of inverse aspects: in a column, each item's height = col_w / aspect
        // Total height = col_w × Σ(1/aspect) + gaps = test_h
        // → col_w = (test_h - gaps) / Σ(1/aspect)
        let sum_inv_aspect: f32 = col_indices
            .iter()
            .map(|&idx| 1.0 / best_seq[idx].aspect.max(0.001))
            .sum();

        let col_w = (best_h - gaps) / sum_inv_aspect.max(0.001);

        let mut current_y = 0.0;
        for &idx in &col_indices {
            let item = best_seq[idx];
            let h = col_w / item.aspect.max(0.001);

            result.push(PlacedRect {
                id: item.id,
                x: current_x,
                y: current_y,
                w: col_w,
                h,
            });

            current_y += h + options.spacing;
        }
        current_x += col_w + options.spacing;
    }

    result
}

/// Column DP: find optimal column-break positions to minimize area error.
///
/// For a column of items with a shared width W:
///   - Each item's height = W / aspect_i
///   - Total column height = W × Σ(1/aspect_i) + gaps
///   - We want total height = test_h, so W = (test_h - gaps) / Σ(1/aspect_i)
///   - Each item's area = W × (W / aspect_i) = W² / aspect_i
fn solve_dp_cols(
    items: &[&LayoutItem],
    test_h: f32,
    spacing: f32,
    target_areas: &[f32],
) -> (Vec<Vec<usize>>, f32, f32) {
    let n = items.len();
    let mut dp = vec![f32::MAX; n + 1];
    let mut parent = vec![0; n + 1];
    dp[0] = 0.0;

    for i in 1..=n {
        for j in 0..i {
            let num_items = (i - j) as f32;
            let gaps = (num_items - 1.0) * spacing;

            if gaps >= test_h {
                continue;
            }

            // Sum of 1/aspect for items in this column
            let sum_inv_aspect: f32 = items[j..i]
                .iter()
                .map(|item| 1.0 / item.aspect.max(0.001))
                .sum();

            // Column width so that items exactly fill test_h vertically
            let col_w = (test_h - gaps) / sum_inv_aspect.max(0.001);

            let mut cost_inc = 0.0;
            for k in j..i {
                // Actual area = col_w × (col_w / aspect_k) = col_w² / aspect_k
                let actual_area = col_w * col_w / items[k].aspect.max(0.001);
                let target = target_areas[k].max(0.001);
                let ratio = actual_area / target;
                let ratio_err = (ratio.ln()).abs();
                cost_inc += ratio_err;
            }

            let cost = dp[j] + cost_inc;
            if cost < dp[i] {
                dp[i] = cost;
                parent[i] = j;
            }
        }
    }

    // Backtrack to reconstruct columns
    let mut cols = Vec::new();
    let mut curr = n;
    while curr > 0 {
        let p = parent[curr];
        let mut col = Vec::new();
        for k in p..curr {
            col.push(k);
        }
        cols.push(col);
        curr = p;
    }
    cols.reverse();

    // Compute actual total width
    let mut actual_w = 0.0;
    for (idx, col) in cols.iter().enumerate() {
        let num_items = col.len() as f32;
        let gaps = (num_items - 1.0) * spacing;
        let sum_inv_aspect: f32 = col
            .iter()
            .map(|&k| 1.0 / items[k].aspect.max(0.001))
            .sum();
        let col_w = (test_h - gaps) / sum_inv_aspect.max(0.001);
        actual_w += col_w;
        if idx < cols.len() - 1 {
            actual_w += spacing;
        }
    }

    (cols, actual_w, dp[n])
}

// ===========================================================================
// WATERFALL (MASONRY) LAYOUT
// ===========================================================================

/// Masonry / waterfall layout: items flow into the shortest column.
pub fn waterfall_layout(
    items: &[LayoutItem],
    container_w: f32,
    container_h: f32,
    options: SeamlessOptions,
) -> Vec<PlacedRect> {
    if items.is_empty() {
        return vec![];
    }

    let avg_aspect: f32 = items.iter().map(|it| it.aspect).sum::<f32>() / items.len() as f32;
    let total_weight: f32 = items.iter().map(|it| it.weight).sum();
    let ideal_col_w = (container_w * container_h / total_weight).sqrt() * avg_aspect;
    let num_cols = ((container_w / ideal_col_w.max(1.0)).round() as usize).clamp(1, items.len());

    let spacing = options.spacing;
    let total_gaps = (num_cols as f32 - 1.0) * spacing;
    let col_w = (container_w - total_gaps) / num_cols as f32;
    if col_w <= 0.0 {
        return vec![];
    }

    let mut sorted: Vec<&LayoutItem> = items.iter().collect();
    sorted.sort_by(|a, b| {
        b.weight
            .partial_cmp(&a.weight)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut col_heights = vec![0.0_f32; num_cols];
    let mut result = Vec::with_capacity(items.len());

    for item in &sorted {
        let (col_idx, &min_h) = col_heights
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap())
            .unwrap();

        let item_h = col_w / item.aspect.max(0.001);
        let x = col_idx as f32 * (col_w + spacing);
        let y = min_h;

        result.push(PlacedRect {
            id: item.id,
            x,
            y,
            w: col_w,
            h: item_h,
        });

        col_heights[col_idx] = y + item_h + spacing;
    }

    let max_col_h = col_heights.iter().cloned().fold(0.0_f32, f32::max) - spacing;
    if max_col_h > 0.01 && container_h > 0.01 {
        let tol = options.container_tolerance.clamp(0.0, 0.30);
        let max_allowed = container_h * (1.0 + tol);
        if max_col_h > max_allowed {
            let scale = max_allowed / max_col_h;
            for p in &mut result {
                p.y *= scale;
                p.h *= scale;
            }
        }
    }

    result
}

// ===========================================================================
// GRID LAYOUT
// ===========================================================================

/// Uniform grid layout: all items get the same cell size, arranged in rows.
pub fn grid_layout(
    items: &[LayoutItem],
    container_w: f32,
    container_h: f32,
    options: SeamlessOptions,
) -> Vec<PlacedRect> {
    if items.is_empty() {
        return vec![];
    }

    let n = items.len();
    let spacing = options.spacing;

    let avg_aspect: f32 = items.iter().map(|it| it.aspect).sum::<f32>() / n as f32;

    let mut best_cols = 1_usize;
    let mut best_score = f32::MAX;

    for cols in 1..=n {
        let rows = (n + cols - 1) / cols;
        let cell_w = (container_w - (cols as f32 - 1.0) * spacing) / cols as f32;
        let cell_h = (container_h - (rows as f32 - 1.0) * spacing) / rows as f32;
        if cell_w <= 0.0 || cell_h <= 0.0 {
            continue;
        }
        let cell_aspect = cell_w / cell_h;
        let aspect_diff = (cell_aspect / avg_aspect.max(0.001) - 1.0).abs();
        let empty_cells = cols * rows - n;
        let fill_penalty = empty_cells as f32 / (cols * rows) as f32;
        let score = aspect_diff + fill_penalty * 0.5;
        if score < best_score {
            best_score = score;
            best_cols = cols;
        }
    }

    let cols = best_cols;
    let rows = (n + cols - 1) / cols;
    let cell_w = (container_w - (cols as f32 - 1.0) * spacing) / cols as f32;
    let cell_h = (container_h - (rows as f32 - 1.0) * spacing) / rows as f32;

    let mut result = Vec::with_capacity(n);
    for (i, item) in items.iter().enumerate() {
        let col = i % cols;
        let row = i / cols;
        let cx = col as f32 * (cell_w + spacing);
        let cy = row as f32 * (cell_h + spacing);
        let (fw, fh) = fit_aspect(item.aspect, cell_w, cell_h);
        result.push(PlacedRect {
            id: item.id,
            x: cx + (cell_w - fw) * 0.5,
            y: cy + (cell_h - fh) * 0.5,
            w: fw,
            h: fh,
        });
    }

    result
}

// ===========================================================================
// COMPREHENSIVE / UNIFIED LAYOUT ENGINE
// ===========================================================================

/// Unified layout strategy tag for scoring.
#[derive(Debug, Clone, Copy, PartialEq)]
enum LayoutStrategy {
    Treemap,
    DpRow,
    DpColumn,
}

/// Comprehensive layout engine that synthesizes Treemap, Row DP, Column DP,
/// and binary search to produce the best seamless layout.
///
/// The algorithm:
///  1. Runs the Treemap algorithm with container probes (existing `compute_layout_seamless`).
///  2. Runs Row DP with sequence & width probes.
///  3. Runs Column DP with sequence & height probes.
///  4. For each DP result whose container dimension overshoots/undershoots,
///     uses binary search to find the exact container dimension that hits the
///     target, then re-evaluates.
///  5. Scores all candidates on a unified cost function:
///       cost = α × aspect_distortion + β × area_distortion + γ × container_distortion
///     and returns the winner.
///
/// Returns `(placed_rects, actual_container_w, actual_container_h)`.
pub fn comprehensive_layout(
    items: &[LayoutItem],
    container_w: f32,
    container_h: f32,
    options: SeamlessOptions,
) -> (Vec<PlacedRect>, f32, f32) {
    if items.is_empty() || container_w <= 0.0 || container_h <= 0.0 {
        return (Vec::new(), container_w.max(0.0), container_h.max(0.0));
    }

    // Single item: trivial
    if items.len() == 1 {
        let placed = compute_layout(items, container_w, container_h, options.spacing);
        return (placed, container_w, container_h);
    }

    let total_weight: f32 = items.iter().map(|it| it.weight).sum();
    let target_total_area = container_w * container_h;

    // Collect all candidate layouts with (placed, actual_w, actual_h, strategy)
    let mut candidates: Vec<(Vec<PlacedRect>, f32, f32, LayoutStrategy)> = Vec::new();

    // --- Strategy 1: Treemap ---
    {
        let (placed, tw, th) =
            treemap_layout(items, container_w, container_h, options);
        if !placed.is_empty() {
            candidates.push((placed, tw, th, LayoutStrategy::Treemap));
        }
    }

    // --- Strategy 2: DP Row with binary search refinement ---
    {
        let row_candidates =
            dp_row_with_binary_search(items, container_w, container_h, options);
        for (placed, rw, rh) in row_candidates {
            if !placed.is_empty() {
                candidates.push((placed, rw, rh, LayoutStrategy::DpRow));
            }
        }
    }

    // --- Strategy 3: DP Column with binary search refinement ---
    {
        let col_candidates =
            dp_col_with_binary_search(items, container_w, container_h, options);
        for (placed, cw, ch) in col_candidates {
            if !placed.is_empty() {
                candidates.push((placed, cw, ch, LayoutStrategy::DpColumn));
            }
        }
    }

    // --- Score all candidates ---
    let tol = options.container_tolerance.clamp(0.0, 0.30);
    let mut best_idx = 0;
    let mut best_cost = f32::MAX;

    for (ci, (placed, actual_w, actual_h, _strategy)) in candidates.iter().enumerate() {
        let cost = score_layout(
            placed,
            items,
            total_weight,
            target_total_area,
            container_w,
            container_h,
            *actual_w,
            *actual_h,
            tol,
            options.penalty_container_change,
            options.penalty_area_similarity,
            options.penalty_fill_gap,
        );
        if cost < best_cost {
            best_cost = cost;
            best_idx = ci;
        }
    }

    if candidates.is_empty() {
        // Fallback: simple treemap
        let placed = compute_layout(items, container_w, container_h, options.spacing);
        return (placed, container_w, container_h);
    }

    let (placed, aw, ah, _) = candidates.swap_remove(best_idx);
    (placed, aw, ah)
}

/// Unified scoring function for comparing layouts across strategies.
///
/// Components (all lower = better):
///   - `aspect_distortion`: Σ |ln(placed_aspect / native_aspect)| — preserving item shapes
///   - `area_distortion`: Σ |ln(actual_area / ideal_area)| — weight-proportional sizing
///   - `container_distortion`: how much the bounding box deviates from the target container
///   - `fill_ratio_penalty`: how much empty space remains inside the actual container
fn score_layout(
    placed: &[PlacedRect],
    items: &[LayoutItem],
    total_weight: f32,
    target_total_area: f32,
    container_w: f32,
    container_h: f32,
    actual_w: f32,
    actual_h: f32,
    tolerance: f32,
    w_container: f32,
    w_area: f32,
    w_fill: f32,
) -> f32 {
    if placed.is_empty() {
        return f32::MAX;
    }

    let mut aspect_distortion = 0.0_f32;
    let mut area_distortion = 0.0_f32;
    let mut total_placed_area = 0.0_f32;

    for p in placed {
        if let Some(item) = items.iter().find(|it| it.id == p.id) {
            // Aspect distortion
            let placed_aspect = p.w / p.h.max(0.001);
            let ratio = placed_aspect / item.aspect.max(0.001);
            aspect_distortion += (ratio.ln()).abs();

            // Area distortion
            let ideal_area = target_total_area * (item.weight / total_weight.max(0.001));
            let actual_area = p.w * p.h;
            total_placed_area += actual_area;
            let area_ratio = actual_area / ideal_area.max(0.001);
            area_distortion += (area_ratio.ln()).abs();
        }
    }

    // Container distortion: how much the actual container differs from target
    let w_ratio = actual_w / container_w.max(0.001);
    let h_ratio = actual_h / container_h.max(0.001);
    let container_distortion = (w_ratio.ln()).abs() + (h_ratio.ln()).abs();

    // Exceeding tolerance is heavily penalized
    let w_exceed = ((1.0 - w_ratio).abs() - tolerance).max(0.0);
    let h_exceed = ((1.0 - h_ratio).abs() - tolerance).max(0.0);
    let tolerance_penalty = (w_exceed + h_exceed) * 50.0;

    // Fill ratio: fraction of actual container covered by placed items
    let actual_container_area = actual_w * actual_h;
    let fill_ratio = total_placed_area / actual_container_area.max(0.001);
    let fill_penalty = (1.0 - fill_ratio).max(0.0) * 5.0;

    // Weighted combination
    // Aspect preservation is most important, then area proportion, then container shape
    let cost = aspect_distortion * 10.0
        + area_distortion * w_area
        + container_distortion * w_container
        + tolerance_penalty
        + fill_penalty * w_fill / 5.0;

    cost
}

/// Run Row DP with multiple orderings and use binary search to find the
/// optimal container width that makes the resulting height match container_h.
/// Returns a small set of good candidates.
fn dp_row_with_binary_search(
    items: &[LayoutItem],
    container_w: f32,
    container_h: f32,
    options: SeamlessOptions,
) -> Vec<(Vec<PlacedRect>, f32, f32)> {
    let total_weight: f32 = items.iter().map(|it| it.weight).sum();
    let target_total_area = container_w * container_h;

    // Build ordering sequences
    let sequences = build_sequences(items, options.weight_iters);
    let mut results: Vec<(Vec<PlacedRect>, f32, f32)> = Vec::new();

    let tol = options.container_tolerance.clamp(0.0, 0.30);

    for seq in &sequences {
        let target_areas: Vec<f32> = seq
            .iter()
            .map(|item| target_total_area * (item.weight / total_weight))
            .collect();

        // Binary search: find the width W such that dp_row(W) produces height ≈ container_h
        let w_lo = container_w * (1.0 - tol);
        let w_hi = container_w * (1.0 + tol);

        // Evaluate endpoints
        let (_, h_lo, _) = solve_dp_rows(seq, w_lo, options.spacing, &target_areas);
        let (_, h_hi, _) = solve_dp_rows(seq, w_hi, options.spacing, &target_areas);

        // Binary search only if height is monotonically related to width
        // (wider container → shorter layout, generally true for row layout)
        if (h_lo - container_h) * (h_hi - container_h) < 0.0 {
            // Heights bracket the target; binary search
            let mut lo = w_lo;
            let mut hi = w_hi;
            let mut best_w = container_w;
            let mut best_h_diff = f32::MAX;

            for _ in 0..20 {
                let mid = (lo + hi) * 0.5;
                let (_, h_mid, _) = solve_dp_rows(seq, mid, options.spacing, &target_areas);
                let diff = h_mid - container_h;

                if diff.abs() < best_h_diff {
                    best_h_diff = diff.abs();
                    best_w = mid;
                }

                if diff.abs() < 0.5 {
                    break; // Close enough
                }

                // If wider → shorter (common), and we're too tall, go wider
                if h_lo > h_hi {
                    // Monotonically decreasing: wider = shorter
                    if diff > 0.0 {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                } else {
                    // Monotonically increasing (unusual)
                    if diff > 0.0 {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
            }

            // Emit the binary-search-refined result
            let placed = emit_row_layout(seq, best_w, options.spacing, &target_areas);
            let actual_h = measure_row_height(seq, best_w, options.spacing, &target_areas);
            results.push((placed, best_w, actual_h));
        }

        // Also emit a few direct probes
        let probes = (options.aspect_probes / 2).max(1);
        for i in 0..probes {
            let t = if probes == 1 {
                0.5
            } else {
                i as f32 / (probes - 1) as f32
            };
            let test_w = w_lo + (w_hi - w_lo) * t;
            let placed = emit_row_layout(seq, test_w, options.spacing, &target_areas);
            let actual_h = measure_row_height(seq, test_w, options.spacing, &target_areas);
            results.push((placed, test_w, actual_h));
        }
    }

    results
}

/// Run Column DP with multiple orderings and binary search for optimal height.
fn dp_col_with_binary_search(
    items: &[LayoutItem],
    container_w: f32,
    container_h: f32,
    options: SeamlessOptions,
) -> Vec<(Vec<PlacedRect>, f32, f32)> {
    let total_weight: f32 = items.iter().map(|it| it.weight).sum();
    let target_total_area = container_w * container_h;

    let sequences = build_sequences(items, options.weight_iters);
    let mut results: Vec<(Vec<PlacedRect>, f32, f32)> = Vec::new();

    let tol = options.container_tolerance.clamp(0.0, 0.30);

    for seq in &sequences {
        let target_areas: Vec<f32> = seq
            .iter()
            .map(|item| target_total_area * (item.weight / total_weight))
            .collect();

        let h_lo = container_h * (1.0 - tol);
        let h_hi = container_h * (1.0 + tol);

        let (_, w_lo_val, _) = solve_dp_cols(seq, h_lo, options.spacing, &target_areas);
        let (_, w_hi_val, _) = solve_dp_cols(seq, h_hi, options.spacing, &target_areas);

        // Binary search for height that produces width ≈ container_w
        if (w_lo_val - container_w) * (w_hi_val - container_w) < 0.0 {
            let mut lo = h_lo;
            let mut hi = h_hi;
            let mut best_h = container_h;
            let mut best_w_diff = f32::MAX;

            for _ in 0..20 {
                let mid = (lo + hi) * 0.5;
                let (_, w_mid, _) = solve_dp_cols(seq, mid, options.spacing, &target_areas);
                let diff = w_mid - container_w;

                if diff.abs() < best_w_diff {
                    best_w_diff = diff.abs();
                    best_h = mid;
                }

                if diff.abs() < 0.5 {
                    break;
                }

                // Taller container → narrower columns (generally)
                if w_lo_val > w_hi_val {
                    if diff > 0.0 {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                } else {
                    if diff > 0.0 {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
            }

            let placed = emit_col_layout(seq, best_h, options.spacing, &target_areas);
            let actual_w = measure_col_width(seq, best_h, options.spacing, &target_areas);
            results.push((placed, actual_w, best_h));
        }

        let probes = (options.aspect_probes / 2).max(1);
        for i in 0..probes {
            let t = if probes == 1 {
                0.5
            } else {
                i as f32 / (probes - 1) as f32
            };
            let test_h = h_lo + (h_hi - h_lo) * t;
            let placed = emit_col_layout(seq, test_h, options.spacing, &target_areas);
            let actual_w = measure_col_width(seq, test_h, options.spacing, &target_areas);
            results.push((placed, actual_w, test_h));
        }
    }

    results
}

/// Build diverse ordering sequences for heuristic search.
fn build_sequences<'a>(items: &'a [LayoutItem], extra_iters: usize) -> Vec<Vec<&'a LayoutItem>> {
    let mut sequences: Vec<Vec<&LayoutItem>> = Vec::new();
    let base_seq: Vec<&LayoutItem> = items.iter().collect();

    // Original order
    sequences.push(base_seq.clone());

    // Weight descending
    let mut seq_weight = base_seq.clone();
    seq_weight.sort_by(|a, b| b.weight.partial_cmp(&a.weight).unwrap());
    sequences.push(seq_weight);

    // Aspect descending (wide first)
    let mut seq_wide = base_seq.clone();
    seq_wide.sort_by(|a, b| b.aspect.partial_cmp(&a.aspect).unwrap());
    sequences.push(seq_wide);

    // Aspect ascending (tall first)
    let mut seq_tall = base_seq.clone();
    seq_tall.sort_by(|a, b| a.aspect.partial_cmp(&b.aspect).unwrap());
    sequences.push(seq_tall);

    // Ideal height descending (good for row DP)
    let mut seq_ideal_h = base_seq.clone();
    seq_ideal_h.sort_by(|a, b| {
        let h_a = (a.weight / a.aspect).sqrt();
        let h_b = (b.weight / b.aspect).sqrt();
        h_b.partial_cmp(&h_a).unwrap()
    });
    sequences.push(seq_ideal_h);

    // Ideal width descending (good for column DP)
    let mut seq_ideal_w = base_seq.clone();
    seq_ideal_w.sort_by(|a, b| {
        let w_a = (a.weight * a.aspect).sqrt();
        let w_b = (b.weight * b.aspect).sqrt();
        w_b.partial_cmp(&w_a).unwrap()
    });
    sequences.push(seq_ideal_w);

    // Pseudo-random deterministic sequences
    for i in 0..extra_iters.saturating_sub(6) {
        let mut seq_rand = base_seq.clone();
        seq_rand.sort_by_cached_key(|item| {
            let mut hash = item.id.wrapping_mul(0x517cc1b727220a95);
            hash ^= hash >> 32;
            hash.wrapping_add(i as u64 * 0x71b1858986640f33)
        });
        sequences.push(seq_rand);
    }

    sequences
}

/// Emit a row-based layout for the given sequence and width.
fn emit_row_layout(
    seq: &[&LayoutItem],
    test_w: f32,
    spacing: f32,
    target_areas: &[f32],
) -> Vec<PlacedRect> {
    let (rows, _, _) = solve_dp_rows(seq, test_w, spacing, target_areas);
    let mut result = Vec::with_capacity(seq.len());
    let mut current_y = 0.0;

    for row_indices in rows {
        let num_items = row_indices.len() as f32;
        let gaps = (num_items - 1.0) * spacing;
        let sum_aspect: f32 = row_indices.iter().map(|&idx| seq[idx].aspect).sum();
        let row_h = (test_w - gaps) / sum_aspect.max(0.001);

        let mut current_x = 0.0;
        for &idx in &row_indices {
            let item = seq[idx];
            let w = row_h * item.aspect;
            result.push(PlacedRect {
                id: item.id,
                x: current_x,
                y: current_y,
                w,
                h: row_h,
            });
            current_x += w + spacing;
        }
        current_y += row_h + spacing;
    }

    result
}

/// Measure the total height of a row-based layout.
fn measure_row_height(
    seq: &[&LayoutItem],
    test_w: f32,
    spacing: f32,
    target_areas: &[f32],
) -> f32 {
    let (rows, actual_h, _) = solve_dp_rows(seq, test_w, spacing, target_areas);
    let _ = rows;
    actual_h
}

/// Emit a column-based layout for the given sequence and height.
fn emit_col_layout(
    seq: &[&LayoutItem],
    test_h: f32,
    spacing: f32,
    target_areas: &[f32],
) -> Vec<PlacedRect> {
    let (cols, _, _) = solve_dp_cols(seq, test_h, spacing, target_areas);
    let mut result = Vec::with_capacity(seq.len());
    let mut current_x = 0.0;

    for col_indices in cols {
        let num_items = col_indices.len() as f32;
        let gaps = (num_items - 1.0) * spacing;
        let sum_inv_aspect: f32 = col_indices
            .iter()
            .map(|&idx| 1.0 / seq[idx].aspect.max(0.001))
            .sum();
        let col_w = (test_h - gaps) / sum_inv_aspect.max(0.001);

        let mut current_y = 0.0;
        for &idx in &col_indices {
            let item = seq[idx];
            let h = col_w / item.aspect.max(0.001);
            result.push(PlacedRect {
                id: item.id,
                x: current_x,
                y: current_y,
                w: col_w,
                h,
            });
            current_y += h + spacing;
        }
        current_x += col_w + spacing;
    }

    result
}

/// Measure the total width of a column-based layout.
fn measure_col_width(
    seq: &[&LayoutItem],
    test_h: f32,
    spacing: f32,
    target_areas: &[f32],
) -> f32 {
    let (_, actual_w, _) = solve_dp_cols(seq, test_h, spacing, target_areas);
    actual_w
}

