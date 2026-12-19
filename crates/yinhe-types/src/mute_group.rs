//! 组内听感单击规则：全工程只有“静音位”，没有 solo 状态。
//!
//! 左键由调用方直接切换目标的静音位；右键独占操作统一走这里：
//! - 目标静音，或组内还有其它发声项 → 其它成员全部静音、只留目标发声；
//! - 目标发声且是组内唯一发声项 → 全组解除静音（全部发声）。
//!
//! 组由 `is_member` 决定（例如排除 Master / Folder 轨），非组员完全不碰。

/// 对 `items` 的 `target` 执行一次右键“独奏/全部发声”。返回是否有状态变化。
///
/// 目标越界或不是该组成员时不做任何修改并返回 `false`。
pub fn solo_mute_group<T>(
    items: &mut [T],
    target: usize,
    is_member: impl Fn(usize, &T) -> bool,
    is_muted: impl Fn(&T) -> bool,
    set_muted: impl Fn(&mut T, bool),
) -> bool {
    if target >= items.len() || !is_member(target, &items[target]) {
        return false;
    }
    let target_muted = is_muted(&items[target]);
    let other_unmuted = items
        .iter()
        .enumerate()
        .any(|(i, item)| i != target && is_member(i, item) && !is_muted(item));
    // 目标本身静音，或组内还有别的发声项 → 只留目标发声；
    // 否则目标已是唯一发声项 → 全组解除静音。
    let exclusive = target_muted || other_unmuted;
    let mut changed = false;
    for (i, item) in items.iter_mut().enumerate() {
        if !is_member(i, item) {
            continue;
        }
        let want_muted = exclusive && i != target;
        if is_muted(item) != want_muted {
            set_muted(item, want_muted);
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(muted: &mut [bool], target: usize) -> bool {
        solo_mute_group(muted, target, |_, _| true, |m| *m, |m, want| *m = want)
    }

    #[test]
    fn muted_target_becomes_sole_unmuted() {
        let mut muted = [true, false, true];
        assert!(run(&mut muted, 0));
        assert_eq!(muted, [false, true, true]);
    }

    #[test]
    fn audible_target_with_others_sounds_alone() {
        let mut muted = [false, false, true];
        assert!(run(&mut muted, 0));
        assert_eq!(muted, [false, true, true]);
    }

    #[test]
    fn sole_unmuted_target_cancels_solo() {
        let mut muted = [false, true, true];
        assert!(run(&mut muted, 0));
        assert_eq!(muted, [false, false, false]);
    }

    #[test]
    fn non_members_are_never_touched() {
        let mut muted = [true, false, true];
        let changed = solo_mute_group(&mut muted, 0, |i, _| i != 2, |m| *m, |m, want| *m = want);
        assert!(changed);
        assert_eq!(
            muted,
            [false, true, true],
            "下标 2 是非组员保持原值；组员 0 独奏、组员 1 静音"
        );
    }

    #[test]
    fn invalid_target_is_noop() {
        let mut muted = [false, false];
        assert!(!run(&mut muted, 9));
        assert_eq!(muted, [false, false]);
    }
}
