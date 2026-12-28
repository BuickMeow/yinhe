// ── 设置分类（左侧导航，顺序即 settings_tab 索引） ──

pub const CATEGORY_KEYS: [&str; 12] = [
    "settings.cat.theme",
    "settings.cat.appearance",
    "settings.cat.language",
    "settings.cat.audio",
    "settings.cat.midi_export",
    "settings.cat.editing",
    "settings.cat.shortcuts",
    "settings.cat.saving",
    "settings.cat.soundfont",
    "settings.cat.soft_synth",
    "settings.cat.files",
    // 「恢复」放最后：破坏性操作不该出现在常用分类中间。
    "settings.cat.reset",
];

/// 左栏导航的分组：`(组标题 i18n key, 该组包含的分类索引)`。
///
/// 12 个分类平铺太长，按「看起来怎样 / 听起来怎样 / 怎么编辑 / 程序行为」
/// 分组后一眼能找到。索引必须覆盖全部 `CATEGORY_KEYS`（有测试保证），
/// 且 `settings_tab` 的持久化索引不受分组影响。
pub const CATEGORY_GROUPS: [(&str, &[usize]); 6] = [
    // 主题 / 外观（含全部渲染视觉选项）
    ("settings.group.look", &[0, 1]),
    // 界面语言
    ("settings.group.language", &[2]),
    // 音频 / 音色库 / 独立软音源：听起来怎样
    ("settings.group.sound", &[3, 8, 9]),
    // MIDI 导入导出
    ("settings.group.midi", &[4]),
    // 编辑与快捷键
    ("settings.group.editing", &[5, 6]),
    // 保存 / 文件位置 / 恢复
    ("settings.group.system", &[7, 10, 11]),
];

/// 设置项注册表（供搜索）：各语言名称均可直接检索。
/// 中文额外支持拼音（由 `to_search_keys` 运行时折叠，无需手写转写）。
pub struct SettingItem {
    pub cat: usize,
    pub zh: &'static str,
    pub en: &'static str,
    pub ja: &'static str,
    pub ko: &'static str,
}

