//! Never mix per-track embeddings from different precision/model cache namespaces.
use std::collections::HashMap;
use crate::db::Db;
pub async fn coherent(db:&Db,selected:&str,positives:&[u64],current:HashMap<u64,Vec<f32>>)->HashMap<u64,Vec<f32>> {
    if crate::wave_core::reference_coverage(&current,positives)>=3 {return current;}
    let mut alternatives=Vec::new();
    for id in crate::wave_core::MODELS.into_iter().filter(|id|*id!="basic"&&*id!=selected) {
        if let Ok(cache)=db.wave_embeddings(crate::wave_core::cache_key(id)).await {alternatives.push(cache);}
    }
    crate::wave_core::coherent_cache(current,alternatives,positives)
}
