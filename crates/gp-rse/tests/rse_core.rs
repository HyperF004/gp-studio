use std::path::Path;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use gp_rse::{
    decode_file, parse_samples_xml, CueChunk, CuePoint, Looper, OggMetadata, SampleData,
    SampleLoop, SmplChunk, SoundCorrection, Voice, Wave, CORRECTION_GAIN, CORRECTION_PITCH,
    RseError,
};

const TELE_BANK: &str =
    r"C:\ProgramData\Arobas Music\Soundbanks\com.arobas-music.soundbank.standard\banks\Tele-Guitar.gp7bank";
const TELE_FILE: &str = "FndTlcst-Fng-Sus-Thumb-01-6E40-040-BR-none.ogg";

fn push_u32(buffer: &mut Vec<u8>, value: u32) {
    buffer.extend_from_slice(&value.to_le_bytes());
}

fn riff_smpl(loops: &[SampleLoop]) -> Vec<u8> {
    let mut raw = Vec::new();
    raw.extend_from_slice(b"smpl");
    push_u32(&mut raw, 36 + 24 * loops.len() as u32);
    for value in [
        7u32,
        8,
        22_675,
        64,
        0x1234,
        1,
        2,
        loops.len() as u32,
        99,
    ] {
        push_u32(&mut raw, value);
    }
    for sample_loop in loops {
        for value in [
            sample_loop.cue_point_id,
            sample_loop.loop_type,
            sample_loop.start,
            sample_loop.end,
            sample_loop.fraction,
            sample_loop.play_count,
        ] {
            push_u32(&mut raw, value);
        }
    }
    raw
}

fn riff_cue(points: &[CuePoint]) -> Vec<u8> {
    let mut raw = Vec::new();
    raw.extend_from_slice(b"cue ");
    push_u32(&mut raw, 4 + 24 * points.len() as u32);
    push_u32(&mut raw, points.len() as u32);
    for point in points {
        push_u32(&mut raw, point.id);
        push_u32(&mut raw, point.position);
        raw.extend_from_slice(&point.chunk);
        push_u32(&mut raw, point.chunk_start);
        push_u32(&mut raw, point.block_start);
        push_u32(&mut raw, point.sample_offset);
    }
    raw
}

fn comment(key: &str, raw: &[u8]) -> Vec<(String, String)> {
    vec![
        ("ENCODER".to_string(), "ignored by metadata".to_string()),
        (key.to_string(), STANDARD.encode(raw)),
    ]
}

#[test]
fn smpl_multiple_loops_uses_last_file_loop() {
    let sample_loops = [
        SampleLoop {
            cue_point_id: 1,
            loop_type: 0,
            start: 10,
            end: 20,
            fraction: 3,
            play_count: 1,
        },
        SampleLoop {
            cue_point_id: 2,
            loop_type: 1,
            start: 30,
            end: 40,
            fraction: 7,
            play_count: 2,
        },
    ];
    let raw = riff_smpl(&sample_loops);
    let chunk = SmplChunk::from_riff(&raw).expect("parse synthetic smpl");
    assert_eq!(chunk.chunk_size, 84);
    assert_eq!(chunk.manufacturer, 7);
    assert_eq!(chunk.product, 8);
    assert_eq!(chunk.sample_period, 22_675);
    assert_eq!(chunk.midi_unity_note, 64);
    assert_eq!(chunk.midi_pitch_fraction, 0x1234);
    assert_eq!(chunk.smpte_format, 1);
    assert_eq!(chunk.smpte_offset, 2);
    assert_eq!(chunk.num_sample_loops, 2);
    assert_eq!(chunk.sampler_data, 99);
    assert_eq!(chunk.loops, sample_loops);
    assert_eq!(chunk.last_loop(), Some(&sample_loops[1]));
    assert!(chunk.has_loop());

    let metadata = OggMetadata::from_comments(&comment("smpl", &raw)).expect("metadata");
    assert_eq!(metadata.smpl.as_ref(), Some(&chunk));
    assert!(metadata.has_loop());
    assert_eq!(metadata.loop_start(), 30);
    assert_eq!(metadata.loop_end(100), 40);
    assert_eq!(metadata.cue_point(0), 0);
    assert_eq!(metadata.cue_point(1), 0);

    let parsed_again = gp_rse::parse_smpl_comment(&STANDARD.encode(&raw)).expect("comment");
    assert_eq!(parsed_again, chunk);
}

