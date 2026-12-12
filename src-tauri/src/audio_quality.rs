//! File evidence only: never infer lossless or bitrate from a URL/filename.
use serde::{Deserialize,Serialize};
/// A preference, never evidence of the format actually received.
#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Mode { Stream, High, Lossless, Best }
impl Mode {
    pub fn startup(ui:&serde_json::Value)->Self{if ui["qualityStart"].as_str()==Some("wait"){Self::from_ui(ui)}else{Self::Stream}}
    pub fn from_ui(ui:&serde_json::Value)->Self {
        match ui["audioQuality"].as_str() {Some("high")=>Self::High,Some("lossless")=>Self::Lossless,Some("best")=>Self::Best,_=>Self::Stream}
    }
    pub fn prefers_original(self)->bool {self!=Self::Stream}
    pub fn satisfied(self,quality:Option<&Quality>)->bool {
        match self {Self::Lossless=>quality.is_some_and(|q|q.lossless),Self::High=>quality.is_some_and(|q|q.lossless||q.bitrate_kbps.is_some_and(|b|b>=if q.codec=="AAC"{256}else{320})),_=>true}
    }
    pub fn key(self)->&'static str {match self {Self::Stream=>"stream",Self::High=>"high",Self::Lossless=>"lossless",Self::Best=>"best"}}
}
#[derive(Debug,Clone,Serialize,Deserialize,PartialEq,Eq)]
pub struct Quality {
    pub codec:String,
    pub lossless:bool,
    pub bitrate_kbps:Option<u32>,
    pub sample_rate:u32,
    pub bit_depth:Option<u8>,
}
pub fn inspect(data:&[u8])->Option<Quality> {
    if data.get(4..8)==Some(b"ftyp"){return inspect_mp4(data);}
    if data.starts_with(b"fLaC") {
        if data.len()<42 || data[4]&127!=0 || data[5..8]!=[0,0,34] { return None; }
        let packed=u64::from_be_bytes(data[18..26].try_into().ok()?);
        let rate=(packed>>44) as u32;let depth=(((packed>>36)&31)+1) as u8;
        let samples=packed&0xfffffffff;
        if rate==0 || samples==0 || depth<4 {return None;}
        return Some(Quality{codec:"FLAC".into(),lossless:true,bitrate_kbps:None,sample_rate:rate,bit_depth:Some(depth)});
    }
    if data.starts_with(b"RIFF") && data.get(8..12)==Some(b"WAVE") {
        let mut at=12usize;
        while let Some(head)=data.get(at..at.checked_add(8)?) {
            let size=u32::from_le_bytes(head[4..8].try_into().ok()?) as usize;
            let start=at.checked_add(8)?;let end=start.checked_add(size)?;
            let chunk=data.get(start..end)?;
            if &head[..4]==b"fmt " && chunk.len()>=16 {
                let format=u16::from_le_bytes(chunk[..2].try_into().ok()?);
                let rate=u32::from_le_bytes(chunk[4..8].try_into().ok()?);
                let depth=u16::from_le_bytes(chunk[14..16].try_into().ok()?);
                if ![1,3].contains(&format)||rate==0||depth==0||depth>64 {return None;}
                return Some(Quality{codec:"WAV".into(),lossless:true,bitrate_kbps:None,sample_rate:rate,bit_depth:Some(depth as u8)});
            }
            at=end.checked_add(size&1)?;
        }
        return None;
    }
    adts(data).or_else(||mp3(data))
}
fn adts(data:&[u8])->Option<Quality>{
    let mut at=0usize;let mut rate=0u32;let mut samples=0u64;let mut count=0;
    while at<data.len(){
        let h=data.get(at..at.checked_add(7)?)?;
        if h[0]!=255||h[1]&0xf6!=0xf0{return None;}
        let index=usize::from((h[2]>>2)&15);
        let hz=*[96000,88200,64000,48000,44100,32000,24000,22050,16000,12000,11025,8000,7350].get(index)?;
        if rate!=0&&rate!=hz{return None;}rate=hz;
        let len=(usize::from(h[3]&3)<<11)|(usize::from(h[4])<<3)|usize::from(h[5]>>5);
        if len<if h[1]&1==1{7}else{9}{return None;}
        at=at.checked_add(len)?;if at>data.len(){return None;}
        samples+=1024*u64::from((h[6]&3)+1);count+=1;
    }
    if count<3{return None;}
    Some(Quality{codec:"AAC".into(),lossless:false,bitrate_kbps:Some(((data.len() as u64*8*u64::from(rate)+samples*500)/(samples*1000)) as u32),sample_rate:rate,bit_depth:None})
}
fn mp3(data:&[u8])->Option<Quality> {
    let mut at=0;
    if data.starts_with(b"ID3") {
        let head=data.get(..10)?;
        if head[6..10].iter().any(|x|x&128!=0) {return None;}
        let size=head[6..10].iter().fold(0usize,|n,b|(n<<7)|usize::from(*b));
        at=10usize.checked_add(size)?.checked_add(if head[5]&16!=0 {10}else{0})?;
    }
    let mut count=0u64;let mut samples=0u64;let mut bytes=0u64;let mut rate=0;
    while at<data.len() {
        if data.len()-at==128 && data[at..].starts_with(b"TAG") {break;}
        let h=data.get(at..at+4)?;
        if h[0]!=255||h[1]&0xe0!=0xe0||h[1]&6!=2 {return None;}
        let version=(h[1]>>3)&3;if version==1 {return None;}
        let index=usize::from(h[2]>>4);if index==0||index==15 {return None;}
        let r=usize::from((h[2]>>2)&3);if r==3 {return None;}
        let hz=[44100,48000,32000][r]/match version {3=>1,2=>2,_=>4};
        if rate!=0&&rate!=hz {return None;}rate=hz;
        let kbps=if version==3 {[0,32,40,48,56,64,80,96,112,128,160,192,224,256,320][index]}
            else {[0,8,16,24,32,40,48,56,64,80,96,112,128,144,160][index]};
        let length=((if version==3 {144000}else{72000})*kbps/hz+u32::from((h[2]>>1)&1)) as usize;
        at=at.checked_add(length)?;if at>data.len(){return None;}
        bytes+=length as u64;samples+=if version==3 {1152}else{576};count+=1;
    }
    if count<3 {return None;}
    let bitrate=((bytes*8*u64::from(rate)+samples*500)/(samples*1000)) as u32;
    Some(Quality{codec:"MP3".into(),lossless:false,bitrate_kbps:Some(bitrate),sample_rate:rate,bit_depth:None})
}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn requested_quality_never_proves_actual_quality(){
        let mp3=Quality{codec:"MP3".into(),lossless:false,bitrate_kbps:Some(320),sample_rate:44100,bit_depth:None};
        let flac=Quality{codec:"FLAC".into(),lossless:true,bitrate_kbps:None,sample_rate:44100,bit_depth:Some(16)};
        assert!(Mode::High.satisfied(Some(&mp3)));assert!(!Mode::Lossless.satisfied(Some(&mp3)));
        assert!(Mode::High.satisfied(Some(&flac)));assert!(Mode::Lossless.satisfied(Some(&flac)));
        assert!(!Mode::High.satisfied(None));assert!(!Mode::Lossless.satisfied(None));
        assert_eq!(Mode::from_ui(&serde_json::json!({"audioQuality":"best"})),Mode::Best);
        assert_eq!(Mode::from_ui(&serde_json::json!({"audioQuality":"unknown"})),Mode::Stream);
    }
    #[test]fn verifies_mp3_frames_not_claimed_filename_or_one_false_sync(){
        let size=144000*320/44100;let mut bytes=vec![0u8;size*4];
        for at in (0..bytes.len()).step_by(size){bytes[at..at+4].copy_from_slice(&[255,251,224,0]);}
        let q=inspect(&bytes).unwrap();assert_eq!(q.bitrate_kbps,Some(320));assert!(!q.lossless);
        assert!(inspect(b"claimed.flac").is_none());bytes.truncate(bytes.len()-1);assert!(inspect(&bytes).is_none());
    }
    #[test]fn flac_streaminfo_carries_rate_and_depth(){
        let mut bytes=vec![0u8;42];bytes[..8].copy_from_slice(b"fLaC\x80\x00\x00\x22");
        let packed=(96000u64<<44)|(1<<41)|(23<<36)|96000;
        bytes[18..26].copy_from_slice(&packed.to_be_bytes());let q=inspect(&bytes).unwrap();
        assert!(q.lossless);assert_eq!(q.sample_rate,96000);assert_eq!(q.bit_depth,Some(24));
    }
}

