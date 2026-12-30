//! 文档状态到音频引擎的同步原语（供 App、视图与面板共用）。

use yinhe_audio::CpalAudioHandle;
use yinhe_editor_core::document::Document;

/// 把静音/独奏推导出的轨道跳过集发送给音频引擎。
pub(crate) fn sync_skip_tracks(doc: &Document, audio: Option<&CpalAudioHandle>) {
    let skip = doc.compute_skip_mask();
    if let Some(audio) = audio {
        audio.handle.set_skip_tracks(skip);
    }
}
