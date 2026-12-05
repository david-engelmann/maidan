### cargo-deny records why the curve25519-dalek AVX-512 advisory does not apply

- **Security:** RUSTSEC-2026-0620 (curve25519-dalek's AVX-512 backend) is ignored with its reason: in 4.1.3 that backend compiles only on a nightly rustc, and every Maidan build uses the pinned stable toolchain.
- **Fixed:** `pin-project-lite` 0.2.17 was yanked; the lockfile takes 0.2.19 (exempted in `supply-chain/` like the version before it).
