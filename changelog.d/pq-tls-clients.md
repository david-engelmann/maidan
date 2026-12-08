### Outbound connections offer post-quantum key exchange

- **Security:** every outbound TLS connection (the database, the object store, key custody, webhooks, providers, mail) now offers the hybrid X25519MLKEM768 key exchange first, so traffic recorded today cannot be decrypted later by a quantum computer. The server and the CLI install the aws-lc-rs provider before they build a client, and sqlx and the AWS SDK clients are built on it; ring, which has no ML-KEM, is no longer what they fall back to. A peer without ML-KEM still connects over X25519.
