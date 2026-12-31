//! 稀疏同 tick 秩序记录。
//!
//! 默认模型同 tick（同轨）顺序为：自动化 lane（目标排序）→ Program Change →
//! NoteOn；绝大多数文件与本规范一致，因此不保存任何记录。只有原始 SMF 的
//! 同 tick 相对顺序偏离默认规范（含 Bank 反序、PC 与 NoteOn/CC 交错）时，
//! 才为该 tick 保存一条 [`TickOrder`]：未记录的音符数量用 `notes_before`
//! 表示，不逐音符存序号。

use serde::{Deserialize, Serialize};

/// 需要排序的辅助事件身份（同 tick 同类型内 occurrence 序号，按模型顺序）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrderAux {
    ProgramChange { ordinal: u16 },
    Cc { controller: u8, ordinal: u16 },
    Rpn { parameter: u16, ordinal: u16 },
    Nrpn { parameter: u16, ordinal: u16 },
    PitchBend { ordinal: u16 },
}

/// 一条带“此前已有多少 NoteOn”的辅助事件。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderedAux {
    pub notes_before: u32,
    pub event: OrderAux,
}

/// 一个 tick 上的稀疏顺序记录，按 tick 升序存放。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TickOrder {
    pub tick: u32,
    /// 原始顺序中的辅助事件序列；`notes_before` 单调不减。
    pub aux: Vec<OrderedAux>,
}

impl TickOrder {
    /// 该记录是否真的偏离默认规范（空记录无意义）。
    pub fn is_effective(&self) -> bool {
        !self.aux.is_empty()
    }
}

/// 按 tick 查找稀疏顺序记录。
pub fn tick_order_at(orders: &[TickOrder], tick: u32) -> Option<&TickOrder> {
    let idx = orders.binary_search_by_key(&tick, |o| o.tick).ok()?;
    orders.get(idx)
}

/// 将一条记录写入按 tick 升序的列表（同 tick 覆盖）。
pub fn upsert_tick_order(orders: &mut Vec<TickOrder>, order: TickOrder) {
    if !order.is_effective() {
        upsert_remove_tick_order(orders, order.tick);
        return;
    }
    match orders.binary_search_by_key(&order.tick, |o| o.tick) {
        Ok(i) => orders[i] = order,
        Err(i) => orders.insert(i, order),
    }
}

/// 删除指定 tick 的记录。
pub fn upsert_remove_tick_order(orders: &mut Vec<TickOrder>, tick: u32) {
    if let Ok(i) = orders.binary_search_by_key(&tick, |o| o.tick) {
        orders.remove(i);
    }
}

/// 记录是否包含某个 target/PC 的排序信息（编辑器清理/更新用）。
pub fn order_contains_program_change(order: &TickOrder) -> bool {
    order
        .aux
        .iter()
        .any(|a| matches!(a.event, OrderAux::ProgramChange { .. }))
}

/// 删除 tick 处所有 PC 身份 token（批量删除 PC 时保持其余控制事件顺序）。
pub fn remove_all_program_change_tokens(orders: &mut Vec<TickOrder>, tick: u32) {
    let Ok(idx) = orders.binary_search_by_key(&tick, |o| o.tick) else {
        return;
    };
    orders[idx]
        .aux
        .retain(|a| !matches!(a.event, OrderAux::ProgramChange { .. }));
    if orders[idx].aux.is_empty() {
        orders.remove(idx);
    }
}

/// 删除 tick 处指定序号的单个 PC token，并把后续 PC 序号前移。
pub fn remove_program_change_token(orders: &mut Vec<TickOrder>, tick: u32, ordinal: u16) {
    let Ok(idx) = orders.binary_search_by_key(&tick, |o| o.tick) else {
        return;
    };
    orders[idx]
        .aux
        .retain(|a| !matches!(a.event, OrderAux::ProgramChange { ordinal: o } if o == ordinal));
    for a in &mut orders[idx].aux {
        if let OrderAux::ProgramChange { ordinal: o } = &mut a.event
            && *o > ordinal
        {
            *o -= 1;
        }
    }
    if orders[idx].aux.is_empty() {
        orders.remove(idx);
    }
}