#[test]
fn smpl_zero_loops_falls_back_to_start_zero_and_frame_count_end() {
    let raw = riff_smpl(&[]);
    let chunk = SmplChunk::from_riff(&raw).expect("parse zero-loop smpl");
    assert_eq!(chunk.chunk_size, 36);
    assert_eq!(chunk.num_sample_loops, 0);
    assert!(chunk.loops.is_empty());
    assert!(chunk.last_loop().is_none());
    assert!(!chunk.has_loop());
    let metadata = OggMetadata::from_comments(&comment("smpl", &raw)).expect("metadata");
    assert!(!metadata.has_loop());
    assert_eq!(metadata.loop_start(), 0);
    assert_eq!(metadata.loop_end(12_345), 12_345);
    assert_eq!(OggMetadata::default().loop_start(), 0);
    assert_eq!(OggMetadata::default().loop_end(777), 777);
}

#[test]
fn cue_two_entries_returns_first_and_last_offsets() {
    let points = [
        CuePoint {
            id: 2,
            position: 111,
            chunk: *b"data",
            chunk_start: 5,
            block_start: 6,
            sample_offset: 222,
        },
        CuePoint {
            id: 3,
            position: 333,
            chunk: *b"data",
            chunk_start: 7,
            block_start: 8,
            sample_offset: 444,
        },
    ];
    let raw = riff_cue(&points);
    let chunk = CueChunk::from_riff(&raw).expect("parse synthetic cue");
    assert_eq!(chunk.chunk_size, 52);
    assert_eq!(chunk.count, 2);
    assert_eq!(chunk.points, points);
    assert_eq!(chunk.cue_point(0), 222);
    assert_eq!(chunk.cue_point(1), 444);
    assert_eq!(chunk.cue_point(2), 0);

    let metadata = OggMetadata::from_comments(&comment("cue ", &raw)).expect("metadata");
    assert_eq!(metadata.cue.as_ref(), Some(&chunk));
    assert_eq!(metadata.cue_point(0), 222);
    assert_eq!(metadata.cue_point(1), 444);
    assert_eq!(metadata.cue_point(2), 0);
    assert_eq!(metadata.cue_points(), [222, 444]);
    assert_eq!(gp_rse::parse_cue_comment(&STANDARD.encode(&raw)).unwrap(), chunk);
}

#[test]
fn cue_one_entry_is_not_selectable_and_three_entries_use_file_first_last() {
    let make_point = |id: u32, offset: u32| CuePoint {
        id,
        position: offset + 1,
        chunk: *b"data",
        chunk_start: 0,
        block_start: 0,
        sample_offset: offset,
    };
    let one = CueChunk::from_riff(&riff_cue(&[make_point(0, 999)])).expect("one cue");
    assert_eq!(one.cue_point(0), 0);
    assert_eq!(one.cue_point(1), 0);
    let metadata_one = OggMetadata::from_comments(&comment("cue ", &riff_cue(&[make_point(0, 999)])))
        .expect("one-cue metadata");
    assert_eq!(metadata_one.cue_points(), [0, 0]);

    let three_points = [make_point(0, 10), make_point(1, 20), make_point(2, 30)];
    let three = CueChunk::from_riff(&riff_cue(&three_points)).expect("three cues");
    assert_eq!(three.count, 3);
    assert_eq!(three.cue_point(0), 10);
    assert_eq!(three.cue_point(1), 30);
    assert_eq!(three.cue_point(2), 0);
}

#[test]
fn wrong_embedded_fourcc_is_rejected() {
    let mut raw = riff_smpl(&[]);
    raw[..4].copy_from_slice(b"nope");
    assert!(matches!(
        SmplChunk::from_riff(&raw),
        Err(RseError::InvalidMetadata(_))
    ));
    let mut cue = riff_cue(&[]);
    cue[..4].copy_from_slice(b"bad!") ;
    assert!(matches!(
        CueChunk::from_riff(&cue),
        Err(RseError::InvalidMetadata(_))
    ));
}

fn pcm10() -> Vec<f32> {
    (0..10).map(|value| value as f32).collect()
}

#[test]
fn looper_plays_attack_then_repeats_loop_body() {
    let mut looper = Looper::new(pcm10(), None, true, 3, 8, [0, 0]);
    let mut out = vec![99.0; 15];
    assert_eq!(looper.read(15, &mut out), 15);
    assert_eq!(
        out,
        vec![0., 1., 2., 3., 4., 5., 6., 7., 3., 4., 5., 6., 7., 3., 4.]
    );
    assert_eq!(looper.cursor(), 5);
    let mut more = vec![99.0; 6];
    assert_eq!(looper.read(6, &mut more), 6);
    assert_eq!(more, vec![5., 6., 7., 3., 4., 5.]);
    assert_eq!(looper.loop_start(), 3);
    assert_eq!(looper.end_boundary(), 8);
}

#[test]
fn looper_preserves_wrap_across_multiple_reads() {
    let mut looper = Looper::new(pcm10(), None, true, 3, 8, [0, 0]);
    let mut first = vec![99.0; 5];
    assert_eq!(looper.read(5, &mut first), 5);
    assert_eq!(first, vec![0., 1., 2., 3., 4.]);
    assert_eq!(looper.cursor(), 5);
    let mut second = vec![99.0; 6];
    assert_eq!(looper.read(6, &mut second), 6);
    assert_eq!(second, vec![5., 6., 7., 3., 4., 5.]);
}

