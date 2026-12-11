use serde::Serialize;
#[derive(Clone,Serialize,Debug,PartialEq)]
pub struct Status {pub days:usize,pub required:usize,pub updated_at:Option<i64>}
pub fn status(now:i64,required:usize,snapshots:&[(i64,i64,bool)])->Status {
    let today=now.div_euclid(86400);let start=today-required as i64+1;
    let mut days=std::collections::HashSet::new();let mut updated_at=None;
    for &(day,at,nonempty) in snapshots {if nonempty&&day>=start&&day<=today {days.insert(day);updated_at=Some(updated_at.map_or(at,|old:i64|old.max(at)));}}
    Status{days:days.len(),required,updated_at}
}
#[cfg(test)]mod tests {
    use super::*;
    #[test]fn periods_use_only_unique_nonempty_days_inside_their_own_window(){
        let history=[(100,10,true),(100,11,true),(99,9,true),(93,8,true),(75,7,true),(1,5,true),(101,999,true),(98,15,false)];
        let week=status(100*86400,7,&history);assert_eq!(week.days,2);assert_eq!(week.updated_at,Some(11));
        assert_eq!(status(100*86400,30,&history).days,4);assert_eq!(status(100*86400,365,&history).days,5);
    }
}
