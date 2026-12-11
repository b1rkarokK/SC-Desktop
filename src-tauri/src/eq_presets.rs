//! One factory catalog for graphic and parametric EQ; no implicit gain compensation.
use serde::{Deserialize,Serialize};
use std::sync::OnceLock;
use crate::equalizer_config::{EqConfig,EqMode,ParametricBand};
#[derive(Deserialize,Serialize,Clone)]
pub struct Preset {pub id:String,pub title:String,pub group:String,pub description:String,pub gains:[f32;10],pub preamp:f32,pub parametric:Vec<ParametricBand>}
pub fn catalog()->&'static [Preset] {
    static CATALOG:OnceLock<Vec<Preset>>=OnceLock::new();
    CATALOG.get_or_init(||serde_json::from_str(include_str!("eq_presets.json")).expect("built-in EQ preset catalog"))
}
pub fn apply(id:&str,mode:EqMode,strength:u8)->Option<EqConfig> {
    let p=catalog().iter().find(|p|p.id==id)?;
    let strength=strength.min(150);let scale=f32::from(strength)/100.0;
    Some(EqConfig{enabled:true,mode,preset:id.to_owned(),preset_strength:strength,preamp:p.preamp*scale,
        gains:p.gains.map(|v|v*scale),parametric:p.parametric.iter().cloned().map(|mut b|{b.gain*=scale;b}).collect()}.normalized())
}
#[cfg(test)]mod tests {
    use super::*;
    #[test]fn every_named_preset_supports_both_modes_and_valid_intensities_without_hidden_attenuation(){
        let mut ids=std::collections::HashSet::new();assert!(catalog().len()>=20);
        for preset in catalog(){assert!(ids.insert(&preset.id));assert!(!preset.description.is_empty());
            for mode in [EqMode::Graphic,EqMode::Parametric]{for strength in [0,50,100,150] {
                let eq=apply(&preset.id,mode,strength).unwrap();assert_eq!(eq.mode,mode);assert_eq!(eq.preamp,0.0);assert_eq!(eq.clone().normalized(),eq);
                assert!(eq.parametric.len()<=8);assert!(eq.gains.iter().all(|v|v.is_finite()&&v.abs()<=12.0));
                if strength==0 {assert!(eq.gains.iter().all(|v|*v==0.0));assert!(eq.parametric.iter().all(|b|b.gain==0.0));}
                if preset.id!="flat" {assert!(!eq.parametric.is_empty());}
            }}
        }
        assert!(apply("unknown",EqMode::Graphic,100).is_none());
    }
}
