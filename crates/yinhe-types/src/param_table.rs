//! 统一 MIDI 控制参数表（CC / RPN / NRPN）。
//!
//! 全 workspace 的参数编号、类别、中英文名称、值域、默认值/中性点、数据位宽、
//! 单位与适用设备只在这里定义；AM 选择器、添加自动化弹窗、lane 标题、数值显示
//! 与检索共用同一份解析和元数据，不再各自限制编号或维护名称。
//!
//! 未知参数按需用 [`param_info`] 构造，不预建全部 14 位组合。

/// 控制参数类别。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ParamKind {
    Cc,
    Rpn,
    Nrpn,
}

impl ParamKind {
    pub const ALL: [ParamKind; 3] = [ParamKind::Cc, ParamKind::Rpn, ParamKind::Nrpn];

    pub const fn label(self) -> &'static str {
        match self {
            ParamKind::Cc => "CC",
            ParamKind::Rpn => "RPN",
            ParamKind::Nrpn => "NRPN",
        }
    }

    /// 编号上限：CC 为 7-bit（127），RPN/NRPN 为 14-bit（16383）。
    pub const fn number_max(self) -> u16 {
        match self {
            ParamKind::Cc => 127,
            ParamKind::Rpn | ParamKind::Nrpn => 16_383,
        }
    }
}

/// 参数编号在 MIDI 语义中的类别。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamClass {
    /// 标准/常用定义（含厂商明确的已知别名）。
    Standard,
    /// 未定义的合法编号；保留编号与原始数据，可创建。
    Undefined,
    /// CC 120–127 通道模式消息。
    ChannelMode,
    /// RPN/NRPN 设备保留区（MSB=127, LSB<127），不可作为可发声参数创建。
    DeviceReserved,
    /// RPN/NRPN Null（MSB=127, LSB=127）：取消选择，不产生声音。
    Null,
}

impl ParamClass {
    /// 是否允许创建/编辑为参数事件。Null 与设备保留值只是线协议选择器状态。
    pub const fn creatable(self) -> bool {
        !matches!(self, ParamClass::DeviceReserved | ParamClass::Null)
    }
}

/// 参数解释适用的设备/引擎。名称定义本身仍是通用 MIDI 语义。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamScope {
    /// 通用 MIDI 定义，具体效果依赖接收设备。
    GenericMidi,
    /// GM2 控制器/NRPN 别名。
    Gm2,
    /// Yinhe 内置音源/通道 DSP 有明确实现的方向。
    YinheSynth,
}

impl ParamScope {
    pub const fn label(self) -> &'static str {
        match self {
            ParamScope::GenericMidi => "MIDI",
            ParamScope::Gm2 => "GM2",
            ParamScope::YinheSynth => "Yinhe",
        }
    }
}

/// 值域单位；M1 只定义语义，物理换算在 M3 的显示模块中由同源函数派生。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamUnit {
    Raw,
    /// 相对满值的通道/表情增益 dB。
    RelativeGainDb,
    /// 左右声像位置。
    Pan,
    /// 开关量。
    Switch,
    /// 半音 + 音分（RPN 0）。
    SemitonesCents,
    /// 微调音分偏移（RPN 1）。
    FineTuneCents,
    /// 粗调半音偏移（RPN 2）。
    CoarseTuneSemitones,
    /// 时间参照（包络时长增量；依赖当前音源）。
    TimeReference,
}

/// 单个参数的完整元数据。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParamInfo {
    pub kind: ParamKind,
    /// 十进制编号（CC 0–127；RPN/NRPN MSB×128+LSB）。
    pub number: u16,
    pub class: ParamClass,
    /// 稳定名称键；未知项为空。
    pub name_key: &'static str,
    pub name_en: &'static str,
    pub name_zh: &'static str,
    /// 数据位宽（7 或 14；Null/保留值为 0）。
    pub value_bits: u8,
    /// 数据原始值上限（127 或 16383；Null/保留值为 0）。
    pub value_max: u16,
    /// 归一化默认值对应的原始值（保持既有插入默认语义）。
    pub default_raw: u16,
    /// 物理中性点（若有），与 `default_raw` 区分。
    pub neutral_raw: Option<u16>,
    /// 自动化表/面板是否画中心线（沿用既有显示行为）。
    pub center_line: bool,
    /// 新建事件默认形状是否为 Step。
    pub default_step: bool,
    pub unit: ParamUnit,
    pub scope: ParamScope,
}

