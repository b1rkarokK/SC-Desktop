//! Gentle tonal depth, independent from loudness normalization and speed.
use crate::equalizer_config::{EqConfig,ParametricBand};
pub fn depth(amount:u8)->EqConfig {
    let x=f32::from(amount.min(100))/100.0;
    EqConfig{enabled:amount>0,mode:crate::equalizer_config::EqMode::Parametric,preamp:0.0,preset:"depth".into(),
        parametric:vec![band(55.0,2.0*x,0.7),band(250.0,-1.0*x,0.9),band(3000.0,1.5*x,0.8),band(10000.0,1.0*x,0.7)],..Default::default()}.normalized()
}
fn band(hz:f32,gain:f32,q:f32)->ParametricBand {ParametricBand{enabled:true,hz,gain,q}}
#[cfg(test)]mod tests {
    #[test]fn depth_is_bounded_without_hidden_preamp_or_static_attenuation(){
        let off=super::depth(0);assert!(!off.enabled);assert!(off.parametric.iter().all(|b|b.gain==0.0));
        let full=super::depth(255);assert_eq!(full.preamp,0.0);assert!(full.parametric.iter().all(|b|b.gain.abs()<=2.0&&b.q>0.0));
    }
}
