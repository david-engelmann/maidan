//! AuthN/AuthZ for Maidan: API token hashing, capability vocabulary, and
//! bearer resolution against the store.

#![deny(unsafe_code)]

pub mod access;
pub mod approval_confirmation;
pub mod authorization;
pub mod capability;
pub mod capability_set;
pub mod context;
pub mod egress;
pub mod error;
pub mod event_visibility;
pub mod export_sign;
pub mod peer_secret;
pub mod principal;
pub mod resolve;
pub mod subscribe;
pub mod thread_lookup;
pub mod token;

pub use access::{
    authorize_message, authorize_thread, can_access_channel, can_access_thread, can_read_artifact,
    can_read_gate, ensure_channel_access, ensure_dm_participant, ensure_message_access,
    ensure_thread_access, person_replied, private_channel_deny_set, resolve_wasi_handler_target,
    visible_channels, visible_human_waits, visible_unassigned_reviews, HumanWait, HumanWaits,
    MessageScope, ThreadScope, WasiTargetError,
};
pub use authorization::{
    record_delegated_authorization, require_capability as require_observed_capability,
    AuthorizationDecision, AuthorizationOutcome, AuthorizationSurface,
};
pub use capability::*;
pub use capability_set::{
    attenuate, attenuate_expiry, delegated_expiry, expand_set, held_sets, is_named_set, named_sets,
    progressive_grant, CapabilitySet, AGENT_WORKER, HUMAN_ADMIN,
};
pub use context::AuthContext;
pub use egress::*;
pub use error::AuthError;
pub use event_visibility::EventVisibility;
pub use export_sign::{
    export_signing_key_from_env, export_verify_keys_from_env, sign_export, verify_export,
    ExportSignError, ExportSigningKey, ExportVerifyError,
};
pub use peer_secret::{
    decrypt_fallback_keys_from_env, decrypt_peer_secret, decrypt_peer_secret_multi,
    decrypt_peer_secret_rotating, encrypt_peer_secret, encryption_key_from_env,
    init_decrypt_fallback_keys, PeerSecretError,
};
pub use principal::{
    member_can_access_channel, member_can_access_thread, resolve_anonymous_reader, resolve_session,
    SessionPrincipal, SYNTHETIC_WORKSPACE_PREFIX,
};
pub use resolve::{
    ensure_workspace_active, resolve_bearer, resolve_peer_bearer, resolve_resource_bearer,
    resolve_token_id,
};
pub use thread_lookup::find_readable_thread;
pub use token::{
    hash_secret, is_checksummed_token, ShareTicketSecret, TokenSecret, WorkspaceInviteSecret,
};