/// 参数编号解析错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParamNumberError {
    Empty,
    Invalid,
    WrongKind {
        expected: ParamKind,
        found: &'static str,
    },
    OutOfRange {
        max: u16,
    },
    ComponentOutOfRange,
}

impl ParamNumberError {
    /// 是否用于数值类输入（用于区分“名称搜索”和“越界提示”）。
    pub fn is_number_like_input(input: &str, kind: ParamKind) -> bool {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return false;
        }
        if trimmed.contains(':') {
            return true;
        }
        let lowered = trimmed.to_ascii_lowercase();
        for label in ["cc", "rpn", "nrpn"] {
            if lowered == label {
                return true;
            }
            if let Some(rest) = lowered.strip_prefix(label) {
                let rest = rest.trim_start();
                if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                    let _ = kind;
                    return true;
                }
            }
        }
        trimmed.chars().all(|c| c.is_ascii_digit())
    }
}

impl std::fmt::Display for ParamNumberError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParamNumberError::Empty => write!(f, "编号为空"),
            ParamNumberError::Invalid => write!(f, "请输入十进制编号或 MSB:LSB"),
            ParamNumberError::WrongKind { expected, found } => {
                write!(f, "类别不符：需要 {}，输入为 {}", expected.label(), found)
            }
            ParamNumberError::OutOfRange { max } => write!(f, "编号超出范围（0–{max}）"),
            ParamNumberError::ComponentOutOfRange => write!(f, "MSB/LSB 必须在 0–127"),
        }
    }
}

/// 参数编号 → `(MSB, LSB)`。仅 RPN/NRPN 有意义。
pub fn split_msb_lsb(number: u16) -> (u8, u8) {
    (((number >> 7) & 0x7F) as u8, (number & 0x7F) as u8)
}

/// 解析十进制编号或 `MSB:LSB` 记法（可选类别前缀，如 `RPN 1:32`）。
///
/// 十进制与 MSB:LSB 都按十进制书写；编号统一为 `MSB×128 + LSB`。
pub fn parse_param_number(kind: ParamKind, input: &str) -> Result<u16, ParamNumberError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ParamNumberError::Empty);
    }
    // 去掉可选的类别前缀（严格校验，避免把 CC 编号误当 RPN）。
    let lowered = trimmed.to_ascii_lowercase();
    let mut rest = trimmed;
    for (label, parsed_kind) in [
        ("nrpn", ParamKind::Nrpn),
        ("rpn", ParamKind::Rpn),
        ("cc", ParamKind::Cc),
    ] {
        if let Some(after) = lowered.strip_prefix(label) {
            let after_trim = after.trim_start_matches(char::is_whitespace);
            if after.is_empty() || after_trim.len() != after.len() {
                if parsed_kind != kind {
                    return Err(ParamNumberError::WrongKind {
                        expected: kind,
                        found: match parsed_kind {
                            ParamKind::Cc => "CC",
                            ParamKind::Rpn => "RPN",
                            ParamKind::Nrpn => "NRPN",
                        },
                    });
                }
                rest = trimmed[trimmed.len() - after_trim.len()..].trim();
                break;
            }
        }
    }
    if rest.is_empty() {
        return Err(ParamNumberError::Invalid);
    }
    match kind {
        ParamKind::Cc => parse_decimal(rest, 127),
        ParamKind::Rpn | ParamKind::Nrpn => {
            if let Some((msb_s, lsb_s)) = rest.split_once(':') {
                if lsb_s.contains(':') {
                    return Err(ParamNumberError::Invalid);
                }
                let msb = parse_component(msb_s)?;
                let lsb = parse_component(lsb_s)?;
                Ok(u16::from(msb) * 128 + u16::from(lsb))
            } else {
                parse_decimal(rest, 16_383)
            }
        }
    }
}

