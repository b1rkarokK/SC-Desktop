//! One volume scale for native playback and the browser fallback.
//! No hidden attenuation: 100% is unity gain, 30% is 0.30, and only zero mutes.
pub fn gain(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn displayed_volume_is_applied_without_a_second_attenuation_curve() {
        for value in [0.0, 0.01, 0.1, 0.3, 0.5, 0.8, 1.0] {
            assert_eq!(super::gain(value), value);
        }
        assert_eq!(super::gain(-1.0), 0.0);
        assert_eq!(super::gain(2.0), 1.0);
        assert_eq!(super::gain(f32::NAN), 0.0);
    }
}
