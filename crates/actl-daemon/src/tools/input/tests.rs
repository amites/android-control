use super::super::*;
use super::search::*;

#[test]
fn target_context_drift_detects_foreground_orientation_and_bounds() {
    let portrait = Some(ScreenSize { width: 411.0, height: 914.0 });
    assert_eq!(target_context_drift(portrait, (205.0, 466.0), Some(false), Some(100), Some(100)), None);
    // unknown live probes don't block taps
    assert_eq!(target_context_drift(portrait, (205.0, 466.0), None, Some(100), None), None);
    // foreground app switched between tree read and tap
    assert_eq!(
        target_context_drift(portrait, (205.0, 466.0), Some(false), Some(100), Some(200)),
        Some(TargetDrift::ForegroundChanged)
    );
    // phone rotated from portrait to landscape before tap
    assert_eq!(
        target_context_drift(portrait, (205.0, 466.0), Some(true), Some(100), Some(100)),
        Some(TargetDrift::OrientationChanged)
    );
    // point outside screen bounds
    assert_eq!(
        target_context_drift(portrait, (500.0, 100.0), Some(false), Some(100), Some(100)),
        Some(TargetDrift::OutOfBounds)
    );
    assert_eq!(
        target_context_drift(portrait, (f64::NAN, 100.0), Some(false), Some(100), Some(100)),
        Some(TargetDrift::OutOfBounds)
    );
}