/// Use the same MP4 demuxer as playback, rather than trusting a URL or label.
fn inspect_mp4(data:&[u8])->Option<Quality>{
    use symphonia::core::{codecs::{CODEC_TYPE_AAC,CODEC_TYPE_FLAC,CODEC_TYPE_MP3},formats::FormatOptions,io::MediaSourceStream,meta::MetadataOptions,probe::Hint};
    let source=MediaSourceStream::new(Box::new(std::io::Cursor::new(data.to_vec())),Default::default());
    let mut hint=Hint::new();hint.with_extension("mp4");
    let probe=symphonia::default::get_probe().format(&hint,source,&FormatOptions::default(),&MetadataOptions::default()).ok()?;
    let p=&probe.format.default_track()?.codec_params;
    let rate=p.sample_rate.filter(|r|*r>0)?;
    let (codec,lossless)=match p.codec {CODEC_TYPE_FLAC=>("FLAC",true),CODEC_TYPE_AAC=>("AAC",false),CODEC_TYPE_MP3=>("MP3",false),_=>return None};
    let bitrate=p.n_frames.zip(p.time_base).and_then(|(frames,base)|{let time=base.calc_time(frames);let seconds=time.seconds as f64+time.frac;(seconds>0.0).then(||(data.len() as f64*8.0/seconds/1000.0).round() as u32)});
    Some(Quality{codec:codec.into(),lossless,bitrate_kbps:bitrate,sample_rate:rate,bit_depth:if lossless{p.bits_per_sample.and_then(|d|u8::try_from(d).ok())}else{None}})
}

#[cfg(test)]mod mp4_tests {
    use super::*;
    #[test]fn flac_in_mp4_reports_its_real_parameters_and_decodes_to_the_end(){
        let bytes=include_bytes!("../tests/fixtures/flac24.mp4");let quality=inspect(bytes).unwrap();
        assert_eq!(quality.codec,"FLAC");assert!(quality.lossless);assert_eq!(quality.sample_rate,44100);assert_eq!(quality.bit_depth,Some(24));
        let decoded=crate::audio_decode::open(std::sync::Arc::new(bytes.to_vec())).unwrap();
        use rodio::Source;assert_eq!(decoded.channels(),2);assert_eq!(decoded.sample_rate(),44100);
        assert_eq!(decoded.count(),13230);
    }
    #[test]fn an_aac_fallback_is_not_marked_lossless(){
        let q=inspect(include_bytes!("../tests/fixtures/aac.mp4")).unwrap();assert_eq!(q.codec,"AAC");assert!(!q.lossless);assert_eq!(q.sample_rate,44100);assert_eq!(q.bit_depth,None);
    }
    #[test]fn damaged_mp4_is_not_quality_evidence(){assert!(inspect(b"\0\0\0\x10ftypmp42").is_none());}
}
