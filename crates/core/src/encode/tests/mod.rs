//! Tests of the encoder command builders, grouped per sub-module. The three
//! shared fixtures (a default-ish settings, a probe track, the mux fixture)
//! live here; `use super::*` in the test files reaches the parent re-exports.

use super::*;

fn settings() -> EncodeSettings {
    EncodeSettings {
        speed: Speed::Fast,
        tune: Tune::Psnr,
        container: Container::WebM,
        rate_control: RateControl::Crf,
        crf: 32.0,
        target_bitrate: 4000,
        max_bitrate: None,
        two_pass: false,
        zones: Vec::new(),
        custom_args: String::new(),
        grain: GrainSettings::default(),
        filters: Default::default(),
        boost: Default::default(),
        audio: Default::default(),
        subs: Default::default(),
        mux: Default::default(),
        hdr: Default::default(),
    }
}

fn probe_track(index: u32, codec: &str) -> crate::probe::Track {
    crate::probe::Track {
        index,
        codec: codec.into(),
        ..Default::default()
    }
}

/// Probe audio at ffprobe indices 2, 3, 5 -> mkvmerge TIDs 1, 2, 4
/// (the shift a rip with a cover-art attachment produces), and one
/// subtitle (ffprobe 7 -> TID 6). mkvmerge's file id for the source
/// is always 1.
fn mux_fixture() -> (
    Vec<crate::probe::Track>,
    Vec<crate::probe::Track>,
    Vec<u32>,
    Vec<u32>,
) {
    (
        vec![
            probe_track(2, "eac3"),
            probe_track(3, "truehd"),
            probe_track(5, "dts"),
        ],
        vec![probe_track(7, "subrip")],
        vec![1, 2, 4],
        vec![6],
    )
}

mod args;
mod audio;
mod custom;
mod hdr;
mod mux;
mod settings;
mod zones;
