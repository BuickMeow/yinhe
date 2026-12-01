# 包络 SIMD 预计算：负结果

日期：2026-12-01
目标：`short` 内核 9.3ns/voice-sample 的成本主要来自逐帧包络+控制流，尝试
“按阶段批量算增益 + 无分支采样混合”，为 SIMD 铺路。
结果：**接入后整体慢 13%，已回滚。**

## 方法

1. `fill_env_gains`：按当前阶段（Attack/Decay/Release）一次算 n 帧增益，
   同时把 `envelope`/`stage_progress` 推进到段末；与逐帧 `advance_env`
   做 parity 单测（增益、阶段、进度，容差 1e-6，通过）。
2. Decay 的 `(1-t)^8` 用 4 lane 显式展开 + `pow8`（4 次乘法）。
3. 接入 `render_sub`：64 帧分块，先填增益数组，再跑无 `advance_env`
   的采样循环。

## 结果

孤立循环（单 voice，热缓存）：

| 版本 | ns/样本 | 相对 |
|---|---:|---:|
| 逐帧 `advance_env` | 0.79 | 1.0x |
| 标量 `fill_env_gains` | 0.57 | 1.4x |
| 4 lane `fill_env_gains` | 0.48 | 1.7x |

接入 `render_sub` 后（`bench_voice_kernel`，704 voice）：

| 指标 | 接入前 | 接入后 |
|---|---:|---:|
| 实时倍率 | 4.09x | **3.57x** |
| p50 | 2.609ms | 3.001ms |
| ns/voice-sample | 9.4 | **10.7** |

输出 checksum 也变了（`pow8` 与 `powi(8)` 的乘法顺序不同），说明不是零成本
替换。

## 为什么失败

- 逐帧 `advance_env` 已经被 LLVM 内联/优化得很好，孤立循环 0.79ns/样本
  约 2.5 cycle；4 lane 只能到 0.48ns，单看有 1.7x，但绝对收益很小。
- 额外的一趟增益数组写入 + 分块循环 + 每采样 `env` 选择，成本超过了省下的
  包络计算。
- prof 的“仅包络”模式包含整个采样循环的控制流（`fi`、`profile_mode`、
  `continue`），不等于纯包络数学；真正的包络数学只占一部分。
- 采样/滤波/输出的 `&mut self` 依赖没有被移除；两趟结构没有让主循环变得
  更容易向量化。

## 结论

- **包络 SIMD 预计算不是杠杆，不要继续走这条路。**
- 剩下的 SIMD 路线是 **跨 voice 的 SoA**（4 lane、mask 分支），一次向量化
  整个 voice 内核；预计 `par` 快 2–3x，整体 **1.3–1.6x**，但改造量大。
- 真正 4–6x 的杠杆仍然是**减少 voice/note 数**（高命中的模板缓存、或代理），
  不是每采样内核。
- 工具链是 stable 1.100，没有 `std::simd`；SoA 需要 NEON/SSE intrinsics
  或依赖自动向量化。

## 复现

```sh
cargo test --release -p yinhe-synth --test bench_voice_kernel -- --ignored --nocapture
```

（复现需要重新加回 `fill_env_gains` 接线；当前代码已回滚到逐帧版本。）
