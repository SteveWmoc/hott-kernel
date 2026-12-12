//! Bounded multi-step rewriting with kernel-checked proof reconstruction.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::{
    BridgeError, DIRECT_AXIOMS, DirectSearchResult, EquationCandidate, LemmaLibrary, SemiringAxiom,
    Term, check_candidate_with_library, check_candidate_with_proof,
    kernel_bridge::{render_candidate_term, render_open_axiom_application, wrap_candidate_lambdas},
    search::{Pattern, match_pattern, search_direct_axiom},
};

/// Resource bounds for the first multi-step proof search.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RewriteSearchLimits {
    pub max_steps: usize,
    pub max_term_size: usize,
    pub max_term_depth: usize,
    pub max_nodes: usize,
}

impl Default for RewriteSearchLimits {
    fn default() -> Self {
        Self {
            max_steps: 3,
            max_term_size: 7,
            max_term_depth: 3,
            max_nodes: 1_000,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ContextFrame {
    AddLeft { right: Term },
    AddRight { left: Term },
    MulLeft { right: Term },
    MulRight { left: Term },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RewriteRule {
    Axiom(SemiringAxiom),
    Lemma(usize),
}

impl RewriteRule {
    fn specification(self, library: &LemmaLibrary) -> (Pattern, Pattern, usize) {
        match self {
            Self::Axiom(axiom) => axiom.specification(),
            Self::Lemma(index) => library.lemmas()[index].specification(),
        }
    }

    fn name(self, library: &LemmaLibrary) -> &str {
        match self {
            Self::Axiom(axiom) => axiom.name(),
            Self::Lemma(index) => library.lemmas()[index].name(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RewriteStep {
    source: Term,
    target: Term,
    axiom_source: Term,
    axiom_target: Term,
    rule: RewriteRule,
    arguments: Vec<Term>,
    forward: bool,
    context: Vec<ContextFrame>,
}

fn instantiate_pattern(pattern: &Pattern, substitution: &[Option<Term>]) -> Option<Term> {
    match pattern {
        Pattern::Meta(index) => substitution.get(*index)?.clone(),
        Pattern::Zero => Some(Term::Zero),
        Pattern::One => Some(Term::One),
        Pattern::Add(left, right) => Some(Term::Add(
            Box::new(instantiate_pattern(left, substitution)?),
            Box::new(instantiate_pattern(right, substitution)?),
        )),
        Pattern::Mul(left, right) => Some(Term::Mul(
            Box::new(instantiate_pattern(left, substitution)?),
            Box::new(instantiate_pattern(right, substitution)?),
        )),
    }
}

fn root_rewrites(term: &Term, library: &LemmaLibrary) -> Vec<RewriteStep> {
    let mut rewrites = Vec::new();

    let rules = DIRECT_AXIOMS
        .into_iter()
        .map(RewriteRule::Axiom)
        .chain((0..library.lemmas().len()).map(RewriteRule::Lemma));
    for rule in rules {
        let (lhs, rhs, arity) = rule.specification(library);

        for forward in [true, false] {
            let (source_pattern, target_pattern) =
                if forward { (&lhs, &rhs) } else { (&rhs, &lhs) };
            let mut substitution = vec![None; arity];

            if !match_pattern(source_pattern, term, &mut substitution) {
                continue;
            }

            let Some(target) = instantiate_pattern(target_pattern, &substitution) else {
                continue;
            };
            let Some(arguments) = substitution.into_iter().collect::<Option<Vec<_>>>() else {
                continue;
            };

            if target == *term {
                continue;
            }

            rewrites.push(RewriteStep {
                source: term.clone(),
                target: target.clone(),
                axiom_source: term.clone(),
                axiom_target: target,
                rule,
                arguments,
                forward,
                context: Vec::new(),
            });
        }
    }

    rewrites
}

fn within_limits(term: &Term, limits: RewriteSearchLimits) -> bool {
    term.size() <= limits.max_term_size && term.depth() <= limits.max_term_depth
}

fn rewrites_at_any_subterm(
    term: &Term,
    limits: RewriteSearchLimits,
    library: &LemmaLibrary,
) -> Vec<RewriteStep> {
    let mut by_target = BTreeMap::new();

    for step in root_rewrites(term, library) {
        if within_limits(&step.target, limits) {
            by_target.entry(step.target.clone()).or_insert(step);
        }
    }

    match term {
        Term::Add(left, right) => {
            for mut step in rewrites_at_any_subterm(left, limits, library) {
                let source = Term::Add(Box::new(step.source.clone()), right.clone());
                let target = Term::Add(Box::new(step.target.clone()), right.clone());
                if within_limits(&target, limits) {
                    step.source = source;
                    step.target = target.clone();
                    step.context.push(ContextFrame::AddLeft {
                        right: (**right).clone(),
                    });
                    by_target.entry(target).or_insert(step);
                }
            }

            for mut step in rewrites_at_any_subterm(right, limits, library) {
                let source = Term::Add(left.clone(), Box::new(step.source.clone()));
                let target = Term::Add(left.clone(), Box::new(step.target.clone()));
                if within_limits(&target, limits) {
                    step.source = source;
                    step.target = target.clone();
                    step.context.push(ContextFrame::AddRight {
                        left: (**left).clone(),
                    });
                    by_target.entry(target).or_insert(step);
                }
            }
        }
        Term::Mul(left, right) => {
            for mut step in rewrites_at_any_subterm(left, limits, library) {
                let source = Term::Mul(Box::new(step.source.clone()), right.clone());
                let target = Term::Mul(Box::new(step.target.clone()), right.clone());
                if within_limits(&target, limits) {
                    step.source = source;
                    step.target = target.clone();
                    step.context.push(ContextFrame::MulLeft {
                        right: (**right).clone(),
                    });
                    by_target.entry(target).or_insert(step);
                }
            }

            for mut step in rewrites_at_any_subterm(right, limits, library) {
                let source = Term::Mul(left.clone(), Box::new(step.source.clone()));
                let target = Term::Mul(left.clone(), Box::new(step.target.clone()));
                if within_limits(&target, limits) {
                    step.source = source;
                    step.target = target.clone();
                    step.context.push(ContextFrame::MulRight {
                        left: (**left).clone(),
                    });
                    by_target.entry(target).or_insert(step);
                }
            }
        }
        Term::Var(_) | Term::Zero | Term::One => {}
    }

    by_target.into_values().collect()
}

fn render_symmetry(
    candidate: &EquationCandidate,
    source: &Term,
    target: &Term,
    proof: String,
) -> String {
    format!(
        "(app (app (app (ref eq_symm) {}) {}) {proof})",
        render_candidate_term(source, candidate),
        render_candidate_term(target, candidate)
    )
}

fn render_transitivity(
    candidate: &EquationCandidate,
    source: &Term,
    middle: &Term,
    target: &Term,
    first: String,
    second: String,
) -> String {
    format!(
        "(app (app (app (app (app (ref eq_trans) {}) {}) {}) {first}) {second})",
        render_candidate_term(source, candidate),
        render_candidate_term(middle, candidate),
        render_candidate_term(target, candidate)
    )
}

fn render_congruence(
    candidate: &EquationCandidate,
    frame: &ContextFrame,
    source: &Term,
    target: &Term,
    proof: String,
) -> (Term, Term, String) {
    let (outer_source, outer_target, function) = match frame {
        ContextFrame::AddLeft { right } => (
            Term::Add(Box::new(source.clone()), Box::new(right.clone())),
            Term::Add(Box::new(target.clone()), Box::new(right.clone())),
            format!(
                "(lam hole (app (app (ref add) (ref hole)) {}))",
                render_candidate_term(right, candidate)
            ),
        ),
        ContextFrame::AddRight { left } => (
            Term::Add(Box::new(left.clone()), Box::new(source.clone())),
            Term::Add(Box::new(left.clone()), Box::new(target.clone())),
            format!(
                "(lam hole (app (app (ref add) {}) (ref hole)))",
                render_candidate_term(left, candidate)
            ),
        ),
        ContextFrame::MulLeft { right } => (
            Term::Mul(Box::new(source.clone()), Box::new(right.clone())),
            Term::Mul(Box::new(target.clone()), Box::new(right.clone())),
            format!(
                "(lam hole (app (app (ref mul) (ref hole)) {}))",
                render_candidate_term(right, candidate)
            ),
        ),
        ContextFrame::MulRight { left } => (
            Term::Mul(Box::new(left.clone()), Box::new(source.clone())),
            Term::Mul(Box::new(left.clone()), Box::new(target.clone())),
            format!(
                "(lam hole (app (app (ref mul) {}) (ref hole)))",
                render_candidate_term(left, candidate)
            ),
        ),
    };

    let lifted = format!(
        "(app (app (app (app (ref eq_ap) {function}) {}) {}) {proof})",
        render_candidate_term(source, candidate),
        render_candidate_term(target, candidate)
    );

    (outer_source, outer_target, lifted)
}

fn render_step(
    candidate: &EquationCandidate,
    step: &RewriteStep,
    library: &LemmaLibrary,
) -> String {
    let raw = render_open_axiom_application(candidate, step.rule.name(library), &step.arguments);
    let mut source = step.axiom_source.clone();
    let mut target = step.axiom_target.clone();
    let mut proof = if step.forward {
        raw
    } else {
        render_symmetry(candidate, &target, &source, raw)
    };

    for frame in &step.context {
        let lifted = render_congruence(candidate, frame, &source, &target, proof);
        source = lifted.0;
        target = lifted.1;
        proof = lifted.2;
    }

    debug_assert_eq!(source, step.source);
    debug_assert_eq!(target, step.target);
    proof
}

fn reconstruct_path(
    start: &Term,
    goal: &Term,
    parents: &BTreeMap<Term, (Term, RewriteStep)>,
) -> Vec<RewriteStep> {
    let mut current = goal.clone();
    let mut reversed = Vec::new();

    while current != *start {
        let (previous, step) = parents
            .get(&current)
            .expect("reached search node must have a parent");
        reversed.push(step.clone());
        current = previous.clone();
    }

    reversed.reverse();
    reversed
}

fn render_path(
    candidate: &EquationCandidate,
    steps: &[RewriteStep],
    library: &LemmaLibrary,
) -> String {
    let first = steps.first().expect("successful rewrite path is nonempty");
    let mut proof = render_step(candidate, first, library);
    let source = first.source.clone();
    let mut middle = first.target.clone();

    for step in &steps[1..] {
        debug_assert_eq!(middle, step.source);
        let next_proof = render_step(candidate, step, library);
        proof = render_transitivity(candidate, &source, &middle, &step.target, proof, next_proof);
        middle = step.target.clone();
    }

    wrap_candidate_lambdas(candidate, proof)
}

fn path_dependencies(
    steps: &[RewriteStep],
    library: &LemmaLibrary,
) -> (Vec<SemiringAxiom>, BTreeMap<String, usize>) {
    let mut axioms = BTreeSet::new();
    let mut lemma_uses = BTreeMap::new();
    for step in steps {
        match step.rule {
            RewriteRule::Axiom(axiom) => {
                axioms.insert(axiom);
            }
            RewriteRule::Lemma(index) => {
                let lemma = &library.lemmas()[index];
                axioms.extend(lemma.dependencies().iter().copied());
                *lemma_uses.entry(lemma.name().to_owned()).or_insert(0) += 1;
            }
        }
    }
    (axioms.into_iter().collect(), lemma_uses)
}

/// A kernel-checked proof found by bounded multi-step rewriting.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoundedRewriteProof {
    steps: usize,
    nodes_expanded: usize,
    dependencies: Vec<SemiringAxiom>,
    lemma_uses: BTreeMap<String, usize>,
    proof_term: String,
    checked_core_size: usize,
}

impl BoundedRewriteProof {
    #[must_use]
    pub const fn steps(&self) -> usize {
        self.steps
    }

    #[must_use]
    pub const fn nodes_expanded(&self) -> usize {
        self.nodes_expanded
    }

    #[must_use]
    pub fn dependencies(&self) -> &[SemiringAxiom] {
        &self.dependencies
    }

    /// Retained lemma applications on the successful path, by declaration name.
    #[must_use]
    pub const fn lemma_uses(&self) -> &BTreeMap<String, usize> {
        &self.lemma_uses
    }

    #[must_use]
    pub fn proof_term(&self) -> &str {
        &self.proof_term
    }

    #[must_use]
    pub const fn checked_core_size(&self) -> usize {
        self.checked_core_size
    }
}

/// Result of the bounded rewrite prover.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BoundedRewriteResult {
    Proved(BoundedRewriteProof),
    NotProved { nodes_expanded: usize },
}

/// Searches for a short equational derivation and kernel-checks every success.
///
/// Direct one-axiom proofs are retained as the baseline fast path. Remaining
/// candidates are explored breadth-first using forward/reverse axiom rewrites
/// at any subterm. Reverse rewrites use equality symmetry, nested rewrites use
/// function congruence, and multi-step paths use equality transitivity.
pub fn search_bounded_rewrite(
    declaration_name: &str,
    candidate: &EquationCandidate,
    limits: RewriteSearchLimits,
) -> Result<BoundedRewriteResult, BridgeError> {
    if let DirectSearchResult::Proved(proof) = search_direct_axiom(declaration_name, candidate)? {
        return Ok(BoundedRewriteResult::Proved(BoundedRewriteProof {
            steps: 1,
            nodes_expanded: 0,
            dependencies: proof.dependencies().to_vec(),
            lemma_uses: BTreeMap::new(),
            proof_term: proof.proof_term().to_owned(),
            checked_core_size: proof.checked_core_size(),
        }));
    }

    let library = &LemmaLibrary::default();
    let start = candidate.lhs().clone();
    let goal = candidate.rhs().clone();
    let mut queue = VecDeque::from([(start.clone(), 0usize)]);
    let mut seen = BTreeSet::from([start.clone()]);
    let mut parents = BTreeMap::new();
    let mut nodes_expanded = 0usize;

    while let Some((current, depth)) = queue.pop_front() {
        if depth >= limits.max_steps || nodes_expanded >= limits.max_nodes {
            continue;
        }

        nodes_expanded += 1;

        for step in rewrites_at_any_subterm(&current, limits, library) {
            let next = step.target.clone();
            if !seen.insert(next.clone()) {
                continue;
            }

            parents.insert(next.clone(), (current.clone(), step));

            if next == goal {
                let steps = reconstruct_path(&start, &goal, &parents);
                let proof_term = render_path(candidate, &steps, library);
                let core = check_candidate_with_proof(declaration_name, candidate, &proof_term)?;
                let (dependencies, lemma_uses) = path_dependencies(&steps, library);

                return Ok(BoundedRewriteResult::Proved(BoundedRewriteProof {
                    steps: steps.len(),
                    nodes_expanded,
                    dependencies,
                    lemma_uses,
                    proof_term,
                    checked_core_size: core.len(),
                }));
            }

            queue.push_back((next, depth + 1));
        }
    }

    Ok(BoundedRewriteResult::NotProved { nodes_expanded })
}

/// Result of two-sided bounded rewriting.
///
/// Both frontiers use the same rewrite rules as the one-sided baseline.
/// A successful derivation is checked in the original equation's orientation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommonReductResult {
    Proved {
        proof: BoundedRewriteProof,
        meeting_term: Term,
        left_steps: usize,
        right_steps: usize,
    },
    NotProved {
        nodes_expanded: usize,
    },
}

fn reverse_step(mut step: RewriteStep) -> RewriteStep {
    std::mem::swap(&mut step.source, &mut step.target);
    std::mem::swap(&mut step.axiom_source, &mut step.axiom_target);
    step.forward = !step.forward;
    step
}

/// Search both sides for a common reachable term and check the joined proof.
///
/// The existing direct-axiom fast path uses zero graph expansions. Unlike the
/// historical baseline, both endpoints must satisfy the term limits and even
/// a direct proof must fit the step limit. The node budget counts expansions
/// across both frontiers, not the number of discovered terms or kernel work.
/// Every returned path has at most `max_steps` edges in total. The first
/// admissible intersection in deterministic FIFO order wins; no optimality
/// claim is made. Unbound rewrite metavariables are still rejected.
pub fn search_common_reduct(
    declaration_name: &str,
    candidate: &EquationCandidate,
    limits: RewriteSearchLimits,
) -> Result<CommonReductResult, BridgeError> {
    search_with_lemmas(
        declaration_name,
        candidate,
        limits,
        &LemmaLibrary::default(),
    )
}

/// Two-sided search over the base axioms and independently checked lemmas.
///
/// Uses the same bounds, frontier ordering and reconstruction as the baseline.
/// Axioms win ties between identical rewrite targets; retained lemmas are
/// considered in insertion order. A lemma application counts as one graph
/// edge, not as one primitive axiom application. Dependencies include the
/// underlying axioms of every used lemma. The full library is rechecked with
/// the final proof, even if the direct-axiom fast path succeeds.
pub fn search_with_lemmas(
    declaration_name: &str,
    candidate: &EquationCandidate,
    limits: RewriteSearchLimits,
    library: &LemmaLibrary,
) -> Result<CommonReductResult, BridgeError> {
    let roots = [candidate.lhs().clone(), candidate.rhs().clone()];
    if limits.max_steps == 0 || roots.iter().any(|term| !within_limits(term, limits)) {
        return Ok(CommonReductResult::NotProved { nodes_expanded: 0 });
    }

    if let DirectSearchResult::Proved(proof) = search_direct_axiom(declaration_name, candidate)? {
        let checked_core_size = if library.lemmas().is_empty() {
            proof.checked_core_size()
        } else {
            check_candidate_with_library(declaration_name, candidate, proof.proof_term(), library)?
                .len()
        };
        return Ok(CommonReductResult::Proved {
            proof: BoundedRewriteProof {
                steps: 1,
                nodes_expanded: 0,
                dependencies: proof.dependencies().to_vec(),
                lemma_uses: BTreeMap::new(),
                proof_term: proof.proof_term().to_owned(),
                checked_core_size,
            },
            meeting_term: roots[1].clone(),
            left_steps: 1,
            right_steps: 0,
        });
    }

    let mut queue = VecDeque::from([(0usize, roots[0].clone()), (1, roots[1].clone())]);
    let mut depths = [
        BTreeMap::from([(roots[0].clone(), 0usize)]),
        BTreeMap::from([(roots[1].clone(), 0usize)]),
    ];
    let mut parents = [BTreeMap::new(), BTreeMap::new()];
    let mut nodes_expanded = 0usize;

    while let Some((side, current)) = queue.pop_front() {
        if nodes_expanded >= limits.max_nodes {
            break;
        }

        let depth = depths[side][&current];
        if depth >= limits.max_steps {
            continue;
        }

        nodes_expanded += 1;
        let other = 1 - side;
        for step in rewrites_at_any_subterm(&current, limits, library) {
            let next = step.target.clone();
            if depths[side].contains_key(&next) {
                continue;
            }

            let next_depth = depth + 1;
            depths[side].insert(next.clone(), next_depth);
            parents[side].insert(next.clone(), (current.clone(), step));

            // Subtraction avoids overflowing when caller-supplied bounds
            // are very large. next_depth is already within max_steps.
            if let Some(&other_depth) = depths[other].get(&next)
                && other_depth <= limits.max_steps - next_depth
            {
                let mut steps = reconstruct_path(&roots[0], &next, &parents[0]);
                let right_path = reconstruct_path(&roots[1], &next, &parents[1]);
                let left_steps = steps.len();
                let right_steps = right_path.len();
                steps.extend(right_path.into_iter().rev().map(reverse_step));
                let proof_term = render_path(candidate, &steps, library);
                let core = check_candidate_with_library(
                    declaration_name,
                    candidate,
                    &proof_term,
                    library,
                )?;
                let (dependencies, lemma_uses) = path_dependencies(&steps, library);

                return Ok(CommonReductResult::Proved {
                    proof: BoundedRewriteProof {
                        steps: steps.len(),
                        nodes_expanded,
                        dependencies,
                        lemma_uses,
                        proof_term,
                        checked_core_size: core.len(),
                    },
                    meeting_term: next,
                    left_steps,
                    right_steps,
                });
            }

            queue.push_back((side, next));
        }
    }

    Ok(CommonReductResult::NotProved { nodes_expanded })
}

#[cfg(test)]
mod common_reduct_tests {
    use super::{
        BoundedRewriteResult, CommonReductResult, RewriteSearchLimits, search_bounded_rewrite,
        search_common_reduct,
    };
    use crate::{EquationCandidate, Term, semiring_identity_candidates, terms_up_to_depth};

    fn mul(left: Term, right: Term) -> Term {
        Term::Mul(Box::new(left), Box::new(right))
    }

    fn add(left: Term, right: Term) -> Term {
        Term::Add(Box::new(left), Box::new(right))
    }

    fn survivor() -> EquationCandidate {
        EquationCandidate::new(mul(Term::Var(0), Term::Zero), mul(Term::Zero, Term::Var(1)))
            .unwrap()
    }

    #[test]
    fn common_reduct_recovers_all_nine_survivors() {
        let candidates = semiring_identity_candidates(&terms_up_to_depth(3, 1));
        let limits = RewriteSearchLimits::default();
        assert_eq!(candidates.len(), 42);
        let mut recovered = 0;

        for (index, candidate) in candidates.iter().enumerate() {
            let baseline =
                search_bounded_rewrite(&format!("old_{index}"), candidate, limits).unwrap();
            let result =
                search_common_reduct(&format!("joined_{index}"), candidate, limits).unwrap();
            let CommonReductResult::Proved {
                proof,
                meeting_term,
                left_steps,
                right_steps,
            } = result
            else {
                panic!("common-reduct search missed {candidate:?}");
            };
            assert_eq!(proof.steps(), left_steps + right_steps);
            assert!(proof.steps() <= limits.max_steps);
            assert!(proof.nodes_expanded() <= limits.max_nodes);
            assert!(proof.checked_core_size() > 0);
            if matches!(baseline, BoundedRewriteResult::NotProved { .. }) {
                recovered += 1;
                assert_eq!(meeting_term, Term::Zero);
                assert_eq!((left_steps, right_steps), (1, 1));
            }
        }

        assert_eq!(recovered, 9);
    }

    #[test]
    fn joins_and_reverses_nested_paths_deterministically() {
        let candidate = EquationCandidate::new(
            add(mul(Term::Var(0), Term::Zero), Term::Var(2)),
            add(mul(Term::Zero, Term::Var(1)), Term::Var(2)),
        )
        .unwrap();
        let limits = RewriteSearchLimits::default();
        let first = search_common_reduct("nested_join", &candidate, limits).unwrap();
        let second = search_common_reduct("nested_join", &candidate, limits).unwrap();
        assert_eq!(first, second);
        let CommonReductResult::Proved {
            proof,
            meeting_term,
            left_steps,
            right_steps,
        } = first
        else {
            panic!("expected a nested common reduct");
        };
        assert_eq!(meeting_term, add(Term::Zero, Term::Var(2)));
        assert_eq!((left_steps, right_steps), (1, 1));
        assert_eq!(proof.steps(), 2);
        assert!(proof.checked_core_size() > 0);
    }

    #[test]
    fn combined_step_and_expansion_budgets_are_enforced() {
        let candidate = survivor();
        let limits = RewriteSearchLimits::default();
        for (max_steps, max_nodes) in [(1, 1000), (3, 0), (3, 1)] {
            let result = search_common_reduct(
                "bounded_join",
                &candidate,
                RewriteSearchLimits {
                    max_steps,
                    max_nodes,
                    ..limits
                },
            )
            .unwrap();
            let CommonReductResult::NotProved { nodes_expanded } = result else {
                panic!("combined budget was exceeded");
            };
            assert!(nodes_expanded <= max_nodes);
        }

        let result = search_common_reduct(
            "exact_budget",
            &candidate,
            RewriteSearchLimits {
                max_steps: 2,
                max_nodes: 2,
                ..limits
            },
        )
        .unwrap();
        assert!(matches!(result, CommonReductResult::Proved { .. }));
    }

    #[test]
    fn endpoint_and_zero_step_limits_apply_to_direct_proofs() {
        let candidate =
            EquationCandidate::new(Term::Var(0), add(Term::Var(0), Term::Zero)).unwrap();
        let limits = RewriteSearchLimits::default();
        for restricted in [
            RewriteSearchLimits {
                max_steps: 0,
                ..limits
            },
            RewriteSearchLimits {
                max_term_size: 1,
                ..limits
            },
            RewriteSearchLimits {
                max_term_depth: 0,
                ..limits
            },
        ] {
            assert_eq!(
                search_common_reduct("restricted_direct", &candidate, restricted).unwrap(),
                CommonReductResult::NotProved { nodes_expanded: 0 }
            );
        }

        let result = search_common_reduct(
            "direct_no_expansions",
            &candidate,
            RewriteSearchLimits {
                max_nodes: 0,
                ..limits
            },
        )
        .unwrap();
        let CommonReductResult::Proved { proof, .. } = result else {
            panic!("direct proof should not require expansions");
        };
        assert_eq!(proof.nodes_expanded(), 0);
    }

    #[test]
    fn negative_examples_are_not_proved() {
        let limits = RewriteSearchLimits::default();
        for (lhs, rhs) in [
            (Term::Var(0), Term::Zero),
            (Term::Zero, Term::One),
            (
                mul(Term::Var(0), Term::Var(1)),
                mul(Term::Var(1), Term::Var(0)),
            ),
        ] {
            let candidate = EquationCandidate::new(lhs, rhs).unwrap();
            assert!(matches!(
                search_common_reduct("negative_join", &candidate, limits).unwrap(),
                CommonReductResult::NotProved { .. }
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BoundedRewriteResult, RewriteSearchLimits, search_bounded_rewrite};
    use crate::{EquationCandidate, Term, semiring_identity_candidates, terms_up_to_depth};

    #[test]
    fn proves_left_additive_identity_using_symmetry_and_commutativity() {
        let candidate = EquationCandidate::new(
            Term::Var(0),
            Term::Add(Box::new(Term::Zero), Box::new(Term::Var(0))),
        )
        .unwrap();

        let result =
            search_bounded_rewrite("left_add_zero", &candidate, RewriteSearchLimits::default())
                .unwrap();

        let BoundedRewriteResult::Proved(proof) = result else {
            panic!("bounded rewriting should prove left additive identity");
        };

        assert!(proof.steps() <= 3);
        assert!(proof.checked_core_size() > 0);
    }

    #[test]
    fn depth_one_coverage_rises_from_fifteen_to_thirty_three() {
        let terms = terms_up_to_depth(3, 1);
        let candidates = semiring_identity_candidates(&terms);

        assert_eq!(candidates.len(), 42);

        let proved = candidates
            .iter()
            .enumerate()
            .filter(|(index, candidate)| {
                matches!(
                    search_bounded_rewrite(
                        &format!("rewrite_{index}"),
                        candidate,
                        RewriteSearchLimits::default(),
                    )
                    .unwrap(),
                    BoundedRewriteResult::Proved(_)
                )
            })
            .count();

        assert_eq!(proved, 33);
    }
}
