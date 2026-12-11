# ADR 0004: Parity coding scheme — RAID 6-compatible P/Q, Cauchy rows for parity 3–6

- **Status:** Accepted
- **Date:** 2026-12-11

## Context

ADR 0002 fixes P as XOR and Q as RAID 6 Reed–Solomon. Paritas should also support more than two parity disks. Each parity row *p* assigns a coefficient *cₚ,ᵢ* in GF(2⁸) to data slot *i*; parity is *Pₚ = ⊕ cₚ,ᵢ · Dᵢ*. The coefficient matrix becomes part of the on-disk format and can never change.

For every combination of up to *m* failed members (data or parity) to be recoverable, every square submatrix of the parity coefficient matrix must be invertible (the code must be MDS). Continuing the RAID 6 pattern with powers of further generators (1, 2ⁱ, 4ⁱ, 8ⁱ, …) satisfies this for three parities, as in ZFS RAID-Z3, but not beyond.

Options considered:

- **Powers-of-generators (Vandermonde-style):** simple and RAID 6-compatible, but limited to three parities.
- **Pure Cauchy matrix for every row:** MDS by construction, but P is no longer plain XOR (slower) and P/Q are incompatible with Linux md RAID 6.
- **RAID 6 rows plus Cauchy rows:** row 1 all ones (P), row 2 powers of 2 (Q), rows 3–6 derived from a Cauchy matrix, with the whole matrix verified MDS up to a maximum number of data slots. This is the construction published with SnapRAID's RAID library, which supports up to six parity levels.

## Decision

1. Paritas uses the **RAID 6 rows plus Cauchy rows** construction, supporting up to **6 parity disks**.
   - Row 0 (P): *c₀,ᵢ* = 1.
   - Row 1 (Q): *c₁,ᵢ* = 2ⁱ, polynomial 0x11D, identical to Linux md RAID 6.
   - Rows 2–5: Cauchy-derived coefficients following the published construction, adjusted so the full matrix remains MDS.
2. Paritas includes its own **verification tool** that checks every square submatrix of the coefficient matrix: exhaustively where feasible, and by large-scale random sampling beyond that. The maximum number of data slots is set to what the tool proves, capped at a round number (target: 200).
3. The coefficient table is generated once, committed to the repository as a constant, and checked against the verification tool in CI. Changing it is a format-breaking change.
4. Recovery uses one general routine: for each set of failed members, invert the relevant submatrix once, cache the result, and apply it with SIMD multiply-and-add over each stripe.
5. The engine and format support 1–6 parity disks. The UI defaults to 2.
6. Paritas uses its own implementation of the published construction, not SnapRAID's source code.

## Consequences

- P remains plain XOR, and P/Q stay byte-compatible with Linux md RAID 6. The kernel's RAID 6 code can serve as a test oracle, and could be reused if the engine ever moves into the kernel.
- Arrays with 1 or 2 parity disks pay no extra cost for the option of more.
- Each additional parity disk costs one disk of the largest data disk's size, plus one extra read and one extra write per small write (read-modify-write).
- CPU cost per extra parity is one GF(2⁸) multiply-and-add per byte, several GB/s per core with SIMD. Only very low-end CPUs may notice, during multi-failure reconstruction.
- Adding a parity disk requires reading every data disk once to compute it. Removing one is immediate.
- Recommended parity counts for users (documentation, not enforced): 1 for up to about 6 data disks, 2 for up to about 20, 3 beyond that or with very large disks.
