//! In-memory retention of independently kernel-checked semiring discoveries.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    BridgeError, CommonReductResult, EquationCandidate, RewriteSearchLimits, SemiringAxiom, Term,
    search::Pattern, search_common_reduct,
};

/// A retained transparent theorem, discovered against the original ten axioms.
///
/// Fields are private: callers cannot manufacture a checked lemma or change
/// its proof independently of its proposition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RetainedLemma {
    candidate: EquationCandidate,
    name: String,
    proof_term: String,
    dependencies: Vec<SemiringAxiom>,
    discovery_steps: usize,
    discovery_nodes: usize,
}

impl RetainedLemma {
    #[must_use]
    pub const fn candidate(&self) -> &EquationCandidate {
        &self.candidate
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn proof_term(&self) -> &str {
        &self.proof_term
    }

    #[must_use]
    pub fn dependencies(&self) -> &[SemiringAxiom] {
        &self.dependencies
    }

    #[must_use]
    pub const fn discovery_steps(&self) -> usize {
        self.discovery_steps
    }

    #[must_use]
    pub const fn discovery_nodes(&self) -> usize {
        self.discovery_nodes
    }

    pub(crate) fn specification(&self) -> (Pattern, Pattern, usize) {
        let mut variables = BTreeSet::new();
        self.candidate.lhs().collect_variables(&mut variables);
        self.candidate.rhs().collect_variables(&mut variables);
        let indices: BTreeMap<_, _> = variables
            .into_iter()
            .enumerate()
            .map(|(index, variable)| (variable, index))
            .collect();
        (
            term_pattern(self.candidate.lhs(), &indices),
            term_pattern(self.candidate.rhs(), &indices),
            indices.len(),
        )
    }
}

fn term_pattern(term: &Term, indices: &BTreeMap<u32, usize>) -> Pattern {
    match term {
        Term::Var(variable) => Pattern::Meta(indices[variable]),
        Term::Zero => Pattern::Zero,
        Term::One => Pattern::One,
        Term::Add(left, right) => Pattern::Add(
            Box::new(term_pattern(left, indices)),
            Box::new(term_pattern(right, indices)),
        ),
        Term::Mul(left, right) => Pattern::Mul(
            Box::new(term_pattern(left, indices)),
            Box::new(term_pattern(right, indices)),
        ),
    }
}

/// Append-only library with stable insertion-order identifiers.
///
/// This first slice retains only discoveries made without any retained lemmas,
/// so all stored proofs are independently checkable against the base theory.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LemmaLibrary {
    lemmas: Vec<RetainedLemma>,
}

impl LemmaLibrary {
    #[must_use]
    pub fn lemmas(&self) -> &[RetainedLemma] {
        &self.lemmas
    }

    /// Discover and retain the canonical variable-renaming representative.
    ///
    /// Returns the existing index for a duplicate, a new index for a checked
    /// discovery, or None when the bounded search fails. The initial experiment
    /// permits at most three distinct free variables; larger inputs return None
    /// before the factorial renaming quotient is attempted.
    /// A duplicate lookup does not perform search or consume the search budget.
    pub fn discover(
        &mut self,
        candidate: &EquationCandidate,
        limits: RewriteSearchLimits,
    ) -> Result<Option<usize>, BridgeError> {
        let mut variables = BTreeSet::new();
        candidate.lhs().collect_variables(&mut variables);
        candidate.rhs().collect_variables(&mut variables);
        if variables.len() > 3 {
            return Ok(None);
        }

        let candidate = candidate.canonicalize_variables();
        if let Some(index) = self
            .lemmas
            .iter()
            .position(|lemma| lemma.candidate == candidate)
        {
            return Ok(Some(index));
        }

        let index = self.lemmas.len();
        let name = format!("retained_lemma_{index}");
        let CommonReductResult::Proved { proof, .. } =
            search_common_reduct(&name, &candidate, limits)?
        else {
            return Ok(None);
        };

        self.lemmas.push(RetainedLemma {
            candidate,
            name,
            proof_term: proof.proof_term().to_owned(),
            dependencies: proof.dependencies().to_vec(),
            discovery_steps: proof.steps(),
            discovery_nodes: proof.nodes_expanded(),
        });
        Ok(Some(index))
    }
}

#[cfg(test)]
mod tests {
    use super::LemmaLibrary;
    use crate::{
        CommonReductResult, EquationCandidate, RewriteSearchLimits, SemiringAxiom, Term,
        check_candidate_with_library, search_common_reduct, search_with_lemmas,
    };

    fn add(left: Term, right: Term) -> Term {
        Term::Add(Box::new(left), Box::new(right))
    }

    fn mul(left: Term, right: Term) -> Term {
        Term::Mul(Box::new(left), Box::new(right))
    }

    fn left_identity(variable: u32) -> EquationCandidate {
        EquationCandidate::new(Term::Var(variable), add(Term::Zero, Term::Var(variable))).unwrap()
    }

    #[test]
    fn discovers_deduplicates_and_preserves_provenance() {
        let mut library = LemmaLibrary::default();
        let limits = RewriteSearchLimits::default();
        assert_eq!(
            library.discover(&left_identity(7), limits).unwrap(),
            Some(0)
        );
        assert_eq!(
            library.discover(&left_identity(2), limits).unwrap(),
            Some(0)
        );
        let lemma = &library.lemmas()[0];
        assert_eq!(lemma.candidate(), &left_identity(0));
        assert_eq!(lemma.name(), "retained_lemma_0");
        assert_eq!(lemma.discovery_steps(), 2);
        assert_eq!(
            lemma.dependencies(),
            &[SemiringAxiom::AddComm, SemiringAxiom::AddZeroRight]
        );

        let false_goal = EquationCandidate::new(Term::Zero, Term::One).unwrap();
        assert_eq!(library.discover(&false_goal, limits).unwrap(), None);
        assert_eq!(library.lemmas().len(), 1);
    }

