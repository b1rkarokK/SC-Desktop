//! Windows mixer policy, separate from the application's own volume slider.
use std::collections::{HashMap,HashSet};
#[derive(Clone,Copy,Debug)]
pub struct Level {pub gain:f32,pub muted:bool}
impl Level {pub fn same(self,other:Self)->bool{(self.gain-other.gain).abs()<0.0001&&self.muted==other.muted}}
pub struct Observation {pub id:String,pub level:Level,pub native:bool,pub active:bool}
#[derive(Default)]pub struct Group {pub level:Option<Level>,previous:HashMap<String,Level>}
impl Group {
    pub fn target(&mut self,observations:&[Observation])->Option<Level> {
        let changed=observations.iter().filter(|s|self.previous.get(&s.id).is_some_and(|old|!old.same(s.level)))
            .max_by_key(|s|(s.active,s.native));
        if let Some(s)=changed {self.level=Some(s.level);}
        if self.level.is_none(){self.level=observations.iter().max_by_key(|s|(s.native,s.active)).map(|s|s.level);}
        let ids:HashSet<_>=observations.iter().map(|s|s.id.as_str()).collect();self.previous.retain(|id,_|ids.contains(id.as_str()));
        self.level
    }
    pub fn applied(&mut self,id:String,actual:Level){self.previous.insert(id,actual);}
}
/// A process name is not ownership: follow the returned parent graph, rejecting cycles.
pub fn descendant(mut pid:u32,root:u32,parents:&HashMap<u32,u32>)->bool {
    let mut visited=HashSet::new();
    for _ in 0..64 {if pid==root{return true;}if pid==0||!visited.insert(pid){return false;}let Some(parent)=parents.get(&pid)else{return false;};pid=*parent;}
    false
}
#[cfg(test)]mod tests {
    use super::*;
    fn obs(id:&str,gain:f32,muted:bool,native:bool)->Observation{Observation{id:id.into(),level:Level{gain,muted},native,active:true}}
    fn sync(g:&mut Group,observations:&[Observation])->Level {let level=g.target(observations).unwrap();for o in observations{g.applied(o.id.clone(),level);}level}
    #[test]fn an_existing_native_level_is_inherited_by_a_new_webview_session(){
        let mut g=Group::default();sync(&mut g,&[obs("native",0.3,false,true)]);
        let t=sync(&mut g,&[obs("native",0.3,false,true),obs("web",1.0,false,false)]);assert_eq!(t.gain,0.3);
    }
    #[test]fn changing_either_engine_and_mute_updates_the_whole_group_without_feedback(){
        let mut g=Group::default();sync(&mut g,&[obs("native",0.3,false,true),obs("web",1.0,false,false)]);
        let t=sync(&mut g,&[obs("native",0.3,false,true),obs("web",0.65,true,false)]);assert_eq!(t.gain,0.65);assert!(t.muted);
        let t=sync(&mut g,&[obs("native",0.65,true,true),obs("web",0.65,true,false)]);assert_eq!(t.gain,0.65);
        let t=sync(&mut g,&[obs("native",0.2,false,true),obs("web",0.65,true,false)]);assert_eq!(t.gain,0.2);assert!(!t.muted);
        sync(&mut g,&[]);assert_eq!(sync(&mut g,&[obs("reopened",1.0,false,true)]).gain,0.2);
    }
    #[test]fn unrelated_processes_and_cycles_do_not_belong_to_the_player(){
        let parents=HashMap::from([(20,10),(30,20),(40,99),(50,60),(60,50)]);
        assert!(descendant(10,10,&parents));assert!(descendant(30,10,&parents));assert!(!descendant(40,10,&parents));assert!(!descendant(50,10,&parents));
    }
}
