//! Typed ID wrappers. Each domain entity gets its own newtype so the type
//! system catches "I passed a ThreadId where a MemberId was expected".

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! id_newtype {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            pub fn new() -> Self {
                Self(Uuid::new_v7(uuid::Timestamp::now(uuid::NoContext)))
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

id_newtype!(DmConversationId);
id_newtype!(GroupDmConversationId);
id_newtype!(MemberId);
id_newtype!(ChannelId);
id_newtype!(ThreadId);
id_newtype!(MessageId);
id_newtype!(ArtifactId);
id_newtype!(WorkspaceId);
id_newtype!(AppId);
id_newtype!(AppInstallationId);
id_newtype!(ApiTokenId);
id_newtype!(PeerId);
id_newtype!(SessionId);
id_newtype!(WebhookSubscriptionId);
id_newtype!(SlashCommandId);
id_newtype!(FsmHookId);
id_newtype!(OidcIdentityId);
id_newtype!(WaitlistEntryId);
id_newtype!(TaskScheduleId);
id_newtype!(NotificationId);
id_newtype!(MailOutboxId);
id_newtype!(EgressOutboxId);
id_newtype!(EgressTargetId);
id_newtype!(ResultDeliveryId);
id_newtype!(ApprovalGateId);
id_newtype!(QuestionId);
id_newtype!(ClaimLeaseId);
id_newtype!(DlqEntryId);
id_newtype!(PushSubscriptionId);
id_newtype!(WebPushOutboxId);
id_newtype!(ScimGroupId);
id_newtype!(RecipeId);
id_newtype!(RecipeRunId);
id_newtype!(SecretId);
id_newtype!(MemoryBlockId);
id_newtype!(ShareTicketId);
id_newtype!(LegalHoldId);
id_newtype!(DelegationGrantId);
id_newtype!(WorkspaceInviteId);
id_newtype!(OAuthGrantId);
id_newtype!(OAuthPendingRequestId);
