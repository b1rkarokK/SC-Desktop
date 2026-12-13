//! Floating-point decoding for lossless audio and MP4, preserving 24-bit samples.
use std::{io::{self,Read,Seek,SeekFrom,Cursor},sync::Arc,time::Duration};
use rodio::{Source,source::SeekError};
use symphonia::core::{audio::SampleBuffer,codecs::{Decoder,DecoderOptions},formats::{FormatReader,FormatOptions,SeekMode,SeekTo},io::{MediaSource,MediaSourceStream},meta::MetadataOptions,probe::Hint,units::{Time,TimeBase}};
struct Bytes(Cursor<super::Shared>);
impl Read for Bytes{fn read(&mut self,b:&mut[u8])->io::Result<usize>{self.0.read(b)}}
impl Seek for Bytes{fn seek(&mut self,p:SeekFrom)->io::Result<u64>{self.0.seek(p)}}
impl MediaSource for Bytes{fn is_seekable(&self)->bool{true}fn byte_len(&self)->Option<u64>{Some(self.0.get_ref().0.len() as u64)}}
pub(super) struct FloatDecoder {
    format:Box<dyn FormatReader>,decoder:Box<dyn Decoder>,id:u32,
    rate:u32,channels:u16,base:Option<TimeBase>,duration:Option<Duration>,
    buffer:Vec<f32>,at:usize,skip:u64,done:bool,
}
impl FloatDecoder {
    pub fn new(bytes:Arc<Vec<u8>>)->Result<Self,String>{
        let mut hint=Hint::new();hint.with_extension(if bytes.starts_with(b"fLaC"){"flac"}else{"mp4"});
        let mss=MediaSourceStream::new(Box::new(Bytes(Cursor::new(super::Shared(bytes)))),Default::default());
        let format=symphonia::default::get_probe().format(&hint,mss,&FormatOptions{enable_gapless:true,..Default::default()},&MetadataOptions::default()).map_err(|e|e.to_string())?.format;
        // AAC can supply its channel layout only after AudioSpecificConfig is decoded.
        // Missing container metadata does not mean that the audio track is absent.
        let (track,decoder)=format.tracks().iter().find_map(|t|{
            symphonia::default::get_codecs().make(&t.codec_params,&DecoderOptions::default()).ok().map(|d|(t,d))
        }).ok_or_else(||format!("No supported audio track (codecs: {:?})",format.tracks().iter().map(|t|t.codec_params.codec).collect::<Vec<_>>()))?;
        let id=track.id;let p=&track.codec_params;let rate=p.sample_rate.unwrap_or(44100);let channels=p.channels.map_or(2,|c|c.count()) as u16;
        let base=p.time_base;let duration=p.n_frames.zip(base).map(|(n,b)|{let t=b.calc_time(n);Duration::from_secs(t.seconds)+Duration::from_secs_f64(t.frac)});
        let mut source=Self{format,decoder,id,rate,channels,base,duration,buffer:vec![],at:0,skip:0,done:false};
        if !source.fill(){return Err("Audio has no decodable samples".into());}Ok(source)
    }
    fn fill(&mut self)->bool{
        if self.done{return false;}let mut errors=0;
        loop{
            let packet=match self.format.next_packet(){Ok(p)=>p,Err(_)=>{self.done=true;return false;}};
            if packet.track_id()!=self.id{continue;}
            let decoded=match self.decoder.decode(&packet){Ok(s)=>s,Err(_)=>{errors+=1;if errors>=3{self.done=true;return false;}continue;}};
            self.rate=decoded.spec().rate;self.channels=decoded.spec().channels.count() as u16;
            let mut samples=SampleBuffer::<f32>::new(decoded.capacity() as u64,*decoded.spec());samples.copy_interleaved_ref(decoded);
            self.buffer.clear();self.buffer.extend_from_slice(samples.samples());
            self.at=(self.skip as usize).min(self.buffer.len());self.skip-=self.at as u64;
            if self.at<self.buffer.len(){return true;}
        }
    }
}
impl Iterator for FloatDecoder{type Item=f32;fn next(&mut self)->Option<f32>{if self.at>=self.buffer.len()&&!self.fill(){return None;}let s=self.buffer[self.at];self.at+=1;Some(s)}}
impl Source for FloatDecoder{
    fn current_frame_len(&self)->Option<usize>{None}
    fn channels(&self)->u16{self.channels}
    fn sample_rate(&self)->u32{self.rate}
    fn total_duration(&self)->Option<Duration>{self.duration}
    fn try_seek(&mut self,pos:Duration)->Result<(),SeekError>{
        let time=Time{seconds:pos.as_secs(),frac:f64::from(pos.subsec_nanos())/1e9};
        let seek=self.format.seek(SeekMode::Accurate,SeekTo::Time{time,track_id:Some(self.id)}).map_err(|e|SeekError::Other(Box::new(e)))?;
        self.decoder.reset();self.buffer.clear();self.at=0;self.done=false;
        self.skip=self.base.map_or(0,|b|{let t=b.calc_time(seek.required_ts.saturating_sub(seek.actual_ts));((t.seconds as f64+t.frac)*f64::from(self.rate)).round() as u64})*u64::from(self.channels);
        Ok(())
    }
}
#[cfg(test)]mod tests{
    use super::*;
    #[test]fn aac_in_mp4_decodes_even_when_the_container_omits_channels(){
        let bytes=Arc::new(include_bytes!("../../tests/fixtures/aac.mp4").to_vec());
        let mss=MediaSourceStream::new(Box::new(Bytes(Cursor::new(super::super::Shared(bytes.clone())))),Default::default());
        let format=symphonia::default::get_probe().format(&Hint::new(),mss,&FormatOptions::default(),&MetadataOptions::default()).unwrap().format;
        let params=&format.default_track().unwrap().codec_params;
        assert!(params.channels.is_none(),"fixture must reproduce absent container channels");
        assert!(symphonia::default::get_codecs().make(&params,&DecoderOptions::default()).is_ok());
        let source=FloatDecoder::new(bytes).unwrap();assert_eq!(source.sample_rate(),44100);assert_eq!(source.channels(),2);assert!(source.count()>4000);
    }
    #[test]fn lossless_samples_below_16_bit_precision_survive_and_seeking_keeps_the_position(){
        let bytes=Arc::new(include_bytes!("../../tests/fixtures/flac24.mp4").to_vec());
        let samples:Vec<_>=FloatDecoder::new(bytes.clone()).unwrap().collect();
        assert_eq!(samples.len(),13230);let peak=samples.iter().copied().map(f32::abs).fold(0.0,f32::max);assert!(peak>1e-8&&peak<2e-6,"{peak}");
        let mut source=FloatDecoder::new(bytes).unwrap();source.try_seek(Duration::from_millis(50)).unwrap();let sought:Vec<_>=source.collect();
        assert_eq!(sought.len(),samples.len()-4410);assert_eq!(sought,&samples[4410..]);
    }
}
