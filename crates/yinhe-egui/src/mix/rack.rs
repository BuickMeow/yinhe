//! 混音台插件机架：CLAP insert 实例的生命周期管理（UI/管理线程持有）。
//!
//! 与 `MixerParams` 的关系：`MixerParams.channels[ch].inserts` / `master.inserts`
//! 是持久化的槽位列表（顺序即链顺序），本机架持有对应的运行时实例。
//! 不变量：机架链与 params 引用链**顺序一致**（移除槽位时 params 先删、机架
//! 等处理器退回后才删，过渡期机架用 `pending_remove` 跳过对齐）。
//!
//! 处理器流转：
//! - 激活：instance.activate() → ClapInsert（带旁通原子 + owner id）→ InsertAdd 命令；
//! - 移除/引擎拆除：渲染线程经 return 通道退回 → [`on_returns`](Self::on_returns)
//!   按 owner 匹配实例 deactivate；
//! - 插件请求 restart：两阶段（先 InsertRemove 收回旧处理器，退回后 deactivate →
//!   重新 activate → InsertAdd 回原槽位，由 [`ensure_all_sent`](Self::ensure_all_sent)
//!   统一补发）。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use yinhe_audio::{AudioCommand, AudioHandle, BuiltinInsert, ClapInsert, InsertTarget};
use yinhe_clap::{ClapProcessor, HostInfo};
use yinhe_mixer::insert_timeout::{INSERT_TIMEOUT_BUDGET, InsertWatchdog};
use yinhe_mixer::{InsertProcessor, MixerParams, PluginFormat};
use yinhe_types::ChannelId;
use yinhe_vst3::Vst3Insert;

use super::plugin_instance::{PluginEntry, PluginInstance};

/// 插件 activate 时声明的最大块长 = 引擎可能请求的块长上限
/// （`yinhe_audio::MAX_ENGINE_BLOCK_FRAMES`，GPU 合成模式实时/导出为 4096）。
/// 必须 ≥ 引擎任何路径的实际块长，否则插件内部小块缓冲会被越界/截断
/// （曾用 512：GPU 模式 4096 的块只有前 512 帧被处理）。
pub(crate) const ACTIVATE_MAX_FRAMES: u32 = yinhe_audio::MAX_ENGINE_BLOCK_FRAMES as u32;

/// 读取隔离块长环境变量；超出激活上限的值忽略（默认关闭）。
fn isolate_frames(var: &str) -> Option<usize> {
    std::env::var(var)
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| (1..=ACTIVATE_MAX_FRAMES as usize).contains(n))
}

/// 单个 insert 槽位的运行时状态。
pub(crate) struct SlotRuntime {
    /// 机架内全局唯一 id（处理器回收匹配用）。
    pub owner: u64,
    /// None = 加载失败占位：槽位保留（与 InsertRef 链顺序对齐），不参与处理。
    pub instance: Option<PluginInstance>,
    /// 与渲染线程处理器共享的旁通标志。
    pub bypass: Arc<AtomicBool>,
    /// 处理器当前在渲染线程（已 InsertAdd 且未退回）。
    pub sent: bool,
    /// 激活失败过：不再每帧重试（用户移除槽位后重加才会再试）。
    pub activate_failed: bool,
    /// 插件原生 GUI 窗口当前打开中（host 自建窗口嵌入插件 view）。
    pub gui_open: bool,
    /// 宿主侧 GUI 窗口（macOS NSWindow）。必须在 `instance` 之后声明：
    /// 字段按声明顺序 drop，instance 的 Drop 先执行 close_gui（插件 view
    /// 从父 view 移除），之后窗口对象才能释放。
    #[cfg(target_os = "macos")]
    pub gui_window: Option<super::gui_window::PluginGuiWindow>,
    /// 已发 InsertRemove，等待处理器退回后 drop 实例。
    pub pending_remove: bool,
    /// 运行期超时熔断（渲染线程写标志，宿主轮询后旁通）。
    pub watchdog: Option<Arc<InsertWatchdog>>,
    /// 隔离宿主不可用（超时/崩溃）：旁通并保留槽位与工程引用，只上报一次。
    pub isolated_unavailable: bool,
    /// 隔离音频宿主（旁路接入阶段：只收发，不混回总线）。
    probe_entry: Option<(PluginEntry, usize)>,
    probe: Option<crate::isolated_insert::probe::Probe>,
    pub isolated: Option<crate::isolated_insert::block_ipc::BlockTransport>,
    /// 最多一个未确认块，后续发送不能覆盖超时起点。
    isolated_pending: Option<(u64, usize, std::time::Instant)>,
    /// 可选的真实进程隔离湿声（替换本进程处理；默认关闭）。
    wet_entry: Option<(PluginEntry, usize)>,
    wet: Option<crate::isolated_insert::wet::WetHandle>,
}

/// 检查单个槽位的隔离宿主；不可用时把 `(target, slot)` 收集起来。
fn check_isolated(
    rt: &mut SlotRuntime,
    target: impl Into<InsertTarget> + Copy,
    slot: usize,
    budget: std::time::Duration,
    marked: &mut Vec<(InsertTarget, usize)>,
) {
    if rt.isolated.is_none()
        && let Some(result) = rt.probe.as_ref().and_then(|p| p.ready())
    {
        match result {
            Ok(t) => rt.isolated = Some(t),
            Err(e) => {
                tracing::warn!("旁路检测启动失败 {e}");
                rt.probe = None;
                return;
            }
        }
    }
    let Some(t) = rt.isolated.as_mut() else {
        return;
    };
    if rt.isolated_unavailable {
        return;
    }
    match t.try_recv() {
        Some(Ok(frame)) => {
            if !rt.isolated_pending.take().is_some_and(|(seq, len, _)| {
                frame.seq == seq && frame.left.len() == len && frame.right.len() == len
            }) {
                marked.push((target.into(), slot));
            }
            return;
        }
        Some(Err(_)) => {
            marked.push((target.into(), slot));
            return;
        }
        None => {}
    }
    let crashed = t.exited();
    let stalled = rt
        .isolated_pending
        .is_some_and(|(_, _, at)| at.elapsed() > budget);
    if !crashed
        && !stalled
        && rt.isolated_pending.is_none()
        && let Some(probe) = &rt.probe
    {
        rt.isolated_pending = probe.pump(t);
    }
    if crashed || stalled {
        marked.push((target.into(), slot));
    }
}

