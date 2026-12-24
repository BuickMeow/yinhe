//! MIRINAE 区域的临时编辑约束（联动关系）。
//!
//! 几何数据仍然是 [`crate::region::Region`]，这里只保存快速绘制时建立的
//! “主线 / 跟随边”对应关系。约束不进入工程格式，确认生成后随草稿释放。

use serde::{Deserialize, Serialize};

use crate::region::{Contour, Pt};

/// 一对方向对应的主线段与跟随段。
///
/// 跟随段的存储方向与主线相反（例如快速区域 seg 0 是从起点到终点，
/// seg 2 是从终点侧回到起点侧）；`offsets[i]` 是**对齐方向**下跟随段
/// 第 i 个控制点相对主线段第 i 个控制点的偏移。保留每个控制点的偏移，
/// 可以在独立修改一条边后仍保留相对形变。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EdgeLink {
    pub main_seg: usize,
    pub follower_seg: usize,
    pub offsets: [Pt; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeRole {
    Main,
    Follower,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorRole {
    Main,
    Follower,
    None,
}

impl EdgeLink {
    pub fn from_pair(contour: &Contour, main_seg: usize, follower_seg: usize) -> Option<Self> {
        let main = contour.segment_controls(main_seg)?;
        let follower = follower_aligned_controls(contour, follower_seg)?;
        let mut offsets = [(0.0, 0.0); 4];
        for i in 0..4 {
            offsets[i] = (follower[i].0 - main[i].0, follower[i].1 - main[i].1);
        }
        Some(Self {
            main_seg,
            follower_seg,
            offsets,
        })
    }
}

/// 快速拖拽生成的 4 锚点区域：seg 0（起点→终点）为主线，seg 2 为跟随边。
pub fn quick_link(contour: &Contour) -> Option<EdgeLink> {
    if contour.anchors.len() < 4 {
        return None;
    }
    EdgeLink::from_pair(contour, 0, 2)
}

/// 跟随段按对齐方向（从主线终点侧到起点侧）的四个控制点。
pub fn follower_aligned_controls(contour: &Contour, follower_seg: usize) -> Option<[Pt; 4]> {
    let s = contour.segment_controls(follower_seg)?;
    Some([s[3], s[2], s[1], s[0]])
}

fn handle_opt(existing: bool, delta: Pt) -> Option<Pt> {
    if !existing && delta.0.abs() < 1e-7 && delta.1.abs() < 1e-7 {
        None
    } else {
        Some(delta)
    }
}

/// 把对齐方向的跟随控制点写回存储方向（反向）的跟随段。
fn set_follower_controls(contour: &mut Contour, follower_seg: usize, aligned: [Pt; 4]) {
    let n = contour.anchors.len();
    if n < 2 || follower_seg >= n {
        return;
    }
    let start = follower_seg;
    let end = (follower_seg + 1) % n;
    let stored = [aligned[3], aligned[2], aligned[1], aligned[0]];
    contour.anchors[start].tick = stored[0].0;
    contour.anchors[start].key = stored[0].1;
    let old_out_start = contour.anchors[start].out_handle.is_some();
    contour.anchors[start].out_handle = handle_opt(
        old_out_start,
        (stored[1].0 - stored[0].0, stored[1].1 - stored[0].1),
    );
    contour.anchors[end].tick = stored[3].0;
    contour.anchors[end].key = stored[3].1;
    let old_in_end = contour.anchors[end].in_handle.is_some();
    contour.anchors[end].in_handle = handle_opt(
        old_in_end,
        (stored[2].0 - stored[3].0, stored[2].1 - stored[3].1),
    );
}

/// 主线控制点变化后，带偏移地更新所有跟随段。
pub fn apply_main_to_followers(contour: &mut Contour, links: &[EdgeLink]) {
    for link in links.iter().copied() {
        let Some(main) = contour.segment_controls(link.main_seg) else {
            continue;
        };
        let mut aligned = [(0.0, 0.0); 4];
        for i in 0..4 {
            aligned[i] = (main[i].0 + link.offsets[i].0, main[i].1 + link.offsets[i].1);
        }
        set_follower_controls(contour, link.follower_seg, aligned);
    }
}

/// 跟随段被独立修改后，重新记录控制点相对偏移。
pub fn sync_link_offsets(contour: &Contour, links: &mut [EdgeLink]) {
    for link in links {
        if let Some(fresh) = EdgeLink::from_pair(contour, link.main_seg, link.follower_seg) {
            link.offsets = fresh.offsets;
        }
    }
}

pub fn edge_role(links: &[EdgeLink], seg: usize) -> EdgeRole {
    for link in links {
        if link.main_seg == seg {
            return EdgeRole::Main;
        }
        if link.follower_seg == seg {
            return EdgeRole::Follower;
        }
    }
    EdgeRole::None
}

pub fn anchor_role(contour: &Contour, links: &[EdgeLink], anchor: usize) -> AnchorRole {
    for link in links {
        if let Some((s, e)) = contour.edge_anchors(link.main_seg)
            && (s == anchor || e == anchor)
        {
            return AnchorRole::Main;
        }
        if let Some((s, e)) = contour.edge_anchors(link.follower_seg)
            && (s == anchor || e == anchor)
        {
            return AnchorRole::Follower;
        }
    }
    AnchorRole::None
}

fn shift_links_after_insert(links: &mut [EdgeLink], split_seg: usize) {
    for link in links {
        if link.main_seg > split_seg {
            link.main_seg += 1;
        }
        if link.follower_seg > split_seg {
            link.follower_seg += 1;
        }
    }
}

/// 在线段上插入锚点；若该段属于联动关系，会在对应的主/跟随段同步按同一参数
/// 分割，保持两边的联动与相对偏移。返回新锚点下标。
pub fn insert_anchor_linked(
    contour: &mut Contour,
    links: &mut Vec<EdgeLink>,
    seg: usize,
    t: f64,
) -> Option<usize> {
    let Some(link_idx) = links
        .iter()
        .position(|l| l.main_seg == seg || l.follower_seg == seg)
    else {
        let idx = contour.insert_anchor_on_segment(seg, t)?;
        // 在封口或其他未联动边插点也会改变锚点下标；显式移动已有关联的段号，
        // 不靠几何位置猜测对应关系。
        shift_links_after_insert(links, seg);
        return Some(idx);
    };
    let link = links.remove(link_idx);
    if link.main_seg == seg {
        let f = link.follower_seg;
        let new_main = contour.insert_anchor_on_segment(seg, t)?;
        shift_links_after_insert(links, seg);
        let f_after = if f > seg { f + 1 } else { f };
        contour.insert_anchor_on_segment(f_after, 1.0 - t)?;
        shift_links_after_insert(links, f_after);
        // 主线左半 ↔ 跟随段存储方向的右半（反向对应），主线右半 ↔ 跟随段左半。
        if let Some(l) = EdgeLink::from_pair(contour, seg, f_after + 1) {
            links.push(l);
        }
        if let Some(l) = EdgeLink::from_pair(contour, new_main, f_after) {
            links.push(l);
        }
        Some(new_main)
    } else {
        let m = link.main_seg;
        let f = link.follower_seg;
        contour.insert_anchor_on_segment(f, t)?;
        shift_links_after_insert(links, f);
        let new_main = contour.insert_anchor_on_segment(m, 1.0 - t)?;
        shift_links_after_insert(links, m);
        // 主线左半 ↔ 跟随段右半，主线右半 ↔ 跟随段左半。
        if let Some(l) = EdgeLink::from_pair(contour, m, f + 2) {
            links.push(l);
        }
        if let Some(l) = EdgeLink::from_pair(contour, new_main, f + 1) {
            links.push(l);
        }
        Some(new_main)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region::{Region, cubic};

    fn quick_contour() -> Contour {
        Region::swept_line((0.0, 62.0), (480.0, 64.0), 120.0)
            .primary_contour()
            .unwrap()
            .clone()
    }

    fn sample_seg(c: &Contour, seg: usize, t: f64) -> Pt {
        let [p0, c0, c1, p1] = c.segment_controls(seg).unwrap();
        cubic(p0, c0, c1, p1, t)
    }

    fn sample_follower_aligned(c: &Contour, seg: usize, t: f64) -> Pt {
        let [p0, c0, c1, p1] = follower_aligned_controls(c, seg).unwrap();
        cubic(p0, c0, c1, p1, t)
    }

    #[test]
    fn quick_link_has_equal_gate_offset() {
        let mut c = quick_contour();
        let link = quick_link(&c).unwrap();
        assert_eq!(link.main_seg, 0);
        assert_eq!(link.follower_seg, 2);
        for &off in &link.offsets {
            assert!((off.0 - 120.0).abs() < 1e-9);
            assert!(off.1.abs() < 1e-9);
        }
        // 捏主线，跟随边保持等 gate 偏移。
        assert!(c.pinch_segment(0, 0.5, (0.0, 4.0)));
        apply_main_to_followers(&mut c, &[link]);
        for i in 0..=10 {
            let u = i as f64 / 10.0;
            let main = sample_seg(&c, 0, u);
            let follower = sample_follower_aligned(&c, 2, u);
            assert!((follower.0 - main.0 - 120.0).abs() < 1e-6, "u={u}");
            assert!((follower.1 - main.1).abs() < 1e-6, "u={u}");
        }
    }

    #[test]
    fn independent_follower_edit_preserves_relative_offset_after_main_edit() {
        let mut c = quick_contour();
        let link = quick_link(&c).unwrap();
        let mut links = vec![link];
        // 独立捏跟随边：让宽度变化。
        assert!(c.pinch_segment(2, 0.4, (20.0, 8.0)));
        sync_link_offsets(&c, &mut links);
        let diff_before: Vec<Pt> = (0..=10)
            .map(|i| {
                let u = i as f64 / 10.0;
                let m = sample_seg(&c, 0, u);
                let f = sample_follower_aligned(&c, 2, u);
                (f.0 - m.0, f.1 - m.1)
            })
            .collect();
        // 再修改主线：原有宽度变化应原样保留。
        assert!(c.pinch_segment(0, 0.6, (-30.0, 5.0)));
        apply_main_to_followers(&mut c, &links);
        for (i, expect) in diff_before.iter().enumerate() {
            let u = i as f64 / 10.0;
            let m = sample_seg(&c, 0, u);
            let f = sample_follower_aligned(&c, 2, u);
            let diff_after = (f.0 - m.0, f.1 - m.1);
            assert!((diff_after.0 - expect.0).abs() < 1e-6, "u={u}");
            assert!((diff_after.1 - expect.1).abs() < 1e-6, "u={u}");
        }
    }

    #[test]
    fn inserting_on_main_splits_follower_and_keeps_link() {
        let mut c = quick_contour();
        let mut links = vec![quick_link(&c).unwrap()];
        let new_idx = insert_anchor_linked(&mut c, &mut links, 0, 0.4).unwrap();
        assert_eq!(new_idx, 1);
        assert_eq!(c.anchors.len(), 6);
        assert_eq!(links.len(), 2);
        // 主线与跟随边仍保持 120 tick 等 gate 偏移（拼接后检查采样点）。
        for (seg, t) in [(0, 0.5), (1, 0.5)] {
            let m = sample_seg(&c, seg, t);
            let pair = links
                .iter()
                .find(|l| l.main_seg == seg)
                .expect("每段都应保留联动");
            let f = sample_follower_aligned(&c, pair.follower_seg, t);
            assert!((f.0 - m.0 - 120.0).abs() < 1e-5, "seg={seg}: {m:?} {f:?}");
            assert!((f.1 - m.1).abs() < 1e-5, "seg={seg}");
        }
    }

    #[test]
    fn inserting_on_cap_shifts_link_indices_without_breaking_relation() {
        let mut c = quick_contour();
        let mut links = vec![quick_link(&c).unwrap()];
        // 上封口 seg 1 插点：后面的跟随边索引应整体后移。
        let new_idx = insert_anchor_linked(&mut c, &mut links, 1, 0.5).unwrap();
        assert_eq!(new_idx, 2);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].main_seg, 0);
        assert_eq!(links[0].follower_seg, 3);
        assert_eq!(c.anchors.len(), 5);
        let m = sample_seg(&c, 0, 0.5);
        let f = sample_follower_aligned(&c, links[0].follower_seg, 0.5);
        assert!((f.0 - m.0 - 120.0).abs() < 1e-5, "{m:?} {f:?}");
        assert!((f.1 - m.1).abs() < 1e-5);
    }

    #[test]
    fn inserting_on_follower_splits_main_and_keeps_link() {
        let mut c = quick_contour();
        let mut links = vec![quick_link(&c).unwrap()];
        let new_idx = insert_anchor_linked(&mut c, &mut links, 2, 0.4).unwrap();
        assert_eq!(new_idx, 1);
        assert_eq!(c.anchors.len(), 6);
        assert_eq!(links.len(), 2);
        for seg in [0, 1] {
            let pair = links
                .iter()
                .find(|l| l.main_seg == seg)
                .expect("每段都应保留联动");
            let m = sample_seg(&c, seg, 0.5);
            let f = sample_follower_aligned(&c, pair.follower_seg, 0.5);
            assert!((f.0 - m.0 - 120.0).abs() < 1e-5, "seg={seg}: {m:?} {f:?}");
            assert!((f.1 - m.1).abs() < 1e-5, "seg={seg}");
        }
    }
}
