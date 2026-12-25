//! 渐进分批绘制的工作单元：按 key 列出本帧可见 chunk 区间，再由游标
//! 按 chunk 预算切出互不重复的连续批次。纯数据/算法，不触碰 GPU 资源。

/// 渐进绘制针对哪一层：原始音符层或某个摘要档位。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressiveLayer {
    Raw,
    Summary(usize),
}

/// 渐进分批绘制的选中轨道分区阶段。
///
/// 完整一帧会把每个 key 的「未选中轨道」画完再画「选中轨道」以保持选中置顶；
/// 跨多帧补全时如果每批各自先未选中再选中，后一批的未选中会覆盖前一批的
/// 选中。因此上层在存在选中轨道时先把全部未选中批次画完，再单独补一遍选中
/// 批次；音符管线不混合（不透明覆盖），最终像素与整帧一致。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressivePhase {
    /// 一批内同时画未选中与选中（无选中轨道时等价于只画未选中）。
    Both,
    /// 只画未选中列表。
    UnselectedOnly,
    /// 只画选中列表。
    SelectedOnly,
}

/// 某个 key 在源数据中的一段连续 chunk 范围 `[c_lo, c_lo + chunks)`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyChunkRange {
    pub key: u8,
    pub c_lo: u32,
    pub chunks: u32,
}

/// 一整层的可见工作：按 key 升序、每 key 至多一个连续 range。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProgressiveWork {
    pub ranges: Vec<KeyChunkRange>,
    pub total_chunks: u64,
}

/// 分批游标：记录已消费到的 range 与该 range 内已消费的 chunk 数。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProgressiveCursor {
    range_index: usize,
    chunk_offset: u32,
}

impl ProgressiveWork {
    pub fn is_empty(&self) -> bool {
        self.ranges.iter().all(|range| range.chunks == 0)
    }

    /// 从 cursor 位置取至多 budget_chunks 个源 chunk 组成一批；
    /// 同一批中每个 key 至多一个 segment；budget 至少按 1 处理；完成或
    /// budget==0 返回空。
    pub fn next_batch(
        &self,
        cursor: &mut ProgressiveCursor,
        budget_chunks: u64,
    ) -> Vec<KeyChunkRange> {
        let mut batch = Vec::new();
        if budget_chunks == 0 || cursor.is_finished(self) {
            return batch;
        }
        let mut budget = budget_chunks;
        while budget > 0 && cursor.range_index < self.ranges.len() {
            let range = self.ranges[cursor.range_index];
            if range.chunks == 0 || cursor.chunk_offset >= range.chunks {
                cursor.range_index += 1;
                cursor.chunk_offset = 0;
                continue;
            }
            let remaining = u64::from(range.chunks - cursor.chunk_offset);
            let take = remaining.min(budget);
            let take_u32 = take as u32;
            batch.push(KeyChunkRange {
                key: range.key,
                c_lo: range.c_lo + cursor.chunk_offset,
                chunks: take_u32,
            });
            cursor.chunk_offset += take_u32;
            budget -= take;
            if cursor.chunk_offset >= range.chunks {
                cursor.range_index += 1;
                cursor.chunk_offset = 0;
            }
        }
        batch
    }

    /// cursor 之后尚未消费的源 chunk 总数。
    pub fn remaining_chunks(&self, cursor: &ProgressiveCursor) -> u64 {
        let mut remaining = 0u64;
        for (index, range) in self.ranges.iter().enumerate() {
            if index < cursor.range_index || range.chunks == 0 {
                continue;
            }
            let consumed = if index == cursor.range_index {
                cursor.chunk_offset.min(range.chunks)
            } else {
                0
            };
            remaining += u64::from(range.chunks - consumed);
        }
        remaining
    }
}