fn parse_component(text: &str) -> Result<u8, ParamNumberError> {
    let t = text.trim();
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit()) {
        return Err(ParamNumberError::Invalid);
    }
    let value: u16 = t.parse().map_err(|_| ParamNumberError::Invalid)?;
    if value > 127 {
        return Err(ParamNumberError::ComponentOutOfRange);
    }
    Ok(value as u8)
}

fn parse_decimal(text: &str, max: u16) -> Result<u16, ParamNumberError> {
    let t = text.trim();
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit()) {
        return Err(ParamNumberError::Invalid);
    }
    let value: u64 = t.parse().map_err(|_| ParamNumberError::Invalid)?;
    if value > u64::from(max) {
        return Err(ParamNumberError::OutOfRange { max });
    }
    Ok(value as u16)
}

/// 已知 CC 名称表：`(CC, name_key, en, zh)`。未列出的 0–127 编号是合法未定义项。
const CC_DEFS: &[(u8, &str, &str, &str)] = &[
    (0, "cc.bank_select_msb", "Bank Select MSB", "音色库选择 MSB"),
    (1, "cc.modulation", "Modulation Wheel", "调制轮"),
    (2, "cc.breath", "Breath Controller", "呼吸控制器"),
    (4, "cc.foot", "Foot Controller", "踏板控制器"),
    (5, "cc.portamento_time", "Portamento Time", "滑音时间"),
    (6, "cc.data_entry_msb", "Data Entry MSB", "数据输入 MSB"),
    (7, "cc.volume", "Volume", "音量"),
    (8, "cc.balance", "Balance", "平衡"),
    (10, "cc.pan", "Pan", "声像"),
    (11, "cc.expression", "Expression", "表情"),
    (12, "cc.fx1", "Effect Control 1", "效果控制 1"),
    (13, "cc.fx2", "Effect Control 2", "效果控制 2"),
    (16, "cc.gp1", "General Purpose 1", "通用控制器 1"),
    (17, "cc.gp2", "General Purpose 2", "通用控制器 2"),
    (18, "cc.gp3", "General Purpose 3", "通用控制器 3"),
    (19, "cc.gp4", "General Purpose 4", "通用控制器 4"),
    (
        32,
        "cc.bank_select_lsb",
        "Bank Select LSB",
        "音色库选择 LSB",
    ),
    (
        33,
        "cc.modulation_lsb",
        "Modulation Wheel LSB",
        "调制轮 LSB",
    ),
    (
        34,
        "cc.breath_lsb",
        "Breath Controller LSB",
        "呼吸控制器 LSB",
    ),
    (36, "cc.foot_lsb", "Foot Controller LSB", "踏板控制器 LSB"),
    (
        37,
        "cc.portamento_time_lsb",
        "Portamento Time LSB",
        "滑音时间 LSB",
    ),
    (38, "cc.data_entry_lsb", "Data Entry LSB", "数据输入 LSB"),
    (39, "cc.volume_lsb", "Volume LSB", "音量 LSB"),
    (40, "cc.balance_lsb", "Balance LSB", "平衡 LSB"),
    (42, "cc.pan_lsb", "Pan LSB", "声像 LSB"),
    (43, "cc.expression_lsb", "Expression LSB", "表情 LSB"),
    (44, "cc.fx1_lsb", "Effect Control 1 LSB", "效果控制 1 LSB"),
    (45, "cc.fx2_lsb", "Effect Control 2 LSB", "效果控制 2 LSB"),
    (64, "cc.sustain", "Sustain", "延音踏板"),
    (65, "cc.portamento", "Portamento", "滑音"),
    (66, "cc.sostenuto", "Sostenuto", "持音踏板"),
    (67, "cc.soft_pedal", "Soft Pedal", "弱音踏板"),
    (68, "cc.legato", "Legato", "连奏"),
    (69, "cc.hold2", "Hold 2", "保持 2"),
    (70, "cc.sound1", "Sound Controller 1", "声音控制器 1"),
    (71, "cc.resonance", "Resonance", "共振"),
    (72, "cc.release", "Release", "释放"),
    (73, "cc.attack", "Attack", "起音"),
    (74, "cc.cutoff", "Cutoff", "截止频率"),
    (75, "cc.sound6", "Sound Controller 6", "声音控制器 6"),
    (76, "cc.sound7", "Sound Controller 7", "声音控制器 7"),
    (77, "cc.sound8", "Sound Controller 8", "声音控制器 8"),
    (78, "cc.sound9", "Sound Controller 9", "声音控制器 9"),
    (79, "cc.sound10", "Sound Controller 10", "声音控制器 10"),
    (80, "cc.gp5", "General Purpose 5", "通用控制器 5"),
    (81, "cc.gp6", "General Purpose 6", "通用控制器 6"),
    (82, "cc.gp7", "General Purpose 7", "通用控制器 7"),
    (83, "cc.gp8", "General Purpose 8", "通用控制器 8"),
    (
        84,
        "cc.portamento_control",
        "Portamento Control",
        "滑音控制",
    ),
    (91, "cc.reverb", "Reverb", "混响发送"),
    (92, "cc.tremolo", "Tremolo", "颤音"),
    (93, "cc.chorus", "Chorus", "合唱发送"),
    (94, "cc.detune", "Detune", "失谐"),
    (95, "cc.phaser", "Phaser", "移相"),
    (96, "cc.data_increment", "Data Increment", "数据增量"),
    (97, "cc.data_decrement", "Data Decrement", "数据减量"),
    (98, "cc.nrpn_lsb", "NRPN LSB", "NRPN LSB"),
    (99, "cc.nrpn_msb", "NRPN MSB", "NRPN MSB"),
    (100, "cc.rpn_lsb", "RPN LSB", "RPN LSB"),
    (101, "cc.rpn_msb", "RPN MSB", "RPN MSB"),
    (120, "cc.all_sound_off", "All Sound Off", "全部声音关闭"),
    (
        121,
        "cc.reset_all",
        "Reset All Controllers",
        "重置全部控制器",
    ),
    (122, "cc.local_control", "Local Control", "本地控制"),
    (123, "cc.all_notes_off", "All Notes Off", "全部音符关闭"),
    (124, "cc.omni_off", "Omni Off", "关闭 Omni"),
    (125, "cc.omni_on", "Omni On", "开启 Omni"),
    (126, "cc.mono_on", "Mono Mode On", "单音模式开"),
    (127, "cc.poly_on", "Poly Mode On", "复音模式开"),
];

