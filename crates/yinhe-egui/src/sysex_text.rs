//! SysEx 共享解释结果的界面文案（列表、筛选与编辑窗口共用同一份翻译）。

use rust_i18n::t;
use yinhe_types::{SysexCategory, SysexInfo, SysexKind, SysexVendor};

pub(crate) fn vendor_label(vendor: SysexVendor) -> String {
    match vendor {
        SysexVendor::UniversalNonRealtime => t!("sysex.vendor.universal_nr").to_string(),
        SysexVendor::UniversalRealtime => t!("sysex.vendor.universal_rt").to_string(),
        SysexVendor::Roland => t!("sysex.vendor.roland").to_string(),
        SysexVendor::Yamaha => t!("sysex.vendor.yamaha").to_string(),
        SysexVendor::Korg => t!("sysex.vendor.korg").to_string(),
        SysexVendor::Casio => t!("sysex.vendor.casio").to_string(),
        SysexVendor::Unknown(id) => {
            t!("sysex.vendor.unknown", id = format!("{id:02X}")).to_string()
        }
        SysexVendor::None => t!("sysex.vendor.none").to_string(),
    }
}

pub(crate) fn category_label(category: SysexCategory) -> String {
    match category {
        SysexCategory::GmReset => t!("sysex.category.gm_reset").to_string(),
        SysexCategory::GsReset => t!("sysex.category.gs_reset").to_string(),
        SysexCategory::XgReset => t!("sysex.category.xg_reset").to_string(),
        SysexCategory::MasterVolume => t!("sysex.category.master_volume").to_string(),
        SysexCategory::RhythmPart => t!("sysex.category.rhythm_part").to_string(),
        SysexCategory::PartMapping => t!("sysex.category.part_mapping").to_string(),
        SysexCategory::RolandDt1 => t!("sysex.category.roland_dt1").to_string(),
        SysexCategory::Escape => t!("sysex.category.escape").to_string(),
        SysexCategory::Unknown => t!("sysex.category.unknown").to_string(),
    }
}

pub(crate) fn kind_label(kind: SysexKind) -> String {
    match kind {
        SysexKind::GmSystemOn { gm2: false } => t!("sysex.kind.gm_on").to_string(),
        SysexKind::GmSystemOn { gm2: true } => t!("sysex.kind.gm2_on").to_string(),
        SysexKind::GmSystemOff => t!("sysex.kind.gm_off").to_string(),
        SysexKind::GsReset => t!("sysex.kind.gs_reset").to_string(),
        SysexKind::XgSystemOn => t!("sysex.kind.xg_on").to_string(),
        SysexKind::XgReset => t!("sysex.category.xg_reset").to_string(),
        SysexKind::GmMasterVolume { value } => {
            t!("sysex.kind.master_volume", value = value).to_string()
        }
        SysexKind::GsMasterVolume { value } => {
            t!("sysex.kind.master_volume", value = value).to_string()
        }
        SysexKind::XgMasterVolume { value } => {
            t!("sysex.kind.master_volume", value = value).to_string()
        }
        SysexKind::GsRhythmPart {
            part_x,
            channel,
            map,
        } => t!(
            "sysex.kind.rhythm_part",
            part = part_x,
            channel = channel + 1,
            map = map
        )
        .to_string(),
        SysexKind::GsPartBankMsb { channel, value, .. } => t!(
            "sysex.kind.part_bank_msb",
            channel = channel + 1,
            value = value
        )
        .to_string(),
        SysexKind::GsPartBankLsb { channel, value, .. } => t!(
            "sysex.kind.part_bank_lsb",
            channel = channel + 1,
            value = value
        )
        .to_string(),
        SysexKind::GsPartProgram { channel, value, .. } => t!(
            "sysex.kind.part_program",
            channel = channel + 1,
            value = value
        )
        .to_string(),
        SysexKind::RolandDt1 {
            device, address, ..
        } => t!(
            "sysex.kind.roland_dt1",
            device = format!("{device:02X}"),
            address = format!("{:02X} {:02X} {:02X}", address[0], address[1], address[2])
        )
        .to_string(),
        SysexKind::EscapeContinuation => t!("sysex.kind.escape").to_string(),
        SysexKind::Unknown => t!("sysex.kind.unknown").to_string(),
    }
}

pub(crate) fn summary_from_info(info: &SysexInfo) -> String {
    match info.kind {
        SysexKind::Unknown => match info.vendor {
            SysexVendor::Unknown(id) => {
                t!("sysex.kind.unknown_vendor", id = format!("{id:02X}")).to_string()
            }
            SysexVendor::None => t!("sysex.kind.unknown").to_string(),
            other => t!(
                "sysex.kind.vendor_unknown",
                vendor = vendor_label(other),
                device = info
                    .device_id
                    .map(|d| format!("{d:02X}"))
                    .unwrap_or_else(|| "—".to_string())
            )
            .to_string(),
        },
        _ => kind_label(info.kind),
    }
}

pub(crate) fn trailer_label(info: &SysexInfo) -> String {
    if info.has_trailing_f7 {
        t!("sysex.trailer.present").to_string()
    } else {
        t!("sysex.trailer.absent").to_string()
    }
}
