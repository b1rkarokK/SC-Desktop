use std::collections::HashSet;

/// These ids are omitted from taste evidence, never treated as dislikes or bans.
pub fn excluded_tracks(ui: &serde_json::Value) -> HashSet<u64> {
    ui["waveTrainingExcluded"]
        .as_object()
        .into_iter()
        .flat_map(|lists| lists.values().take(1000))
        .flat_map(|entry| entry["trackIds"].as_array().into_iter().flatten())
        .take(100_000)
        .filter_map(|id| id.as_u64().filter(|id| *id > 0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exclusions_are_a_union_and_ignore_malformed_entries() {
        let ui = serde_json::json!({"waveTrainingExcluded":{"one":{"trackIds":[10,20,0,-1,"secret"]},"two":{"trackIds":[20,30]},"bad":false}});
        assert_eq!(excluded_tracks(&ui), HashSet::from([10, 20, 30]));
        assert!(excluded_tracks(&serde_json::json!({})).is_empty());
    }
    #[test]
    fn restoring_one_playlist_retains_shared_exclusions_from_another() {
        let mut ui = serde_json::json!({"waveTrainingExcluded":{"one":{"trackIds":[10,20]},"two":{"trackIds":[20,30]}}});
        ui["waveTrainingExcluded"].as_object_mut().unwrap().remove("one");
        assert_eq!(excluded_tracks(&ui), HashSet::from([20, 30]));
    }
}