    #[test]
    fn reuses_instantiated_lemma_inside_a_larger_term() {
        let mut library = LemmaLibrary::default();
        let limits = RewriteSearchLimits::default();
        assert_eq!(
            library.discover(&left_identity(0), limits).unwrap(),
            Some(0)
        );
        let second = EquationCandidate::new(Term::Var(0), mul(Term::One, Term::Var(0))).unwrap();
        assert_eq!(library.discover(&second, limits).unwrap(), Some(1));

        let compound = mul(Term::Var(3), Term::Var(8));
        let goal = EquationCandidate::new(
            mul(Term::Var(4), compound.clone()),
            mul(Term::Var(4), add(Term::Zero, compound)),
        )
        .unwrap();
        let restricted = RewriteSearchLimits {
            max_steps: 1,
            ..limits
        };
        assert!(matches!(
            search_common_reduct("baseline", &goal, restricted).unwrap(),
            CommonReductResult::NotProved { .. }
        ));

        let result = search_with_lemmas("reuse", &goal, restricted, &library).unwrap();
        let CommonReductResult::Proved { proof, .. } = result else {
            panic!("retained lemma should prove the goal in one rewrite");
        };
        assert_eq!(proof.steps(), 1);
        assert_eq!(proof.lemma_uses().get("retained_lemma_0"), Some(&1));
        assert_eq!(
            proof.dependencies(),
            &[SemiringAxiom::AddComm, SemiringAxiom::AddZeroRight]
        );
        assert!(proof.proof_term().contains("(ref retained_lemma_0)"));
        assert!(proof.proof_term().contains("(ref eq_ap)"));
        assert!(proof.checked_core_size() > 0);
        assert_eq!(
            check_candidate_with_library("reuse", &goal, proof.proof_term(), &library)
                .unwrap()
                .len(),
            proof.checked_core_size()
        );
        assert!(crate::check_candidate_with_proof("reuse", &goal, proof.proof_term()).is_err());
    }

    #[test]
    fn composes_two_uses_and_preserves_empty_library_baseline() {
        let mut library = LemmaLibrary::default();
        let limits = RewriteSearchLimits {
            max_steps: 2,
            ..RewriteSearchLimits::default()
        };
        assert_eq!(
            library.discover(&left_identity(0), limits).unwrap(),
            Some(0)
        );
        let goal = EquationCandidate::new(
            mul(Term::Var(0), Term::Var(1)),
            mul(add(Term::Zero, Term::Var(0)), add(Term::Zero, Term::Var(1))),
        )
        .unwrap();
        let baseline = search_common_reduct("control", &goal, limits).unwrap();
        assert_eq!(
            search_with_lemmas("control", &goal, limits, &LemmaLibrary::default()).unwrap(),
            baseline
        );
        assert!(matches!(baseline, CommonReductResult::NotProved { .. }));

        let result = search_with_lemmas("two_uses", &goal, limits, &library).unwrap();
        let CommonReductResult::Proved { proof, .. } = result else {
            panic!("two independent lemma applications should suffice");
        };
        assert_eq!(proof.steps(), 2);
        assert_eq!(proof.lemma_uses().get("retained_lemma_0"), Some(&2));
        assert!(proof.proof_term().contains("(ref eq_trans)"));
    }

    #[test]
    fn lemma_patterns_preserve_repeated_variables() {
        let mut library = LemmaLibrary::default();
        let limits = RewriteSearchLimits::default();
        let variable = Term::Var(7);
        let lemma = EquationCandidate::new(
            mul(variable.clone(), variable.clone()),
            mul(variable.clone(), add(Term::Zero, variable)),
        )
        .unwrap();
        assert_eq!(library.discover(&lemma, limits).unwrap(), Some(0));
        let (lhs, _, arity) = library.lemmas()[0].specification();
        assert_eq!(arity, 1);
        let mut substitution = vec![None; arity];
        assert!(!crate::search::match_pattern(
            &lhs,
            &mul(Term::Var(1), Term::Var(2)),
            &mut substitution
        ));
        let mut substitution = vec![None; arity];
        assert!(crate::search::match_pattern(
            &lhs,
            &mul(Term::Var(2), Term::Var(2)),
            &mut substitution
        ));
    }

    #[test]
    fn library_bridge_rejects_injection_and_name_collision() {
        let mut library = LemmaLibrary::default();
        library
            .discover(&left_identity(0), RewriteSearchLimits::default())
            .unwrap();
        let goal = left_identity(0);
        let proof = "(ref retained_lemma_0)";
        assert!(check_candidate_with_library("safe", &goal, proof, &library).is_ok());
        assert!(check_candidate_with_library("retained_lemma_0", &goal, proof, &library).is_err());
        assert!(check_candidate_with_library("bad name", &goal, proof, &library).is_err());
        let injected = "(ref zeroA))\n(postulate invented (id (ref A) (ref zeroA) (ref oneA)))\n;";
        assert!(check_candidate_with_library("safe", &goal, injected, &library).is_err());
        let false_goal = EquationCandidate::new(Term::Zero, Term::One).unwrap();
        assert!(check_candidate_with_library("safe", &false_goal, proof, &library).is_err());
    }
}