/// 标准 RPN 0–2 名称。
const RPN_DEFS: &[(u16, &str, &str, &str)] = &[
    (0, "rpn.pb_sensitivity", "PB Sensitivity", "弯音灵敏度"),
    (1, "rpn.fine_tune", "Fine Tune", "微调"),
    (2, "rpn.coarse_tune", "Coarse Tune", "粗调"),
];

/// GM2 NRPN 别名（与 `midi_interpret::nrpn_alias_cc` 对应）。
const NRPN_DEFS: &[(u16, &str, &str, &str)] = &[
    (0x0088, "nrpn.vibrato_rate", "Vibrato Rate", "颤音速率"),
    (0x0089, "nrpn.vibrato_depth", "Vibrato Depth", "颤音深度"),
    (0x008A, "nrpn.vibrato_delay", "Vibrato Delay", "颤音延迟"),
    (0x00A0, "nrpn.filter_cutoff", "Filter Cutoff", "滤波截止"),
    (
        0x00A1,
        "nrpn.filter_resonance",
        "Filter Resonance",
        "滤波共振",
    ),
    (0x00E3, "nrpn.eg_attack", "EG Attack", "包络起音"),
    (0x00E4, "nrpn.eg_decay", "EG Decay", "包络衰减"),
    (0x00E6, "nrpn.eg_release", "EG Release", "包络释放"),
];

fn cc_def(cc: u8) -> Option<&'static (u8, &'static str, &'static str, &'static str)> {
    CC_DEFS
        .binary_search_by_key(&cc, |d| d.0)
        .ok()
        .map(|i| &CC_DEFS[i])
}

