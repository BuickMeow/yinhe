//! 量化档位的文字标签格式化。

use rust_i18n::t;
use yinhe_editor_core::quantize::QuantizePreset;

/// 档位 → 紧凑文字（如 `1/16`、`Auto`、`Off`）。
pub(crate) fn label(quantize: QuantizePreset) -> String {
    match quantize {
        QuantizePreset::Auto => t!("quantize.auto_short").to_string(),
        QuantizePreset::Off | QuantizePreset::Absolute(1) => t!("quantize.off_short").to_string(),
        QuantizePreset::Absolute(n) => n.to_string(),
        QuantizePreset::Fraction(num, den) => format!("{num}/{den}"),
    }
}
