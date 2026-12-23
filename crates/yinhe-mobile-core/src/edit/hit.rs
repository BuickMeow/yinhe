use super::*;

/// PR 命中音符：返回 `(track, start_tick, end_tick, key, side)`，side 0=移动 1=左缘 2=右缘。
pub fn hit_note(s: &RenderScene, geom: &PrGeom, x: f32, y: f32) -> Option<NoteHit> {
    let doc = s.document.as_ref()?;
    let key = geom.y_to_key(y);
    let tick = geom.x_to_tick(x);
    if tick < 0.0 {
        return None;
    }
    let tick_u = tick.floor() as u32;
    let write = write_track(s)?;
    // 时间轴方向允许外扩 NOTE_HIT_PAD 像素；命中多个时取离按下点最近的音符。
    let pad_ticks = (f64::from(NOTE_HIT_PAD) / geom.ppu.max(0.0001)).ceil() as i64;
    let pad = pad_ticks.max(0).min(u32::MAX as i64) as u32;
    let (y0, y1) = (geom.key_to_y(key), geom.key_to_y(key) + geom.kh);
    // tick 窗口与「最近的候选」由 core 统一，像素换算与作用域留在端上。
    let (note, _) = yinhe_core::best_note_hit(
        doc.data.model.as_ref(),
        key,
        tick_u,
        pad,
        |note| note.track as usize == write && y >= y0 && y <= y1,
        |t| geom.tick_to_x(f64::from(t)),
        x,
        NOTE_HIT_PAD,
    )?;
    let (x0, x1) = (
        geom.tick_to_x(f64::from(note.start_tick)),
        geom.tick_to_x(f64::from(note.end_tick)),
    );
    let edge = EDGE.min((x1 - x0) / 3.0);
    let side = if x < x0 {
        1
    } else if x > x1 || x1 - x <= edge {
        2
    } else if x - x0 <= edge {
        1
    } else {
        0
    };
    Some((
        note.track,
        note.start_tick,
        note.end_tick,
        key,
        side,
        note.id,
    ))
}

/// PR 已选框命中（像素坐标，取第一个）。
pub fn pr_box_at(s: &RenderScene, x: f32, y: f32) -> Option<(f64, f64, u8, u8)> {
    let doc = s.document.as_ref()?;
    let view = &s.pr_view;
    for (t0, t1, klo, khi) in doc.edit.sel_rect.effective_rects() {
        let b = [
            view.tick_to_x(t0),
            view.key_to_y(khi),
            view.tick_to_x(t1),
            view.key_to_y(klo) + view.key_height,
        ];
        if x >= b[0] && x <= b[2] && y >= b[1] && y <= b[3] {
            return Some((t0, t1, klo, khi));
        }
    }
    None
}

/// AR 已选框命中。
pub fn arr_box_at(
    s: &RenderScene,
    geom: &ArGeom,
    x: f32,
    y: f32,
) -> Option<(f64, f64, usize, usize)> {
    let doc = s.document.as_ref()?;
    for (t0, t1, tr_lo, tr_hi) in &doc.edit.arr_sel_rect {
        let b = [
            s.arr_view.base.tick_to_x(*t0),
            geom.row_to_y(*tr_lo),
            s.arr_view.base.tick_to_x(*t1),
            geom.row_to_y(tr_hi + 1),
        ];
        if x >= b[0] && x <= b[2] && y >= b[1] && y <= b[3] {
            return Some((*t0, *t1, *tr_lo, *tr_hi));
        }
    }
    None
}

// ── 提交 ──
