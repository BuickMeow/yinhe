/// 视图快照字段索引。
///
/// 与 `crates/yinhe-flutter/src/scene.rs::view_snapshot` 的 15 个 f32 一一对应；
/// 加字段时两边必须同步，这里用命名常量替代魔法下标。
abstract final class SnapField {
  /// 0 = AR，1 = PR。
  static const mode = 0;
  static const ppu = 1;
  static const scrollX = 2;
  static const scrollY = 3;
  static const keyHeight = 4;

  /// 左侧面板宽（PR = 键盘宽，AR = 轨道面板宽）。
  static const leftPanelW = 5;
  static const laneHeight = 6;
  static const totalTicks = 7;
  static const ppq = 8;

  /// 键 0 的 y（PR）。
  static const key0Y = 9;
  static const sigNum = 10;
  static const sigDen = 11;
  static const bpm = 12;

  /// 当前音域起始键（88 键 = 21，128/256 = 0）。
  static const keyStart = 13;

  /// 当前音域键数（88/128/256）。
  static const keyCount = 14;

  /// 快照总长度。
  static const length = 15;
}

/// 用一帧视图快照把画布逻辑 x 换成 tick（不做量化；`jumpToTick` 会按当前
/// 量化档吸附）。
///
/// 点击必须按**用户看到的那一帧**换算：播放跟随、惯性滚动等动画期间，
/// Rust 实时视口可能已经领先屏幕一帧以上，直接问 Rust 会把点击落到上一次
/// 的目标位置。
double tickAtDisplayX(List<double> snap, double x) {
  if (snap.length <= SnapField.leftPanelW) {
    return 0.0;
  }
  final ppu = snap[SnapField.ppu];
  if (ppu <= 0) {
    return 0.0;
  }
  final scrollX = snap[SnapField.scrollX];
  final origin = snap[SnapField.leftPanelW];
  return ((x - origin + scrollX) / ppu).clamp(0.0, double.infinity);
}
