use hott_theorem_finder::{
    BoundedRewriteResult, CommonReductResult, RewriteSearchLimits, search_bounded_rewrite,
    search_common_reduct, semiring_identity_candidates, terms_up_to_depth,
};

fn main() {
    let candidates = semiring_identity_candidates(&terms_up_to_depth(3, 1));
    let limits = RewriteSearchLimits::default();
    let mut old_proved = 0;
    let mut new_proved = 0;
    let mut old_nodes = 0;
    let mut new_nodes = 0;

    for (index, candidate) in candidates.iter().enumerate() {
        let old = search_bounded_rewrite(&format!("old_{index}"), candidate, limits)
            .expect("baseline proof must pass the checker");
        let missed = match old {
            BoundedRewriteResult::Proved(proof) => {
                old_proved += 1;
                old_nodes += proof.nodes_expanded();
                false
            }
            BoundedRewriteResult::NotProved { nodes_expanded } => {
                old_nodes += nodes_expanded;
                true
            }
        };

        match search_common_reduct(&format!("joined_{index}"), candidate, limits)
            .expect("joined proof must pass the checker")
        {
            CommonReductResult::Proved {
                proof,
                meeting_term,
                left_steps,
                right_steps,
            } => {
                new_proved += 1;
                new_nodes += proof.nodes_expanded();
                if missed {
                    println!("recovered: {candidate:?}");
                    println!("  meeting term: {meeting_term:?}");
                    println!("  path lengths: {left_steps} + {right_steps}");
                    println!("  expansions: {}", proof.nodes_expanded());
                    println!("  dependencies: {:?}", proof.dependencies());
                    println!("  checked Core bytes: {}", proof.checked_core_size());
                }
            }
            CommonReductResult::NotProved { nodes_expanded } => {
                new_nodes += nodes_expanded;
                println!("not proved: {candidate:?}");
            }
        }
    }

    println!("depth-1 identity classes: {}", candidates.len());
    println!("one-sided proved: {old_proved}");
    println!("two-sided proved: {new_proved}");
    println!("one-sided expansions: {old_nodes}");
    println!("two-sided expansions: {new_nodes}");
}
