// Copyright 2024-2025 Irreducible Inc.

use std::collections::BTreeMap;

use binius_field::{
	TowerField,
	as_packed_field::{PackScalar, PackedType},
	underlier::UnderlierType,
};
use binius_utils::sparse_index::SparseIndex;

use super::{error::Error, util::ResizeableIndex, verify::CommitMeta};
use crate::{
	oracle::{MultilinearOracleSet, MultilinearPolyOracle, MultilinearPolyVariant},
	witness::{MultilinearExtensionIndex, MultilinearWitness},
};

/// Per-group commit metadata and oracle-to-commit-index mapping.
#[derive(Debug)]
pub struct CommitGroupMeta {
	pub commit_meta: CommitMeta,
	pub oracle_to_commit_index: SparseIndex<usize>,
}

/// Indexes the committed oracles in a [`MultilinearOracleSet`] and returns:
///
/// 1. a [`CommitMeta`] struct that stores information about the committed polynomials
/// 2. a sparse index mapping oracle IDs to committed IDs in the commit metadata
///
/// This is the original single-group function. It treats all committed oracles as belonging
/// to one batch regardless of their commit group.
pub fn make_oracle_commit_meta<F: TowerField>(
	oracles: &MultilinearOracleSet<F>,
) -> Result<(CommitMeta, SparseIndex<usize>), Error> {
	make_oracle_commit_meta_for_group(oracles, None)
}

/// Indexes committed oracles for a specific group (or all groups if `group_filter` is None).
fn make_oracle_commit_meta_for_group<F: TowerField>(
	oracles: &MultilinearOracleSet<F>,
	group_filter: Option<u32>,
) -> Result<(CommitMeta, SparseIndex<usize>), Error> {
	#[derive(Clone)]
	struct CommitIDFirstPass {
		n_packed_vars: usize,
		idx_in_bucket: usize,
	}

	let mut first_pass_index = SparseIndex::with_capacity(oracles.size());
	let mut n_multilins_by_vars = ResizeableIndex::<usize>::new();
	for oracle in oracles.polys() {
		let matches = match (&oracle.variant, group_filter) {
			(MultilinearPolyVariant::Committed { group }, Some(g)) => *group == g,
			(MultilinearPolyVariant::Committed { .. }, None) => true,
			_ => false,
		};
		if matches {
			let n_packed_vars = n_packed_vars_for_committed_oracle(oracle);
			let n_multilins_for_vars = n_multilins_by_vars.get_mut(n_packed_vars);

			first_pass_index.set(
				oracle.id().index(),
				CommitIDFirstPass {
					n_packed_vars,
					idx_in_bucket: *n_multilins_for_vars,
				},
			);
			*n_multilins_for_vars += 1;
		}
	}

	let commit_meta = CommitMeta::new(n_multilins_by_vars.into_vec());

	let mut index = SparseIndex::with_capacity(oracles.size());
	for id in oracles.ids() {
		if let Some(CommitIDFirstPass {
			n_packed_vars,
			idx_in_bucket,
		}) = first_pass_index.get(id.index())
		{
			let offset = commit_meta.range_by_vars(*n_packed_vars).start;
			index.set(id.index(), offset + *idx_in_bucket);
		}
	}

	Ok((commit_meta, index))
}

/// Indexes committed oracles per commit group.
///
/// Returns a BTreeMap from group ID to (CommitMeta, SparseIndex) for each group.
/// Also returns a mapping from oracle ID to group ID for routing eval claims.
pub fn make_oracle_commit_meta_per_group<F: TowerField>(
	oracles: &MultilinearOracleSet<F>,
) -> Result<(BTreeMap<u32, CommitGroupMeta>, SparseIndex<u32>), Error> {
	// First, discover all groups
	let mut groups = std::collections::BTreeSet::new();
	let mut oracle_to_group = SparseIndex::with_capacity(oracles.size());
	for oracle in oracles.polys() {
		if let MultilinearPolyVariant::Committed { group } = &oracle.variant {
			groups.insert(*group);
			oracle_to_group.set(oracle.id().index(), *group);
		}
	}

	let mut result = BTreeMap::new();
	for group in groups {
		let (commit_meta, oracle_to_commit_index) =
			make_oracle_commit_meta_for_group(oracles, Some(group))?;
		result.insert(group, CommitGroupMeta {
			commit_meta,
			oracle_to_commit_index,
		});
	}

	Ok((result, oracle_to_group))
}