fn nrpn_name_key_def(
    number: u16,
) -> Option<&'static (u16, &'static str, &'static str, &'static str)> {
    NRPN_DEFS.iter().find(|d| d.0 == number)
}

/// 按需构造参数元数据；编号越界返回 None。
pub fn param_info(kind: ParamKind, number: u16) -> Option<ParamInfo> {
    if number > kind.number_max() {
        return None;
    }
    let mut info = ParamInfo {
        kind,
        number,
        class: ParamClass::Undefined,
        name_key: "",
        name_en: "",
        name_zh: "",
        value_bits: 7,
        value_max: 127,
        default_raw: 0,
        neutral_raw: None,
        center_line: false,
        default_step: false,
        unit: ParamUnit::Raw,
        scope: ParamScope::GenericMidi,
    };
    match kind {
        ParamKind::Cc => {
            let cc = number as u8;
            if cc >= 120 {
                info.class = ParamClass::ChannelMode;
            }
            if let Some(d) = cc_def(cc) {
                info.class = if cc >= 120 {
                    ParamClass::ChannelMode
                } else {
                    ParamClass::Standard
                };
                info.name_key = d.1;
                info.name_en = d.2;
                info.name_zh = d.3;
            }
            info.value_bits = 7;
            info.value_max = 127;
            info.default_raw = if matches!(cc, 10 | 71 | 72 | 73 | 74) {
                64
            } else {
                0
            };
            info.neutral_raw = match cc {
                7 | 11 => Some(127),
                10 | 71 | 72 | 73 | 74 => Some(64),
                _ => None,
            };
            info.center_line = matches!(cc, 10 | 71 | 72 | 73 | 74);
            info.default_step = (64..=68).contains(&cc);
            info.unit = match cc {
                7 | 11 => ParamUnit::RelativeGainDb,
                10 => ParamUnit::Pan,
                64 => ParamUnit::Switch,
                72 | 73 | 75 => ParamUnit::TimeReference,
                _ => ParamUnit::Raw,
            };
            info.scope = match cc {
                7 | 10 | 11 | 72 | 73 | 75 => ParamScope::YinheSynth,
                71 | 74 | 76 | 77 | 78 => ParamScope::Gm2,
                _ => ParamScope::GenericMidi,
            };
        }
        ParamKind::Rpn => {
            if number == 16_383 {
                info.class = ParamClass::Null;
                info.name_key = "rpn.null";
                info.name_en = "Null";
                info.name_zh = "Null（取消选择）";
                info.value_bits = 0;
                info.value_max = 0;
                return Some(info);
            }
            if number >= 16_256 {
                info.class = ParamClass::DeviceReserved;
                info.name_key = "rpn.reserved";
                info.name_en = "Reserved";
                info.name_zh = "设备保留值";
                info.value_bits = 0;
                info.value_max = 0;
                return Some(info);
            }
            if let Some(d) = RPN_DEFS.iter().find(|d| d.0 == number) {
                info.class = ParamClass::Standard;
                info.name_key = d.1;
                info.name_en = d.2;
                info.name_zh = d.3;
            }
            info.scope = ParamScope::Gm2;
            info.value_bits = match number {
                2 => 7,
                _ => 14,
            };
            info.value_max = if info.value_bits == 7 { 127 } else { 16_383 };
            info.default_raw = match number {
                0 => 256,
                1 => 8192,
                2 => 64,
                _ => 0,
            };
            info.neutral_raw = match number {
                0 => Some(256),
                1 => Some(8192),
                2 => Some(64),
                _ => None,
            };
            info.unit = match number {
                0 => ParamUnit::SemitonesCents,
                1 => ParamUnit::FineTuneCents,
                2 => ParamUnit::CoarseTuneSemitones,
                _ => ParamUnit::Raw,
            };
        }
        ParamKind::Nrpn => {
            if number == 16_383 {
                info.class = ParamClass::Null;
                info.name_key = "nrpn.null";
                info.name_en = "Null";
                info.name_zh = "Null（取消选择）";
                info.value_bits = 0;
                info.value_max = 0;
                return Some(info);
            }
            if number >= 16_256 {
                info.class = ParamClass::DeviceReserved;
                info.name_key = "nrpn.reserved";
                info.name_en = "Reserved";
                info.name_zh = "设备保留值";
                info.value_bits = 0;
                info.value_max = 0;
                return Some(info);
            }
            info.value_bits = 14;
            info.value_max = 16_383;
            info.scope = ParamScope::Gm2;
            if let Some(d) = nrpn_name_key_def(number) {
                info.class = ParamClass::Standard;
                info.name_key = d.1;
                info.name_en = d.2;
                info.name_zh = d.3;
                // GM2 NRPN 数据入口为 14-bit；别名到 CC 的效果取 MSB。
                info.neutral_raw = Some(8192);
                info.unit = match number {
                    0x00E3 | 0x00E4 | 0x00E6 => ParamUnit::TimeReference,
                    _ => ParamUnit::Raw,
                };
            }
        }
    }
    Some(info)
}