#[test]
fn looper_cursor_past_end_uses_fold_formula() {
    let mut looper = Looper::new(pcm10(), None, true, 3, 8, [0, 0]);
    looper.set_cursor(10);
    let mut out = vec![0.0; 3];
    assert_eq!(looper.read(3, &mut out), 3);
    assert_eq!(out, vec![5., 6., 7.]);

    // (14 - 3) % (8 - 3) + 3 = 4.
    looper.set_cursor(14);
    let mut out = vec![0.0; 2];
    assert_eq!(looper.read(2, &mut out), 2);
    assert_eq!(out, vec![4., 5.]);

    // Exactly at end does not take the > fold branch; normal wrap to start.
    looper.set_cursor(8);
    let mut out = vec![0.0; 2];
    assert_eq!(looper.read(2, &mut out), 2);
    assert_eq!(out, vec![3., 4.]);
}

#[test]
fn looper_disable_loop_outputs_only_preloop_and_zero_pads() {
    let mut looper = Looper::new(pcm10(), None, true, 3, 8, [0, 0]);
    looper.disable_loop();
    assert!(looper.has_loop());
    assert_eq!(looper.loop_start(), 3);
    assert_eq!(looper.end_boundary(), 3);
    let mut out = vec![9.0; 10];
    assert_eq!(looper.read(10, &mut out), 3);
    assert_eq!(out, vec![0., 1., 2., 0., 0., 0., 0., 0., 0., 0.]);
    assert_eq!(looper.cursor(), 3);
    let mut again = vec![9.0; 4];
    assert_eq!(looper.read(4, &mut again), 0);
    assert_eq!(again, vec![0.0; 4]);

    // Zero loop start: disabled range is immediately empty.
    let mut zero_start = Looper::new(pcm10(), None, true, 0, 8, [0, 0]);
    zero_start.disable_loop();
    let mut out = vec![9.0; 4];
    assert_eq!(zero_start.read(4, &mut out), 0);
    assert_eq!(out, vec![0.0; 4]);

    // Disabling after the cursor entered the loop emits nothing further.
    let mut mid = Looper::new(pcm10(), None, true, 3, 8, [0, 0]);
    let mut prefix = vec![0.0; 5];
    assert_eq!(mid.read(5, &mut prefix), 5);
    mid.disable_loop();
    let mut after = vec![9.0; 4];
    assert_eq!(mid.read(4, &mut after), 0);
    assert_eq!(after, vec![0.0; 4]);
}

#[test]
fn looper_without_loop_plays_once_to_end() {
    let mut looper = Looper::new(pcm10(), None, false, 0, 10, [0, 0]);
    let mut out = vec![9.0; 20];
    assert_eq!(looper.read(20, &mut out), 10);
    let mut expected: Vec<f32> = (0..10).map(|value| value as f32).collect();
    expected.extend(std::iter::repeat(0.0).take(10));
    assert_eq!(out, expected);
    assert_eq!(looper.cursor(), 10);
    let mut again = vec![9.0; 5];
    assert_eq!(looper.read(5, &mut again), 0);
    assert_eq!(again, vec![0.0; 5]);
}

#[test]
fn looper_cue_start_is_clamped_reset_and_unchanged_start_keeps_cursor() {
    // loop_start = 6, loop_end = 8, cue selectors resolve to offsets 5 and 7.
    let mut looper = Looper::new(pcm10(), None, true, 6, 8, [5, 7]);
    assert_eq!(looper.cue_point(0), 5);
    assert_eq!(looper.cue_point(1), 7);
    assert_eq!(looper.cue_point(2), 0);
    assert_eq!(looper.set_starting_cue(0), 5);
    assert_eq!(looper.starting_frame(), 5);
    assert_eq!(looper.cursor(), 5);
    let mut out = vec![0.0; 4];
    assert_eq!(looper.read(4, &mut out), 4);
    assert_eq!(out, vec![5., 6., 7., 6.]);
    assert_eq!(looper.cursor(), 7);

    // Cue 7 clamps to loop_start = 6 and becomes the new cached start.
    assert_eq!(looper.set_starting_cue(1), 6);
    assert_eq!(looper.starting_frame(), 6);
    assert_eq!(looper.cursor(), 6);
    let mut out = vec![0.0; 4];
    assert_eq!(looper.read(4, &mut out), 4);
    assert_eq!(out, vec![6., 7., 6., 7.]);
    assert_eq!(looper.cursor(), 8);

    // Setting the same start again does not move the cursor.
    assert_eq!(looper.set_starting_frame(99), 6);
    assert_eq!(looper.cursor(), 8);
    looper.reset();
    assert_eq!(looper.cursor(), 6);

    // Negative requests clamp to 0; other cue selectors resolve to offset 0.
    assert_eq!(looper.set_starting_frame(-5), 0);
    assert_eq!(looper.cursor(), 0);
    let mut out = vec![0.0; 2];
    assert_eq!(looper.read(2, &mut out), 2);
    assert_eq!(out, vec![0., 1.]);
    assert_eq!(looper.set_starting_cue(9), 0);
    assert_eq!(looper.cursor(), 2);
    looper.reset();
    assert_eq!(looper.cursor(), 0);
}