/// Collects the committed multilinear witnesses from the witness index and returns them in order.
///
/// During the commitment phase of the protocol, the trace polynomials are committed in a specific
/// order recorded by the commit metadata. This collects the witnesses corresponding to committed
/// multilinears and returns a vector of them in the commitment order.
///
/// ## Preconditions
///
/// * `oracle_to_commit_index` must be correctly constructed. Specifically, it must be surjective,
///   mapping at exactly one oracle to every index up to the number of committed multilinears.
pub fn collect_committed_witnesses<'a, U, F>(
	commit_meta: &CommitMeta,
	oracle_to_commit_index: &SparseIndex<usize>,
	oracles: &MultilinearOracleSet<F>,
	witness_index: &MultilinearExtensionIndex<'a, PackedType<U, F>>,
) -> Result<Vec<MultilinearWitness<'a, PackedType<U, F>>>, Error>
where
	U: UnderlierType + PackScalar<F>,
	F: TowerField,
{
	let mut witnesses = vec![None; commit_meta.total_multilins()];
	for oracle_id in oracles.ids() {
		if let Some(commit_idx) = oracle_to_commit_index.get(oracle_id.index()) {
			witnesses[*commit_idx] = Some(witness_index.get_multilin_poly(oracle_id)?);
		}
	}
	Ok(witnesses
		.into_iter()
		.map(|witness| witness.expect("pre-condition: oracle_to_commit index is surjective"))
		.collect())
}

fn n_packed_vars_for_committed_oracle<F: TowerField>(oracle: &MultilinearPolyOracle<F>) -> usize {
	let n_vars = oracle.n_vars();
	let tower_level = oracle.binary_tower_level();
	(n_vars + tower_level).saturating_sub(F::TOWER_LEVEL)
}

#[cfg(test)]
mod tests {
	use binius_field::BinaryField128b;

	use super::*;

	#[test]
	fn test_make_oracle_commit_meta() {
		let mut oracles = MultilinearOracleSet::<BinaryField128b>::new();

		let batch_0_0_ids = oracles.add_committed_multiple::<2>(8, 0);
		let batch_0_1_ids = oracles.add_committed_multiple::<2>(10, 0);
		let batch_0_2_ids = oracles.add_committed_multiple::<2>(12, 0);

		let repeat = oracles.add_repeating(batch_0_2_ids[0], 5).unwrap();

		let batch_2_0_ids = oracles.add_committed_multiple::<2>(8, 2);
		let batch_2_1_ids = oracles.add_committed_multiple::<2>(10, 2);
		let batch_2_2_ids = oracles.add_committed_multiple::<2>(12, 2);

		let (commit_meta, index) = make_oracle_commit_meta(&oracles).unwrap();
		assert_eq!(commit_meta.n_multilins_by_vars(), &[0, 2, 0, 4, 0, 4, 0, 2]);
		assert_eq!(index.get(batch_0_0_ids[0].index()).copied(), Some(0));
		assert_eq!(index.get(batch_0_0_ids[1].index()).copied(), Some(1));
		assert_eq!(index.get(batch_0_1_ids[0].index()).copied(), Some(2));
		assert_eq!(index.get(batch_0_1_ids[1].index()).copied(), Some(3));
		assert_eq!(index.get(batch_0_2_ids[0].index()).copied(), Some(6));
		assert_eq!(index.get(batch_0_2_ids[1].index()).copied(), Some(7));
		assert_eq!(index.get(batch_2_0_ids[0].index()).copied(), Some(4));
		assert_eq!(index.get(batch_2_0_ids[1].index()).copied(), Some(5));
		assert_eq!(index.get(batch_2_1_ids[0].index()).copied(), Some(8));
		assert_eq!(index.get(batch_2_1_ids[1].index()).copied(), Some(9));
		assert_eq!(index.get(batch_2_2_ids[0].index()).copied(), Some(10));
		assert_eq!(index.get(batch_2_2_ids[1].index()).copied(), Some(11));
		assert_eq!(index.get(repeat.index()).copied(), None);
	}
}
