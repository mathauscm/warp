use super::*;

#[test]
fn elapsed_time_shows_minutes_and_seconds() {
    assert_eq!(format_elapsed(Duration::from_millis(3900)), "0:03");
    assert_eq!(format_elapsed(Duration::from_secs(125)), "2:05");
}

#[test]
fn the_latest_sound_is_at_the_right() {
    assert_eq!(visible_levels(&[0.1, 0.2, 0.3], 2), [0.2, 0.3]);
    assert_eq!(visible_levels(&[0.5], 3), [0., 0., 0.5]);
    assert_eq!(visible_levels(&[0.5], 0), [0f32; 0]);
}