#[test]
fn looper_stereo_reads_interleaved_channels_and_zero_pads() {
    let left = vec![1., 2., 3., 4., 5., 6.];
    let right = vec![10., 20., 30., 40., 50., 60.];
    let mut looper = Looper::new(left, Some(right), true, 2, 5, [0, 0]);
    assert_eq!(looper.channels(), 2);
    let mut out = vec![99.0; 16]; // 8 stereo frames of capacity.
    assert_eq!(looper.read(7, &mut out), 7);
    assert_eq!(
        out,
        vec![1., 10., 2., 20., 3., 30., 4., 40., 5., 50., 3., 30., 4., 40., 0., 0.]
    );
}

#[test]
fn sound_correction_tracks_present_flag_and_value_per_slot() {
    let mut correction = SoundCorrection::new();
    assert_eq!(correction.get(CORRECTION_PITCH), None);
    assert_eq!(correction.get(CORRECTION_GAIN), None);
    correction.set(CORRECTION_PITCH, 0.25);
    assert_eq!(correction.get(0), Some(0.25));
    assert_eq!(correction.get(1), None);
    correction.set(CORRECTION_GAIN, 0.0);
    assert_eq!(correction.get(CORRECTION_GAIN), Some(0.0));
    correction.set(2, 123.0);
    assert_eq!(correction.get(2), None);
    correction.clear(CORRECTION_PITCH);
    assert_eq!(correction.get(CORRECTION_PITCH), None);
    assert_eq!(correction.get(CORRECTION_GAIN), Some(0.0));
    assert_eq!(SoundCorrection::default().get(0), None);
}

fn mono_data(pcm: Vec<f32>, sample_rate: u32) -> SampleData {
    SampleData {
        pcm,
        sample_rate,
        channels: 1,
        comments: Vec::new(),
        vendor: String::new(),
        metadata: OggMetadata::default(),
    }
}

fn looping_data(pcm: Vec<f32>, sample_rate: u32, start: u32, end: u32) -> SampleData {
    let mut data = mono_data(pcm, sample_rate);
    data.metadata.smpl = Some(SmplChunk {
        chunk_size: 60,
        manufacturer: 0,
        product: 0,
        sample_period: 22_675,
        midi_unity_note: 60,
        midi_pitch_fraction: 0,
        smpte_format: 0,
        smpte_offset: 0,
        num_sample_loops: 1,
        sampler_data: 0,
        loops: vec![SampleLoop {
            cue_point_id: 1,
            loop_type: 0,
            start,
            end,
            fraction: 0,
            play_count: 0,
        }],
    });
    data
}

fn ramp_data() -> SampleData {
    let pcm = (0..8192).map(|value| value as f32 * 0.01).collect();
    mono_data(pcm, 48_000)
}

fn assert_ramp_step(voice: &mut Voice, expected_step: f64, expected_ratio: f64, tolerance: f64) {
    assert!(
        (voice.playback_ratio() - expected_ratio).abs() < 1e-12,
        "ratio {} != {expected_ratio}",
        voice.playback_ratio()
    );
    voice.retrigger();
    let mut left = vec![0.0; 64];
    let mut right = vec![0.0; 64];
    assert_eq!(voice.render_stereo(&mut left, &mut right), 64);
    assert!(left[0].abs() < 1e-6);
    for index in 0..64 {
        assert!((left[index] - right[index]).abs() < 1e-6);
    }
    for index in 1..63 {
        let measured = f64::from(left[index + 1] - left[index]);
        assert!(
            (measured - expected_step).abs() < tolerance,
            "output step at {index}: {measured}, expected {expected_step}"
        );
    }
}