/// 在已有秩序记录的 tick 中登记新插入的 PC（`ordinal` 为其同 tick 序号）。
/// 位置保持在已有 PC 之后；无 PC 时放在零音符前缀末尾，维持“先控制后起音”。
pub fn insert_program_change_token(orders: &mut [TickOrder], tick: u32, ordinal: u16) {
    let Ok(idx) = orders.binary_search_by_key(&tick, |o| o.tick) else {
        return;
    };
    let aux = &mut orders[idx].aux;
    let insert_at = aux
        .iter()
        .rposition(|a| matches!(a.event, OrderAux::ProgramChange { .. }))
        .map(|i| i + 1)
        .or_else(|| aux.iter().rposition(|a| a.notes_before == 0).map(|i| i + 1))
        .unwrap_or(0);
    aux.insert(
        insert_at,
        OrderedAux {
            notes_before: 0,
            event: OrderAux::ProgramChange { ordinal },
        },
    );
}

/// 把单条 `OrderAux` 的描述名转成便于调试/测试的字符串。
pub fn describe_aux(aux: OrderAux) -> String {
    match aux {
        OrderAux::ProgramChange { ordinal } => format!("PC#{ordinal}"),
        OrderAux::Cc {
            controller,
            ordinal,
        } => format!("CC{controller}#{ordinal}"),
        OrderAux::Rpn { parameter, ordinal } => format!("RPN{parameter}#{ordinal}"),
        OrderAux::Nrpn { parameter, ordinal } => format!("NRPN{parameter}#{ordinal}"),
        OrderAux::PitchBend { ordinal } => format!("PB#{ordinal}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_and_upsert_keep_tick_order_sorted() {
        let mut orders = Vec::new();
        upsert_tick_order(
            &mut orders,
            TickOrder {
                tick: 20,
                aux: vec![OrderedAux {
                    notes_before: 0,
                    event: OrderAux::ProgramChange { ordinal: 0 },
                }],
            },
        );
        upsert_tick_order(
            &mut orders,
            TickOrder {
                tick: 10,
                aux: vec![OrderedAux {
                    notes_before: 1,
                    event: OrderAux::Cc {
                        controller: 32,
                        ordinal: 0,
                    },
                }],
            },
        );
        assert_eq!(
            orders.iter().map(|o| o.tick).collect::<Vec<_>>(),
            vec![10, 20]
        );
        assert_eq!(tick_order_at(&orders, 10).unwrap().aux[0].notes_before, 1);
        assert!(tick_order_at(&orders, 15).is_none());
        // 空 aux 覆盖会删除记录。
        upsert_tick_order(
            &mut orders,
            TickOrder {
                tick: 10,
                aux: Vec::new(),
            },
        );
        assert!(tick_order_at(&orders, 10).is_none());
    }

    #[test]
    fn describe_aux_distinguishes_types() {
        assert_eq!(
            describe_aux(OrderAux::Cc {
                controller: 0,
                ordinal: 1
            }),
            "CC0#1"
        );
        assert_eq!(
            describe_aux(OrderAux::Rpn {
                parameter: 160,
                ordinal: 0
            }),
            "RPN160#0"
        );
    }

    #[test]
    fn program_change_token_edit_keeps_other_order_tokens_consistent() {
        let cc = OrderedAux {
            notes_before: 0,
            event: OrderAux::Cc {
                controller: 0,
                ordinal: 0,
            },
        };
        let pc = |ordinal| OrderedAux {
            notes_before: 0,
            event: OrderAux::ProgramChange { ordinal },
        };
        let mut orders = vec![TickOrder {
            tick: 5,
            aux: vec![
                cc,
                pc(0),
                pc(1),
                OrderedAux {
                    notes_before: 1,
                    event: OrderAux::Cc {
                        controller: 0,
                        ordinal: 1,
                    },
                },
            ],
        }];
        // 删除第 0 条 PC：第 1 条前移成 0，其余 CC 顺序保留。
        remove_program_change_token(&mut orders, 5, 0);
        assert_eq!(
            orders[0].aux,
            vec![
                cc,
                pc(0),
                OrderedAux {
                    notes_before: 1,
                    event: OrderAux::Cc {
                        controller: 0,
                        ordinal: 1,
                    },
                },
            ]
        );
        // 插入新 PC（序号 1）排在已有 PC 之后。
        insert_program_change_token(&mut orders, 5, 1);
        assert!(matches!(
            orders[0].aux[2].event,
            OrderAux::ProgramChange { ordinal: 1 }
        ));
        // 批量删除全部 PC 只留 CC；清空后删除整条记录。
        remove_all_program_change_tokens(&mut orders, 5);
        assert!(
            orders[0]
                .aux
                .iter()
                .all(|a| !matches!(a.event, OrderAux::ProgramChange { .. }))
        );
        orders[0].aux.clear();
        remove_all_program_change_tokens(&mut orders, 5);
        assert!(orders.is_empty());
    }
}
