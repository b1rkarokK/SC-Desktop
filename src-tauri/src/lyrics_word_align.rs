//! Align existing lyrics to recognized, timed words. Never replace the text with ASR output.
use crate::api::lyrics::{Line,Word};
#[derive(Clone,Debug)]
pub struct HeardWord {pub text:String,pub start_ms:u64,pub end_ms:u64,pub confidence:f32}
fn key(text:&str)->String{text.chars().filter(|c|c.is_alphanumeric()).flat_map(char::to_lowercase).map(|c|if c=='ё'{'е'}else{c}).collect()}
fn offsets(text:&str)->Vec<(usize,usize)>{let mut out=Vec::new();let mut start=None;for(i,c)in text.char_indices(){if c.is_whitespace(){if let Some(at)=start.take(){out.push((at,i));}}else if start.is_none(){start=Some(i);}}if let Some(at)=start{out.push((at,text.len()));}out}
pub fn align(lines:&[Line],heard:&[HeardWord])->Option<Vec<Line>> {
    let target:Vec<(usize,usize,String)>=lines.iter().enumerate().flat_map(|(i,l)|offsets(&l.text).into_iter().map(move|(at,end)|(i,at,key(&l.text[at..end])))).filter(|(_,_,k)|!k.is_empty()).collect();
    let heard:Vec<_>=heard.iter().filter(|w|w.confidence>=0.35&&w.end_ms>w.start_ms).collect();
    if target.len()<8||target.len()>1800||heard.len()>4000||heard.len()<8{return None;}
    let keys:Vec<_>=heard.iter().map(|w|key(&w.text)).collect();let width=heard.len()+1;
    let mut dp=vec![0u16;(target.len()+1)*width];
    let matches=|i:usize,j:usize|target[i].2==keys[j] && lines[target[i].0].start_ms.map_or(true,|at|at.abs_diff(heard[j].start_ms)<=12_000);
    for i in 0..target.len(){for j in 0..heard.len(){dp[(i+1)*width+j+1]=if matches(i,j){dp[i*width+j]+1}else{dp[i*width+j+1].max(dp[(i+1)*width+j])};}}
    let matched=usize::from(*dp.last()?);if matched*100<target.len()*60{return None;}
    let(mut i,mut j)=(target.len(),heard.len());let mut mapping=vec![None;target.len()];
    while i>0&&j>0{if matches(i-1,j-1)&&dp[i*width+j]==dp[(i-1)*width+j-1]+1{mapping[i-1]=Some(j-1);i-=1;j-=1;}else if dp[(i-1)*width+j]>=dp[i*width+j-1]{i-=1;}else{j-=1;}}
    let mut out=lines.to_vec();let mut timed=0;
    for (line,l) in out.iter_mut().enumerate(){
        let indices:Vec<_>=target.iter().enumerate().filter(|(_,t)|t.0==line).map(|(i,_)|i).collect();
        if indices.is_empty(){continue;}
        let words:Vec<_>=indices.iter().filter_map(|i|mapping[*i].map(|j|(*i,heard[j]))).collect();
        if words.len()*100<indices.len()*75||words.len()<2{continue;}
        l.start_ms=words.first().map(|(_,w)|w.start_ms);l.end_ms=words.last().map(|(_,w)|w.end_ms);
        // Partial lines keep their complete original text, without invented word timings.
        if words.len()==indices.len(){l.words=words.into_iter().enumerate().map(|(at,(i,w))|{
            let start=if at==0{0}else{target[i].1};let end=indices.get(at+1).map_or(l.text.len(),|next|target[*next].1);
            Word{text:l.text[start..end].to_owned(),start_ms:w.start_ms,end_ms:w.end_ms}
        }).collect();timed+=1;}
    }
    (timed>=2).then_some(out)
}
#[cfg(test)]mod tests {
    use super::*;
    fn line(text:&str)->Line{Line{text:text.into(),start_ms:None,end_ms:None,words:vec![]}}
    #[test]fn static_text_uses_heard_times_and_preserves_every_word(){
        let lines=vec![line("Тихий вечер за моим окном"),line("Снова музыка играет в доме")];
        let heard:Vec<_>=lines.iter().flat_map(|l|l.text.split_whitespace()).enumerate().map(|(i,s)|HeardWord{text:s.into(),start_ms:3000+i as u64*410,end_ms:3200+i as u64*410,confidence:0.9}).collect();
        let result=align(&lines,&heard).unwrap();assert_eq!(result[0].words[0].start_ms,3000);assert_eq!(result[1].words[1].start_ms,5460);
        assert_eq!(result.iter().map(|l|&l.text).collect::<Vec<_>>(),lines.iter().map(|l|&l.text).collect::<Vec<_>>());
        assert_eq!(result[0].words.iter().map(|w|w.text.as_str()).collect::<String>(),lines[0].text);
        let mut unrelated=heard;for w in &mut unrelated{w.text="другой".into();}assert!(align(&lines,&unrelated).is_none());
    }
}