#[test]
fn voice_pitch_ratios_clamp_and_output_rate_resampling() {
    let data = ramp_data();
    let mut voice = Voice::new(&data, 48_000).expect("voice");
    assert_eq!(voice.source_sample_rate(), 48_000);
    assert_eq!(voice.output_sample_rate(), 48_000);
    assert_eq!(voice.pitch_semitones(), 0.0);
    assert_eq!(voice.linear_gain(), 1.0);

    let ratio_one_semitone = 2.0_f64.powf(1.0 / 12.0);
    voice.set_pitch_semitones(1.0);
    assert_ramp_step(&mut voice, 0.01 * ratio_one_semitone, ratio_one_semitone, 3e-4);

    voice.set_pitch_semitones(12.0);
    assert_ramp_step(&mut voice, 0.02, 2.0, 3e-4);

    voice.set_pitch_semitones(100.0);
    assert_eq!(voice.pitch_semitones(), 24.0);
    assert_ramp_step(&mut voice, 0.04, 4.0, 3e-4);

    voice.set_pitch_semitones(-100.0);
    assert_eq!(voice.pitch_semitones(), -24.0);
    assert_ramp_step(&mut voice, 0.0025, 0.25, 1e-4);

    // At 96 kHz output, +12 semitones doubles the source step while the
    // output-rate factor halves it, yielding unity source advance per frame.
    let mut upsampled = Voice::new(&data, 96_000).expect("96k voice");
    upsampled.set_pitch_semitones(12.0);
    let upsampled_ratio = (48_000.0 / 96_000.0) * 2.0_f64.powf(12.0 / 12.0);
    assert_ramp_step(&mut upsampled, 0.01, upsampled_ratio, 3e-4);

    voice.set_pitch_semitones(f32::NAN);
    assert_eq!(voice.pitch_semitones(), 0.0);
    assert!(matches!(
        Voice::new(&data, 0),
        Err(RseError::InvalidOutputRate(0))
    ));
}

#[test]
fn voice_correction_zero_subtracts_semitones_from_base_pitch() {
    let data = ramp_data();
    let mut voice = Voice::new(&data, 48_000).expect("voice");
    voice.set_pitch_semitones(7.0);
    voice.set_correction(CORRECTION_PITCH, 2.0);
    assert_eq!(voice.correction().get(0), Some(2.0));
    assert_eq!(voice.effective_semitones(), 5.0);
    let expected_ratio = 2.0_f64.powf(5.0 / 12.0);
    assert_ramp_step(&mut voice, 0.01 * expected_ratio, expected_ratio, 3e-4);

    // Present zero still subtracts zero; clearing the slot returns to base.
    voice.correction_mut().set(CORRECTION_PITCH, 0.0);
    assert_eq!(voice.effective_semitones(), 7.0);
    voice.correction_mut().clear(CORRECTION_PITCH);
    assert_eq!(voice.correction().get(CORRECTION_PITCH), None);
    assert_eq!(voice.effective_semitones(), 7.0);

    // Base is clamped before correction is subtracted.
    voice.set_pitch_semitones(30.0);
    voice.set_correction(CORRECTION_PITCH, 1.0);
    assert_eq!(voice.effective_semitones(), 23.0);
}

#[test]
fn voice_applies_db_gain_and_type1_linear_multiplier() {
    let data = mono_data(vec![0.8; 1024], 48_000);
    let mut voice = Voice::new(&data, 48_000).expect("voice");
    voice.set_gain_db(-20.0);
    assert_eq!(voice.gain_db(), -20.0);
    assert!((voice.linear_gain() - 0.1).abs() < 1e-7);
    let expected = 0.8 * 0.1;
    let mut left = vec![0.0; 4];
    let mut right = vec![0.0; 4];
    assert_eq!(voice.render_stereo(&mut left, &mut right), 4);
    for (l, r) in left.iter().zip(&right) {
        assert!((l - expected).abs() < 1e-6, "got {l}, expected {expected}");
        assert!((l - r).abs() < 1e-7);
    }

    // Absent type 1 means multiplier 1.0; present zero must multiply to zero.
    voice.retrigger();
    voice.set_correction(CORRECTION_GAIN, 0.0);
    assert_eq!(voice.linear_gain(), 0.0);
    assert_eq!(voice.render_stereo(&mut left, &mut right), 4);
    assert!(left.iter().all(|sample| *sample == 0.0));

    voice.retrigger();
    voice.set_correction(CORRECTION_GAIN, 2.5);
    assert!((voice.linear_gain() - 0.25).abs() < 1e-6);
    assert_eq!(voice.render_stereo(&mut left, &mut right), 4);
    for sample in &left {
        assert!((*sample - 0.2).abs() < 1e-5, "got {sample}");
    }

    voice.retrigger();
    voice.correction_mut().clear(CORRECTION_GAIN);
    voice.set_gain_db(0.0);
    assert_eq!(voice.linear_gain(), 1.0);
    assert_eq!(voice.render_stereo(&mut left, &mut right), 4);
    assert!(left.iter().all(|sample| (*sample - 0.8).abs() < 1e-6));
}

