use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

pub const NO_NODE: u32 = u32::MAX;

pub const FLAG_IS_DIR: u16 = 1 << 0;
pub const FLAG_IS_HIDDEN: u16 = 1 << 1;
pub const FLAG_IS_SYSTEM: u16 = 1 << 2;
pub const FLAG_IS_REPARSE: u16 = 1 << 3;
pub const FLAG_IS_CLOUD: u16 = 1 << 4;
pub const FLAG_IS_HARDLINK_DUP: u16 = 1 << 5;
pub const FLAG_HAS_ADS: u16 = 1 << 6;
pub const FLAG_DELETED: u16 = 1 << 7;

#[derive(Debug, Clone)]
pub struct ArenaNode {
    pub parent: u32,
    pub first_child: u32,
    pub next_sibling: u32,
    pub name: Box<str>,
    pub logical_size: u64,
    pub allocated_size: u64,
    pub ads_bytes: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub last_write_unix: i64,
    pub flags: u16,
}

impl ArenaNode {
    #[inline]
    pub fn is_dir(&self) -> bool {
        (self.flags & FLAG_IS_DIR) != 0
    }
    #[inline]
    pub fn is_hidden(&self) -> bool {
        (self.flags & FLAG_IS_HIDDEN) != 0
    }
    #[inline]
    pub fn is_system(&self) -> bool {
        (self.flags & FLAG_IS_SYSTEM) != 0
    }
    #[inline]
    pub fn is_reparse(&self) -> bool {
        (self.flags & FLAG_IS_REPARSE) != 0
    }
    #[inline]
    pub fn is_cloud(&self) -> bool {
        (self.flags & FLAG_IS_CLOUD) != 0
    }
    #[inline]
    pub fn is_hardlink_dup(&self) -> bool {
        (self.flags & FLAG_IS_HARDLINK_DUP) != 0
    }
    #[inline]
    pub fn has_ads(&self) -> bool {
        (self.flags & FLAG_HAS_ADS) != 0
    }
    #[inline]
    pub fn is_deleted(&self) -> bool {
        (self.flags & FLAG_DELETED) != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SortField {
    Allocated,
    Logical,
    Files,
    Name,
    Modified,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ViewFilter {
    pub show_hidden: bool,
    pub show_files: bool,
    pub min_size_bytes: u64,
    pub search_query: String,
    pub sort_by: SortField,
    pub sort_desc: bool,
}

impl Default for ViewFilter {
    fn default() -> Self {
        Self {
            show_hidden: true,
            show_files: true,
            min_size_bytes: 0,
            search_query: String::new(),
            sort_by: SortField::Allocated,
            sort_desc: true,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TreeRowDto {
    pub id: u32,
    pub parent_id: Option<u32>,
    pub depth: u16,
    pub name: String,
    pub full_path: String,
    pub is_dir: bool,
    pub is_expanded: bool,
    pub has_children: bool,
    pub is_hidden: bool,
    pub is_system: bool,
    pub is_reparse: bool,
    pub is_cloud: bool,
    pub is_hardlink_dup: bool,
    pub has_ads: bool,
    pub allocated_size: u64,
    pub logical_size: u64,
    pub ads_bytes: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub percent_of_parent: f32,
    pub percent_of_root: f32,
    pub last_write_unix: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ViewportResponse {
    pub total_rows: usize,
    pub root_allocated: u64,
    pub root_logical: u64,
    pub root_files: u64,
    pub root_dirs: u64,
    pub scan_engine: String,
    pub scan_duration_ms: u64,
    pub root_path: String,
    pub rows: Vec<TreeRowDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TreemapNodeDto {
    pub id: u32,
    pub name: String,
    pub is_dir: bool,
    pub is_hidden: bool,
    pub is_reparse: bool,
    pub allocated_size: u64,
    pub logical_size: u64,
    pub file_count: u64,
    pub ext: String,
    pub children: Vec<TreemapNodeDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BreadcrumbDto {
    pub id: u32,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TreemapResponse {
    pub zoom_root_id: u32,
    pub zoom_root_path: String,
    pub zoom_allocated: u64,
    pub breadcrumbs: Vec<BreadcrumbDto>,
    pub children: Vec<TreemapNodeDto>,
}

#[derive(Debug, Clone)]
pub struct DiskArena {
    pub root_path: PathBuf,
    pub scan_engine: String,
    pub scan_duration_ms: u64,
    pub scanned_at_unix: i64,
    pub nodes: Vec<ArenaNode>,
}

impl DiskArena {
    pub fn with_root(root_path: PathBuf, capacity: usize, scan_engine: &str) -> Self {
        let root_name = root_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| root_path.to_string_lossy().into_owned());

        let mut nodes = Vec::with_capacity(capacity.max(64));
        nodes.push(ArenaNode {
            parent: NO_NODE,
            first_child: NO_NODE,
            next_sibling: NO_NODE,
            name: root_name.into_boxed_str(),
            logical_size: 0,
            allocated_size: 0,
            ads_bytes: 0,
            file_count: 0,
            dir_count: 0,
            last_write_unix: 0,
            flags: FLAG_IS_DIR,
        });

        let scanned_at_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        Self {
            root_path,
            scan_engine: scan_engine.to_string(),
            scan_duration_ms: 0,
            scanned_at_unix,
            nodes,
        }
    }

    #[inline]
    pub fn add_child(&mut self, parent_id: u32, mut node: ArenaNode) -> u32 {
        let new_id = self.nodes.len() as u32;
        node.parent = parent_id;
        node.next_sibling = self.nodes[parent_id as usize].first_child;
        self.nodes[parent_id as usize].first_child = new_id;
        self.nodes.push(node);
        new_id
    }

    /// Iterative bottom-up size & count aggregation + sibling sorting by allocated size descending.
    /// Safe against deep recursion (>1000 levels of nested folders).
    pub fn finalize_tree(&mut self) {
        if self.nodes.is_empty() {
            return;
        }
        // Build BFS/topological order from root 0, then iterate in reverse (post-order)
        let mut order = Vec::with_capacity(self.nodes.len());
        order.push(0u32);
        let mut head = 0usize;
        while head < order.len() {
            let cur = order[head] as usize;
            head += 1;
            let mut child = self.nodes[cur].first_child;
            while child != NO_NODE {
                order.push(child);
                child = self.nodes[child as usize].next_sibling;
            }
        }

        // Bottom-up accumulation
        for &id in order.iter().rev() {
            let idx = id as usize;
            if !self.nodes[idx].is_dir() {
                // Include ADS allocated bytes in total allocated footprint
                self.nodes[idx].allocated_size = self.nodes[idx]
                    .allocated_size
                    .saturating_add(self.nodes[idx].ads_bytes);
                continue;
            }

            let mut sum_alloc = self.nodes[idx].ads_bytes;
            let mut sum_logic = 0u64;
            let mut sum_files = 0u64;
            let mut sum_dirs = 0u64;
            let mut max_mtime = self.nodes[idx].last_write_unix;

            let mut children = Vec::new();
            let mut child = self.nodes[idx].first_child;
            while child != NO_NODE {
                let cnode = &self.nodes[child as usize];
                if !cnode.is_deleted() {
                    if !cnode.is_hardlink_dup() {
                        sum_alloc = sum_alloc.saturating_add(cnode.allocated_size);
                    }
                    sum_logic = sum_logic.saturating_add(cnode.logical_size);
                    if cnode.is_dir() {
                        sum_dirs = sum_dirs.saturating_add(1).saturating_add(cnode.dir_count);
                        sum_files = sum_files.saturating_add(cnode.file_count);
                    } else {
                        sum_files = sum_files.saturating_add(1);
                    }
                    if cnode.last_write_unix > max_mtime {
                        max_mtime = cnode.last_write_unix;
                    }
                }
                children.push(child);
                child = cnode.next_sibling;
            }

            // Pre-sort children by allocated_size DESC, logical_size DESC, name ASC
            children.sort_unstable_by(|&a, &b| {
                let na = &self.nodes[a as usize];
                let nb = &self.nodes[b as usize];
                nb.allocated_size
                    .cmp(&na.allocated_size)
                    .then_with(|| nb.logical_size.cmp(&na.logical_size))
                    .then_with(|| na.name.cmp(&nb.name))
            });

            // Relink sorted children
            let mut first = NO_NODE;
            for &cid in children.iter().rev() {
                self.nodes[cid as usize].next_sibling = first;
                first = cid;
            }
            self.nodes[idx].first_child = first;
            self.nodes[idx].allocated_size = sum_alloc;
            self.nodes[idx].logical_size = sum_logic;
            self.nodes[idx].file_count = sum_files;
            self.nodes[idx].dir_count = sum_dirs;
            self.nodes[idx].last_write_unix = max_mtime;
        }
    }

    /// Reconstructs full Windows path for any node in `O(depth)` without storing redundant path strings.
    pub fn full_path(&self, node_id: u32) -> PathBuf {
        if node_id == 0 || (node_id as usize) >= self.nodes.len() {
            return self.root_path.clone();
        }
        let mut parts: Vec<&str> = Vec::with_capacity(16);
        let mut cur = node_id;
        while cur != 0 && cur != NO_NODE {
            let n = &self.nodes[cur as usize];
            parts.push(&n.name);
            cur = n.parent;
        }
        let mut out = self.root_path.clone();
        for part in parts.into_iter().rev() {
            out.push(part);
        }
        out
    }

    pub fn find_by_path(&self, target: &Path) -> Option<u32> {
        let rel = target.strip_prefix(&self.root_path).ok()?;
        let mut cur = 0u32;
        for comp in rel.components() {
            let needle = comp.as_os_str().to_string_lossy();
            let mut found = NO_NODE;
            let mut child = self.nodes[cur as usize].first_child;
            while child != NO_NODE {
                let cnode = &self.nodes[child as usize];
                if !cnode.is_deleted() && cnode.name.eq_ignore_ascii_case(&needle) {
                    // For non-ASCII (e.g. Persian), also check exact or lowercase match
                    if cnode.name.as_ref() == needle.as_ref()
                        || cnode.name.to_lowercase() == needle.to_lowercase()
                    {
                        found = child;
                        break;
                    }
                } else if !cnode.is_deleted()
                    && (cnode.name.as_ref() == needle.as_ref()
                        || cnode.name.to_lowercase() == needle.to_lowercase())
                {
                    found = child;
                    break;
                }
                child = cnode.next_sibling;
            }
            if found == NO_NODE {
                return None;
            }
            cur = found;
        }
        Some(cur)
    }

    /// Tombstones a deleted/moved node in-place and propagates size & count deltas up to root in `O(depth)`.
    pub fn mark_deleted(&mut self, node_id: u32) {
        if node_id == 0 || (node_id as usize) >= self.nodes.len() {
            return;
        }
        // Check if node or any ancestor is already deleted
        let mut check = node_id;
        while check != NO_NODE {
            if self.nodes[check as usize].is_deleted() {
                return;
            }
            check = self.nodes[check as usize].parent;
        }

        let n = &self.nodes[node_id as usize];
        let delta_alloc = if n.is_hardlink_dup() {
            0
        } else {
            n.allocated_size
        };
        let delta_logic = n.logical_size;
        let delta_files = if n.is_dir() { n.file_count } else { 1 };
        let delta_dirs = if n.is_dir() { 1 + n.dir_count } else { 0 };

        self.nodes[node_id as usize].flags |= FLAG_DELETED;

        let mut anc = self.nodes[node_id as usize].parent;
        while anc != NO_NODE {
            let anode = &mut self.nodes[anc as usize];
            anode.allocated_size = anode.allocated_size.saturating_sub(delta_alloc);
            anode.logical_size = anode.logical_size.saturating_sub(delta_logic);
            anode.file_count = anode.file_count.saturating_sub(delta_files);
            anode.dir_count = anode.dir_count.saturating_sub(delta_dirs);
            anc = anode.parent;
        }
    }

    /// Converts an offloaded directory into a 0-byte NTFS Directory Junction in-place (`Move & Link`).
    pub fn mark_converted_to_junction(&mut self, node_id: u32) {
        if node_id == 0 || (node_id as usize) >= self.nodes.len() {
            return;
        }
        let n = &self.nodes[node_id as usize];
        if n.is_deleted() || !n.is_dir() {
            return;
        }
        let delta_alloc = n.allocated_size;
        let delta_logic = n.logical_size;
        let delta_files = n.file_count;
        let delta_dirs = n.dir_count;

        // Tombstone children
        let mut child = self.nodes[node_id as usize].first_child;
        while child != NO_NODE {
            self.nodes[child as usize].flags |= FLAG_DELETED;
            child = self.nodes[child as usize].next_sibling;
        }
        let target = &mut self.nodes[node_id as usize];
        target.first_child = NO_NODE;
        target.flags |= FLAG_IS_REPARSE;
        target.allocated_size = 0;
        target.logical_size = 0;
        target.file_count = 0;
        target.dir_count = 0;

        let mut anc = target.parent;
        while anc != NO_NODE {
            let anode = &mut self.nodes[anc as usize];
            anode.allocated_size = anode.allocated_size.saturating_sub(delta_alloc);
            anode.logical_size = anode.logical_size.saturating_sub(delta_logic);
            anode.file_count = anode.file_count.saturating_sub(delta_files);
            anode.dir_count = anode.dir_count.saturating_sub(delta_dirs);
            anc = anode.parent;
        }
    }

    pub fn rename_node(&mut self, node_id: u32, new_name: &str) {
        if (node_id as usize) < self.nodes.len() {
            self.nodes[node_id as usize].name = new_name.to_string().into_boxed_str();
        }
    }

    /// Live watcher hook: updates or inserts a single file's size delta in `O(depth)`.
    pub fn upsert_live_file(
        &mut self,
        rel_path: &Path,
        logical_size: u64,
        allocated_size: u64,
        is_dir: bool,
        is_hidden: bool,
        mtime_unix: i64,
    ) {
        let comps: Vec<String> = rel_path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if comps.is_empty() {
            return;
        }

        let mut cur = 0u32;
        for (i, part) in comps.iter().enumerate() {
            let is_last = i + 1 == comps.len();
            let mut found = NO_NODE;
            let mut child = self.nodes[cur as usize].first_child;
            while child != NO_NODE {
                let cnode = &self.nodes[child as usize];
                if !cnode.is_deleted() && cnode.name.eq_ignore_ascii_case(part) {
                    found = child;
                    break;
                } else if !cnode.is_deleted() && cnode.name.as_ref() == part.as_str() {
                    found = child;
                    break;
                }
                child = cnode.next_sibling;
            }

            if found != NO_NODE {
                if is_last && !self.nodes[found as usize].is_dir() {
                    let old_alloc = self.nodes[found as usize].allocated_size;
                    let old_logic = self.nodes[found as usize].logical_size;
                    self.nodes[found as usize].allocated_size = allocated_size;
                    self.nodes[found as usize].logical_size = logical_size;
                    self.nodes[found as usize].last_write_unix = mtime_unix;

                    let mut anc = cur;
                    while anc != NO_NODE {
                        let a = &mut self.nodes[anc as usize];
                        if allocated_size >= old_alloc {
                            a.allocated_size =
                                a.allocated_size.saturating_add(allocated_size - old_alloc);
                        } else {
                            a.allocated_size =
                                a.allocated_size.saturating_sub(old_alloc - allocated_size);
                        }
                        if logical_size >= old_logic {
                            a.logical_size =
                                a.logical_size.saturating_add(logical_size - old_logic);
                        } else {
                            a.logical_size =
                                a.logical_size.saturating_sub(old_logic - logical_size);
                        }
                        anc = a.parent;
                    }
                }
                cur = found;
            } else {
                let node_is_dir = if is_last { is_dir } else { true };
                let mut flags = if node_is_dir { FLAG_IS_DIR } else { 0 };
                if is_last && is_hidden {
                    flags |= FLAG_IS_HIDDEN;
                }
                let new_alloc = if node_is_dir { 0 } else { allocated_size };
                let new_logic = if node_is_dir { 0 } else { logical_size };
                let new_id = self.add_child(
                    cur,
                    ArenaNode {
                        parent: cur,
                        first_child: NO_NODE,
                        next_sibling: NO_NODE,
                        name: part.clone().into_boxed_str(),
                        logical_size: new_logic,
                        allocated_size: new_alloc,
                        ads_bytes: 0,
                        file_count: 0,
                        dir_count: 0,
                        last_write_unix: mtime_unix,
                        flags,
                    },
                );
                let mut anc = cur;
                while anc != NO_NODE {
                    let a = &mut self.nodes[anc as usize];
                    a.allocated_size = a.allocated_size.saturating_add(new_alloc);
                    a.logical_size = a.logical_size.saturating_add(new_logic);
                    if node_is_dir {
                        a.dir_count = a.dir_count.saturating_add(1);
                    } else {
                        a.file_count = a.file_count.saturating_add(1);
                    }
                    anc = a.parent;
                }
                cur = new_id;
            }
        }
    }

    /// Generates the virtualized window (`offset..offset+limit`) of visible tree rows or search matches.
    pub fn query_viewport(
        &self,
        expanded: &FxHashSet<u32>,
        filter: &ViewFilter,
        offset: usize,
        limit: usize,
    ) -> ViewportResponse {
        if self.nodes.is_empty() {
            return ViewportResponse {
                total_rows: 0,
                root_allocated: 0,
                root_logical: 0,
                root_files: 0,
                root_dirs: 0,
                scan_engine: self.scan_engine.clone(),
                scan_duration_ms: self.scan_duration_ms,
                root_path: self.root_path.to_string_lossy().into_owned(),
                rows: Vec::new(),
            };
        }

        let root = &self.nodes[0];
        let root_alloc = root.allocated_size;
        let query_trimmed = filter.search_query.trim().to_lowercase();

        // Fast path 1: Global search query across entire 1M+ node arena (supports Persian & English substrings!)
        let flat_entries: Vec<(u32, u16)> = if !query_trimmed.is_empty() {
            let mut matched: Vec<u32> = self
                .nodes
                .iter()
                .enumerate()
                .skip(1)
                .filter_map(|(idx, n)| {
                    if n.is_deleted() {
                        return None;
                    }
                    if !filter.show_hidden && (n.is_hidden() || n.is_system()) {
                        return None;
                    }
                    if !filter.show_files && !n.is_dir() {
                        return None;
                    }
                    if n.allocated_size < filter.min_size_bytes
                        && n.logical_size < filter.min_size_bytes
                    {
                        return None;
                    }
                    if n.name.to_lowercase().contains(&query_trimmed) {
                        Some(idx as u32)
                    } else {
                        None
                    }
                })
                .collect();
            self.sort_id_slice(&mut matched, filter.sort_by, filter.sort_desc);
            matched.truncate(50_000);
            matched.into_iter().map(|id| (id, 0u16)).collect()
        } else {
            // Fast path 2: Hierarchical expanded tree traversal
            let mut list = Vec::with_capacity(1024);
            let mut stack: Vec<(u32, u16)> = vec![(0, 0)];
            let need_custom_sort = filter.sort_by != SortField::Allocated || !filter.sort_desc;

            while let Some((id, depth)) = stack.pop() {
                let n = &self.nodes[id as usize];
                if n.is_deleted() {
                    continue;
                }
                if id != 0 {
                    if !filter.show_hidden && (n.is_hidden() || n.is_system()) {
                        continue;
                    }
                    if !filter.show_files && !n.is_dir() {
                        continue;
                    }
                    if n.allocated_size < filter.min_size_bytes
                        && n.logical_size < filter.min_size_bytes
                    {
                        continue;
                    }
                }
                list.push((id, depth));

                if n.is_dir() && expanded.contains(&id) {
                    let mut children = Vec::new();
                    let mut c = n.first_child;
                    while c != NO_NODE {
                        if !self.nodes[c as usize].is_deleted() {
                            children.push(c);
                        }
                        c = self.nodes[c as usize].next_sibling;
                    }
                    if need_custom_sort {
                        self.sort_id_slice(&mut children, filter.sort_by, filter.sort_desc);
                    }
                    // Push in reverse so first sorted child pops first
                    for &cid in children.iter().rev() {
                        stack.push((cid, depth.saturating_add(1)));
                    }
                }
            }
            list
        };

        let total_rows = flat_entries.len();
        let end = offset.saturating_add(limit).min(total_rows);
        let mut rows = Vec::with_capacity(end.saturating_sub(offset));

        if offset < end {
            for &(id, depth) in &flat_entries[offset..end] {
                let n = &self.nodes[id as usize];
                let parent_id = if n.parent == NO_NODE {
                    None
                } else {
                    Some(n.parent)
                };
                let parent_alloc = parent_id
                    .map(|pid| self.nodes[pid as usize].allocated_size)
                    .unwrap_or(root_alloc);
                let pct_parent = if id == 0 {
                    100.0
                } else if parent_alloc > 0 {
                    ((n.allocated_size as f64 / parent_alloc as f64) * 100.0) as f32
                } else {
                    0.0
                };
                let pct_root = if root_alloc > 0 {
                    ((n.allocated_size as f64 / root_alloc as f64) * 100.0) as f32
                } else {
                    0.0
                };

                let mut has_children = false;
                if n.is_dir() {
                    let mut c = n.first_child;
                    while c != NO_NODE {
                        let cn = &self.nodes[c as usize];
                        if !cn.is_deleted()
                            && (filter.show_hidden || (!cn.is_hidden() && !cn.is_system()))
                            && (filter.show_files || cn.is_dir())
                        {
                            has_children = true;
                            break;
                        }
                        c = cn.next_sibling;
                    }
                }

                rows.push(TreeRowDto {
                    id,
                    parent_id,
                    depth,
                    name: n.name.to_string(),
                    full_path: self.full_path(id).to_string_lossy().into_owned(),
                    is_dir: n.is_dir(),
                    is_expanded: expanded.contains(&id),
                    has_children,
                    is_hidden: n.is_hidden(),
                    is_system: n.is_system(),
                    is_reparse: n.is_reparse(),
                    is_cloud: n.is_cloud(),
                    is_hardlink_dup: n.is_hardlink_dup(),
                    has_ads: n.has_ads(),
                    allocated_size: n.allocated_size,
                    logical_size: n.logical_size,
                    ads_bytes: n.ads_bytes,
                    file_count: n.file_count,
                    dir_count: n.dir_count,
                    percent_of_parent: pct_parent.clamp(0.0, 100.0),
                    percent_of_root: pct_root.clamp(0.0, 100.0),
                    last_write_unix: n.last_write_unix,
                });
            }
        }

        ViewportResponse {
            total_rows,
            root_allocated: root.allocated_size,
            root_logical: root.logical_size,
            root_files: root.file_count,
            root_dirs: root.dir_count,
            scan_engine: self.scan_engine.clone(),
            scan_duration_ms: self.scan_duration_ms,
            root_path: self.root_path.to_string_lossy().into_owned(),
            rows,
        }
    }

    fn sort_id_slice(&self, ids: &mut [u32], sort_by: SortField, desc: bool) {
        ids.sort_unstable_by(|&a, &b| {
            let na = &self.nodes[a as usize];
            let nb = &self.nodes[b as usize];
            let ord = match sort_by {
                SortField::Allocated => na
                    .allocated_size
                    .cmp(&nb.allocated_size)
                    .then_with(|| na.logical_size.cmp(&nb.logical_size)),
                SortField::Logical => na.logical_size.cmp(&nb.logical_size),
                SortField::Files => na.file_count.cmp(&nb.file_count),
                SortField::Modified => na.last_write_unix.cmp(&nb.last_write_unix),
                SortField::Name => nb.name.to_lowercase().cmp(&na.name.to_lowercase()),
            };
            if desc {
                ord.reverse()
            } else {
                ord
            }
            .then_with(|| match na.name.cmp(&nb.name) {
                Ordering::Equal => a.cmp(&b),
                other => other,
            })
        });
    }

    /// Builds a 2-level hierarchical Cushion Treemap dataset for `zoom_root_id`.
    pub fn build_treemap(&self, zoom_root_id: u32, show_hidden: bool) -> TreemapResponse {
        let valid_id = if (zoom_root_id as usize) < self.nodes.len()
            && !self.nodes[zoom_root_id as usize].is_deleted()
        {
            zoom_root_id
        } else {
            0
        };
        let zroot = &self.nodes[valid_id as usize];

        let mut breadcrumbs = Vec::new();
        let mut cur = valid_id;
        while cur != NO_NODE {
            breadcrumbs.push(BreadcrumbDto {
                id: cur,
                name: self.nodes[cur as usize].name.to_string(),
            });
            cur = self.nodes[cur as usize].parent;
        }
        breadcrumbs.reverse();

        let children = self.collect_treemap_children(valid_id, show_hidden, 0, 2, 48);

        TreemapResponse {
            zoom_root_id: valid_id,
            zoom_root_path: self.full_path(valid_id).to_string_lossy().into_owned(),
            zoom_allocated: zroot.allocated_size,
            breadcrumbs,
            children,
        }
    }

    fn collect_treemap_children(
        &self,
        parent_id: u32,
        show_hidden: bool,
        depth: usize,
        max_depth: usize,
        max_items: usize,
    ) -> Vec<TreemapNodeDto> {
        let parent = &self.nodes[parent_id as usize];
        if !parent.is_dir() || parent.allocated_size == 0 {
            return Vec::new();
        }
        let min_threshold = parent.allocated_size / 800; // <0.125% grouped into "Smaller items"
        let mut out = Vec::new();
        let mut other_alloc = 0u64;
        let mut other_logic = 0u64;
        let mut other_count = 0u64;

        let mut child = parent.first_child;
        while child != NO_NODE {
            let c_id = child;
            let cn = &self.nodes[c_id as usize];
            child = cn.next_sibling;
            if cn.is_deleted() || cn.is_hardlink_dup() || cn.allocated_size == 0 {
                continue;
            }
            if !show_hidden && (cn.is_hidden() || cn.is_system()) {
                continue;
            }

            if out.len() < max_items && cn.allocated_size >= min_threshold {
                let sub = if cn.is_dir() && depth + 1 < max_depth {
                    self.collect_treemap_children(c_id, show_hidden, depth + 1, max_depth, 22)
                } else {
                    Vec::new()
                };
                out.push(TreemapNodeDto {
                    id: c_id,
                    name: cn.name.to_string(),
                    is_dir: cn.is_dir(),
                    is_hidden: cn.is_hidden() || cn.is_system(),
                    is_reparse: cn.is_reparse(),
                    allocated_size: cn.allocated_size,
                    logical_size: cn.logical_size,
                    file_count: if cn.is_dir() { cn.file_count } else { 1 },
                    ext: extract_extension(&cn.name, cn.is_dir()),
                    children: sub,
                });
            } else {
                other_alloc = other_alloc.saturating_add(cn.allocated_size);
                other_logic = other_logic.saturating_add(cn.logical_size);
                other_count = other_count.saturating_add(1);
            }
        }

        if other_alloc > 0 && other_count > 0 {
            out.push(TreemapNodeDto {
                id: parent_id,
                name: format!("[{} smaller items]", other_count),
                is_dir: false,
                is_hidden: false,
                is_reparse: false,
                allocated_size: other_alloc,
                logical_size: other_logic,
                file_count: other_count,
                ext: "_other".into(),
                children: Vec::new(),
            });
        }

        out
    }

    /// Exports a compact path->allocated_size map of directories for Snapshot Diffing.
    pub fn directory_size_map(&self) -> FxHashMap<String, (u64, u64)> {
        let mut map = FxHashMap::default();
        if self.nodes.is_empty() {
            return map;
        }
        let mut stack: Vec<(u32, String)> = vec![(0, String::new())];
        while let Some((id, rel)) = stack.pop() {
            let n = &self.nodes[id as usize];
            if n.is_deleted() || !n.is_dir() {
                continue;
            }
            map.insert(rel.clone(), (n.allocated_size, n.file_count));
            let mut c = n.first_child;
            while c != NO_NODE {
                let cn = &self.nodes[c as usize];
                if !cn.is_deleted() && cn.is_dir() {
                    let child_rel = if rel.is_empty() {
                        cn.name.to_string()
                    } else {
                        format!("{}\\{}", rel, cn.name)
                    };
                    stack.push((c, child_rel));
                }
                c = cn.next_sibling;
            }
        }
        map
    }
}

pub fn extract_extension(name: &str, is_dir: bool) -> String {
    if is_dir {
        return "_dir".into();
    }
    match name.rsplit_once('.') {
        Some((base, ext)) if !base.is_empty() && !ext.is_empty() && ext.len() <= 12 => {
            ext.to_ascii_lowercase()
        }
        _ => "_noext".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arena_persian_paths_and_delta_propagation() {
        let mut arena = DiskArena::with_root(PathBuf::from("D:\\"), 16, "TestEngine");
        let dir_fa = arena.add_child(
            0,
            ArenaNode {
                parent: 0,
                first_child: NO_NODE,
                next_sibling: NO_NODE,
                name: "پروژه‌های ارشد".into(),
                logical_size: 0,
                allocated_size: 0,
                ads_bytes: 0,
                file_count: 0,
                dir_count: 0,
                last_write_unix: 100,
                flags: FLAG_IS_DIR,
            },
        );
        let file1 = arena.add_child(
            dir_fa,
            ArenaNode {
                parent: dir_fa,
                first_child: NO_NODE,
                next_sibling: NO_NODE,
                name: "پایان‌نامه نهایی.pdf".into(),
                logical_size: 10_000,
                allocated_size: 12_288,
                ads_bytes: 0,
                file_count: 0,
                dir_count: 0,
                last_write_unix: 200,
                flags: 0,
            },
        );
        let _file2_hardlink = arena.add_child(
            dir_fa,
            ArenaNode {
                parent: dir_fa,
                first_child: NO_NODE,
                next_sibling: NO_NODE,
                name: "کپی لینک سخت.pdf".into(),
                logical_size: 10_000,
                allocated_size: 12_288,
                ads_bytes: 0,
                file_count: 0,
                dir_count: 0,
                last_write_unix: 200,
                flags: FLAG_IS_HARDLINK_DUP,
            },
        );

        arena.finalize_tree();

        // Hardlink dup must NOT double-count physical allocated bytes!
        assert_eq!(arena.nodes[0].allocated_size, 12_288);
        assert_eq!(arena.nodes[0].logical_size, 20_000);
        assert_eq!(arena.nodes[0].file_count, 2);
        assert_eq!(
            arena.full_path(file1),
            PathBuf::from("D:\\پروژه‌های ارشد\\پایان‌نامه نهایی.pdf")
        );
        assert_eq!(
            arena.find_by_path(Path::new("D:\\پروژه‌های ارشد\\پایان‌نامه نهایی.pdf")),
            Some(file1)
        );

        // Delete file1 and verify O(depth) propagation
        arena.mark_deleted(file1);
        assert_eq!(arena.nodes[0].allocated_size, 0);
        assert_eq!(arena.nodes[0].file_count, 1);
    }
}
