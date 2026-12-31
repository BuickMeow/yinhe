//! 文档状态到音频引擎的同步原语（供 App、视图与面板共用）。

use yinhe_audio::CpalAudioHandle;
use yinhe_editor_core::document::Document;

/// 把静音/独奏推导出的控制跳过与音符隔离掩码分别发送给音频引擎。
pub(crate) fn sync_skip_tracks(doc: &Document, audio: Option<&CpalAudioHandle>) {
    if let Some(audio) = audio {
        audio.handle.set_track_masks(yinhe_audio::TrackMasks {
            control_skip: doc.compute_control_skip_mask(),
            note_skip: doc.compute_note_skip_mask(),
        });
    }
}
