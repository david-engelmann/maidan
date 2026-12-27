//! Rework by model, effort and kind of task ([`crate::rework`]).

use std::collections::HashMap;

use maidan_types::{
    ClaimLeaseId, ClaimSpendRow, FootprintItem, ReviewSpendRow, ReviewedTask, Rework, ReworkQuery,
    ReworkRows, ThreadId, VerdictRow, DM_CHANNEL_NAME,
};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

use crate::StoreError;

crate::rework::rework_read!(SqlitePool, crate::rework::SQLITE);