/// 已知参数列表（用于选择器默认列表/检索）。CC 列出 0–127（含未定义与通道模式），
/// RPN/NRPN 只列已知项与 Null；其余 14-bit 组合按需构造。
pub fn known_params(kind: ParamKind) -> Vec<ParamInfo> {
    let numbers: Vec<u16> = match kind {
        ParamKind::Cc => (0..=127).collect(),
        ParamKind::Rpn => vec![0, 1, 2, 16_383],
        ParamKind::Nrpn => NRPN_DEFS
            .iter()
            .map(|d| d.0)
            .chain(std::iter::once(16_383))
            .collect(),
    };
    numbers
        .into_iter()
        .filter_map(|n| param_info(kind, n))
        .collect()
}

/// 检索结果：候选列表与数值输入错误。空候选且无错误 = 无匹配项。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParamSearchResult {
    pub candidates: Vec<ParamInfo>,
    pub error: Option<ParamNumberError>,
}

/// 按十进制编号、MSB:LSB 或中英文名称检索参数。
pub fn search_params(kind: ParamKind, query: &str) -> ParamSearchResult {
    let trimmed = query.trim();
    let mut out = ParamSearchResult::default();
    if trimmed.is_empty() {
        out.candidates = known_params(kind);
        return out;
    }
    let numeric_attempt = parse_param_number(kind, trimmed);
    let numeric_like = ParamNumberError::is_number_like_input(trimmed, kind);
    if let Err(err) = &numeric_attempt
        && matches!(
            err,
            ParamNumberError::OutOfRange { .. } | ParamNumberError::WrongKind { .. }
        )
    {
        out.error = Some(err.clone());
    }
    let needle = trimmed.to_ascii_lowercase();
    let exact = numeric_attempt.ok();
    let mut seen = Vec::new();
    let mut push = |info: ParamInfo| {
        if !seen.contains(&info.number) {
            seen.push(info.number);
            out.candidates.push(info);
        }
    };
    if let Some(number) = exact
        && let Some(info) = param_info(kind, number)
    {
        push(info);
    }
    for info in known_params(kind) {
        if Some(info.number) == exact {
            continue;
        }
        let number_text = info.number.to_string();
        let msb_lsb = format!(
            "{}:{}",
            split_msb_lsb(info.number).0,
            split_msb_lsb(info.number).1
        );
        let matches_name = !info.name_en.is_empty()
            && (info.name_en.to_ascii_lowercase().contains(&needle)
                || info.name_zh.contains(trimmed));
        let matches_number = number_text.contains(&needle)
            || (matches!(kind, ParamKind::Rpn | ParamKind::Nrpn)
                && !numeric_like
                && msb_lsb.contains(&needle));
        if matches_name || matches_number {
            push(info);
        }
    }
    out
}

