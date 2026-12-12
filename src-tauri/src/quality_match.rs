//! Conservative recording identity: metadata only narrows the search; audio decides.
pub fn timeline_match(reference:&[u16],candidate:&[u16])->bool {
    use crate::fingerprint::{best_match,SECS_PER_FRAME};
    let n=reference.len().min(candidate.len());
    let window=(10.0/SECS_PER_FRAME) as usize;
    let margin=(0.25/SECS_PER_FRAME).ceil() as usize;
    if n<window*3 || reference.len().abs_diff(candidate.len())>margin*2 {return false;}
    let mut offsets=Vec::new();
    for at in [margin,(n-window)/2,n-window-margin] {
        let a=&reference[at..at+window];
        // Silence or a constant tone cannot identify a recording.
        if a.iter().copied().collect::<std::collections::HashSet<_>>().len()<window/5 {return false;}
        let (ber,offset)=best_match(a,&candidate[at-margin..(at+window+margin).min(n)]);
        let shift=offset-margin as f32*SECS_PER_FRAME;
        if !ber.is_finite() || ber>0.22 || shift.abs()>0.12 {return false;}
        offsets.push(shift);
    }
    offsets.iter().copied().fold(f32::NEG_INFINITY,f32::max)-offsets.iter().copied().fold(f32::INFINITY,f32::min)<=0.10
}
pub fn better(candidate:&crate::audio_quality::Quality,current:Option<&crate::audio_quality::Quality>)->bool {
    current.map_or(true,|q|rank(candidate)>rank(q))
}
pub fn rank(q:&crate::audio_quality::Quality)->(bool,u32,u32) {
    (q.lossless,if q.lossless{u32::from(q.bit_depth.unwrap_or(0))}else{q.bitrate_kbps.unwrap_or(0)},q.sample_rate)
}
#[cfg(test)]mod tests {
    use super::*;
    #[test]fn three_regions_must_agree_without_timing_changes(){
        let a:Vec<u16>=(0..1800u32).map(|i|(i.wrapping_mul(2654435761)>>13) as u16).collect();
        assert!(timeline_match(&a,&a));
        let mut b=a.clone();for i in 700..1100 {b[i]^=0xffff;}
        assert!(!timeline_match(&a,&b));
        assert!(!timeline_match(&vec![0;1800],&vec![0;1800]));
        let mut shifted=vec![0;8];shifted.extend_from_slice(&a[..a.len()-8]);assert!(!timeline_match(&a,&shifted));
    }
}
