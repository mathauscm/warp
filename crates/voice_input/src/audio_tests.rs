use super::{ChunkBuffer, LevelMeter, downmix, resampled_len};

#[test]
fn downmixes_interleaved_channels() {
    assert_eq!(downmix(&[0.5, -0.5, 1.0, 0.0], 2), vec![0.0, 0.5]);
    assert_eq!(downmix(&[0.25, 0.75], 1), vec![0.25, 0.75]);
    assert_eq!(downmix(&[0.3, 0.3, 0.3], 0), vec![0.3, 0.3, 0.3]);
}

#[test]
fn chunks_callbacks_of_any_length_without_dropping_samples() {
    let mut buffer = ChunkBuffer::new(4);
    buffer.push(&[1.0, 2.0, 3.0]);
    assert_eq!(buffer.next_chunk(), None);
    buffer.push(&[4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0]);
    assert_eq!(buffer.next_chunk(), Some(vec![1.0, 2.0, 3.0, 4.0]));
    assert_eq!(buffer.next_chunk(), Some(vec![5.0, 6.0, 7.0, 8.0]));
    assert_eq!(buffer.next_chunk(), None);
    assert_eq!(
        buffer.take_remainder(),
        Some((vec![9.0, 10.0, 0.0, 0.0], 2))
    );
    assert_eq!(buffer.take_remainder(), None);
}

#[test]
fn counts_resampled_samples() {
    assert_eq!(resampled_len(480, 16_000. / 48_000.), 160);
    assert_eq!(resampled_len(100, 16_000. / 24_000.), 67);
    assert_eq!(resampled_len(10, 2.), 20);
}

#[test]
fn measures_loudness_at_regular_moments() {
    // 5 samples per level.
    let mut meter = LevelMeter::new(100);
    meter.push(&[0.0; 7]);
    meter.push(&[0.0; 3]);
    meter.push(&[0.9; 5]);
    meter.push(&[0.03; 5]);
    meter.push(&[0.9; 4]);
    let levels = meter.latest(10);
    assert_eq!(levels.len(), 4);
    assert_eq!(levels[..3], [0.0, 0.0, 1.0]);
    assert!(levels[3] > 0.0 && levels[3] < 1.0);
    assert_eq!(meter.latest(2), levels[2..]);
}
