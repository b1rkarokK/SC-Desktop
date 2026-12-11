use std::sync::atomic::{AtomicU64,Ordering};
#[derive(Default)]pub struct CloseGuard(AtomicU64);
impl CloseGuard {
    pub fn begin(&self)->u64{self.0.fetch_add(1,Ordering::SeqCst)+1}
    pub fn acknowledge(&self){self.0.fetch_add(1,Ordering::SeqCst);}
    pub fn pending(&self,ticket:u64)->bool{self.0.load(Ordering::SeqCst)==ticket}
}
#[cfg(test)]mod tests{
    #[test]fn response_and_new_requests_invalidate_old_timeouts(){let g=super::CloseGuard::default();let first=g.begin();g.acknowledge();assert!(!g.pending(first));let second=g.begin();assert!(g.pending(second));let third=g.begin();assert!(!g.pending(second));assert!(g.pending(third));}
}