pub const SETTING_ITEMS: &[SettingItem] = &[
    SettingItem {
        cat: 8,
        zh: "全局音色库",
        en: "Global SoundFont",
        ja: "グローバルサウンドフォント",
        ko: "전역 사운드폰트",
    },
    SettingItem {
        cat: 8,
        zh: "音色库",
        en: "SoundFont",
        ja: "サウンドフォント",
        ko: "사운드폰트",
    },
    SettingItem {
        cat: 9,
        zh: "Yinhe Synth",
        en: "Yinhe Synth",
        ja: "Yinhe Synth",
        ko: "Yinhe Synth",
    },
    SettingItem {
        cat: 9,
        zh: "软音源",
        en: "Soft synth",
        ja: "ソフトシンセ",
        ko: "소프트 신스",
    },
    SettingItem {
        cat: 9,
        zh: "软音源主音量",
        en: "Soft synth volume",
        ja: "ソフトシンセ音量",
        ko: "소프트 신스 볼륨",
    },
    SettingItem {
        cat: 9,
        zh: "软音源 Panic",
        en: "Soft synth panic",
        ja: "ソフトシンセ Panic",
        ko: "소프트 신스 패닉",
    },
    SettingItem {
        cat: 0,
        zh: "主题预设",
        en: "Theme preset",
        ja: "テーマプリセット",
        ko: "테마 프리셋",
    },
    SettingItem {
        cat: 0,
        zh: "背景",
        en: "Background color",
        ja: "背景色",
        ko: "배경색",
    },
    SettingItem {
        cat: 0,
        zh: "主文字",
        en: "Text color",
        ja: "テキスト色",
        ko: "텍스트 색",
    },
    SettingItem {
        cat: 0,
        zh: "强调色",
        en: "Accent color",
        ja: "アクセント色",
        ko: "강조색",
    },
    SettingItem {
        cat: 1,
        zh: "界面缩放",
        en: "UI scale",
        ja: "UI スケール",
        ko: "UI 배율",
    },
    SettingItem {
        cat: 1,
        zh: "字体大小",
        en: "Font size",
        ja: "フォントサイズ",
        ko: "글꼴 크기",
    },
    SettingItem {
        cat: 2,
        zh: "语言",
        en: "Language",
        ja: "言語",
        ko: "언어",
    },
    SettingItem {
        cat: 3,
        zh: "输出设备",
        en: "Output device",
        ja: "出力デバイス",
        ko: "출력 장치",
    },
    SettingItem {
        cat: 3,
        zh: "MIDI 输入设备",
        en: "MIDI input device",
        ja: "MIDI入力デバイス",
        ko: "MIDI 입력 장치",
    },
    SettingItem {
        cat: 3,
        zh: "采样率",
        en: "Sample rate",
        ja: "サンプルレート",
        ko: "샘플 레이트",
    },
    SettingItem {
        cat: 3,
        zh: "缓冲区大小",
        en: "Buffer size",
        ja: "バッファサイズ",
        ko: "버퍼 크기",
    },
    SettingItem {
        cat: 3,
        zh: "每键最大复音数",
        en: "Max voices per key",
        ja: "1鍵あたりの最大同時発音数",
        ko: "키당 최대 폴리포니",
    },
    SettingItem {
        cat: 3,
        zh: "忽略力度",
        en: "Ignore velocity",
        ja: "ベロシティ無視",
        ko: "벨로시티 무시",
    },
    SettingItem {
        cat: 1,
        zh: "滚动模式",
        en: "Scroll mode",
        ja: "スクロールモード",
        ko: "스크롤 모드",
    },
    SettingItem {
        cat: 1,
        zh: "音符描边",
        en: "Note outline",
        ja: "ノート枠線",
        ko: "노트 외곽선",
    },
    SettingItem {
        cat: 1,
        zh: "最小边框宽度",
        en: "Min border width",
        ja: "最小枠線幅",
        ko: "최소 테두리 폭",
    },
    SettingItem {
        cat: 1,
        zh: "未填充背景亮度",
        en: "Unfilled background brightness",
        ja: "未充填背景の明るさ",
        ko: "미채움 배경 밝기",
    },
    SettingItem {
        cat: 1,
        zh: "GPU 裁剪",
        en: "GPU culling",
        ja: "GPU カリング",
        ko: "GPU 컬링",
    },
    SettingItem {
        cat: 1,
        zh: "其他轨道变灰",
        en: "Gray other tracks",
        ja: "他のトラックをグレー表示",
        ko: "다른 트랙 회색 표시",
    },
    SettingItem {
        cat: 1,
        zh: "细节层次",
        en: "Level of detail",
        ja: "詳細レベル",
        ko: "세부 수준",
    },
    SettingItem {
        cat: 4,
        zh: "MIDI 导入编码",
        en: "MIDI import encoding",
        ja: "MIDI インポートエンコーディング",
        ko: "MIDI 가져오기 인코딩",
    },
    SettingItem {
        cat: 3,
        zh: "刷新设备列表",
        en: "Refresh devices",
        ja: "デバイス更新",
        ko: "장치 새로고침",
    },
    SettingItem {
        cat: 3,
        zh: "自动化事件密度",
        en: "Automation density",
        ja: "オートメーション密度",
        ko: "자동화 밀도",
    },
    SettingItem {
        cat: 4,
        zh: "MIDI导出编码",
        en: "MIDI export encoding",
        ja: "MIDIエクスポートエンコーディング",
        ko: "MIDI 내보내기 인코딩",
    },
    SettingItem {
        cat: 4,
        zh: "曲线插值",
        en: "Curve interpolate",
        ja: "カーブ補間",
        ko: "커브 보간",
    },
    SettingItem {
        cat: 4,
        zh: "曲线密度",
        en: "Curve density",
        ja: "カーブ密度",
        ko: "커브 밀도",
    },
    SettingItem {
        cat: 4,
        zh: "RPN完整展开",
        en: "RPN full expand",
        ja: "RPN完全展開",
        ko: "RPN 전체 전개",
    },
    SettingItem {
        cat: 4,
        zh: "删除空轨",
        en: "Strip empty tracks",
        ja: "空トラック削除",
        ko: "빈 트랙 제거",
    },
    SettingItem {
        cat: 4,
        zh: "去重重叠音符",
        en: "Dedup overlaps",
        ja: "重なり削除",
        ko: "겹침 제거",
    },
    SettingItem {
        cat: 6,
        zh: "快捷键",
        en: "Shortcuts",
        ja: "ショートカット",
        ko: "단축키",
    },
    SettingItem {
        cat: 6,
        zh: "恢复默认快捷键",
        en: "Reset shortcuts",
        ja: "ショートカット初期化",
        ko: "단축키 초기화",
    },
    SettingItem {
        cat: 9,
        zh: "恢复出厂设置",
        en: "Factory reset",
        ja: "工場出荷時リセット",
        ko: "공장 초기화",
    },
    SettingItem {
        cat: 7,
        zh: "自动保存",
        en: "Auto save",
        ja: "自動保存",
        ko: "자동 저장",
    },
    SettingItem {
        cat: 7,
        zh: "自动保存间隔",
        en: "Auto-save interval",
        ja: "自動保存の間隔",
        ko: "자동 저장 간격",
    },
    SettingItem {
        cat: 5,
        zh: "允许重叠音符",
        en: "Allow overlapping notes",
        ja: "重なりノートを許可",
        ko: "겹치는 노트 허용",
    },
    SettingItem {
        cat: 5,
        zh: "重叠时移动策略",
        en: "Overlap move behavior",
        ja: "重なり時の移動動作",
        ko: "겹칠 때 이동 동작",
    },
    SettingItem {
        cat: 6,
        zh: "快速删除音符方式",
        en: "Quick delete note",
        ja: "クイック削除",
        ko: "빠른 삭제",
    },
    SettingItem {
        cat: 9,
        zh: "文件对话框默认位置",
        en: "File dialog folders",
        ja: "ファイルダイアログの既定フォルダー",
        ko: "파일 대화 상자 기본 폴더",
    },
];
