/// 区分原始指针 Up 与 PointerCancel，供依赖 DragGestureRecognizer 的组件使用。
///
/// Flutter 的拖拽手势一旦 accepted，PointerCancel 与 PointerUp 都会回调
/// `onEnd`（只有未 accepted 时才走 `onCancel`）。外层 Raw `Listener` 会在
/// 手势识别器的 End 之前收到 PointerCancel，因此在这里记录取消，让 `onEnd`
/// 丢弃预览而不是提交数据。
class GestureCancelTracker {
  final Set<int> _active = <int>{};
  bool _cancelled = false;

  /// 当前仍在屏的指针数。
  int get activeCount => _active.length;

  /// 本序列是否已被指针取消。
  bool get cancelled => _cancelled;

  void pointerDown(int pointer) {
    if (_active.isEmpty) {
      _cancelled = false;
    }
    _active.add(pointer);
  }

  void pointerUp(int pointer) {
    _active.remove(pointer);
  }

  void pointerCancel(int pointer) {
    _active.remove(pointer);
    _cancelled = true;
  }

  /// 消费一次取消标记；正常 Up 返回 false，取消后返回 true。
  bool consumeCancel() {
    final value = _cancelled;
    _cancelled = false;
    return value;
  }

  void reset() {
    _active.clear();
    _cancelled = false;
  }
}
