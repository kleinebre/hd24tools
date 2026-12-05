use super::AudioFrameRing;

#[test]
fn frame_ring_rejects_zero() {
    assert!(AudioFrameRing::try_new(0, 2).is_none());
    assert!(AudioFrameRing::try_new(4, 0).is_none());
}

#[test]
fn frame_ring_push_pop_round_trip() {
    let ring = AudioFrameRing::try_new(3, 2).unwrap();
    let (mut p, mut c) = ring.split();
    let mut out = [0.0f32; 2];
    let mut wample = 0u32;
    let mut generation = 0u64;
    assert!(!c.try_pop_frame(&mut wample, &mut generation, &mut out));
    assert!(p.try_push_frame(10, 1, &[1.0, 2.0]));
    assert!(p.try_push_frame(11, 1, &[3.0, 4.0]));
    assert!(c.try_pop_frame(&mut wample, &mut generation, &mut out));
    assert_eq!((wample, generation), (10, 1));
    assert_eq!(out, [1.0, 2.0]);
    assert!(c.try_pop_frame(&mut wample, &mut generation, &mut out));
    assert_eq!((wample, generation), (11, 1));
    assert_eq!(out, [3.0, 4.0]);
    assert!(!c.try_pop_frame(&mut wample, &mut generation, &mut out));
}

#[test]
fn frame_ring_overrun_underrun_counts() {
    let (mut p, mut c) = AudioFrameRing::try_new(2, 1).unwrap().split();
    let mut out = [0.0];
    let mut w = 0u32;
    let mut g = 0u64;
    assert!(!c.try_pop_frame(&mut w, &mut g, &mut out));
    assert_eq!(c.stats().underruns, 1);
    assert!(p.try_push_frame(1, 1, &[1.0]));
    assert!(p.try_push_frame(2, 1, &[2.0]));
    assert!(!p.try_push_frame(3, 1, &[3.0]));
    assert_eq!(p.stats().overruns, 1);
    assert!(c.try_pop_frame(&mut w, &mut g, &mut out));
    assert_eq!(w, 1);
    assert_eq!(out, [1.0]);
}

#[test]
fn frame_ring_clear_discards_frames() {
    let (mut p, mut c) = AudioFrameRing::try_new(4, 1).unwrap().split();
    let mut out = [0.0];
    let mut w = 0u32;
    let mut g = 0u64;
    assert!(p.try_push_frame(1, 1, &[1.0]));
    assert!(p.try_push_frame(2, 1, &[2.0]));
    c.clear();
    assert!(!c.try_pop_frame(&mut w, &mut g, &mut out));
}
