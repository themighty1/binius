# Binius Standalone Column Commitment Patch

## Goal

Allow specific columns to be committed separately (their own Merkle root) instead of being interleaved into the batch commitment. This enables the verifier to extract a per-column polynomial commitment as a public value — replacing N boundaries with 1 Merkle root.

## Motivation

In our memory checker, 65K key values are pushed as individual channel boundaries (~15s at 64K). If the key column had its own commitment, the verifier could read its Merkle root directly from the proof — 1 value instead of 65K boundaries, with no in-circuit hashing cost.

## Architecture

**Before:** All committed columns → single `merge_multilins()` → single RS codeword → single Merkle root

**After:** Columns tagged with `commit_group`:
- Group 0 (default): batch-committed together (backward compatible)
- Group 1+: each group committed separately → own Merkle root

Verifier reads multiple Merkle roots from transcript. Standalone roots are extractable public values.

## Patch Points (8 files)

### 1. Oracle Variant — `crates/core/src/oracle/multilinear.rs:585`

```rust
// Before:
Committed,
// After:
Committed { group: u32 },  // group 0 = batch (default), group 1+ = standalone
```

Update all pattern matches on `Committed` throughout the codebase.

### 2. `make_oracle_commit_meta()` — `crates/core/src/piop/commit.rs:20-76`

- Group oracles by `(commit_group, n_vars)` instead of just `n_vars`
- Return `Vec<CommitMeta>` (one per group) instead of single `CommitMeta`
- Return `Vec<SparseIndex<usize>>` for per-group oracle-to-commit-index mappings

### 3. `collect_committed_witnesses()` — `crates/core/src/piop/commit.rs:88-108`

- Accept group index parameter
- Filter witnesses to only those in the specified group
- Call once per group

### 4. `piop::commit()` — `crates/core/src/piop/prove.rs:120-165`

- Loop over commit groups
- Call `fri::commit_interleaved_with()` once per group
- Return `Vec<CommitOutput>` instead of single `CommitOutput`

### 5. `merge_multilins()` — `crates/core/src/piop/prove.rs:78-118`

- No structural change needed — it already merges a slice of multilinears
- It gets called once per group now (with only that group's multilinears)

### 6. `piop::prove()` — `crates/core/src/piop/prove.rs:172-302`

- Handle `Vec<CommitOutput>` (multiple committed objects)
- Write all Merkle roots to transcript in group order
- FRI opening proofs per group

### 7. `piop::verify()` — `crates/core/src/piop/verify.rs:286-362`

- Read multiple Merkle roots from transcript
- Run FRI verification per commit group
- Combine evaluation results

### 8. `constraint_system::{prove,verify}` — `crates/core/src/constraint_system/{prove,verify}.rs`

- Thread `Vec<CommitMeta>` and `Vec<CommitOutput>` through the pipeline
- Write/read multiple commitments to/from transcript

### 9. M3 API — `crates/m3/src/builder/table.rs:116`

- Add optional `commit_group` parameter to `add_committed()`
- Default to group 0 (backward compatible)
- Propagate through to oracle creation

## Key Code Locations

| Function | File | Lines | Purpose |
|----------|------|-------|---------|
| `make_oracle_commit_meta()` | `piop/commit.rs` | 20-76 | Create metadata for commit groups |
| `collect_committed_witnesses()` | `piop/commit.rs` | 88-108 | Gather witnesses in commit order |
| `merge_multilins()` | `piop/prove.rs` | 78-118 | Interleave columns into one message |
| `commit()` | `piop/prove.rs` | 120-165 | Call FRI commit on merged message |
| `CommitMeta` struct | `piop/verify.rs` | 35-98 | Metadata describing piecewise structure |
| `prove()` PIOP | `piop/prove.rs` | 172-302 | Main prove flow |
| `constraint_system::prove()` | `constraint_system/prove.rs` | 74-600+ | High-level prove flow |
| `constraint_system::verify()` | `constraint_system/verify.rs` | ~149 | Reads single commitment |
| `MultilinearPolyVariant::Committed` | `oracle/multilinear.rs` | 585 | Oracle variant marker |
| `TableBuilder::add_committed()` | `m3/builder/table.rs` | 116-130 | User-facing API |

## Expected Cost

- Backward compatible: group 0 behaves exactly as today
- Standalone column: 1 extra FRI commitment (cheap, single polynomial)
- Proof size: +1 Merkle root + 1 FRI opening proof per standalone group
- Replaces N boundaries with 1 extractable Merkle root per standalone group

## Estimated Effort

~500-1000 lines of changes across 8-9 files. Each change follows the pattern: "where we handle one commitment, handle a vector of them."
