//! 喂给实时 MIDI 直通的通道消息（已解析、与具体设备层解耦）。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiInputMessage {
    NoteOn {
        channel: u8,
        key: u8,
        velocity: u8,
    },
    NoteOff {
        channel: u8,
        key: u8,
    },
    ControlChange {
        channel: u8,
        controller: u8,
        value: u8,
    },
    ProgramChange {
        channel: u8,
        program: u8,
    },
    ChannelPressure {
        channel: u8,
        value: u8,
    },
    PolyphonicPressure {
        channel: u8,
        key: u8,
        value: u8,
    },
    PitchBend {
        channel: u8,
        value: u16,
    },
}