#[test]
fn voice_from_wave_maps_repitch_ratio_and_gain() {
    let data = ramp_data();
    let wave = Wave {
        pickup: "bridge".to_string(),
        file: "synthetic.ogg".to_string(),
        repitch: 25.0,
        gain_db: -20.0,
        ratio: Some(2.5),
    };
    let mut voice = Voice::from_wave(&data, 48_000, &wave).expect("wave voice");
    assert_eq!(voice.correction().get(CORRECTION_PITCH), Some(0.25));
    assert_eq!(voice.correction().get(CORRECTION_GAIN), Some(2.5));
    assert_eq!(voice.gain_db(), -20.0);
    assert_eq!(voice.effective_semitones(), -0.25);
    let ratio = 2.0_f64.powf(-0.25 / 12.0);
    let gain = 0.1 * 2.5;
    assert!((voice.playback_ratio() - ratio).abs() < 1e-12);
    assert!((f64::from(voice.linear_gain()) - gain).abs() < 1e-6);
    let mut left = vec![0.0; 64];
    let mut right = vec![0.0; 64];
    assert_eq!(voice.render_stereo(&mut left, &mut right), 64);
    for index in 1..63 {
        let measured = f64::from(left[index + 1] - left[index]);
        let expected = 0.01 * ratio * gain;
        assert!(
            (measured - expected).abs() < 1e-4,
            "step {index}: {measured} vs {expected}"
        );
    }

    // When ratio is absent, correction[1] is absent and only dB gain applies.
    let no_ratio = Wave { ratio: None, ..wave };
    let voice = data.voice_with_wave(48_000, &no_ratio).expect("no-ratio voice");
    assert_eq!(voice.correction().get(CORRECTION_GAIN), None);
    assert!((voice.linear_gain() - 0.1).abs() < 1e-7);
}

#[test]
fn voice_unity_loop_output_matches_looper_attack_and_repeat() {
    let data = looping_data(pcm10(), 48_000, 3, 8);
    let mut voice = data.voice(48_000).expect("voice");
    let mut left = vec![0.0; 15];
    let mut right = vec![0.0; 15];
    assert_eq!(voice.render_stereo(&mut left, &mut right), 15);
    assert_eq!(
        left,
        vec![0., 1., 2., 3., 4., 5., 6., 7., 3., 4., 5., 6., 7., 3., 4.]
    );
    assert_eq!(left, right);
}

#[test]
fn voice_stereo_preserves_channels_and_zero_pads_after_end() {
    let data = SampleData {
        pcm: vec![1., 10., 2., 20., 3., 30., 4., 40.],
        sample_rate: 48_000,
        channels: 2,
        comments: Vec::new(),
        vendor: String::new(),
        metadata: OggMetadata::default(),
    };
    let mut voice = data.voice(48_000).expect("stereo voice");
    let mut left = vec![9.0; 6];
    let mut right = vec![9.0; 6];
    assert_eq!(voice.render_stereo(&mut left, &mut right), 4);
    assert_eq!(left, vec![1., 2., 3., 4., 0., 0.]);
    assert_eq!(right, vec![10., 20., 30., 40., 0., 0.]);
    assert!(voice.is_finished());
    let mut tail_left = vec![7.0; 4];
    let mut tail_right = vec![7.0; 4];
    assert_eq!(voice.render_stereo(&mut tail_left, &mut tail_right), 0);
    assert!(tail_left.iter().chain(&tail_right).all(|sample| *sample == 0.0));
}

#[test]
fn voice_release_fades_smoothly_to_zero_without_click() {
    let data = looping_data(vec![1.0; 16], 48_000, 4, 16);
    let mut voice = data.voice(48_000).expect("voice");
    let mut left = vec![0.0; 64];
    let mut right = vec![0.0; 64];
    assert_eq!(voice.render_stereo(&mut left, &mut right), 64);
    assert!(left.iter().all(|sample| (*sample - 1.0).abs() < 1e-6));
    let fade_frames = voice.release_frames();
    assert_eq!(fade_frames, 384); // 8 ms at 48 kHz
    voice.release();
    voice.release(); // idempotent while fade is active
    let capacity = fade_frames + 8;
    let mut fade_left = vec![2.0; capacity];
    let mut fade_right = vec![2.0; capacity];
    assert_eq!(voice.render_stereo(&mut fade_left, &mut fade_right), fade_frames);
    assert!(voice.is_finished());
    assert!((fade_left[0] - left[63]).abs() < 1.0 / 64.0); // continuous first sample
    assert!((fade_left[0] - 1.0).abs() < 1e-6);
    let max_step = 1.0 / (fade_frames - 1) as f32;
    for index in 0..fade_frames {
        assert!((fade_left[index] - fade_right[index]).abs() < 1e-7);
        assert!(fade_left[index] >= -1e-7 && fade_left[index] <= 1.0 + 1e-6);
        if index > 0 {
            let delta = fade_left[index] - fade_left[index - 1];
            assert!(delta <= 1e-7, "fade increased at {index}: {delta}");
            assert!(
                delta.abs() <= max_step + 1e-6,
                "fade step too large at {index}: {delta} > {max_step}"
            );
        }
    }
    assert!(fade_left[fade_frames - 1].abs() < 1e-7, "fade must end at zero");
    assert!(fade_left[fade_frames..].iter().all(|sample| *sample == 0.0));
    assert!(fade_right[fade_frames..].iter().all(|sample| *sample == 0.0));
    let mut after_left = vec![3.0; 4];
    let mut after_right = vec![3.0; 4];
    assert_eq!(voice.render_stereo(&mut after_left, &mut after_right), 0);
    assert!(after_left.iter().chain(&after_right).all(|sample| *sample == 0.0));
}

