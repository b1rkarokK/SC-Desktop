use serde::{Deserialize, Serialize};

pub const EQ_BANDS: [f32; 10] = [32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
pub const MAX_PARAMETRIC_BANDS: usize = 8;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EqMode { Parametric, #[default] #[serde(other)] Graphic }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ParametricBand { pub enabled: bool, pub hz: f32, pub gain: f32, pub q: f32 }
impl Default for ParametricBand {
    fn default() -> Self { Self { enabled: true, hz: 1000.0, gain: 0.0, q: 1.0 } }
}
impl ParametricBand {
    pub fn normalized(mut self) -> Self {
        self.hz = finite(self.hz, 1000.0).clamp(20.0, 20000.0);
        self.gain = finite(self.gain, 0.0).clamp(-12.0, 12.0);
        self.q = finite(self.q, 1.0).clamp(0.2, 12.0);
        self
    }
}
fn finite(value: f32, fallback: f32) -> f32 { if value.is_finite() { value } else { fallback } }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EqConfig {
    pub enabled: bool,
    pub preamp: f32,
    pub gains: [f32; 10],
    pub preset: String,
    pub preset_strength:u8,
    pub mode: EqMode,
    pub parametric: Vec<ParametricBand>,
}
impl Default for EqConfig {
    fn default() -> Self {
        Self { enabled: false, preamp: 0.0, gains: [0.0; 10], preset: "flat".into(), preset_strength:100, mode: EqMode::Graphic, parametric: Vec::new() }
    }
}
impl EqConfig {
    /// Old clients cannot represent the new curve; an explicit graphic mode can
    /// switch it, while omitted fields must not erase saved parametric bands.
    pub fn from_peer(current: &Self, value: &serde_json::Value) -> Option<Self> {
        let mut incoming: Self=serde_json::from_value(value.clone()).ok()?;
        let legacy=value.get("mode").is_none();
        if legacy && current.mode==EqMode::Parametric {return None;}
        if value.get("parametric").is_none(){incoming.parametric=current.parametric.clone();}
        if legacy {incoming.preamp=current.preamp;}
        Some(incoming.normalized())
    }
    pub fn normalized(mut self) -> Self {
        self.preset_strength=self.preset_strength.min(150);
        self.preamp = finite(self.preamp, 0.0).clamp(-60.0, 24.0);
        for gain in &mut self.gains { *gain = finite(*gain, 0.0).clamp(-12.0, 12.0); }
        self.parametric = self.parametric.into_iter().take(MAX_PARAMETRIC_BANDS).map(ParametricBand::normalized).collect();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn previous_versions_keep_the_same_graphic_equalizer_and_preamp() {
        let old = r#"{"enabled":true,"preamp":6,"gains":[4,4,4,0,0,0,0,4,4.5,5.5],"preset":"custom"}"#;
        let config: EqConfig = serde_json::from_str(old).unwrap();
        assert_eq!(config.mode, EqMode::Graphic); assert_eq!(config.preamp, 6.0); assert!(config.parametric.is_empty());
        assert_eq!(config.clone().normalized(), config);
    }
    #[test]
    fn nonfinite_values_and_excessive_filters_cannot_poison_the_audio_chain() {
        let config = EqConfig { preamp: f32::INFINITY,
            parametric: vec![ParametricBand { enabled: true, hz: f32::NAN, gain: 99.0, q: 0.0 }; 100], ..Default::default() }.normalized();
        assert_eq!(config.preamp, 0.0); assert_eq!(config.parametric.len(), 8);
        assert_eq!(config.parametric[0].hz, 1000.0); assert_eq!(config.parametric[0].gain, 12.0); assert_eq!(config.parametric[0].q, 0.2);
    }
    #[test]
    fn legacy_peers_cannot_erase_a_parametric_profile_or_the_positive_preamp() {
        let current=EqConfig{mode:EqMode::Parametric,preamp:6.0,parametric:vec![ParametricBand::default()],..Default::default()};
        let mut legacy=serde_json::to_value(EqConfig::default()).unwrap();
        legacy.as_object_mut().unwrap().remove("mode");legacy.as_object_mut().unwrap().remove("parametric");
        assert!(EqConfig::from_peer(&current,&legacy).is_none());
        let graphic=EqConfig{mode:EqMode::Graphic,..current.clone()};
        let received=EqConfig::from_peer(&graphic,&legacy).unwrap();
        assert_eq!(received.preamp,6.0);assert_eq!(received.parametric,current.parametric);
    }
    #[test]
    fn an_explicit_graphic_peer_preserves_the_saved_advanced_bands() {
        let current=EqConfig{mode:EqMode::Parametric,parametric:vec![ParametricBand::default()],..Default::default()};
        let mut graphic=serde_json::to_value(EqConfig::default()).unwrap();graphic.as_object_mut().unwrap().remove("parametric");
        let received=EqConfig::from_peer(&current,&graphic).unwrap();
        assert_eq!(received.mode,EqMode::Graphic);assert_eq!(received.parametric,current.parametric);
    }
}