impl ProgressiveCursor {
    pub fn is_finished(&self, work: &ProgressiveWork) -> bool {
        let mut range_index = self.range_index;
        let mut chunk_offset = self.chunk_offset;
        while range_index < work.ranges.len() {
            let range = work.ranges[range_index];
            if range.chunks > 0 && chunk_offset < range.chunks {
                return false;
            }
            range_index += 1;
            chunk_offset = 0;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(key: u8, c_lo: u32, chunks: u32) -> KeyChunkRange {
        KeyChunkRange { key, c_lo, chunks }
    }

    fn work(ranges: &[KeyChunkRange]) -> ProgressiveWork {
        ProgressiveWork {
            total_chunks: ranges.iter().map(|r| u64::from(r.chunks)).sum(),
            ranges: ranges.to_vec(),
        }
    }

    #[test]
    fn single_key_splits_across_batches() {
        let w = work(&[range(60, 3, 5)]);
        let mut cursor = ProgressiveCursor::default();
        assert!(!w.is_empty());
        assert!(!cursor.is_finished(&w));
        assert_eq!(w.remaining_chunks(&cursor), 5);

        assert_eq!(
            w.next_batch(&mut cursor, 2),
            vec![range(60, 3, 2)],
            "同一 key 可按预算拆成多批"
        );
        assert_eq!(w.remaining_chunks(&cursor), 3);
        assert_eq!(w.next_batch(&mut cursor, 10), vec![range(60, 5, 3)]);
        assert_eq!(w.remaining_chunks(&cursor), 0);
        assert!(cursor.is_finished(&w));
        assert!(w.next_batch(&mut cursor, 10).is_empty());
    }

    #[test]
    fn packs_across_keys_with_one_segment_per_key() {
        let w = work(&[range(60, 0, 2), range(62, 4, 3), range(64, 7, 1)]);
        let mut cursor = ProgressiveCursor::default();
        let batch = w.next_batch(&mut cursor, 4);
        assert_eq!(
            batch,
            vec![range(60, 0, 2), range(62, 4, 2)],
            "跨 key 打包且同批每 key 只有一个 segment"
        );
        assert_eq!(w.remaining_chunks(&cursor), 2);
        assert_eq!(
            w.next_batch(&mut cursor, 4),
            vec![range(62, 6, 1), range(64, 7, 1)]
        );
        assert!(cursor.is_finished(&w));
    }

    #[test]
    fn budget_zero_returns_empty_and_tiny_budget_makes_progress() {
        let w = work(&[range(60, 0, 3)]);
        let mut cursor = ProgressiveCursor::default();
        assert!(w.next_batch(&mut cursor, 0).is_empty());
        assert_eq!(w.remaining_chunks(&cursor), 3);
        assert_eq!(w.next_batch(&mut cursor, 1), vec![range(60, 0, 1)]);
        assert_eq!(w.next_batch(&mut cursor, 1), vec![range(60, 1, 1)]);
        assert_eq!(w.next_batch(&mut cursor, 2), vec![range(60, 2, 1)]);
        assert!(cursor.is_finished(&w));
        assert!(w.next_batch(&mut cursor, 0).is_empty());
    }

    #[test]
    fn empty_work_is_immediately_finished() {
        let w = ProgressiveWork::default();
        let mut cursor = ProgressiveCursor::default();
        assert!(w.is_empty());
        assert!(cursor.is_finished(&w));
        assert_eq!(w.remaining_chunks(&cursor), 0);
        assert!(w.next_batch(&mut cursor, 4).is_empty());
    }

    #[test]
    fn cursor_is_monotonic_and_batches_cover_work_once() {
        let w = work(&[range(1, 0, 1), range(5, 10, 3), range(9, 2, 4)]);
        let mut cursor = ProgressiveCursor::default();
        let mut covered = Vec::new();
        let mut previous_end: Option<(u8, u32)> = None;
        while !cursor.is_finished(&w) {
            let batch = w.next_batch(&mut cursor, 2);
            assert!(!batch.is_empty());
            for seg in batch {
                if let Some((prev_key, prev_next)) = previous_end
                    && prev_key == seg.key
                {
                    assert_eq!(seg.c_lo, prev_next, "同 key 的批次必须首尾相接");
                }
                previous_end = Some((seg.key, seg.c_lo + seg.chunks));
                covered.push(seg);
            }
        }
        let total: u32 = covered.iter().map(|s| s.chunks).sum();
        assert_eq!(u64::from(total), w.total_chunks);
        assert!(w.remaining_chunks(&cursor) == 0);
        assert!(w.next_batch(&mut cursor, 5).is_empty());
    }
}