#[test]
fn voice_stop_and_retrigger_restart_cleanly() {
    let data = mono_data((0..100).map(|value| value as f32 * 0.01).collect(), 48_000);
    let mut voice = data.voice(48_000).expect("voice");
    let mut first_left = vec![0.0; 8];
    let mut first_right = vec![0.0; 8];
    assert_eq!(voice.render_stereo(&mut first_left, &mut first_right), 8);
    assert!(first_left[1] > 0.0);

    voice.release();
    voice.retrigger();
    assert!(!voice.is_finished());
    let mut retriggered_left = vec![0.0; 8];
    let mut retriggered_right = vec![0.0; 8];
    assert_eq!(voice.render_stereo(&mut retriggered_left, &mut retriggered_right), 8);
    assert_eq!(retriggered_left, first_left);
    assert_eq!(retriggered_right, first_right);

    voice.stop_immediately();
    assert!(voice.is_finished());
    let mut silence_left = vec![9.0; 4];
    let mut silence_right = vec![9.0; 4];
    assert_eq!(voice.render_stereo(&mut silence_left, &mut silence_right), 0);
    assert!(silence_left.iter().all(|sample| *sample == 0.0));
    assert!(silence_right.iter().all(|sample| *sample == 0.0));

    voice.reset();
    assert!(!voice.is_finished());
    let mut reset_left = vec![0.0; 8];
    let mut reset_right = vec![0.0; 8];
    assert_eq!(voice.render_stereo(&mut reset_left, &mut reset_right), 8);
    assert_eq!(reset_left, first_left);
}

#[test]
fn xml_parser_handles_real_attributes_unknown_fields_and_optional_ratio() {
    let xml = r#"
        <?xml version="1.0" encoding="UTF-8"?>
        <SoundBank id="Test-Bank" name="Test &amp; Demo" type="electricGuitar" description="ignored" tuning="40 45 50">
          <SamplesTree>
            <Node class="pick" future="x">
              <Node class="sustain">
                <Node class="down">
                  <Samples future="ignored">
                    <Sample midi="40" string="1" dynamic="f" option="none" dynamicIndex="10" unknown="x">
                      <Wave pickup="bridge" file="a.ogg" repitch="-12.5" gain="-3.5" ratio="0.5" future="x"/>
                      <Wave pickup="neck" file="b.ogg" repitch="7.8" gain="2.0"/>
                    </Sample>
                  </Samples>
                </Node>
              </Node>
            </Node>
          </SamplesTree>
        </SoundBank>
    "#;
    let (info, groups) = parse_samples_xml(xml).expect("XML parse");
    assert_eq!(info.id, "Test-Bank");
    assert_eq!(info.name, "Test & Demo");
    assert_eq!(info.kind, "electricGuitar");
    assert_eq!(info.tuning, vec![40, 45, 50]);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].path, vec!["pick", "sustain", "down"]);
    assert_eq!(groups[0].samples.len(), 1);
    let sample = &groups[0].samples[0];
    assert_eq!(sample.midi, 40);
    assert_eq!(sample.string, 1);
    assert_eq!(sample.dynamic, "f");
    assert_eq!(sample.dynamic_index, Some(10));
    assert_eq!(sample.option, "none");
    assert_eq!(sample.waves.len(), 2);
    assert_eq!(
        sample.waves[0],
        Wave {
            pickup: "bridge".to_string(),
            file: "a.ogg".to_string(),
            repitch: -12.5,
            gain_db: -3.5,
            ratio: Some(0.5),
        }
    );
    assert_eq!(sample.waves[1].repitch, 7.8);
    assert_eq!(sample.waves[1].ratio, None);
}

