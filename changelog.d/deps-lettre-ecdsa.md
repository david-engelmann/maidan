### lettre and ecdsa security releases

- **Security:** lettre 0.11.26 fixes RUSTSEC-2026-0665 to 0669. The one on a path Maidan uses is RUSTSEC-2026-0666: notification mail passes its body to lettre as a `String`, the case whose line-ending conversion took time quadratic in the number of lines. The others (SMTP command and header-name injection, `FileTransport` path traversal, wasm MIME boundaries) are in parts of lettre Maidan does not call with untrusted input.
- **Changed:** ecdsa 0.17.1 replaces the yanked 0.17.0 under p256; its fix is for P-521, which Maidan does not use.