/// 检查单个槽位的隔离湿声宿主：搬运 UI 参数；失败时收集旁通原因。
fn check_wet(
    rt: &mut SlotRuntime,
    target: impl Into<InsertTarget> + Copy,
    slot: usize,
    failed: &mut Vec<(InsertTarget, usize, String)>,
    scratch: &mut Vec<(u32, f64)>,
) {
    let Some(host) = rt.wet.as_mut() else {
        return;
    };
    // 处理器已从引擎退回（拆引擎/两阶段重启）：宿主退出是预期行为，
    // 不能当成故障把槽位旁通掉。
    if !rt.sent {
        return;
    }
    match host.poll() {
        Ok(()) => {
            if !host.ready() || !host.can_forward() {
                // 未就绪或控制队列已满：参数先留在 UI 队列里，下次再搬。
                return;
            }
            if let Some(instance) = rt.instance.as_mut() {
                instance.param_queue().take_into(scratch);
            }
            for &(id, value) in scratch.iter() {
                host.forward_param(id, value);
            }
            scratch.clear();
        }
        Err(reason) => failed.push((target.into(), slot, reason)),
    }
}

/// 一个文档的混音台插件机架。
pub(crate) struct MixerRack {
    /// 通道 → 槽位实例（稀疏；Master 单独存）。
    pub slots: HashMap<ChannelId, Vec<SlotRuntime>>,
    pub master: Vec<SlotRuntime>,
    /// 已发 InsertRemove、等待处理器退回后 deactivate 的孤儿槽位。
    orphan: Vec<SlotRuntime>,
    next_owner: u64,
    /// 最近一次加载/激活失败信息（MIX 界面状态行展示）。
    pub last_error: Option<String>,
    /// 隔离湿声：UI 参数队列搬运的复用缓冲（管理线程，不在音频线程分配）。
    param_scratch: Vec<(u32, f64)>,
}

impl Default for MixerRack {
    fn default() -> Self {
        Self {
            slots: HashMap::new(),
            master: Vec::new(),
            orphan: Vec::new(),
            next_owner: 1,
            last_error: None,
            param_scratch: Vec::new(),
        }
    }
}

/// CLAP 宿主信息；`None` = 编译器版本字符串意外含 NUL（调用方按加载失败处理）。
pub(crate) fn host_info() -> Option<HostInfo> {
    HostInfo::new("yinhe", "yinhe", "", crate::version::version()).ok()
}

/// 插件加载/激活失败（MIX 界面状态行展示）。
pub(crate) struct PluginLoadError(pub String);

/// `MixerRack::locate_slot` 的定位结果。
enum SlotLocation {
    /// 通道删除后等退回的孤儿槽位。
    Orphan(usize),
    /// 常规槽位（目标 + 链内下标）。
    Slot(InsertTarget, usize),
    /// 找不到（引擎已拆除等）。
    NotFound,
}

impl MixerRack {
    fn chain_mut(&mut self, target: impl Into<InsertTarget>) -> &mut Vec<SlotRuntime> {
        match target.into() {
            ChannelId::Master => &mut self.master,
            other => self.slots.entry(other).or_default(),
        }
    }

    pub(crate) fn chain(&self, target: impl Into<InsertTarget>) -> &[SlotRuntime] {
        match target.into() {
            ChannelId::Master => &self.master,
            other => self.slots.get(&other).map(Vec::as_slice).unwrap_or(&[]),
        }
    }

    /// 按槽位取插件实例（参数面板用）。槽位不存在/无实例返回 None。
    pub(crate) fn instance_mut(
        &mut self,
        target: impl Into<InsertTarget>,
        slot: usize,
    ) -> Option<&mut PluginInstance> {
        self.chain_mut(target).get_mut(slot)?.instance.as_mut()
    }