/// 统一英文显示名（lane 标题、悬停与选择器一致）。
///
/// 保留既有格式（`CC 007 Volume` / `RPN 000 PB Sensitivity` / `NRPN 001`），
/// 对 >=128 的 RPN/NRPN 追加十进制编号与 MSB:LSB，未知项仍显示编号。
pub fn param_display_name(kind: ParamKind, number: u16) -> String {
    let Some(info) = param_info(kind, number) else {
        return format!("{} {number}", kind.label());
    };
    match kind {
        ParamKind::Cc => {
            if info.name_en.is_empty() {
                format!("CC {:03}", number)
            } else {
                format!("CC {:03} {}", number, info.name_en)
            }
        }
        ParamKind::Rpn | ParamKind::Nrpn => {
            let mut s = if info.name_en.is_empty() {
                format!("{} {:03}", kind.label(), number)
            } else {
                format!("{} {:03} {}", kind.label(), number, info.name_en)
            };
            if number >= 128 {
                let (msb, lsb) = split_msb_lsb(number);
                s.push_str(&format!(" (MSB {msb} LSB {lsb})"));
            }
            s
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cc_and_reject_out_of_range() {
        assert_eq!(parse_param_number(ParamKind::Cc, "0"), Ok(0));
        assert_eq!(parse_param_number(ParamKind::Cc, "32"), Ok(32));
        assert_eq!(parse_param_number(ParamKind::Cc, "127"), Ok(127));
        assert_eq!(parse_param_number(ParamKind::Cc, "cc 7"), Ok(7));
        assert_eq!(
            parse_param_number(ParamKind::Cc, "128"),
            Err(ParamNumberError::OutOfRange { max: 127 })
        );
        assert_eq!(
            parse_param_number(ParamKind::Cc, "1:0"),
            Err(ParamNumberError::Invalid)
        );
        assert_eq!(
            parse_param_number(ParamKind::Cc, " "),
            Err(ParamNumberError::Empty)
        );
        assert_eq!(
            parse_param_number(ParamKind::Cc, "rpn 0"),
            Err(ParamNumberError::WrongKind {
                expected: ParamKind::Cc,
                found: "RPN"
            })
        );
    }

    #[test]
    fn parse_rpn_nrpn_decimal_and_msb_lsb_bidirectionally() {
        for kind in [ParamKind::Rpn, ParamKind::Nrpn] {
            assert_eq!(parse_param_number(kind, "0"), Ok(0));
            assert_eq!(parse_param_number(kind, "127"), Ok(127));
            assert_eq!(parse_param_number(kind, "128"), Ok(128));
            assert_eq!(parse_param_number(kind, "1:32"), Ok(160));
            assert_eq!(parse_param_number(kind, "160"), Ok(160));
            assert_eq!(split_msb_lsb(160), (1, 32));
            assert_eq!(parse_param_number(kind, "127:0"), Ok(16_256));
            assert_eq!(parse_param_number(kind, "127:127"), Ok(16_383));
            assert_eq!(
                parse_param_number(kind, &format!("{} 1:32", kind.label().to_ascii_lowercase())),
                Ok(160)
            );
            assert_eq!(
                parse_param_number(kind, "16384"),
                Err(ParamNumberError::OutOfRange { max: 16_383 })
            );
            assert_eq!(
                parse_param_number(kind, "128:0"),
                Err(ParamNumberError::ComponentOutOfRange)
            );
            assert_eq!(
                parse_param_number(kind, "1:128"),
                Err(ParamNumberError::ComponentOutOfRange)
            );
        }
    }

    #[test]
    fn null_and_reserved_are_not_creatable_and_high_unknown_keeps_number() {
        for kind in [ParamKind::Rpn, ParamKind::Nrpn] {
            let null = param_info(kind, 16_383).unwrap();
            assert_eq!(null.class, ParamClass::Null);
            assert!(!null.class.creatable());
            assert_eq!(null.value_width_hint(), None);
            let reserved = param_info(kind, 16_256).unwrap();
            assert_eq!(reserved.class, ParamClass::DeviceReserved);
            assert!(!reserved.class.creatable());
            let high_unknown = param_info(kind, 12_345).unwrap();
            assert_eq!(high_unknown.class, ParamClass::Undefined);
            assert!(high_unknown.class.creatable());
            assert_eq!(high_unknown.number, 12_345);
            assert!(param_info(kind, 16_384).is_none());
        }
        // RPN 160 是未知厂商编号（保留编号），NRPN 160 是 GM2 已知别名。
        let rpn160 = param_info(ParamKind::Rpn, 160).unwrap();
        assert_eq!(rpn160.class, ParamClass::Undefined);
        assert_eq!(rpn160.value_max, 16_383);
        let nrpn160 = param_info(ParamKind::Nrpn, 160).unwrap();
        assert_eq!(nrpn160.class, ParamClass::Standard);
        assert_eq!(nrpn160.name_en, "Filter Cutoff");
        assert_eq!(nrpn160.value_max, 16_383);
        // RPN2 数据位宽为 7-bit，编号与位宽分离。
        assert_eq!(param_info(ParamKind::Rpn, 2).unwrap().value_max, 127);
        assert_eq!(param_info(ParamKind::Rpn, 1).unwrap().value_max, 16_383);
    }

    impl ParamInfo {
        fn value_width_hint(&self) -> Option<u16> {
            (self.value_bits != 0).then_some(self.value_max)
        }
    }

    #[test]
    fn known_params_cover_cc_undefined_channel_modes_and_named_aliases() {
        let ccs = known_params(ParamKind::Cc);
        assert_eq!(ccs.len(), 128);
        assert!(ccs[0].class == ParamClass::Standard);
        assert!(ccs[3].class == ParamClass::Undefined);
        assert_eq!(ccs[3].name_en, "");
        assert!(ccs[120].class == ParamClass::ChannelMode);
        assert_eq!(ccs[120].name_en, "All Sound Off");
        assert_eq!(param_info(ParamKind::Cc, 7).unwrap().name_zh, "音量");
    }

    #[test]
    fn search_matches_english_chinese_number_and_reports_errors() {
        let cc = search_params(ParamKind::Cc, "volume");
        assert!(cc.candidates.iter().any(|p| p.number == 7));
        let zh = search_params(ParamKind::Cc, "音量");
        assert!(zh.candidates.iter().any(|p| p.number == 7));
        let num = search_params(ParamKind::Cc, "127");
        assert_eq!(num.candidates[0].number, 127);
        let nrpn_zh = search_params(ParamKind::Nrpn, "滤波截止");
        assert!(nrpn_zh.candidates.iter().any(|p| p.number == 160));
        let nrpn_lsb = search_params(ParamKind::Nrpn, "1:32");
        assert_eq!(nrpn_lsb.candidates[0].number, 160);
        let null = search_params(ParamKind::Rpn, "16383");
        assert_eq!(null.candidates[0].class, ParamClass::Null);
        assert!(!null.candidates[0].class.creatable());
        let error = search_params(ParamKind::Rpn, "16384");
        assert!(error.candidates.is_empty());
        assert_eq!(
            error.error,
            Some(ParamNumberError::OutOfRange { max: 16_383 })
        );
        let empty = search_params(ParamKind::Cc, "不存在xyz");
        assert!(empty.candidates.is_empty());
        assert!(empty.error.is_none());
    }

    #[test]
    fn display_name_keeps_existing_format_and_shows_msb_lsb_for_high_numbers() {
        assert_eq!(param_display_name(ParamKind::Cc, 7), "CC 007 Volume");
        assert_eq!(param_display_name(ParamKind::Cc, 3), "CC 003");
        assert_eq!(
            param_display_name(ParamKind::Rpn, 0),
            "RPN 000 PB Sensitivity"
        );
        assert_eq!(param_display_name(ParamKind::Rpn, 5), "RPN 005");
        assert_eq!(param_display_name(ParamKind::Nrpn, 1), "NRPN 001");
        assert_eq!(
            param_display_name(ParamKind::Nrpn, 160),
            "NRPN 160 Filter Cutoff (MSB 1 LSB 32)"
        );
        assert_eq!(
            param_display_name(ParamKind::Rpn, 16_383),
            "RPN 16383 Null (MSB 127 LSB 127)"
        );
    }
}
