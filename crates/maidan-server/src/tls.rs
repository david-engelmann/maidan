//! The TLS crypto provider every outbound connection uses.
//!
//! reqwest and lettre build their client configuration from the process-wide
//! default provider and fall back to ring when none is installed. ring has no
//! ML-KEM, so those connections could only agree a classical X25519 key, and a
//! session recorded today could be decrypted once a large quantum computer
//! exists. Installing aws-lc-rs with `prefer-post-quantum` makes the hybrid
//! X25519MLKEM768 group the first key share every client offers, with X25519
//! still offered to a peer that has no ML-KEM.

use rustls::crypto::CryptoProvider;

/// The provider maidan's binaries install before they open a connection.
pub fn provider() -> CryptoProvider {
    rustls::crypto::aws_lc_rs::default_provider()
}

/// Installs [`provider`] as the process default. Call it first in `main`,
/// before any client is built: a client built earlier keeps ring.
pub fn install_default_provider() {
    // Err means a default is already installed, and the first one stays.
    let _ = provider().install_default();
}

#[cfg(test)]
mod tests {
    use rustls::NamedGroup;

    use super::provider;

    #[test]
    fn the_first_key_share_offered_is_the_hybrid_post_quantum_group() {
        let groups: Vec<NamedGroup> = provider().kx_groups.iter().map(|g| g.name()).collect();
        assert_eq!(
            groups.first(),
            Some(&NamedGroup::X25519MLKEM768),
            "{groups:?}"
        );
        assert!(
            groups.contains(&NamedGroup::X25519),
            "a peer without ML-KEM must still connect: {groups:?}"
        );
    }

    /// sqlx and the AWS SDK pick their provider from Cargo features and code,
    /// not from the process default, and sqlx picks ring if any crate in the
    /// build asks for a ring feature. Both choices are pinned here.
    #[test]
    fn the_database_and_object_store_clients_are_built_on_aws_lc() {
        let workspace = include_str!("../../../Cargo.toml");
        let sqlx = workspace
            .lines()
            .find(|line| line.starts_with("sqlx = "))
            .unwrap_or_default();
        assert!(sqlx.contains("\"tls-rustls-aws-lc-rs\""), "{sqlx}");
        assert!(!sqlx.contains("ring"), "{sqlx}");

        for (path, source) in [
            (
                "maidan-artifacts/src/s3.rs",
                include_str!("../../maidan-artifacts/src/s3.rs"),
            ),
            (
                "maidan-store/src/custody.rs",
                include_str!("../../maidan-store/src/custody.rs"),
            ),
        ] {
            assert!(
                source.contains("CryptoMode::AwsLc"),
                "{path} does not build on aws-lc-rs"
            );
            assert!(
                !source.contains("CryptoMode::Ring"),
                "{path} builds on ring"
            );
        }
        for (path, manifest) in [
            (
                "maidan-artifacts",
                include_str!("../../maidan-artifacts/Cargo.toml"),
            ),
            (
                "maidan-store",
                include_str!("../../maidan-store/Cargo.toml"),
            ),
        ] {
            assert!(
                !manifest.contains("rustls-ring"),
                "{path} enables rustls-ring"
            );
        }
    }

    /// reqwest and lettre read the process default when they build a client,
    /// so the install has to stay in each `main`, ahead of the runtime that
    /// builds them; without it they fall back to ring.
    #[test]
    fn both_binaries_install_the_provider_before_their_runtime_starts() {
        for (path, source, install) in [
            (
                "maidan-server/src/main.rs",
                include_str!("main.rs"),
                "maidan_server::tls::install_default_provider();",
            ),
            (
                "maidan-cli/src/main.rs",
                include_str!("../../maidan-cli/src/main.rs"),
                "rustls::crypto::aws_lc_rs::default_provider().install_default();",
            ),
        ] {
            let main = source.find("fn main(").unwrap_or(usize::MAX);
            let body = source.get(main..).unwrap_or_default();
            let installed = body.find(install);
            let runtime = body.find("tokio::runtime::Builder");
            assert!(
                installed.is_some(),
                "{path}: main no longer installs the provider"
            );
            assert!(
                installed < runtime,
                "{path}: the provider is installed after the runtime starts"
            );
        }
    }
}