    /// 在链尾加载插件实例（不激活、不发送——发送走 [`ensure_all_sent`]）。
    ///
    /// `state`/`bypassed` 来自工程加载时的 InsertRef；手动添加传 None/false。
    /// 加载/状态恢复失败时槽位以无实例占位保留（与 InsertRef 链顺序对齐，
    /// 保存不丢引用），错误信息写入 `last_error` 并返回 Err。
    #[allow(clippy::too_many_arguments)] // 上下文透传参数，见 AGENTS 约定
    pub fn load_plugin(
        &mut self,
        target: impl Into<InsertTarget>,
        format: PluginFormat,
        plugin_path: &Path,
        plugin_id: &str,
        name: &str,
        state: Option<&[u8]>,
        bypassed: bool,
    ) -> Result<(), PluginLoadError> {
        let entry = PluginEntry {
            format,
            path: plugin_path.to_path_buf(),
            id: plugin_id.to_string(),
            name: name.to_string(),
            vendor: String::new(),
            is_instrument: false,
            is_effect: false,
            error: None,
        };
        let owner = self.next_owner;
        self.next_owner += 1;
        let bypass = Arc::new(AtomicBool::new(bypassed));
        let result = (|| {
            let mut instance = PluginInstance::load(&entry).map_err(PluginLoadError)?;
            if let Some(bytes) = state {
                instance
                    .load_state(bytes)
                    .map_err(|e| PluginLoadError(format!("恢复插件状态失败: {e}")))?;
            }
            Ok::<_, PluginLoadError>(instance)
        })();
        let (instance, error) = match result {
            Ok(inst) => (Some(inst), None),
            Err(e) => (None, Some(e)),
        };
        if let Some(e) = &error {
            self.last_error = Some(e.0.clone());
        }
        let target = target.into();
        let external = format != PluginFormat::Builtin;
        // 湿声优先：同一槽位只允许一种隔离路径。两者都默认关闭。
        let wet_entry = isolate_frames("YIN_ISOLATE_WET_FRAMES")
            .filter(|_| external)
            .map(|n| (entry.clone(), n));
        let probe_entry = if wet_entry.is_some() {
            None
        } else {
            isolate_frames("YIN_ISOLATE_PROBE_FRAMES")
                .filter(|_| external)
                .map(|n| (entry, n))
        };
        self.chain_mut(target).push(SlotRuntime {
            owner,
            instance,
            bypass,
            sent: false,
            activate_failed: false,
            gui_open: false,
            #[cfg(target_os = "macos")]
            gui_window: None,
            pending_remove: false,
            watchdog: Some(InsertWatchdog::new(INSERT_TIMEOUT_BUDGET)),
            isolated_unavailable: false,
            probe_entry,
            probe: None,
            isolated: None,
            isolated_pending: None,
            wet_entry,
            wet: None,
        });
        match error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// 重试加载一个「加载失败占位」槽位（MIX/设备链的重新加载入口）。
    ///
    /// 不改变槽位顺序，也不改工程里的 InsertRef：只把实例补回原下标。
    /// 失败时槽位保持占位并更新 `last_error`。
    #[allow(clippy::too_many_arguments)] // 与 load_plugin 同一组参数
    pub fn retry_slot(
        &mut self,
        target: impl Into<InsertTarget>,
        slot: usize,
        format: PluginFormat,
        plugin_path: &Path,
        plugin_id: &str,
        name: &str,
        state: Option<&[u8]>,
        bypassed: bool,
    ) -> Result<(), PluginLoadError> {
        let target = target.into();
        if self.chain_mut(target).get(slot).is_none() {
            return Err(PluginLoadError("插件槽位不存在".into()));
        }
        let entry = PluginEntry {
            format,
            path: plugin_path.to_path_buf(),
            id: plugin_id.to_string(),
            name: name.to_string(),
            vendor: String::new(),
            is_instrument: false,
            is_effect: false,
            error: None,
        };
        let result = (|| {
            let mut instance = PluginInstance::load(&entry).map_err(PluginLoadError)?;
            if let Some(bytes) = state {
                instance
                    .load_state(bytes)
                    .map_err(|e| PluginLoadError(format!("恢复插件状态失败: {e}")))?;
            }
            Ok::<_, PluginLoadError>(instance)
        })();
        match result {
            Ok(instance) => {
                let rt = &mut self.chain_mut(target)[slot];
                let wet_frames = rt.wet_entry.as_ref().map(|(_, frames)| *frames);
                let probe_frames = rt.probe_entry.as_ref().map(|(_, frames)| *frames);
                if let Some(frames) = wet_frames {
                    rt.wet_entry = Some((entry.clone(), frames));
                }
                if let Some(frames) = probe_frames {
                    rt.probe_entry = Some((entry.clone(), frames));
                }
                rt.instance = Some(instance);
                rt.sent = false;
                rt.activate_failed = false;
                rt.isolated_unavailable = false;
                rt.probe = None;
                rt.isolated = None;
                rt.isolated_pending = None;
                rt.wet = None;
                rt.bypass.store(bypassed, Ordering::Relaxed);
                Ok(())
            }
            Err(e) => {
                self.chain_mut(target)[slot].instance = None;
                self.last_error = Some(e.0.clone());
                Err(e)
            }
        }
    }

    /// 重新定位：把新插件加载进指定槽位（只允许替换占位槽）。
    ///
    /// 已有实例的槽位拒绝替换（实例可能正被渲染线程使用），要先移除再加。
    #[allow(clippy::too_many_arguments)] // 与 load_plugin 同一组参数
    pub fn relocate_slot(
        &mut self,
        target: impl Into<InsertTarget>,
        slot: usize,
        format: PluginFormat,
        plugin_path: &Path,
        plugin_id: &str,
        name: &str,
        bypassed: bool,
    ) -> Result<(), PluginLoadError> {
        let target = target.into();
        let Some(rt) = self.chain_mut(target).get(slot) else {
            return Err(PluginLoadError("插件槽位不存在".into()));
        };
        if rt.instance.is_some() {
            return Err(PluginLoadError("该槽位已有实例：请先移除再重新添加".into()));
        }
        let entry = PluginEntry {
            format,
            path: plugin_path.to_path_buf(),
            id: plugin_id.to_string(),
            name: name.to_string(),
            vendor: String::new(),
            is_instrument: false,
            is_effect: false,
            error: None,
        };
        match PluginInstance::load(&entry).map_err(PluginLoadError) {
            Ok(instance) => {
                let rt = &mut self.chain_mut(target)[slot];
                let wet_frames = rt.wet_entry.as_ref().map(|(_, frames)| *frames);
                let probe_frames = rt.probe_entry.as_ref().map(|(_, frames)| *frames);
                if let Some(frames) = wet_frames {
                    rt.wet_entry = Some((entry.clone(), frames));
                }
                if let Some(frames) = probe_frames {
                    rt.probe_entry = Some((entry.clone(), frames));
                }
                rt.instance = Some(instance);
                rt.sent = false;
                rt.activate_failed = false;
                rt.isolated_unavailable = false;
                rt.probe = None;
                rt.isolated = None;
                rt.isolated_pending = None;
                rt.wet = None;
                rt.bypass.store(bypassed, Ordering::Relaxed);
                Ok(())
            }
            Err(e) => {
                self.last_error = Some(e.0.clone());
                Err(e)
            }
        }
    }

    /// 给槽位挂上隔离音频宿主（旁路阶段只验证收发）。
    #[cfg(test)]
    pub fn attach_isolated(
        &mut self,
        target: impl Into<InsertTarget>,
        slot: usize,
        transport: crate::isolated_insert::block_ipc::BlockTransport,
    ) -> bool {
        let Some(rt) = self.chain_mut(target).get_mut(slot) else {
            return false;
        };
        if let Some(old) = rt.isolated.take() {
            old.shutdown();
        }
        rt.isolated = Some(transport);
        rt.isolated_pending = None;
        rt.isolated_unavailable = false;
        true
    }

    /// 测试直接注入一块，不需要启动音频设备。
    #[cfg(test)]
    pub fn send_isolated_block(
        &mut self,
        target: impl Into<InsertTarget>,
        slot: usize,
        seq: u64,
        left: &[f32],
        right: &[f32],
    ) {
        let Some(rt) = self.chain_mut(target).get_mut(slot) else {
            return;
        };
        if rt.isolated_unavailable || rt.isolated_pending.is_some() {
            return;
        }
        let Some(t) = rt.isolated.as_mut() else {
            return;
        };
        if t.send(seq, left, right).is_ok() {
            rt.isolated_pending = Some((seq, left.len(), std::time::Instant::now()));
        }
    }

    /// 轮询隔离宿主：收到帧即健康；崩溃（进程退出）或超预算未回块 → 标记不可用。
    ///
    /// 返回本次新标记的槽位数（调用方据此只弹一次通知）。
    pub fn poll_isolated(&mut self, budget: std::time::Duration) -> usize {
        let mut marked = Vec::new();
        let mut failed = Vec::new();
        let mut scratch = std::mem::take(&mut self.param_scratch);
        for (channel, chain) in self.slots.iter_mut() {
            for (slot, rt) in chain.iter_mut().enumerate() {
                check_isolated(rt, *channel, slot, budget, &mut marked);
                check_wet(rt, *channel, slot, &mut failed, &mut scratch);
            }
        }
        for (slot, rt) in self.master.iter_mut().enumerate() {
            check_isolated(rt, InsertTarget::Master, slot, budget, &mut marked);
            check_wet(rt, InsertTarget::Master, slot, &mut failed, &mut scratch);
        }
        self.param_scratch = scratch;
        let mut count = 0usize;
        for (target, slot) in marked {
            if self.mark_isolated_unavailable(target, slot, "隔离宿主超时或崩溃，已旁通".into())
            {
                count += 1;
            }
        }
        for (target, slot, reason) in failed {
            if self.mark_isolated_unavailable(target, slot, reason) {
                count += 1;
            }
        }
        count
    }

    /// 标记槽位「隔离不可用」：旁通、记录原因，槽位与工程 InsertRef 都不动。
    ///
    /// 返回 true 表示本次首次标记（调用方据此只弹一次通知）；重复标记返回 false。
    pub fn mark_isolated_unavailable(
        &mut self,
        target: impl Into<InsertTarget>,
        slot: usize,
        reason: String,
    ) -> bool {
        let target = target.into();
        let Some(rt) = self.chain_mut(target).get_mut(slot) else {
            return false;
        };
        if rt.isolated_unavailable {
            return false;
        }
        rt.isolated_unavailable = true;
        rt.probe = None;
        rt.isolated_pending = None;
        // 管理线程负责结束挂死的宿主，避免它在旁通后继续占用资源。
        rt.isolated = None;
        rt.wet = None;
        rt.bypass.store(true, Ordering::Relaxed);
        self.last_error = Some(reason);
        true
    }

    /// 轮询运行期插件超时：取到超时的槽位自动旁通（音频继续），返回本次数量。
    ///
    /// 不动工程引用：InsertRef 仍在 MixerParams 里，用户可移除槽位或重装插件。
    pub fn poll_plugin_timeouts(&mut self) -> usize {
        let mut tripped = Vec::new();
        for (channel, chain) in self.slots.iter_mut() {
            for (slot, rt) in chain.iter_mut().enumerate() {
                if rt.watchdog.as_ref().is_some_and(|w| w.take_tripped()) {
                    tripped.push((*channel, slot));
                }
            }
        }
        for (slot, rt) in self.master.iter_mut().enumerate() {
            if rt.watchdog.as_ref().is_some_and(|w| w.take_tripped()) {
                tripped.push((InsertTarget::Master, slot));
            }
        }
        let mut marked = 0usize;
        for (target, slot) in tripped {
            if self.mark_isolated_unavailable(target, slot, "插件处理超时，已自动旁通".into())
            {
                marked += 1;
            }
        }
        marked
    }

    /// 激活槽位并发送 InsertAdd。
    fn activate_slot(
        &mut self,
        target: impl Into<InsertTarget>,
        slot: usize,
        handle: &AudioHandle,
        sample_rate: u32,
    ) -> Result<(), PluginLoadError> {
        let target = target.into();
        // 先取槽位共享句柄，再单独拿实例，避免同时借用 self。
        let (owner, bypass, watchdog) = {
            let rt = &mut self.chain_mut(target)[slot];
            let watchdog = rt
                .watchdog
                .clone()
                .unwrap_or_else(|| InsertWatchdog::new(INSERT_TIMEOUT_BUDGET));
            (rt.owner, Arc::clone(&rt.bypass), watchdog)
        };
        let rt = &mut self.chain_mut(target)[slot];
        let Some(instance) = rt.instance.as_mut() else {
            return Ok(()); // 加载失败占位槽位：跳过激活
        };
        let processor: Box<dyn InsertProcessor> = match instance {
            PluginInstance::Clap(inst) => {
                let p = inst
                    .activate(sample_rate as f64, ACTIVATE_MAX_FRAMES)
                    .map_err(|e| PluginLoadError(format!("激活插件失败: {e}")))?;
                Box::new(ClapInsert::new(
                    p,
                    Arc::clone(&bypass),
                    owner,
                    Arc::clone(&watchdog),
                ))
            }
            PluginInstance::Vst3 { instance, .. } => {
                let p = instance
                    .activate_audio(sample_rate as f64, ACTIVATE_MAX_FRAMES)
                    .map_err(|e| PluginLoadError(format!("激活 VST3 插件失败: {e}")))?;
                Box::new(Vst3Insert::new(p, Arc::clone(&watchdog)))
            }
            PluginInstance::Builtin { kind, queue } => {
                let p = kind.build(sample_rate);
                Box::new(BuiltinInsert::new(
                    p,
                    Arc::clone(&bypass),
                    owner,
                    Arc::clone(queue),
                ))
            }
        };
        let mut wet_active = false;
        let processor = if let Some((entry, frames)) = &rt.wet_entry
            && !rt.isolated_unavailable
        {
            // 工程状态在子进程激活前恢复；本进程镜像不再处理音频。
            let state = rt
                .instance
                .as_mut()
                .and_then(|instance| instance.save_state());
            let (tap, wet_host) = crate::isolated_insert::wet::wrap(
                processor,
                entry,
                sample_rate,
                *frames,
                state,
                Arc::clone(&rt.bypass),
            );
            rt.wet = Some(wet_host);
            rt.probe = None;
            rt.isolated = None;
            rt.isolated_pending = None;
            wet_active = true;
            tracing::info!("隔离湿声已启用: {target:?} 槽位 {slot}，{frames} 帧");
            tap
        } else if let Some((entry, frames)) = &rt.probe_entry
            && !rt.isolated_unavailable
        {
            let (tap, probe) =
                crate::isolated_insert::probe::wrap(processor, entry, sample_rate, *frames);
            rt.probe = Some(probe);
            rt.isolated = None;
            rt.isolated_pending = None;
            tap
        } else {
            processor
        };
        handle.send(AudioCommand::InsertAdd {
            target,
            slot,
            processor,
        });
        rt.sent = true;
        if wet_active {
            // 湿声多出两块延迟：让引擎重算 PDC。
            handle.send(AudioCommand::RefreshLatency);
        }
        Ok(())
    }

    /// 引擎（重）spawn / restart 退回后：补发所有「有实例但未在渲染线程」的槽位。
    pub fn ensure_all_sent(&mut self, handle: &AudioHandle, sample_rate: u32) {
        let mut targets: Vec<(InsertTarget, usize)> = Vec::new();
        for (target, chain) in &self.slots {
            for (slot, rt) in chain.iter().enumerate() {
                if !rt.sent && !rt.pending_remove && !rt.activate_failed {
                    targets.push((*target, slot));
                }
            }
        }
        for (slot, rt) in self.master.iter().enumerate() {
            if !rt.sent && !rt.pending_remove && !rt.activate_failed {
                targets.push((ChannelId::Master, slot));
            }
        }
        for (target, slot) in targets {
            if let Err(e) = self.activate_slot(target, slot, handle, sample_rate) {
                self.last_error = Some(e.0);
                self.chain_mut(target)[slot].activate_failed = true;
            }
        }
    }

    /// 机架内是否没有任何插件处理器（引擎侧没有本机架装过的插件）。
    ///
    /// 跨文档复用引擎的前提之一：旧文档有插件时引擎内部残留 insert，
    /// 直接复用会与新文档的机架状态错位，必须走重建。
    pub(crate) fn is_plugin_free(&self) -> bool {
        fn clean(chain: &[SlotRuntime]) -> bool {
            chain.iter().all(|rt| rt.instance.is_none() && !rt.sent)
        }
        self.slots.values().all(|v| clean(v))
            && clean(&self.master)
            && self
                .orphan
                .iter()
                .all(|rt| rt.instance.is_none() && !rt.sent)
    }

    /// 引擎侧是否没有本机架安装的处理器（parked 实例不算）。
    pub(crate) fn is_engine_clean(&self) -> bool {
        fn clean(chain: &[SlotRuntime]) -> bool {
            chain.iter().all(|rt| !rt.sent)
        }
        self.slots.values().all(|v| clean(v)) && clean(&self.master) && clean(&self.orphan)
    }

    /// 关闭全部插件原生窗口（切工作区 / 拆引擎前调用）。
    pub(crate) fn close_all_gui(&mut self) {
        fn close(chain: &mut [SlotRuntime]) {
            for rt in chain {
                if rt.gui_open {
                    close_plugin_view(rt);
                    #[cfg(target_os = "macos")]
                    {
                        rt.gui_window = None;
                    }
                    rt.gui_open = false;
                }
            }
        }
        for chain in self.slots.values_mut() {
            close(chain);
        }
        close(&mut self.master);
        close(&mut self.orphan);
    }

    /// 主动收回全部已安装的 insert 处理器（不删除槽位/实例）。
    ///
    /// 渲染线程退回后 `on_returns` 置 `sent = false`，槽位保留以便切回
    /// DAW 时由 `ensure_all_sent` 重新安装。
    pub(crate) fn deactivate_all(&mut self, handle: &AudioHandle) {
        for (target, chain) in &self.slots {
            for (slot, rt) in chain.iter().enumerate() {
                if rt.sent {
                    handle.send(AudioCommand::InsertRemove {
                        target: *target,
                        slot,
                    });
                }
            }
        }
        for (slot, rt) in self.master.iter().enumerate() {
            if rt.sent {
                handle.send(AudioCommand::InsertRemove {
                    target: ChannelId::Master,
                    slot,
                });
            }
        }
    }

    /// 插件 GUI 状态轮询：插件主动关窗 / 用户关宿主窗口 / 尺寸请求 / 主题同步。
    #[cfg(target_os = "macos")]
    fn poll_gui(rt: &mut SlotRuntime) {
        if !rt.gui_open {
            return;
        }
        if !super::gui_window::poll_plugin_gui(rt.instance.as_mut(), &mut rt.gui_window) {
            // 用户点了宿主窗口的关闭按钮（或插件侧断开）：关闭插件 GUI 并清窗口。
            close_plugin_view(rt);
            rt.gui_window = None;
            rt.gui_open = false;
        }
    }

    /// 非 macOS：GUI 未实现，无轮询。
    #[cfg(not(target_os = "macos"))]
    fn poll_gui(_rt: &mut SlotRuntime) {}

    /// 移除槽位（MIX 界面 ✕）：发 InsertRemove 并把槽位标记为待回收
    /// （处理器退回后 drop 实例）；处理器从未进引擎时直接 drop。
    pub fn remove_slot(
        &mut self,
        target: impl Into<InsertTarget>,
        slot: usize,
        handle: Option<&AudioHandle>,
    ) {
        let target = target.into();
        if slot >= self.chain(target).len() {
            return;
        }
        if self.chain(target)[slot].sent {
            if let Some(h) = handle {
                h.send(AudioCommand::InsertRemove { target, slot });
            }
            self.chain_mut(target)[slot].pending_remove = true;
        } else {
            self.chain_mut(target).remove(slot);
        }
    }

    /// 切换旁通：只动共享原子（渲染线程下一块生效）；持久化层由调用方写。
    pub fn set_bypass(&mut self, target: impl Into<InsertTarget>, slot: usize, bypassed: bool) {
        if let Some(rt) = self.chain_mut(target).get_mut(slot) {
            rt.bypass.store(bypassed, Ordering::Relaxed);
        }
    }

    /// 打开/关闭插件原生界面（host 自建窗口 + 插件 view 嵌入）。
    /// CLAP / VST3 共用宿主 NSWindow。
    #[cfg(target_os = "macos")]
    pub fn toggle_gui(
        &mut self,
        target: impl Into<InsertTarget>,
        slot: usize,
    ) -> Result<bool, PluginLoadError> {
        let Some(rt) = self.chain_mut(target).get_mut(slot) else {
            return Ok(false);
        };
        if rt.instance.is_none() {
            tracing::warn!("打开插件界面失败: 槽位无实例（插件未加载成功）");
            return Err(PluginLoadError("插件未加载成功，无法打开界面".into()));
        }
        // 关闭：先让插件 view 脱离父 view，再释放窗口对象。
        if rt.gui_open {
            close_plugin_view(rt);
            rt.gui_window = None;
            rt.gui_open = false;
            return Ok(false);
        }
        // 打开：创建插件 view + 宿主窗口 + 嵌入。
        // resizable = 插件能力（CLAP can_resize / VST3 canResize）：不支持时
        // 窗口去掉缩放样式，避免拖大后插件 GUI 不跟随、露出空白背景。
        let (name, size_result, resizable): (String, Result<(u32, u32), String>, bool) =
            match rt.instance.as_mut() {
                Some(PluginInstance::Clap(inst)) => {
                    let result = inst.create_gui().map_err(|e| format!("{e}"));
                    let can_resize = result.is_ok() && inst.gui_can_resize();
                    (inst.info().name.clone(), result, can_resize)
                }
                Some(PluginInstance::Vst3 { instance, name, .. }) => {
                    let result = instance.create_view().map_err(|e| format!("{e}"));
                    let can_resize = result.is_ok() && instance.view_can_resize();
                    (name.clone(), result, can_resize)
                }
                Some(PluginInstance::Builtin { kind, .. }) => {
                    return Err(PluginLoadError(format!(
                        "内置效果器 {} 没有原生界面（参数由 CC 控制）",
                        kind.name()
                    )));
                }
                None => return Err(PluginLoadError("插件未加载成功，无法打开界面".into())),
            };
        let (w, h) = size_result.map_err(|e| {
            tracing::warn!("插件界面创建失败 ({name}): {e}");
            PluginLoadError(e)
        })?;
        tracing::info!("插件界面创建中: {name} {w}x{h} resizable={resizable}");
        let Some(win) = super::gui_window::PluginGuiWindow::new(&name, w, h, resizable) else {
            close_plugin_view(rt);
            tracing::warn!("插件窗口创建失败: {name}");
            return Err(PluginLoadError("创建插件窗口失败".into()));
        };
        let attach_result: Result<(), String> = match rt.instance.as_mut() {
            Some(PluginInstance::Clap(inst)) => inst
                .attach_and_show_gui(win.view_ptr())
                .map_err(|e| format!("{e}")),
            Some(PluginInstance::Vst3 { instance, .. }) => unsafe {
                instance
                    .attach_view(win.view_ptr())
                    .map_err(|e| format!("{e}"))
            },
            Some(PluginInstance::Builtin { .. }) => Err("内置效果器没有原生界面".into()),
            None => Err("实例丢失".into()),
        };
        if let Err(e) = attach_result {
            close_plugin_view(rt);
            tracing::warn!("插件界面嵌入失败 ({name}): {e}");
            return Err(PluginLoadError(e));
        }
        win.show();
        tracing::info!("插件界面已显示: {name}");
        rt.gui_window = Some(win);
        rt.gui_open = true;
        Ok(true)
    }

    /// 非 macOS：原生 GUI 尚未实现。
    #[cfg(not(target_os = "macos"))]
    pub fn toggle_gui(
        &mut self,
        _target: impl Into<InsertTarget>,
        _slot: usize,
    ) -> Result<bool, PluginLoadError> {
        Err(PluginLoadError("当前平台暂不支持插件界面".into()))
    }

    /// 删除某通道的机架链（关闭 per-track 模式 / AP 删除时）。
    fn remove_chain(&mut self, target: ChannelId, handle: Option<&AudioHandle>) {
        if let Some(chain) = self.slots.remove(&target) {
            for (slot, rt) in chain.into_iter().enumerate() {
                if rt.sent {
                    if let Some(h) = handle {
                        h.send(AudioCommand::InsertRemove { target, slot });
                    }
                    self.orphan.push(rt);
                }
            }
        }
    }

    /// 为 MixerParams 里新增的每轨 LC 建机架链并加载持久化 insert。
    pub fn ensure_track_lc_chains(&mut self, mixer: &MixerParams) {
        for node in mixer.nodes() {
            let yinhe_types::ChannelId::Lc(lc) = node.id else {
                continue;
            };
            if !matches!(node.source, yinhe_types::ChannelSource::Track(_)) {
                continue;
            }
            let target = ChannelId::Lc(lc);
            if self.slots.contains_key(&target) {
                continue;
            }
            self.slots.insert(target, Vec::new());
            for r in &node.inserts {
                let _ = self.load_plugin(
                    target,
                    r.format,
                    &r.plugin_path,
                    &r.plugin_id,
                    &r.name,
                    r.state.as_deref(),
                    r.bypassed,
                );
            }
        }
    }

    /// 清理已不存在的通道机架链（删除轨道 / 关闭 per-track / 删除 AP 后）。
    pub fn retain_channels(&mut self, valid: &HashSet<ChannelId>, handle: Option<&AudioHandle>) {
        let stale: Vec<ChannelId> = self
            .slots
            .keys()
            .copied()
            .filter(|id| !valid.contains(id))
            .collect();
        for target in stale {
            self.remove_chain(target, handle);
        }
    }

    /// 处理渲染线程退回的处理器：downcast → 按 owner 匹配 → deactivate。
    /// 引擎 teardown 时会把全部 insert 退回，这里统一回收；回收后
    /// `sent = false`，由 `ensure_all_sent` 在新引擎上补发。
    pub fn on_returns(&mut self, returned: Vec<Box<dyn InsertProcessor>>) {
        for boxed in returned {
            let any = boxed.into_any();
            match any.downcast::<ClapInsert>() {
                Ok(insert) => {
                    let (processor, _bypass, owner) = insert.into_parts();
                    self.return_processor(owner, processor);
                }
                Err(any) => match any.downcast::<Vst3Insert>() {
                    Ok(insert) => {
                        // VST3：处理器独占，stop()（关激活）后直接释放。
                        let processor = insert.into_processor();
                        processor.stop();
                    }
                    Err(any) => match any.downcast::<BuiltinInsert>() {
                        Ok(insert) => {
                            // 内置效果器：处理器直接释放，只需按 owner 复位槽位。
                            let (_processor, _bypass, owner) = insert.into_parts();
                            self.return_builtin(owner);
                        }
                        Err(_) => tracing::warn!("退回的 insert 处理器类型未知，丢弃"),
                    },
                },
            }
        }
    }

    /// 按 owner 定位槽位（孤儿槽位优先）。
    fn locate_slot(&self, owner: u64) -> SlotLocation {
        if let Some(idx) = self.orphan.iter().position(|rt| rt.owner == owner) {
            return SlotLocation::Orphan(idx);
        }
        for (target, chain) in &self.slots {
            if let Some(slot) = chain.iter().position(|rt| rt.owner == owner) {
                return SlotLocation::Slot(*target, slot);
            }
        }
        if let Some(slot) = self.master.iter().position(|rt| rt.owner == owner) {
            return SlotLocation::Slot(ChannelId::Master, slot);
        }
        SlotLocation::NotFound
    }

    fn return_processor(&mut self, owner: u64, processor: ClapProcessor) {
        match self.locate_slot(owner) {
            // 孤儿槽位（通道删除后等退回）：deactivate 后释放。
            SlotLocation::Orphan(idx) => {
                let mut rt = self.orphan.remove(idx);
                if let Some(PluginInstance::Clap(instance)) = rt.instance.as_mut() {
                    instance.deactivate(processor);
                }
            }
            SlotLocation::Slot(target, slot) => {
                {
                    let rt = &mut self.chain_mut(target)[slot];
                    if let Some(PluginInstance::Clap(instance)) = rt.instance.as_mut() {
                        instance.deactivate(processor);
                    } else {
                        tracing::warn!(
                            "owner={owner} 的槽位无 CLAP 实例，处理器无法 deactivate，丢弃"
                        );
                    }
                    rt.sent = false;
                    rt.wet = None;
                    rt.probe = None;
                }
                if self.chain(target)[slot].pending_remove {
                    self.chain_mut(target).remove(slot);
                }
            }
            SlotLocation::NotFound => {
                tracing::warn!("退回的处理器 owner={owner} 找不到槽位，丢弃");
            }
        }
    }

    /// 内置效果器处理器退回：无 deactivate 需求，仅复位槽位。
    fn return_builtin(&mut self, owner: u64) {
        match self.locate_slot(owner) {
            SlotLocation::Orphan(idx) => {
                self.orphan.remove(idx);
            }
            SlotLocation::Slot(target, slot) => {
                self.chain_mut(target)[slot].sent = false;
                if self.chain(target)[slot].pending_remove {
                    self.chain_mut(target).remove(slot);
                }
            }
            SlotLocation::NotFound => {
                tracing::warn!("退回的内置效果器 owner={owner} 找不到槽位，丢弃");
            }
        }
    }

    /// 每帧轮询插件反向请求（CLAP/VST3 统一）：
    /// - restart / I/O 变化 → 走两阶段回收（先 InsertRemove，退回后由
    ///   ensure_all_sent 重新激活补发）；
    /// - 参数重扫 → 实例内暂存，参数面板刷新时消费；
    /// - 延迟变化 → CLAP 在此重查共享值，然后通知引擎重算 PDC。
    ///
    /// 轮询不看 `sent`（未发送实例的 rescan/latency 也要消费，否则标志永久
    /// 挂起）；restart 仅在 `sent` 时走回收（未发送的由 ensure_all_sent 激活）。
    pub fn poll_requests(&mut self, handle: Option<&AudioHandle>) {
        let mut restarts: Vec<(InsertTarget, usize)> = Vec::new();
        let mut latency_changed = false;
        for (target, chain) in self.slots.iter_mut() {
            for (slot, rt) in chain.iter_mut().enumerate() {
                if rt.pending_remove {
                    continue;
                }
                Self::poll_gui(rt);
                let Some(instance) = rt.instance.as_mut() else {
                    continue;
                };
                let requests = instance.poll_requests();
                if requests.latency_changed {
                    latency_changed = true;
                }
                if requests.restart && rt.sent {
                    restarts.push((*target, slot));
                }
            }
        }
        for (target, chain) in self.slots.iter_mut() {
            for (slot, rt) in chain.iter_mut().enumerate() {
                if rt.pending_remove {
                    continue;
                }
                Self::poll_gui(rt);
                let Some(instance) = rt.instance.as_mut() else {
                    continue;
                };
                let requests = instance.poll_requests();
                if requests.latency_changed {
                    latency_changed = true;
                }
                if requests.restart && rt.sent {
                    restarts.push((*target, slot));
                }
            }
        }
        for (slot, rt) in self.master.iter_mut().enumerate() {
            if rt.pending_remove {
                continue;
            }
            Self::poll_gui(rt);
            let Some(instance) = rt.instance.as_mut() else {
                continue;
            };
            let requests = instance.poll_requests();
            if requests.latency_changed {
                latency_changed = true;
            }
            if requests.restart && rt.sent {
                restarts.push((InsertTarget::Master, slot));
            }
        }
        if let Some(h) = handle {
            for (target, slot) in restarts {
                h.send(AudioCommand::InsertRemove { target, slot });
            }
            if latency_changed {
                h.send(AudioCommand::RefreshLatency);
            }
        }
    }

    /// 保存前把实例状态写回持久化层（InsertRef.state / bypassed）。
    /// pending_remove 槽位跳过（其 InsertRef 已在移除时先删，保持两边顺序对齐）。
    pub fn sync_states_to(&mut self, mixer: &mut MixerParams) {
        for (target, chain) in self.slots.iter_mut() {
            if let Some(refs) = mixer.node_inserts_mut(*target) {
                sync_chain(chain.iter_mut(), refs.iter_mut());
            }
        }
        sync_chain(self.master.iter_mut(), mixer.master.inserts.iter_mut());
    }
}

/// 关闭槽位当前插件的原生 view（CLAP/VST3 分派）；非 macOS 无原生 GUI，空操作。
pub(crate) fn close_plugin_view(rt: &mut SlotRuntime) {
    #[cfg(target_os = "macos")]
    match rt.instance.as_mut() {
        Some(PluginInstance::Clap(inst)) => inst.close_gui(),
        Some(PluginInstance::Vst3 { instance, .. }) => instance.close_view(),
        Some(PluginInstance::Builtin { .. }) | None => {}
    }
    #[cfg(not(target_os = "macos"))]
    let _ = rt;
}

pub(crate) fn sync_chain<'a>(
    chain: impl Iterator<Item = &'a mut SlotRuntime>,
    refs: impl Iterator<Item = &'a mut yinhe_mixer::InsertRef>,
) {
    let mut slots = chain.filter(|rt| !rt.pending_remove);
    for insert_ref in refs {
        let Some(rt) = slots.next() else { break };
        insert_ref.bypassed = rt.bypass.load(Ordering::Relaxed);
        // 隔离湿声：子进程才是真正处理音频的实例，保存时向它要状态；
        // 拿不到就保留旧 state，不用本进程的过期镜像覆盖工程。
        if rt.wet_entry.is_some() && rt.wet.is_none() {
            // 曾配置隔离但宿主未就绪/已降级：本进程镜像不可信，保留旧 state。
            continue;
        }
        if let Some(host) = rt.wet.as_mut() {
            if let Some(bytes) = host.save_state() {
                if bytes.is_empty() {
                    insert_ref.state = None;
                } else {
                    if let Some(instance) = rt.instance.as_mut() {
                        let _ = instance.load_state(&bytes);
                    }
                    insert_ref.state = Some(bytes);
                }
            }
            continue;
        }
        // 加载失败的占位槽位无实例：保留工程里的旧 state。
        let Some(instance) = rt.instance.as_mut() else {
            continue;
        };
        // 无状态扩展/失败时返回 None，保留旧 state。
        if let Some(bytes) = instance.save_state() {
            insert_ref.state = Some(bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 加载失败留下占位槽位；重试仍失败时槽位数量与顺序不变，错误可展示。
    #[test]
    fn failed_load_and_retry_keep_slot_placeholder() {
        let mut rack = MixerRack::default();
        let target = InsertTarget::Master;
        let bad = Path::new("/nonexistent/yinhe-test-plugin.clap");

        assert!(
            rack.load_plugin(
                target,
                PluginFormat::Clap,
                bad,
                "missing-id",
                "Missing Plugin",
                None,
                false,
            )
            .is_err(),
            "不存在的插件应加载失败"
        );
        assert_eq!(rack.chain(target).len(), 1, "失败也要保留槽位占位");
        assert!(rack.chain(target)[0].instance.is_none());

        assert!(
            rack.retry_slot(
                target,
                0,
                PluginFormat::Clap,
                bad,
                "missing-id",
                "Missing Plugin",
                None,
                false,
            )
            .is_err()
        );
        assert_eq!(rack.chain(target).len(), 1, "重试失败不得增删槽位");
        assert!(rack.chain(target)[0].instance.is_none());
        assert!(rack.last_error.is_some(), "错误应留给 MIX 状态行展示");
    }

    /// 重新定位只允许替换占位槽：越界/已有实例都拒绝；失败不改槽位状态。
    #[test]
    fn relocate_slot_requires_placeholder() {
        let mut rack = MixerRack::default();
        let target = InsertTarget::Master;
        let bad = Path::new("/nonexistent/yinhe-test-plugin2.clap");

        // 越界
        assert!(
            rack.relocate_slot(target, 0, PluginFormat::Clap, bad, "x", "X", false)
                .is_err()
        );

        // 建一个失败占位槽
        assert!(
            rack.load_plugin(target, PluginFormat::Clap, bad, "x", "X", None, true)
                .is_err()
        );
        assert_eq!(rack.chain(target).len(), 1);

        // 占位槽 + 新文件仍加载失败：槽位数量不变，实例仍为空，错误被记录
        assert!(
            rack.relocate_slot(target, 0, PluginFormat::Vst3, bad, "y", "Y", false)
                .is_err()
        );
        assert_eq!(rack.chain(target).len(), 1);
        assert!(rack.chain(target)[0].instance.is_none());
        assert!(rack.last_error.is_some());
    }

    /// 运行期超时：轮询到后自动旁通、只上报一次；槽位与工程引用都不删。
    #[test]
    fn plugin_timeout_bypasses_slot_without_removing_it() {
        let mut rack = MixerRack::default();
        let target = InsertTarget::Master;
        let bad = Path::new("/nonexistent/yinhe-test-plugin3.clap");
        assert!(
            rack.load_plugin(target, PluginFormat::Clap, bad, "x", "X", None, false)
                .is_err()
        );
        let slot = &rack.chain(target)[0];
        let watchdog = slot.watchdog.as_ref().expect("槽位应带超时熔断");
        watchdog.measure(std::time::Duration::from_millis(500));

        assert_eq!(rack.poll_plugin_timeouts(), 1, "首次轮询应旁通一个槽位");
        let slot = &rack.chain(target)[0];
        assert!(slot.bypass.load(Ordering::Relaxed), "超时槽位应被旁通");
        assert!(rack.last_error.is_some(), "错误留给状态行展示");
        assert_eq!(rack.chain(target).len(), 1, "槽位保留（工程引用不动）");

        assert_eq!(rack.poll_plugin_timeouts(), 0, "一次性上报，不刷屏");
    }

    /// VST3 槽位同样接入超时熔断：旁通、只上报一次、槽位保留。
    #[test]
    fn vst3_slot_timeout_is_also_bypassed() {
        let mut rack = MixerRack::default();
        let target = InsertTarget::Master;
        let bad = Path::new("/nonexistent/yinhe-test-plugin4.vst3");
        assert!(
            rack.load_plugin(target, PluginFormat::Vst3, bad, "x", "X", None, false)
                .is_err()
        );
        rack.chain(target)[0]
            .watchdog
            .as_ref()
            .expect("VST3 槽位应带超时熔断")
            .measure(std::time::Duration::from_millis(500));

        assert_eq!(rack.poll_plugin_timeouts(), 1);
        assert!(rack.chain(target)[0].bypass.load(Ordering::Relaxed));
        assert_eq!(rack.chain(target).len(), 1, "槽位保留");
        assert_eq!(rack.poll_plugin_timeouts(), 0);
    }

    fn sh(body: &str) -> std::process::Command {
        let mut c = std::process::Command::new("/bin/sh");
        c.arg("-c").arg(body);
        c
    }

    fn isolated_slot() -> (MixerRack, InsertTarget) {
        let mut rack = MixerRack::default();
        let target = InsertTarget::Master;
        let bad = Path::new("/nonexistent/yinhe-isolated.clap");
        assert!(
            rack.load_plugin(target, PluginFormat::Clap, bad, "x", "X", None, false)
                .is_err()
        );
        (rack, target)
    }

    #[test]
    fn isolated_host_healthy_keeps_slot() {
        let (mut rack, target) = isolated_slot();
        let t = crate::isolated_insert::block_ipc::BlockTransport::spawn(sh("exec cat")).unwrap();
        assert!(rack.attach_isolated(target, 0, t));
        rack.send_isolated_block(target, 0, 0, &[0.5], &[0.5]);
        // 等回块被后台线程读到。
        for _ in 0..50 {
            assert_eq!(rack.poll_isolated(std::time::Duration::from_secs(1)), 0);
            if rack.chain(target)[0].isolated_pending.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(rack.poll_isolated(std::time::Duration::from_secs(1)), 0);
        assert!(rack.chain(target)[0].isolated_pending.is_none());
        assert!(!rack.chain(target)[0].isolated_unavailable);
        assert!(!rack.chain(target)[0].bypass.load(Ordering::Relaxed));
    }

    #[test]
    fn isolated_host_timeout_marks_and_bypasses() {
        let (mut rack, target) = isolated_slot();
        let t = crate::isolated_insert::block_ipc::BlockTransport::spawn(sh("sleep 30")).unwrap();
        assert!(rack.attach_isolated(target, 0, t));
        rack.send_isolated_block(target, 0, 0, &[0.0; 8], &[0.0; 8]);
        std::thread::sleep(std::time::Duration::from_millis(150));
        rack.send_isolated_block(target, 0, 1, &[0.0; 8], &[0.0; 8]);
        assert_eq!(rack.poll_isolated(std::time::Duration::from_millis(100)), 1);
        assert!(rack.chain(target)[0].isolated_unavailable);
        assert!(rack.chain(target)[0].bypass.load(Ordering::Relaxed));
        assert_eq!(rack.chain(target).len(), 1, "槽位保留");
    }

    #[test]
    fn isolated_host_crash_marks_and_bypasses() {
        let (mut rack, target) = isolated_slot();
        let t = crate::isolated_insert::block_ipc::BlockTransport::spawn(sh("exit 3")).unwrap();
        assert!(rack.attach_isolated(target, 0, t));
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(rack.poll_isolated(std::time::Duration::from_secs(5)), 1);
        assert!(rack.chain(target)[0].isolated_unavailable);
        assert!(rack.chain(target)[0].bypass.load(Ordering::Relaxed));
    }

    /// 隔离湿声配置后若宿主未就绪/已降级，保存工程不得用本进程过期镜像覆盖旧 state。
    #[test]
    fn wet_state_keeps_old_bytes_when_host_missing() {
        let (mut rack, target) = isolated_slot();
        rack.chain_mut(target)[0].wet_entry = Some((
            PluginEntry {
                format: PluginFormat::Clap,
                path: Path::new("/nonexistent/yinhe-isolated.clap").to_path_buf(),
                id: "x".into(),
                name: "X".into(),
                vendor: String::new(),
                is_instrument: false,
                is_effect: true,
                error: None,
            },
            512,
        ));
        let old = vec![7u8, 7, 7];
        let mut insert_ref = yinhe_mixer::InsertRef {
            uid: 0,
            plugin_path: Path::new("/nonexistent/yinhe-isolated.clap").to_path_buf(),
            plugin_id: "x".into(),
            name: "X".into(),
            format: PluginFormat::Clap,
            bypassed: false,
            state: Some(old.clone()),
        };
        sync_chain(
            rack.chain_mut(target).iter_mut(),
            std::iter::once(&mut insert_ref),
        );
        assert_eq!(insert_ref.state, Some(old), "镜像不可信时保留旧状态");
    }

    /// 隔离默认关闭：没有环境变量时不挂任何隔离路径。
    #[test]
    fn isolation_is_off_by_default() {
        let (rack, target) = isolated_slot();
        let slot = &rack.chain(target)[0];
        assert!(slot.wet_entry.is_none());
        assert!(slot.probe_entry.is_none());
        assert!(slot.wet.is_none());
    }

    /// 隔离不可用：首次标记才返回 true，旁通且槽位保留；重复标记不重复上报。
    #[test]
    fn isolated_unavailable_marks_once_and_keeps_slot() {
        let mut rack = MixerRack::default();
        let target = InsertTarget::Master;
        let bad = Path::new("/nonexistent/yinhe-isolate-slot.clap");
        assert!(
            rack.load_plugin(target, PluginFormat::Clap, bad, "x", "X", None, false)
                .is_err()
        );
        assert!(!rack.chain(target)[0].isolated_unavailable);

        assert!(rack.mark_isolated_unavailable(target, 0, "隔离宿主超时".into()));
        let slot = &rack.chain(target)[0];
        assert!(slot.isolated_unavailable);
        assert!(slot.bypass.load(Ordering::Relaxed), "仅旁通，不移除");
        assert_eq!(rack.chain(target).len(), 1, "槽位与工程引用保留");
        assert!(rack.last_error.is_some());

        assert!(
            !rack.mark_isolated_unavailable(target, 0, "再次".into()),
            "重复标记不重复上报"
        );
    }
}