#[test]
fn real_tele_bank_decodes_amaudio_metadata_and_renders() {
    if !Path::new(TELE_BANK).exists() {
        eprintln!("skip real Tele-Guitar.gp7bank: not installed at {TELE_BANK}");
        return;
    }
    let bank = gp_rse::Bank::open(TELE_BANK).expect("open Tele-Guitar.gp7bank");
    assert_eq!(bank.header.version, 1);
    assert_eq!(bank.header.entry_count, 229);
    assert_eq!(bank.header.table_size, 13_220);
    assert_eq!(bank.header.table_offset, 25);
    assert_eq!(bank.info.id, "Tele-Guitar");
    assert_eq!(bank.info.name, "Tele");
    assert_eq!(bank.info.kind, "electricGuitar");
    assert_eq!(bank.info.tuning, vec![40, 45, 50, 55, 59, 64]);
    assert!(!bank.groups.is_empty());
    let total_samples: usize = bank.groups.iter().map(|group| group.samples.len()).sum();
    let total_waves: usize = bank
        .groups
        .iter()
        .flat_map(|group| &group.samples)
        .map(|sample| sample.waves.len())
        .sum();
    // Tele has 228 archive Ogg payloads: 114 <Sample> elements each own two
    // pickup <Wave> entries (228 Wave references in total).
    assert_eq!(total_samples, 114);
    assert_eq!(total_waves, 228);
    assert_eq!(bank.entries.len(), 229);

    let mut found = None;
    'search: for group in &bank.groups {
        for sample in &group.samples {
            for wave in &sample.waves {
                if wave.file == TELE_FILE {
                    found = Some((group, sample, wave));
                    break 'search;
                }
            }
        }
    }
    let (group, sample, wave) = found.expect("known Tele wave in Samples.xml");
    assert_eq!(group.path, vec!["finger", "sustain", "thumb"]);
    assert_eq!(sample.midi, 40);
    assert_eq!(sample.string, 1);
    assert_eq!(sample.dynamic, "f");
    assert_eq!(sample.dynamic_index, None);
    assert_eq!(sample.option, "none");
    assert_eq!(wave.pickup, "bridge");
    assert_eq!(wave.repitch, 0.0);
    assert_eq!(wave.gain_db, -1.0);
    assert_eq!(wave.ratio, None);

    let ogg = bank.ogg_bytes(TELE_FILE).expect("Ogg payload slice");
    assert_eq!(&ogg[..4], b"OggS");
    let data = bank.sample_data(TELE_FILE).expect("decode Tele sample");
    assert_eq!(data.sample_rate, 44_100);
    assert_eq!(data.channels, 1);
    assert_eq!(data.frames(), 210_507);
    assert_eq!(data.pcm.len(), 210_507);
    assert_eq!(decode_file(ogg).expect("decode_file alias").frames(), 210_507);
    assert!(data.pcm.iter().all(|sample| sample.is_finite()));
    let peak = data.pcm.iter().fold(0.0_f32, |acc, sample| acc.max(sample.abs()));
    assert!(peak > 0.001, "decoded PCM appears silent, peak={peak}");
    assert!(data.pcm.iter().any(|sample| *sample != 0.0));

    assert!(data.comments.iter().any(|(key, _)| key == "smpl"));
    assert!(data.comments.iter().any(|(key, _)| key == "cue "));
    assert!(!data.vendor.is_empty());
    let metadata = &data.metadata;
    let smpl = metadata.smpl.as_ref().expect("smpl metadata");
    assert_eq!(smpl.chunk_size, 60);
    assert_eq!(smpl.sample_period, 22_675);
    assert_eq!(smpl.midi_unity_note, 40);
    assert_eq!(smpl.num_sample_loops, 1);
    assert_eq!(
        smpl.loops,
        vec![SampleLoop {
            cue_point_id: 1,
            loop_type: 0,
            start: 156_414,
            end: 210_507,
            fraction: 0,
            play_count: 0,
        }]
    );
    assert!(metadata.has_loop());
    assert_eq!(metadata.loop_start(), 156_414);
    assert_eq!(metadata.loop_end(data.frames()), 210_507);
    let cue = metadata.cue.as_ref().expect("cue metadata");
    assert_eq!(cue.count, 2);
    assert_eq!(cue.points[0].chunk, *b"data");
    assert_eq!(cue.points[1].chunk, *b"data");
    assert_eq!(metadata.cue_point(0), 1024);
    assert_eq!(metadata.cue_point(1), 9041);
    assert_eq!(metadata.cue_point(2), 0);

    let mut voice = data.voice(48_000).expect("48 kHz voice");
    voice.set_pitch_semitones(1.0);
    let mut left = vec![0.0; 512];
    let mut right = vec![0.0; 512];
    assert_eq!(voice.render_stereo(&mut left, &mut right), 512);
    let rendered_peak = left.iter().fold(0.0_f32, |acc, sample| acc.max(sample.abs()));
    assert!(rendered_peak > 0.001);
    assert!(left.iter().zip(&right).all(|(l, r)| l.to_bits() == r.to_bits()));
    eprintln!(
        "REAL_TELE groups={} samples={} waves={} entries={} decoded={} frames@{} Hz ch={} pcm_peak={peak:.6} smpl_loop={}..{} cues={}..{} rendered_peak={rendered_peak:.6}",
        bank.groups.len(),
        total_samples,
        total_waves,
        bank.entries.len(),
        data.frames(),
        data.sample_rate,
        data.channels,
        metadata.loop_start(),
        metadata.loop_end(data.frames()),
        metadata.cue_point(0),
        metadata.cue_point(1),
    );
}
